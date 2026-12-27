mod animations;
mod axis;
mod materials;
mod meshes;
mod nodes;
mod skins;
mod source;
mod vrma;

pub use vrma::prepare_vrma;

use std::path::Path;

#[derive(Clone, Copy, Debug, Default)]
pub struct ImportOptions {
    pub target: Option<project::CoordinateSystem>,
}

pub struct GltfImport {
    pub prepared: project::PreparedImport,
    pub diagnostics: Vec<project::ImportDiagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum GltfError {
    #[error("glTF parse error: {0}")]
    Parse(String),
    #[error("unsupported required glTF extensions: {0:?}")]
    UnsupportedRequired(Vec<String>),
    #[error("glTF source error: {0}")]
    Source(String),
    #[error(transparent)]
    Project(#[from] project::ProjectError),
    #[error(transparent)]
    Mesh(#[from] mesh::MeshError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("glTF import cancelled")]
    Cancelled,
    #[error("VRM 0.x is not supported; use a VRM 1.0 file")]
    VrmZeroUnsupported,
    #[error("VRMA import: {0}")]
    Vrma(String),
}

pub fn axis_conversion(target: project::CoordinateSystem) -> [f64; 16] {
    axis::axis_conversion(target)
}

#[doc(hidden)]
pub mod test_meshes {
    pub use crate::meshes::primitive_mesh;
}

pub fn prepare(
    source: &Path,
    options: &ImportOptions,
    staging_base: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<GltfImport, GltfError> {
    if cancelled() {
        return Err(GltfError::Cancelled);
    }
    let bytes = std::fs::read(source)?;
    let mut diagnostics = Vec::new();
    let (gltf, raw_json) = parse(&bytes, &mut diagnostics)?;
    if vrma::is_vrma(&raw_json) {
        return Err(GltfError::Vrma(
            "a .vrma is a motion; import it onto a VRM model (vrm_target)".into(),
        ));
    }
    if source
        .extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("vrm"))
        && raw_json.pointer("/extensions/VRMC_vrm").is_none()
    {
        diagnostics.push(project::ImportDiagnostic::warning(
            "vrm_extension_missing",
            ".vrm file does not contain VRMC_vrm; imported as ordinary glTF.",
            None,
        ));
    }
    let supported = [
        "KHR_lights_punctual",
        "KHR_texture_transform",
        "KHR_materials_emissive_strength",
        "KHR_mesh_quantization",
        "VRMC_vrm",
        "VRMC_materials_mtoon",
        "VRMC_springBone",
        "VRMC_node_constraint",
    ];
    let required = gltf
        .document
        .extensions_required()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let unsupported = required
        .into_iter()
        .filter(|ext| !supported.contains(&ext.as_str()) && !ext.starts_with("KHR_materials_"))
        .collect::<Vec<_>>();
    if !unsupported.is_empty() {
        return Err(GltfError::UnsupportedRequired(unsupported));
    }
    // After the required check: a Draco or meshopt file fails validation
    // for its missing buffer views, which would hide the real reason.
    validate(&gltf.document)?;
    skipped_features(&gltf.document, &supported, &mut diagnostics);
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let (buffers, images) = source::load(&gltf.document, gltf.blob, base, &mut diagnostics)?;
    let title = project::layout::sanitize(
        source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Model"),
        "Model",
    );
    let mut document = project::ProjectDocument::new_blank(title.clone());
    document.folders.extend([
        title.clone(),
        format!("{title}/Meshes"),
        format!("{title}/Materials"),
        format!("{title}/Textures"),
        format!("{title}/Animations"),
    ]);
    let mut namer = project::layout::LocationNamer::new();
    let mut asset_bytes = std::collections::BTreeMap::<project::AssetId, Vec<u8>>::new();
    let mut image_assets = std::collections::BTreeMap::new();
    for image in gltf.document.images() {
        if let Some((data, media)) = images.0.get(&image.index()) {
            let (ext, label) = if media == "image/png" {
                ("png", image.name().unwrap_or("Image"))
            } else {
                ("jpg", image.name().unwrap_or("Image"))
            };
            let id = project::AssetId::new();
            let location = namer.take(&format!("{title}/Textures"), label, ext);
            let asset = make_asset(id, location, media, data);
            document.assets.insert(id, asset);
            asset_bytes.insert(id, data.clone());
            image_assets.insert(image.index(), id);
        }
    }
    let mut material_ids = std::collections::BTreeMap::new();
    // A primitive without a material uses glTF's default one, which is a
    // metallic-roughness material like any other (index None, keyed usize::MAX).
    let default_material = gltf
        .document
        .meshes()
        .flat_map(|mesh| mesh.primitives().collect::<Vec<_>>())
        .find(|primitive| primitive.material().index().is_none())
        .map(|primitive| primitive.material());
    for material in gltf.document.materials().chain(default_material) {
        let id = project::ResourceId::new();
        let label = material.name().unwrap_or(if material.index().is_some() {
            "Material"
        } else {
            "Default"
        });
        let location = namer.take(&format!("{title}/Materials"), label, "material");
        let raw_material = raw_json.pointer(&format!(
            "/materials/{}",
            material.index().unwrap_or(usize::MAX)
        ));
        let mtoon =
            raw_material.and_then(|value| value.pointer("/extensions/VRMC_materials_mtoon"));
        let mut parameters =
            materials::material_parameters(&material, &image_assets, &mut diagnostics)?;
        if let Some(normal) = material.normal_texture()
            && let Some(image) = normal.texture().source()
            && let Some((data, _)) = images.0.get(&image.index())
            && project::image_header::is_grayscale(data)
        {
            // pbrt stops at a normal map without R, G and B. Such an image is a
            // height map put in the wrong slot; it holds no directions.
            use project::gltf_material::{NORMAL_MAP, NORMAL_SCALE};
            parameters.retain(|parameter| {
                parameter.name != NORMAL_SCALE && !parameter.name.starts_with(NORMAL_MAP)
            });
            diagnostics.push(project::ImportDiagnostic::warning(
                "gltf_normal_map_skipped",
                format!("Material {label:?}: its normal map is a grayscale image."),
                None,
            ));
        }
        if let Some(mtoon) = mtoon {
            parameters.retain(|parameter| {
                !matches!(
                    parameter.name.as_str(),
                    project::gltf_material::METALLIC
                        | project::gltf_material::ROUGHNESS
                        | project::gltf_material::METALLIC_ROUGHNESS_MAP
                )
            });
            materials::append_mtoon_parameters(mtoon, &raw_json, &image_assets, &mut parameters);
            project::mtoon_material::validate(&parameters)?;
        } else {
            project::gltf_material::validate(&parameters)?;
        }
        document.resources.insert(
            id,
            project::Resource {
                id,
                label: project::layout::sanitize(label, "Material"),
                location,
                edition: project::Revision::initial(),
                kind: project::ResourceKind::Material,
                texture_value_type: None,
                implementation: if mtoon.is_some() {
                    project::mtoon_material::IMPLEMENTATION
                } else {
                    project::gltf_material::IMPLEMENTATION
                }
                .into(),
                parameters,
                definition_scope: None,
                declared_in: None,
                origin: None,
            },
        );
        material_ids.insert(material.index().unwrap_or(usize::MAX), id);
    }
    let basis = options
        .target
        .map(axis::BasisChange::new)
        .unwrap_or_else(axis::BasisChange::identity);
    let mut mesh_assets = std::collections::BTreeMap::new();
    for gltf_mesh in gltf.document.meshes() {
        let target_names = raw_json
            .pointer(&format!("/meshes/{}/extras/targetNames", gltf_mesh.index()))
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or_default().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for primitive in gltf_mesh.primitives() {
            if let Some(value) = meshes::primitive_mesh_with_basis_and_names(
                &primitive,
                &buffers,
                &mut diagnostics,
                &basis,
                &target_names,
            ) {
                let mut data = Vec::new();
                mesh::encode(&value, &mut data)?;
                let id = project::AssetId::new();
                let label = if gltf_mesh.primitives().len() > 1 {
                    format!(
                        "{}_{}",
                        gltf_mesh.name().unwrap_or("Mesh"),
                        primitive.index()
                    )
                } else {
                    gltf_mesh.name().unwrap_or("Mesh").to_owned()
                };
                let location = namer.take(&format!("{title}/Meshes"), &label, "mesh");
                document
                    .assets
                    .insert(id, make_asset(id, location, mesh::MEDIA_TYPE, &data));
                asset_bytes.insert(id, data);
                mesh_assets.insert((gltf_mesh.index(), primitive.index()), id);
            }
        }
    }
    let mut staging = project::ImportStaging::with_copied_bytes_in(staging_base, 0)?;
    let mut leases = Vec::new();
    for (id, data) in &asset_bytes {
        if cancelled() {
            return Err(GltfError::Cancelled);
        }
        // Removed on every exit path, including a failed or cancelled stage.
        let mut file = tempfile::NamedTempFile::new_in(staging_base)?;
        std::io::Write::write_all(&mut file, data)?;
        let asset = document.assets.get(id).unwrap();
        leases.push(staging.stage_file_cancellable(asset, file.path(), &cancelled)?);
    }
    let names = nodes::final_names(&gltf.document);
    let scenes = gltf.document.scenes().collect::<Vec<_>>();
    let scene_roots = if scenes.is_empty() {
        vec![None]
    } else {
        scenes.iter().map(|s| Some(s.clone())).collect()
    };
    let mut imported_nodes = std::collections::BTreeSet::new();
    for (scene_index, scene) in scene_roots.into_iter().enumerate() {
        if cancelled() {
            return Err(GltfError::Cancelled);
        }
        let mut built = if let Some(scene) = scene {
            let roots = scene.nodes().map(|node| node.index()).collect();
            nodes::build_scene(
                &gltf.document,
                roots,
                &mesh_assets,
                &material_ids,
                &mut diagnostics,
                &basis,
            )
        } else {
            nodes::build_nodes(
                &gltf.document,
                &mesh_assets,
                &material_ids,
                &mut diagnostics,
                &basis,
            )
        };
        imported_nodes.extend(built.node_map.keys().copied());
        for (source, id) in &built.node_map {
            if let (Some(node), Some(name)) = (built.nodes.get_mut(id), names.get(source)) {
                node.label = name.clone();
            }
        }
        skins::apply(
            &gltf.document,
            &buffers,
            &mut built,
            &mut diagnostics,
            &basis,
        );
        let label = if scene_index == 0 {
            title.clone()
        } else {
            format!("{title}_{scene_index}")
        };
        let (mut resource, mut root) =
            nodes::object_definition(label.clone(), built.roots, &mut built.nodes);
        if scene_index == 0 && raw_json.pointer("/extensions/VRMC_vrm").is_some() {
            let mut vrm = read_vrm(&raw_json, &built.node_map, &built.shapes, &mut diagnostics)?;
            vrm.spring_bone =
                read_spring_bone(&raw_json, &built.node_map, &basis, &mut diagnostics);
            vrm.node_constraints =
                read_node_constraints(&raw_json, &built.node_map, &basis, &mut diagnostics);
            root.vrm = Some(vrm);
        }
        root.animator = Some(project::Animator {
            binding: title.clone(),
        });
        resource.location = namer.take(&title, &label, "object");
        document.definition_nodes.extend(built.nodes);
        document.definition_nodes.insert(root.id, root.clone());
        document.resources.insert(resource.id, resource);
    }
    for (asset, data) in animations::prepare(
        &gltf.document,
        &names,
        &buffers,
        &title,
        &mut namer,
        &mut diagnostics,
        &imported_nodes,
        &basis,
    ) {
        let id = asset.id;
        document.assets.insert(id, asset);
        let mut file = tempfile::NamedTempFile::new_in(staging_base)?;
        std::io::Write::write_all(&mut file, &data)?;
        let asset = document.assets.get(&id).unwrap();
        leases.push(staging.stage_file_cancellable(asset, file.path(), &cancelled)?);
    }
    let prepared = project::PreparedImport::new(document, leases)?;
    Ok(GltfImport {
        prepared,
        diagnostics,
    })
}

/// Pointer channels are filtered because this import stage only supports node TRS.
fn parse(
    bytes: &[u8],
    warn: &mut Vec<project::ImportDiagnostic>,
) -> Result<(gltf::Gltf, serde_json::Value), GltfError> {
    let parse_error = |e: &dyn std::fmt::Display| GltfError::Parse(e.to_string());
    let (json, blob) = if bytes.starts_with(b"glTF") {
        let glb = gltf::Glb::from_slice(bytes).map_err(|e| parse_error(&e))?;
        (glb.json.into_owned(), glb.bin.map(|bin| bin.into_owned()))
    } else {
        (bytes.to_vec(), None)
    };
    let mut value: serde_json::Value =
        serde_json::from_slice(&json).map_err(|e| parse_error(&e))?;
    let used = value
        .pointer("/extensionsUsed")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    if used.iter().any(|name| name.as_str() == Some("VRM")) {
        return Err(GltfError::VrmZeroUnsupported);
    }
    if value.pointer("/extensions/VRMC_vrm").is_some() {
        let spec = value
            .pointer("/extensions/VRMC_vrm/specVersion")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if !spec.starts_with("1.") {
            return Err(GltfError::Parse(format!(
                "unsupported VRM specVersion `{spec}`"
            )));
        }
    }
    if value.pointer("/extensions/VRMC_vrm/lookAt").is_some()
        || value.pointer("/extensions/VRMC_vrm/firstPerson").is_some()
    {
        warn.push(project::ImportDiagnostic::warning(
            "vrm_features_skipped",
            "VRM lookAt and firstPerson settings are not supported and were skipped.",
            None,
        ));
    }
    if value
        .pointer("/extensions/VRMC_vrm/meta/thumbnailImage")
        .is_some()
    {
        warn.push(project::ImportDiagnostic::warning(
            "vrm_thumbnail_skipped",
            "VRM meta thumbnailImage was skipped.",
            None,
        ));
    }
    if let Some(meta) = value.pointer("/extensions/VRMC_vrm/meta") {
        let concern = meta
            .get("creditNotation")
            .and_then(serde_json::Value::as_str)
            == Some("required")
            || meta.get("modification").and_then(serde_json::Value::as_str) == Some("prohibited")
            || meta
                .get("allowRedistribution")
                .and_then(serde_json::Value::as_bool)
                == Some(false)
            || meta
                .get("commercialUsage")
                .and_then(serde_json::Value::as_str)
                == Some("personalNonProfit");
        if concern {
            warn.push(project::ImportDiagnostic::warning("vrm_license_restrictions", "VRM license metadata requires credit or restricts modification, redistribution, or commercial use; review the model's license.", None));
        }
    }
    let original = value.clone();
    let accessor_count = value
        .get("accessors")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let node_count = value
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    if let Some(animations) = value
        .get_mut("animations")
        .and_then(serde_json::Value::as_array_mut)
    {
        for (animation_index, animation) in animations.iter_mut().enumerate() {
            let samplers = animation
                .get("samplers")
                .and_then(serde_json::Value::as_array)
                .cloned();
            let Some(channels) = animation
                .get_mut("channels")
                .and_then(serde_json::Value::as_array_mut)
            else {
                if let Some(object) = animation.as_object_mut() {
                    object.insert("samplers".into(), serde_json::Value::Array(Vec::new()));
                }
                continue;
            };
            let mut pointer_skipped = Vec::new();
            let mut invalid_skipped = Vec::new();
            let mut source_channel_index = 0;
            channels.retain(|channel| {
                let channel_index = source_channel_index;
                source_channel_index += 1;
                if channel.pointer("/target/node").is_none() {
                    pointer_skipped.push(channel_index);
                    return false;
                }
                let index = channel
                    .get("sampler")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| n as usize);
                let node = channel
                    .pointer("/target/node")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| n as usize);
                let path_valid = matches!(
                    channel
                        .pointer("/target/path")
                        .and_then(serde_json::Value::as_str),
                    Some("translation" | "rotation" | "scale" | "weights")
                );
                let valid = index
                    .and_then(|index| samplers.as_ref().and_then(|items| items.get(index)))
                    .is_some_and(|sampler| {
                        let accessor_exists = |key: &str| {
                            sampler
                                .get(key)
                                .and_then(serde_json::Value::as_u64)
                                .is_some_and(|index| (index as usize) < accessor_count)
                        };
                        let interpolation_valid = match sampler.get("interpolation") {
                            None => true,
                            Some(serde_json::Value::String(name)) => {
                                matches!(name.as_str(), "LINEAR" | "STEP" | "CUBICSPLINE")
                            }
                            Some(_) => false,
                        };
                        accessor_exists("input")
                            && accessor_exists("output")
                            && interpolation_valid
                            && path_valid
                            && node.is_some_and(|node| node < node_count)
                    });
                if !valid {
                    invalid_skipped.push(channel_index);
                }
                valid
            });
            for channel_index in pointer_skipped {
                warn.push(project::ImportDiagnostic::warning(
                    "gltf_animation_pointer_skipped",
                    format!("Animation {animation_index}, channel {channel_index}: pointer channel was skipped."),
                    None,
                ));
            }
            for channel_index in invalid_skipped {
                warn.push(project::ImportDiagnostic::warning(
                    "gltf_animation_channel_invalid",
                    format!("Animation {animation_index}, channel {channel_index}: target, property, interpolation, or sampler reference was invalid; channel was skipped."),
                    None,
                ));
            }
            let old_samplers = samplers.unwrap_or_default();
            let channels = animation
                .get_mut("channels")
                .and_then(serde_json::Value::as_array_mut)
                .expect("channels array was checked above");
            let mut remap = std::collections::BTreeMap::<usize, usize>::new();
            let mut compacted = Vec::new();
            for channel in channels {
                let Some(old_index) = channel
                    .get("sampler")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| n as usize)
                else {
                    continue;
                };
                let new_index = *remap.entry(old_index).or_insert_with(|| {
                    let index = compacted.len();
                    compacted.push(old_samplers[old_index].clone());
                    index
                });
                channel["sampler"] = serde_json::Value::from(new_index);
            }
            animation["samplers"] = serde_json::Value::Array(compacted);
        }
    }
    let root: gltf::json::Root = serde_json::from_value(value).map_err(|e| parse_error(&e))?;
    Ok((
        gltf::Gltf {
            document: gltf::Document::from_json_without_validation(root),
            blob,
        },
        original,
    ))
}

