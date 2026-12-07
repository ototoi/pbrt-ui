//! CPU linear blend skinning shared by export paths.
//!
//! The mesh is deformed into the shape node's local space. Callers provide
//! the shape and joint world matrices from the same evaluated pose; a joint
//! absent from that pose keeps its bind-pose contribution.
use crate::math::{Mat4, inverse};
use crate::{AnimationDiagnostic, NodeId, Skin};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub struct SkinnedMesh {
    pub mesh: mesh::Mesh,
    pub diagnostics: Vec<AnimationDiagnostic>,
}

/// A deformed mesh in the preview vertex-buffer layout: positions rebased by
/// the mesh record's `origin_f64`, f32 normals, and object-space bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct DeformedVertices {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub bounds: protocol::Bounds,
}

/// Convert an already deformed mesh to the preview vertex-buffer form.
/// Positions are rebased by `origin` so they can replace the existing vertex
/// buffer in place; normals are empty when the source mesh has none.
pub fn deformed_vertices(mesh: &mesh::Mesh, origin: [f64; 3]) -> DeformedVertices {
    let mut positions = Vec::with_capacity(mesh.vertex_count());
    let mut bounds = protocol::Bounds {
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
    };
    for vertex in 0..mesh.vertex_count() {
        let source = match &mesh.positions {
            mesh::Positions::F32(values) => values[vertex].map(f64::from),
            mesh::Positions::F64(values) => values[vertex],
        };
        let rebased = [
            source[0] - origin[0],
            source[1] - origin[1],
            source[2] - origin[2],
        ];
        let position = rebased.map(|value| value as f32);
        for (axis, value) in position.iter().enumerate() {
            bounds.min[axis] = bounds.min[axis].min(f64::from(*value));
            bounds.max[axis] = bounds.max[axis].max(f64::from(*value));
        }
        positions.push(position);
    }
    if positions.is_empty() {
        bounds = protocol::Bounds::empty();
    }
    let normals = mesh
        .normals
        .as_ref()
        .filter(|normals| normals.len() == positions.len())
        .cloned()
        .unwrap_or_default();
    DeformedVertices {
        positions,
        normals,
        bounds,
    }
}

