//! VRM 1.0 spring bones (`VRMC_springBone`), simulated frame by frame so
//! their swing can be baked into rotation keys.
//!
//! Each joint but the last swings toward the next one. A step follows the
//! VRM 1.0 rule: the tail keeps its inertia (less drag), is pulled back
//! toward the rest direction by the stiffness and down by the gravity, is
//! put back at the bone's length from the head, and is pushed out of the
//! spring's colliders. The joint's local rotation is the rest rotation
//! turned from the rest direction to the new one.
//!
//! shortcut: `center` is ignored (the simulation runs in world space) and
//! collider radii ignore their node's scale; honor both if a model needs it.
use crate::animation::quaternion_multiply;
use crate::animation_evaluation::{BaseTrs, quaternion_matrix};
use crate::math::Mat4;
use crate::vrma::rotation_of;
use crate::{NodeId, SpringJoint, SpringShape, VrmSpringBone};

/// The simulated chains of one VRM, with each tail's last two positions.
pub struct SpringSimulation {
    chains: Vec<Chain>,
    colliders: Vec<(NodeId, SpringShape)>,
}

struct Chain {
    /// Parent of the first joint: the animated pose it hangs from.
    parent: NodeId,
    /// The nearest joint of another chain above `parent` (or `parent`
    /// itself), whose simulated swing this chain must follow.
    anchor: Option<NodeId>,
    depth: usize,
    joints: Vec<JointState>,
    /// Indices into the simulation's colliders.
    colliders: Vec<usize>,
}

struct JointState {
    node: NodeId,
    rest: BaseTrs,
    settings: SpringJoint,
    /// The tail's rest position in the joint's local space.
    tail: [f64; 3],
    length: f64,
    previous_tail: [f64; 3],
    current_tail: [f64; 3],
}

/// Why a spring was left out of the simulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedSpring {
    pub index: usize,
    pub reason: &'static str,
}

impl SpringSimulation {
    /// Start every spring at rest under the first frame's pose. `rest` gives
    /// a node's local rest transform, `parent` its parent, `world` its world
    /// matrix in the first frame. A spring whose joints are not a parent
    /// chain, or whose nodes have no pose, is skipped and reported.
    pub fn new(
        spring_bone: &VrmSpringBone,
        rest: &dyn Fn(NodeId) -> Option<BaseTrs>,
        parent: &dyn Fn(NodeId) -> Option<NodeId>,
        world: &dyn Fn(NodeId) -> Option<Mat4>,
    ) -> (Self, Vec<SkippedSpring>) {
        let mut chains = Vec::new();
        let mut skipped = Vec::new();
        for (index, spring) in spring_bone.springs.iter().enumerate() {
            let skip = |reason| SkippedSpring { index, reason };
            let nodes: Vec<NodeId> = spring.joints.iter().map(|joint| joint.node).collect();
            if nodes
                .windows(2)
                .any(|pair| parent(pair[1]) != Some(pair[0]))
            {
                skipped.push(skip("its joints are not a chain of parent and child"));
                continue;
            }
            let Some(chain_parent) = parent(nodes[0]) else {
                skipped.push(skip("its first joint has no parent"));
                continue;
            };
            let Some(mut parent_world) = world(chain_parent) else {
                skipped.push(skip("its parent has no pose"));
                continue;
            };
            let mut joints = Vec::new();
            let mut valid = true;
            for pair in spring.joints.windows(2) {
                let (Some(joint_rest), Some(tail_rest)) = (rest(pair[0].node), rest(pair[1].node))
                else {
                    valid = false;
                    break;
                };
                let joint_world =
                    parent_world.compose(local_matrix(&joint_rest, joint_rest.rotation));
                let head = joint_world.transform_point([0.0; 3]);
                let tail = joint_world.transform_point(tail_rest.translation);
                let length = distance(head, tail);
                if length <= 1e-12 {
                    valid = false;
                    break;
                }
                joints.push(JointState {
                    node: pair[0].node,
                    rest: joint_rest,
                    settings: pair[0].clone(),
                    tail: tail_rest.translation,
                    length,
                    previous_tail: tail,
                    current_tail: tail,
                });
                parent_world = joint_world;
            }
            if !valid {
                skipped.push(skip("a joint has no rest pose or sits on its tail"));
                continue;
            }
            let colliders = spring
                .collider_groups
                .iter()
                .filter_map(|group| spring_bone.collider_groups.get(*group))
                .flatten()
                .copied()
                .collect();
            let depth = std::iter::successors(Some(nodes[0]), |node| parent(*node)).count();
            chains.push(Chain {
                parent: chain_parent,
                anchor: None,
                depth,
                joints,
                colliders,
            });
        }
        // Chains higher in the hierarchy step first, so the ones below can
        // follow their swing.
        chains.sort_by_key(|chain| chain.depth);
        let joints: std::collections::BTreeSet<NodeId> = chains
            .iter()
            .flat_map(|chain| chain.joints.iter().map(|joint| joint.node))
            .collect();
        for chain in &mut chains {
            chain.anchor = std::iter::successors(Some(chain.parent), |node| parent(*node))
                .find(|node| joints.contains(node));
        }
        let colliders = spring_bone
            .colliders
            .iter()
            .map(|collider| (collider.node, collider.shape.clone()))
            .collect();
        (Self { chains, colliders }, skipped)
    }

