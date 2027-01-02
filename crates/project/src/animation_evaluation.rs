//! Prepared scene-node animation evaluation.
//!
//! A prepared plan owns a static base snapshot. Every sample starts again from
//! that base; interpolated matrices are never fed back into later samples.
use crate::math::{Mat4, inverse};
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod animation_preview;

pub use animation_preview::{
    animation_delta, apply_bounds_to_preview, apply_frame_to_preview, apply_pose_to_preview,
    draws_world_bounds, hide_inactive_in_preview, placed_bounds,
};

const EPSILON: f64 = 1e-9;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseTrs {
    pub translation: [f64; 3],
    /// glTF order: x, y, z, w.
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationDiagnostic {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<AnimationProperty>,
    /// The timeline track's display name, when the problem belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    /// The clip's display name, when the problem belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
}

impl AnimationDiagnostic {
    fn with_track(mut self, track: impl Into<String>) -> Self {
        self.track = Some(track.into());
        self
    }

    fn with_clip(mut self, clip: impl Into<String>) -> Self {
        self.clip = Some(clip.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FramePose {
    pub world_from_node: BTreeMap<NodeId, Mat4>,
    pub world_from_light: BTreeMap<NodeId, Mat4>,
    pub camera_to_world: BTreeMap<NodeId, Mat4>,
    pub fov_degrees: BTreeMap<NodeId, f64>,
    pub morph_weights: BTreeMap<NodeId, Vec<f32>>,
    pub expression_weights: BTreeMap<NodeId, BTreeMap<String, f32>>,
    /// Keyed active flags; a node absent here keeps its own `active`.
    pub active: BTreeMap<NodeId, bool>,
    pub diagnostics: Vec<AnimationDiagnostic>,
}

/// One animated transform run as an export replacement: the scope holding the
/// run, the transform nodes to replace, and the local matrix at the sample
/// time. The first transform node receives the replacement; the remaining
/// nodes are omitted.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportTarget {
    pub scope: NodeId,
    pub transform_ids: Vec<NodeId>,
    pub local: Mat4,
    /// The animated node and its injection point in `scope`. They let the
    /// writer handle targets that have no transform run to replace.
    pub node: NodeId,
    pub run_start: usize,
    /// Whether `local` belongs to the node alone and must be emitted in an
    /// attribute scope, so it does not leak into following siblings.
    pub isolate_local: bool,
}

/// The exportable pose of one frame: every target's local replacement plus
/// the render camera's world pose and vertical fov.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportFrame {
    pub targets: Vec<ExportTarget>,
    pub camera_to_world: Mat4,
    pub fov_degrees: f64,
    /// Keyed active flags; a node absent here keeps its own `active`.
    pub active: BTreeMap<NodeId, bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
struct Components {
    translation: bool,
    rotation: bool,
    scale: bool,
}

#[derive(Clone, Debug)]
struct PreparedTarget {
    node: NodeId,
    binding: String,
    target_path: Vec<String>,
    scope: NodeId,
    run_start: usize,
    transform_ids: Vec<NodeId>,
    base_local: Mat4,
    base_trs: Option<LocalTrs>,
    invalid_rotation_scale: bool,
    /// False when the transform cannot be replaced: only sources that move
    /// nothing (active, morph weights, expressions) are here then.
    movable: bool,
    sources: Vec<PreparedSource>,
}

#[derive(Clone, Debug)]
struct PreparedSource {
    track_index: usize,
    placement_index: usize,
    channel: AnimationChannel,
    /// MorphWeights only: the shapes the weights drive.
    morph_shapes: Vec<NodeId>,
}

#[derive(Clone, Debug)]
struct PreparedPlacement {
    #[allow(dead_code)]
    id: uuid::Uuid,
    clip: AnimationClip,
    clip_name: String,
    start_seconds: f64,
    source_start_seconds: f64,
    duration_seconds: f64,
    hold: bool,
}

#[derive(Clone, Debug)]
struct PreparedTrack {
    binding: String,
    name: String,
    placements: Vec<PreparedPlacement>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ConflictKey {
    node: NodeId,
    property: AnimationProperty,
    /// Expression channels on one group conflict only per expression.
    expression: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct LocalTrs {
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct PreparedAnimation {
    document: ProjectDocument,
    scene_id: SceneId,
    base_world: BTreeMap<NodeId, Mat4>,
    base_frame: FramePose,
    targets: Vec<PreparedTarget>,
    tracks: Vec<PreparedTrack>,
    conflicts: BTreeMap<ConflictKey, Vec<(f64, f64)>>,
    diagnostics: Vec<AnimationDiagnostic>,
    timeline_duration: f64,
    fps: u32,
    last_sample: LastSample,
}

/// The last [`PreparedAnimation::sample`], so the preview and the gizmo
/// asking for the same playhead evaluate the scene once.
#[derive(Debug, Default)]
struct LastSample(std::sync::Mutex<Option<(u64, FramePose)>>);

impl Clone for LastSample {
    fn clone(&self) -> Self {
        Self::default()
    }
}

pub type BindingNodeInfo = (NodeId, String, bool);

impl PreparedAnimation {
    pub fn prepare(
        view: &SceneView<'_>,
        timeline: &AnimationTimeline,
        clips: &BTreeMap<AssetId, AnimationClip>,
    ) -> Self {
        let mut diagnostics = Vec::new();
        let base_evaluated = match evaluate(view) {
            Ok(evaluated) => evaluated,
            Err(error) => {
                diagnostics.push(diag(
                    "animation_base_evaluation_failed",
                    format!("base scene cannot be evaluated: {error}"),
                    None,
                    None,
                    Vec::new(),
                    None,
                ));
                return Self::empty(view, timeline, diagnostics);
            }
        };
        let mut tracks = Vec::new();
        let timeline_valid = timeline.format == 1
            && timeline.fps > 0
            && timeline.duration_seconds.is_finite()
            && timeline.duration_seconds >= 0.0;
        if !timeline_valid {
            diagnostics.push(diag(
                "animation_timeline_invalid",
                "unsupported or invalid timeline payload".into(),
                None,
                None,
                Vec::new(),
                None,
            ));
        }
        if let Err(error) = timeline.validate(clips) {
            diagnostics.push(diag(
                "animation_timeline_invalid",
                error.to_string(),
                None,
                None,
                Vec::new(),
                None,
            ));
        }

        for track in &timeline.tracks {
            let track_name = track_display_name(track);
            let matching: Vec<&Node> = view
                .scene
                .nodes
                .values()
                .filter(|node| {
                    effective_binding(view.scene, view.document, node)
                        .is_some_and(|binding| binding == track.binding)
                        && animation_target_kind(&node.data)
                })
                .collect();
            if matching.is_empty() {
                diagnostics.push(
                    diag(
                        "animation_binding_unresolved",
                        format!(
                            "no scene node uses the Animator binding {:?}",
                            track.binding
                        ),
                        None,
                        Some(track.binding.clone()),
                        Vec::new(),
                        None,
                    )
                    .with_track(track_name.clone()),
                );
            }
            let mut placements = Vec::new();
            for placement in &track.placements {
                let clip_name = clip_display_name(view.document, placement.clip);
                let context = |diagnostic: AnimationDiagnostic| {
                    diagnostic
                        .with_track(track_name.clone())
                        .with_clip(clip_name.clone())
                };
                let Some(clip_asset) = view.document.assets.get(&placement.clip) else {
                    diagnostics.push(context(diag(
                        "animation_clip_missing",
                        "the clip is missing from the project".into(),
                        None,
                        Some(track.binding.clone()),
                        Vec::new(),
                        None,
                    )));
                    continue;
                };
                if clip_asset.media_type != CLIP_MEDIA_TYPE {
                    diagnostics.push(context(diag(
                        "animation_clip_invalid",
                        "the referenced file is not an animation clip".into(),
                        None,
                        Some(track.binding.clone()),
                        Vec::new(),
                        None,
                    )));
                    continue;
                }
                let Some(clip) = clips.get(&placement.clip) else {
                    diagnostics.push(context(diag(
                        "animation_clip_missing",
                        "the clip data is unavailable".into(),
                        None,
                        Some(track.binding.clone()),
                        Vec::new(),
                        None,
                    )));
                    continue;
                };
                if clip.validate().is_err() {
                    diagnostics.push(context(diag(
                        "animation_clip_invalid",
                        "the clip data is invalid".into(),
                        None,
                        Some(track.binding.clone()),
                        Vec::new(),
                        None,
                    )));
                    continue;
                }
                placements.push(PreparedPlacement {
                    id: placement.id,
                    clip: clip.clone(),
                    clip_name,
                    start_seconds: placement.start_seconds,
                    source_start_seconds: placement.source_start_seconds,
                    duration_seconds: placement.duration_seconds,
                    hold: placement.hold,
                });
            }
            tracks.push(PreparedTrack {
                binding: track.binding.clone(),
                name: track_name,
                placements,
            });
        }

        let scene_nodes = &view.scene.nodes;
        let mut targets: Vec<PreparedTarget> = Vec::new();
        let mut target_keys = BTreeSet::new();
        for (track_index, track) in tracks.iter().enumerate() {
            let matching: Vec<NodeId> = scene_nodes
                .values()
                .filter(|node| {
                    effective_binding(view.scene, view.document, node)
                        .is_some_and(|binding| binding == track.binding)
                        && animation_target_kind(&node.data)
                })
                .map(|node| node.id)
                .collect();
            for animator_node in matching {
                for (placement_index, placement) in track.placements.iter().enumerate() {
                    let context = |diagnostic: AnimationDiagnostic| {
                        diagnostic
                            .with_track(track.name.clone())
                            .with_clip(placement.clip_name.clone())
                    };
                    for channel in &placement.clip.channels {
                        let Some(target) =
                            resolve_target_path(view.scene, animator_node, &channel.target_path)
                        else {
                            diagnostics.push(context(diag(
                                "animation_target_unresolved",
                                format!(
                                    "cannot resolve target {} from Animator {:?}",
                                    target_path_text(&channel.target_path),
                                    scene_nodes
                                        .get(&animator_node)
                                        .map(|n| n.label.as_str())
                                        .unwrap_or("unknown"),
                                ),
                                Some(animator_node),
                                Some(track.binding.clone()),
                                channel.target_path.clone(),
                                Some(channel.property),
                            )));
                            continue;
                        };
                        if !target_keys.insert((
                            target,
                            track.binding.clone(),
                            channel.target_path.clone(),
                            channel.property,
                        )) {
                            // Same channel reached twice is checked by `conflicts`.
                        }
                        if channel.property == AnimationProperty::Expression
                            && !channel.target_path.is_empty()
                        {
                            diagnostics.push(context(diag(
                                "animation_expression_target_invalid",
                                "expression channels must target the Animator node itself".into(),
                                Some(target),
                                Some(track.binding.clone()),
                                channel.target_path.clone(),
                                Some(channel.property),
                            )));
                            continue;
                        }
                        if channel.property == AnimationProperty::Fov {
                            let camera_implementation =
                                scene_nodes.get(&target).and_then(|node| match &node.data {
                                    NodeKind::Entity {
                                        entity: EntityKind::Camera,
                                        implementation,
                                        ..
                                    } => Some(implementation.as_str()),
                                    _ => None,
                                });
                            match camera_implementation {
                                Some("perspective") => {}
                                Some(_) => {
                                    diagnostics.push(context(diag(
                                        "animation_fov_non_perspective",
                                        "the fov channel targets a camera that is not perspective; the channel is ignored"
                                            .into(),
                                        Some(target),
                                        Some(track.binding.clone()),
                                        channel.target_path.clone(),
                                        Some(channel.property),
                                    )));
                                    continue;
                                }
                                None => {
                                    diagnostics.push(context(diag(
                                        "animation_fov_target_not_camera",
                                        "the fov channel target is not a camera; the channel is ignored"
                                            .into(),
                                        Some(target),
                                        Some(track.binding.clone()),
                                        channel.target_path.clone(),
                                        Some(channel.property),
                                    )));
                                    continue;
                                }
                            }
                        }
                        let morph_shapes = if channel.property == AnimationProperty::MorphWeights {
                            let count = channel.keys.first().map_or(0, |key| key.value.len());
                            let shapes = morph_shapes(scene_nodes, target, count);
                            if shapes.is_empty() {
                                diagnostics.push(context(diag(
                                    "animation_morph_target_invalid",
                                    "the morph weight channel reaches no shape with that many morph targets; the channel is ignored"
                                        .into(),
                                    Some(target),
                                    Some(track.binding.clone()),
                                    channel.target_path.clone(),
                                    Some(channel.property),
                                )));
                                continue;
                            }
                            shapes
                        } else {
                            Vec::new()
                        };
                        let source = PreparedSource {
                            track_index,
                            placement_index,
                            channel: channel.clone(),
                            morph_shapes,
                        };
                        let moves = !matches!(
                            channel.property,
                            AnimationProperty::Active
                                | AnimationProperty::MorphWeights
                                | AnimationProperty::Expression
                        );
                        if let Some(existing) = targets
                            .iter_mut()
                            .find(|t| t.node == target && (t.movable || !moves))
                        {
                            existing.sources.push(source);
                            continue;
                        }
                        match prepare_target(
                            view.scene,
                            &base_evaluated,
                            animator_node,
                            target,
                            &track.binding,
                            &channel.target_path,
                        ) {
                            Ok(mut target_data) => {
                                target_data.sources.push(source);
                                targets.push(target_data);
                            }
                            Err(_) if !moves => targets.push(PreparedTarget {
                                node: target,
                                binding: track.binding.clone(),
                                target_path: channel.target_path.clone(),
                                scope: target,
                                run_start: 0,
                                transform_ids: Vec::new(),
                                base_local: Mat4::identity(),
                                base_trs: None,
                                invalid_rotation_scale: false,
                                movable: false,
                                sources: vec![source],
                            }),
                            Err(message) => diagnostics.push(context(diag(
                                "animation_target_invalid",
                                message,
                                Some(target),
                                Some(track.binding.clone()),
                                channel.target_path.clone(),
                                Some(channel.property),
                            ))),
                        }
                    }
                }
            }
        }

        let conflicts = find_conflicts(view.scene, view.document, &tracks, &mut diagnostics);
        let base_frame = frame_from_evaluated(view.scene, &base_evaluated);
        let base_world = view
            .scene
            .nodes
            .keys()
            .filter_map(|id| base_world(&base_evaluated, view.scene, *id).map(|m| (*id, m)))
            .collect();
        Self {
            document: view.document.clone(),
            scene_id: view.scene.id,
            base_world,
            base_frame,
            targets,
            tracks,
            conflicts,
            diagnostics,
            timeline_duration: timeline.duration_seconds,
            fps: timeline.fps.max(1),
            last_sample: LastSample::default(),
        }
        .with_target_diagnostics()
    }

    fn empty(
        view: &SceneView<'_>,
        timeline: &AnimationTimeline,
        diagnostics: Vec<AnimationDiagnostic>,
    ) -> Self {
        Self {
            document: view.document.clone(),
            scene_id: view.scene.id,
            base_world: BTreeMap::new(),
            base_frame: FramePose::default(),
            targets: Vec::new(),
            tracks: Vec::new(),
            conflicts: BTreeMap::new(),
            diagnostics,
            timeline_duration: timeline.duration_seconds,
            fps: timeline.fps.max(1),
            last_sample: LastSample::default(),
        }
    }

    fn with_target_diagnostics(mut self) -> Self {
        let mut extra = Vec::new();
        for target in &self.targets {
            if target.invalid_rotation_scale && self.target_needs_rotation_scale(target) {
                let label = node_display_name(&self.document, self.scene_id, target.node);
                let mut diagnostic = diag(
                    "animation_base_trs_unavailable",
                    format!(
                        "the base rotation/scale of {label:?} cannot be restored; rotation/scale animation is disabled"
                    ),
                    Some(target.node),
                    Some(target.binding.clone()),
                    target.target_path.clone(),
                    None,
                );
                if let Some(source) = target.sources.first()
                    && let Some(track) = self.tracks.get(source.track_index)
                    && let Some(placement) = track.placements.get(source.placement_index)
                {
                    diagnostic = diagnostic
                        .with_track(track.name.clone())
                        .with_clip(placement.clip_name.clone());
                }
                extra.push(diagnostic);
            }
        }
        self.diagnostics.extend(extra);
        self
    }

    fn target_needs_rotation_scale(&self, target: &PreparedTarget) -> bool {
        let Some(scene) = self.document.scene(Some(self.scene_id)) else {
            return false;
        };
        self.tracks.iter().any(|track| {
            track.placements.iter().any(|placement| {
                placement.clip.channels.iter().any(|channel| {
                    matches!(
                        channel.property,
                        AnimationProperty::Rotation | AnimationProperty::Scale
                    )
                })
            }) && matching_animators_from_scene(scene, &self.document, &track.binding)
                .into_iter()
                .any(|animator| {
                    resolve_target_path(scene, animator, &target.target_path)
                        .is_some_and(|resolved| resolved == target.node)
                })
        })
    }

    pub fn diagnostics(&self) -> &[AnimationDiagnostic] {
        &self.diagnostics
    }

    pub fn base_frame(&self) -> &FramePose {
        &self.base_frame
    }

    /// Track bindings and the scene nodes each one resolves to, for the
    /// Timeline panel's key controls. The bool reports whether the node carries
    /// the binding itself rather than inheriting it from a definition.
    pub fn binding_nodes(&self) -> Vec<(String, Vec<BindingNodeInfo>)> {
        let Some(scene) = self.document.scene(Some(self.scene_id)) else {
            return Vec::new();
        };
        self.tracks
            .iter()
            .map(|track| {
                let nodes = matching_animators_from_scene(scene, &self.document, &track.binding)
                    .into_iter()
                    .filter_map(|id| {
                        let node = scene.nodes.get(&id)?;
                        let kind = match &node.data {
                            NodeKind::Scope {
                                scope: ScopeKind::Attribute | ScopeKind::Transform,
                                ..
                            } => "group",
                            NodeKind::Entity { entity, .. } => match entity {
                                EntityKind::Shape => "shape",
                                EntityKind::Light => "light",
                                EntityKind::AreaLight => "area_light",
                                EntityKind::Camera => "camera",
                            },
                            NodeKind::Instance { .. } => "instance",
                            _ => return None,
                        };
                        let own_animator = node
                            .animator
                            .as_ref()
                            .is_some_and(|animator| animator.binding == track.binding);
                        Some((id, kind.to_owned(), own_animator))
                    })
                    .collect();
                (track.binding.clone(), nodes)
            })
            .collect()
    }

    pub fn is_preview_target(&self, id: NodeId) -> bool {
        self.document
            .scene(Some(self.scene_id))
            .and_then(|scene| scene.nodes.get(&id))
            .is_some_and(|node| {
                matches!(
                    node.data,
                    NodeKind::Instance { .. }
                        | NodeKind::Entity {
                            entity: EntityKind::Shape | EntityKind::Light,
                            ..
                        }
                )
            })
    }

    pub fn is_preview_light_target(&self, id: NodeId) -> bool {
        self.document
            .scene(Some(self.scene_id))
            .and_then(|scene| scene.nodes.get(&id))
            .is_some_and(|node| {
                matches!(
                    node.data,
                    NodeKind::Entity {
                        entity: EntityKind::Light,
                        ..
                    }
                ) || (matches!(
                    node.data,
                    NodeKind::Entity {
                        entity: EntityKind::Shape,
                        ..
                    }
                ) && self.base_frame.world_from_light.contains_key(&id))
            })
    }

    pub fn base_world(&self) -> &BTreeMap<NodeId, Mat4> {
        &self.base_world
    }

    pub fn timeline_duration(&self) -> f64 {
        self.timeline_duration
    }

    pub fn render_camera(&self) -> Option<NodeId> {
        self.document
            .scene(Some(self.scene_id))
            .and_then(|scene| scene.render_camera)
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Whether a track moves `id`'s own transform (translation, rotation or
    /// scale), as opposed to only an ancestor's: a track on the node itself,
    /// or one that replaces the transform nodes the node's local is made of
    /// (a group's leading ones, an entity's preceding siblings).
    pub fn transform_animated(&self, id: NodeId) -> bool {
        let own = self.local_transform_nodes(id);
        self.targets.iter().any(|target| {
            (target.node == id || target.transform_ids.iter().any(|t| own.contains(t)))
                && target.sources.iter().any(|source| {
                    matches!(
                        source.channel.property,
                        AnimationProperty::Translation
                            | AnimationProperty::Rotation
                            | AnimationProperty::Scale
                    )
                })
        })
    }

    /// The transform state nodes `id`'s local transform is made of.
    fn local_transform_nodes(&self, id: NodeId) -> Vec<NodeId> {
        let Some(scene) = self.document.scene(Some(self.scene_id)) else {
            return Vec::new();
        };
        let scope_children = |node: NodeId| match scene.nodes.get(&node).map(|node| &node.data) {
            Some(NodeKind::Scope { children, .. }) => Some(children.as_slice()),
            _ => None,
        };
        let is_state = |node: &NodeId| {
            matches!(
                scene.nodes.get(node).map(|node| &node.data),
                Some(NodeKind::State { .. })
            )
        };
        if let Some(children) = scope_children(id) {
            return children
                .iter()
                .take_while(|c| is_state(c))
                .copied()
                .collect();
        }
        scene
            .nodes
            .keys()
            .find_map(|parent| {
                let children = scope_children(*parent)?;
                let end = children.iter().position(|child| *child == id)?;
                Some(
                    children[..end]
                        .iter()
                        .filter(|c| is_state(c))
                        .copied()
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    /// Whether any track keys a node's active flag.
    pub fn has_active_keys(&self) -> bool {
        self.targets.iter().any(|target| {
            target
                .sources
                .iter()
                .any(|source| source.channel.property == AnimationProperty::Active)
        })
    }

    pub fn sample(&self, time_seconds: f64) -> FramePose {
        let key = time_seconds.to_bits();
        let mut last = self.last_sample.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, frame)) = last.as_ref().filter(|(bits, _)| *bits == key) {
            return frame.clone();
        }
        let frame = self.evaluate_sample(time_seconds).0;
        *last = Some((key, frame.clone()));
        frame
    }

    /// The same evaluation as [`Self::sample`], arranged for PBRT export:
    /// per-target local replacements plus the render camera pose and fov.
    pub fn sample_export(&self, time_seconds: f64) -> ExportFrame {
        self.sample_export_with_pose(time_seconds).0
    }

    /// [`Self::sample_export`] together with the evaluated world matrices,
    /// for exporters that need the pose of non-target nodes (skin joints).
    pub fn sample_export_with_pose(&self, time_seconds: f64) -> (ExportFrame, FramePose) {
        let (frame, replacements) = self.evaluate_sample(time_seconds);
        let scene = self.document.scene(Some(self.scene_id));
        // A run shared by several targets is written once: by the target
        // replaced at this sample, else by the first one at its base pose.
        let mut covered: BTreeSet<NodeId> = self
            .targets
            .iter()
            .filter(|target| replacements.contains_key(&target.node))
            .filter_map(|target| target.transform_ids.first().copied())
            .collect();
        let targets = self
            .targets
            .iter()
            .filter(|target| target.movable)
            .filter(|target| {
                replacements.contains_key(&target.node)
                    || target
                        .transform_ids
                        .first()
                        .is_none_or(|first| covered.insert(*first))
            })
            .filter(|target| {
                // The render camera is exported from the camera fields below,
                // not as an object transform replacement.
                !target.transform_ids.is_empty()
                    || !scene
                        .and_then(|scene| scene.nodes.get(&target.node))
                        .is_some_and(|node| {
                            matches!(
                                node.data,
                                NodeKind::Entity {
                                    entity: EntityKind::Camera,
                                    ..
                                }
                            )
                        })
            })
            .map(|target| ExportTarget {
                scope: target.scope,
                transform_ids: target.transform_ids.clone(),
                local: replacements
                    .get(&target.node)
                    .map(|replacement| prepared_local(target, replacement))
                    .unwrap_or(target.base_local),
                node: target.node,
                run_start: target.run_start,
                isolate_local: target.transform_ids.is_empty()
                    && scene
                        .and_then(|scene| scene.nodes.get(&target.node))
                        .is_some_and(|node| {
                            !matches!(
                                node.data,
                                NodeKind::Scope { .. }
                                    | NodeKind::Entity {
                                        entity: EntityKind::AreaLight,
                                        ..
                                    }
                            )
                        }),
            })
            .collect();
        let camera = self.render_camera();
        let export = ExportFrame {
            targets,
            camera_to_world: camera
                .and_then(|id| frame.camera_to_world.get(&id).copied())
                .unwrap_or_else(Mat4::identity),
            fov_degrees: camera
                .and_then(|id| frame.fov_degrees.get(&id).copied())
                .unwrap_or(0.0),
            active: frame.active.clone(),
        };
        (export, frame)
    }

    fn evaluate_sample(&self, time_seconds: f64) -> (FramePose, BTreeMap<NodeId, Replacements>) {
        let mut diagnostics = Vec::new();
        let mut replacements: BTreeMap<NodeId, Replacements> = BTreeMap::new();
        let mut morph_weights = BTreeMap::new();
        let mut expression_weights: BTreeMap<NodeId, BTreeMap<String, f32>> = BTreeMap::new();
        let mut active = BTreeMap::new();
        if !time_seconds.is_finite() || time_seconds < 0.0 {
            diagnostics.push(diag(
                "animation_time_invalid",
                "animation time must be finite and nonnegative".into(),
                None,
                None,
                Vec::new(),
                None,
            ));
            return (
                FramePose {
                    diagnostics,
                    ..self.base_frame.clone()
                },
                replacements,
            );
        }

        // Targets, channels and animator paths were resolved in `prepare`.
        // Sampling only reads prepared source rows and changes pose. Playing
        // placements go first; then a held placement (past its end, before
        // the next on its track) keeps its last value where nothing played.
        let mut sampled = std::collections::BTreeSet::new();
        for held in [false, true] {
            for target in &self.targets {
                for source in &target.sources {
                    let track = &self.tracks[source.track_index];
                    let placement = &track.placements[source.placement_index];
                    let context = |diagnostic: AnimationDiagnostic| {
                        diagnostic
                            .with_track(track.name.clone())
                            .with_clip(placement.clip_name.clone())
                    };
                    let end = placement.start_seconds + placement.duration_seconds;
                    let local_time = if !held {
                        if time_seconds < placement.start_seconds || time_seconds >= end {
                            continue;
                        }
                        placement.source_start_seconds + (time_seconds - placement.start_seconds)
                    } else {
                        let taken_over = track.placements.iter().any(|other| {
                            other.start_seconds > placement.start_seconds
                                && other.start_seconds <= time_seconds
                        });
                        if !placement.hold || time_seconds < end || taken_over {
                            continue;
                        }
                        placement.source_start_seconds + placement.duration_seconds
                    };
                    let channel = &source.channel;
                    let property = channel.property;
                    let key = ConflictKey {
                        node: target.node,
                        property,
                        expression: channel.expression.clone(),
                    };
                    if held {
                        if sampled.contains(&key) {
                            continue;
                        }
                    } else {
                        let conflicted = self.conflicts.get(&key).is_some_and(|ranges| {
                            ranges
                                .iter()
                                .any(|(start, end)| time_seconds >= *start && time_seconds < *end)
                        });
                        if conflicted {
                            continue;
                        }
                    }
                    if target.invalid_rotation_scale
                        && matches!(
                            property,
                            AnimationProperty::Rotation | AnimationProperty::Scale
                        )
                    {
                        continue;
                    }
                    let component = match sample_channel(channel, local_time) {
                        Some(v) if v.iter().all(|x| x.is_finite()) => v,
                        _ => {
                            diagnostics.push(context(diag(
                                "animation_sample_invalid",
                                format!(
                                    "the sampled {} value cannot be normalized",
                                    property_name(property)
                                ),
                                Some(target.node),
                                Some(target.binding.clone()),
                                channel.target_path.clone(),
                                Some(property),
                            )));
                            continue;
                        }
                    };
                    sampled.insert(key);
                    // Weights and expressions move vertices, not the target's transform.
                    match property {
                        AnimationProperty::MorphWeights => {
                            let weights = component.iter().map(|v| *v as f32).collect::<Vec<_>>();
                            for shape in &source.morph_shapes {
                                morph_weights.insert(*shape, weights.clone());
                            }
                            continue;
                        }
                        AnimationProperty::Active => {
                            active.insert(target.node, component[0] >= 0.5);
                            continue;
                        }
                        AnimationProperty::Expression => {
                            if let Some(name) = channel.expression.as_ref() {
                                expression_weights
                                    .entry(target.node)
                                    .or_default()
                                    .insert(name.clone(), component[0] as f32);
                            }
                            continue;
                        }
                        _ => {}
                    }
                    let replacement = replacements.entry(target.node).or_default();
                    match property {
                        AnimationProperty::Translation => {
                            replacement.translation =
                                Some([component[0], component[1], component[2]])
                        }
                        AnimationProperty::Rotation => {
                            if let Some(q) = normalize_quaternion([
                                component[0],
                                component[1],
                                component[2],
                                component[3],
                            ]) {
                                replacement.rotation = Some(q);
                            } else {
                                diagnostics.push(context(diag(
                                "animation_quaternion_invalid",
                                "the sampled rotation cannot be normalized; the base rotation is used"
                                    .into(),
                                Some(target.node),
                                Some(target.binding.clone()),
                                channel.target_path.clone(),
                                Some(property),
                            )));
                            }
                        }
                        AnimationProperty::Scale => {
                            replacement.scale = Some([component[0], component[1], component[2]])
                        }
                        AnimationProperty::Fov => replacement.fov = Some(component[0]),
                        AnimationProperty::MorphWeights
                        | AnimationProperty::Expression
                        | AnimationProperty::Active => {}
                    }
                }
            }
        }

        let frame = match evaluate_pose(
            self.document
                .scene(Some(self.scene_id))
                .expect("prepared scene"),
            &self.document,
            &self.targets,
            &replacements,
        ) {
            Ok(mut frame) => {
                frame.diagnostics = diagnostics;
                frame
            }
            Err(error) => FramePose {
                diagnostics: {
                    let mut d = diagnostics;
                    d.push(diag(
                        "animation_sample_evaluation_failed",
                        error.to_string(),
                        None,
                        None,
                        Vec::new(),
                        None,
                    ));
                    d
                },
                ..self.base_frame.clone()
            },
        };
        let mut frame = frame;
        frame.morph_weights = morph_weights;
        frame.expression_weights = expression_weights;
        frame.active = active;
        (frame, replacements)
    }
}

#[derive(Clone, Debug, Default)]
struct PoseEval {
    nodes: BTreeMap<NodeId, GraphicsState>,
    coordinates: BTreeMap<String, Mat4>,
    /// A scope's world after its own leading state run, matching EvaluatedScene.
    scope_world: BTreeMap<NodeId, Mat4>,
}

impl PoseEval {
    fn world_from_node(&self, id: NodeId) -> Option<Mat4> {
        self.scope_world
            .get(&id)
            .copied()
            .or_else(|| self.nodes.get(&id).map(|state| state.transform))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoseChild {
    Node(NodeId),
    Target(NodeId),
}

struct PoseOverrides<'a> {
    replacements: &'a BTreeMap<NodeId, Replacements>,
    targets: &'a [PreparedTarget],
    removed_transforms: BTreeSet<NodeId>,
    injections: BTreeMap<NodeId, Vec<(usize, NodeId)>>,
}

fn evaluate_pose(
    scene: &SceneDocument,
    document: &ProjectDocument,
    targets: &[PreparedTarget],
    replacements: &BTreeMap<NodeId, Replacements>,
) -> crate::Result<FramePose> {
    let mut removed_transforms = BTreeSet::new();
    let mut injections: BTreeMap<NodeId, Vec<(usize, NodeId)>> = BTreeMap::new();
    for target in targets {
        if !replacements.contains_key(&target.node) {
            continue;
        }
        // Cameras have no shared transform run; their pose is replaced directly.
        if matches!(
            scene.nodes.get(&target.node).map(|n| &n.data),
            Some(NodeKind::Entity {
                entity: EntityKind::Camera,
                ..
            })
        ) {
            continue;
        }
        // A non-dedicated object's local transform belongs to the object
        // alone, so apply it at the object instead of leaving it in the
        // parent scope for following siblings.
        if target.transform_ids.is_empty()
            && !matches!(
                scene.nodes.get(&target.node).map(|n| &n.data),
                Some(
                    NodeKind::Scope { .. }
                        | NodeKind::Entity {
                            entity: EntityKind::AreaLight,
                            ..
                        }
                )
            )
        {
            continue;
        }
        removed_transforms.extend(target.transform_ids.iter().copied());
        injections
            .entry(target.scope)
            .or_default()
            .push((target.run_start, target.node));
    }
    let overrides = PoseOverrides {
        replacements,
        targets,
        removed_transforms,
        injections,
    };
    let mut eval = PoseEval::default();
    let mut state = GraphicsState::default();
    for id in &scene.options {
        apply_pose_node(scene, document, *id, &mut state, &mut eval, &overrides)?;
    }
    if let Some(camera) = scene.render_camera {
        let state = eval
            .nodes
            .get(&camera)
            .ok_or_else(|| invalid("render camera is missing from scene options"))?;
        let transform = pose_camera_to_world(scene, document, camera, state, &overrides, &eval)?;
        eval.coordinates.insert("camera".into(), transform);
    } else {
        eval.coordinates.remove("camera");
    }
    state.transform = Mat4::identity();
    eval.coordinates.insert("world".into(), state.transform);
    apply_pose_node(
        scene,
        document,
        scene.world,
        &mut state,
        &mut eval,
        &overrides,
    )?;
    Ok(frame_from_pose(
        scene,
        document,
        &eval,
        targets,
        replacements,
    ))
}

fn apply_pose_node(
    scene: &SceneDocument,
    document: &ProjectDocument,
    id: NodeId,
    state: &mut GraphicsState,
    eval: &mut PoseEval,
    overrides: &PoseOverrides<'_>,
) -> crate::Result<()> {
    let node = scene
        .nodes
        .get(&id)
        .ok_or_else(|| invalid("missing node"))?;
    let isolated_local = if matches!(
        node.data,
        NodeKind::Scope { .. }
            | NodeKind::Entity {
                entity: EntityKind::Camera | EntityKind::AreaLight,
                ..
            }
    ) {
        None
    } else {
        overrides
            .targets
            .iter()
            .find(|target| target.node == id && target.transform_ids.is_empty())
            .and_then(|target| {
                overrides
                    .replacements
                    .get(&id)
                    .map(|replacement| prepared_local(target, replacement))
            })
    };
    let inherited_transform = state.transform;
    if let Some(local) = isolated_local {
        state.apply(&crate::TransformOperation::Concat(local.0))?;
    }
    match &node.data {
        NodeKind::Scope {
            scope,
            children,
            parent_camera,
            ..
        } => {
            let previous = state.clone();
            if let Some(camera) = parent_camera {
                state.transform =
                    referenced_pose_camera(scene, document, *camera, eval, overrides)?;
            }
            eval.nodes.insert(id, state.clone());
            let ordered = ordered_pose_children_with_positions(
                children,
                &overrides.removed_transforms,
                overrides
                    .injections
                    .get(&id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
            let leading_end = children
                .iter()
                .position(|child| {
                    !matches!(
                        scene.nodes.get(child).map(|node| &node.data),
                        Some(NodeKind::State { .. })
                    )
                })
                .unwrap_or(children.len());
            let mut scope_world = None;
            for (position, child) in ordered {
                if scope_world.is_none() && position >= leading_end {
                    scope_world = Some(state.transform);
                }
                match child {
                    PoseChild::Node(child) => {
                        apply_pose_node(scene, document, child, state, eval, overrides)?
                    }
                    PoseChild::Target(target) => {
                        if let Some(prepared) = overrides.targets.iter().find(|t| t.node == target)
                            && let Some(replacement) = overrides.replacements.get(&target)
                        {
                            state.apply(&crate::TransformOperation::Concat(
                                prepared_local(prepared, replacement).0,
                            ))?;
                        }
                    }
                }
            }
            eval.scope_world
                .insert(id, scope_world.unwrap_or(state.transform));
            match scope {
                ScopeKind::Attribute | ScopeKind::ObjectDefinition => *state = previous,
                ScopeKind::Transform => {
                    state.transform = previous.transform;
                }
                ScopeKind::World => {}
            }
            return Ok(());
        }
        NodeKind::State { operation } => match operation {
            StateOperation::Transform(op) => {
                if !overrides.removed_transforms.contains(&id) {
                    state.apply(op)?;
                }
                if let Some(target) = overrides
                    .targets
                    .iter()
                    .find(|t| t.node == id && overrides.replacements.contains_key(&id))
                {
                    // A transform node is never itself an animated target; this is a no-op guard.
                    let _ = target;
                }
            }
            StateOperation::Material(binding) => {
                state.material = binding.clone();
                state.material_node = Some(id);
            }
            StateOperation::Medium { inside, outside } => {
                state.inside_medium = *inside;
                state.outside_medium = *outside;
                state.medium_node = Some(id);
            }
            StateOperation::ReverseOrientation => {
                state.reverse_orientation = !state.reverse_orientation
            }
            StateOperation::ColorSpace(name) => state.color_space = name.clone(),
            StateOperation::DefineCoordinates(name) => {
                eval.coordinates.insert(name.clone(), state.transform);
            }
            StateOperation::UseCoordinates(name) => {
                let transform = *eval
                    .coordinates
                    .get(name)
                    .ok_or_else(|| invalid("unknown coordinate system"))?;
                state.set(transform, true)?;
            }
        },
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation,
            ..
        } => {
            state.area_light = (!implementation.is_empty()).then_some(id);
        }
        NodeKind::Entity {
            entity: EntityKind::Camera,
            ..
        } => {
            let transform = pose_camera_to_world(scene, document, id, state, overrides, eval)?;
            eval.coordinates.insert("camera".into(), transform);
        }
        _ => {}
    }
    eval.nodes.insert(id, state.clone());
    if isolated_local.is_some() {
        state.transform = inherited_transform;
    }
    Ok(())
}

#[cfg(test)]
fn ordered_pose_children(
    children: &[NodeId],
    removed: &BTreeSet<NodeId>,
    injection_points: &[(usize, NodeId)],
) -> Vec<PoseChild> {
    ordered_pose_children_with_positions(children, removed, injection_points)
        .into_iter()
        .map(|(_, child)| child)
        .collect()
}

/// `ordered_pose_children` with each entry's position in the original
/// `children` list. Scope-world recording needs the position to tell an
/// injected target that replaces a leading transform run (inside the run) from
/// one that carries an object's own local transform (at the boundary).
fn ordered_pose_children_with_positions(
    children: &[NodeId],
    removed: &BTreeSet<NodeId>,
    injection_points: &[(usize, NodeId)],
) -> Vec<(usize, PoseChild)> {
    let mut injections = injection_points.to_vec();
    injections.sort_by_key(|(position, _)| *position);
    let mut injections = injections.into_iter().peekable();
    let mut ordered = Vec::with_capacity(children.len() + injection_points.len());
    for position in 0..=children.len() {
        while injections.peek().is_some_and(|(at, _)| *at <= position) {
            let (at, target) = injections.next().unwrap();
            ordered.push((at, PoseChild::Target(target)));
        }
        if let Some(child) = children.get(position)
            && !removed.contains(child)
        {
            ordered.push((position, PoseChild::Node(*child)));
        }
    }
    ordered
}

fn pose_camera_to_world(
    scene: &SceneDocument,
    document: &ProjectDocument,
    id: NodeId,
    state: &GraphicsState,
    overrides: &PoseOverrides<'_>,
    eval: &PoseEval,
) -> crate::Result<Mat4> {
    if let Some(target) = overrides
        .targets
        .iter()
        .find(|t| t.node == id && overrides.replacements.contains_key(&id))
    {
        let local = prepared_local(target, overrides.replacements.get(&id).expect("checked"));
        return Ok(camera_world_from_local(scene, &eval.nodes, id, local));
    }
    if let Some(pose) = pose_camera(scene, id) {
        return Ok(camera_world_from_local(
            scene,
            &eval.nodes,
            id,
            Mat4(pose.start),
        ));
    }
    let _ = document;
    inverse(state.transform).ok_or_else(|| invalid("singular camera transform"))
}

fn referenced_pose_camera(
    scene: &SceneDocument,
    document: &ProjectDocument,
    id: NodeId,
    eval: &PoseEval,
    overrides: &PoseOverrides<'_>,
) -> crate::Result<Mat4> {
    if let Some(target) = overrides
        .targets
        .iter()
        .find(|t| t.node == id && overrides.replacements.contains_key(&id))
    {
        let local = prepared_local(target, overrides.replacements.get(&id).expect("checked"));
        return Ok(camera_world_from_local(scene, &eval.nodes, id, local));
    }
    if let Some(pose) = pose_camera(scene, id) {
        return Ok(camera_world_from_local(
            scene,
            &eval.nodes,
            id,
            Mat4(pose.start),
        ));
    }
    let state = eval
        .nodes
        .get(&id)
        .ok_or_else(|| invalid("camera is missing from scene options"))?;
    let _ = document;
    inverse(state.transform).ok_or_else(|| invalid("singular camera transform"))
}

fn pose_camera(scene: &SceneDocument, id: NodeId) -> Option<CameraPose> {
    scene.nodes.get(&id).and_then(|node| match &node.data {
        NodeKind::Entity {
            pose: Some(pose), ..
        } => Some(*pose),
        _ => None,
    })
}

fn frame_from_pose(
    scene: &SceneDocument,
    _document: &ProjectDocument,
    evaluated: &PoseEval,
    targets: &[PreparedTarget],
    replacements: &BTreeMap<NodeId, Replacements>,
) -> FramePose {
    let mut world_from_node = BTreeMap::new();
    let mut world_from_light = BTreeMap::new();
    let mut camera_to_world = BTreeMap::new();
    let mut fov_degrees = BTreeMap::new();
    for id in scene.nodes.keys() {
        if let Some(matrix) = pose_node_world(evaluated, scene, *id, targets, replacements) {
            world_from_node.insert(*id, matrix);
        }
    }
    for (id, node) in &scene.nodes {
        match &node.data {
            NodeKind::Entity {
                entity: EntityKind::Light | EntityKind::AreaLight,
                ..
            } => {
                if let Some(matrix) = pose_node_world(evaluated, scene, *id, targets, replacements)
                {
                    world_from_light.insert(*id, matrix);
                }
            }
            NodeKind::Entity {
                entity: EntityKind::Shape,
                ..
            } if evaluated
                .nodes
                .get(id)
                .and_then(|s| s.area_light)
                .is_some_and(|light| light == *id) =>
            {
                if let Some(matrix) = pose_node_world(evaluated, scene, *id, targets, replacements)
                {
                    world_from_light.insert(*id, matrix);
                }
            }
            NodeKind::Entity {
                entity: EntityKind::Camera,
                implementation,
                parameters,
                ..
            } => {
                let local = if let Some(target) = targets
                    .iter()
                    .find(|t| t.node == *id && replacements.contains_key(id))
                {
                    prepared_local(target, replacements.get(id).expect("checked"))
                } else if let Some(pose) = pose_camera(scene, *id) {
                    Mat4(pose.start)
                } else {
                    let state = evaluated
                        .nodes
                        .get(id)
                        .map(|s| s.transform)
                        .unwrap_or(Mat4::identity());
                    let parent = camera_parent_entry_state(scene, &evaluated.nodes, *id);
                    inverse(state)
                        .map(|inverse_state| inverse_state.compose(parent))
                        .unwrap_or(Mat4::identity())
                };
                let matrix = camera_world_from_local(scene, &evaluated.nodes, *id, local);
                camera_to_world.insert(*id, matrix);
                fov_degrees.insert(
                    *id,
                    replacements
                        .get(id)
                        .and_then(|replacement| replacement.fov)
                        .unwrap_or_else(|| {
                            camera_fov(implementation, parameters, evaluated.nodes.get(id))
                        }),
                );
            }
            _ => {}
        }
    }
    FramePose {
        world_from_node,
        world_from_light,
        camera_to_world,
        fov_degrees,
        morph_weights: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
        active: BTreeMap::new(),
        diagnostics: Vec::new(),
    }
}

fn pose_node_world(
    evaluated: &PoseEval,
    scene: &SceneDocument,
    id: NodeId,
    targets: &[PreparedTarget],
    replacements: &BTreeMap<NodeId, Replacements>,
) -> Option<Mat4> {
    scene.nodes.get(&id)?;
    let state = evaluated.nodes.get(&id)?;
    let Some(NodeKind::Scope { .. }) = scene.nodes.get(&id).map(|n| &n.data) else {
        return Some(state.transform);
    };
    if let Some(target) = targets.iter().find(|t| t.node == id) {
        let local = replacements
            .get(&id)
            .map(|r| prepared_local(target, r))
            .unwrap_or(target.base_local);
        return Some(state.transform.compose(local));
    }
    // The evaluator already replayed the leading state run, including any
    // named coordinate-system resets.
    evaluated.world_from_node(id)
}

fn prepared_local(target: &PreparedTarget, replacement: &Replacements) -> Mat4 {
    let mut local = target.base_local;
    if let Some(t) = replacement.translation {
        local.0[3] = t[0];
        local.0[7] = t[1];
        local.0[11] = t[2];
    }
    if (replacement.rotation.is_some() || replacement.scale.is_some())
        && let Some(mut trs) = target.base_trs
    {
        if let Some(t) = replacement.translation {
            trs.translation = t;
        }
        if let Some(r) = replacement.rotation {
            trs.rotation = r;
        }
        if let Some(s) = replacement.scale {
            trs.scale = s;
        }
        local = compose_local_trs(&trs);
    }
    local
}

#[derive(Clone, Copy, Debug, Default)]
struct Replacements {
    translation: Option<[f64; 3]>,
    rotation: Option<[f64; 4]>,
    scale: Option<[f64; 3]>,
    fov: Option<f64>,
}

fn animation_target_kind(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Scope {
            scope: ScopeKind::Attribute | ScopeKind::Transform,
            ..
        } | NodeKind::Entity {
            entity: EntityKind::Shape
                | EntityKind::Light
                | EntityKind::AreaLight
                | EntityKind::Camera,
            ..
        } | NodeKind::Instance { .. }
    )
}

fn effective_binding(
    scene: &SceneDocument,
    document: &ProjectDocument,
    node: &Node,
) -> Option<String> {
    if let Some(animator) = &node.animator {
        return Some(animator.binding.clone());
    }
    let NodeKind::Instance { definition } = &node.data else {
        return None;
    };
    let resource = document.resources.get(definition)?;
    let root = document.definition_nodes.get(&resource.definition_scope?)?;
    let inherited = root.animator.as_ref().map(|a| a.binding.clone())?;
    let _ = scene;
    match &node.binding_override {
        Some(override_name) if !override_name.is_empty() => Some(override_name.clone()),
        _ => Some(inherited),
    }
}

pub(crate) fn matching_animators_from_scene(
    scene: &SceneDocument,
    document: &ProjectDocument,
    binding: &str,
) -> Vec<NodeId> {
    scene
        .nodes
        .values()
        .filter(|node| {
            effective_binding(scene, document, node).is_some_and(|b| b == binding)
                && animation_target_kind(&node.data)
        })
        .map(|node| node.id)
        .collect()
}

pub(crate) fn resolve_target_path(
    scene: &SceneDocument,
    animator: NodeId,
    path: &[String],
) -> Option<NodeId> {
    let mut current = animator;
    if !scene.nodes.contains_key(&current) {
        return None;
    }
    for segment in path {
        let children = match &scene.nodes.get(&current)?.data {
            NodeKind::Scope { children, .. } => children,
            _ => return None,
        };
        let mut matches = children
            .iter()
            .filter(|id| scene.nodes.get(id).is_some_and(|n| n.label == *segment));
        current = *matches.next()?;
        if matches.next().is_some() {
            return None;
        }
    }
    Some(current)
}

fn camera_parent_entry_state(
    scene: &SceneDocument,
    nodes: &BTreeMap<NodeId, GraphicsState>,
    id: NodeId,
) -> Mat4 {
    if scene.options.contains(&id) {
        return Mat4::identity();
    }
    scene
        .nodes
        .iter()
        .find_map(|(parent, node)| match &node.data {
            NodeKind::Scope { children, .. } if children.contains(&id) => Some(*parent),
            _ => None,
        })
        .and_then(|parent| nodes.get(&parent))
        .map(|state| state.transform)
        .unwrap_or(Mat4::identity())
}

/// The camera's pose in its parent's space. A stored `pose` is already this
/// value; a pose-less camera's local transform is the inverse of its
/// world-to-camera run relative to the parent's entry state.
pub(crate) fn camera_local_matrix(
    scene: &SceneDocument,
    evaluated: &EvaluatedScene,
    id: NodeId,
) -> Option<Mat4> {
    if let Some(pose) = pose_camera(scene, id) {
        return Some(Mat4(pose.start));
    }
    let state = evaluated.nodes.get(&id)?.transform;
    let parent = camera_parent_entry_state(scene, &evaluated.nodes, id);
    Some(inverse(state)?.compose(parent))
}

fn camera_world_from_local(
    scene: &SceneDocument,
    nodes: &BTreeMap<NodeId, GraphicsState>,
    id: NodeId,
    local: Mat4,
) -> Mat4 {
    let parent = camera_parent_entry_state(scene, nodes, id);
    inverse(parent)
        .map(|parent_to_world| local.compose(parent_to_world))
        .unwrap_or(local)
}

fn camera_world_from_evaluated(
    scene: &SceneDocument,
    evaluated: &EvaluatedScene,
    id: NodeId,
) -> Mat4 {
    if let Some(pose) = pose_camera(scene, id) {
        return camera_world_from_local(scene, &evaluated.nodes, id, Mat4(pose.start));
    }
    evaluated
        .nodes
        .get(&id)
        .and_then(|state| inverse(state.transform))
        .unwrap_or(Mat4::identity())
}

fn prepare_target(
    scene: &SceneDocument,
    evaluated: &EvaluatedScene,
    _animator: NodeId,
    target: NodeId,
    binding: &str,
    target_path: &[String],
) -> std::result::Result<PreparedTarget, String> {
    let node = scene
        .nodes
        .get(&target)
        .ok_or("target is not a scene node")?;
    let group = matches!(node.data, NodeKind::Scope { .. });
    let camera = matches!(
        node.data,
        NodeKind::Entity {
            entity: EntityKind::Camera,
            ..
        }
    );
    let (scope, run_start, transform_ids, entry, local, base_hint) = if camera {
        // The camera's pose is its local value in the current project model.
        let base = camera_local_matrix(scene, evaluated, target).unwrap_or(Mat4::identity());
        (
            scene.world,
            0,
            Vec::new(),
            base,
            base,
            base_hint(scene, target, &[]),
        )
    } else if group {
        let scope = target;
        let children = scope_children(scene, scope);
        let end = children
            .iter()
            .position(|id| scene.nodes.get(id).is_some_and(is_object_node))
            .unwrap_or(children.len());
        let run = &children[..end];
        let mut transform_ids = Vec::new();
        let mut state_ops = Vec::new();
        for id in run {
            match scene.nodes.get(id).map(|n| &n.data) {
                Some(NodeKind::State {
                    operation: StateOperation::Transform(op),
                }) => {
                    transform_ids.push(*id);
                    state_ops.push(op.clone());
                }
                Some(NodeKind::State {
                    operation:
                        StateOperation::DefineCoordinates(_) | StateOperation::UseCoordinates(_),
                }) => {
                    return Err(
                        "named coordinate system reset cannot be isolated for timeline evaluation"
                            .into(),
                    );
                }
                _ => {}
            }
        }
        let entry = evaluated
            .nodes
            .get(&target)
            .map(|s| s.transform)
            .unwrap_or(Mat4::identity());
        let local = apply_ops(entry, &state_ops)
            .map_err(|e| e.to_string())?
            .transform;
        let local = inverse(entry)
            .ok_or("singular parent transform")?
            .compose(local);
        let run_start = transform_ids
            .first()
            .and_then(|first| run.iter().position(|id| id == first))
            .unwrap_or(0);
        (
            scope,
            run_start,
            transform_ids.clone(),
            entry,
            local,
            base_hint(scene, target, &transform_ids),
        )
    } else {
        let (parent, index) =
            find_parent(scene, target).ok_or("object has no local transform scope")?;
        if !object_owns_parent_run(scene, parent, target) {
            // The run before a non-dedicated object belongs to its parent
            // scope, just as the scene graph's local-transform editor treats
            // it. The object adds its own local transform at its position.
            (
                parent,
                index,
                Vec::new(),
                Mat4::identity(),
                Mat4::identity(),
                None,
            )
        } else {
            let children = scope_children(scene, parent);
            let run_end = index;
            let mut transform_ids = Vec::new();
            let mut state_ops = Vec::new();
            for id in &children[..run_end] {
                match scene.nodes.get(id).map(|n| &n.data) {
                    Some(NodeKind::State {
                        operation: StateOperation::Transform(op),
                    }) => {
                        transform_ids.push(*id);
                        state_ops.push(op.clone());
                    }
                    Some(NodeKind::State {
                        operation:
                            StateOperation::DefineCoordinates(_) | StateOperation::UseCoordinates(_),
                    }) => {
                        return Err(
                            "named coordinate system reset cannot be isolated for timeline evaluation"
                                .into(),
                        );
                    }
                    _ => {}
                }
            }
            // Only transforms in the contiguous placement run may be replaced.
            let contiguous = contiguous_transform_run(scene, parent, run_end);
            transform_ids = contiguous.iter().map(|(id, _)| *id).collect();
            let first_transform = transform_ids.first().copied();
            let entry = first_transform
                .and_then(|id| evaluated.transform_before.get(&id).map(|s| s.transform))
                .or_else(|| evaluated.nodes.get(&target).map(|s| s.transform))
                .unwrap_or(Mat4::identity());
            let exit = evaluated
                .nodes
                .get(&target)
                .map(|s| s.transform)
                .unwrap_or(entry);
            let local = inverse(entry)
                .ok_or("singular parent transform")?
                .compose(exit);
            (
                parent,
                scope_children(scene, parent)[..run_end]
                    .iter()
                    .position(|id| transform_ids.contains(id))
                    .unwrap_or(run_end.saturating_sub(transform_ids.len())),
                transform_ids.clone(),
                entry,
                local,
                base_hint(scene, target, &transform_ids),
            )
        }
    };
    let _ = entry;
    let base_trs = base_trs_from_local(local, base_hint);
    let invalid_rotation_scale = base_trs.is_none();
    Ok(PreparedTarget {
        node: target,
        binding: binding.into(),
        target_path: target_path.to_vec(),
        scope,
        run_start,
        transform_ids,
        base_local: local,
        base_trs,
        invalid_rotation_scale,
        movable: true,
        sources: Vec::new(),
    })
}

pub(crate) struct KeyTrs {
    pub(crate) translation: [f64; 3],
    pub(crate) rotation: [f64; 4],
    pub(crate) scale: [f64; 3],
}

/// The local TRS a key edit records for the node `node`: the same base
/// transform playback uses for an empty target path from `binding`.
pub(crate) fn key_base_trs(
    view: &SceneView<'_>,
    evaluated: &EvaluatedScene,
    node: NodeId,
    binding: &str,
) -> std::result::Result<KeyTrs, String> {
    let target = prepare_target(view.scene, evaluated, node, node, binding, &[])?;
    let trs = target
        .base_trs
        .ok_or_else(|| "the node's base transform has no TRS".to_owned())?;
    Ok(KeyTrs {
        translation: trs.translation,
        rotation: trs.rotation,
        scale: trs.scale,
    })
}

fn contiguous_transform_run(
    scene: &SceneDocument,
    parent: NodeId,
    object_index: usize,
) -> Vec<(NodeId, TransformOperation)> {
    let children = scope_children(scene, parent);
    let mut result = Vec::new();
    let mut index = object_index;
    while index > 0 {
        index -= 1;
        match scene.nodes.get(&children[index]).map(|n| &n.data) {
            Some(NodeKind::State {
                operation: StateOperation::Transform(op),
            }) => result.push((children[index], op.clone())),
            Some(NodeKind::State {
                operation:
                    StateOperation::Material(_)
                    | StateOperation::Medium { .. }
                    | StateOperation::ReverseOrientation
                    | StateOperation::ColorSpace(_),
            })
            | Some(NodeKind::Entity {
                entity: EntityKind::AreaLight,
                ..
            }) => continue,
            _ => break,
        }
    }
    result.reverse();
    result
}

fn apply_ops(entry: Mat4, ops: &[TransformOperation]) -> crate::Result<GraphicsState> {
    let mut state = GraphicsState {
        transform: entry,
        ..Default::default()
    };
    for op in ops {
        state.apply(op)?;
    }
    Ok(state)
}

fn scope_children(scene: &SceneDocument, id: NodeId) -> &[NodeId] {
    match scene.nodes.get(&id).map(|n| &n.data) {
        Some(NodeKind::Scope { children, .. }) => children,
        _ => &[],
    }
}

pub(crate) fn find_parent(scene: &SceneDocument, target: NodeId) -> Option<(NodeId, usize)> {
    for (id, node) in &scene.nodes {
        if let NodeKind::Scope { children, .. } = &node.data
            && let Some(index) = children.iter().position(|child| *child == target)
        {
            return Some((*id, index));
        }
    }
    None
}

/// Whether the run before `target` is the object's own local transform: the
/// same dedicated-group rule the scene graph's local-transform editor uses.
fn object_owns_parent_run(scene: &SceneDocument, parent: NodeId, target: NodeId) -> bool {
    parent != scene.world
        && matches!(
            scene.nodes.get(&parent).map(|node| &node.data),
            Some(NodeKind::Scope {
                owned_object: Some(owner),
                ..
            }) if *owner == target
        )
}

fn is_object_node(node: &Node) -> bool {
    matches!(
        &node.data,
        NodeKind::Entity {
            entity: EntityKind::Shape | EntityKind::Light | EntityKind::Camera,
            ..
        } | NodeKind::Instance { .. }
            | NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::Transform,
                ..
            }
    )
}

fn base_hint(scene: &SceneDocument, target: NodeId, transforms: &[NodeId]) -> Option<BaseTrs> {
    scene
        .nodes
        .get(&target)
        .and_then(|node| node.base_trs.clone())
        .or_else(|| {
            transforms
                .iter()
                .find_map(|id| scene.nodes.get(id).and_then(|node| node.base_trs.clone()))
        })
}

fn base_trs_from_local(local: Mat4, hint: Option<BaseTrs>) -> Option<LocalTrs> {
    if let Some(hint) = hint {
        let candidate = LocalTrs {
            translation: hint.translation,
            rotation: normalize_quaternion(hint.rotation)?,
            scale: hint.scale,
        };
        if candidate
            .translation
            .iter()
            .chain(candidate.scale.iter())
            .all(|v| v.is_finite())
            && transform_trs::approx_eq(&compose_local_trs(&candidate), &local)
        {
            return Some(candidate);
        }
    }
    // A camera's pose is the authoritative local matrix; imported glTF
    // nodes carry a hint. For a pose without one, the same TRS
    // decomposition the key editor records is the fallback.
    let trs = transform_trs::decompose(&local).ok()?;
    Some(LocalTrs {
        translation: trs.translation,
        rotation: normalize_quaternion(quaternion_from_euler_degrees(trs.rotation_euler_degrees))?,
        scale: trs.scale,
    })
}

fn compose_local_trs(trs: &LocalTrs) -> Mat4 {
    Mat4::translation(trs.translation[0], trs.translation[1], trs.translation[2])
        .compose(quaternion_matrix(trs.rotation))
        .compose(Mat4::scale(trs.scale[0], trs.scale[1], trs.scale[2]))
}

fn normalize_quaternion(q: [f64; 4]) -> Option<[f64; 4]> {
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !norm.is_finite() || norm <= EPSILON {
        return None;
    }
    let q = q.map(|v| v / norm);
    q.iter().all(|v| v.is_finite()).then_some(q)
}

/// The rotation matrix of a quaternion (x, y, z, w); a zero or non-finite
/// quaternion is the identity.
pub fn quaternion_matrix(q: [f64; 4]) -> Mat4 {
    let [x, y, z, w] = normalize_quaternion(q).unwrap_or([0., 0., 0., 1.]);
    Mat4([
        1. - 2. * (y * y + z * z),
        2. * (x * y - z * w),
        2. * (x * z + y * w),
        0.,
        2. * (x * y + z * w),
        1. - 2. * (x * x + z * z),
        2. * (y * z - x * w),
        0.,
        2. * (x * z - y * w),
        2. * (y * z + x * w),
        1. - 2. * (x * x + y * y),
        0.,
        0.,
        0.,
        0.,
        1.,
    ])
}

fn sample_channel(channel: &AnimationChannel, time: f64) -> Option<Vec<f64>> {
    let keys = &channel.keys;
    if keys.is_empty() {
        return None;
    }
    let time = time.clamp(keys[0].time_seconds, keys[keys.len() - 1].time_seconds);
    if time <= keys[0].time_seconds {
        return Some(keys[0].value.clone());
    }
    if time >= keys[keys.len() - 1].time_seconds {
        return Some(keys[keys.len() - 1].value.clone());
    }

    match channel.interpolation {
        AnimationInterpolation::Step => {
            let index = keys
                .partition_point(|key| key.time_seconds <= time)
                .saturating_sub(1);
            Some(keys[index].value.clone())
        }
        AnimationInterpolation::Linear => {
            let (left, right, u, _) = interval(keys, time)?;
            if channel.property == AnimationProperty::Rotation {
                Some(
                    slerp(
                        &normalize_quaternion(copy4(&left.value))?,
                        &normalize_quaternion(copy4(&right.value))?,
                        u,
                    )
                    .to_vec(),
                )
            } else {
                Some(lerp_vec(&left.value, &right.value, u))
            }
        }
        AnimationInterpolation::CubicSpline => {
            let (left, right, u, dt) = interval(keys, time)?;
            let p0 = &left.value;
            let p1 = &right.value;
            let m0 = left.out_tangent.as_ref()?;
            let m1 = right.in_tangent.as_ref()?;
            let h00 = 2. * u * u * u - 3. * u * u + 1.;
            let h10 = u * u * u - 2. * u * u + u;
            let h01 = -2. * u * u * u + 3. * u * u;
            let h11 = u * u * u - u * u;
            let mut value = Vec::with_capacity(p0.len());
            for i in 0..p0.len() {
                value.push(h00 * p0[i] + h10 * dt * m0[i] + h01 * p1[i] + h11 * dt * m1[i]);
            }
            if channel.property == AnimationProperty::Rotation {
                let q = normalize_quaternion(copy4(&value))?;
                Some(q.to_vec())
            } else {
                Some(value)
            }
        }
    }
}

fn interval(keys: &[AnimationKey], time: f64) -> Option<(&AnimationKey, &AnimationKey, f64, f64)> {
    let right = keys.partition_point(|key| key.time_seconds < time);
    let left = right.checked_sub(1)?.min(keys.len() - 1);
    let right = right.min(keys.len() - 1);
    if left == right {
        return None;
    }
    let dt = keys[right].time_seconds - keys[left].time_seconds;
    let u = if dt > 0. {
        (time - keys[left].time_seconds) / dt
    } else {
        0.
    };
    Some((&keys[left], &keys[right], u.clamp(0., 1.), dt))
}

fn copy4(v: &[f64]) -> [f64; 4] {
    [v[0], v[1], v[2], v[3]]
}

fn lerp_vec(a: &[f64], b: &[f64], u: f64) -> Vec<f64> {
    a.iter().zip(b).map(|(a, b)| a + (b - a) * u).collect()
}

pub(crate) fn slerp(a: &[f64; 4], b: &[f64; 4], u: f64) -> [f64; 4] {
    let mut b = *b;
    let mut dot = a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    if dot < 0. {
        b = b.map(|v| -v);
        dot = -dot;
    }
    if dot > 0.9995 {
        return normalize_quaternion(
            a.iter()
                .zip(b)
                .map(|(a, b)| a + u * (b - a))
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
        )
        .unwrap();
    }
    let theta = dot.clamp(-1., 1.).acos();
    let sin_theta = theta.sin();
    let wa = ((1. - u) * theta).sin() / sin_theta;
    let wb = (u * theta).sin() / sin_theta;
    normalize_quaternion(
        a.iter()
            .zip(b)
            .map(|(a, b)| wa * a + wb * b)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
    )
    .unwrap()
}

fn find_conflicts(
    scene: &SceneDocument,
    document: &ProjectDocument,
    tracks: &[PreparedTrack],
    diagnostics: &mut Vec<AnimationDiagnostic>,
) -> BTreeMap<ConflictKey, Vec<(f64, f64)>> {
    let mut writes: BTreeMap<ConflictKey, Vec<(usize, usize, f64, f64)>> = BTreeMap::new();
    for (track_index, track) in tracks.iter().enumerate() {
        let matching = matching_animators_from_scene(scene, document, &track.binding);
        for (placement_index, placement) in track.placements.iter().enumerate() {
            for animator in &matching {
                for channel in &placement.clip.channels {
                    let Some(target) = resolve_target_path(scene, *animator, &channel.target_path)
                    else {
                        continue;
                    };
                    writes
                        .entry(ConflictKey {
                            node: target,
                            property: channel.property,
                            expression: channel.expression.clone(),
                        })
                        .or_default()
                        .push((
                            track_index,
                            placement_index,
                            placement.start_seconds,
                            placement.start_seconds + placement.duration_seconds,
                        ));
                }
            }
        }
    }
    let mut result: BTreeMap<ConflictKey, Vec<(f64, f64)>> = BTreeMap::new();
    for (key, intervals) in &writes {
        let mut conflict_ranges = Vec::new();
        for i in 0..intervals.len() {
            for j in i + 1..intervals.len() {
                let a = intervals[i];
                let b = intervals[j];
                if a.0 != b.0 && a.2 < b.3 && b.2 < a.3 {
                    let start = a.2.max(b.2);
                    let end = a.3.min(b.3);
                    conflict_ranges.push((start, end));
                    let a_track = &tracks[a.0];
                    let b_track = &tracks[b.0];
                    let a_clip = &a_track.placements[a.1].clip_name;
                    let b_clip = &b_track.placements[b.1].clip_name;
                    let node = node_display_name(document, scene.id, key.node);
                    let property = property_name(key.property);
                    let message = if a.0 == b.0 {
                        format!(
                            "clips {a_clip:?} and {b_clip:?} on track {:?} animate {property} on {node:?} at the same time",
                            a_track.name
                        )
                    } else {
                        format!(
                            "track {:?} (clip {a_clip:?}) and track {:?} (clip {b_clip:?}) animate {property} on {node:?} at the same time",
                            a_track.name, b_track.name
                        )
                    };
                    diagnostics.push(diag(
                        "animation_component_conflict",
                        message,
                        Some(key.node),
                        Some(a_track.binding.clone()),
                        Vec::new(),
                        Some(key.property),
                    ));
                }
            }
        }
        // Duplicate writes from two Animators on the same track are also a conflict.
        let mut sorted = intervals.clone();
        sorted.sort_by(|a, b| a.2.total_cmp(&b.2));
        for window in sorted.windows(2) {
            if window[0].0 == window[1].0 && window[0].2 < window[1].3 && window[1].2 < window[0].3
            {
                conflict_ranges.push((window[1].2.max(window[0].2), window[1].3.min(window[0].3)));
            }
        }
        if !conflict_ranges.is_empty() {
            result.insert(key.clone(), conflict_ranges);
        }
    }
    result
}

fn frame_from_evaluated(scene: &SceneDocument, evaluated: &EvaluatedScene) -> FramePose {
    let mut world_from_node = BTreeMap::new();
    let mut world_from_light = BTreeMap::new();
    let mut camera_to_world = BTreeMap::new();
    let mut fov_degrees = BTreeMap::new();
    for id in scene.nodes.keys() {
        if let Some(matrix) = base_world(evaluated, scene, *id) {
            world_from_node.insert(*id, matrix);
        }
    }
    for (id, node) in &scene.nodes {
        match &node.data {
            NodeKind::Entity {
                entity: EntityKind::Light | EntityKind::AreaLight,
                ..
            } => {
                if let Some(matrix) = base_world(evaluated, scene, *id) {
                    world_from_light.insert(*id, matrix);
                }
            }
            NodeKind::Entity {
                entity: EntityKind::Shape,
                ..
            } if evaluated
                .nodes
                .get(id)
                .and_then(|s| s.area_light)
                .is_some_and(|light| light == *id) =>
            {
                if let Some(matrix) = base_world(evaluated, scene, *id) {
                    world_from_light.insert(*id, matrix);
                }
            }
            NodeKind::Entity {
                entity: EntityKind::Camera,
                implementation,
                parameters,
                ..
            } => {
                let matrix = camera_world_from_evaluated(scene, evaluated, *id);
                camera_to_world.insert(*id, matrix);
                fov_degrees.insert(
                    *id,
                    camera_fov(implementation, parameters, evaluated.nodes.get(id)),
                );
            }
            _ => {}
        }
    }
    FramePose {
        world_from_node,
        world_from_light,
        camera_to_world,
        fov_degrees,
        morph_weights: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
        active: BTreeMap::new(),
        diagnostics: Vec::new(),
    }
}

fn base_world(evaluated: &EvaluatedScene, scene: &SceneDocument, id: NodeId) -> Option<Mat4> {
    scene.nodes.get(&id)?;
    evaluated.world_from_node(id)
}

pub(crate) fn camera_fov(
    implementation: &str,
    parameters: &[Parameter],
    _state: Option<&GraphicsState>,
) -> f64 {
    if implementation != "perspective" {
        return 0.0;
    }
    let declared = |name: &str| {
        parameters
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| match &p.values {
                ParameterValues::Floats(values) => values.first().and_then(|v| match v {
                    FloatValue::Finite(v) => Some(*v),
                    _ => None,
                }),
                _ => None,
            })
    };
    declared("halffov")
        .filter(|half| *half > 0.0)
        .map(|half| half * 2.0)
        .or_else(|| declared("fov"))
        .unwrap_or(45.0)
}

fn diag(
    code: &str,
    message: String,
    node: Option<NodeId>,
    binding: Option<String>,
    target_path: Vec<String>,
    property: Option<AnimationProperty>,
) -> AnimationDiagnostic {
    AnimationDiagnostic {
        code: code.into(),
        message,
        node,
        binding,
        target_path,
        property,
        track: None,
        clip: None,
    }
}

fn track_display_name(track: &AnimationTrack) -> String {
    track
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| track.binding.clone())
}

fn clip_display_name(document: &ProjectDocument, clip: AssetId) -> String {
    document
        .assets
        .get(&clip)
        .and_then(|asset| asset.location.rsplit('/').next())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| clip.to_string())
}

fn node_display_name(document: &ProjectDocument, scene: SceneId, node: NodeId) -> String {
    document
        .scene(Some(scene))
        .and_then(|scene| scene.nodes.get(&node))
        .map(|node| node.label.clone())
        .unwrap_or_else(|| node.to_string())
}

fn property_name(property: AnimationProperty) -> &'static str {
    match property {
        AnimationProperty::Translation => "translation",
        AnimationProperty::Rotation => "rotation",
        AnimationProperty::Scale => "scale",
        AnimationProperty::Fov => "fov",
        AnimationProperty::MorphWeights => "morph_weights",
        AnimationProperty::Expression => "expression",
        AnimationProperty::Active => "active",
    }
}

fn target_path_text(path: &[String]) -> String {
    if path.is_empty() {
        "the Animator root".to_owned()
    } else {
        path.join(" / ")
    }
}

/// The shapes a MorphWeights channel on `target` drives: the target itself
/// when it is a shape, else the shapes one scope below it (a glTF node's
/// primitives), each with `count` morph weights.
fn morph_shapes(
    nodes: &BTreeMap<NodeId, crate::Node>,
    target: NodeId,
    count: usize,
) -> Vec<NodeId> {
    let fits = |id: &NodeId| {
        nodes
            .get(id)
            .and_then(|node| node.morph_weights.as_ref())
            .is_some_and(|weights| weights.len() == count && count > 0)
    };
    if fits(&target) {
        return vec![target];
    }
    let children = |id: &NodeId| match nodes.get(id).map(|node| &node.data) {
        Some(NodeKind::Scope { children, .. }) => children.clone(),
        _ => Vec::new(),
    };
    children(&target)
        .iter()
        .flat_map(|child| children(child))
        .filter(fits)
        .collect()
}

#[cfg(test)]
mod morph_shape_tests {
    use super::*;
    use crate::{Node, ScopeKind};

    fn scope(children: Vec<NodeId>) -> Node {
        Node::new(
            "Scope",
            NodeKind::Scope {
                scope: ScopeKind::Attribute,
                children,
                owned_object: None,
                parent_camera: None,
            },
        )
    }

    #[test]
    fn morph_weights_reach_the_primitive_shapes_with_that_target_count() {
        let mut fits = scope(Vec::new());
        fits.morph_weights = Some(vec![0.0, 0.0]);
        let mut other = scope(Vec::new());
        other.morph_weights = Some(vec![0.0]);
        let primitive = scope(vec![fits.id, other.id]);
        let target = scope(vec![primitive.id]);
        let (want, target_id) = (fits.id, target.id);
        let nodes = [fits, other, primitive, target]
            .into_iter()
            .map(|node| (node.id, node))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(morph_shapes(&nodes, target_id, 2), vec![want]);
        assert_eq!(morph_shapes(&nodes, want, 2), vec![want]);
        assert!(morph_shapes(&nodes, target_id, 3).is_empty());
    }
}
