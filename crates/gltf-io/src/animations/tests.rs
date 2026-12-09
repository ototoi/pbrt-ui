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
