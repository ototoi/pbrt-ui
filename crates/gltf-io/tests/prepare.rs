use gltf_io::{ImportOptions, prepare};
use project::{EntityKind, NodeKind, ParameterValues, StateOperation};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn write_gltf(dir: &Path, name: &str, mut root: Value, binary: Option<Vec<u8>>) -> PathBuf {
    let bytes = binary.unwrap_or_default();
    let uri = if bytes.is_empty() {
        String::new()
    } else {
        format!(
            "data:application/octet-stream;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)
        )
    };
    if !bytes.is_empty() {
        root["buffers"] = json!([{"byteLength":bytes.len(),"uri":uri}]);
    }
    let path = dir.join(name);
    fs::write(&path, serde_json::to_vec(&root).unwrap()).unwrap();
    path
}

fn prepare_doc(path: &Path, dir: &Path, options: ImportOptions) -> gltf_io::GltfImport {
    prepare(path, &options, dir, || false).unwrap()
}

fn finite(value: &project::FloatValue) -> f64 {
    match value {
        project::FloatValue::Finite(v) => *v,
        _ => panic!("expected finite value"),
    }
}

fn param<'a>(resource: &'a project::Resource, name: &str) -> &'a project::Parameter {
    resource.parameters.iter().find(|p| p.name == name).unwrap()
}

fn entities(doc: &project::ProjectDocument, kind: EntityKind) -> Vec<&project::Node> {
    doc.definition_nodes
        .values()
        .filter(|node| matches!(&node.data, NodeKind::Entity { entity, .. } if *entity == kind))
        .collect()
}

fn shape_mesh(result: &gltf_io::GltfImport, shape: &project::Node) -> mesh::Mesh {
    let NodeKind::Entity { parameters, .. } = &shape.data else {
        panic!("shape is not an entity")
    };
    let filename = parameters
        .iter()
        .find(|parameter| parameter.name == "filename")
        .unwrap();
    let ParameterValues::Assets(ids) = &filename.values else {
        panic!("shape has no mesh asset")
    };
    let lease = result.prepared.payload(ids[0]).unwrap();
    mesh::decode(&fs::read(lease.path()).unwrap()).unwrap()
}

fn object_root(doc: &project::ProjectDocument) -> &project::Node {
    let object = doc
        .resources
        .values()
        .find(|resource| resource.kind == project::ResourceKind::ObjectDefinition)
        .unwrap();
    &doc.definition_nodes[&object.definition_scope.unwrap()]
}

fn scope_children(node: &project::Node) -> &[project::NodeId] {
    match &node.data {
        NodeKind::Scope { children, .. } => children,
        _ => panic!("not a scope"),
    }
}

fn base_model(materials: Value) -> (Value, Vec<u8>) {
    let (mut root, positions) = base_model_with_material(materials.clone());
    // A primitive may only name a material that exists.
    if materials.as_array().is_some_and(Vec::is_empty) {
        root["meshes"][0]["primitives"][0]
            .as_object_mut()
            .unwrap()
            .remove("material");
    }
    (root, positions)
}

