//! glTF skins: the joint node ids and inverse bind matrices a shape's Skin
//! component names. Mesh joint indices are positions in `Skin::joints`.
use crate::axis::BasisChange;
use crate::nodes::BuiltNodes;
use crate::source::Buffers;
use project::{Bone, ImportDiagnostic, NodeId, Skin};
use std::collections::{BTreeMap, BTreeSet};

/// Attaches Skin components to the shapes of nodes that use a skin, and Bone
/// markers to the joint nodes. A skin whose joints or inverse bind matrices
/// cannot be represented is skipped with a warning.
pub fn apply(
    document: &gltf::Document,
    buffers: &Buffers,
    built: &mut BuiltNodes,
    warn: &mut Vec<ImportDiagnostic>,
    basis: &BasisChange,
) {
    let mut failed = BTreeSet::new();
    let mut bone_joints = BTreeSet::new();
    for source in document.nodes() {
        let Some(gltf_skin) = source.skin() else {
            continue;
        };
        let Some(shape_ids) = built.shapes.get(&source.index()) else {
            continue;
        };
        if shape_ids.is_empty() {
            continue;
        }
        let Some(skin) = import_skin(&gltf_skin, buffers, &built.node_map, basis) else {
            if failed.insert(gltf_skin.index()) {
                warn.push(ImportDiagnostic::warning(
                    "gltf_skin_skipped",
                    format!(
                        "Skin {} could not be imported; its meshes keep the bind pose.",
                        gltf_skin.index()
                    ),
                    None,
                ));
            }
            continue;
        };
        bone_joints.extend(skin.joints.iter().copied());
        for shape in shape_ids {
            if let Some(node) = built.nodes.get_mut(shape) {
                node.skin = Some(skin.clone());
            }
        }
    }
    for id in bone_joints {
        if let Some(node) = built.nodes.get_mut(&id) {
            node.bone = Some(Bone {});
        }
    }
}

fn import_skin(
    skin: &gltf::Skin<'_>,
    buffers: &Buffers,
    node_map: &BTreeMap<usize, NodeId>,
    basis: &BasisChange,
) -> Option<Skin> {
    let joints = skin
        .joints()
        .map(|joint| node_map.get(&joint.index()).copied())
        .collect::<Option<Vec<_>>>()?;
    if joints.is_empty() {
        return None;
    }
    let mut inverse_bind = match skin.inverse_bind_matrices() {
        Some(accessor) => read_inverse_bind(buffers, &accessor)?,
        None => vec![identity(); joints.len()],
    };
    // glTF allows more inverse-bind matrices than joints; extras are unused.
    if inverse_bind.len() < joints.len() {
        return None;
    }
    inverse_bind.truncate(joints.len());
    if !basis.is_identity() {
        for matrix in &mut inverse_bind {
            *matrix = basis.conjugate(*matrix);
        }
    }
    Some(Skin {
        joints,
        inverse_bind,
    })
}

fn identity() -> [f64; 16] {
    [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ]
}

/// glTF stores matrices column-major; the project's are row-major.
fn read_inverse_bind(buffers: &Buffers, accessor: &gltf::Accessor<'_>) -> Option<Vec<[f64; 16]>> {
    if accessor.dimensions() != gltf::accessor::Dimensions::Mat4
        || accessor.data_type() != gltf::accessor::DataType::F32
    {
        return None;
    }
    let values = crate::meshes::read_components(buffers, accessor, |bytes| {
        Some(f32::from_le_bytes(bytes.try_into().ok()?))
    })?;
    let matrices = values
        .chunks_exact(16)
        .map(|values| {
            let mut matrix = [0f64; 16];
            for row in 0..4 {
                for column in 0..4 {
                    matrix[row * 4 + column] = values[column * 4 + row] as f64;
                }
            }
            matrix
        })
        .collect::<Vec<_>>();
    matrices
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(matrices)
}