    /// Advance `dt` seconds under this frame's pose (`world` as in `new`),
    /// returning each simulated joint's new local rotation (x, y, z, w).
    pub fn step(
        &mut self,
        world: &dyn Fn(NodeId) -> Option<Mat4>,
        dt: f64,
    ) -> Vec<(NodeId, [f64; 4])> {
        let colliders: Vec<Option<(Mat4, &SpringShape)>> = self
            .colliders
            .iter()
            .map(|(node, shape)| world(*node).map(|matrix| (matrix, shape)))
            .collect();
        let mut rotations = Vec::new();
        // Each simulated joint's world matrix after its swing.
        let mut swung: std::collections::BTreeMap<NodeId, Mat4> = Default::default();
        for chain in &mut self.chains {
            let Some(mut parent_world) = world(chain.parent) else {
                continue;
            };
            // Carry the anchor's swing (its frame pose to its simulated one)
            // down to this chain's parent.
            if let Some(anchor) = chain.anchor
                && let Some(after) = swung.get(&anchor)
                && let Some(inverse) = world(anchor).and_then(crate::math::inverse)
            {
                parent_world = after.compose(inverse).compose(parent_world);
            }
            for joint in &mut chain.joints {
                let parent_rotation = rotation_of(&parent_world);
                let rest_world_rotation = quaternion_multiply(parent_rotation, joint.rest.rotation);
                let head = parent_world.transform_point(joint.rest.translation);
                let rest_world =
                    parent_world.compose(local_matrix(&joint.rest, joint.rest.rotation));
                let rest_direction = normalized(sub(rest_world.transform_point(joint.tail), head))
                    .unwrap_or([0.0, 1.0, 0.0]);
                let settings = &joint.settings;
                let mut next = joint.current_tail;
                for axis in 0..3 {
                    next[axis] += (joint.current_tail[axis] - joint.previous_tail[axis])
                        * (1.0 - settings.drag_force)
                        + rest_direction[axis] * settings.stiffness * dt
                        + settings.gravity_dir[axis] * settings.gravity_power * dt;
                }
                next = at_length(head, next, joint.length, rest_direction);
                for index in &chain.colliders {
                    if let Some(Some((matrix, shape))) = colliders.get(*index) {
                        next = collide(*matrix, shape, settings.hit_radius, next);
                    }
                }
                next = at_length(head, next, joint.length, rest_direction);
                joint.previous_tail = joint.current_tail;
                joint.current_tail = next;
                let direction = normalized(sub(next, head)).unwrap_or(rest_direction);
                let world_rotation =
                    quaternion_multiply(from_to(rest_direction, direction), rest_world_rotation);
                let local = normalize_quaternion(quaternion_multiply(
                    conjugate(parent_rotation),
                    world_rotation,
                ));
                rotations.push((joint.node, local));
                let after = parent_world.compose(local_matrix(&joint.rest, local));
                swung.insert(joint.node, after);
                parent_world = after;
            }
        }
        rotations
    }

    /// The nodes whose world pose `step` reads: chain parents, their
    /// anchors and colliders.
    pub fn inputs(&self) -> Vec<NodeId> {
        let mut nodes: Vec<NodeId> = self
            .chains
            .iter()
            .flat_map(|chain| [Some(chain.parent), chain.anchor])
            .flatten()
            .collect();
        nodes.extend(self.colliders.iter().map(|(node, _)| *node));
        nodes.sort();
        nodes.dedup();
        nodes
    }
}

