//! Coordinate asynchronous resource preparation and GPU application.
use super::*;
use app_core::preview_update::{PreviewUpdateError, PreviewUpdateRequest};
use protocol::preview_update::{
    AppliedIds, PreviewFrame as ResourceFrame, PreviewResources, PreviewUpdate,
};

pub(super) struct PreviewUpdateFlight {
    key: String,
    request_id: u64,
    pose_generation: u64,
    /// The animation frame this update displays, for the playback gate.
    animation_frame: u64,
    retried: bool,
    stage: PreviewUpdateStage,
}

enum PreviewUpdateStage {
    Preparing(mpsc::Receiver<Result<PreviewUpdate, PreviewUpdateError>>),
    Applying {
        ids: AppliedIds,
        resources: Option<Arc<PreviewResources>>,
        frame: Option<Box<ResourceFrame>>,
    },
}

impl Display {
    pub(super) fn start_preview_update(&mut self, key: &str, reference: &Value) -> bool {
        if self.project_preview_job.is_some()
            || self.install_in_flight
            || !self.project_preview_cleanup.is_empty()
        {
            return false;
        }
        let Ok(project) = serde_json::from_value(reference.clone()) else {
            return false;
        };
        let request_id = self.next_preview_request_id;
        self.next_preview_request_id += 1;
        let Ok(receiver) = self.core.submit_preview_update(PreviewUpdateRequest {
            project,
            request_id,
            applied: self.applied_preview_ids,
            time_seconds: self.project_time,
        }) else {
            return false;
        };
        self.preview_update = Some(PreviewUpdateFlight {
            key: key.to_owned(),
            request_id,
            pose_generation: self.animation_pose_generation,
            animation_frame: self.animation_frame,
            retried: false,
            stage: PreviewUpdateStage::Preparing(receiver),
        });
        self.dirty = true;
        true
    }

