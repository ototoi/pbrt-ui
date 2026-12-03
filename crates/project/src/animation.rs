//! Persistent format-1 animation assets. Sampling is deliberately implemented
//! by the later animation evaluation stage.
use crate::{AssetId, NodeId, ProjectError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const CLIP_MEDIA_TYPE: &str = "application/vnd.pbrt-ui.animclip+json";
pub const TIMELINE_MEDIA_TYPE: &str = "application/vnd.pbrt-ui.timeline+json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationProperty {
    Translation,
    Rotation,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AnimationInterpolation {
    Step,
    Linear,
    CubicSpline,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationKey {
    pub time_seconds: f64,
    pub value: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_tangent: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_tangent: Option<Vec<f64>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationChannel {
    /// Node labels from the Animator node, inclusive. Empty addresses its root.
    pub target_path: Vec<String>,
    pub property: AnimationProperty,
    pub interpolation: AnimationInterpolation,
    pub keys: Vec<AnimationKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationClip {
    pub format: u32,
    pub duration_seconds: f64,
    pub channels: Vec<AnimationChannel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationPlacement {
    pub id: uuid::Uuid,
    pub clip: AssetId,
    pub start_seconds: f64,
    pub source_start_seconds: f64,
    pub duration_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationTrack {
    pub binding: String,
    pub placements: Vec<AnimationPlacement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationTimeline {
    pub format: u32,
    pub fps: u32,
    pub duration_seconds: f64,
    pub tracks: Vec<AnimationTrack>,
}

impl AnimationClip {
    pub fn validate(&self) -> Result<()> {
        if self.format != 1 {
            return Err(unsupported());
        }
        finite_nonnegative(self.duration_seconds, "clip duration")?;
        let mut targets = BTreeSet::new();
        for channel in &self.channels {
            if channel.keys.is_empty()
                || !targets.insert((channel.target_path.clone(), channel.property))
            {
                return Err(invalid("animation channel is empty or duplicated"));
            }
            let dimension = if channel.property == AnimationProperty::Rotation {
                4
            } else {
                3
            };
            let mut previous = None;
            for key in &channel.keys {
                finite_nonnegative(key.time_seconds, "animation key time")?;
                if previous.is_some_and(|time| key.time_seconds <= time)
                    || key.time_seconds > self.duration_seconds
                {
                    return Err(invalid(
                        "animation keys must be ordered and within clip duration",
                    ));
                }
                previous = Some(key.time_seconds);
                if key.value.len() != dimension || !key.value.iter().all(|v| v.is_finite()) {
                    return Err(invalid(
                        "animation key value has an invalid dimension or non-finite value",
                    ));
                }
                if channel.property == AnimationProperty::Rotation
                    && key.value.iter().map(|v| v * v).sum::<f64>() == 0.0
                {
                    return Err(invalid("animation rotation quaternion must be nonzero"));
                }
                let cubic = channel.interpolation == AnimationInterpolation::CubicSpline;
                if cubic != key.in_tangent.is_some()
                    || cubic != key.out_tangent.is_some()
                    || key
                        .in_tangent
                        .as_ref()
                        .is_some_and(|v| v.len() != dimension || !v.iter().all(|x| x.is_finite()))
                    || key
                        .out_tangent
                        .as_ref()
                        .is_some_and(|v| v.len() != dimension || !v.iter().all(|x| x.is_finite()))
                {
                    return Err(invalid(
                        "animation tangents do not match interpolation or property dimension",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl AnimationTimeline {
    pub fn validate(
        &self,
        clips: &std::collections::BTreeMap<AssetId, AnimationClip>,
    ) -> Result<()> {
        if self.format != 1 {
            return Err(unsupported());
        }
        if self.fps == 0 {
            return Err(invalid("timeline fps must be positive"));
        }
        finite_nonnegative(self.duration_seconds, "timeline duration")?;
        let mut bindings = BTreeSet::new();
        for track in &self.tracks {
            if track.binding.trim().is_empty() || !bindings.insert(track.binding.as_str()) {
                return Err(invalid("timeline binding is empty or duplicated"));
            }
            let mut ranges = Vec::new();
            for placement in &track.placements {
                finite_nonnegative(placement.start_seconds, "placement start")?;
                finite_nonnegative(placement.source_start_seconds, "placement source start")?;
                if !placement.duration_seconds.is_finite()
                    || placement.duration_seconds <= 0.0
                    || placement.start_seconds + placement.duration_seconds > self.duration_seconds
                {
                    return Err(invalid("animation placement is outside timeline"));
                }
                let clip = clips
                    .get(&placement.clip)
                    .ok_or_else(|| invalid("timeline references a missing clip"))?;
                if placement.source_start_seconds + placement.duration_seconds
                    > clip.duration_seconds
                {
                    return Err(invalid("animation placement exceeds clip duration"));
                }
                ranges.push((
                    placement.start_seconds,
                    placement.start_seconds + placement.duration_seconds,
                ));
            }
            ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
            if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
                return Err(invalid("placements overlap on one track"));
            }
        }
        Ok(())
    }
}

fn finite_nonnegative(v: f64, what: &str) -> Result<()> {
    if !v.is_finite() || v < 0.0 {
        Err(invalid(format!("{what} must be finite and nonnegative")))
    } else {
        Ok(())
    }
}
fn unsupported() -> ProjectError {
    invalid("unsupported animation payload format")
}
fn invalid(message: impl Into<String>) -> ProjectError {
    ProjectError::Invalid(message.into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animator {
    pub binding: String,
}

/// Stable source identity used while converting glTF node indices to paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationNodeTarget {
    pub node: NodeId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn clip() -> AnimationClip {
        AnimationClip {
            format: 1,
            duration_seconds: 1.0,
            channels: vec![AnimationChannel {
                target_path: vec!["Root".into()],
                property: AnimationProperty::Translation,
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
    fn timeline_rejects_overlapping_placements() {
        let clip_id = AssetId::new();
        let clips = BTreeMap::from([(clip_id, clip())]);
        let timeline = AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 1.0,
            tracks: vec![AnimationTrack {
                binding: "Actor".into(),
                placements: [0.0, 0.25]
                    .into_iter()
                    .map(|start_seconds| AnimationPlacement {
                        id: uuid::Uuid::new_v4(),
                        clip: clip_id,
                        start_seconds,
                        source_start_seconds: 0.0,
                        duration_seconds: 0.5,
                    })
                    .collect(),
            }],
        };
        assert!(timeline.validate(&clips).is_err());
    }
}
