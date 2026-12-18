use crate::axis::BasisChange;
use crate::source::Buffers;
use project::{
    AnimationChannel, AnimationClip, AnimationInterpolation, AnimationKey, AnimationProperty,
    Asset, AssetId, ImportDiagnostic,
};
use sha2::Digest;
use std::collections::BTreeMap;

#[allow(clippy::too_many_arguments)]
pub fn prepare(
    document: &gltf::Document,
    names: &BTreeMap<usize, String>,
    buffers: &Buffers,
    title: &str,
    namer: &mut project::layout::LocationNamer,
    diagnostics: &mut Vec<ImportDiagnostic>,
    imported_nodes: &std::collections::BTreeSet<usize>,
    basis: &BasisChange,
) -> Vec<(Asset, Vec<u8>)> {
    let parents = parent_indices(document);
    document
        .animations()
        .filter_map(|animation| {
            let mut channels = Vec::new();
            let mut duration: f64 = 0.0;
            for channel in animation.channels() {
                let channel_index = channel.index();
                let target = channel.target().node().index();
                if !imported_nodes.contains(&target) {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_target_outside_import",
                        "The target node is outside the imported scene hierarchy.",
                    ));
                    continue;
                }
                // A weights channel carries one value per morph target of the node's mesh.
                let targets = channel
                    .target()
                    .node()
                    .mesh()
                    .and_then(|mesh| mesh.primitives().next())
                    .map_or(0, |primitive| primitive.morph_targets().len());
                let property = match channel.target().property() {
                    gltf::animation::Property::Translation => AnimationProperty::Translation,
                    gltf::animation::Property::Rotation => AnimationProperty::Rotation,
                    gltf::animation::Property::Scale => AnimationProperty::Scale,
                    gltf::animation::Property::MorphTargetWeights => AnimationProperty::MorphWeights,
                };
                let per_key = if property == AnimationProperty::MorphWeights {
                    targets
                } else {
                    1
                };
                // The basis change is linear on each channel's values, so
                // the same map applies to CUBICSPLINE tangents.
                let bake = |values: &[f64]| -> Vec<f64> {
                    match property {
                        AnimationProperty::Translation => {
                            basis.point([values[0], values[1], values[2]]).to_vec()
                        }
                        AnimationProperty::Rotation => {
                            let (_, rotation, _) = basis.trs(
                                [0.; 3],
                                [values[0], values[1], values[2], values[3]],
                                [1.; 3],
                            );
                            rotation.to_vec()
                        }
                        AnimationProperty::Scale => {
                            let (_, _, scale) = basis.trs(
                                [0.; 3],
                                [0., 0., 0., 1.],
                                [values[0], values[1], values[2]],
                            );
                            scale.to_vec()
                        }
                        // glTF import never authors FOV channels; they are
                        // not spatial and need no basis change.
                        AnimationProperty::Fov => values.to_vec(),
                        AnimationProperty::MorphWeights
                        | AnimationProperty::Expression
                        | AnimationProperty::Active => values.to_vec(),
                    }
                };
                let (interpolation, keys) =
                    match read_channel_keys(&channel, buffers, property, per_key, bake) {
                        Ok(read) => read,
                        Err(error) => {
                            diagnostics.push(warning(
                                &animation,
                                channel.index(),
                                error.code(),
                                error.message(),
                            ));
                            continue;
                        }
                    };
                let Some(target_path) = node_path(target, names, &parents) else {
                    diagnostics.push(warning(&animation, channel_index, "gltf_animation_target_cycle", "The target path crosses a cyclic node hierarchy and was skipped."));
                    continue;
                };
                let channel = AnimationChannel {
                    target_path,
                    property,
                    expression: None,
                    interpolation,
                    keys,
                };
                if channels.iter().any(|existing: &AnimationChannel| {
                    existing.target_path == channel.target_path && existing.property == channel.property
                }) {
                    diagnostics.push(warning(&animation, channel_index, "gltf_animation_channel_duplicate", "A channel for this node property already exists; the duplicate was skipped."));
                    continue;
                }
                let channel_duration = channel.keys.last().map_or(0.0, |key| key.time_seconds);
                if (AnimationClip { format: 1, duration_seconds: channel_duration, channels: vec![channel.clone()], default_binding: None }).validate().is_err() {
                    diagnostics.push(warning(&animation, channel_index, "gltf_animation_channel_invalid", "The channel does not match the animation format and was skipped."));
                    continue;
                }
                duration = duration.max(channel_duration);
                channels.push(channel);
            }
            if channels.is_empty() {
                return None;
            }
            let clip = AnimationClip {
                // The same name the import gives the model root's Animator.
                default_binding: Some(title.to_owned()),
                format: 1,
                duration_seconds: duration,
                channels,
            };
            if clip.validate().is_err() {
                return None;
            }
            let data = encode_clip_payload(
                animation.name().unwrap_or("Animation"),
                &clip,
                diagnostics,
            )?;
            let id = AssetId::new();
            let name = animation
                .name()
                .filter(|s| !s.is_empty())
                .unwrap_or("Animation");
            let location = namer.take(&format!("{title}/Animations"), name, "animclip");
            let asset = Asset {
                id,
                location,
                media_type: project::CLIP_MEDIA_TYPE.into(),
                sha256: format!("{:x}", sha2::Sha256::digest(&data)),
                size: data.len() as u64,
                origin: None,
                references: Vec::new(),
            };
            Some((asset, data))
        })
        .collect()
}

