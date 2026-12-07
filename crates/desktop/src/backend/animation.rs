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

/// Whole frame periods in `elapsed`, floored. Integer nanoseconds keep
/// the wall-clock arithmetic exact at frame boundaries.
fn elapsed_frames(elapsed: Duration, fps: u32) -> u64 {
    let frames = elapsed.as_nanos().saturating_mul(u128::from(fps.max(1))) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// The core's last valid frame for a duration and rate.
fn last_animation_frame(duration_seconds: f64, fps: u32) -> u64 {
    ((duration_seconds * f64::from(fps.max(1)) - 1e-6)
        .ceil()
        .max(0.0) as u64)
        .saturating_sub(1)
}

/// The frame the wall clock wants: `start_frame` plus the elapsed frame
/// periods, clamped to the last frame or wrapped when looping.
fn wanted_animation_frame(
    start_frame: u64,
    elapsed: Duration,
    fps: u32,
    last_frame: u64,
    looping: bool,
) -> u64 {
    let raw = start_frame.saturating_add(elapsed_frames(elapsed, fps));
    if looping {
        let span = u128::from(last_frame) + 1;
        (u128::from(raw) % span) as u64
    } else {
        raw.min(last_frame)
    }
}

/// Frames strictly between the shown frame and the wanted frame. Both are
/// absolute (they keep growing across loop wraps), so this also counts a
/// jump that crosses one or more loops.
fn dropped_frames(shown_absolute: u64, wanted_absolute: u64) -> u64 {
    wanted_absolute
        .saturating_sub(shown_absolute)
        .saturating_sub(1)
}

impl Display {
    /// Follow state changed by ctl/MCP and, while playing, request the frame
    /// the wall clock wants as soon as the previous frame is on screen.
    /// Frames are skipped when the preview cannot keep up; playback never
    /// falls behind real time.
    pub(super) fn poll_animation(&mut self) {
        let now = Instant::now();
        if self.animation_state_due.is_none_or(|due| now >= due) {
            // An advance answer already carries the fresh state, and a frame
            // response already on its way will carry the next one, so
            // playback does not need the old 33 ms poll. This slower poll
            // only notices changes made by external ctl/MCP clients. It must
            // keep running while a frame is outstanding: a pause does not
            // move the pose generation, and a frame that never displays
            // would otherwise leave the desktop reporting stale playback.
            self.animation_state_due = Some(now + Duration::from_millis(100));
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
        let duration = self.animation_duration_seconds.unwrap_or(0.0);
        let last_frame = last_animation_frame(duration, fps);
        let Some((raw_frame, wanted)) = self.playback_wanted(now, fps, last_frame) else {
            return;
        };
        let finishing_non_looping = !self.animation_looping && wanted >= last_frame;
        if wanted == shown {
            if !finishing_non_looping {
                // The clock reached the same pose again (a whole loop).
                // Count the frames in between, and treat this pose as
                // current so the next request does not count it twice.
                if let Some(shown_absolute) = self.animation_shown_absolute
                    && raw_frame > shown_absolute
                {
                    self.add_dropped_frames(dropped_frames(shown_absolute, raw_frame));
                    self.animation_shown_absolute = Some(raw_frame);
                }
                return;
            }
            // The final pose of a non-looping run is already on screen
            // (a one-frame timeline, or the clock reached the end between
            // polls). Core clears `playing` when it sees an advance at the
            // last frame, so send it even though the pose does not change.
        } else if let Some(shown_absolute) = self.animation_shown_absolute
            && raw_frame > shown_absolute
        {
            self.add_dropped_frames(dropped_frames(shown_absolute, raw_frame));
        }
        let project = self.last_project["context"]["project"].clone();
        if !project.is_object() {
            return;
        }
        self.animation_pending_absolute = Some(raw_frame);
        match request(
            &self.core,
            Method::AnimationAdvance,
            json!({"project":project,"from_frame":shown,"to_frame":wanted}),
        ) {
            Ok(state) => {
                let generation_changed = self.apply_animation_state_value(&state, now);
                if generation_changed {
                    self.sync_preview_pose();
                } else {
                    self.animation_pending_absolute = None;
                }
                self.publish_animation_state(project, state, false);
            }
            Err(error) => {
                self.animation_pending_absolute = None;
                let _ = self.tx.send(Update::Status(error));
            }
        }
    }

    /// The absolute frame the playback clock wants now and its timeline
    /// frame. Loop wraps move the anchor to the exact boundary so the
    /// absolute count (and the dropped-frame count) keeps growing.
    fn playback_wanted(&mut self, now: Instant, fps: u32, last_frame: u64) -> Option<(u64, u64)> {
        self.animation_play_started_at?;
        if self.animation_looping {
            self.rebase_playback_loop(now, fps, last_frame);
        }
        let started_at = self.animation_play_started_at?;
        let elapsed = now.saturating_duration_since(started_at);
        let raw = self
            .animation_play_start_frame
            .saturating_add(elapsed_frames(elapsed, fps));
        let wanted = wanted_animation_frame(
            self.animation_play_start_frame,
            elapsed,
            fps,
            last_frame,
            self.animation_looping,
        );
        Some((raw, wanted))
    }

    /// Move the anchor to the most recent loop boundary without changing
    /// the absolute frame it maps to.
    fn rebase_playback_loop(&mut self, now: Instant, fps: u32, last_frame: u64) {
        let Some(started_at) = self.animation_play_started_at else {
            return;
        };
        let span = u128::from(last_frame) + 1;
        let start = u128::from(self.animation_play_start_frame);
        let raw = start.saturating_add(u128::from(elapsed_frames(
            now.saturating_duration_since(started_at),
            fps,
        )));
        let to_boundary = span - start % span;
        if raw < start + to_boundary {
            return;
        }
        let boundaries = 1 + (raw - (start + to_boundary)) / span;
        let advance = to_boundary + (boundaries - 1) * span;
        self.animation_play_start_frame = u64::try_from(start + advance).unwrap_or(u64::MAX);
        let nanos = advance.saturating_mul(1_000_000_000) / u128::from(fps.max(1));
        let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
        self.animation_play_started_at = started_at.checked_add(Duration::from_nanos(nanos));
    }

    fn add_dropped_frames(&mut self, dropped: u64) {
        if dropped == 0 {
            return;
        }
        self.animation_dropped_frames = self.animation_dropped_frames.saturating_add(dropped);
        let _ = self
            .tx
            .send(Update::AnimationDropped(self.animation_dropped_frames));
    }

    /// Fold a core animation state into the display's playback bookkeeping.
    /// Returns whether the pose generation moved, so the caller can start
    /// the matrix-only preview update.
    pub(super) fn apply_animation_state_value(&mut self, state: &Value, now: Instant) -> bool {
        let was_playing = self.animation_playing;
        let was_looping = self.animation_looping;
        let previous_frame = self.animation_frame;
        let previous_timeline = self.animation_timeline.clone();
        self.animation_timeline = state["timeline"].as_str().map(str::to_owned);
        self.animation_time_seconds = state["time_seconds"].as_f64().unwrap_or(0.0);
        self.animation_frame = state["frame"].as_u64().unwrap_or(0);
        self.animation_fps = state["fps"].as_u64().map(|fps| fps as u32);
        self.animation_duration_seconds = state["duration_seconds"].as_f64();
        self.animation_playing = state["playing"].as_bool().unwrap_or(false);
        self.animation_looping = state["looping"].as_bool().unwrap_or(false);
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
            self.animation_pending_absolute = None;
            self.animation_shown_absolute = None;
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
        let started = !was_playing && self.animation_playing;
        let stopped = was_playing && !self.animation_playing;
        // Disabling Loop after a wrap leaves the absolute anchor past the
        // last frame. Re-anchor to the current timeline frame so the rest
        // of this pass still plays instead of clamping to the end.
        let loop_disabled =
            was_looping && !self.animation_looping && was_playing && self.animation_playing;
        // A frame changed by someone else's command (ctl/MCP) starts a new
        // wall-clock anchor. Our own advance answers carry the pending
        // absolute frame, so they are not mistaken for an outside seek.
        let external_jump = was_playing
            && self.animation_playing
            && previous_frame != self.animation_frame
            && self.animation_pending_absolute.is_none();
        if started {
            self.animation_play_started_at = Some(now);
            self.animation_play_start_frame = self.animation_frame;
            self.animation_pending_absolute = None;
            self.animation_shown_absolute = (self.animation_shown_frame
                == Some(self.animation_frame))
            .then_some(self.animation_frame);
            if self.animation_dropped_frames != 0 {
                self.animation_dropped_frames = 0;
                let _ = self.tx.send(Update::AnimationDropped(0));
            }
        } else if stopped {
            self.animation_play_started_at = None;
            self.animation_pending_absolute = None;
        } else if external_jump {
            self.animation_play_started_at = Some(now);
            self.animation_play_start_frame = self.animation_frame;
            self.animation_pending_absolute = None;
            self.animation_shown_absolute = None;
        }
        if loop_disabled {
            self.animation_play_started_at = Some(now);
            self.animation_play_start_frame = self.animation_frame;
            self.animation_pending_absolute = None;
            self.animation_shown_absolute = (self.animation_shown_frame
                == Some(self.animation_frame))
            .then_some(self.animation_frame);
        }
        if !self.animation_playing {
            self.animation_play_started_at = None;
            self.animation_pending_absolute = None;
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

#[cfg(test)]
mod tests {
    use super::{dropped_frames, elapsed_frames, last_animation_frame, wanted_animation_frame};
    use std::time::Duration;

    #[test]
    fn elapsed_frames_floors_whole_frame_periods() {
        assert_eq!(elapsed_frames(Duration::from_millis(100), 24), 2);
        assert_eq!(elapsed_frames(Duration::from_millis(999), 24), 23);
        assert_eq!(elapsed_frames(Duration::from_secs(1), 24), 24);
        assert_eq!(elapsed_frames(Duration::from_secs(1), 0), 1);
    }

    #[test]
    fn wanted_frame_adds_elapsed_periods_to_the_start_frame() {
        assert_eq!(
            wanted_animation_frame(5, Duration::from_secs(1), 24, 100, false),
            29
        );
        assert_eq!(
            wanted_animation_frame(5, Duration::from_millis(500), 24, 100, false),
            17
        );
    }

    #[test]
    fn wanted_frame_clamps_to_the_last_frame() {
        assert_eq!(
            wanted_animation_frame(20, Duration::from_secs(1), 24, 23, false),
            23
        );
        assert_eq!(
            wanted_animation_frame(23, Duration::from_secs(10), 24, 23, false),
            23
        );
    }

    #[test]
    fn wanted_frame_wraps_when_looping() {
        assert_eq!(
            wanted_animation_frame(22, Duration::from_secs(1), 2, 23, true),
            0
        );
        assert_eq!(
            wanted_animation_frame(0, Duration::from_secs(1), 24, 23, true),
            0
        );
        assert_eq!(
            wanted_animation_frame(1, Duration::from_secs(1), 24, 23, true),
            1
        );
        // A jump over several loops uses the same modulo.
        assert_eq!(
            wanted_animation_frame(2, Duration::from_secs(2), 24, 23, true),
            2
        );
    }

    #[test]
    fn dropped_count_is_the_frames_strictly_between_shown_and_wanted() {
        assert_eq!(dropped_frames(0, 0), 0);
        assert_eq!(dropped_frames(0, 1), 0);
        assert_eq!(dropped_frames(0, 5), 4);
        assert_eq!(dropped_frames(5, 3), 0);
        // Absolute frames keep counting across a loop boundary.
        assert_eq!(dropped_frames(22, 24), 1);
        assert_eq!(dropped_frames(22, 48), 25);
    }

    #[test]
    fn last_frame_matches_the_core_arithmetic() {
        assert_eq!(last_animation_frame(1.0, 24), 23);
        assert_eq!(last_animation_frame(2.0, 24), 47);
        assert_eq!(last_animation_frame(0.0, 24), 0);
        assert_eq!(last_animation_frame(1.0, 0), 0);
    }
}
