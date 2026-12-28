//! and: per-entity transform deltas without
//! a preview job.
//!
//! `project.preview_transforms` keeps one base: the snapshot of the last
//! successful `project.preview` job of the active activation. When the
//! current document differs from the base only in scene-node labels,
//! editions and `StateOperation::Transform` values, the answer carries the
//! changed nodes' `new × base⁻¹` for both transform samples — the same
//! row-major convention as the draw package's matrices, so `delta · base`
//! is the new matrix and nothing but the displayed matrices has to change.
//! Shapes and ObjectInstances key the draw's `entity_id`; a static Light
//! keys the light record's `entity_id` and retargets its `world_from_light`
//! An AreaLight entity owns no draw — the shapes it lights carry
//! the move — and a Camera move sends nothing to the display, so both
//! answer fast with no delta of their own. Everything else — parameters,
//! resources, definition nodes, an animated node, a singular base
//! matrix, a static⇄animated flip — falls back: `fast:false` with a
//! snake_case reason, and the caller rebuilds the full preview.
use super::*;

/// The preview base of the active project activation: the snapshot of the
/// last successful app preview job. `Projects::advance_activation` clears
/// the slot on every project or scene switch, so a base never crosses an
/// activation boundary; the base is never consulted beyond the activation
/// it was recorded in.
pub(crate) struct PreviewBase {
    pub(crate) activation: u64,
    pub(crate) snapshot: ProjectSnapshot,
    pub(crate) animation_base: std::cell::OnceCell<Option<project::PreparedAnimation>>,
    pub(crate) compatible_revision: std::cell::RefCell<Option<(protocol::Revision, bool)>>,
}

/// The wire's `{ "fast": false, "reason": … }`; the caller rebuilds the
/// full preview.
fn fallback(reason: &str) -> Value {
    json!({"fast": false, "reason": reason})
}

impl CoreState {
    /// `project.preview_transforms`: synchronous and read-only. The handler
    /// already checked the caller's `project` reference (the current
    /// revision); the answer itself never fails the request.
    pub(crate) fn project_preview_transforms(
        &self,
        p: &dto::ProjectPreviewTransformsParams,
    ) -> Value {
        let started = std::time::Instant::now();
        let mut answer = self.preview_transforms_answer(p);
        if p.pose_generation.is_some()
            && let Some(object) = answer.as_object_mut()
        {
            object.insert(
                "pose_generation".into(),
                serde_json::json!(self.projects.animation.pose_generation),
            );
        }
        crate::preview_timing::record_method("preview_transforms", started);
        answer
    }

