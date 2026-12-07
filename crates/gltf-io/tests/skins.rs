use gltf_io::{ImportOptions, prepare};
use project::{EntityKind, NodeKind};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn write_gltf(dir: &Path, mut root: Value, bytes: Vec<u8>) -> PathBuf {
    root["buffers"] = json!([{
        "byteLength": bytes.len(),
        "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)
        ),
    }]);
    let path = dir.join("skin.gltf");
    fs::write(&path, serde_json::to_vec(&root).unwrap()).unwrap();
    path
}

fn positions() -> Vec<u8> {
    [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn push_u8(bytes: &mut Vec<u8>, values: &[u8]) {
    bytes.extend_from_slice(values);
}

fn push_u16(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_f32(bytes: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn shape(document: &project::ProjectDocument) -> &project::Node {
    document
        .definition_nodes
        .values()
        .find(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    ..
                }
            )
        })
        .unwrap()
}

fn mesh_of(result: &gltf_io::GltfImport, shape: &project::Node) -> mesh::Mesh {
    let project::ParameterValues::Assets(ids) = &shape_parameter(shape).values else {
        panic!("shape has no mesh asset")
    };
    let lease = result.prepared.payload(ids[0]).unwrap();
    mesh::decode(&fs::read(lease.path()).unwrap()).unwrap()
}

fn shape_parameter(shape: &project::Node) -> &project::Parameter {
    let NodeKind::Entity { parameters, .. } = &shape.data else {
        unreachable!()
    };
    parameters
        .iter()
        .find(|parameter| parameter.name == "filename")
        .unwrap()
}

#[test]
fn imports_skin_joints_weights_inverse_bind_and_bone() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = positions();
    let joints_offset = bytes.len();
    for _ in 0..3 {
        push_u16(&mut bytes, &[0, 0, 0, 0]);
    }
    let weights_offset = bytes.len();
    for _ in 0..3 {
        push_f32(&mut bytes, &[1f32, 0., 0., 0.]);
    }
    let ibm_offset = bytes.len();
    // Column-major, as glTF stores matrices: a translation by (2, 3, 4).
    push_f32(
        &mut bytes,
        &[
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 2., 3., 4., 1.,
        ],
    );
    // An extra matrix beyond the joint count is allowed by glTF and dropped.
    push_f32(&mut bytes, &IDENTITY.map(|v| v as f32));
    let root = json!({
        "asset":{"version":"2.0"},
        "bufferViews":[
            {"buffer":0,"byteOffset":0,"byteLength":36},
            {"buffer":0,"byteOffset":joints_offset,"byteLength":24},
            {"buffer":0,"byteOffset":weights_offset,"byteLength":48},
            {"buffer":0,"byteOffset":ibm_offset,"byteLength":128}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5123,"count":3,"type":"VEC4"},
            {"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"},
            {"bufferView":3,"componentType":5126,"count":2,"type":"MAT4"}
        ],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}}]}],
        "nodes":[{"name":"Hip"},{"name":"Skinned","mesh":0,"skin":0}],
        "skins":[{"joints":[0],"inverseBindMatrices":3}],
        "scenes":[{"nodes":[0,1]}]
    });
    let path = write_gltf(dir.path(), root, bytes);
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(
        result.diagnostics.is_empty(),
        "{:?}",
        result
            .diagnostics
            .iter()
            .map(|d| &d.code)
            .collect::<Vec<_>>()
    );
    let document = result.prepared.document();
    let shape = shape(document);
    let skin = shape.skin.as_ref().unwrap();
    let hip = document
        .definition_nodes
        .values()
        .find(|node| node.label == "Hip")
        .unwrap();
    assert_eq!(skin.joints, vec![hip.id]);
    assert_eq!(
        skin.inverse_bind,
        vec![[
            1., 0., 0., 2., 0., 1., 0., 3., 0., 0., 1., 4., 0., 0., 0., 1.,
        ]]
    );
    assert!(hip.bone.is_some());
    let mesh = mesh_of(&result, shape);
    assert_eq!(mesh.joints, Some(vec![[0; 4]; 3]));
    assert_eq!(mesh.weights, Some(vec![[1., 0., 0., 0.]; 3]));
    document.validate().unwrap();

    // The same skin imported into a Z-up scene has C·IBM·C⁻¹: a
    // translation by C·(2,3,4).
    let converted = prepare(
        &path,
        &ImportOptions {
            target: Some(project::CoordinateSystem::new(
                project::Axis::PosZ,
                project::Handedness::Right,
            )),
        },
        dir.path(),
        || false,
    )
    .unwrap();
    let converted_shape = crate::shape(converted.prepared.document());
    assert_eq!(
        converted_shape.skin.as_ref().unwrap().inverse_bind,
        vec![[
            1., 0., 0., 2., 0., 1., 0., -4., 0., 0., 1., 3., 0., 0., 0., 1.,
        ]]
    );
}

