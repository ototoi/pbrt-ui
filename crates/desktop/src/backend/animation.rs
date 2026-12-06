//! Animation session state and the display-driven playback loop.
//!
//! Core owns the playhead; this module only asks for the next frame after
//! the current one has been applied on the GPU and the frame period elapsed.
use super::*;

/// Every `.timeline` asset in the project, sorted by name for the picker.
/// This walks the whole project, so it runs only when the panel or the
/// picker opens, not on every revision.
pub(super) fn animation_timeline_entries(
    core: &CoreHandle,
    project: &Value,
) -> Result<Vec<Value>, String> {
    let items = super::core_client::project_items(core, project)?;
    let entries = items
        .as_object()
        .into_iter()
        .flat_map(|items| items.values())
        .filter(|entry| entry["kind"] == "asset")
        .cloned()
        .collect::<Vec<_>>();
    let mut timelines = entries
        .iter()
        .filter(|entry| entry["media_type"] == project::TIMELINE_MEDIA_TYPE)
        .cloned()
        .collect::<Vec<_>>();
    timelines.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["name"].as_str().unwrap_or_default())
            .then_with(|| {
                a["location"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(b["location"].as_str().unwrap_or_default())
            })
    });
    Ok(timelines)
}

/// Read and verify the current staged/persisted timeline payload.
pub(super) fn animation_timeline_payload(
    core: &CoreHandle,
    project: &Value,
    timeline: &str,
) -> Result<project::AnimationTimeline, String> {
    let asset = request(
        core,
        Method::ProjectGetAsset,
        json!({"project":project,"asset_id":timeline}),
    )?;
    let path = asset["path"]
        .as_str()
        .ok_or_else(|| "timeline bytes are unavailable".to_owned())?;
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let size = asset["size"]
        .as_str()
        .and_then(|size| size.parse::<u64>().ok())
        .or_else(|| asset["size"].as_u64())
        .ok_or_else(|| "timeline size is invalid".to_owned())?;
    let sha256 = asset["sha256"]
        .as_str()
        .ok_or_else(|| "timeline hash is invalid".to_owned())?;
    use sha2::Digest as _;
    if bytes.len() as u64 != size || format!("{:x}", sha2::Sha256::digest(&bytes)) != sha256 {
        return Err("timeline bytes do not match the project record".into());
    }
    let payload: project::AnimationTimeline =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if payload.format != 1 {
        return Err("unsupported animation timeline payload format".into());
    }
    Ok(payload)
}

/// The payloads of every clip a timeline places, for the camera key
/// markers. A clip that cannot be read is left out.
pub(super) fn animation_clip_payloads(
    core: &CoreHandle,
    project: &Value,
    timeline: &project::AnimationTimeline,
) -> BTreeMap<String, project::AnimationClip> {
    let ids = timeline
        .tracks
        .iter()
        .flat_map(|track| {
            track
                .placements
                .iter()
                .map(|placement| placement.clip.to_string())
        })
        .collect::<std::collections::BTreeSet<_>>();
    ids.into_iter()
        .filter_map(|id| {
            let asset = request(
                core,
                Method::ProjectGetAsset,
                json!({"project":project,"asset_id":id}),
            )
            .ok()?;
            let path = asset["path"].as_str()?;
            let bytes = std::fs::read(path).ok()?;
            let size = asset["size"]
                .as_str()
                .and_then(|size| size.parse::<u64>().ok())
                .or_else(|| asset["size"].as_u64())?;
            let sha256 = asset["sha256"].as_str()?;
            use sha2::Digest as _;
            if bytes.len() as u64 != size || format!("{:x}", sha2::Sha256::digest(&bytes)) != sha256
            {
                return None;
            }
            let clip: project::AnimationClip = serde_json::from_slice(&bytes).ok()?;
            clip.validate().ok()?;
            Some((id, clip))
        })
        .collect()
}

/// File names of the clips a timeline places, for the band labels. One
/// lookup per distinct clip; a clip that cannot be read keeps no name.
pub(super) fn animation_clip_names(
    core: &CoreHandle,
    project: &Value,
    timeline: &project::AnimationTimeline,
) -> BTreeMap<String, String> {
    let ids = timeline
        .tracks
        .iter()
        .flat_map(|track| {
            track
                .placements
                .iter()
                .map(|placement| placement.clip.to_string())
        })
        .collect::<std::collections::BTreeSet<_>>();
    ids.into_iter()
        .filter_map(|id| {
            let asset = request(
                core,
                Method::ProjectGetAsset,
                json!({"project":project,"asset_id":id}),
            )
            .ok()?;
            let name = asset["location"].as_str()?.rsplit('/').next()?.to_owned();
            Some((id, name))
        })
        .collect()
}