fn base_model_with_material(materials: Value) -> (Value, Vec<u8>) {
    let positions = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    (
        json!({"asset":{"version":"2.0"},"bufferViews":[{"buffer":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],"meshes":[{"name":"Mesh","primitives":[{"attributes":{"POSITION":0},"material":0}]}],"nodes":[{"name":"Root","mesh":0}],"scenes":[{"nodes":[0]}],"scene":0,"materials":materials}),
        positions,
    )
}

#[test]
fn box_like_model() {
    let dir = std::env::temp_dir().join(format!("gltf-box-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, bytes) = base_model(
        json!([{"name":"Red","pbrMetallicRoughness":{"baseColorFactor":[0.8,0.1,0.1,1.0],"metallicFactor":0.0,"roughnessFactor":0.5}}]),
    );
    let path = write_gltf(&dir, "Box.gltf", root.take(), Some(bytes));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    assert!(doc.folders.contains("Box"));
    assert!(doc.folders.contains("Box/Meshes"));
    assert!(doc.folders.contains("Box/Materials"));
    let material = doc
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert_eq!(material.location, "Box/Materials/Red.material");
    assert!(
        matches!(&param(material, "base_color").values, ParameterValues::Floats(values) if (finite(&values[0]) - 0.8).abs() < 1e-6 && (finite(&values[1]) - 0.1).abs() < 1e-6)
    );
    assert!(project::gltf_material::validate(&material.parameters).is_ok());
    assert_eq!(
        doc.resources
            .values()
            .filter(|r| r.kind == project::ResourceKind::ObjectDefinition)
            .map(|r| r.location.as_str())
            .collect::<Vec<_>>(),
        ["Box/Box.object"]
    );
    assert_eq!(
        doc.assets
            .values()
            .filter(|a| a.location.ends_with(".mesh"))
            .map(|a| a.location.as_str())
            .collect::<Vec<_>>(),
        ["Box/Meshes/Mesh.mesh"]
    );
    let shape = entities(doc, EntityKind::Shape)[0];
    assert!(
        matches!(&shape.data,NodeKind::Entity{parameters,..} if matches!(&parameters[0].values,ParameterValues::Assets(ids) if ids.len()==1))
    );
    assert!(result.diagnostics.is_empty());
    assert!(doc.validate().is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn duck_like_glb() {
    let dir = std::env::temp_dir().join(format!("gltf-duck-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut bytes = Vec::new();
    for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
        bytes.extend(v.to_le_bytes());
    }
    let image = b"embedded png fixture";
    let image_offset = bytes.len();
    bytes.extend(image);
    let root = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bytes.len()}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":image_offset,"byteLength":image.len()}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],"images":[{"name":"DuckTexture","bufferView":1,"mimeType":"image/png"}],"textures":[{"source":0}],"materials":[{"name":"DuckMaterial","pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],"nodes":[{"name":"Parent","children":[1]},{"name":"Duck","mesh":0,"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,2,3,4,1]}],"scenes":[{"nodes":[0]}]});
    let gltf = write_gltf(&dir, "tmp.gltf", root, None);
    let mut j: Value = serde_json::from_slice(&fs::read(gltf).unwrap()).unwrap();
    j["buffers"][0].as_object_mut().unwrap().remove("uri");
    let mut jb = serde_json::to_vec(&j).unwrap();
    while !jb.len().is_multiple_of(4) {
        jb.push(b' ')
    }
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0)
    }
    let total = 12 + 8 + jb.len() + 8 + bytes.len();
    let mut glb = b"glTF".to_vec();
    glb.extend(2u32.to_le_bytes());
    glb.extend((total as u32).to_le_bytes());
    glb.extend((jb.len() as u32).to_le_bytes());
    glb.extend(0x4e4f534au32.to_le_bytes());
    glb.extend(jb);
    glb.extend((bytes.len() as u32).to_le_bytes());
    glb.extend(0x004e4942u32.to_le_bytes());
    glb.extend(bytes);
    let path = dir.join("Duck.glb");
    fs::write(&path, glb).unwrap();
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    let image_asset = doc
        .assets
        .values()
        .find(|a| a.media_type == "image/png")
        .unwrap();
    assert_eq!(
        result.prepared.payload(image_asset.id).unwrap().size(),
        image.len() as u64
    );
    let lease = result.prepared.payload(image_asset.id).unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), image);
    let mat = doc
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert!(
        matches!(&param(mat,"base_color_map").values,ParameterValues::Assets(ids) if ids==&vec![image_asset.id])
    );
    let transform = doc
        .definition_nodes
        .values()
        .find_map(|node| match &node.data {
            NodeKind::State {
                operation: StateOperation::Transform(project::TransformOperation::Concat(matrix)),
            } if matrix[3] == 2.0 && matrix[7] == 3.0 && matrix[11] == 4.0 => Some(*matrix),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        transform,
        [
            1., 0., 0., 2., 0., 1., 0., 3., 0., 0., 1., 4., 0., 0., 0., 1.
        ]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn axis_target_bakes_into_nodes_and_mesh_without_a_root_transform() {
    let dir = std::env::temp_dir().join(format!("gltf-axis-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) = base_model(json!([]));
    root["nodes"][0]["translation"] = json!([1., 2., 3.]);
    root["nodes"][0]["rotation"] = json!([
        0.,
        0.,
        std::f64::consts::FRAC_1_SQRT_2,
        std::f64::consts::FRAC_1_SQRT_2
    ]);
    root["nodes"][0]["scale"] = json!([1., 2., 3.]);
    let path = write_gltf(&dir, "A.gltf", root, Some(b));
    let converted = prepare_doc(
        &path,
        &dir,
        ImportOptions {
            target: Some(project::CoordinateSystem::new(
                project::Axis::PosZ,
                project::Handedness::Right,
            )),
        },
    );
    let doc = converted.prepared.document();
    let root = object_root(doc);
    // The definition root is the identity: the source root is its first
    // (and only) child, with no Axis transform in between.
    let children = scope_children(root);
    assert_eq!(children.len(), 1);
    let node = &doc.definition_nodes[&children[0]];
    assert_eq!(node.label, "Root");
    assert!(node.base_trs.is_some());
    let trs = node.base_trs.clone().unwrap();
    assert_eq!(trs.translation, [1., -3., 2.]);
    assert_eq!(trs.scale, [1., 3., 2.]);
    let s = std::f64::consts::FRAC_1_SQRT_2;
    for (actual, expected) in trs.rotation.iter().zip([0., -s, 0., s]) {
        assert!((actual - expected).abs() < 1e-6, "{trs:?}");
    }
    // The node's local matrix is C·M·C⁻¹: a translation by C·t and a
    // rotation about C·z, with the y/z scale swapped.
    let local = scope_children(node)
        .iter()
        .find_map(|id| match &doc.definition_nodes[id].data {
            NodeKind::State {
                operation: StateOperation::Transform(project::TransformOperation::Concat(m)),
            } => Some(*m),
            _ => None,
        })
        .unwrap();
    let expected = project::math::Mat4::translation(1., -3., 2.)
        .compose(project::math::Mat4::rotation(90., 0., -1., 0.))
        .compose(project::math::Mat4::scale(1., 3., 2.))
        .0;
    for (actual, expected) in local.iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "{local:?} != {expected:?}"
        );
    }
    // Vertex positions are C·p, so the triangle stands up in the Z-up scene.
    let shape = entities(doc, EntityKind::Shape)[0];
    let mesh = shape_mesh(&converted, shape);
    let positions = match mesh.positions {
        mesh::Positions::F32(points) => points,
        _ => panic!("glTF positions stay f32"),
    };
    assert_eq!(positions, vec![[0., 0., 0.], [1., 0., 0.], [0., 0., 1.]]);
    assert_eq!(mesh.triangles, vec![[0, 1, 2]]);
    assert!(converted.diagnostics.is_empty());
    assert!(doc.validate().is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_left_handed_target_reverses_the_triangle_winding() {
    let dir = std::env::temp_dir().join(format!("gltf-axis-left-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (root, b) = base_model(json!([]));
    let path = write_gltf(&dir, "A.gltf", root, Some(b));
    let converted = prepare_doc(
        &path,
        &dir,
        ImportOptions {
            target: Some(project::CoordinateSystem::new(
                project::Axis::PosY,
                project::Handedness::Left,
            )),
        },
    );
    let doc = converted.prepared.document();
    let shape = entities(doc, EntityKind::Shape)[0];
    let mesh = shape_mesh(&converted, shape);
    let positions = match mesh.positions {
        mesh::Positions::F32(points) => points,
        _ => panic!("glTF positions stay f32"),
    };
    assert_eq!(positions, vec![[0., 0., 0.], [-1., 0., 0.], [0., 1., 0.]]);
    assert_eq!(mesh.triangles, vec![[0, 2, 1]]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn axis_target_transforms_animation_channels() {
    let dir = std::env::temp_dir().join(format!("gltf-axis-anim-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, mut bytes) = base_model(json!([]));
    let input_offset = bytes.len();
    for value in [0.0f32, 1.0] {
        bytes.extend(value.to_le_bytes());
    }
    let translation_offset = bytes.len();
    for value in [1.0f32, 2.0, 3.0, 1.0, 2.0, 3.0] {
        bytes.extend(value.to_le_bytes());
    }
    let rotation_offset = bytes.len();
    let s = std::f32::consts::FRAC_1_SQRT_2;
    for value in [0.0f32, 0.0, s, s, 0.0, 0.0, s, s] {
        bytes.extend(value.to_le_bytes());
    }
    let scale_offset = bytes.len();
    for value in [1.0f32, 2.0, 3.0, 1.0, 2.0, 3.0] {
        bytes.extend(value.to_le_bytes());
    }
    root["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer":0,"byteOffset":input_offset,"byteLength":8}),
        json!({"buffer":0,"byteOffset":translation_offset,"byteLength":24}),
        json!({"buffer":0,"byteOffset":rotation_offset,"byteLength":32}),
        json!({"buffer":0,"byteOffset":scale_offset,"byteLength":24}),
    ]);
    root["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
        json!({"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"}),
        json!({"bufferView":3,"componentType":5126,"count":2,"type":"VEC4"}),
        json!({"bufferView":4,"componentType":5126,"count":2,"type":"VEC3"}),
    ]);
    root["animations"] = json!([{"name":"Move","samplers":[
        {"input":1,"output":2,"interpolation":"LINEAR"},
        {"input":1,"output":3,"interpolation":"LINEAR"},
        {"input":1,"output":4,"interpolation":"LINEAR"}
    ],"channels":[
        {"sampler":0,"target":{"node":0,"path":"translation"}},
        {"sampler":1,"target":{"node":0,"path":"rotation"}},
        {"sampler":2,"target":{"node":0,"path":"scale"}}
    ]}]);
    let path = write_gltf(&dir, "Animated.gltf", root, Some(bytes));
    let result = prepare_doc(
        &path,
        &dir,
        ImportOptions {
            target: Some(project::CoordinateSystem::new(
                project::Axis::PosZ,
                project::Handedness::Right,
            )),
        },
    );
    let doc = result.prepared.document();
    let clip_asset = doc
        .assets
        .values()
        .find(|asset| asset.media_type == project::CLIP_MEDIA_TYPE)
        .unwrap();
    let clip: project::AnimationClip = serde_json::from_slice(
        &fs::read(result.prepared.payload(clip_asset.id).unwrap().path()).unwrap(),
    )
    .unwrap();
    let channel = |property| {
        clip.channels
            .iter()
            .find(|channel| channel.property == property)
            .unwrap()
    };
    assert_eq!(
        channel(project::AnimationProperty::Translation).keys[0].value,
        [1., -3., 2.]
    );
    let rotation = &channel(project::AnimationProperty::Rotation).keys[0].value;
    for (actual, expected) in rotation.iter().zip([0., -s as f64, 0., s as f64]) {
        assert!((actual - expected).abs() < 1e-6, "{rotation:?}");
    }
    assert_eq!(
        channel(project::AnimationProperty::Scale).keys[0].value,
        [1., 3., 2.]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_mesh_is_one_asset() {
    let dir = std::env::temp_dir().join(format!("gltf-shared-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) = base_model(json!([]));
    root["nodes"] = json!([{"mesh":0},{"mesh":0}]);
    root["scenes"] = json!([{"nodes":[0,1]}]);
    let path = write_gltf(&dir, "A.gltf", root, Some(b));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    assert_eq!(
        doc.assets
            .values()
            .filter(|a| a.location.ends_with(".mesh"))
            .count(),
        1
    );
    let filenames = entities(doc, EntityKind::Shape)
        .iter()
        .map(|n| match &n.data {
            NodeKind::Entity { parameters, .. } => match &parameters[0].values {
                ParameterValues::Assets(ids) => ids[0],
                _ => unreachable!(),
            },
            _ => unreachable!(),
        })
        .collect::<Vec<_>>();
    assert_eq!(filenames.len(), 2);
    assert_eq!(filenames[0], filenames[1]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn names_never_collide() {
    let dir = std::env::temp_dir().join(format!("gltf-names-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) =
        base_model(json!([{"name":"a/b"},{"name":""},{"name":"Same"},{"name":"Same"}]));
    root["meshes"][0]["primitives"][0]
        .as_object_mut()
        .unwrap()
        .remove("material");
    let path = write_gltf(&dir, "A.gltf", root, Some(b));
    let doc = prepare_doc(&path, &dir, ImportOptions::default()).prepared;
    let locations = doc
        .document()
        .resources
        .values()
        .filter(|r| r.kind == project::ResourceKind::Material)
        .map(|r| r.location.clone())
        .collect::<std::collections::BTreeSet<_>>();
    // Four named materials plus glTF's default for the unbound primitive.
    assert_eq!(locations.len(), 5);
    assert!(doc.document().validate().is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scenes_become_numbered_objects() {
    let dir = std::env::temp_dir().join(format!("gltf-scenes-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) = base_model(json!([]));
    root["scenes"] = json!([{"nodes":[0]},{"nodes":[0]}]);
    let path = write_gltf(&dir, "M.gltf", root, Some(b));
    let doc = prepare_doc(&path, &dir, ImportOptions::default()).prepared;
    let locations = doc
        .document()
        .resources
        .values()
        .filter(|r| r.kind == project::ResourceKind::ObjectDefinition)
        .map(|r| r.location.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        locations,
        ["M/M.object", "M/M_1.object"].into_iter().collect()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lights_stay_and_cameras_are_kept_in_the_definition() {
    let dir = std::env::temp_dir().join(format!("gltf-lights-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = json!({"asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"point","intensity":683},{"type":"spot","spot":{"innerConeAngle":0.2,"outerConeAngle":0.6}},{"type":"directional"}]}},"cameras":[{"type":"perspective","perspective":{"yfov":1,"znear":0.1}}],"nodes":[{"extensions":{"KHR_lights_punctual":{"light":0}}},{"extensions":{"KHR_lights_punctual":{"light":1}}},{"extensions":{"KHR_lights_punctual":{"light":2}}},{"camera":0}],"scenes":[{"nodes":[0,1,2,3]}]});
    let path = write_gltf(&dir, "L.gltf", root, None);
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    let lights = entities(doc, EntityKind::Light);
    assert_eq!(lights.len(), 3);
    let names = lights
        .iter()
        .map(|n| match &n.data {
            NodeKind::Entity { implementation, .. } => implementation.as_str(),
            _ => "",
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        ["point", "spot", "distant"].into_iter().collect()
    );
    let point_scale = lights
        .iter()
        .find_map(|n| match &n.data {
            NodeKind::Entity {
                implementation,
                parameters,
                ..
            } if implementation == "point" => {
                parameters.iter().find(|p| p.name == "scale").map(floats_of)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(point_scale, vec![1.]);
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_camera_skipped")
    );
    let camera = entities(doc, EntityKind::Camera);
    assert_eq!(camera.len(), 1);
    assert!(
        matches!(&camera[0].data, NodeKind::Entity { implementation, parameters, .. } if implementation == "perspective" && matches!(&parameters[0].values, ParameterValues::Floats(values) if (finite(&values[0]) - 1f64.to_degrees()).abs() < 1e-4))
    );
    let camera_id = camera[0].id;
    let camera_parent = doc
        .definition_nodes
        .values()
        .find_map(|node| match &node.data {
            NodeKind::Scope { children, .. } if children.contains(&camera_id) => Some(children),
            _ => None,
        })
        .unwrap();
    let camera_index = camera_parent
        .iter()
        .position(|id| *id == camera_id)
        .unwrap();
    assert!(camera_index > 0);
    assert!(matches!(
        &doc.definition_nodes[&camera_parent[camera_index - 1]].data,
        NodeKind::State { operation: StateOperation::Transform(project::TransformOperation::Concat(matrix)) }
            if *matrix == [1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,-1.,0.,0.,0.,0.,1.]
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn axis_target_bakes_the_camera_frame_and_light_direction() {
    let dir = std::env::temp_dir().join(format!("gltf-axis-light-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = json!({"asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional"}]}},"cameras":[{"type":"perspective","perspective":{"yfov":1,"znear":0.1}}],"nodes":[{"camera":0,"extensions":{"KHR_lights_punctual":{"light":0}}}],"scenes":[{"nodes":[0]}]});
    let path = write_gltf(&dir, "CL.gltf", root, None);
    let result = prepare_doc(
        &path,
        &dir,
        ImportOptions {
            target: Some(project::CoordinateSystem::new(
                project::Axis::PosZ,
                project::Handedness::Right,
            )),
        },
    );
    let doc = result.prepared.document();
    let c = gltf_io::axis_conversion(project::CoordinateSystem::new(
        project::Axis::PosZ,
        project::Handedness::Right,
    ));
    let flip = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
    ];
    let expected_flip = project::math::Mat4(c).compose(project::math::Mat4(flip)).0;
    let camera = entities(doc, EntityKind::Camera)[0];
    let camera_scope = doc
        .definition_nodes
        .values()
        .find_map(|node| match &node.data {
            NodeKind::Scope { children, .. } if children.contains(&camera.id) => Some(children),
            _ => None,
        })
        .unwrap();
    let flip_index = camera_scope.iter().position(|id| *id == camera.id).unwrap();
    assert!(matches!(
        &doc.definition_nodes[&camera_scope[flip_index - 1]].data,
        NodeKind::State { operation: StateOperation::Transform(project::TransformOperation::Concat(m)) }
            if *m == expected_flip
    ));
    let light = entities(doc, EntityKind::Light)[0];
    let NodeKind::Entity { parameters, .. } = &light.data else {
        unreachable!()
    };
    let to = parameters.iter().find(|p| p.name == "to").unwrap();
    let ParameterValues::Floats(values) = &to.values else {
        panic!("to is not a point")
    };
    let values = values.iter().map(finite).collect::<Vec<_>>();
    assert_eq!(values, [0., 1., 0.]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn camera_z_flip_does_not_reach_the_nodes_other_contents() {
    let dir = std::env::temp_dir().join(format!("gltf-camera-scope-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = json!({"asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"directional"}]}},"cameras":[{"type":"perspective","perspective":{"yfov":1,"znear":0.1}}],"nodes":[{"camera":0,"extensions":{"KHR_lights_punctual":{"light":0}},"children":[1]},{"translation":[0,0,1]}],"scenes":[{"nodes":[0]}]});
    let path = write_gltf(&dir, "CL.gltf", root, None);
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    let flip = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
    ];
    let light_id = entities(doc, EntityKind::Light)[0].id;
    let light_scope = doc
        .definition_nodes
        .values()
        .find_map(|node| match &node.data {
            NodeKind::Scope { children, .. } if children.contains(&light_id) => Some(children),
            _ => None,
        })
        .unwrap();
    assert!(!light_scope.iter().any(|id| matches!(
        &doc.definition_nodes[id].data,
        NodeKind::State { operation: StateOperation::Transform(project::TransformOperation::Concat(m)) } if *m == flip
    )));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn gltf_orthographic_camera_uses_screenwindow() {
    let dir = std::env::temp_dir().join(format!("gltf-ortho-camera-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, bytes) = base_model(json!([]));
    root["cameras"] =
        json!([{"type":"orthographic","orthographic":{"xmag":2,"ymag":1,"znear":0.1,"zfar":10}}]);
    root["nodes"][0]["camera"] = json!(0);
    let path = write_gltf(&dir, "Ortho.gltf", root, Some(bytes));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let camera = entities(result.prepared.document(), EntityKind::Camera);
    assert_eq!(camera.len(), 1);
    assert!(matches!(
        &camera[0].data,
        NodeKind::Entity { implementation, parameters, .. }
            if implementation == "orthographic"
                && matches!(&parameters[0].values, ParameterValues::Floats(values)
                    if values.iter().map(finite).collect::<Vec<_>>() == [-2., 2., -1., 1.])
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn webp_image_is_skipped() {
    let dir = std::env::temp_dir().join(format!("gltf-webp-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) =
        base_model(json!([{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]));
    root["images"] = json!([{"uri":"data:image/webp;base64,AA==","mimeType":"image/webp"}]);
    root["textures"] = json!([{"source":0}]);
    let path = write_gltf(&dir, "W.gltf", root, Some(b));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let doc = result.prepared.document();
    let mat = doc
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert!(mat.parameters.iter().all(|p| p.name != "base_color_map"));
    assert!(!doc.assets.values().any(|a| a.media_type == "image/webp"));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_image_skipped")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn texture_transform_and_emissive_strength_are_kept() {
    let dir = std::env::temp_dir().join(format!("gltf-ext-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) = base_model(
        json!([{"extensions":{"KHR_materials_emissive_strength":{"emissiveStrength":3}},"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]),
    );
    root["images"] = json!([{"uri":"data:image/png;base64,AQ==","mimeType":"image/png"}]);
    root["textures"] = json!([{"source":0}]);
    root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"] =
        json!({"KHR_texture_transform":{"offset":[0.5,0.0],"scale":[2.0,2.0]}});
    let path = write_gltf(&dir, "T.gltf", root, Some(b));
    let doc = prepare_doc(&path, &dir, ImportOptions::default()).prepared;
    let mat = doc
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert_eq!(
        param(mat, "base_color_map.transform").values,
        ParameterValues::Floats(vec![
            project::FloatValue::Finite(0.5),
            project::FloatValue::Finite(0.0),
            project::FloatValue::Finite(0.0),
            project::FloatValue::Finite(2.0),
            project::FloatValue::Finite(2.0)
        ])
    );
    assert_eq!(
        param(mat, "emissive_strength").values,
        ParameterValues::Floats(vec![project::FloatValue::Finite(3.0)])
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn other_material_extensions_are_kept_as_json() {
    let dir = std::env::temp_dir().join(format!("gltf-material-ext-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, b) = base_model(
        json!([{"extensions":{"KHR_materials_sheen":{"sheenColorFactor":[0.1,0.2,0.3]}}}]),
    );
    let path = write_gltf(&dir, "E.gltf", root.take(), Some(b));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    let mat = result
        .prepared
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    let extension = param(mat, "extension.KHR_materials_sheen");
    let value = match &extension.values {
        ParameterValues::Strings(v) => serde_json::from_str::<Value>(&v[0]).unwrap(),
        _ => panic!(),
    };
    assert_eq!(value["sheenColorFactor"], json!([0.1, 0.2, 0.3]));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_specular_color_factor_meant_for_a_dropped_texture_is_ignored() {
    // A factor scales its texture; with the texture dropped, a factor of 10
    // would make the whole surface a mirror, so the color stays white.
    let dir = std::env::temp_dir().join(format!("gltf-specular-tex-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (mut root, bytes) = base_model(json!([{"extensions":{
        "KHR_materials_specular":{"specularFactor":1.0,"specularColorFactor":[10,10,10],"specularColorTexture":{"index":0}}
    }}]));
    root["textures"] = json!([{"source":0}]);
    root["images"] = json!([{"uri":"missing.png"}]);
    let path = write_gltf(&dir, "S.gltf", root, Some(bytes));
    let document = prepare_doc(&path, &dir, ImportOptions::default());
    let material = document
        .prepared
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert!(
        matches!(&param(material, "specular_color").values, ParameterValues::Floats(actual)
            if actual.iter().map(finite).all(|v| (v - 1.).abs() < 1e-9)),
        "{:?}",
        param(material, "specular_color")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn glass_and_coat_extensions_become_typed_parameters() {
    let dir = std::env::temp_dir().join(format!("gltf-typed-ext-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (root, bytes) = base_model(json!([{"extensions":{
        "KHR_materials_transmission":{"transmissionFactor":0.7},
        "KHR_materials_ior":{"ior":1.33},
        "KHR_materials_volume":{"thicknessFactor":0.4,"attenuationDistance":2.0,"attenuationColor":[0.8,0.7,0.6]},
        "KHR_materials_clearcoat":{"clearcoatFactor":0.5,"clearcoatRoughnessFactor":0.25},
        "KHR_materials_specular":{"specularFactor":0.6,"specularColorFactor":[0.9,0.8,0.7]},
        "KHR_materials_sheen":{"sheenColorFactor":[0.1,0.2,0.3]}
    }}]));
    let path = write_gltf(&dir, "T.gltf", root, Some(bytes));
    let document = prepare_doc(&path, &dir, ImportOptions::default());
    let material = document
        .prepared
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    let expected = [
        ("transmission", vec![0.7]),
        ("ior", vec![1.33]),
        ("thickness", vec![0.4]),
        ("attenuation_distance", vec![2.0]),
        ("attenuation_color", vec![0.8, 0.7, 0.6]),
        ("clearcoat", vec![0.5]),
        ("clearcoat_roughness", vec![0.25]),
        ("specular", vec![0.6]),
        ("specular_color", vec![0.9, 0.8, 0.7]),
    ];
    for (name, values) in expected {
        assert!(
            matches!(&param(material, name).values, ParameterValues::Floats(actual)
            if actual.iter().map(finite).zip(values).all(|(a, b)| (a - b).abs() < 1e-6))
        );
    }
    for name in [
        "KHR_materials_transmission",
        "KHR_materials_ior",
        "KHR_materials_volume",
        "KHR_materials_clearcoat",
        "KHR_materials_specular",
    ] {
        assert!(
            material
                .parameters
                .iter()
                .all(|p| p.name != format!("extension.{name}"))
        );
    }
    assert!(
        param(material, "extension.KHR_materials_sheen").values != ParameterValues::Floats(vec![])
    );
    assert!(
        matches!(&param(material, "extension.KHR_materials_sheen").values, ParameterValues::Strings(values) if values[0].contains("sheenColorFactor"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn extension_textures_are_dropped_with_the_extension_named() {
    let dir = std::env::temp_dir().join(format!("gltf-ext-texture-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (root, bytes) = base_model(
        json!([{"extensions":{"KHR_materials_clearcoat":{"clearcoatTexture":{"index":0}}}}]),
    );
    let path = write_gltf(&dir, "T.gltf", root, Some(bytes));
    let result = prepare_doc(&path, &dir, ImportOptions::default());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_extension_texture_dropped"
                && d.message.contains("KHR_materials_clearcoat"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancellation_stops_prepare() {
    let dir = std::env::temp_dir().join(format!("gltf-cancel-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (root, b) = base_model(json!([]));
    let path = write_gltf(&dir, "C.gltf", root, Some(b));
    assert!(matches!(
        prepare(&path, &ImportOptions::default(), &dir, || true),
        Err(gltf_io::GltfError::Cancelled)
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn out_of_range_indices_are_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    for (field, value) in [("material", json!(5)), ("indices", json!(9))] {
        let (mut root, bytes) = base_model(json!([]));
        root["meshes"][0]["primitives"][0][field] = value;
        let path = write_gltf(dir.path(), "Bad.gltf", root, Some(bytes));
        assert!(matches!(
            prepare(&path, &ImportOptions::default(), dir.path(), || false),
            Err(gltf_io::GltfError::Parse(_))
        ));
    }
    let (mut root, bytes) = base_model(json!([]));
    root["meshes"][0]["primitives"][0]
        .as_object_mut()
        .unwrap()
        .remove("material");
    root["nodes"][0]["children"] = json!([7]);
    let path = write_gltf(dir.path(), "Bad.gltf", root, Some(bytes));
    assert!(matches!(
        prepare(&path, &ImportOptions::default(), dir.path(), || false),
        Err(gltf_io::GltfError::Parse(_))
    ));
}

#[test]
fn node_cycles_are_cut_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, mut bytes) = base_model(json!([]));
    let input_offset = bytes.len();
    for value in [0.0f32, 1.0] {
        bytes.extend(value.to_le_bytes());
    }
    let output_offset = bytes.len();
    for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
        bytes.extend(value.to_le_bytes());
    }
    root["meshes"][0]["primitives"][0]
        .as_object_mut()
        .unwrap()
        .remove("material");
    root["nodes"] = json!([{"name":"A","mesh":0,"children":[1]},{"name":"B","children":[0]}]);
    root["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer":0,"byteOffset":input_offset,"byteLength":8}),
        json!({"buffer":0,"byteOffset":output_offset,"byteLength":24}),
    ]);
    root["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
        json!({"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"}),
    ]);
    root["animations"] = json!([{"name":"Cycle animation","samplers":[{"input":1,"output":2}],"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}]}]);
    let path = write_gltf(dir.path(), "Cycle.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_node_cycle")
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_animation_target_cycle")
    );
    assert!(
        !result
            .prepared
            .document()
            .assets
            .values()
            .any(|asset| asset.media_type == project::CLIP_MEDIA_TYPE)
    );
}

fn codes(result: &gltf_io::GltfImport) -> Vec<&str> {
    result.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn supported_required_extensions_pass_validation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model(json!([]));
    root["extensionsUsed"] = json!(["KHR_materials_clearcoat", "KHR_mesh_quantization"]);
    root["extensionsRequired"] = json!(["KHR_materials_clearcoat", "KHR_mesh_quantization"]);
    let path = write_gltf(dir.path(), "Req.gltf", root, Some(bytes));
    prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
}

#[test]
fn draco_files_are_refused_for_the_required_extension() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model(json!([]));
    // Draco accessors have no buffer view; the refusal must still name the extension.
    root["extensionsUsed"] = json!(["KHR_draco_mesh_compression"]);
    root["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
    root["accessors"][0]
        .as_object_mut()
        .unwrap()
        .remove("bufferView");
    let path = write_gltf(dir.path(), "Draco.gltf", root, Some(bytes));
    let Err(error) = prepare(&path, &ImportOptions::default(), dir.path(), || false) else {
        panic!("a Draco file must be refused");
    };
    assert!(
        error.to_string().contains("KHR_draco_mesh_compression"),
        "{error}"
    );
}

#[test]
fn pointer_channels_are_skipped_while_morph_targets_and_skins_import() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model(json!([]));
    // An animation-pointer channel has no target node, which the gltf crate cannot parse.
    root["extensionsUsed"] = json!(["KHR_animation_pointer"]);
    root["animations"] = json!([{"channels":[{"sampler":0,"target":{"path":"pointer","extensions":{"KHR_animation_pointer":{"pointer":"/nodes/0/scale"}}}}],"samplers":[{"input":0,"output":0}]}]);
    root["skins"] = json!([{"joints":[0]}]);
    root["nodes"][0]["skin"] = json!(0);
    root["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0}]);
    let path = write_gltf(dir.path(), "Anim.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let codes = codes(&result);
    for code in ["gltf_animation_pointer_skipped"] {
        assert_eq!(
            codes.iter().filter(|c| **c == code).count(),
            1,
            "{code}: {codes:?}"
        );
    }
    assert!(!codes.contains(&"gltf_morph_skipped"), "{codes:?}");
    assert!(!codes.contains(&"gltf_skin_skipped"), "{codes:?}");
    assert!(!codes.contains(&"gltf_extension_ignored"), "{codes:?}");
    let document = result.prepared.document();
    assert!(
        document
            .definition_nodes
            .values()
            .any(|node| node.skin.is_some())
    );
    assert!(
        document
            .definition_nodes
            .values()
            .any(|node| node.bone.is_some())
    );
    document.validate().unwrap();
}

#[test]
fn imports_translation_animation_as_a_clip_asset_and_animator_binding() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, mut bytes) = base_model(json!([]));
    let input_offset = bytes.len();
    for value in [0.0f32, 1.0] {
        bytes.extend(value.to_le_bytes());
    }
    let output_offset = bytes.len();
    for value in [0.0f32, 0.0, 0.0, 1.0, 2.0, 3.0] {
        bytes.extend(value.to_le_bytes());
    }
    let rotation_offset = bytes.len();
    for value in [0.0f32; 8] {
        bytes.extend(value.to_le_bytes());
    }
    root["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer":0,"byteOffset":input_offset,"byteLength":8}),
        json!({"buffer":0,"byteOffset":output_offset,"byteLength":24}),
        json!({"buffer":0,"byteOffset":rotation_offset,"byteLength":32}),
    ]);
    root["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
        json!({"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"}),
        json!({"bufferView":3,"componentType":5126,"count":2,"type":"VEC4"}),
        json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
    ]);
    root["animations"] = json!([{"name":"Move","samplers":[{"input":1,"output":2,"interpolation":"LINEAR"},{"input":1,"output":3,"interpolation":"LINEAR"},{"input":1,"output":4,"interpolation":"LINEAR"}],"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}},{"sampler":1,"target":{"node":0,"path":"rotation"}},{"sampler":2,"target":{"node":0,"path":"scale"}}]}]);
    root["animations"][0]["channels"]
        .as_array_mut()
        .unwrap()
        .push(json!({"sampler":99,"target":{"node":0,"path":"translation"}}));
    root["animations"][0]["samplers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"input":1,"output":2,"interpolation":17}));
    root["animations"][0]["channels"]
        .as_array_mut()
        .unwrap()
        .push(json!({"sampler":3,"target":{"node":0,"path":"unknown"}}));
    let path = write_gltf(dir.path(), "Animated.gltf", root, Some(bytes));
    let result = prepare_doc(&path, dir.path(), ImportOptions::default());
    let doc = result.prepared.document();
    let object = doc
        .resources
        .values()
        .find(|r| r.kind == project::ResourceKind::ObjectDefinition)
        .unwrap();
    let root = doc
        .definition_nodes
        .get(&object.definition_scope.unwrap())
        .unwrap();
    assert_eq!(root.animator.as_ref().unwrap().binding, "Animated");
    let clip = doc
        .assets
        .values()
        .find(|asset| asset.media_type == project::CLIP_MEDIA_TYPE)
        .unwrap();
    let payload = result.prepared.payload(clip.id).unwrap();
    let clip: project::AnimationClip =
        serde_json::from_slice(&fs::read(payload.path()).unwrap()).unwrap();
    assert_eq!(
        clip.channels.len(),
        1,
        "the invalid rotation must not discard its valid sibling channel"
    );
    assert_eq!(clip.channels[0].target_path, ["Root"]);
    assert_eq!(clip.channels[0].keys[1].value, [1.0, 2.0, 3.0]);
    // A dropped clip lands on the track of the Animator the import made.
    assert_eq!(clip.default_binding.as_deref(), Some("Animated"));
    assert!(codes(&result).contains(&"gltf_animation_value_invalid"));
    assert!(codes(&result).contains(&"gltf_animation_accessor_invalid"));
    assert!(codes(&result).contains(&"gltf_animation_channel_invalid"));
}

#[test]
fn imports_normalized_integer_rotation_animation_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, mut bytes) = base_model(json!([]));
    let input_offset = bytes.len();
    for value in [0.0f32, 1.0] {
        bytes.extend(value.to_le_bytes());
    }
    let output_offset = bytes.len();
    bytes.extend([128u8, 128, 128, 255, 128, 128, 128, 255]);
    root["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer":0,"byteOffset":input_offset,"byteLength":8}),
        json!({"buffer":0,"byteOffset":output_offset,"byteLength":8}),
    ]);
    root["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}),
        json!({"bufferView":2,"componentType":5121,"normalized":true,"count":2,"type":"VEC4"}),
    ]);
    root["animations"] = json!([{"samplers":[{"input":1,"output":2}],"channels":[{"sampler":0,"target":{"node":0,"path":"rotation"}}]}]);
    let path = write_gltf(dir.path(), "NormalizedRotation.gltf", root, Some(bytes));
    let result = prepare_doc(&path, dir.path(), ImportOptions::default());
    let clip_asset = result
        .prepared
        .document()
        .assets
        .values()
        .find(|asset| asset.media_type == project::CLIP_MEDIA_TYPE)
        .unwrap();
    let clip: project::AnimationClip = serde_json::from_slice(
        &fs::read(result.prepared.payload(clip_asset.id).unwrap().path()).unwrap(),
    )
    .unwrap();
    assert_eq!(clip.channels.len(), 1);
    assert_eq!(
        clip.channels[0].property,
        project::AnimationProperty::Rotation
    );
}

#[test]
fn a_texture_without_a_usable_source_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model_with_material(
        json!([{"name":"M","pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]),
    );
    root["extensionsUsed"] = json!(["EXT_texture_webp"]);
    root["images"] = json!([{"uri":"tex.webp"}]);
    root["textures"] = json!([{"extensions":{"EXT_texture_webp":{"source":0}}}]);
    let path = write_gltf(dir.path(), "Webp.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let material = result
        .prepared
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap();
    assert!(
        !material
            .parameters
            .iter()
            .any(|p| p.name == "base_color_map")
    );
    assert!(codes(&result).contains(&"gltf_image_skipped"));
}

#[test]
fn unknown_used_extensions_warn_once_each() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model(json!([]));
    root["extensionsUsed"] = json!([
        "EXT_unknown_a",
        "EXT_unknown_b",
        "KHR_materials_sheen",
        "KHR_lights_punctual"
    ]);
    let path = write_gltf(dir.path(), "Ext.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert_eq!(
        codes(&result)
            .iter()
            .filter(|c| **c == "gltf_extension_ignored")
            .count(),
        2
    );
}

fn gltf_material(result: &gltf_io::GltfImport) -> &project::Resource {
    result
        .prepared
        .document()
        .resources
        .values()
        .find(|r| r.implementation == "gltf")
        .unwrap()
}

fn floats_of(parameter: &project::Parameter) -> Vec<f64> {
    match &parameter.values {
        ParameterValues::Floats(values) => values.iter().map(finite).collect(),
        other => panic!("expected floats, got {other:?}"),
    }
}

const PNG_BYTES: &str = "iVBORw0KGgo=";

#[test]
fn data_uri_images_take_their_media_type_from_the_uri() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model_with_material(
        json!([{"name":"M","pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]),
    );
    root["images"] = json!([{"uri": format!("data:image/png;base64,{PNG_BYTES}")}]);
    root["textures"] = json!([{"source":0}]);
    let path = write_gltf(dir.path(), "Data.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let image = result
        .prepared
        .document()
        .assets
        .values()
        .find(|a| a.media_type == "image/png");
    assert!(image.is_some(), "{:?}", result.diagnostics);
    assert!(
        gltf_material(&result)
            .parameters
            .iter()
            .any(|p| p.name == "base_color_map")
    );
}

#[test]
fn sampler_wrap_modes_are_kept_unless_both_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model_with_material(json!([{"name":"M",
        "pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":1}}}]));
    root["images"] = json!([{"uri": format!("data:image/png;base64,{PNG_BYTES}")}]);
    root["samplers"] = json!([{"wrapS":33071,"wrapT":33648},{}]);
    root["textures"] = json!([{"source":0,"sampler":0},{"source":0,"sampler":1}]);
    let path = write_gltf(dir.path(), "Wrap.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let material = gltf_material(&result);
    assert_eq!(
        param(material, "base_color_map.wrap").values,
        ParameterValues::Strings(vec!["clamp".into(), "mirror".into()])
    );
    assert!(
        !material
            .parameters
            .iter()
            .any(|p| p.name == "metallic_roughness_map.wrap")
    );
}

#[test]
fn normal_and_occlusion_transforms_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let transform =
        json!({"KHR_texture_transform":{"offset":[0.1,0.2],"rotation":0.5,"scale":[2.0,3.0]}});
    let (mut root, bytes) = base_model_with_material(json!([{"name":"M",
        "normalTexture":{"index":0,"extensions":transform},
        "occlusionTexture":{"index":0,"extensions":transform}}]));
    root["extensionsUsed"] = json!(["KHR_texture_transform"]);
    root["images"] = json!([{"uri": format!("data:image/png;base64,{PNG_BYTES}")}]);
    root["textures"] = json!([{"source":0}]);
    let path = write_gltf(dir.path(), "Transform.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let material = gltf_material(&result);
    for name in ["normal_map.transform", "occlusion_map.transform"] {
        let values = floats_of(param(material, name));
        let expected = [0.1, 0.2, 0.5, 2.0, 3.0];
        assert!(
            values
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-6),
            "{name}: {values:?}"
        );
    }
}

/// pbrt refuses a normal map without R, G and B, which would stop the render.
#[test]
fn a_grayscale_normal_map_is_skipped_with_a_warning() {
    const GRAY: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNoAAAAggCBd81ytgAAAABJRU5ErkJggg==";
    const RGB: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNoaGgAAAMEAYFL09IQAAAAAElFTkSuQmCC";
    for (image, kept) in [(GRAY, false), (RGB, true)] {
        let dir = tempfile::tempdir().unwrap();
        let (mut root, bytes) = base_model_with_material(json!([{"name":"M",
            "pbrMetallicRoughness":{"baseColorTexture":{"index":0}},
            "normalTexture":{"index":0,"scale":0.5}}]));
        root["images"] = json!([{"uri": format!("data:image/png;base64,{image}")}]);
        root["textures"] = json!([{"source":0}]);
        let path = write_gltf(dir.path(), "Gray.gltf", root, Some(bytes));
        let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
        let material = gltf_material(&result);
        let has = |name: &str| material.parameters.iter().any(|p| p.name == name);
        assert!(has("base_color_map"));
        assert_eq!((has("normal_map"), has("normal_scale")), (kept, kept));
        let warned = result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_normal_map_skipped");
        assert_eq!(warned, !kept);
    }
}

#[test]
fn primitives_without_a_material_get_the_gltf_default() {
    let dir = tempfile::tempdir().unwrap();
    let (root, bytes) = base_model(json!([]));
    let path = write_gltf(dir.path(), "NoMaterial.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    let material = gltf_material(&result);
    assert_eq!(floats_of(param(material, "metallic")), [1.0]);
    assert_eq!(floats_of(param(material, "roughness")), [1.0]);
    let bound = result.prepared.document().definition_nodes.values().any(|node| {
        matches!(&node.data, NodeKind::State { operation: StateOperation::Material(project::MaterialBinding::Resource(id)) } if *id == material.id)
    });
    assert!(bound);
}

#[test]
fn failed_staging_leaves_no_files_behind() {
    let dir = tempfile::tempdir().unwrap();
    let staging = dir.path().join("staging");
    fs::create_dir(&staging).unwrap();
    let (root, bytes) = base_model(json!([]));
    let path = write_gltf(dir.path(), "Stage.gltf", root, Some(bytes));
    for cancel_at in 2..6 {
        let calls = std::cell::Cell::new(0);
        let _ = prepare(&path, &ImportOptions::default(), &staging, || {
            calls.set(calls.get() + 1);
            calls.get() >= cancel_at
        });
        // The staging owner's per-process lock file stays by design.
        let left = fs::read_dir(&staging)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.ends_with(".owner"))
            .collect::<Vec<_>>();
        assert!(left.is_empty(), "cancel at call {cancel_at} left {left:?}");
    }
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_reach_outside_the_source_folder() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model");
    fs::create_dir(&source).unwrap();
    let (mut root, bytes) = base_model(json!([]));
    fs::write(dir.path().join("outside.bin"), &bytes).unwrap();
    std::os::unix::fs::symlink(dir.path().join("outside.bin"), source.join("linked.bin")).unwrap();
    root["buffers"] = json!([{"byteLength":bytes.len(),"uri":"linked.bin"}]);
    let path = source.join("Link.gltf");
    fs::write(&path, serde_json::to_vec(&root).unwrap()).unwrap();
    assert!(matches!(
        prepare(&path, &ImportOptions::default(), dir.path(), || false),
        Err(gltf_io::GltfError::Source(_))
    ));
}

#[test]
fn very_deep_hierarchies_are_cut_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, bytes) = base_model(json!([]));
    let depth = 5000;
    let nodes = (0..depth)
        .map(|i| {
            if i + 1 < depth {
                json!({"children":[i + 1]})
            } else {
                json!({"mesh":0})
            }
        })
        .collect::<Vec<_>>();
    root["nodes"] = Value::Array(nodes);
    let path = write_gltf(dir.path(), "Deep.gltf", root, Some(bytes));
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(codes(&result).contains(&"gltf_node_too_deep"));
}