/// Why a channel's keys could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyError {
    Accessor,
    Unreadable,
    Times,
    Count,
    Value,
}

impl KeyError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            KeyError::Accessor => "gltf_animation_accessor_invalid",
            KeyError::Unreadable => "gltf_animation_channel_skipped",
            KeyError::Times => "gltf_animation_times_invalid",
            KeyError::Count => "gltf_animation_output_count_invalid",
            KeyError::Value => "gltf_animation_value_invalid",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            KeyError::Accessor => {
                "Animation accessors do not match the target property; the channel was skipped."
            }
            KeyError::Unreadable => "Animation sampler data could not be read.",
            KeyError::Times => "Animation key times are invalid; the channel was skipped.",
            KeyError::Count => "Animation sampler input and output counts do not match.",
            KeyError::Value => "Animation values must be finite and rotation quaternions nonzero.",
        }
    }
}

/// Read one channel's sampler as keys: check the accessors against
/// `property` (`per_key` values per key for morph weights, else 1), the key
/// times (finite, non-negative, rising) and the values (finite; rotations
/// nonzero), then pass every value and CUBICSPLINE tangent through `map`.
pub(crate) fn read_channel_keys(
    channel: &gltf::animation::Channel<'_>,
    buffers: &Buffers,
    property: AnimationProperty,
    per_key: usize,
    map: impl Fn(&[f64]) -> Vec<f64>,
) -> Result<(AnimationInterpolation, Vec<AnimationKey>), KeyError> {
    let input_accessor = channel.sampler().input();
    let output_accessor = channel.sampler().output();
    let interpolation = match channel.sampler().interpolation() {
        gltf::animation::Interpolation::Step => AnimationInterpolation::Step,
        gltf::animation::Interpolation::Linear => AnimationInterpolation::Linear,
        gltf::animation::Interpolation::CubicSpline => AnimationInterpolation::CubicSpline,
    };
    let expected_dimensions = match property {
        AnimationProperty::Rotation => gltf::accessor::Dimensions::Vec4,
        AnimationProperty::MorphWeights => gltf::accessor::Dimensions::Scalar,
        _ => gltf::accessor::Dimensions::Vec3,
    };
    let input_type_valid = input_accessor.data_type() == gltf::accessor::DataType::F32;
    let output_type = output_accessor.data_type();
    let output_type_valid = output_type == gltf::accessor::DataType::F32
        || (matches!(
            property,
            AnimationProperty::Rotation | AnimationProperty::MorphWeights
        ) && output_accessor.normalized()
            && matches!(
                output_type,
                gltf::accessor::DataType::I8
                    | gltf::accessor::DataType::U8
                    | gltf::accessor::DataType::I16
                    | gltf::accessor::DataType::U16
            ));
    let cubic = interpolation == AnimationInterpolation::CubicSpline;
    let expected_output_count = input_accessor
        .count()
        .checked_mul(if cubic { 3 } else { 1 })
        .and_then(|count| count.checked_mul(per_key));
    if !input_type_valid
        || input_accessor.dimensions() != gltf::accessor::Dimensions::Scalar
        || !output_type_valid
        || per_key == 0
        || output_accessor.dimensions() != expected_dimensions
        || !accessor_layout_valid(&input_accessor)
        || !accessor_layout_valid(&output_accessor)
        || expected_output_count != Some(output_accessor.count())
    {
        return Err(KeyError::Accessor);
    }
    let reader = channel.reader(|buffer| buffers.0.get(&buffer.index()).map(Vec::as_slice));
    let (Some(inputs), Some(outputs)) = (reader.read_inputs(), reader.read_outputs()) else {
        return Err(KeyError::Unreadable);
    };
    let times = inputs.map(f64::from).collect::<Vec<_>>();
    if times.is_empty()
        || !times.iter().all(|t| t.is_finite() && *t >= 0.0)
        || times.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(KeyError::Times);
    }
    let samples = match outputs {
        gltf::animation::util::ReadOutputs::Translations(values) => values
            .map(|v| v.into_iter().map(f64::from).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        gltf::animation::util::ReadOutputs::Scales(values) => values
            .map(|v| v.into_iter().map(f64::from).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        gltf::animation::util::ReadOutputs::Rotations(values) => values
            .into_f32()
            .map(|v| v.into_iter().map(f64::from).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        gltf::animation::util::ReadOutputs::MorphTargetWeights(values) => values
            .into_f32()
            .map(f64::from)
            .collect::<Vec<_>>()
            .chunks(per_key)
            .map(<[f64]>::to_vec)
            .collect::<Vec<_>>(),
    };
    if samples.len() != times.len() * if cubic { 3 } else { 1 } {
        return Err(KeyError::Count);
    }
    let mut keys = Vec::with_capacity(times.len());
    for (index, time) in times.iter().copied().enumerate() {
        let (input, value, output) = if cubic {
            (
                Some(&samples[index * 3]),
                &samples[index * 3 + 1],
                Some(&samples[index * 3 + 2]),
            )
        } else {
            (None, &samples[index], None)
        };
        if value.iter().any(|v| !v.is_finite())
            || (property == AnimationProperty::Rotation
                && value.iter().map(|v| v * v).sum::<f64>() == 0.0)
            || input
                .into_iter()
                .chain(output)
                .flatten()
                .any(|v| !v.is_finite())
        {
            return Err(KeyError::Value);
        }
        keys.push(AnimationKey {
            time_seconds: time,
            value: map(value),
            in_tangent: input.map(|values| map(values)),
            out_tangent: output.map(|values| map(values)),
        });
    }
    Ok((interpolation, keys))
}

fn encode_clip_payload(
    animation_name: &str,
    clip: &AnimationClip,
    diagnostics: &mut Vec<ImportDiagnostic>,
) -> Option<Vec<u8>> {
    let data = serde_json::to_vec_pretty(clip).ok()?;
    if data.len() as u64 > project::MAX_ANIMATION_ASSET_BYTES {
        diagnostics.push(ImportDiagnostic::warning(
            "gltf_animation_asset_too_large",
            format!(
                "Animation {animation_name:?} exceeds the project asset size limit and was skipped."
            ),
            None,
        ));
        return None;
    }
    Some(data)
}

fn parent_indices(document: &gltf::Document) -> BTreeMap<usize, usize> {
    let mut parents = BTreeMap::new();
    for parent in document.nodes() {
        for child in parent.children() {
            parents.insert(child.index(), parent.index());
        }
    }
    parents
}

fn accessor_layout_valid(accessor: &gltf::Accessor<'_>) -> bool {
    accessor.count() > 0
        && accessor.sparse().is_none_or(|sparse| sparse.count() > 0)
        && accessor
            .view()
            .and_then(|view| view.stride())
            .is_none_or(|stride| stride >= accessor.size())
}

fn node_path(
    mut node: usize,
    names: &BTreeMap<usize, String>,
    parents: &BTreeMap<usize, usize>,
) -> Option<Vec<String>> {
    let mut visited = std::collections::BTreeSet::new();
    let mut path = vec![names.get(&node)?.clone()];
    visited.insert(node);
    while let Some(parent) = parents.get(&node).copied() {
        if !visited.insert(parent) {
            return None;
        }
        node = parent;
        path.push(names.get(&node)?.clone());
    }
    path.reverse();
    Some(path)
}

fn warning(
    animation: &gltf::Animation<'_>,
    channel: usize,
    code: &str,
    message: &str,
) -> ImportDiagnostic {
    ImportDiagnostic::warning(
        code,
        format!(
            "Animation {:?}, channel {channel}: {message}",
            animation.name().unwrap_or("Animation")
        ),
        None,
    )
}

#[cfg(test)]
#[path = "animations/tests.rs"]
mod tests;
