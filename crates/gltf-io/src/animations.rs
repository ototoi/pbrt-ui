use crate::source::Buffers;
use project::{
    AnimationChannel, AnimationClip, AnimationInterpolation, AnimationKey, AnimationProperty,
    Asset, AssetId, ImportDiagnostic,
};
use sha2::Digest;
use std::collections::BTreeMap;

pub fn prepare(
    document: &gltf::Document,
    buffers: &Buffers,
    title: &str,
    namer: &mut project::layout::LocationNamer,
    diagnostics: &mut Vec<ImportDiagnostic>,
    imported_nodes: &std::collections::BTreeSet<usize>,
) -> Vec<(Asset, Vec<u8>)> {
    let names = final_names(document);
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
                if channel.target().property() == gltf::animation::Property::MorphTargetWeights {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_weights_skipped",
                        "Morph weight animation is not supported.",
                    ));
                    continue;
                }
                let reader =
                    channel.reader(|buffer| buffers.0.get(&buffer.index()).map(Vec::as_slice));
                let (Some(inputs), Some(outputs)) = (reader.read_inputs(), reader.read_outputs())
                else {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_channel_skipped",
                        "Animation sampler data could not be read.",
                    ));
                    continue;
                };
                let times = inputs.map(f64::from).collect::<Vec<_>>();
                if times.is_empty()
                    || !times.iter().all(|t| t.is_finite() && *t >= 0.0)
                    || times.windows(2).any(|w| w[0] >= w[1])
                {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_times_invalid",
                        "Animation key times are invalid; the channel was skipped.",
                    ));
                    continue;
                }
                let property = match channel.target().property() {
                    gltf::animation::Property::Translation => AnimationProperty::Translation,
                    gltf::animation::Property::Rotation => AnimationProperty::Rotation,
                    gltf::animation::Property::Scale => AnimationProperty::Scale,
                    gltf::animation::Property::MorphTargetWeights => continue,
                };
                let interpolation = match channel.sampler().interpolation() {
                    gltf::animation::Interpolation::Step => AnimationInterpolation::Step,
                    gltf::animation::Interpolation::Linear => AnimationInterpolation::Linear,
                    gltf::animation::Interpolation::CubicSpline => {
                        AnimationInterpolation::CubicSpline
                    }
                };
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
                    gltf::animation::util::ReadOutputs::MorphTargetWeights(_) => continue,
                };
                let cubic = interpolation == AnimationInterpolation::CubicSpline;
                if samples.len() != times.len() * if cubic { 3 } else { 1 } {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_output_count_invalid",
                        "Animation sampler input and output counts do not match.",
                    ));
                    continue;
                }
                let mut keys = Vec::with_capacity(times.len());
                let mut valid = true;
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
                        valid = false;
                        break;
                    }
                    keys.push(AnimationKey {
                        time_seconds: time,
                        value: value.clone(),
                        in_tangent: input.cloned(),
                        out_tangent: output.cloned(),
                    });
                }
                if !valid {
                    diagnostics.push(warning(
                        &animation,
                        channel.index(),
                        "gltf_animation_value_invalid",
                        "Animation values must be finite and rotation quaternions nonzero.",
                    ));
                    continue;
                }
                let Some(target_path) = node_path(target, &names, &parents) else {
                    diagnostics.push(warning(&animation, channel_index, "gltf_animation_target_cycle", "The target path crosses a cyclic node hierarchy and was skipped."));
                    continue;
                };
                let channel = AnimationChannel {
                    target_path,
                    property,
                    interpolation,
                    keys,
                };
                if channels.iter().any(|existing: &AnimationChannel| {
                    existing.target_path == channel.target_path && existing.property == channel.property
                }) {
                    diagnostics.push(warning(&animation, channel_index, "gltf_animation_channel_duplicate", "A channel for this node property already exists; the duplicate was skipped."));
                    continue;
                }
                let channel_duration = *times.last().unwrap();
                if (AnimationClip { format: 1, duration_seconds: channel_duration, channels: vec![channel.clone()] }).validate().is_err() {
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
                format: 1,
                duration_seconds: duration,
                channels,
            };
            if clip.validate().is_err() {
                return None;
            }
            let data = serde_json::to_vec_pretty(&clip).ok()?;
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

pub(crate) fn final_names(document: &gltf::Document) -> BTreeMap<usize, String> {
    let mut roots = document
        .scenes()
        .flat_map(|s| s.nodes().map(|n| n.index()))
        .collect::<Vec<_>>();
    if roots.is_empty() {
        let child_nodes = document
            .nodes()
            .flat_map(|node| node.children().map(|child| child.index()))
            .collect::<std::collections::BTreeSet<_>>();
        roots = document
            .nodes()
            .map(|node| node.index())
            .filter(|index| !child_nodes.contains(index))
            .collect();
    }
    let mut sibling_groups = vec![roots];
    for node in document.nodes() {
        sibling_groups.push(node.children().map(|child| child.index()).collect());
    }
    let mut result = BTreeMap::new();
    for siblings in sibling_groups {
        let mut counts = BTreeMap::<String, usize>::new();
        for &index in &siblings {
            let base = document
                .nodes()
                .nth(index)
                .and_then(|n| n.name())
                .filter(|s| !s.is_empty())
                .unwrap_or("Node");
            *counts.entry(base.to_owned()).or_default() += 1;
        }
        let mut used = counts
            .iter()
            .filter(|(_, count)| **count == 1)
            .map(|(name, _)| name.clone())
            .collect::<std::collections::BTreeSet<_>>();
        for index in siblings {
            let base = document
                .nodes()
                .nth(index)
                .and_then(|n| n.name())
                .filter(|s| !s.is_empty())
                .unwrap_or("Node");
            let name = if counts.get(base).copied().unwrap_or(0) > 1 {
                let mut candidate = format!("{base}_{index}");
                let mut collision = 1;
                while used.contains(&candidate) {
                    candidate = format!("{base}_{index}_{collision}");
                    collision += 1;
                }
                used.insert(candidate.clone());
                candidate
            } else {
                base.to_owned()
            };
            result.insert(index, name);
        }
    }
    result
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

fn node_path(
    mut node: usize,
    names: &BTreeMap<usize, String>,
    parents: &BTreeMap<usize, usize>,
) -> Option<Vec<String>> {
    let mut visited = std::collections::BTreeSet::new();
    let mut path = vec![
        names
            .get(&node)
            .cloned()
            .unwrap_or_else(|| format!("Node_{node}")),
    ];
    visited.insert(node);
    while let Some(parent) = parents.get(&node).copied() {
        if !visited.insert(parent) {
            return None;
        }
        node = parent;
        path.push(
            names
                .get(&node)
                .cloned()
                .unwrap_or_else(|| format!("Node_{node}")),
        );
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
