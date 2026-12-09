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
    root["extensionsUsed"] = json!(["VRMC_vrm", "VRMC_springBone", "VRMC_node_constraint"]);
    root["extensions"] = json!({"VRMC_vrm":{"specVersion":"1.0","humanoid":{"humanBones":{"hips":{"node":0}},"lookAt":{}},"expressions":{},"firstPerson":{},"meta":{"thumbnailImage":0}}});
    let result = import(root, "features.vrm").unwrap();
    let codes = result
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect::<Vec<_>>();
    assert!(codes.contains(&"vrm_extension_skipped"));
    assert!(codes.contains(&"vrm_features_skipped"));
    assert!(codes.contains(&"vrm_thumbnail_skipped"));
}