/// The swing of one VRM group's springs over a timeline, as one clip.
#[derive(Clone, Debug, PartialEq)]
pub struct SpringBake {
    /// The armature root that carries the clip's Animator.
    pub root: NodeId,
    pub clip: crate::AnimationClip,
    /// Springs left out, with why.
    pub skipped: Vec<String>,
}

/// Simulate the springs of the VRM group `group` over `timeline` (which
/// must not hold the springs' own track) at its fps, from 0 to its end, and
/// return one linear rotation channel per joint, addressed from the
/// armature root: the group's child that holds every joint.
pub fn bake(
    view: &crate::SceneView<'_>,
    timeline: &crate::AnimationTimeline,
    clips: &std::collections::BTreeMap<crate::AssetId, crate::AnimationClip>,
    group: NodeId,
    binding: &str,
) -> crate::Result<SpringBake> {
    use crate::animation_evaluation::find_parent;
    use crate::{AnimationChannel, AnimationInterpolation, AnimationKey, AnimationProperty};
    let invalid = |message: String| crate::ProjectError::Invalid(message);
    let scene = view.scene;
    let spring_bone = scene
        .nodes
        .get(&group)
        .and_then(|node| node.vrm.as_ref())
        .ok_or_else(|| invalid("spring bones need a VRM group".into()))?
        .spring_bone
        .as_ref()
        .ok_or_else(|| invalid("the VRM model has no spring bones".into()))?;
    let parent = |node: NodeId| find_parent(scene, node).map(|(parent, _)| parent);
    // The group's child above every joint.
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
    let mut roots = spring_bone
        .springs
        .iter()
        .flat_map(|spring| &spring.joints)
        .map(|joint| child_of_group(joint.node));
    let root = roots
        .next()
        .flatten()
        .ok_or_else(|| invalid("the spring joints are not inside the VRM group".into()))?;
    if roots.any(|other| other != Some(root)) {
        return Err(invalid(
            "the spring joints do not share one armature root below the VRM group".into(),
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
    let duration = timeline.duration_seconds;
    if !(duration > 0.0 && duration.is_finite()) {
        return Err(invalid("the timeline has no duration to bake".into()));
    }
    // A joint another track already rotates would conflict with the baked
    // channel, and conflicting channels are both dropped: leave its spring out.
    let animated: std::collections::BTreeSet<NodeId> = timeline
        .tracks
        .iter()
        .flat_map(|track| {
            let animators = crate::animation_evaluation::matching_animators_from_scene(
                scene,
                view.document,
                &track.binding,
            );
            track
                .placements
                .iter()
                .filter_map(|placement| clips.get(&placement.clip))
                .flat_map(|clip| &clip.channels)
                .filter(|channel| channel.property == AnimationProperty::Rotation)
                .flat_map(move |channel| {
                    animators.clone().into_iter().filter_map(move |animator| {
                        crate::animation_evaluation::resolve_target_path(
                            scene,
                            animator,
                            &channel.target_path,
                        )
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let name = |spring: &crate::Spring, index: usize| {
        spring.name.clone().unwrap_or_else(|| format!("#{index}"))
    };
    let mut skipped = Vec::new();
    let mut free = spring_bone.clone();
    free.springs.clear();
    for (index, spring) in spring_bone.springs.iter().enumerate() {
        if spring
            .joints
            .iter()
            .any(|joint| animated.contains(&joint.node))
        {
            skipped.push(format!(
                "spring {}: another track already rotates one of its joints",
                name(spring, index)
            ));
        } else {
            free.springs.push(spring.clone());
        }
    }
    let spring_bone = &free;
    let prepared = crate::PreparedAnimation::prepare(view, timeline, clips);
    let fps = timeline.fps.max(1) as f64;
    // Every frame, then the exact end when it falls between frames, so the
    // clip covers the whole timeline.
    let mut times: Vec<f64> = (0..)
        .map(|frame| frame as f64 / fps)
        .take_while(|time| *time < duration - 1e-9)
        .collect();
    times.push(duration);
    let first = prepared.sample(0.0);
    let (mut simulation, rejected) = SpringSimulation::new(spring_bone, &rest, &parent, &|node| {
        first.world_from_node.get(&node).copied()
    });
    skipped.extend(rejected.into_iter().map(|skip| {
        format!(
            "spring {}: {}",
            name(&spring_bone.springs[skip.index], skip.index),
            skip.reason
        )
    }));
    let mut keys: std::collections::BTreeMap<NodeId, Vec<AnimationKey>> = Default::default();
    let mut previous = 0.0;
    for (frame, &time) in times.iter().enumerate() {
        let pose = if frame == 0 {
            first.clone()
        } else {
            prepared.sample(time)
        };
        let world = |node: NodeId| pose.world_from_node.get(&node).copied();
        let dt = if frame == 0 {
            1.0 / fps
        } else {
            time - previous
        };
        previous = time;
        for (node, rotation) in simulation.step(&world, dt) {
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
            let label = scene
                .nodes
                .get(&node)
                .map(|n| n.label.as_str())
                .unwrap_or("?");
            skipped.push(format!(
                "joint {label}: a node on its path shares its name with a sibling"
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
            "no spring joint could be baked: {}",
            skipped.join("; ")
        )));
    }
    Ok(SpringBake {
        root,
        clip: crate::AnimationClip {
            format: 1,
            duration_seconds: duration,
            channels,
            default_binding: None,
        },
        skipped,
    })
}

fn local_matrix(rest: &BaseTrs, rotation: [f64; 4]) -> Mat4 {
    Mat4::translation(
        rest.translation[0],
        rest.translation[1],
        rest.translation[2],
    )
    .compose(quaternion_matrix(rotation))
    .compose(Mat4::scale(rest.scale[0], rest.scale[1], rest.scale[2]))
}

/// `point` pushed out of the collider's shape grown by `hit_radius`.
fn collide(matrix: Mat4, shape: &SpringShape, hit_radius: f64, point: [f64; 3]) -> [f64; 3] {
    let (center, radius) = match shape {
        SpringShape::Sphere { offset, radius } => (matrix.transform_point(*offset), *radius),
        SpringShape::Capsule {
            offset,
            radius,
            tail,
        } => {
            let a = matrix.transform_point(*offset);
            let b = matrix.transform_point(*tail);
            let ab = sub(b, a);
            let length_squared = dot(ab, ab);
            let t = if length_squared > 0.0 {
                (dot(sub(point, a), ab) / length_squared).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (
                [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t],
                *radius,
            )
        }
    };
    let reach = radius + hit_radius;
    let offset = sub(point, center);
    let distance = dot(offset, offset).sqrt();
    if distance >= reach {
        return point;
    }
    let direction = normalized(offset).unwrap_or([0.0, 1.0, 0.0]);
    [
        center[0] + direction[0] * reach,
        center[1] + direction[1] * reach,
        center[2] + direction[2] * reach,
    ]
}

/// `point` moved along its direction from `head` to `length` away.
fn at_length(head: [f64; 3], point: [f64; 3], length: f64, fallback: [f64; 3]) -> [f64; 3] {
    let direction = normalized(sub(point, head)).unwrap_or(fallback);
    [
        head[0] + direction[0] * length,
        head[1] + direction[1] * length,
        head[2] + direction[2] * length,
    ]
}

/// The shortest rotation turning unit `a` onto unit `b`.
pub(crate) fn from_to(a: [f64; 3], b: [f64; 3]) -> [f64; 4] {
    let d = dot(a, b);
    if d < -1.0 + 1e-9 {
        // Opposite: half a turn about any axis perpendicular to `a`.
        let other = if a[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let axis = normalized(cross(a, other)).unwrap_or([0.0, 0.0, 1.0]);
        return [axis[0], axis[1], axis[2], 0.0];
    }
    let c = cross(a, b);
    normalize_quaternion([c[0], c[1], c[2], 1.0 + d])
}

pub(crate) fn rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    quaternion_matrix(q).transform_point(v)
}

pub(crate) fn conjugate(q: [f64; 4]) -> [f64; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

pub(crate) fn normalize_quaternion(q: [f64; 4]) -> [f64; 4] {
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        q.map(|v| v / norm)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

pub(crate) fn normalized(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = dot(v, v).sqrt();
    (length > 1e-12 && length.is_finite()).then(|| v.map(|x| x / length))
}

#[cfg(test)]
#[path = "spring_bone/tests.rs"]
mod tests;
