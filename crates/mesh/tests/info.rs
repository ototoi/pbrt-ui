use mesh::{Mesh, MeshError, MeshInfo, Positions, encode, info};
use std::io::Cursor;

fn bytes(mesh: &Mesh) -> Vec<u8> {
    let mut out = Vec::new();
    encode(mesh, &mut out).unwrap();
    out
}

#[test]
fn info_counts_without_reading_data() {
    let mesh = Mesh {
        positions: Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        quads: vec![[0, 1, 2, 3]],
        normals: Some(vec![[0., 0., 1.]; 4]),
        uvs: Some(vec![[0., 0.]; 4]),
        ..Mesh::default()
    };
    assert_eq!(
        info(Cursor::new(bytes(&mesh))).unwrap(),
        MeshInfo {
            vertices: 4,
            triangles: 1,
            quads: 1,
            normals: true,
            tangents: false,
            uvs: true,
            face_indices: false,
            double_positions: false,
        }
    );
}

#[test]
fn info_reports_double_positions() {
    let mesh = Mesh {
        positions: Positions::F64(vec![[0., 0., 0.]; 3]),
        triangles: vec![[0, 1, 2]],
        tangents: Some(vec![[1., 0., 0.]; 3]),
        face_indices: Some(vec![5]),
        ..Mesh::default()
    };
    let got = info(Cursor::new(bytes(&mesh))).unwrap();
    assert!(got.double_positions && got.tangents && got.face_indices);
    assert_eq!((got.vertices, got.triangles, got.quads), (3, 1, 0));
}

#[test]
fn info_rejects_what_decode_rejects() {
    let ply = b"ply\nformat ascii 1.0\nend_header\n".to_vec();
    assert!(matches!(info(Cursor::new(ply)), Err(MeshError::NotAMesh)));
    let mut v2 = bytes(&Mesh {
        positions: Positions::F32(vec![[0., 0., 0.]; 3]),
        triangles: vec![[0, 1, 2]],
        ..Mesh::default()
    });
    v2[8..12].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        info(Cursor::new(v2)),
        Err(MeshError::UnsupportedVersion(2))
    ));
}
