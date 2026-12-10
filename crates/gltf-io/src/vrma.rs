//! `.vrma` (VRMC_vrm_animation 1.0) import: read the humanoid motion and
//! retarget it onto one VRM model as an ordinary animation clip.

use crate::axis::BasisChange;
use crate::{GltfError, GltfImport, ImportOptions};
use project::math::Mat4;
use project::vrma::{RestBone, RetargetTarget, VrmaKeys, VrmaMotion};
use project::{AnimationInterpolation, AnimationKey, ImportDiagnostic};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// Whether a parsed glTF JSON is a VRM Animation.
pub(crate) fn is_vrma(json: &Value) -> bool {
    json.pointer("/extensions/VRMC_vrm_animation").is_some()
}

pub fn prepare_vrma(
    source: &Path,
    options: &ImportOptions,
    target: &RetargetTarget,
    staging_base: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<GltfImport, GltfError> {
    if cancelled() {
        return Err(GltfError::Cancelled);
    }
    let bytes = std::fs::read(source)?;
    let mut diagnostics = Vec::new();
    let (gltf, json) = crate::parse(&bytes, &mut diagnostics)?;
    let extension = json
        .pointer("/extensions/VRMC_vrm_animation")
        .ok_or_else(|| GltfError::Vrma("the file has no VRMC_vrm_animation".into()))?;
    // Some exporters omit specVersion; they write 1.0 files.
    if let Some(spec) = extension.pointer("/specVersion").and_then(Value::as_str)
        && !spec.starts_with("1.")
    {
        return Err(GltfError::Vrma(format!(
            "unsupported VRMA specVersion `{spec}`"
        )));
    }
    crate::validate(&gltf.document)?;
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let (buffers, _) = crate::source::load(&gltf.document, gltf.blob, base, &mut diagnostics)?;
    let basis = options
        .target
        .map(BasisChange::new)
        .unwrap_or_else(BasisChange::identity);
    let motion = read_motion(
        &gltf.document,
        extension,
        &buffers,
        &basis,
        &mut diagnostics,
    )?;
    let (clip, report) = project::vrma::retarget(&motion, target);
    if !report.missing_bones.is_empty() {
        diagnostics.push(ImportDiagnostic::warning(
            "vrma_bones_skipped",
            format!(
                "The model has no {} bone(s) the motion keys: {}.",
                report.missing_bones.len(),
                report.missing_bones.join(", ")
            ),
            None,
        ));
    }
    if !report.missing_expressions.is_empty() {
        diagnostics.push(ImportDiagnostic::warning(
            "vrma_expressions_skipped",
            format!(
                "The model has no expression(s) {}; their keys were skipped.",
                report.missing_expressions.join(", ")
            ),
            None,
        ));
    }
    if clip.channels.is_empty() {
        return Err(GltfError::Vrma(
            "no VRMA channel matches the target model".into(),
        ));
    }
    clip.validate()?;
    let data = serde_json::to_vec_pretty(&clip).map_err(|e| GltfError::Vrma(e.to_string()))?;
    if data.len() as u64 > project::MAX_ANIMATION_ASSET_BYTES {
        return Err(GltfError::Vrma(
            "the retargeted clip exceeds the animation size limit".into(),
        ));
    }
    let stem = project::layout::sanitize(
        source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Motion"),
        "Motion",
    );
    let mut document = project::ProjectDocument::new_blank(stem.clone());
    // A provisional folder only: placement binds the caller's folder.
    document.folders.insert("Animations".into());
    let id = project::AssetId::new();
    let asset = crate::make_asset(
        id,
        format!("Animations/{stem}.animclip"),
        project::CLIP_MEDIA_TYPE,
        &data,
    );
    let mut staging = project::ImportStaging::new_in(staging_base)?;
    let mut file = tempfile::NamedTempFile::new_in(staging_base)?;
    std::io::Write::write_all(&mut file, &data)?;
    let lease = staging.stage_file_cancellable(&asset, file.path(), &cancelled)?;
    document.assets.insert(id, asset);
    Ok(GltfImport {
        prepared: project::PreparedImport::new(document, vec![lease])?,
        diagnostics,
    })
}

fn read_motion(
    document: &gltf::Document,
    extension: &Value,
    buffers: &crate::source::Buffers,
    basis: &BasisChange,
    diagnostics: &mut Vec<ImportDiagnostic>,
) -> Result<VrmaMotion, GltfError> {
    let node_index = |value: &Value| {
        value
            .pointer("/node")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .filter(|n| *n < document.nodes().len())
    };
    let bones = extension
        .pointer("/humanoid/humanBones")
        .and_then(Value::as_object)
        .ok_or_else(|| GltfError::Vrma("the VRMA has no humanoid bones".into()))?
        .iter()
        .filter_map(|(name, bone)| Some((node_index(bone)?, name.clone())))
        .collect::<BTreeMap<_, _>>();
    let mut expressions = BTreeMap::new();
    for group in ["preset", "custom"] {
        if let Some(map) = extension
            .pointer(&format!("/expressions/{group}"))
            .and_then(Value::as_object)
        {
            for (name, expression) in map {
                if let Some(node) = node_index(expression) {
                    expressions.insert(node, name.clone());
                }
            }
        }
    }
    if extension.pointer("/lookAt").is_some() {
        diagnostics.push(ImportDiagnostic::warning(
            "vrma_look_at_skipped",
            "The VRMA's lookAt keys are not supported and were skipped.",
            None,
        ));
    }
    // Rest world transforms in model space, with the import's basis.
    let mut parents = BTreeMap::new();
    for node in document.nodes() {
        for child in node.children() {
            parents.insert(child.index(), node.index());
        }
    }
    let locals = document
        .nodes()
        .map(|node| {
            let (t, r, s) = node.transform().decomposed();
            let (t, r, s) = basis.trs(t.map(f64::from), r.map(f64::from), s.map(f64::from));
            Mat4::translation(t[0], t[1], t[2])
                .compose(project::vrma::quaternion_matrix(r))
                .compose(Mat4::scale(s[0], s[1], s[2]))
        })
        .collect::<Vec<_>>();
    let world = |mut node: usize| {
        let mut matrix = locals[node];
        let mut steps = 0;
        while let Some(&parent) = parents.get(&node) {
            steps += 1;
            if steps > locals.len() {
                return None;
            }
            matrix = locals[parent].compose(matrix);
            node = parent;
        }
        Some(matrix)
    };
    let mut motion = VrmaMotion {
        up: basis.vector([0.0, 1.0, 0.0]),
        ..Default::default()
    };
    for (&node, name) in &bones {
        let parent_frame = match parents.get(&node) {
            Some(&parent) => world(parent),
            None => Some(Mat4::identity()),
        };
        let (Some(world), Some(parent_frame)) = (world(node), parent_frame) else {
            return Err(GltfError::Vrma(
                "the VRMA node hierarchy has a cycle".into(),
            ));
        };
        motion.bones.insert(
            name.clone(),
            RestBone {
                world,
                parent_frame,
            },
        );
    }
    let mut animations = document.animations();
    let Some(animation) = animations.next() else {
        return Err(GltfError::Vrma("the VRMA has no animation".into()));
    };
    if animations.next().is_some() {
        diagnostics.push(ImportDiagnostic::warning(
            "vrma_extra_animations_skipped",
            "Only the first animation of the VRMA was imported.",
            None,
        ));
    }
    let mut skipped = 0usize;
    for channel in animation.channels() {
        let node = channel.target().node().index();
        let property = channel.target().property();
        use gltf::animation::Property;
        let slot = match (property, bones.get(&node), expressions.get(&node)) {
            (Property::Rotation, Some(bone), _) => Slot::Rotation(bone.clone()),
            (Property::Translation, Some(bone), _) if bone == "hips" => Slot::Hips,
            (Property::Translation, None, Some(expression)) => Slot::Expression(expression.clone()),
            _ => {
                skipped += 1;
                continue;
            }
        };
        let Some(keys) = read_keys(&channel, buffers, &slot, basis) else {
            skipped += 1;
            continue;
        };
        if let Some(last) = keys.keys.last() {
            motion.duration_seconds = motion.duration_seconds.max(last.time_seconds);
        }
        match slot {
            Slot::Rotation(bone) => {
                motion.rotations.insert(bone, keys);
            }
            Slot::Hips => motion.hips_translation = Some(keys),
            Slot::Expression(name) => {
                motion.expressions.insert(name, keys);
            }
        }
    }
    if skipped > 0 {
        diagnostics.push(ImportDiagnostic::warning(
            "vrma_channels_skipped",
            format!("{skipped} VRMA channel(s) were unreadable or unused and were skipped."),
            None,
        ));
    }
    Ok(motion)
}

enum Slot {
    Rotation(String),
    Hips,
    Expression(String),
}

fn read_keys(
    channel: &gltf::animation::Channel<'_>,
    buffers: &crate::source::Buffers,
    slot: &Slot,
    basis: &BasisChange,
) -> Option<VrmaKeys> {
    let interpolation = match channel.sampler().interpolation() {
        gltf::animation::Interpolation::Step => AnimationInterpolation::Step,
        gltf::animation::Interpolation::Linear => AnimationInterpolation::Linear,
        gltf::animation::Interpolation::CubicSpline => AnimationInterpolation::CubicSpline,
    };
    let reader = channel.reader(|buffer| buffers.0.get(&buffer.index()).map(Vec::as_slice));
    let times = reader.read_inputs()?.map(f64::from).collect::<Vec<_>>();
    if times.is_empty()
        || !times.iter().all(|t| t.is_finite() && *t >= 0.0)
        || times.windows(2).any(|w| w[0] >= w[1])
    {
        return None;
    }
    let values: Vec<Vec<f64>> = match reader.read_outputs()? {
        gltf::animation::util::ReadOutputs::Rotations(values) => values
            .into_f32()
            .map(|v| {
                let (_, r, _) = basis.trs([0.; 3], v.map(f64::from), [1.; 3]);
                r.to_vec()
            })
            .collect(),
        gltf::animation::util::ReadOutputs::Translations(values) => values
            .map(|v| match slot {
                // An expression's weight is the x of its node's translation.
                Slot::Expression(_) => vec![f64::from(v[0])],
                _ => basis.point(v.map(f64::from)).to_vec(),
            })
            .collect(),
        _ => return None,
    };
    let cubic = interpolation == AnimationInterpolation::CubicSpline;
    if values.len() != times.len() * if cubic { 3 } else { 1 }
        || values.iter().flatten().any(|v| !v.is_finite())
    {
        return None;
    }
    let keys = times
        .iter()
        .enumerate()
        .map(|(i, &time)| {
            if cubic {
                AnimationKey {
                    time_seconds: time,
                    value: values[i * 3 + 1].clone(),
                    in_tangent: Some(values[i * 3].clone()),
                    out_tangent: Some(values[i * 3 + 2].clone()),
                }
            } else {
                AnimationKey {
                    time_seconds: time,
                    value: values[i].clone(),
                    in_tangent: None,
                    out_tangent: None,
                }
            }
        })
        .collect();
    Some(VrmaKeys {
        interpolation,
        keys,
    })
}

#[cfg(test)]
mod tests;