    fn preview_transforms_answer(&self, p: &dto::ProjectPreviewTransformsParams) -> Value {
        let Some(active) = self.projects.active.as_ref() else {
            return fallback("no_base");
        };
        let Some(scene) = active.session.active_scene() else {
            return fallback("no_active_scene");
        };
        let Some(base) = self.projects.preview_base.as_ref() else {
            return fallback("no_base");
        };
        if base.activation != self.projects.activation {
            return fallback("no_base");
        }
        if base.snapshot.scene() != Some(scene) {
            return fallback("scene_changed");
        }
        if base.snapshot.revision() != &p.base_revision {
            return fallback("base_revision_mismatch");
        }
        let current = active.session.document();
        // Skinning deforms vertices on the CPU, which a transform-only delta
        // cannot express: always take the resource update path.
        let has_skin = current
            .scenes
            .values()
            .flat_map(|scene| scene.nodes.values())
            .chain(current.definition_nodes.values())
            .any(|node| node.skin.is_some());
        if has_skin {
            return fallback("skinning");
        }
        // A sampled pose can reuse the installed base only while its geometry,
        // materials, and bindings still describe this revision.
        let compatible = if std::ptr::eq(base.snapshot.document(), current) {
            true
        } else {
            let mut cached = base.compatible_revision.borrow_mut();
            match cached.as_ref() {
                Some((revision, compatible)) if revision == &p.project.revision => *compatible,
                _ => {
                    let compatible = transform_only(base.snapshot.document(), current);
                    *cached = Some((p.project.revision.clone(), compatible));
                    compatible
                }
            }
        };
        if !compatible {
            return fallback("non_transform_change");
        }
        if self.projects.animation.timeline.is_some() {
            return animation_transform_deltas(&self.projects.animation, base, p);
        }
        // Evaluate the ORIGINAL base scene and the current one: the probe
        // above is only the validity check, and the deltas come from the
        // real matrices the two documents evaluate to.
        let Ok(base_view) = base.snapshot.scene_view() else {
            return fallback("evaluation_failed");
        };
        let Ok(current_view) = current.scene_view(Some(scene)) else {
            return fallback("evaluation_failed");
        };
        let (Ok(base_evaluated), Ok(new_evaluated)) = (
            project::evaluate(&base_view),
            project::evaluate(&current_view),
        ) else {
            return fallback("evaluation_failed");
        };
        let mut deltas = serde_json::Map::new();
        let mut changed: std::collections::BTreeSet<project::NodeId> =
            base_evaluated.nodes.keys().copied().collect();
        changed.extend(new_evaluated.nodes.keys().copied());
        for id in changed {
            // After the probe only transform state nodes can exist on one
            // side; they name no draws.
            let (Some(before), Some(after)) =
                (base_evaluated.nodes.get(&id), new_evaluated.nodes.get(&id))
            else {
                continue;
            };
            if before.transform == after.transform {
                continue;
            }
            // A node inside an object definition: its draws surface through
            // instance-use entity ids the fast path does not rewrite.
            if current.definition_nodes.contains_key(&id) {
                return fallback("definition_node");
            }
            let Some(node) = current_view.node(id) else {
                continue;
            };
            match &node.data {
                project::NodeKind::Entity {
                    entity: project::EntityKind::Light,
                    ..
                } => {
                    // a static light answers the same delta a
                    // Shape draw does, keyed by the light node id the
                    // preview's light record pins, so `delta ·
                    // world_from_light` is the new `world_from_light`.
                    // An animated light keeps rebuilding: its record
                    // carries one sample, which endpoint pairs cannot
                    // retarget.
                    if let Err(reason) = delta_pair(before, after, id, &mut deltas) {
                        return fallback(reason);
                    }
                }
                project::NodeKind::Entity {
                    entity: project::EntityKind::Shape,
                    ..
                } => {
                    // Area-light shapes included: `lit::rebind`
                    // rebuilds the emitter from the draw, so the delta
                    // applies as it does for any other shape.
                    if let Err(reason) = delta_pair(before, after, id, &mut deltas) {
                        return fallback(reason);
                    }
                }
                project::NodeKind::Instance { .. } => {
                    if let Err(reason) = delta_pair(before, after, id, &mut deltas) {
                        return fallback(reason);
                    }
                }
                // An AreaLight entity owns no draw (the shapes it lights
                // carry the move as Shapes), and a camera move sends
                // nothing to the display — the viewer camera follows its
                // owner, not the manifest. Scopes, state
                // nodes, configurations and options likewise carry the
                // move to their descendants; the descendants name the
                // draws.
                _ => {}
            }
        }
        json!({
            "fast": true,
            "base_revision": base.snapshot.revision(),
            "revision": p.project.revision,
            "deltas": Value::Object(deltas),
        })
    }
}

fn animation_transform_deltas(
    animation: &crate::state::project_commands::AnimationSession,
    base: &PreviewBase,
    p: &dto::ProjectPreviewTransformsParams,
) -> Value {
    let Some(prepared) = animation.prepared.as_ref() else {
        return fallback("no_animation");
    };
    // Transform deltas cannot show or hide a draw; the frame path does.
    if prepared.has_active_keys() {
        return fallback("active_keys");
    }
    // The displayed package is still `base.snapshot`, even when the project
    // has since changed only by transforms. Evaluate its matrices separately
    // so every animation delta is relative to the matrices the GPU installed.
    let installed_base = base.animation_base.get_or_init(|| {
        let base_view = base.snapshot.scene_view().ok()?;
        Some(project::PreparedAnimation::prepare(
            &base_view,
            &project::AnimationTimeline {
                format: 1,
                fps: 24,
                duration_seconds: 0.0,
                tracks: Vec::new(),
            },
            &std::collections::BTreeMap::new(),
        ))
    });
    let Some(installed_base) = installed_base else {
        return fallback("base_evaluation_failed");
    };
    let frame = prepared.sample(animation.time_seconds);
    let mut deltas = serde_json::Map::new();
    for (id, world) in &frame.world_from_node {
        // Only real draw/light targets may enter the preview patch.
        if !prepared.is_preview_target(*id) {
            continue;
        }
        if installed_base.base_world().get(id) == Some(world) {
            continue;
        }
        let Some(delta) = project::animation_delta(installed_base, *id, *world, false) else {
            continue;
        };
        deltas.insert(id.to_string(), json!([delta.0, delta.0]));
    }
    for (id, world) in &frame.world_from_light {
        if !prepared.is_preview_light_target(*id) {
            continue;
        }
        if installed_base.base_frame().world_from_light.get(id) == Some(world) {
            continue;
        }
        let Some(delta) = project::animation_delta(installed_base, *id, *world, true) else {
            continue;
        };
        deltas.insert(id.to_string(), json!([delta.0, delta.0]));
    }
    json!({
        "fast": true,
        "base_revision": base.snapshot.revision(),
        "revision": p.project.revision,
        "pose_generation": animation.pose_generation,
        "deltas": Value::Object(deltas),
    })
}

