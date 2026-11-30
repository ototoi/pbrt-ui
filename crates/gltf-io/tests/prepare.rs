use gltf_io::{ImportOptions, prepare};
use project::{EntityKind, NodeKind, ParameterValues, ScopeKind, StateOperation};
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

fn base_model(materials: Value) -> (Value, Vec<u8>) {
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
fn axis_target_adds_one_root_transform() {
    let dir = std::env::temp_dir().join(format!("gltf-axis-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (root, b) = base_model(json!([]));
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
    let root = converted
        .prepared
        .document()
        .definition_nodes
        .values()
        .find(|n| {
            matches!(
                &n.data,
                NodeKind::Scope {
                    scope: ScopeKind::ObjectDefinition,
                    ..
                }
            )
        })
        .unwrap();
    let children = match &root.data {
        NodeKind::Scope { children, .. } => children,
        _ => unreachable!(),
    };
    assert!(
        matches!(&converted.prepared.document().definition_nodes[&children[0]].data,NodeKind::State{operation:StateOperation::Transform(project::TransformOperation::Concat(m))} if *m==gltf_io::axis_conversion(project::CoordinateSystem::new(project::Axis::PosZ,project::Handedness::Right)))
    );
    let plain = prepare_doc(&path, &dir, ImportOptions::default());
    let root = plain
        .prepared
        .document()
        .definition_nodes
        .values()
        .find(|n| {
            matches!(
                &n.data,
                NodeKind::Scope {
                    scope: ScopeKind::ObjectDefinition,
                    ..
                }
            )
        })
        .unwrap();
    let children = match &root.data {
        NodeKind::Scope { children, .. } => children,
        _ => unreachable!(),
    };
    assert_ne!(
        plain.prepared.document().definition_nodes[&children[0]].label,
        "Axis"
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
    assert_eq!(locations.len(), 4);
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
fn lights_stay_and_cameras_are_skipped() {
    let dir = std::env::temp_dir().join(format!("gltf-lights-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = json!({"asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"type":"point"},{"type":"spot","spot":{"innerConeAngle":0.2,"outerConeAngle":0.6}},{"type":"directional"}]}},"cameras":[{"type":"perspective","perspective":{"yfov":1,"znear":0.1}}],"nodes":[{"extensions":{"KHR_lights_punctual":{"light":0}}},{"extensions":{"KHR_lights_punctual":{"light":1}}},{"extensions":{"KHR_lights_punctual":{"light":2}}},{"camera":0}],"scenes":[{"nodes":[0,1,2,3]}]});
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
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_camera_skipped")
    );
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
        json!([{"extensions":{"KHR_materials_clearcoat":{"clearcoatFactor":0.7,"clearcoatTexture":{"index":0}}}}]),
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
    let extension = param(mat, "extension.KHR_materials_clearcoat");
    let value = match &extension.values {
        ParameterValues::Strings(v) => serde_json::from_str::<Value>(&v[0]).unwrap(),
        _ => panic!(),
    };
    assert_eq!(value["clearcoatFactor"], 0.7);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "gltf_extension_texture_dropped")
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