/// Deform `mesh` with the skin's joint palette.
///
/// For a vertex `v`, the result is
/// `inverse(W_shape) * sum_j w_j * W_joint_j * inverse_bind_j * v`.
/// Normals use the inverse transpose of the same blended matrix and are
/// renormalized. A joint missing from `joint_world` contributes the bind
/// pose (identity in the shape's local space) and raises a diagnostic.
pub fn linear_blend_skinning(
    mesh: &mesh::Mesh,
    skin: &Skin,
    shape_world: Mat4,
    joint_world: &BTreeMap<NodeId, Mat4>,
) -> SkinnedMesh {
    let mut diagnostics = Vec::new();
    let Some(shape_inverse) = inverse(shape_world) else {
        diagnostics.push(diagnostic(
            "skin_shape_transform_singular",
            "the skinned shape's world transform is not invertible; the mesh is left in bind pose",
            None,
        ));
        return SkinnedMesh {
            mesh: mesh.clone(),
            diagnostics,
        };
    };
    if skin.joints.len() != skin.inverse_bind.len() {
        diagnostics.push(diagnostic(
            "skin_inverse_bind_count",
            "the Skin joint count does not match its inverse bind matrix count",
            None,
        ));
    }

    let mut joint_matrices = Vec::with_capacity(skin.joints.len());
    for (index, joint) in skin.joints.iter().enumerate() {
        let matrix = skin.inverse_bind.get(index).and_then(|inverse_bind| {
            joint_world
                .get(joint)
                .map(|world| shape_inverse.compose(world.compose(Mat4(*inverse_bind))))
        });
        joint_matrices.push(matrix);
    }

    let (Some(joints), Some(weights)) = (&mesh.joints, &mesh.weights) else {
        diagnostics.push(diagnostic(
            "skin_attributes_missing",
            "the mesh has no skin joint/weight attributes; the mesh is left in bind pose",
            None,
        ));
        return SkinnedMesh {
            mesh: mesh.clone(),
            diagnostics,
        };
    };

    let mut missing_joints = BTreeSet::new();
    let mut invalid_indices = BTreeSet::new();
    let mut positions = match &mesh.positions {
        mesh::Positions::F32(values) => mesh::Positions::F32(Vec::with_capacity(values.len())),
        mesh::Positions::F64(values) => mesh::Positions::F64(Vec::with_capacity(values.len())),
    };
    let mut normals = mesh
        .normals
        .as_ref()
        .map(|values| Vec::with_capacity(values.len()));

    for vertex in 0..mesh.vertex_count() {
        let mut blended = [0.; 16];
        for slot in 0..4 {
            let weight = f64::from(weights[vertex][slot]);
            if weight == 0. {
                continue;
            }
            let joint_index = joints[vertex][slot] as usize;
            let matrix = match joint_matrices.get(joint_index).and_then(|matrix| *matrix) {
                Some(matrix) => matrix,
                None => {
                    if joint_index < skin.joints.len() {
                        missing_joints.insert(joint_index);
                    } else {
                        invalid_indices.insert(joints[vertex][slot]);
                    }
                    // Bind pose in shape-local space.
                    Mat4::identity()
                }
            };
            for (value, joint_value) in blended.iter_mut().zip(matrix.0) {
                *value += weight * joint_value;
            }
        }
        let blended = Mat4(blended);
        let source_position = match &mesh.positions {
            mesh::Positions::F32(values) => values[vertex].map(f64::from),
            mesh::Positions::F64(values) => values[vertex],
        };
        let deformed_position = if blended == Mat4::identity() {
            source_position
        } else {
            blended.transform_point(source_position)
        };
        match &mut positions {
            mesh::Positions::F32(values) => {
                values.push(deformed_position.map(|value| value as f32))
            }
            mesh::Positions::F64(values) => values.push(deformed_position),
        }

        if let (Some(source_normals), Some(output_normals)) = (&mesh.normals, &mut normals) {
            let source_normal = source_normals[vertex];
            let normal = if blended == Mat4::identity() {
                source_normal
            } else {
                inverse(blended)
                    .map(|inverse_blend| {
                        let n = source_normal.map(f64::from);
                        let transformed = [
                            inverse_blend.0[0] * n[0]
                                + inverse_blend.0[4] * n[1]
                                + inverse_blend.0[8] * n[2],
                            inverse_blend.0[1] * n[0]
                                + inverse_blend.0[5] * n[1]
                                + inverse_blend.0[9] * n[2],
                            inverse_blend.0[2] * n[0]
                                + inverse_blend.0[6] * n[1]
                                + inverse_blend.0[10] * n[2],
                        ];
                        let length = transformed
                            .iter()
                            .map(|value| value * value)
                            .sum::<f64>()
                            .sqrt();
                        if length > 0. && length.is_finite() {
                            transformed.map(|value| (value / length) as f32)
                        } else {
                            source_normal
                        }
                    })
                    .unwrap_or(source_normal)
            };
            output_normals.push(normal);
        }
    }

    for index in missing_joints {
        let joint = skin.joints[index];
        diagnostics.push(diagnostic(
            "skin_joint_missing",
            format!("skin joint {joint} is missing from the evaluated pose; bind pose is used"),
            Some(joint),
        ));
    }
    for index in invalid_indices {
        diagnostics.push(diagnostic(
            "skin_joint_index_invalid",
            format!(
                "skin joint index {index} is outside the Skin joint palette; bind pose is used"
            ),
            None,
        ));
    }

    let mut deformed = mesh.clone();
    deformed.positions = positions;
    deformed.normals = normals;
    SkinnedMesh {
        mesh: deformed,
        diagnostics,
    }
}

fn diagnostic(code: &str, message: impl Into<String>, node: Option<NodeId>) -> AnimationDiagnostic {
    AnimationDiagnostic {
        code: code.into(),
        message: message.into(),
        node,
        binding: None,
        target_path: Vec::new(),
        property: None,
        track: None,
        clip: None,
    }
}
