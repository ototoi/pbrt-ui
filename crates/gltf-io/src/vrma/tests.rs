use super::*;
use base64::Engine;
use serde_json::json;

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn reads_rest_bones_rotation_hips_and_expression_keys() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let mut bytes = floats(&[0.0, 1.0]); // times
    bytes.extend(floats(&[0.0, 0.0, 0.0, 1.0, 0.0, half, 0.0, half])); // hips rotation
    bytes.extend(floats(&[0.0, 1.0, 0.0, 0.0, 1.2, 0.0])); // hips translation
    bytes.extend(floats(&[0.25, 0.0, 0.0, 1.0, 0.0, 0.0])); // expression weight in x
    let root = json!({
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": bytes.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes))}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 8},
            {"buffer": 0, "byteOffset": 8, "byteLength": 32},
            {"buffer": 0, "byteOffset": 40, "byteLength": 24},
            {"buffer": 0, "byteOffset": 64, "byteLength": 24}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0]},
            {"bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC4"},
            {"bufferView": 2, "componentType": 5126, "count": 2, "type": "VEC3"},
            {"bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC3"}
        ],
        "nodes": [
            {"name": "Root", "translation": [0.0, 0.5, 0.0], "children": [1]},
            {"name": "Hips", "translation": [0.0, 0.5, 0.0]},
            {"name": "Happy"}
        ],
        "scenes": [{"nodes": [0, 2]}],
        "animations": [{
            "samplers": [
                {"input": 0, "output": 1},
                {"input": 0, "output": 2},
                {"input": 0, "output": 3}
            ],
            "channels": [
                {"sampler": 0, "target": {"node": 1, "path": "rotation"}},
                {"sampler": 1, "target": {"node": 1, "path": "translation"}},
                {"sampler": 2, "target": {"node": 2, "path": "translation"}}
            ]
        }],
        "extensions": {"VRMC_vrm_animation": {
            "specVersion": "1.0",
            "humanoid": {"humanBones": {"hips": {"node": 1}}},
            "expressions": {"preset": {"happy": {"node": 2}}}
        }}
    });
    let mut diagnostics = Vec::new();
    let (gltf, json) = crate::parse(&serde_json::to_vec(&root).unwrap(), &mut diagnostics).unwrap();
    let (buffers, _) =
        crate::source::load(&gltf.document, None, Path::new("."), &mut diagnostics).unwrap();
    let extension = json.pointer("/extensions/VRMC_vrm_animation").unwrap();
    let motion = read_motion(
        &gltf.document,
        extension,
        &buffers,
        &BasisChange::identity(),
        &mut diagnostics,
    )
    .unwrap();

    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let hips = &motion.bones["hips"];
    // World is parent (0.5) plus local (0.5); the parent frame is the parent alone.
    assert!((hips.world.0[7] - 1.0).abs() < 1e-6, "{:?}", hips.world);
    assert!((hips.parent_frame.0[7] - 0.5).abs() < 1e-6);
    let rotation = &motion.rotations["hips"].keys;
    assert_eq!(rotation.len(), 2);
    assert!((rotation[1].value[1] - f64::from(half)).abs() < 1e-6);
    let hips_keys = &motion.hips_translation.as_ref().unwrap().keys;
    assert!((hips_keys[1].value[1] - 1.2).abs() < 1e-6);
    let weights = motion.expressions["happy"]
        .keys
        .iter()
        .map(|key| key.value.clone())
        .collect::<Vec<_>>();
    assert_eq!(weights, vec![vec![0.25], vec![1.0]]);
    assert_eq!(motion.duration_seconds, 1.0);
}
