//! Coordinate asynchronous resource preparation and GPU application.
use super::*;
use app_core::preview_update::{PreviewUpdateError, PreviewUpdateRequest};
use protocol::preview_update::{
    AppliedIds, PreviewFrame as ResourceFrame, PreviewResources, PreviewUpdate,
};

pub(super) struct PreviewUpdateFlight {
    key: String,
    request_id: u64,
    started: Instant,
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
            normal_maps: self.mode == DisplayMode::PathTrace,
        }) else {
            return false;
        };
        self.preview_update = Some(PreviewUpdateFlight {
            key: key.to_owned(),
            request_id,
            started: Instant::now(),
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
            self.project_base_object_bounds = bounds.clone();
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
                // A bind-pose frame omits its mesh from `deformed_meshes`;
                // restore the base bounds before applying the current pose.
                self.project_object_bounds
                    .clone_from(&self.project_base_object_bounds);
                // Deformed meshes keep their base object-space bounds key;
                // selection framing reads the current shape's bounds.
                for (mesh_id, deformed) in &frame.deformed_meshes {
                    self.project_object_bounds
                        .insert(*mesh_id, deformed.bounds.clone());
                }
                self.bone_segments = frame.bone_segments.clone();
                let _ = self.tx.send(Update::BoneGizmos(self.bone_segments.clone()));
            }
            self.project_geometry = Some(manifest);
        }
        preview_timing::record("update_total", flight.started, None, &key, None);
        self.gizmo_delta = None;
        self.pick_frames.clear();
        self.dirty = true;

        if !current {
            self.request_latest_preview();
            return;
        }
        self.pose_needs_sync = false;
        self.foreground_preview_pending = false;
        self.preview_ready = true;
        if self.animation_timeline.is_some() {
            // Shown only once a render with this pose is published.
            self.animation_applied_frame = Some(shown_frame);
        }
        let _ = self.tx.send(Update::ProjectPreview {
            key,
            pose_only: resources.is_none(),
        });
        if let (Some(resources), Some(manifest)) = (resources, &self.project_geometry) {
            let draws = manifest.draws.len();
            let unsupported = manifest.unsupported.len() + resources.warning_count;
            self.log_preview_diagnostic_lines(resources.diagnostic_lines.iter().cloned());
            let _ = self.tx.send(Update::Debug(format!(
                "[debug] Project preview: {draws} draws · {unsupported} unsupported"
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

    pub(super) fn request_latest_preview(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::bare_display;
    use protocol::geometry::{Bounds, GeometryManifest};
    use protocol::preview_update::{DeformedMesh, PreviewFrame};

    fn frame(request_id: u64, deformed_meshes: BTreeMap<u64, DeformedMesh>) -> ResourceFrame {
        PreviewFrame {
            base: 1,
            appearance_gen: 1,
            request_id,
            draws: Vec::new(),
            lights: Vec::new(),
            camera: None,
            bounds: None,
            supported_times: vec![0.],
            time_index: 0,
            changed_draws: Vec::new(),
            changed_lights: Vec::new(),
            deformed_meshes,
            bone_segments: Vec::new(),
            animation_seconds: 0.0,
        }
    }

    fn applying(key: String, ids: AppliedIds, frame: ResourceFrame) -> PreviewUpdateFlight {
        PreviewUpdateFlight {
            key,
            started: Instant::now(),
            request_id: ids.request_id,
            pose_generation: 0,
            animation_frame: 0,
            retried: false,
            stage: PreviewUpdateStage::Applying {
                ids,
                resources: None,
                frame: Some(Box::new(frame)),
            },
        }
    }

    #[test]
    fn bind_pose_frame_restores_base_object_bounds() {
        let host = app_core::CoreHost::start(protocol::commands::Limits::default());
        let (mut display, _updates) = bare_display(host.handle());
        let project = json!({"project_id": "p", "revision": "r", "activation": "a"});
        let active_scene = json!("scene");
        display.last_project = json!({
            "context": {"project": project.clone()},
            "active_scene": active_scene.clone(),
        });
        let key = crate::backend::project_preview_key(&project, &active_scene);
        display.project_preview_key = Some(key.clone());
        display.project_geometry = Some(GeometryManifest::default());
        let base = Bounds {
            min: [0.; 3],
            max: [1.; 3],
        };
        let other = Bounds {
            min: [-1.; 3],
            max: [0.; 3],
        };
        display.project_object_bounds = BTreeMap::from([(1, base.clone()), (2, other.clone())]);

        let deformed_bounds = Bounds {
            min: [5.; 3],
            max: [6.; 3],
        };
        let install_ids = AppliedIds {
            base: 1,
            appearance_gen: 1,
            request_id: 1,
        };
        display.preview_update = Some(applying(
            key.clone(),
            install_ids,
            frame(1, BTreeMap::new()),
        ));
        display.preview_update_applied(
            key.clone(),
            install_ids,
            Some(BTreeMap::from([(1, base.clone()), (2, other.clone())])),
        );
        assert_eq!(display.project_object_bounds.get(&1), Some(&base));

        let ids = AppliedIds {
            request_id: 2,
            ..install_ids
        };
        let deformed = DeformedMesh {
            positions: vec![[5.; 3]; 3],
            normals: Vec::new(),
            bounds: deformed_bounds.clone(),
        };
        display.preview_update = Some(applying(
            key.clone(),
            ids,
            frame(2, BTreeMap::from([(1, deformed)])),
        ));
        display.preview_update_applied(key.clone(), ids, None);
        assert_eq!(
            display.project_object_bounds.get(&1),
            Some(&deformed_bounds)
        );
        assert_eq!(display.project_object_bounds.get(&2), Some(&other));

        let ids = AppliedIds {
            request_id: 3,
            ..ids
        };
        display.preview_update = Some(applying(key.clone(), ids, frame(3, BTreeMap::new())));
        display.preview_update_applied(key, ids, None);
        assert_eq!(
            display.project_object_bounds.get(&1),
            Some(&base),
            "returning to bind pose must restore the base object bounds"
        );
        assert_eq!(display.project_object_bounds.get(&2), Some(&other));
    }
}
