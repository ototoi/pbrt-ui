use super::*;
use std::collections::BTreeMap;

fn clip() -> AnimationClip {
    AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: vec!["Root".into()],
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
    }
}

#[test]
fn clip_rejects_nonfinite_values_and_wrong_cubic_tangents() {
    let mut value = clip();
    value.channels[0].keys[0].value[1] = f64::NAN;
    assert!(value.validate().is_err());
    let mut value = clip();
    value.channels[0].interpolation = AnimationInterpolation::CubicSpline;
    assert!(value.validate().is_err());
}

#[test]
fn cubic_spline_uses_the_gltf_spelling() {
    assert_eq!(
        serde_json::to_string(&AnimationInterpolation::CubicSpline).unwrap(),
        "\"CUBICSPLINE\""
    );
}

#[test]
fn clip_rejects_duplicate_times_and_zero_rotation_quaternions() {
    let mut value = clip();
    let duplicate = value.channels[0].keys[0].clone();
    value.channels[0].keys.push(duplicate);
    assert!(value.validate().is_err());
    let mut value = clip();
    value.channels[0].property = AnimationProperty::Rotation;
    value.channels[0].keys[0].value = vec![0.0; 4];
    assert!(value.validate().is_err());
}

#[test]
fn fov_channels_have_one_component() {
    let mut value = clip();
    value.channels[0].property = AnimationProperty::Fov;
    value.channels[0].keys[0].value = vec![45.0];
    assert!(value.validate().is_ok());
    value.channels[0].keys[0].value = vec![45.0, 50.0];
    assert!(value.validate().is_err());
}

#[test]
fn active_channels_take_one_value_with_step_interpolation() {
    let mut value = clip();
    value.channels[0].property = AnimationProperty::Active;
    value.channels[0].keys[0].value = vec![1.0];
    value.channels[0].interpolation = AnimationInterpolation::Linear;
    assert!(value.validate().is_err());
    value.channels[0].interpolation = AnimationInterpolation::Step;
    assert!(value.validate().is_ok());
    value.channels[0].keys[0].value = vec![1.0, 0.0];
    assert!(value.validate().is_err());
}

#[test]
fn expression_channels_require_a_name_and_morph_keys_keep_one_width() {
    let mut value = clip();
    let channel = &mut value.channels[0];
    channel.property = AnimationProperty::Expression;
    channel.keys[0].value = vec![0.0];
    assert!(value.validate().is_err());
    value.channels[0].expression = Some("blink".into());
    assert!(value.validate().is_ok());

    value.channels[0].property = AnimationProperty::MorphWeights;
    value.channels[0].expression = None;
    value.channels[0].keys[0].value = vec![0.0, 1.0];
    value.channels[0].keys.push(AnimationKey {
        time_seconds: 1.0,
        value: vec![1.0],
        in_tangent: None,
        out_tangent: None,
    });
    assert!(value.validate().is_err());
}

#[test]
fn timeline_rejects_overlapping_placements() {
    let clip_id = AssetId::new();
    let clips = BTreeMap::from([(clip_id, clip())]);
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Actor".into(),
            placements: [0.0, 0.25]
                .into_iter()
                .map(|start_seconds| AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: clip_id,
                    start_seconds,
                    source_start_seconds: 0.0,
                    duration_seconds: 0.5,
                    hold: false,
                })
                .collect(),
        }],
    };
    assert!(timeline.validate(&clips).is_err());
}
