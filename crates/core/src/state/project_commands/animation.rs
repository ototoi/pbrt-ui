//! Session-only animation timeline and playhead state.
use super::*;
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};

impl CoreState {
    pub(crate) fn animation_state(
        &self,
        project: &dto::ProjectRef,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let scene_id = self
            .projects
            .active
            .as_ref()
            .and_then(|active| active.session.active_scene());
        let session = &self.projects.animation;
        let prepared = session.prepared.as_ref();
        let diagnostics = prepared
            .map(|p| {
                let frame = p.sample(session.time_seconds);
                p.diagnostics()
                    .iter()
                    .cloned()
                    .chain(frame.diagnostics.iter().cloned())
                    .map(|diagnostic| wire_diagnostic(&diagnostic))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let timeline = session.timeline.map(|id| id.0);
        let duration = session.duration_seconds;
        let fps = session.fps;
        let frame = if duration.is_some() {
            Self::animation_frame_at(session.time_seconds, fps.unwrap_or(24))
        } else {
            0
        };
        let bindings = prepared
            .map(|prepared| {
                prepared
                    .binding_nodes()
                    .into_iter()
                    .map(|(binding, nodes)| protocol::commands::AnimationBinding {
                        binding,
                        nodes: nodes
                            .into_iter()
                            .map(|(id, kind, own_animator)| {
                                protocol::commands::AnimationBindingNode {
                                    id: id.to_string(),
                                    kind,
                                    own_animator,
                                }
                            })
                            .collect(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(protocol::commands::AnimationState {
            project: self
                .projects
                .reference()
                .ok_or_else(|| invalid("no active project"))?,
            scene_id: scene_id.map(|s| s.0),
            timeline,
            time_seconds: session.time_seconds,
            frame,
            fps,
            duration_seconds: duration,
            pose_generation: session.pose_generation,
            playing: session.playing,
            looping: session.looping,
            diagnostics: diagnostics
                .into_iter()
                .chain(session.prepare_error.iter().map(wire_diagnostic))
                .collect(),
            bindings,
            details: None,
        })
    }

    /// The current pose of one camera, evaluated at the session playhead.
    pub(crate) fn animation_camera(
        &self,
        project: &dto::ProjectRef,
        node: project::NodeId,
    ) -> Result<protocol::commands::AnimationCamera, ErrorPayload> {
        let (frame, _) = self.playhead_frame(project, node, |node| {
            matches!(
                node.data,
                project::NodeKind::Entity {
                    entity: project::EntityKind::Camera,
                    ..
                }
            )
            .then_some(())
            .ok_or_else(|| invalid("node is not a camera in the active scene"))
        })?;
        let camera_to_world = frame
            .camera_to_world
            .get(&node)
            .copied()
            .ok_or_else(|| invalid("camera pose is unavailable"))?;
        let fov_degrees = frame
            .fov_degrees
            .get(&node)
            .copied()
            .ok_or_else(|| invalid("camera fov is unavailable"))?;
        let session = &self.projects.animation;
        Ok(protocol::commands::AnimationCamera {
            camera_to_world: camera_to_world.0,
            fov_degrees,
            mirror: protocol::view::mirrors(&camera_to_world.0),
            time_seconds: session.time_seconds,
            pose_generation: session.pose_generation,
        })
    }

    /// One node's world matrix at the session playhead, for the gizmo.
    pub(crate) fn animation_node_world(
        &self,
        project: &dto::ProjectRef,
        node: project::NodeId,
    ) -> Result<protocol::commands::AnimationNodeWorld, ErrorPayload> {
        let (frame, animated) = self.playhead_frame(project, node, |_| Ok(()))?;
        // A camera's pose lives in its camera-to-world, not the node world.
        let world = frame
            .camera_to_world
            .get(&node)
            .or_else(|| frame.world_from_node.get(&node))
            .copied()
            .ok_or_else(|| invalid("node has no world transform"))?;
        let session = &self.projects.animation;
        Ok(protocol::commands::AnimationNodeWorld {
            world: world.0,
            animated,
            time_seconds: session.time_seconds,
            pose_generation: session.pose_generation,
        })
    }

    /// The active scene's pose at the playhead (the static base pose when no
    /// timeline is selected), after `check` accepts `node`; and whether a
    /// track moves `node`'s own transform.
    fn playhead_frame(
        &self,
        project: &dto::ProjectRef,
        node: project::NodeId,
        check: impl Fn(&project::Node) -> Result<(), ErrorPayload>,
    ) -> Result<(project::FramePose, bool), ErrorPayload> {
        self.projects.check(project)?;
        let active = self
            .projects
            .active
            .as_ref()
            .ok_or_else(|| invalid("no active project"))?;
        let scene_id = active
            .session
            .active_scene()
            .ok_or_else(|| invalid("no active scene"))?;
        let snapshot = active
            .session
            .snapshot()
            .with_scene(scene_id)
            .map_err(|_| ErrorPayload::new(ErrorCode::NotFound, "scene not found"))?;
        let view = snapshot
            .scene_view()
            .map_err(crate::project_io::project_error)?;
        check(
            view.scene
                .nodes
                .get(&node)
                .ok_or_else(|| invalid("node is not in the active scene"))?,
        )?;
        let session = &self.projects.animation;
        if session.timeline.is_some() && session.scene == Some(scene_id) {
            let prepared = session.prepared.as_ref().ok_or_else(|| {
                invalid("the selected animation timeline is not prepared")
                    .with_details(json!({"reason":"timeline_not_prepared"}))
            })?;
            return Ok((
                prepared.sample(session.time_seconds),
                prepared.transform_animated(node),
            ));
        }
        let timeline = project::AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 0.0,
            tracks: Vec::new(),
        };
        let frame = project::PreparedAnimation::prepare(&view, &timeline, &BTreeMap::new())
            .base_frame()
            .clone();
        Ok((frame, false))
    }

    /// Frame times are stored as `frame / fps`, which can multiply back to
    /// just under the integer (29 / 25 * 25 = 28.999…); the tolerance keeps
    /// the frame number stable across that round trip.
    pub(crate) fn animation_frame_at(time_seconds: f64, fps: u32) -> u64 {
        (time_seconds * f64::from(fps.max(1)) + 1e-6)
            .floor()
            .max(0.0) as u64
    }

    /// The poses an export or render writes for one timeline time: the
    /// frame's start and, for motion blur, the sample just before the next
    /// frame boundary.
    pub(crate) fn frame_poses(
        snapshot: &project::ProjectSnapshot,
        asset_root: Option<&str>,
        timeline_id: project::AssetId,
        time_seconds: f64,
    ) -> Result<pbrt_io::FramePoses, ErrorPayload> {
        if !snapshot.document().assets.contains_key(&timeline_id) {
            return Err(invalid("animation timeline not found")
                .with_details(json!({"reason":"timeline_not_found"})));
        }
        let (timeline, clips) = load_timeline_and_clips(snapshot, asset_root, timeline_id)?;
        let view = snapshot
            .scene_view()
            .map_err(crate::project_io::project_error)?;
        let prepared = project::PreparedAnimation::prepare(&view, &timeline, &clips);
        let duration = prepared.timeline_duration();
        Self::validate_animation_time(time_seconds, duration)?;
        let end_sample = Self::export_end_sample_time(time_seconds, prepared.fps(), duration);
        let (start, start_pose) = prepared.sample_export_with_pose(time_seconds);
        Ok(pbrt_io::FramePoses {
            start,
            end: Some(prepared.sample_export(end_sample)),
            world_from_node: start_pose.world_from_node,
            morph_weights: start_pose.morph_weights,
            expression_weights: start_pose.expression_weights,
        })
    }

    pub(crate) fn export_end_sample_time(
        time_seconds: f64,
        fps: u32,
        duration_seconds: f64,
    ) -> f64 {
        let fps = f64::from(fps.max(1));
        let frame = (time_seconds * fps).floor();
        let mut boundary = ((frame + 1.0) / fps).min(duration_seconds);
        if boundary <= time_seconds {
            let next = ((frame + 2.0) / fps).min(duration_seconds);
            boundary = if next > time_seconds {
                next
            } else {
                duration_seconds
            };
        }
        if boundary > time_seconds {
            boundary.next_down().max(time_seconds)
        } else {
            time_seconds
        }
    }

    pub(crate) fn validate_animation_time(
        time_seconds: f64,
        duration_seconds: f64,
    ) -> Result<(), ErrorPayload> {
        let valid = time_seconds.is_finite()
            && time_seconds >= 0.0
            && if duration_seconds == 0.0 {
                time_seconds == 0.0
            } else {
                time_seconds < duration_seconds
            };
        if valid {
            return Ok(());
        }
        Err(invalid(format!(
            "animation time must be finite, 0 <= time < {duration_seconds}"
        ))
        .with_details(json!({
            "reason":"invalid_time",
            "time_seconds":time_seconds,
            "duration_seconds":duration_seconds,
        })))
    }

    pub(crate) fn animation_last_frame(duration_seconds: f64, fps: u32) -> u64 {
        ((duration_seconds * f64::from(fps.max(1)) - 1e-6)
            .ceil()
            .max(0.0) as u64)
            .saturating_sub(1)
    }

    fn no_op_state(state: &mut protocol::commands::AnimationState, reason: &str) {
        state.details = Some(protocol::commands::AnimationStateDetails {
            reason: reason.to_owned(),
        });
    }

    pub(crate) fn animation_select_timeline(
        &mut self,
        project: &dto::ProjectRef,
        timeline: Option<project::AssetId>,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let Some(timeline_id) = timeline else {
            self.projects.animation.clear();
            let state = self.animation_state(project)?;
            self.emit_animation_changed(&state);
            return Ok(state);
        };
        // Validate everything first; failure must leave session state untouched.
        let (scene_id, snapshot, asset_root) = {
            let active = self
                .projects
                .active
                .as_mut()
                .ok_or_else(|| invalid("no active project"))?;
            let scene_id = active.session.active_scene().ok_or_else(|| {
                invalid("no active scene").with_details(json!({"reason":"no_active_scene"}))
            })?;
            let snapshot = active
                .session
                .snapshot()
                .with_scene(scene_id)
                .map_err(|_| ErrorPayload::new(ErrorCode::NotFound, "scene not found"))?;
            (scene_id, snapshot, active.asset_root.clone())
        };
        let (timeline, clips) =
            load_timeline_and_clips(&snapshot, asset_root.as_deref(), timeline_id)?;
        let view = snapshot
            .scene_view()
            .map_err(crate::project_io::project_error)?;
        let prepared = project::PreparedAnimation::prepare(&view, &timeline, &clips);
        let duration_seconds = prepared.timeline_duration();
        let fps = prepared.fps();
        // Keep PR1 diagnostics, but do not reject a usable timeline with an invalid bind.
        let previous_generation = self.projects.animation.pose_generation;
        self.projects.animation = AnimationSession {
            timeline: Some(timeline_id),
            prepared: Some(prepared),
            scene: Some(scene_id),
            time_seconds: 0.0,
            pose_generation: previous_generation.saturating_add(1),
            playing: false,
            looping: false,
            duration_seconds: Some(duration_seconds),
            fps: Some(fps),
            prepare_error: None,
        };
        let _ = scene_id;
        let state = self.animation_state(project)?;
        self.emit_animation_changed(&state);
        Ok(state)
    }

    pub(crate) fn animation_seek(
        &mut self,
        project: &dto::ProjectRef,
        time_seconds: f64,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let Some(prepared) = self.projects.animation.prepared.as_ref() else {
            return Err(invalid("no animation timeline selected")
                .with_details(json!({"reason":"no_timeline_selected"})));
        };
        let duration = prepared.timeline_duration();
        Self::validate_animation_time(time_seconds, duration)?;
        // Sample before mutating; invalid samples cannot partially move the playhead.
        let frame = prepared.sample(time_seconds);
        let _ = frame;
        self.projects.animation.time_seconds = time_seconds;
        self.projects.animation.pose_generation =
            self.projects.animation.pose_generation.saturating_add(1);
        self.projects.animation.playing = false;
        let state = self.animation_state(project)?;
        self.emit_animation_changed(&state);
        Ok(state)
    }

    pub(crate) fn animation_play(
        &mut self,
        project: &dto::ProjectRef,
        looping: bool,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let session = &mut self.projects.animation;
        if session.timeline.is_none() {
            return Err(invalid("no animation timeline selected")
                .with_details(json!({"reason":"no_timeline_selected"})));
        }
        if session.prepared.is_none() {
            return Err(invalid("the selected animation timeline is not prepared")
                .with_details(json!({"reason":"timeline_not_prepared"})));
        }
        let duration = session.duration_seconds.unwrap_or(0.0);
        if duration <= 0.0 {
            return Err(invalid("the selected animation timeline is empty")
                .with_details(json!({"reason":"empty_timeline"})));
        }
        let fps = session.fps.unwrap_or(24).max(1);
        let last_frame = Self::animation_last_frame(duration, fps);
        let current_frame = Self::animation_frame_at(session.time_seconds, fps);
        let mut changed = session.looping != looping;
        session.looping = looping;
        if current_frame >= last_frame {
            if session.time_seconds != 0.0 {
                session.time_seconds = 0.0;
                session.pose_generation = session.pose_generation.saturating_add(1);
            }
            changed = true;
        }
        if !session.playing {
            session.playing = true;
            changed = true;
        }
        let state = self.animation_state(project)?;
        if changed {
            self.emit_animation_changed(&state);
        }
        Ok(state)
    }

    pub(crate) fn animation_pause(
        &mut self,
        project: &dto::ProjectRef,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let was_playing = self.projects.animation.playing;
        self.projects.animation.playing = false;
        let state = self.animation_state(project)?;
        if was_playing {
            self.emit_animation_changed(&state);
        }
        Ok(state)
    }

    pub(crate) fn animation_advance(
        &mut self,
        project: &dto::ProjectRef,
        from_frame: u64,
        to_frame: Option<u64>,
    ) -> Result<protocol::commands::AnimationState, ErrorPayload> {
        self.projects.check(project)?;
        let session = &mut self.projects.animation;
        if !session.playing {
            let mut state = self.animation_state(project)?;
            Self::no_op_state(&mut state, "not_playing");
            return Ok(state);
        }
        let fps = session.fps.unwrap_or(24).max(1);
        let current_frame = Self::animation_frame_at(session.time_seconds, fps);
        if current_frame != from_frame {
            let mut state = self.animation_state(project)?;
            Self::no_op_state(&mut state, "stale_frame");
            return Ok(state);
        }
        let duration = session.duration_seconds.unwrap_or(0.0);
        let last_frame = Self::animation_last_frame(duration, fps);
        let Some(target) = to_frame else {
            let next_frame = from_frame.saturating_add(1);
            if next_frame > last_frame {
                if session.looping {
                    session.time_seconds = 0.0;
                    session.pose_generation = session.pose_generation.saturating_add(1);
                } else {
                    if current_frame != last_frame {
                        session.time_seconds = last_frame as f64 / f64::from(fps);
                        session.pose_generation = session.pose_generation.saturating_add(1);
                    }
                    session.playing = false;
                }
            } else {
                session.time_seconds = next_frame as f64 / f64::from(fps);
                session.pose_generation = session.pose_generation.saturating_add(1);
            }
            let state = self.animation_state(project)?;
            self.emit_animation_changed(&state);
            return Ok(state);
        };
        // Wall-clock playback asks for the frame the clock wants. It may
        // skip frames; the target is clamped to the end, or wrapped when
        // looping, exactly like the one-frame advance above.
        let target = if session.looping {
            target % last_frame.saturating_add(1).max(1)
        } else {
            target.min(last_frame)
        };
        if !session.looping && target >= last_frame {
            if current_frame != last_frame {
                session.time_seconds = last_frame as f64 / f64::from(fps);
                session.pose_generation = session.pose_generation.saturating_add(1);
            }
            session.playing = false;
        } else if target == current_frame {
            return self.animation_state(project);
        } else {
            session.time_seconds = target as f64 / f64::from(fps);
            session.pose_generation = session.pose_generation.saturating_add(1);
        }
        let state = self.animation_state(project)?;
        self.emit_animation_changed(&state);
        Ok(state)
    }

    fn emit_animation_changed(&mut self, state: &protocol::commands::AnimationState) {
        self.emit(
            "animation.changed",
            state.scene_id,
            None,
            serde_json::to_value(state).unwrap_or(serde_json::Value::Null),
        );
    }

    /// Re-prepare a selected timeline from the newest project revision without
    /// changing selection, playhead, or session identity. A payload/preparation
    /// failure keeps selection and reports a diagnostic instead of silently
    /// dropping to an unprepared timeline.
    pub(crate) fn reprepare_selected_animation(&mut self) {
        // Any edit that rebuilds the selected plan interrupts playback; the
        // playhead stays valid in the new duration.
        self.projects.animation.playing = false;
        let Some(timeline_id) = self.projects.animation.timeline else {
            return;
        };
        // The timeline itself is gone (deleted, or its creation undone): there
        // is nothing left to show, so drop the selection rather than report it.
        let timeline_exists = self.projects.active.as_ref().is_some_and(|active| {
            active
                .session
                .snapshot()
                .document()
                .assets
                .contains_key(&timeline_id)
        });
        if !timeline_exists {
            let pose_generation = self.projects.animation.pose_generation.saturating_add(1);
            self.projects.animation = super::AnimationSession {
                pose_generation,
                ..Default::default()
            };
            return;
        }
        let scene_id = self.projects.animation.scene.or_else(|| {
            self.projects
                .active
                .as_ref()
                .and_then(|active| active.session.active_scene())
        });
        let Some(scene_id) = scene_id else {
            self.projects.animation.prepared = None;
            self.projects.animation.prepare_error = Some(project::AnimationDiagnostic {
                code: "animation_reprepare_failed".into(),
                message: "selected animation scene is unavailable".into(),
                node: None,
                binding: None,
                target_path: Vec::new(),
                property: None,
                track: None,
                clip: None,
            });
            return;
        };
        let snapshot_and_root = self
            .projects
            .active
            .as_ref()
            .map(|active| (active.session.snapshot(), active.asset_root.clone()));
        let result = (|| -> Result<(project::PreparedAnimation, f64, u32), ErrorPayload> {
            let (snapshot, asset_root) =
                snapshot_and_root.ok_or_else(|| invalid("no active project"))?;
            let snapshot = snapshot
                .with_scene(scene_id)
                .map_err(|_| ErrorPayload::new(ErrorCode::NotFound, "scene not found"))?;
            let (timeline, clips) =
                load_timeline_and_clips(&snapshot, asset_root.as_deref(), timeline_id)?;
            let view = snapshot
                .scene_view()
                .map_err(crate::project_io::project_error)?;
            let prepared = project::PreparedAnimation::prepare(&view, &timeline, &clips);
            let duration = prepared.timeline_duration();
            let fps = prepared.fps();
            Ok((prepared, duration, fps))
        })();
        match result {
            Ok((prepared, duration, fps)) => {
                self.projects.animation.prepared = Some(prepared);
                self.projects.animation.duration_seconds = Some(duration);
                self.projects.animation.fps = Some(fps);
                self.projects.animation.prepare_error = None;
                // A rebuilt plan can pose differently (or only gain a track), and
                // clients refresh the timeline when the generation moves.
                self.projects.animation.pose_generation =
                    self.projects.animation.pose_generation.saturating_add(1);
                let time = self.projects.animation.time_seconds;
                if duration <= 0.0 {
                    self.projects.animation.time_seconds = 0.0;
                } else if !time.is_finite() || time >= duration {
                    let last_frame = Self::animation_last_frame(duration, fps);
                    self.projects.animation.time_seconds =
                        last_frame as f64 / f64::from(fps.max(1));
                }
            }
            Err(error) => {
                self.projects.animation.prepared = None;
                self.projects.animation.prepare_error = Some(project::AnimationDiagnostic {
                    code: "animation_reprepare_failed".into(),
                    message: error.message,
                    node: None,
                    binding: None,
                    target_path: Vec::new(),
                    property: None,
                    track: None,
                    clip: None,
                });
            }
        }
    }

    /// Rebuild the prepared plan from a current snapshot; seeking never rebuilds geometry.
    pub(crate) fn prepared_animation_for_capture(
        &mut self,
        scene: protocol::SceneId,
        snapshot: &project::ProjectSnapshot,
    ) -> Result<Option<(Box<project::PreparedAnimation>, f64)>, ErrorPayload> {
        let Some(timeline_id) = self.projects.animation.timeline else {
            return Ok(None);
        };
        // Reuse the already-prepared plan for this activation and revision.
        if self.projects.animation.scene == Some(project::SceneId(scene))
            && self.projects.animation.prepare_error.is_none()
            && let Some(prepared) = self.projects.animation.prepared.clone()
        {
            return Ok(Some((
                Box::new(prepared),
                self.projects.animation.time_seconds,
            )));
        }
        let asset_root = self
            .projects
            .active
            .as_ref()
            .and_then(|active| active.asset_root.clone());
        let (timeline, clips) =
            load_timeline_and_clips(snapshot, asset_root.as_deref(), timeline_id)?;
        let view = snapshot
            .scene_view()
            .map_err(crate::project_io::project_error)?;
        Ok(Some((
            Box::new(project::PreparedAnimation::prepare(
                &view, &timeline, &clips,
            )),
            self.projects.animation.time_seconds,
        )))
    }
}

pub(crate) fn load_timeline_and_clips(
    snapshot: &project::ProjectSnapshot,
    asset_root: Option<&str>,
    timeline_id: project::AssetId,
) -> Result<
    (
        project::AnimationTimeline,
        BTreeMap<project::AssetId, project::AnimationClip>,
    ),
    ErrorPayload,
> {
    let document = snapshot.document();
    let timeline_asset = document.assets.get(&timeline_id).ok_or_else(|| {
        ErrorPayload::new(ErrorCode::NotFound, "animation timeline asset not found")
    })?;
    if timeline_asset.media_type != project::TIMELINE_MEDIA_TYPE {
        return Err(invalid("asset is not an animation timeline"));
    }
    let timeline_bytes = read_animation_asset(snapshot, asset_root, timeline_id)?;
    let timeline: project::AnimationTimeline = serde_json::from_slice(&timeline_bytes)
        .map_err(|e| invalid(format!("invalid animation timeline payload: {e}")))?;
    if timeline.format != 1 {
        return Err(invalid("unsupported animation timeline payload format"));
    }
    let mut clips = BTreeMap::new();
    for id in timeline
        .tracks
        .iter()
        .flat_map(|track| track.placements.iter().map(|p| p.clip))
        .collect::<BTreeSet<_>>()
    {
        let clip_asset = document.assets.get(&id).ok_or_else(|| {
            ErrorPayload::new(ErrorCode::NotFound, "animation clip asset not found")
        })?;
        if clip_asset.media_type != project::CLIP_MEDIA_TYPE {
            return Err(invalid("timeline reference is not an animation clip"));
        }
        let bytes = read_animation_asset(snapshot, asset_root, id)?;
        let clip: project::AnimationClip = serde_json::from_slice(&bytes)
            .map_err(|e| invalid(format!("invalid animation clip payload: {e}")))?;
        clip.validate().map_err(crate::project_io::project_error)?;
        clips.insert(id, clip);
    }
    timeline
        .validate(&clips)
        .map_err(crate::project_io::project_error)?;
    Ok((timeline, clips))
}

fn read_animation_asset(
    snapshot: &project::ProjectSnapshot,
    asset_root: Option<&str>,
    id: project::AssetId,
) -> Result<Vec<u8>, ErrorPayload> {
    let asset = snapshot
        .document()
        .assets
        .get(&id)
        .ok_or_else(|| ErrorPayload::new(ErrorCode::NotFound, "animation asset not found"))?;
    let path = if let Some(lease) = snapshot.payload_by(id) {
        lease.path().to_path_buf()
    } else if let Some(root) = asset_root {
        snapshot
            .folder_asset_path(std::path::Path::new(root), id)
            .map_err(crate::project_io::project_error)?
    } else {
        return Err(ErrorPayload::new(
            ErrorCode::NotFound,
            format!("asset bytes for {} are unavailable", asset.location),
        ));
    };
    let file = std::fs::File::open(&path)
        .map_err(|e| ErrorPayload::new(ErrorCode::IoError, e.to_string()))?;
    let metadata_len = file
        .metadata()
        .map_err(|e| ErrorPayload::new(ErrorCode::IoError, e.to_string()))?
        .len();
    if metadata_len > project::MAX_ANIMATION_ASSET_BYTES {
        return Err(ErrorPayload::new(
            ErrorCode::InvalidRequest,
            "animation payload exceeds 16 MiB",
        ));
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(project::MAX_ANIMATION_ASSET_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ErrorPayload::new(ErrorCode::IoError, e.to_string()))?;
    if bytes.len() as u64 != asset.size
        || format!("{:x}", sha2::Sha256::digest(&bytes)) != asset.sha256
    {
        return Err(ErrorPayload::new(
            ErrorCode::InvalidRequest,
            format!(
                "asset {} does not match its recorded size/hash",
                asset.location
            ),
        ));
    }
    if bytes.len() as u64 > project::MAX_ANIMATION_ASSET_BYTES {
        return Err(ErrorPayload::new(
            ErrorCode::InvalidRequest,
            "animation payload exceeds 16 MiB",
        ));
    }
    Ok(bytes)
}

pub(crate) fn wire_diagnostic(
    diagnostic: &project::AnimationDiagnostic,
) -> protocol::commands::AnimationDiagnostic {
    protocol::commands::AnimationDiagnostic {
        code: diagnostic.code.clone(),
        message: diagnostic.message.clone(),
        node: diagnostic.node.map(|n| n.to_string()),
        binding: diagnostic.binding.clone(),
        target_path: diagnostic.target_path.clone(),
        property: diagnostic.property.map(|p| {
            match p {
                project::AnimationProperty::Translation => "translation",
                project::AnimationProperty::Rotation => "rotation",
                project::AnimationProperty::Scale => "scale",
                project::AnimationProperty::Fov => "fov",
                project::AnimationProperty::MorphWeights => "morph_weights",
                project::AnimationProperty::Expression => "expression",
                project::AnimationProperty::Active => "active",
            }
            .into()
        }),
        track: diagnostic.track.clone(),
        clip: diagnostic.clip.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::CoreState;

    #[test]
    fn export_end_sample_time_uses_the_next_boundary_not_frame_rounding() {
        assert_eq!(
            CoreState::export_end_sample_time(0.9999999, 1, 3.0),
            1.0f64.next_down()
        );
        let canonical = 29.0 / 25.0;
        assert_eq!(
            CoreState::export_end_sample_time(canonical, 25, 2.0),
            (30.0f64 / 25.0).next_down()
        );
    }

    #[test]
    fn export_end_sample_time_handles_zero_and_huge_ranges() {
        assert_eq!(CoreState::export_end_sample_time(0.0, 24, 0.0), 0.0);
        let end = CoreState::export_end_sample_time(1e20, 1, 1e300);
        assert!(end.is_finite() && end > 1e20, "{end}");
    }
}
