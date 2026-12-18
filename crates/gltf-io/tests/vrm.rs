use gltf_io::{ImportOptions, prepare};

use serde_json::{Value, json};
use std::{fs, path::Path};

fn glb(path: &Path, document: Value) {
    let mut json = serde_json::to_vec(&document).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len();
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2u32.to_le_bytes());
    bytes.extend((total as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(0x4e4f534au32.to_le_bytes());
    bytes.extend(json);
    fs::write(path, bytes).unwrap();
}

fn import(root: Value, name: &str) -> Result<gltf_io::GltfImport, gltf_io::GltfError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    glb(&path, root);
    // The returned import contains copied payload leases and is independent of the source file.
    prepare(&path, &ImportOptions::default(), dir.path(), || false)
}

fn base() -> Value {
    json!({"asset":{"version":"2.0"},"nodes":[{"name":"Hips"}],"scenes":[{"nodes":[0]}],"scene":0})
}

#[test]
fn imports_vrm_humanoid_meta_mtoon_and_plain_materials() {
    let mut root = base();
    root["extensionsUsed"] = json!(["VRMC_vrm", "VRMC_materials_mtoon"]);
    root["extensions"] = json!({"VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}}},"meta":{"name":"Sample","authors":["Author"],"creditNotation":"required"}}});
    root["materials"] = json!([
        {"name":"Toon","extensions":{"VRMC_materials_mtoon":{"shadeColorFactor":[0.2,0.3,0.4],"shadingToonyFactor":0.8,"outlineWidthMode":"none","transparentWithZWrite":true}}},
        {"name":"Plain"}
    ]);
    let result = import(root, "model.vrm").unwrap();
    let document = &result.prepared.document();
    let root_node = document
        .definition_nodes
        .values()
        .find(|node| node.vrm.is_some())
        .unwrap();
    let vrm = root_node.vrm.as_ref().unwrap();
    assert_eq!(vrm.spec_version, "1.0");
    assert_eq!(vrm.humanoid.len(), 1);
    assert_eq!(vrm.meta.name.as_deref(), Some("Sample"));
    let materials = document
        .resources
        .values()
        .filter(|resource| resource.kind == project::ResourceKind::Material)
        .collect::<Vec<_>>();
    assert!(
        materials
            .iter()
            .any(|material| material.implementation == "mtoon"
                && project::mtoon_material::validate(&material.parameters).is_ok())
    );
    assert!(
        materials
            .iter()
            .any(|material| material.implementation == "gltf")
    );
    assert!(
        materials
            .iter()
            .find(|material| material.implementation == "mtoon")
            .unwrap()
            .parameters
            .iter()
            .any(|p| p.name == project::mtoon_material::SHADING_TOONY)
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "vrm_license_restrictions")
    );
}

#[test]
fn rejects_vrm_zero_x() {
    let mut root = base();
    root["extensionsUsed"] = json!(["VRM"]);
    assert!(matches!(
        import(root, "old.vrm"),
        Err(gltf_io::GltfError::VrmZeroUnsupported)
    ));
}

#[test]
fn warns_when_vrm_features_are_skipped() {
    let mut root = base();
    root["extensionsUsed"] = json!(["VRMC_vrm", "VRMC_springBone"]);
    root["extensions"] = json!({"VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}},"lookAt":{}},"expressions":{},"firstPerson":{},"meta":{"thumbnailImage":0}}});
    let result = import(root, "features.vrm").unwrap();
    let codes = result
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect::<Vec<_>>();
    assert!(codes.contains(&"vrm_features_skipped"));
    assert!(codes.contains(&"vrm_thumbnail_skipped"));
}

#[test]
fn imports_morph_targets_weights_and_expands_vrm_binds_per_primitive() {
    let mut root = json!({
        "asset":{"version":"2.0"},
        "buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAIA/AAAAAAAAAAAAAIA/","byteLength":72}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}],
        "meshes":[{"weights":[0.25],"extras":{"targetNames":["smile"]},"primitives":[{"attributes":{"POSITION":0},"targets":[{"POSITION":1}]},{"attributes":{"POSITION":0},"targets":[{"POSITION":1}]}]}],
        "nodes":[{"name":"Hips","mesh":0,"weights":[0.5]}],"scenes":[{"nodes":[0]}],"scene":0,
        "extensionsUsed":["VRMC_vrm"],
        "extensions":{"VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}}},"expressions":{"preset":{"happy":{"morphTargetBinds":[{"node":0,"index":0,"weight":0.7}]}}}}}
    });
    root["nodes"][0]["weights"] = json!([0.5]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("morph.vrm");
    glb(&path, root);
    let result = prepare(&path, &ImportOptions::default(), dir.path(), || false).unwrap();
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "gltf_morph_skipped")
    );
    let document = result.prepared.document();
    let root = document
        .definition_nodes
        .values()
        .find(|node| node.vrm.is_some())
        .unwrap();
    let expression = &root.vrm.as_ref().unwrap().expressions["happy"];
    assert_eq!(expression.binds.len(), 2);
    let shapes = document
        .definition_nodes
        .values()
        .filter(|node| node.morph_weights.is_some())
        .collect::<Vec<_>>();
    assert_eq!(shapes.len(), 2);
    assert!(
        shapes
            .iter()
            .all(|shape| shape.morph_weights.as_deref() == Some(&[0.5][..]))
    );
    let lease = result
        .prepared
        .payload(match &shapes[0].data {
            project::NodeKind::Entity { parameters, .. } => match &parameters[0].values {
                project::ParameterValues::Assets(ids) => ids[0],
                _ => panic!(),
            },
            _ => panic!(),
        })
        .unwrap();
    let mesh = mesh::decode(&fs::read(lease.path()).unwrap()).unwrap();
    assert_eq!(mesh.morph_targets[0].name, "smile");
    assert_eq!(mesh.morph_targets[0].positions[0], [0.0, 0.0, 1.0]);
}