fn read_vrm(
    value: &serde_json::Value,
    node_map: &std::collections::BTreeMap<usize, project::NodeId>,
    shapes: &std::collections::BTreeMap<usize, Vec<project::NodeId>>,
    warn: &mut Vec<project::ImportDiagnostic>,
) -> Result<project::Vrm, GltfError> {
    let extension = value
        .pointer("/extensions/VRMC_vrm")
        .ok_or_else(|| GltfError::Parse("VRMC_vrm extension is missing".into()))?;
    let spec_version = extension
        .get("specVersion")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut humanoid = std::collections::BTreeMap::new();
    if let Some(bones) = extension
        .pointer("/humanoid/humanBones")
        .and_then(serde_json::Value::as_object)
    {
        for (name, entry) in bones {
            let index = entry
                .get("node")
                .and_then(serde_json::Value::as_u64)
                .map(|v| v as usize)
                .ok_or_else(|| {
                    GltfError::Parse(format!("VRM humanoid bone `{name}` has no valid node"))
                })?;
            let id = node_map.get(&index).copied().ok_or_else(|| {
                GltfError::Parse(format!(
                    "VRM humanoid bone `{name}` references a node outside the imported scene"
                ))
            })?;
            humanoid.insert(name.clone(), id);
        }
    }
    let meta = extension.get("meta").cloned().unwrap_or_default();
    let strings = |key: &str| {
        meta.get(key)
            .and_then(serde_json::Value::as_array)
            .map(|v| {
                v.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let optional_string = |key: &str| {
        meta.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let optional_bool = |key: &str| meta.get(key).and_then(serde_json::Value::as_bool);
    let metadata = project::VrmMeta {
        name: optional_string("name"),
        version: optional_string("version"),
        authors: strings("authors"),
        copyright_information: optional_string("copyrightInformation"),
        contact_information: optional_string("contactInformation"),
        references: strings("references"),
        third_party_licenses: optional_string("thirdPartyLicenses"),
        license_url: optional_string("licenseUrl"),
        other_license_url: optional_string("otherLicenseUrl"),
        avatar_permission: optional_string("avatarPermission"),
        allow_excessively_violent_usage: optional_bool("allowExcessivelyViolentUsage"),
        allow_excessively_sexual_usage: optional_bool("allowExcessivelySexualUsage"),
        commercial_usage: optional_string("commercialUsage"),
        allow_political_or_religious_usage: optional_bool("allowPoliticalOrReligiousUsage"),
        allow_antisocial_or_hate_usage: optional_bool("allowAntisocialOrHateUsage"),
        credit_notation: optional_string("creditNotation"),
        allow_redistribution: optional_bool("allowRedistribution"),
        modification: optional_string("modification"),
    };
    let mut expressions = std::collections::BTreeMap::new();
    let expression_root = extension.get("expressions").cloned().unwrap_or_default();
    for category in ["preset", "custom"] {
        let Some(entries) = expression_root
            .get(category)
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        for (name, entry) in entries {
            let mut binds = Vec::new();
            if let Some(source_binds) = entry
                .get("morphTargetBinds")
                .and_then(serde_json::Value::as_array)
            {
                for bind in source_binds {
                    let Some(source_node) = bind
                        .get("node")
                        .and_then(serde_json::Value::as_u64)
                        .map(|n| n as usize)
                    else {
                        continue;
                    };
                    let Some(index) = bind
                        .get("index")
                        .and_then(serde_json::Value::as_u64)
                        .map(|n| n as usize)
                    else {
                        continue;
                    };
                    let weight = bind
                        .get("weight")
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(1.0) as f32;
                    let Some(ids) = shapes.get(&source_node) else {
                        continue;
                    };
                    for id in ids {
                        binds.push(project::MorphBind {
                            node: *id,
                            index,
                            weight,
                        });
                    }
                }
            }
            if entry
                .get("materialColorBinds")
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
                || entry
                    .get("textureTransformBinds")
                    .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
            {
                warn.push(project::ImportDiagnostic::warning("vrm_expression_binds_skipped", format!("VRM expression `{name}` material color and texture transform binds are not supported and were skipped."), None));
            }
            expressions.insert(
                name.clone(),
                project::VrmExpression {
                    binds,
                    is_binary: entry
                        .get("isBinary")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    override_blink: entry
                        .get("overrideBlink")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("none")
                        .to_owned(),
                    override_look_at: entry
                        .get("overrideLookAt")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("none")
                        .to_owned(),
                    override_mouth: entry
                        .get("overrideMouth")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("none")
                        .to_owned(),
                },
            );
        }
    }
    Ok(project::Vrm {
        spec_version,
        humanoid,
        meta: metadata,
        expressions,
        expression_weights: std::collections::BTreeMap::new(),
        spring_bone: None,
        node_constraints: Vec::new(),
    })
}

/// Every node's `VRMC_node_constraint` 1.0, with nodes resolved and axes in
/// the import's basis. One naming a node outside the imported scene, or
/// with an unknown kind or axis, is skipped with a warning.
fn read_node_constraints(
    value: &serde_json::Value,
    node_map: &std::collections::BTreeMap<usize, project::NodeId>,
    basis: &axis::BasisChange,
    warn: &mut Vec<project::ImportDiagnostic>,
) -> Vec<project::NodeConstraint> {
    use serde_json::Value;
    let nodes = value
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let axis = |name: &str| -> Option<[f64; 3]> {
        Some(match name {
            "X" | "PositiveX" => [1.0, 0.0, 0.0],
            "Y" | "PositiveY" => [0.0, 1.0, 0.0],
            "Z" | "PositiveZ" => [0.0, 0.0, 1.0],
            "NegativeX" => [-1.0, 0.0, 0.0],
            "NegativeY" => [0.0, -1.0, 0.0],
            "NegativeZ" => [0.0, 0.0, -1.0],
            _ => return None,
        })
    };
    let mut constraints = Vec::new();
    let mut skipped = 0usize;
    for (index, node) in nodes.iter().enumerate() {
        let Some(constraint) = node.pointer("/extensions/VRMC_node_constraint/constraint") else {
            continue;
        };
        let read = || -> Option<project::NodeConstraint> {
            let (name, body) = constraint.as_object()?.iter().next()?;
            let kind = match name.as_str() {
                "rotation" => project::NodeConstraintKind::Rotation,
                "roll" => project::NodeConstraintKind::Roll {
                    axis: basis.vector(axis(body.get("rollAxis")?.as_str()?)?),
                },
                "aim" => project::NodeConstraintKind::Aim {
                    axis: basis.vector(axis(body.get("aimAxis")?.as_str()?)?),
                },
                _ => return None,
            };
            let source = body.get("source")?.as_u64()? as usize;
            Some(project::NodeConstraint {
                node: *node_map.get(&index)?,
                source: *node_map.get(&source)?,
                kind,
                weight: body
                    .get("weight")
                    .and_then(Value::as_f64)
                    .filter(|w| w.is_finite())
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0),
            })
        };
        match read() {
            Some(constraint) if constraint.node != constraint.source => {
                constraints.push(constraint)
            }
            _ => skipped += 1,
        }
    }
    if skipped > 0 {
        warn.push(project::ImportDiagnostic::warning(
            "vrm_node_constraints_skipped",
            format!(
                "{skipped} VRM node constraint(s) name a node outside the imported scene, or have an unknown kind or axis, and were skipped."
            ),
            None,
        ));
    }
    constraints
}

/// `VRMC_springBone` 1.0 with its nodes resolved and its vectors in the
/// import's basis. A spring or collider naming a node outside the imported
/// scene is skipped with a warning; values out of range are clamped as the
/// spec's defaults and limits say.
fn read_spring_bone(
    value: &serde_json::Value,
    node_map: &std::collections::BTreeMap<usize, project::NodeId>,
    basis: &axis::BasisChange,
    warn: &mut Vec<project::ImportDiagnostic>,
) -> Option<project::VrmSpringBone> {
    use serde_json::Value;
    let extension = value.pointer("/extensions/VRMC_springBone")?;
    let node = |entry: &Value| {
        entry
            .get("node")
            .and_then(Value::as_u64)
            .and_then(|index| node_map.get(&(index as usize)).copied())
    };
    let number = |entry: &Value, key: &str, default: f64| {
        entry
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    };
    let vector = |entry: &Value, key: &str, default: [f64; 3]| {
        entry
            .get(key)
            .and_then(Value::as_array)
            .filter(|items| items.len() == 3)
            .and_then(|items| {
                let v: Vec<f64> = items.iter().filter_map(Value::as_f64).collect();
                (v.len() == 3 && v.iter().all(|x| x.is_finite())).then(|| [v[0], v[1], v[2]])
            })
            .unwrap_or(default)
    };
    let array = |key: &str| {
        extension
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut skipped = 0usize;
    // Old collider index -> kept index, so groups follow skipped colliders.
    let mut collider_index = std::collections::BTreeMap::new();
    let mut colliders = Vec::new();
    for (index, entry) in array("colliders").iter().enumerate() {
        let Some(node) = node(entry) else {
            skipped += 1;
            continue;
        };
        let shape = if let Some(sphere) = entry.pointer("/shape/sphere") {
            project::SpringShape::Sphere {
                offset: basis.vector(vector(sphere, "offset", [0.0; 3])),
                radius: number(sphere, "radius", 0.0).max(0.0),
            }
        } else if let Some(capsule) = entry.pointer("/shape/capsule") {
            project::SpringShape::Capsule {
                offset: basis.vector(vector(capsule, "offset", [0.0; 3])),
                radius: number(capsule, "radius", 0.0).max(0.0),
                tail: basis.vector(vector(capsule, "tail", [0.0; 3])),
            }
        } else {
            skipped += 1;
            continue;
        };
        collider_index.insert(index, colliders.len());
        colliders.push(project::SpringCollider { node, shape });
    }
    let collider_groups: Vec<Vec<usize>> = array("colliderGroups")
        .iter()
        .map(|group| {
            group
                .get("colliders")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_u64)
                        .filter_map(|index| collider_index.get(&(index as usize)).copied())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    let mut springs = Vec::new();
    for entry in array("springs") {
        let joints: Option<Vec<project::SpringJoint>> = entry
            .get("joints")
            .and_then(Value::as_array)
            .and_then(|joints| {
                joints
                    .iter()
                    .map(|joint| {
                        Some(project::SpringJoint {
                            node: node(joint)?,
                            hit_radius: number(joint, "hitRadius", 0.0).max(0.0),
                            stiffness: number(joint, "stiffness", 1.0).max(0.0),
                            gravity_power: number(joint, "gravityPower", 0.0).max(0.0),
                            gravity_dir: basis.vector(vector(
                                joint,
                                "gravityDir",
                                [0.0, -1.0, 0.0],
                            )),
                            drag_force: number(joint, "dragForce", 0.5).clamp(0.0, 1.0),
                        })
                    })
                    .collect()
            });
        let Some(joints) = joints.filter(|joints| joints.len() >= 2) else {
            skipped += 1;
            continue;
        };
        let center = entry
            .get("center")
            .map(|index| node(&serde_json::json!({ "node": index })));
        if center == Some(None) {
            skipped += 1;
            continue;
        }
        springs.push(project::Spring {
            name: entry.get("name").and_then(Value::as_str).map(str::to_owned),
            joints,
            collider_groups: entry
                .get("colliderGroups")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_u64)
                        .map(|index| index as usize)
                        .filter(|index| *index < collider_groups.len())
                        .collect()
                })
                .unwrap_or_default(),
            center: center.flatten(),
        });
    }
    if skipped > 0 {
        warn.push(project::ImportDiagnostic::warning(
            "vrm_springs_skipped",
            format!(
                "{skipped} VRM spring(s) or collider(s) name a node outside the imported scene or have no shape, and were skipped."
            ),
            None,
        ));
    }
    (!springs.is_empty()).then_some(project::VrmSpringBone {
        colliders,
        collider_groups,
        springs,
    })
}

/// Warnings for morph targets and extensions that import ignores. Skins are
/// imported by `skins::apply`, which warns for the ones it cannot represent.
fn skipped_features(
    document: &gltf::Document,
    supported: &[&str],
    warn: &mut Vec<project::ImportDiagnostic>,
) {
    let warning =
        |code: &str, message: String| project::ImportDiagnostic::warning(code, message, None);
    // Extensions whose skipped content already has its own warning.
    let covered = [
        "KHR_animation_pointer",
        "EXT_texture_webp",
        "KHR_texture_basisu",
    ];
    for name in document.extensions_used() {
        if !supported.contains(&name)
            && !covered.contains(&name)
            && !name.starts_with("KHR_materials_")
        {
            warn.push(warning(
                "gltf_extension_ignored",
                format!("Extension {name} was ignored."),
            ));
        }
    }
}

/// The glTF rules, except POSITION `min`/`max`, which many hand-written files
/// omit and import never reads. Without this an out-of-range index panics in
/// the `gltf` crate's accessors.
fn validate(document: &gltf::Document) -> Result<(), GltfError> {
    let json = document.as_json();
    // The crate's own POSITION check indexes accessors without a bounds check.
    for mesh in &json.meshes {
        for primitive in &mesh.primitives {
            if let Some(index) = primitive
                .attributes
                .get(&gltf::json::validation::Checked::Valid(
                    gltf::Semantic::Positions,
                ))
                && index.value() >= json.accessors.len()
            {
                return Err(GltfError::Parse(
                    "POSITION accessor index out of range".into(),
                ));
            }
        }
    }
    match gltf::Document::from_json(json.clone()) {
        Ok(_) => Ok(()),
        Err(gltf::Error::Validation(errors)) => {
            let errors = errors
                .into_iter()
                .filter(|(path, _)| {
                    let path = path.as_str();
                    // Extension lists are checked against what import supports.
                    !(path.ends_with(".min")
                        || path.ends_with(".max")
                        || path.starts_with("extensionsRequired")
                        || path.starts_with("extensionsUsed"))
                })
                .map(|(path, error)| format!("{}: {error}", path.as_str()))
                .collect::<Vec<_>>();
            if errors.is_empty() {
                Ok(())
            } else {
                Err(GltfError::Parse(errors.join("; ")))
            }
        }
        Err(error) => Err(GltfError::Parse(error.to_string())),
    }
}

fn make_asset(
    id: project::AssetId,
    location: String,
    media_type: &str,
    bytes: &[u8],
) -> project::Asset {
    use sha2::Digest;
    project::Asset {
        id,
        location,
        media_type: media_type.into(),
        sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
        size: bytes.len() as u64,
        origin: None,
        references: Vec::new(),
    }
}

#[doc(hidden)]
pub mod test_source {
    pub use crate::source::{Buffers, Images, load};
}
