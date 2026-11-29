//! `Mesh` → the PLY pbrt-v4 and pbrt-r4 read for `plymesh`.
use crate::{Mesh, MeshError, Positions};
use std::io::Write;

/// Writes `mesh` as binary little-endian PLY: triangles, then quads.
/// Positions are always `float` (pbrt-r4 reads only `float` vertex
/// properties); tangents are not written, as no pbrt PLY reader takes `S`.
pub fn to_ply(mesh: &Mesh, mut out: impl Write) -> Result<(), MeshError> {
    mesh.validate()?;
    let mut header = format!(
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\n",
        mesh.vertex_count()
    );
    if mesh.normals.is_some() {
        header.push_str("property float nx\nproperty float ny\nproperty float nz\n");
    }
    if mesh.uvs.is_some() {
        header.push_str("property float u\nproperty float v\n");
    }
    header.push_str(&format!(
        "element face {}\nproperty list uchar int vertex_indices\n",
        mesh.face_count()
    ));
    if mesh.face_indices.is_some() {
        header.push_str("property int face_indices\n");
    }
    header.push_str("end_header\n");
    out.write_all(header.as_bytes())?;

    let mut vertex = Vec::new();
    for i in 0..mesh.vertex_count() {
        vertex.clear();
        let p = match &mesh.positions {
            Positions::F32(p) => p[i],
            Positions::F64(p) => p[i].map(|v| v as f32),
        };
        vertex.extend(p);
        if let Some(n) = &mesh.normals {
            vertex.extend(n[i]);
        }
        if let Some(uv) = &mesh.uvs {
            vertex.extend(uv[i]);
        }
        for v in &vertex {
            out.write_all(&v.to_le_bytes())?;
        }
    }
    let faces = mesh
        .triangles
        .iter()
        .map(|f| &f[..])
        .chain(mesh.quads.iter().map(|f| &f[..]));
    for (i, face) in faces.enumerate() {
        out.write_all(&[face.len() as u8])?;
        for &index in face {
            out.write_all(&(index as i32).to_le_bytes())?;
        }
        if let Some(ids) = &mesh.face_indices {
            out.write_all(&ids[i].to_le_bytes())?;
        }
    }
    Ok(())
}
