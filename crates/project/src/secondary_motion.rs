//! Baking a VRM group's secondary motion, its node constraints and spring
//! bones, over a timeline into one clip.
use crate::animation_evaluation::{BaseTrs, find_parent};
use crate::math::Mat4;
use crate::node_constraint::ConstraintSolver;
use crate::spring_bone::SpringSimulation;
use crate::{
    AnimationChannel, AnimationClip, AnimationInterpolation, AnimationKey, AnimationProperty,
    AnimationTimeline, AssetId, NodeId, SceneView,
};
use std::collections::{BTreeMap, BTreeSet};

/// One VRM group's baked secondary motion.
#[derive(Clone, Debug, PartialEq)]
pub struct SecondaryBake {
    /// The armature root that carries the clip's Animator.
    pub root: NodeId,
    pub clip: AnimationClip,
    /// Constraints and springs left out, with why.
    pub skipped: Vec<String>,
}

/// Solve the node constraints, then simulate the spring bones on that pose,
/// for the VRM group `group` over `timeline` (which must not hold this
/// bake's own track) at its fps, from 0 to its exact end. Returns one linear
/// rotation channel per constrained node and spring joint, addressed from
/// the armature root: the group's child that holds all of them.
pub fn bake(
    view: &SceneView<'_>,
    timeline: &AnimationTimeline,
    clips: &BTreeMap<AssetId, AnimationClip>,
    group: NodeId,
    binding: &str,
) -> crate::Result<SecondaryBake> {
    let invalid = |message: String| crate::ProjectError::Invalid(message);
    let scene = view.scene;
    let vrm = scene
        .nodes
        .get(&group)
        .and_then(|node| node.vrm.as_ref())
        .ok_or_else(|| invalid("secondary motion needs a VRM group".into()))?;
    let empty = crate::VrmSpringBone::default();
    let spring_bone = vrm.spring_bone.as_ref().unwrap_or(&empty);
    if spring_bone.springs.is_empty() && vrm.node_constraints.is_empty() {
        return Err(invalid(
            "the VRM model has no spring bones or node constraints".into(),
        ));
    }
    let duration = timeline.duration_seconds;
    if !(duration > 0.0 && duration.is_finite()) {
        return Err(invalid("the timeline has no duration to bake".into()));
    }
    let parent = |node: NodeId| find_parent(scene, node).map(|(parent, _)| parent);
    // The group's child above every baked node.
    let child_of_group = |node: NodeId| {
        let mut current = node;
        loop {
            let up = parent(current)?;
            if up == group {
                return Some(current);
            }
            current = up;
        }
    };
    let mut roots = vrm
        .node_constraints
        .iter()
        .map(|constraint| constraint.node)
        .chain(
            spring_bone
                .springs
                .iter()
                .flat_map(|s| s.joints.iter().map(|j| j.node)),
        )
        .map(child_of_group);
    let root = roots
        .next()
        .flatten()
        .ok_or_else(|| invalid("the baked nodes are not inside the VRM group".into()))?;
    if roots.any(|other| other != Some(root)) {
        return Err(invalid(
            "the constrained nodes and spring joints do not share one armature root below the VRM group"
                .into(),
        ));
    }
    let evaluated = crate::evaluate(view)?;
    let rest = |node: NodeId| {
        crate::animation_evaluation::key_base_trs(view, &evaluated, node, binding)
            .ok()
            .map(|trs| BaseTrs {
                translation: trs.translation,
                rotation: trs.rotation,
                scale: trs.scale,
            })
    };
    // A node another track already rotates would conflict with the baked
    // channel, and conflicting channels are both dropped: leave it out.
    let animated = rotated_by_tracks(view, timeline, clips);
    let mut skipped = Vec::new();
    let label = |node: NodeId| {
        scene
            .nodes
            .get(&node)
            .map(|n| n.label.clone())
            .unwrap_or_else(|| "?".into())
    };
    let constraints: Vec<_> = vrm
        .node_constraints
        .iter()
        .filter(|constraint| {
            let free = !animated.contains(&constraint.node);
            if !free {
                skipped.push(format!(
                    "constraint on {}: another track already rotates it",
                    label(constraint.node)
                ));
            }
            free
        })
        .cloned()
        .collect();
    let constrained: BTreeSet<NodeId> = constraints.iter().map(|c| c.node).collect();
    let name = |spring: &crate::Spring, index: usize| {
        spring.name.clone().unwrap_or_else(|| format!("#{index}"))
    };
    let mut springs = spring_bone.clone();
    springs.springs.clear();
    for (index, spring) in spring_bone.springs.iter().enumerate() {
        let taken = spring
            .joints
            .iter()
            .any(|joint| animated.contains(&joint.node) || constrained.contains(&joint.node));
        if taken {
            skipped.push(format!(
                "spring {}: one of its joints is already rotated by another track or a constraint",
                name(spring, index)
            ));
        } else {
            springs.springs.push(spring.clone());
        }
    }
    let (solver, rejected) = ConstraintSolver::new(&constraints, &rest, &parent);
    skipped.extend(
        rejected
            .into_iter()
            .map(|(node, reason)| format!("constraint on {}: {reason}", label(node))),
    );
    let constraint_rest: BTreeMap<NodeId, BaseTrs> = constraints
        .iter()
        .filter_map(|c| Some((c.node, rest(c.node)?)))
        .collect();
    let prepared = crate::PreparedAnimation::prepare(view, timeline, clips);
    let fps = timeline.fps.max(1) as f64;
    // Every frame, then the exact end when it falls between frames, so the
    // clip covers the whole timeline.
    let mut times: Vec<f64> = (0..)
        .map(|frame| frame as f64 / fps)
        .take_while(|time| *time < duration - 1e-9)
        .collect();
    times.push(duration);
    let mut simulation = None;
    let mut keys: BTreeMap<NodeId, Vec<AnimationKey>> = BTreeMap::new();
    let mut previous = 0.0;
    for (frame, &time) in times.iter().enumerate() {
        // Placements end before the timeline's end; read the last pose
        // just inside it so the final key does not drop every clip.
        let pose = prepared.sample(if frame + 1 == times.len() && frame > 0 {
            time - 1e-6
        } else {
            time
        });
        let raw = |node: NodeId| pose.world_from_node.get(&node).copied();
        let solved: BTreeMap<NodeId, [f64; 4]> = solver.solve(&raw).into_iter().collect();
        // The pose with the constraints applied, carried down to descendants.
        let mut cache: BTreeMap<NodeId, Option<Mat4>> = BTreeMap::new();
        let posed = |node: NodeId| {
            crate::node_constraint::posed_world(
                node,
                &raw,
                &parent,
                &solved,
                &constraint_rest,
                &mut cache,
            )
        };
        let posed = std::cell::RefCell::new(posed);
        let world = |node: NodeId| (posed.borrow_mut())(node);
        let simulation = simulation.get_or_insert_with(|| {
            let (simulation, rejected) = SpringSimulation::new(&springs, &rest, &parent, &world);
            skipped.extend(rejected.into_iter().map(|skip| {
                format!(
                    "spring {}: {}",
                    name(&springs.springs[skip.index], skip.index),
                    skip.reason
                )
            }));
            simulation
        });
        let dt = if frame == 0 {
            1.0 / fps
        } else {
            time - previous
        };
        previous = time;
        let swung = simulation.step(&world, dt);
        for (node, rotation) in solved.into_iter().chain(swung) {
            keys.entry(node).or_default().push(AnimationKey {
                time_seconds: time,
                value: rotation.to_vec(),
                in_tangent: None,
                out_tangent: None,
            });
        }
    }
    let mut channels = Vec::new();
    for (node, keys) in keys {
        let Some(path) = crate::vrma::label_path(view, root, node) else {
            skipped.push(format!(
                "{}: a node on its path shares its name with a sibling",
                label(node)
            ));
            continue;
        };
        channels.push(AnimationChannel {
            target_path: path,
            property: AnimationProperty::Rotation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys,
        });
    }
    if channels.is_empty() {
        return Err(invalid(format!(
            "nothing could be baked: {}",
            skipped.join("; ")
        )));
    }
    Ok(SecondaryBake {
        root,
        clip: AnimationClip {
            format: 1,
            duration_seconds: duration,
            channels,
            default_binding: None,
        },
        skipped,
    })
}

/// Nodes another track of `timeline` rotates.
fn rotated_by_tracks(
    view: &SceneView<'_>,
    timeline: &AnimationTimeline,
    clips: &BTreeMap<AssetId, AnimationClip>,
) -> BTreeSet<NodeId> {
    let scene = view.scene;
    let mut nodes = BTreeSet::new();
    for track in &timeline.tracks {
        let animators = crate::animation_evaluation::matching_animators_from_scene(
            scene,
            view.document,
            &track.binding,
        );
        for channel in track
            .placements
            .iter()
            .filter_map(|placement| clips.get(&placement.clip))
            .flat_map(|clip| &clip.channels)
            .filter(|channel| channel.property == AnimationProperty::Rotation)
        {
            nodes.extend(animators.iter().filter_map(|animator| {
                crate::animation_evaluation::resolve_target_path(
                    scene,
                    *animator,
                    &channel.target_path,
                )
            }));
        }
    }
    nodes
}