/// The `new × base⁻¹` pair for one changed Shape, ObjectInstance, or static light.
/// The preview keys a draw by its `entity_id` and a light by its own record
/// ID. The pair repeats the single static matrix in the wire's historical
/// start/end slots. A non-invertible base matrix is a fallback.
fn delta_pair(
    before: &project::GraphicsState,
    after: &project::GraphicsState,
    id: project::NodeId,
    deltas: &mut serde_json::Map<String, Value>,
) -> Result<(), &'static str> {
    let Some(base_inverse) = project::math::inverse(before.transform) else {
        return Err("singular_base_matrix");
    };
    let delta = after.transform.compose(base_inverse).0;
    deltas.insert(id.to_string(), json!([delta, delta]));
    Ok(())
}

/// The B1 validity probe: with every scene's `State{Transform(_)}` nodes
/// removed (from the node table and from scope children) and labels and
/// editions taken from the current document, the base document must equal
/// the current one in full. Removing rather than matching transform nodes
/// lets the desktop's `set_local_trs`, which rebuilds a group's transform
/// run under new node ids, take the fast path. Anything else that differs
/// (parameters, resources, definition nodes, other nodes, …) is a full
/// rebuild; a camera pose counts as a transform.
pub(crate) fn transform_only(
    base: &project::ProjectDocument,
    current: &project::ProjectDocument,
) -> bool {
    // Compared in place: a large scene is slower to clone than to evaluate.
    // The patterns name every field, so a new one has to be decided here.
    let project::ProjectDocument {
        id,
        title,
        default_scene,
        scenes,
        resources,
        definition_nodes,
        assets,
        folders,
        imports,
    } = base;
    *id == current.id
        && *title == current.title
        && *default_scene == current.default_scene
        && *folders == current.folders
        && *resources == current.resources
        && *assets == current.assets
        && *imports == current.imports
        && scenes.len() == current.scenes.len()
        && scenes
            .iter()
            .zip(&current.scenes)
            .all(|((a_id, a), (b_id, b))| {
                a_id == b_id && (std::sync::Arc::ptr_eq(a, b) || scene_transform_only(a, b))
            })
        && *definition_nodes == current.definition_nodes
}

fn scene_transform_only(base: &project::SceneDocument, current: &project::SceneDocument) -> bool {
    let project::SceneDocument {
        id,
        label,
        location,
        options,
        render_camera,
        coordinate_system,
        world,
        nodes,
    } = base;
    // Everything but the transform nodes, in order.
    fn kept<'a>(
        scene: &'a project::SceneDocument,
        ids: &'a [project::NodeId],
    ) -> impl Iterator<Item = &'a project::NodeId> {
        ids.iter()
            .filter(|id| scene.nodes.get(id).is_some_and(|node| !is_transform(node)))
    }
    let same_node = |a: &project::Node, b: &project::Node| {
        if a == b {
            return true;
        }
        let mut a = a.clone();
        a.label.clone_from(&b.label);
        a.edition.clone_from(&b.edition);
        // An authoring hint for the matrix the transform nodes hold.
        a.base_trs.clone_from(&b.base_trs);
        match (&mut a.data, &b.data) {
            (
                project::NodeKind::Scope { children, .. },
                project::NodeKind::Scope {
                    children: others, ..
                },
            ) if kept(base, children).eq(kept(current, others)) => children.clone_from(others),
            // a camera's pose is its transform (the camera gizmo's
            // `set_local_matrix` rewrites it); dependents of the
            // "camera" coordinate system surface as changed nodes in the caller.
            (
                project::NodeKind::Entity {
                    entity: project::EntityKind::Camera,
                    pose,
                    ..
                },
                project::NodeKind::Entity {
                    entity: project::EntityKind::Camera,
                    pose: other,
                    ..
                },
            ) => *pose = *other,
            _ => {}
        }
        a == *b
    };
    *id == current.id
        && *label == current.label
        && *location == current.location
        && *render_camera == current.render_camera
        && *coordinate_system == current.coordinate_system
        && *world == current.world
        && kept(base, options).eq(kept(current, &current.options))
        && nodes
            .values()
            .filter(|node| !is_transform(node))
            .map(Some)
            .chain(std::iter::repeat(None))
            .zip(
                current
                    .nodes
                    .values()
                    .filter(|node| !is_transform(node))
                    .map(Some)
                    .chain(std::iter::repeat(None)),
            )
            .take_while(|(a, b)| a.is_some() || b.is_some())
            .all(|(a, b)| a.zip(b).is_some_and(|(a, b)| same_node(a, b)))
}

fn is_transform(node: &project::Node) -> bool {
    matches!(
        node.data,
        project::NodeKind::State {
            operation: project::StateOperation::Transform(_),
        }
    )
}