    pub(super) fn poll_preview_update(&mut self) {
        let Some(flight) = self.preview_update.as_ref() else {
            return;
        };
        let PreviewUpdateStage::Preparing(receiver) = &flight.stage else {
            return;
        };
        let result = match receiver.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            result => result,
        };
        let mut flight = self
            .preview_update
            .take()
            .expect("the request was preparing");
        if !self.preview_update_is_current(&flight) {
            self.request_latest_preview();
            return;
        }
        let Ok(Ok(update)) = result else {
            self.fallback_preview_package();
            return;
        };
        let (ids, resources, frame) = match &update {
            PreviewUpdate::InstallBase {
                ids,
                resources,
                frame,
                ..
            }
            | PreviewUpdate::UpdateAppearance {
                ids,
                resources,
                frame,
                ..
            } => (*ids, Some(resources.clone()), Some(Box::new(frame.clone()))),
            PreviewUpdate::ApplyFrame { ids, frame } => (*ids, None, Some(Box::new(frame.clone()))),
            PreviewUpdate::UpToDate { ids } => (*ids, None, None),
            PreviewUpdate::Waiting { .. } => {
                self.request_latest_preview();
                return;
            }
        };
        if ids.request_id != flight.request_id
            || self
                .gpu
                .requests
                .send(gpu::GpuRequest::ApplyUpdate {
                    key: self.project_preview_key.clone(),
                    adopt: flight.key.clone(),
                    update: Box::new(update),
                })
                .is_err()
        {
            self.fallback_preview_package();
            return;
        }
        flight.stage = PreviewUpdateStage::Applying {
            ids,
            resources,
            frame,
        };
        self.preview_update = Some(flight);
    }

    pub(super) fn preview_update_applied(
        &mut self,
        key: String,
        ids: AppliedIds,
        bounds: Option<BTreeMap<u64, protocol::Bounds>>,
    ) {
        let Some(flight) = self.preview_update.as_ref() else {
            return;
        };
        if flight.key != key
            || !matches!(flight.stage, PreviewUpdateStage::Applying { ids: expected, .. } if expected == ids)
        {
            return;
        }
        let flight = self
            .preview_update
            .take()
            .expect("the request was applying");
        let current = self.preview_update_is_current(&flight);
        let shown_frame = flight.animation_frame;
        let PreviewUpdateStage::Applying {
            resources, frame, ..
        } = flight.stage
        else {
            unreachable!("only an apply request receives a GPU acknowledgement");
        };

        self.project_preview_key = Some(key.clone());
        self.applied_preview_ids = ids;
        if let Some(bounds) = bounds {
            self.project_object_bounds = bounds;
        }
        if let Some(resources) = &resources {
            self.project_geometry = Some((*resources.manifest).clone());
            self.project_preview_base = None;
        }
        if let Some(frame) = frame {
            let mut manifest = self.project_geometry.take().expect("the base is installed");
            frame.apply_to(&mut manifest);
            if resources.is_some() {
                self.install_pick_nodes(gpu::pick_nodes(&manifest));
            }
            if current {
                self.set_preview_camera(&manifest);
                self.update_preview_camera_medium(&manifest);
            }
            self.project_geometry = Some(manifest);
        }
        self.gizmo_delta = None;
        self.last_frame = None;
        self.dirty = true;

        if !current {
            self.request_latest_preview();
            return;
        }
        self.pose_needs_sync = false;
        self.foreground_preview_pending = false;
        self.preview_ready = true;
        if self.animation_timeline.is_some() {
            self.animation_shown_frame = Some(shown_frame);
            self.animation_awaiting_frame = None;
            self.animation_frame_shown_at = Some(Instant::now());
        }
        let times = self
            .project_geometry
            .as_ref()
            .map(|manifest| manifest.supported_times.clone())
            .unwrap_or_default();
        if !times.contains(&self.project_time) {
            self.project_time = times.first().copied().unwrap_or(0.);
            self.view_due = Some(Instant::now() + Duration::from_millis(300));
        }
        let _ = self.tx.send(Update::ProjectPreview {
            key,
            times,
            time: self.project_time,
        });
        if let (Some(resources), Some(manifest)) = (resources, &self.project_geometry) {
            let draws = manifest.draws.len();
            let unsupported = manifest.unsupported.len() + resources.warning_count;
            self.log_preview_diagnostic_lines(resources.diagnostic_lines.iter().cloned());
            let _ = self.tx.send(Update::Status(format!(
                "Project preview: {draws} draws · {unsupported} unsupported"
            )));
        }
    }

    pub(super) fn preview_update_failed(
        &mut self,
        key: &str,
        request_id: u64,
        message: String,
        confirmed: Option<AppliedIds>,
    ) {
        let Some(flight) = self.preview_update.as_ref() else {
            return;
        };
        if flight.key != key
            || flight.request_id != request_id
            || !matches!(flight.stage, PreviewUpdateStage::Applying { .. })
        {
            return;
        }
        let flight = self
            .preview_update
            .take()
            .expect("the request was applying");
        let current = self.preview_update_is_current(&flight);
        if let Some(ids) = confirmed
            && ids.base == self.applied_preview_ids.base
            && ids.appearance_gen == self.applied_preview_ids.appearance_gen
            && !(flight.retried && current)
        {
            // The worker recognizes the key and still holds the resources
            // described by our CPU manifest. Retry from its newer request ID.
            self.applied_preview_ids = ids;
            self.next_preview_request_id = self.next_preview_request_id.max(ids.request_id + 1);
            self.request_latest_preview();
            if let Some(next) = &mut self.preview_update {
                next.retried = current;
            }
        } else if current {
            let _ = self
                .tx
                .send(Update::Status(format!("Preview update: {message}")));
            self.fallback_preview_package();
        } else {
            self.request_latest_preview();
        }
    }

    fn preview_update_is_current(&self, flight: &PreviewUpdateFlight) -> bool {
        self.current_preview_reference()
            .is_some_and(|(key, _)| key == flight.key)
            && flight.pose_generation == self.animation_pose_generation
    }

    fn current_preview_reference(&self) -> Option<(String, &Value)> {
        let reference = &self.last_project["context"]["project"];
        let scene = &self.last_project["active_scene"];
        (reference.is_object() && !scene.is_null())
            .then(|| (project_preview_key(reference, scene), reference))
    }

    fn request_latest_preview(&mut self) {
        if let Some((key, reference)) = self.current_preview_reference()
            && !self.start_preview_update(&key, &reference.clone())
        {
            self.fallback_preview_package();
        }
    }

    pub(super) fn fallback_preview_package(&mut self) {
        if let Some((key, reference)) = self.current_preview_reference() {
            let reference = reference.clone();
            self.pose_needs_sync = self.last_state["animation_timeline_selected"] == true;
            self.start_preview_package(key, &reference);
        }
    }
}