#[test]
fn more_than_four_influences_keep_the_largest_and_renormalize() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = positions();
    let joints0 = bytes.len();
    for _ in 0..3 {
        push_u8(&mut bytes, &[0, 1, 2, 3]);
    }
    let weights0 = bytes.len();
    for _ in 0..3 {
        push_f32(&mut bytes, &[0.1, 0.2, 0.3, 0.4]);
    }
    let joints1 = bytes.len();
    for _ in 0..3 {
        push_u8(&mut bytes, &[4, 0, 0, 0]);
    }
    let weights1 = bytes.len();
    for _ in 0..3 {
        push_f32(&mut bytes, &[0.5, 0., 0., 0.]);
    }
    let ibm = bytes.len();
    for _ in 0..5 {
        push_f32(&mut bytes, &IDENTITY.map(|v| v as f32));
    }
    let root = json!({
        "asset":{"version":"2.0"},
        "bufferViews":[
            {"buffer":0,"byteOffset":0,"byteLength":36},
            {"buffer":0,"byteOffset":joints0,"byteLength":12},
            {"buffer":0,"byteOffset":weights0,"byteLength":48},
            {"buffer":0,"byteOffset":joints1,"byteLength":12},
            {"buffer":0,"byteOffset":weights1,"byteLength":48},
            {"buffer":0,"byteOffset":ibm,"byteLength":320}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5121,"count":3,"type":"VEC4"},
            {"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"},
            {"bufferView":3,"componentType":5121,"count":3,"type":"VEC4"},
            {"bufferView":4,"componentType":5126,"count":3,"type":"VEC4"},
            {"bufferView":5,"componentType":5126,"count":5,"type":"MAT4"}
        ],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2,"JOINTS_1":3,"WEIGHTS_1":4}}]}],
        "nodes":[
            {"name":"J0"},{"name":"J1"},{"name":"J2"},{"name":"J3"},{"name":"J4"},
            {"name":"Skinned","mesh":0,"skin":0}
        ],
        "skins":[{"joints":[0,1,2,3,4],"inverseBindMatrices":5}],
        "scenes":[{"nodes":[0,1,2,3,4,5]}]
    });
    let path = write_gltf(dir.path(), root, bytes);
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_skin_influences_truncated"),
        "{:?}",
        result
            .diagnostics
            .iter()
            .map(|d| &d.code)
            .collect::<Vec<_>>()
    );
    let document = result.prepared.document();
    let shape = shape(document);
    assert_eq!(shape.skin.as_ref().unwrap().joints.len(), 5);
    for joint in 0..5 {
        let label = format!("J{joint}");
        let node = document
            .definition_nodes
            .values()
            .find(|node| node.label == label)
            .unwrap();
        assert!(node.bone.is_some(), "{label}");
    }
    let mesh = mesh_of(&result, shape);
    let joints = mesh.joints.unwrap();
    let weights = mesh.weights.unwrap();
    let expected = [
        (4u16, 0.5f32 / 1.4),
        (3, 0.4 / 1.4),
        (2, 0.3 / 1.4),
        (1, 0.2 / 1.4),
    ];
    for vertex in 0..3 {
        assert_eq!(
            joints[vertex],
            [expected[0].0, expected[1].0, expected[2].0, expected[3].0]
        );
        for slot in 0..4 {
            assert!(
                (weights[vertex][slot] - expected[slot].1).abs() < 1e-6,
                "{:?}",
                weights[vertex]
            );
        }
    }
    document.validate().unwrap();
}

#[test]
fn a_skin_with_a_joint_outside_the_scene_is_skipped_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = positions();
    let joints_offset = bytes.len();
    for _ in 0..3 {
        push_u16(&mut bytes, &[0, 0, 0, 0]);
    }
    let weights_offset = bytes.len();
    for _ in 0..3 {
        push_f32(&mut bytes, &[1f32, 0., 0., 0.]);
    }
    let root = json!({
        "asset":{"version":"2.0"},
        "bufferViews":[
            {"buffer":0,"byteOffset":0,"byteLength":36},
            {"buffer":0,"byteOffset":joints_offset,"byteLength":24},
            {"buffer":0,"byteOffset":weights_offset,"byteLength":48}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5123,"count":3,"type":"VEC4"},
            {"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"}
        ],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}}]}],
        "nodes":[
            {"name":"Hip"},
            {"name":"Skinned","mesh":0,"skin":0},
            {"name":"Outside"}
        ],
        "skins":[{"joints":[2]}],
        "scenes":[{"nodes":[0,1]}]
    });
    let path = write_gltf(dir.path(), root, bytes);
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_skin_skipped"),
        "{:?}",
        result
            .diagnostics
            .iter()
            .map(|d| &d.code)
            .collect::<Vec<_>>()
    );
    let document = result.prepared.document();
    assert!(shape(document).skin.is_none());
    assert!(
        document
            .definition_nodes
            .values()
            .all(|node| node.bone.is_none())
    );
    document.validate().unwrap();
}
