//! UV handedness for PBRT normal-map export.
use crate::{Result, invalid};
use project::{Asset, AssetId, Parameter, ParameterValues};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Copy, Default)]
pub(crate) enum Orientation {
    #[default]
    Standard,
    Mirrored,
    Mixed,
}

pub(crate) fn filename_asset(parameters: &[Parameter]) -> Option<AssetId> {
    parameters
        .iter()
        .find_map(|parameter| match &parameter.values {
            ParameterValues::Assets(ids) if parameter.name == "filename" => ids.first().copied(),
            _ => None,
        })
}

pub(crate) fn read_verified(asset: &Asset, path: &Path) -> Result<mesh::Mesh> {
    let bytes = std::fs::read(path)?;
    if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
        return Err(invalid("asset changed during export"));
    }
    mesh::decode(&bytes).map_err(|error| invalid(error.to_string()))
}

/// Use the same triangulation and source face numbering as inline PBRT meshes.
pub(crate) fn triangles(mesh: &mesh::Mesh) -> impl Iterator<Item = (usize, [u32; 3])> + '_ {
    mesh.triangles
        .iter()
        .copied()
        .enumerate()
        .chain(
            mesh.quads
                .iter()
                .enumerate()
                .flat_map(|(i, &[a, b, c, d])| {
                    let face = mesh.triangles.len() + i;
                    [(face, [a, b, c]), (face, [a, c, d])]
                }),
        )
}

pub(crate) fn orientation(mesh: &mesh::Mesh) -> Orientation {
    if mesh.uvs.is_none() {
        return Orientation::Standard;
    }
    let mut standard = false;
    let mut mirrored = false;
    for (_, triangle) in triangles(mesh) {
        if is_mirrored(mesh, triangle) {
            mirrored = true;
        } else {
            standard = true;
        }
        if standard && mirrored {
            // PBRT reads PLY quads as bilinear patches. Only split meshes
            // whose quads the inline tangent path already triangulates.
            return if !mesh.quads.is_empty() && mesh.tangents.is_none() {
                Orientation::Standard
            } else {
                Orientation::Mixed
            };
        }
    }
    if mirrored {
        Orientation::Mirrored
    } else {
        Orientation::Standard
    }
}

/// PBRT uses N × dP/du. The stored UVs already include glTF's V conversion.
/// The UV determinant gives the sign of dP/du × dP/dv relative to the
/// face winding. Supplied shading normals can point against that winding.
pub(crate) fn is_mirrored(mesh: &mesh::Mesh, triangle: [u32; 3]) -> bool {
    let Some(uvs) = &mesh.uvs else {
        return false;
    };
    let indices = triangle.map(|i| i as usize);
    let [a, b, c] = indices.map(|i| uvs[i].map(f64::from));
    let uv_det = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if uv_det.abs() < 1e-9 {
        return false;
    }
    let normal_reversed = mesh.normals.as_ref().is_some_and(|normals| {
        let [a, b, c] = indices.map(|i| match &mesh.positions {
            mesh::Positions::F32(p) => p[i].map(f64::from),
            mesh::Positions::F64(p) => p[i],
        });
        let u: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let v: [f64; 3] = std::array::from_fn(|i| c[i] - a[i]);
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        indices
            .iter()
            .map(|&i| {
                normal
                    .iter()
                    .zip(normals[i])
                    .map(|(a, b)| a * f64::from(b))
                    .sum::<f64>()
            })
            .sum::<f64>()
            < 0.
    });
    (uv_det < 0.) ^ normal_reversed
}

/// Keep only the vertices used by each UV group, including shared vertices
/// in both groups when needed. Quads use the usual inline triangulation.
pub(crate) fn partition(mesh: &mesh::Mesh, mirrored: bool) -> mesh::Mesh {
    fn select<T: Copy>(values: &[T], vertices: &[usize]) -> Vec<T> {
        vertices.iter().map(|&vertex| values[vertex]).collect()
    }

    let mut remap = vec![None; mesh.vertex_count()];
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let mut face_indices = mesh.face_indices.as_ref().map(|_| Vec::new());
    for (face, triangle) in triangles(mesh) {
        if is_mirrored(mesh, triangle) != mirrored {
            continue;
        }
        faces.push(triangle.map(|vertex| {
            let vertex = vertex as usize;
            *remap[vertex].get_or_insert_with(|| {
                vertices.push(vertex);
                (vertices.len() - 1) as u32
            })
        }));
        if let (Some(source), Some(indices)) = (&mesh.face_indices, &mut face_indices) {
            indices.push(source[face]);
        }
    }
    mesh::Mesh {
        positions: match &mesh.positions {
            mesh::Positions::F32(values) => mesh::Positions::F32(select(values, &vertices)),
            mesh::Positions::F64(values) => mesh::Positions::F64(select(values, &vertices)),
        },
        triangles: faces,
        quads: Vec::new(),
        normals: mesh
            .normals
            .as_ref()
            .map(|values| select(values, &vertices)),
        tangents: mesh
            .tangents
            .as_ref()
            .map(|values| select(values, &vertices)),
        uvs: mesh.uvs.as_ref().map(|values| select(values, &vertices)),
        colors: mesh.colors.as_ref().map(|values| select(values, &vertices)),
        face_indices,
        joints: mesh.joints.as_ref().map(|values| select(values, &vertices)),
        weights: mesh
            .weights
            .as_ref()
            .map(|values| select(values, &vertices)),
        morph_targets: mesh
            .morph_targets
            .iter()
            .map(|target| mesh::MorphTarget {
                name: target.name.clone(),
                positions: select(&target.positions, &vertices),
                normals: target
                    .normals
                    .as_ref()
                    .map(|values| select(values, &vertices)),
            })
            .collect(),
    }
}

/// Inline trianglemesh cannot apply a plymesh displacement texture.
pub(crate) fn needs_ply_displacement(parameters: &[Parameter]) -> bool {
    parameters
        .iter()
        .any(|parameter| parameter.name == "displacement")
}
