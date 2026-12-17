//! Persistent format-1 animation assets. Sampling is deliberately implemented
//! by the later animation evaluation stage.
use crate::{AssetId, ProjectError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const CLIP_MEDIA_TYPE: &str = "application/vnd.pbrt-ui.animclip+json";
pub const TIMELINE_MEDIA_TYPE: &str = "application/vnd.pbrt-ui.timeline+json";
pub const MAX_ANIMATION_ASSET_BYTES: u64 = 16 * 1024 * 1024;

/// Quaternion (glTF order x, y, z, w) for the project's Z→X→Y Euler
/// convention, matching `transform_trs::compose`.
pub fn quaternion_from_euler_degrees(euler_degrees: [f64; 3]) -> [f64; 4] {
    let [x, y, z] = euler_degrees.map(|degrees| degrees.to_radians() * 0.5);
    let qx = [x.sin(), 0.0, 0.0, x.cos()];
    let qy = [0.0, y.sin(), 0.0, y.cos()];
    let qz = [0.0, 0.0, z.sin(), z.cos()];
    quaternion_multiply(quaternion_multiply(qy, qx), qz)
}

/// Hamilton product, glTF order (x, y, z, w).
pub(crate) fn quaternion_multiply(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationProperty {
    Translation,
    Rotation,
    Scale,
    Fov,
    MorphWeights,
    Expression,
    /// Whether the target is active: one value, 1 or 0, step keys only.
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AnimationInterpolation {
    Step,
    Linear,
    #[serde(rename = "CUBICSPLINE")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    pub interpolation: AnimationInterpolation,
    pub keys: Vec<AnimationKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationClip {
    pub format: u32,
    pub duration_seconds: f64,
    pub channels: Vec<AnimationChannel>,
    /// The Animator binding this clip was made for (a dropped clip's track).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_binding: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationPlacement {
    pub id: uuid::Uuid,
    pub clip: AssetId,
    pub start_seconds: f64,
    pub source_start_seconds: f64,
    pub duration_seconds: f64,
    /// Past its end, the clip keeps its last value until the next placement
    /// on the track (or the timeline's end). Keys recorded with ◆ hold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationTrack {
    pub binding: String,
    /// The name shown in the Timeline; `None` shows the binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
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

/// One node key edit: record, delete or move the three TRS keys and, for a
/// camera, the fov key together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraKeyOperation {
    Record {
        time_seconds: f64,
    },
    RecordExpression {
        time_seconds: f64,
        expression: String,
    },
    RecordActive {
        time_seconds: f64,
    },
    Delete {
        time_seconds: f64,
    },
    Move {
        from_seconds: f64,
        to_seconds: f64,
    },
}

/// One undoable edit of a timeline payload. The session applies it to the
/// current payload, validates the result, and stages the replacement bytes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnimationTimelineOperation {
    AddTrack {
        binding: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Change the shown name only; the binding stays.
    RenameTrack {
        binding: String,
        name: String,
    },
    /// Rebind the track to another Animator binding.
    SetTrackBinding {
        binding: String,
        to: String,
    },
    RemoveTrack {
        binding: String,
    },
    /// Without `binding`, the track is the clip's `default_binding` (or its
    /// file name), created when missing.
    PlaceClip {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        clip: AssetId,
        start_seconds: f64,
    },
    MovePlacement {
        placement: uuid::Uuid,
        binding: String,
        start_seconds: f64,
    },
    RemovePlacement {
        placement: uuid::Uuid,
    },
    /// Whether the placement keeps its last value past its end.
    SetPlacementHold {
        placement: uuid::Uuid,
        hold: bool,
    },
    SetTiming {
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        duration_seconds: Option<f64>,
    },
}

impl AnimationTimelineOperation {
    pub fn apply_to(
        &self,
        timeline: &mut AnimationTimeline,
        clips: &std::collections::BTreeMap<AssetId, AnimationClip>,
    ) -> Result<()> {
        match self {
            Self::AddTrack { binding, name } => {
                validate_new_binding(timeline, binding, None)?;
                timeline.tracks.push(AnimationTrack {
                    name: track_name(name.as_deref(), binding)?,
                    binding: binding.clone(),
                    placements: Vec::new(),
                });
            }
            Self::RenameTrack { binding, name } => {
                let index = track_index(timeline, binding)?;
                timeline.tracks[index].name = track_name(Some(name), binding)?;
            }
            Self::SetTrackBinding { binding, to } => {
                let index = track_index(timeline, binding)?;
                validate_new_binding(timeline, to, Some(index))?;
                timeline.tracks[index].binding = to.clone();
            }
            Self::RemoveTrack { binding } => {
                let index = track_index(timeline, binding)?;
                timeline.tracks.remove(index);
            }
            Self::PlaceClip {
                binding,
                clip,
                start_seconds,
            } => {
                finite_nonnegative(*start_seconds, "placement start")?;
                let binding = binding
                    .as_ref()
                    .ok_or_else(|| invalid("place_clip needs a resolved binding"))?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.binding == *binding)
                    .ok_or_else(|| invalid("timeline track not found"))?;
                let clip_value = clips
                    .get(clip)
                    .ok_or_else(|| invalid("timeline references a missing clip"))?;
                let duration = clip_value.duration_seconds;
                track.placements.push(AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: *clip,
                    start_seconds: *start_seconds,
                    source_start_seconds: 0.0,
                    duration_seconds: duration,
                    hold: false,
                });
                extend_duration(timeline, *start_seconds, duration)?;
            }
            Self::MovePlacement {
                placement,
                binding,
                start_seconds,
            } => {
                finite_nonnegative(*start_seconds, "placement start")?;
                let (from_track, from_index) = timeline
                    .tracks
                    .iter()
                    .enumerate()
                    .find_map(|(track_index, track)| {
                        track
                            .placements
                            .iter()
                            .position(|candidate| candidate.id == *placement)
                            .map(|placement_index| (track_index, placement_index))
                    })
                    .ok_or_else(|| invalid("animation placement not found"))?;
                if !timeline
                    .tracks
                    .iter()
                    .any(|track| track.binding == *binding)
                {
                    return Err(invalid("timeline track not found"));
                }
                let mut moved = timeline.tracks[from_track].placements.remove(from_index);
                moved.start_seconds = *start_seconds;
                let duration = moved.duration_seconds;
                timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.binding == *binding)
                    .expect("the target track was checked above")
                    .placements
                    .push(moved);
                extend_duration(timeline, *start_seconds, duration)?;
            }
            Self::RemovePlacement { placement } => {
                let (track, index) = timeline
                    .tracks
                    .iter()
                    .enumerate()
                    .find_map(|(track_index, track)| {
                        track
                            .placements
                            .iter()
                            .position(|candidate| candidate.id == *placement)
                            .map(|placement_index| (track_index, placement_index))
                    })
                    .ok_or_else(|| invalid("animation placement not found"))?;
                timeline.tracks[track].placements.remove(index);
            }
            Self::SetPlacementHold { placement, hold } => {
                timeline
                    .tracks
                    .iter_mut()
                    .flat_map(|track| track.placements.iter_mut())
                    .find(|candidate| candidate.id == *placement)
                    .ok_or_else(|| invalid("animation placement not found"))?
                    .hold = *hold;
            }
            Self::SetTiming {
                fps,
                duration_seconds,
            } => {
                if let Some(fps) = fps
                    && *fps == 0
                {
                    return Err(invalid("timeline fps must be positive"));
                }
                if let Some(duration) = duration_seconds {
                    finite_nonnegative(*duration, "timeline duration")?;
                    if timeline.tracks.iter().any(|track| {
                        track.placements.iter().any(|placement| {
                            placement.start_seconds + placement.duration_seconds > *duration
                        })
                    }) {
                        return Err(invalid("timeline duration would cut a placement"));
                    }
                }
                if let Some(fps) = fps {
                    timeline.fps = *fps;
                }
                if let Some(duration) = duration_seconds {
                    timeline.duration_seconds = *duration;
                }
            }
        }
        Ok(())
    }
}

fn track_index(timeline: &AnimationTimeline, binding: &str) -> Result<usize> {
    timeline
        .tracks
        .iter()
        .position(|track| track.binding == binding)
        .ok_or_else(|| invalid("timeline track not found"))
}

/// A track name equal to the binding (or empty) is stored as `None`.
fn track_name(name: Option<&str>, binding: &str) -> Result<Option<String>> {
    let Some(name) = name.map(str::trim) else {
        return Ok(None);
    };
    if name.len() > 1024 {
        return Err(invalid("track names are limited to 1024 UTF-8 bytes"));
    }
    Ok((!name.is_empty() && name != binding).then(|| name.to_owned()))
}

fn validate_new_binding(
    timeline: &AnimationTimeline,
    binding: &str,
    renaming: Option<usize>,
) -> Result<()> {
    if binding.trim().is_empty() {
        return Err(invalid("timeline binding is empty"));
    }
    if timeline
        .tracks
        .iter()
        .enumerate()
        .any(|(index, track)| Some(index) != renaming && track.binding == binding)
    {
        return Err(invalid("timeline binding is duplicated"));
    }
    Ok(())
}

fn extend_duration(
    timeline: &mut AnimationTimeline,
    start_seconds: f64,
    duration_seconds: f64,
) -> Result<()> {
    let end = start_seconds + duration_seconds;
    if !end.is_finite() {
        return Err(invalid("animation placement end must be finite"));
    }
    if end > timeline.duration_seconds {
        timeline.duration_seconds = end;
    }
    Ok(())
}

impl AnimationClip {
    pub fn validate(&self) -> Result<()> {
        if self.format != 1 {
            return Err(unsupported());
        }
        finite_nonnegative(self.duration_seconds, "clip duration")?;
        let mut targets = BTreeSet::new();
        for channel in &self.channels {
            if (channel.property == AnimationProperty::Expression) != channel.expression.is_some()
                || channel
                    .expression
                    .as_ref()
                    .is_some_and(|name| name.trim().is_empty())
            {
                return Err(invalid(
                    "expression channels require a nonempty expression name",
                ));
            }
            if channel.keys.is_empty()
                || !targets.insert((
                    channel.target_path.clone(),
                    channel.property,
                    channel.expression.clone(),
                ))
            {
                return Err(invalid("animation channel is empty or duplicated"));
            }
            let dimension = match channel.property {
                AnimationProperty::Rotation => 4,
                AnimationProperty::Fov => 1,
                AnimationProperty::Translation | AnimationProperty::Scale => 3,
                AnimationProperty::MorphWeights => {
                    channel.keys.first().map_or(0, |key| key.value.len())
                }
                AnimationProperty::Expression | AnimationProperty::Active => 1,
            };
            if channel.property == AnimationProperty::Active
                && channel.interpolation != AnimationInterpolation::Step
            {
                return Err(invalid("active channels must use step interpolation"));
            }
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
                if channel.property == AnimationProperty::MorphWeights && dimension == 0 {
                    return Err(invalid(
                        "morph weight animation must have at least one target",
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

#[cfg(test)]
#[path = "animation/tests.rs"]
mod tests;
