//! VRM Animation (`.vrma`) retargeting onto a VRM 1.0 model.
//!
//! The VRMA's humanoid bone rotations go through the normalized humanoid
//! space of the VRM 1.0 spec: `n = Wp_src · q · Wb_src⁻¹`, then the target's
//! local rotation is `Wp_tgt⁻¹ · n · Wb_tgt`. `Wb` is a bone's rest world
//! rotation and `Wp` the rest world rotation of the frame its local
//! transform lives in. The hips translation is moved through model space and
//! scaled by the ratio of the two hips heights. Both maps are linear on the
//! key values, so LINEAR, STEP and CUBICSPLINE keys convert key by key.

use crate::math::{Mat4, inverse};
use crate::{
    AnimationChannel, AnimationClip, AnimationInterpolation, AnimationKey, AnimationProperty,
    NodeId, ProjectError, Result, SceneView,
};
use std::collections::{BTreeMap, BTreeSet};

/// One channel of a VRMA: key values in the VRMA's own node space.
#[derive(Clone, Debug, PartialEq)]
pub struct VrmaKeys {
    pub interpolation: AnimationInterpolation,
    pub keys: Vec<AnimationKey>,
}

/// A humanoid bone of either side, at rest, in model space.
#[derive(Clone, Debug, PartialEq)]
pub struct RestBone {
    /// The bone's world transform.
    pub world: Mat4,
    /// The frame its local transform is relative to (`world · local⁻¹`).
    pub parent_frame: Mat4,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VrmaMotion {
    pub bones: BTreeMap<String, RestBone>,
    pub rotations: BTreeMap<String, VrmaKeys>,
    /// Only the hips translation is used.
    pub hips_translation: Option<VrmaKeys>,
    /// Expression name -> weight keys (value `[w]`).
    pub expressions: BTreeMap<String, VrmaKeys>,
    pub duration_seconds: f64,
    /// The model's up direction in the import's basis (glTF +Y converted);
    /// zero means +Y.
    pub up: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct TargetBone {
    /// Node labels from the VRM group, as clip channels address them.
    pub path: Vec<String>,
    pub rest: RestBone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RetargetTarget {
    /// The VRM group's Animator binding.
    pub binding: String,
    pub bones: BTreeMap<String, TargetBone>,
    pub expressions: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RetargetReport {
    /// VRMA bones with keys the model does not have.
    pub missing_bones: Vec<String>,
    /// VRMA expressions the model does not have.
    pub missing_expressions: Vec<String>,
}

/// The retarget rig of the VRM group `group` in `view`'s scene.
pub fn retarget_target(view: &SceneView<'_>, group: NodeId) -> Result<RetargetTarget> {
    let invalid = |message: &str| ProjectError::Invalid(message.into());
    let scene = view.scene;
    let node = scene
        .nodes
        .get(&group)
        .ok_or_else(|| invalid("VRMA target node not found in the scene"))?;
    let vrm = node
        .vrm
        .as_ref()
        .ok_or_else(|| invalid("a VRMA target must be a VRM group"))?;
    let binding = node
        .animator
        .as_ref()
        .map(|animator| animator.binding.clone())
        .ok_or_else(|| invalid("the VRM group has no Animator"))?;
    let evaluated = crate::evaluate(view)?;
    let group_world = evaluated
        .world_from_node(group)
        .ok_or_else(|| invalid("the VRM group has no transform"))?;
    let to_model = inverse(group_world).ok_or_else(|| invalid("the VRM group is singular"))?;
    let mut bones = BTreeMap::new();
    for (name, &bone) in &vrm.humanoid {
        let Some(path) = label_path(view, group, bone) else {
            continue;
        };
        let (Some(world), Ok(local)) = (
            evaluated.world_from_node(bone),
            crate::animation_evaluation::key_base_trs(view, &evaluated, bone, &binding),
        ) else {
            continue;
        };
        let local = Mat4::translation(
            local.translation[0],
            local.translation[1],
            local.translation[2],
        )
        .compose(quaternion_matrix(local.rotation))
        .compose(Mat4::scale(local.scale[0], local.scale[1], local.scale[2]));
        let world = to_model.compose(world);
        let Some(parent_frame) = inverse(local).map(|inverse| world.compose(inverse)) else {
            continue;
        };
        bones.insert(
            name.clone(),
            TargetBone {
                path,
                rest: RestBone {
                    world,
                    parent_frame,
                },
            },
        );
    }
    Ok(RetargetTarget {
        binding,
        bones,
        expressions: vrm.expressions.keys().cloned().collect(),
    })
}

/// Node labels from `group` (exclusive) down to `node`, when each label is
/// unique among its siblings, so the clip path resolves back to `node`.
fn label_path(view: &SceneView<'_>, group: NodeId, node: NodeId) -> Option<Vec<String>> {
    let scene = view.scene;
    let mut path = Vec::new();
    let mut current = node;
    while current != group {
        let (parent, _) = crate::animation_evaluation::find_parent(scene, current)?;
        let label = &scene.nodes.get(&current)?.label;
        let siblings = match &scene.nodes.get(&parent)?.data {
            crate::NodeKind::Scope { children, .. } => children,
            _ => return None,
        };
        if siblings
            .iter()
            .filter(|id| scene.nodes.get(id).is_some_and(|n| &n.label == label))
            .count()
            != 1
        {
            return None;
        }
        path.push(label.clone());
        current = parent;
    }
    path.reverse();
    Some(path)
}

/// The clip that plays `motion` on `target`.
pub fn retarget(motion: &VrmaMotion, target: &RetargetTarget) -> (AnimationClip, RetargetReport) {
    let mut report = RetargetReport::default();
    let mut channels = Vec::new();
    for (name, keys) in &motion.rotations {
        let (Some(source), Some(target_bone)) = (motion.bones.get(name), target.bones.get(name))
        else {
            report.missing_bones.push(name.clone());
            continue;
        };
        // r = Wp_tgt⁻¹ · Wp_src · q · Wb_src⁻¹ · Wb_tgt
        let left = multiply(
            conjugate(rotation_of(&target_bone.rest.parent_frame)),
            rotation_of(&source.parent_frame),
        );
        let right = multiply(
            conjugate(rotation_of(&source.world)),
            rotation_of(&target_bone.rest.world),
        );
        let map = |value: &[f64]| -> Vec<f64> {
            multiply(
                multiply(left, [value[0], value[1], value[2], value[3]]),
                right,
            )
            .to_vec()
        };
        channels.push(channel(
            target_bone.path.clone(),
            AnimationProperty::Rotation,
            None,
            keys,
            map,
        ));
    }
    if let (Some(keys), Some(source), Some(target_hips)) = (
        &motion.hips_translation,
        motion.bones.get("hips"),
        target.bones.get("hips"),
    ) {
        // Height along the model's up axis: a sideways hips offset is not height.
        let up = if motion.up == [0.0; 3] {
            [0.0, 1.0, 0.0]
        } else {
            motion.up
        };
        let height = |m: &Mat4| m.0[3] * up[0] + m.0[7] * up[1] + m.0[11] * up[2];
        let source_height = height(&source.world);
        let target_height = height(&target_hips.rest.world);
        // A hips at or below the origin (either side) gives no usable scale.
        let ratio = if source_height > 1e-9 && target_height > 1e-9 {
            target_height / source_height
        } else {
            1.0
        };
        if let Some(to_target) = inverse(target_hips.rest.parent_frame) {
            let from_source = source.parent_frame;
            // Tangents are directions: no translation part.
            let point = |value: &[f64]| -> Vec<f64> {
                let model = from_source.transform_point([value[0], value[1], value[2]]);
                to_target.transform_point(model.map(|v| v * ratio)).to_vec()
            };
            let origin =
                to_target.transform_point(from_source.transform_point([0.0; 3]).map(|v| v * ratio));
            let mut channel = channel(
                target_hips.path.clone(),
                AnimationProperty::Translation,
                None,
                keys,
                point,
            );
            for key in &mut channel.keys {
                for tangent in [&mut key.in_tangent, &mut key.out_tangent]
                    .into_iter()
                    .flatten()
                {
                    for (value, origin) in tangent.iter_mut().zip(origin) {
                        *value -= origin;
                    }
                }
            }
            channels.push(channel);
        }
    }
    for (name, keys) in &motion.expressions {
        if !target.expressions.contains(name) {
            report.missing_expressions.push(name.clone());
            continue;
        }
        channels.push(channel(
            Vec::new(),
            AnimationProperty::Expression,
            Some(name.clone()),
            keys,
            |value: &[f64]| value.to_vec(),
        ));
    }
    let clip = AnimationClip {
        format: 1,
        duration_seconds: motion.duration_seconds,
        channels,
        default_binding: Some(target.binding.clone()),
    };
    (clip, report)
}

fn channel(
    target_path: Vec<String>,
    property: AnimationProperty,
    expression: Option<String>,
    keys: &VrmaKeys,
    map: impl Fn(&[f64]) -> Vec<f64>,
) -> AnimationChannel {
    AnimationChannel {
        target_path,
        property,
        expression,
        interpolation: keys.interpolation,
        keys: keys
            .keys
            .iter()
            .map(|key| AnimationKey {
                time_seconds: key.time_seconds,
                value: map(&key.value),
                in_tangent: key.in_tangent.as_deref().map(&map),
                out_tangent: key.out_tangent.as_deref().map(&map),
            })
            .collect(),
    }
}

/// glTF order: x, y, z, w.
pub(crate) fn multiply(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn conjugate(q: [f64; 4]) -> [f64; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

/// The rotation of an affine matrix with positive scale (scale removed).
pub fn rotation_of(m: &Mat4) -> [f64; 4] {
    let m = m.0;
    let column = |c: usize| {
        let v = [m[c], m[4 + c], m[8 + c]];
        let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if length > 0.0 {
            v.map(|x| x / length)
        } else {
            v
        }
    };
    let (x, y, z) = (column(0), column(1), column(2));
    // r[row][col]
    let r = [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]];
    let trace = r[0][0] + r[1][1] + r[2][2];
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (r[2][1] - r[1][2]) / s,
            (r[0][2] - r[2][0]) / s,
            (r[1][0] - r[0][1]) / s,
            0.25 * s,
        ]
    } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
        let s = (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt() * 2.0;
        [
            0.25 * s,
            (r[0][1] + r[1][0]) / s,
            (r[0][2] + r[2][0]) / s,
            (r[2][1] - r[1][2]) / s,
        ]
    } else if r[1][1] > r[2][2] {
        let s = (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt() * 2.0;
        [
            (r[0][1] + r[1][0]) / s,
            0.25 * s,
            (r[1][2] + r[2][1]) / s,
            (r[0][2] - r[2][0]) / s,
        ]
    } else {
        let s = (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt() * 2.0;
        [
            (r[0][2] + r[2][0]) / s,
            (r[1][2] + r[2][1]) / s,
            0.25 * s,
            (r[1][0] - r[0][1]) / s,
        ]
    };
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    q.map(|v| v / norm)
}

pub fn quaternion_matrix(q: [f64; 4]) -> Mat4 {
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let [x, y, z, w] = if norm > 0.0 {
        q.map(|v| v / norm)
    } else {
        [0., 0., 0., 1.]
    };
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

#[cfg(test)]
#[path = "vrma/tests.rs"]
mod tests;
