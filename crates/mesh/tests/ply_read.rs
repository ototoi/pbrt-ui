use mesh::{MeshError, Positions, from_ply};
use std::io::Write;

const ASCII: &str = "ply
format ascii 1.0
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
0 0 0 0 0 1 0 0
1 0 0 0 0 1 1 0
1 1 0 0 0 1 1 1
0 1 0 0 0 1 0 1
3 0 1 2 5
4 0 1 2 3 6
";

#[test]
fn reads_ascii_triangles_and_quads() {
    let read = from_ply("a.ply", ASCII.as_bytes()).unwrap();
    let mesh = read.mesh;
    assert_eq!(read.skipped_faces, 0);
    assert_eq!(
        mesh.positions,
        Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]])
    );
    assert_eq!(mesh.triangles, vec![[0, 1, 2]]);
    assert_eq!(mesh.quads, vec![[0, 1, 2, 3]]);
    assert_eq!(mesh.normals, Some(vec![[0., 0., 1.]; 4]));
    assert_eq!(mesh.uvs, Some(vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]]));
    assert_eq!(mesh.face_indices, Some(vec![5, 6]));
    assert_eq!(mesh.tangents, None);
}

/// The ASCII fixture as binary, in either byte order.
fn binary(little: bool) -> Vec<u8> {
    let order = if little {
        "binary_little_endian"
    } else {
        "binary_big_endian"
    };
    let mut out = ASCII
        .split("end_header\n")
        .next()
        .unwrap()
        .replace("ascii", order)
        .into_bytes();
    out.extend_from_slice(b"end_header\n");
    let f = |v: f32| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let i = |v: i32| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let body = ASCII.split("end_header\n").nth(1).unwrap();
    for line in body.lines() {
        let values: Vec<&str> = line.split_whitespace().collect();
        if values.len() == 8 {
            for v in values {
                out.extend_from_slice(&f(v.parse().unwrap()));
            }
        } else {
            let (count, rest) = values.split_first().unwrap();
            out.push(count.parse().unwrap());
            for v in rest {
                out.extend_from_slice(&i(v.parse().unwrap()));
            }
        }
    }
    out
}

#[test]
fn reads_binary_both_endians() {
    let ascii = from_ply("a.ply", ASCII.as_bytes()).unwrap().mesh;
    assert_eq!(from_ply("le.ply", &binary(true)).unwrap().mesh, ascii);
    assert_eq!(from_ply("be.ply", &binary(false)).unwrap().mesh, ascii);
}

#[test]
fn keeps_double_positions() {
    let ply = "ply\nformat ascii 1.0\nelement vertex 3\nproperty double x\nproperty double y\nproperty double z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0.1 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";
    let mesh = from_ply("d.ply", ply.as_bytes()).unwrap().mesh;
    let Positions::F64(points) = mesh.positions else {
        panic!("{:?}", mesh.positions)
    };
    assert_eq!(points[0][0].to_bits(), 0.1f64.to_bits());
}

#[test]
fn reads_gzip() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(ASCII.as_bytes()).unwrap();
    let gz = gz.finish().unwrap();
    assert_eq!(
        from_ply("a.ply.gz", &gz).unwrap().mesh,
        from_ply("a.ply", ASCII.as_bytes()).unwrap().mesh
    );
}

#[test]
fn accepts_pbrt_uv_spellings() {
    for (u, v) in [("s", "t"), ("texture_u", "texture_v")] {
        let ply = ASCII
            .replace("property float u\n", &format!("property float {u}\n"))
            .replace("property float v\n", &format!("property float {v}\n"));
        let mesh = from_ply("uv.ply", ply.as_bytes()).unwrap().mesh;
        assert_eq!(mesh.uvs.as_ref().map(Vec::len), Some(4), "{u} {v}");
    }
}

#[test]
fn skips_faces_pbrt_cannot_draw() {
    let ply = "ply\nformat ascii 1.0\nelement vertex 5\nproperty float x\nproperty float y\nproperty float z\nelement face 3\nproperty list uchar int vertex_indices\nproperty int face_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n0 2 0\n3 0 1 2 1\n5 0 1 2 3 4 2\n4 0 1 2 3 3\n";
    let read = from_ply("p.ply", ply.as_bytes()).unwrap();
    assert_eq!(read.mesh.triangles, vec![[0, 1, 2]]);
    assert_eq!(read.mesh.quads, vec![[0, 1, 2, 3]]);
    assert_eq!(read.mesh.face_indices, Some(vec![1, 3]));
    assert_eq!(read.skipped_faces, 1);
}

#[test]
fn skips_unknown_properties_and_elements() {
    let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 3\nproperty float x\nproperty uchar red\nproperty float y\nproperty float z\nelement edge 1\nproperty int vertex1\nproperty list uchar int extra\nelement face 1\nproperty uchar flags\nproperty list uchar int vertex_indices\nend_header\n".to_vec();
    for [x, y, z] in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
        ply.extend_from_slice(&x.to_le_bytes());
        ply.push(255);
        ply.extend_from_slice(&y.to_le_bytes());
        ply.extend_from_slice(&z.to_le_bytes());
    }
    ply.extend_from_slice(&7i32.to_le_bytes());
    ply.push(2);
    ply.extend_from_slice(&1i32.to_le_bytes());
    ply.extend_from_slice(&2i32.to_le_bytes());
    ply.push(9);
    ply.push(3);
    for i in [0i32, 1, 2] {
        ply.extend_from_slice(&i.to_le_bytes());
    }
    let mesh = from_ply("x.ply", &ply).unwrap().mesh;
    assert_eq!(
        mesh.positions,
        Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]])
    );
    assert_eq!(mesh.triangles, vec![[0, 1, 2]]);
}

#[test]
fn rejects_out_of_range_indices() {
    let ply = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 5\n";
    assert!(matches!(
        from_ply("r.ply", ply.as_bytes()),
        Err(MeshError::Ply { .. })
    ));
}

#[test]
fn rejects_truncated_binary() {
    let full = binary(true);
    for len in [full.len() - 1, full.len() - 20] {
        assert!(matches!(
            from_ply("t.ply", &full[..len]),
            Err(MeshError::Ply { .. })
        ));
    }
}

/// A header can claim any count; an element whose instances take no bytes
/// must not loop that many times.
#[test]
fn rejects_huge_counts_of_empty_elements() {
    for element in ["junk", "face"] {
        let mut ply = format!("ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nelement {element} 18446744073709551615\nend_header\n").into_bytes();
        ply.extend_from_slice(&[0; 12]);
        assert!(
            matches!(from_ply("e.ply", &ply), Err(MeshError::Ply { .. })),
            "{element}"
        );
    }
}

/// Only a line of its own ends the header; a comment may mention it.
#[test]
fn a_comment_mentioning_end_header_does_not_end_the_header() {
    let ply = ASCII.replace(
        "format ascii 1.0\n",
        "format ascii 1.0\ncomment generated before end_header\n",
    );
    assert_eq!(
        from_ply("c.ply", ply.as_bytes()).unwrap().mesh,
        from_ply("a.ply", ASCII.as_bytes()).unwrap().mesh
    );
    let crlf = ply.replace('\n', "\r\n");
    assert_eq!(
        from_ply("crlf.ply", crlf.as_bytes()).unwrap().mesh,
        from_ply("a.ply", ASCII.as_bytes()).unwrap().mesh
    );
}