#[test]
fn imports_spring_bones_and_skips_springs_outside_the_scene() {
    let mut root = json!({"asset":{"version":"2.0"},
        "nodes":[{"name":"Hips","children":[1]},{"name":"Hair","translation":[0,1,0],"children":[2]},{"name":"HairTip","translation":[0,0.2,0]}],
        "scenes":[{"nodes":[0]}],"scene":0});
    root["extensionsUsed"] = json!(["VRMC_vrm", "VRMC_springBone"]);
    root["extensions"] = json!({
        "VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}}}},
        "VRMC_springBone":{"specVersion":"1.0",
            "colliders":[{"node":0,"shape":{"sphere":{"offset":[0,0.5,0],"radius":0.1}}},{"node":9,"shape":{"sphere":{"radius":1}}}],
            "colliderGroups":[{"colliders":[0,1]}],
            "springs":[
                {"name":"hair","joints":[{"node":1,"stiffness":2.0,"dragForce":3.0},{"node":2}],"colliderGroups":[0],"center":0},
                {"joints":[{"node":1},{"node":9}]}
            ]}
    });
    let result = import(root, "springs.vrm").unwrap();
    let document = result.prepared.document();
    let vrm = document
        .definition_nodes
        .values()
        .find_map(|node| node.vrm.as_ref())
        .unwrap();
    let spring_bone = vrm.spring_bone.as_ref().unwrap();
    // The collider and the spring naming node 9 are dropped; the group keeps the rest.
    assert_eq!(spring_bone.colliders.len(), 1);
    assert_eq!(spring_bone.collider_groups, vec![vec![0]]);
    assert_eq!(spring_bone.springs.len(), 1);
    let spring = &spring_bone.springs[0];
    assert_eq!(spring.name.as_deref(), Some("hair"));
    assert_eq!(spring.collider_groups, vec![0]);
    assert_eq!(
        document.definition_nodes[&spring.center.unwrap()].label,
        "Hips"
    );
    let hair = &document.definition_nodes[&spring.joints[0].node];
    assert_eq!(hair.label, "Hair");
    let joint = &spring.joints[0];
    assert_eq!(joint.stiffness, 2.0);
    // Out of range drag is clamped; the gravity default is unit length.
    assert_eq!(joint.drag_force, 1.0);
    let g = joint.gravity_dir;
    assert!(((g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt() - 1.0).abs() < 1e-9);
    let codes: Vec<&str> = result.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"vrm_springs_skipped"));
    assert!(!codes.contains(&"vrm_spring_center_ignored"));
}

#[test]
fn imports_node_constraints_and_skips_broken_ones() {
    let mut root = json!({"asset":{"version":"2.0"},
        "nodes":[
            {"name":"Hips","children":[1,2,3,4]},
            {"name":"UpperArm"},
            {"name":"Twist","extensions":{"VRMC_node_constraint":{"specVersion":"1.0","constraint":{"roll":{"source":1,"rollAxis":"X","weight":0.5}}}}},
            {"name":"Aim","extensions":{"VRMC_node_constraint":{"specVersion":"1.0","constraint":{"aim":{"source":1,"aimAxis":"NegativeY"}}}}},
            {"name":"Broken","extensions":{"VRMC_node_constraint":{"specVersion":"1.0","constraint":{"roll":{"source":9,"rollAxis":"X"}}}}}
        ],
        "scenes":[{"nodes":[0]}],"scene":0});
    root["extensionsUsed"] = json!(["VRMC_vrm", "VRMC_node_constraint"]);
    root["extensions"] =
        json!({"VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}}}}});
    let result = import(root, "constraints.vrm").unwrap();
    let document = result.prepared.document();
    let vrm = document
        .definition_nodes
        .values()
        .find_map(|node| node.vrm.as_ref())
        .unwrap();
    let label = |id: &project::NodeId| document.definition_nodes[id].label.clone();
    let constraints: Vec<_> = vrm
        .node_constraints
        .iter()
        .map(|c| (label(&c.node), label(&c.source), c.kind, c.weight))
        .collect();
    assert_eq!(constraints.len(), 2, "{constraints:?}");
    assert_eq!(constraints[0].0, "Twist");
    assert_eq!(constraints[0].1, "UpperArm");
    assert!(matches!(
        constraints[0].2,
        project::NodeConstraintKind::Roll { .. }
    ));
    assert_eq!(constraints[0].3, 0.5);
    // The default weight is 1; axes keep unit length through the basis change.
    let project::NodeConstraintKind::Aim { axis } = constraints[1].2 else {
        panic!("{:?}", constraints[1])
    };
    assert_eq!(constraints[1].3, 1.0);
    assert!(
        ((axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt() - 1.0).abs() < 1e-9
    );
    let codes: Vec<&str> = result.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"vrm_node_constraints_skipped"));
}