impl Display {
    /// Follow state changed by ctl/MCP and, while playing, advance exactly one
    /// frame after the displayed frame's period. No frame is skipped: the
    /// next advance waits for the current preview update to be applied.
    pub(super) fn poll_animation(&mut self) {
        let now = Instant::now();
        if self.animation_state_due.is_none_or(|due| now >= due) {
            let interval = if self.animation_playing { 33 } else { 100 };
            self.animation_state_due = Some(now + Duration::from_millis(interval));
            let project = self.last_project["context"]["project"].clone();
            if project.is_object()
                && let Ok(state) = request(
                    &self.core,
                    Method::AnimationState,
                    json!({"project":project}),
                )
            {
                let generation_changed = self.apply_animation_state_value(&state, now);
                if generation_changed {
                    self.sync_preview_pose();
                }
                self.publish_animation_state(project, state, false);
            }
        }
        if !self.animation_playing || self.animation_timeline.is_none() {
            return;
        }
        if self.preview_update.is_some() || self.animation_awaiting_frame.is_some() {
            return;
        }
        let Some(shown) = self.animation_shown_frame else {
            return;
        };
        if shown != self.animation_frame {
            return;
        }
        let Some(fps) = self.animation_fps.filter(|fps| *fps > 0) else {
            return;
        };
        let Some(shown_at) = self.animation_frame_shown_at else {
            return;
        };
        if now.duration_since(shown_at) < Duration::from_secs_f64(1.0 / f64::from(fps)) {
            return;
        }
        let project = self.last_project["context"]["project"].clone();
        if !project.is_object() {
            return;
        }
        match request(
            &self.core,
            Method::AnimationAdvance,
            json!({"project":project,"from_frame":shown}),
        ) {
            Ok(state) => {
                let generation_changed = self.apply_animation_state_value(&state, now);
                if generation_changed {
                    self.sync_preview_pose();
                }
                self.publish_animation_state(project, state, false);
            }
            Err(error) => {
                let _ = self.tx.send(Update::Status(error));
            }
        }
    }

    /// Fold a core animation state into the display's playback bookkeeping.
    /// Returns whether the pose generation moved, so the caller can start
    /// the matrix-only preview update.
    pub(super) fn apply_animation_state_value(&mut self, state: &Value, now: Instant) -> bool {
        let was_playing = self.animation_playing;
        let previous_timeline = self.animation_timeline.clone();
        self.animation_timeline = state["timeline"].as_str().map(str::to_owned);
        self.animation_time_seconds = state["time_seconds"].as_f64().unwrap_or(0.0);
        self.animation_frame = state["frame"].as_u64().unwrap_or(0);
        self.animation_fps = state["fps"].as_u64().map(|fps| fps as u32);
        self.animation_duration_seconds = state["duration_seconds"].as_f64();
        self.animation_playing = state["playing"].as_bool().unwrap_or(false);
        let generation = state["pose_generation"]
            .as_u64()
            .unwrap_or(self.animation_pose_generation);
        let generation_changed = generation != self.animation_pose_generation;
        self.animation_pose_generation = generation;
        if previous_timeline != self.animation_timeline {
            self.animation_shown_frame = None;
            self.animation_applied_frame = None;
            self.animation_awaiting_frame = None;
            self.animation_frame_shown_at = None;
        }
        if generation_changed {
            self.animation_shown_frame = None;
            self.animation_applied_frame = None;
            self.animation_awaiting_frame = self
                .animation_timeline
                .as_ref()
                .map(|_| self.animation_frame);
            self.animation_frame_shown_at = None;
        } else if self.animation_timeline.is_some() && self.animation_playing && !was_playing {
            // Playback starts on the pose already on screen only when a
            // preview apply confirmed that exact frame. Otherwise the
            // playback loop waits for that apply.
            if self.animation_shown_frame == Some(self.animation_frame) {
                self.animation_awaiting_frame = None;
                self.animation_frame_shown_at = Some(now);
            }
        } else if !self.animation_playing {
            self.animation_awaiting_frame = None;
        }
        if generation_changed {
            self.pose_needs_sync = true;
        }
        generation_changed
    }

    pub(super) fn publish_animation_state(&mut self, project: Value, state: Value, seek: bool) {
        if state == self.animation_state_cache && !seek {
            return;
        }
        self.animation_state_cache = state.clone();
        let _ = self.tx.send(Update::AnimationState {
            project,
            state,
            seek,
        });
    }
}
