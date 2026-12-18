use super::*;

#[test]
fn oversized_clips_are_diagnosed_before_asset_creation() {
    let clip = AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: vec!["x".repeat(project::MAX_ANIMATION_ASSET_BYTES as usize)],
            property: AnimationProperty::Translation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: vec![AnimationKey {
                time_seconds: 0.0,
                value: vec![0.0, 0.0, 0.0],
                in_tangent: None,
                out_tangent: None,
            }],
        }],
    };
    let mut diagnostics = Vec::new();
    assert!(encode_clip_payload("Large", &clip, &mut diagnostics).is_none());
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "gltf_animation_asset_too_large");
}

#[test]
fn weights_channel_splits_its_values_per_key_by_target_count() {
    use base64::Engine;
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let mut bytes = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]); // positions
    bytes.extend(floats(&[0.0, 1.0])); // times
    bytes.extend(floats(&[0.1, 0.2, 0.3, 0.4])); // two targets × two keys
    let root = serde_json::json!({
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": bytes.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes))}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 36},
            {"buffer": 0, "byteOffset": 36, "byteLength": 8},
            {"buffer": 0, "byteOffset": 44, "byteLength": 16}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0]},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "SCALAR"}
        ],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "targets": [{"POSITION": 0}, {"POSITION": 0}]}]}],
        "nodes": [{"name": "Face", "mesh": 0}],
        "scenes": [{"nodes": [0]}],
        "animations": [{
            "samplers": [{"input": 1, "output": 2}],
            "channels": [{"sampler": 0, "target": {"node": 0, "path": "weights"}}]
        }]
    });
    let mut diagnostics = Vec::new();
    let (gltf, _) = crate::parse(&serde_json::to_vec(&root).unwrap(), &mut diagnostics).unwrap();
    let (buffers, _) = crate::source::load(
        &gltf.document,
        None,
        std::path::Path::new("."),
        &mut diagnostics,
    )
    .unwrap();
    let clips = prepare(
        &gltf.document,
        &BTreeMap::from([(0, "Face".to_owned())]),
        &buffers,
        "Model",
        &mut project::layout::LocationNamer::new(),
        &mut diagnostics,
        &std::collections::BTreeSet::from([0]),
        &BasisChange::identity(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(clips.len(), 1);
    let clip: AnimationClip = serde_json::from_slice(&clips[0].1).unwrap();
    assert_eq!(clip.channels[0].property, AnimationProperty::MorphWeights);
    let values = clip.channels[0]
        .keys
        .iter()
        .map(|key| {
            key.value
                .iter()
                .map(|v| (v * 1e6).round() / 1e6)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(values, vec![vec![0.1, 0.2], vec![0.3, 0.4]]);
}
