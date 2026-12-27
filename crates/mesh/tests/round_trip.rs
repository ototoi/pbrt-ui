use mesh::{Mesh, Positions, decode, encode, from_ply, to_ply};

fn full() -> Mesh {
    Mesh {
        positions: Positions::F32(vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0.25, 1., 0.],
        ]),
        triangles: vec![[0, 1, 2]],
        quads: vec![[0, 1, 2, 3]],
        normals: Some(vec![[0., 0., 1.]; 4]),
        tangents: None,
        uvs: Some(vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]]),
        colors: Some(vec![[1.0, 0.5, 0.25, 1.0]; 4]),
        colors: None,
        face_indices: Some(vec![3, 4]),
        joints: Some(vec![[0, 1, 2, 3], [1, 2, 3, 4], [2, 3, 4, 5], [3, 4, 5, 6]]),
        weights: Some(vec![
            [0.4, 0.3, 0.2, 0.1],
            [1.0, 0.0, 0.0, 0.0],
            [0.0; 4],
            [0.25; 4],
        ]),

        morph_targets: vec![mesh::MorphTarget {
            name: "smile".into(),
            positions: vec![[0.0, 0.1, 0.0]; 4],
            normals: Some(vec![[0.0, 0.0, 0.1]; 4]),
        }],
    }
}

fn ply(mesh: &Mesh) -> Vec<u8> {
    let mut out = Vec::new();
    to_ply(mesh, &mut out).unwrap();
    out
}

fn header(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let end = text.find("end_header\n").unwrap() + "end_header\n".len();
    text[..end].to_string()
}

#[test]
fn derived_ply_has_the_pbrt_header() {
    assert_eq!(
        header(&ply(&full())),
        "ply
format binary_little_endian 1.0
element vertex 4
property float x
property float y
property float z
property float nx
property float ny
property float nz
property float u
property float v
element face 2
property list uchar int vertex_indices
property int face_indices
end_header
"
    );
    let bare = Mesh {
        normals: None,
        uvs: None,
        face_indices: None,
        ..full()
    };
    assert_eq!(
        header(&ply(&bare)),
        "ply
format binary_little_endian 1.0
element vertex 4
property float x
property float y
property float z
element face 2
property list uchar int vertex_indices
end_header
"
    );
}

#[test]
fn ply_mesh_ply_round_trip() {
    // PLY has no skin or morph columns, so those attributes stay in `.mesh`.
    let without_skin = Mesh {
        joints: None,
        weights: None,
        morph_targets: Vec::new(),
        ..full()
    };
    let first = from_ply("a.ply", &ply(&full())).unwrap().mesh;
    assert_eq!(first, without_skin);
    let mut stored = Vec::new();
    encode(&first, &mut stored).unwrap();
    let again = from_ply("b.ply", &ply(&decode(&stored).unwrap()))
        .unwrap()
        .mesh;
    assert_eq!(again, first);
}

#[test]
fn derived_ply_writes_float_positions() {
    let mesh = Mesh {
        positions: Positions::F64(vec![[0.1, 0., 0.], [1., 0., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        ..Mesh::default()
    };
    let back = from_ply("d.ply", &ply(&mesh)).unwrap().mesh;
    let Positions::F32(points) = back.positions else {
        panic!("{:?}", back.positions)
    };
    assert_eq!(points[0][0], 0.1f32);
}

#[test]
fn tangents_stay_in_the_mesh_only() {
    let mesh = Mesh {
        tangents: Some(vec![[1., 0., 0.]; 4]),
        ..full()
    };
    let mut stored = Vec::new();
    encode(&mesh, &mut stored).unwrap();
    assert_eq!(decode(&stored).unwrap().tangents, mesh.tangents);
    let text = header(&ply(&mesh));
    assert!(!text.contains("tx") && !text.contains(" s\n"), "{text}");
    assert_eq!(header(&ply(&mesh)), header(&ply(&full())));
}

#[test]
fn skin_attributes_stay_in_the_mesh_only() {
    let mesh = full();
    let mut stored = Vec::new();
    encode(&mesh, &mut stored).unwrap();
    let back = decode(&stored).unwrap();
    assert_eq!(back.joints, mesh.joints);
    assert_eq!(back.weights, mesh.weights);
    // The derived PLY pbrt renders has no skin columns.
    let text = header(&ply(&mesh));
    assert!(!text.contains("joint"), "{text}");
    assert!(!text.contains("weight"), "{text}");
}

/// Builds from before vertex colours skip the chunk instead of refusing the file.
#[test]
fn the_color_chunk_is_optional() {
    let mut bytes = Vec::new();
    encode(&full(), &mut bytes).unwrap();
    let at = bytes.windows(4).position(|kind| kind == b"COL0").unwrap();
    assert_eq!(bytes[at + 4..at + 8], [0; 4]);
    assert_eq!(decode(&bytes).unwrap(), full());
    // The same file as such a build sees it: an unknown optional chunk.
    bytes[at..at + 4].copy_from_slice(b"ZZZZ");
    assert_eq!(decode(&bytes).unwrap().colors, None);
}
