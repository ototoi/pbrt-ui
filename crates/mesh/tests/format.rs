use mesh::{Mesh, MeshError, Positions, decode, encode};

fn full() -> Mesh {
    Mesh {
        positions: Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        quads: vec![[0, 1, 2, 3]],
        normals: Some(vec![[0., 0., 1.]; 4]),
        tangents: Some(vec![[1., 0., 0.]; 4]),
        uvs: Some(vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]]),
        colors: None,
        colors: None,
        face_indices: Some(vec![7, -1]),
        joints: Some(vec![[0, 1, 2, 3], [3, 2, 1, 0], [0, 0, 0, 0], [7, 5, 3, 1]]),
        weights: Some(vec![
            [0.1, 0.2, 0.3, 0.4],
            [1.0, 0.0, 0.0, 0.0],
            [0.25; 4],
            [0.0, 0.5, 0.0, 0.5],
        ]),

        morph_targets: vec![mesh::MorphTarget {
            name: "smile".into(),
            positions: vec![[0.0, 0.1, 0.0]; 4],
            normals: Some(vec![[0.0, 0.0, 0.1]; 4]),
        }],
    }
}

fn bytes(mesh: &Mesh) -> Vec<u8> {
    let mut out = Vec::new();
    encode(mesh, &mut out).unwrap();
    out
}

#[test]
fn round_trips_every_chunk() {
    assert_eq!(decode(&bytes(&full())).unwrap(), full());
}

#[test]
fn round_trips_f64_positions() {
    let mesh = Mesh {
        positions: Positions::F64(vec![[0.1, 1e-17, 3.0]; 3]),
        triangles: vec![[0, 1, 2]],
        ..Mesh::default()
    };
    let back = decode(&bytes(&mesh)).unwrap();
    let (Positions::F64(a), Positions::F64(b)) = (&mesh.positions, &back.positions) else {
        panic!("{back:?}")
    };
    assert_eq!(
        a.iter().flatten().map(|v| v.to_bits()).collect::<Vec<_>>(),
        b.iter().flatten().map(|v| v.to_bits()).collect::<Vec<_>>()
    );
}

#[test]
fn writes_the_documented_header() {
    let out = bytes(&full());
    assert_eq!(&out[..8], b"PUIMESH\0");
    assert_eq!(&out[8..12], &3u32.to_le_bytes());
}

/// Appends one chunk and bumps the header's chunk count.
fn with_chunk(mut out: Vec<u8>, kind: &[u8; 4], flags: u32, data: &[u8]) -> Vec<u8> {
    let count = u32::from_le_bytes(out[12..16].try_into().unwrap()) + 1;
    out[12..16].copy_from_slice(&count.to_le_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(data);
    out
}

#[test]
fn skips_unknown_optional_chunks() {
    let out = with_chunk(bytes(&full()), b"ZZZZ", 0, &[1, 2, 3, 4, 5]);
    assert_eq!(decode(&out).unwrap(), full());
}

#[test]
fn rejects_unknown_required_chunks() {
    let out = with_chunk(bytes(&full()), b"ZZZZ", 1, &[1, 2, 3, 4, 5]);
    assert!(matches!(
        decode(&out),
        Err(MeshError::UnknownRequiredChunk(kind)) if &kind == b"ZZZZ"
    ));
}

#[test]
fn rejects_duplicate_chunks() {
    let mut normals = Vec::new();
    for _ in 0..4 {
        for v in [0f32, 0., 1.] {
            normals.extend_from_slice(&v.to_le_bytes());
        }
    }
    let out = with_chunk(bytes(&full()), b"NORM", 1, &normals);
    assert!(matches!(
        decode(&out),
        Err(MeshError::DuplicateChunk(kind)) if &kind == b"NORM"
    ));
}

#[test]
fn rejects_old_and_future_versions_and_other_files() {
    let mut old = bytes(&full());
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        decode(&old),
        Err(MeshError::UnsupportedVersion(1))
    ));
    let mut zero = bytes(&full());
    zero[8..12].copy_from_slice(&0u32.to_le_bytes());
    let error = decode(&zero).unwrap_err();
    assert!(
        error.to_string().contains("version 0"),
        "the version must be named: {error}"
    );
    let mut future = bytes(&full());
    future[8..12].copy_from_slice(&4u32.to_le_bytes());
    assert!(matches!(
        decode(&future),
        Err(MeshError::UnsupportedVersion(4))
    ));
    assert!(matches!(
        decode(b"ply\nformat ascii 1.0\nend_header\n"),
        Err(MeshError::NotAMesh)
    ));
}

#[test]
fn rejects_truncated_files() {
    let out = bytes(&full());
    for len in 0..out.len() {
        assert!(decode(&out[..len]).is_err(), "{len}");
    }
    // The first chunk's length field sits after magic, version, count,
    // kind and flags.
    let mut huge = out.clone();
    huge[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(matches!(decode(&huge), Err(MeshError::Truncated)));
}

#[test]
fn rejects_inconsistent_meshes() {
    let cases = [
        Mesh {
            triangles: vec![[0, 1, 4]],
            ..full()
        },
        Mesh {
            normals: Some(vec![[0., 0., 1.]; 3]),
            ..full()
        },
        Mesh {
            face_indices: Some(vec![1]),
            ..full()
        },
        Mesh {
            joints: Some(vec![[0, 1, 2, 3]; 3]),
            ..full()
        },
        Mesh {
            weights: Some(vec![[0.25; 4]; 3]),
            ..full()
        },
        Mesh {
            weights: Some(vec![[0.0, f32::NAN, 0.0, 0.0]; 4]),
            ..full()
        },
        Mesh {
            morph_targets: vec![mesh::MorphTarget {
                name: "short".into(),
                positions: vec![[0.0; 3]; 3],
                normals: None,
            }],
            ..full()
        },
        Mesh {
            morph_targets: vec![mesh::MorphTarget {
                name: "short normals".into(),
                positions: vec![[0.0; 3]; 4],
                normals: Some(vec![[0.0; 3]; 3]),
            }],
            ..full()
        },
    ];
    for mesh in cases {
        assert!(
            matches!(encode(&mesh, Vec::new()), Err(MeshError::Inconsistent(_))),
            "{mesh:?}"
        );
        // The same mesh written without the check must be refused on read.
        let mut out = Vec::new();
        mesh::format::encode_unchecked(&mesh, &mut out).unwrap();
        assert!(decode(&out).is_err(), "{mesh:?}");
    }
}

/// Unknown optional chunks are skipped in linear time: 200,000 of them
/// (3.2 MB) must not take seconds.
#[test]
fn many_unknown_chunks_decode_quickly() {
    let mut out = bytes(&full());
    let extra = 200_000u32;
    let count = u32::from_le_bytes(out[12..16].try_into().unwrap()) + extra;
    out[12..16].copy_from_slice(&count.to_le_bytes());
    for i in 0..extra {
        out.extend_from_slice(&i.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    }
    let start = std::time::Instant::now();
    assert_eq!(decode(&out).unwrap(), full());
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn rejects_a_morph_count_larger_than_its_chunk() {
    let mut mesh = full();
    mesh.morph_targets.clear();
    let out = with_chunk(bytes(&mesh), b"MRPH", 1, &u32::MAX.to_le_bytes());
    assert!(matches!(decode(&out), Err(MeshError::Truncated)));
}
