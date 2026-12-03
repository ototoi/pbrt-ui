mod animations;
mod axis;
mod materials;
mod meshes;
mod nodes;
mod source;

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
    let gltf = parse(&bytes, &mut diagnostics)?;
    let supported = [
        "KHR_lights_punctual",
        "KHR_texture_transform",
        "KHR_materials_emissive_strength",
        "KHR_mesh_quantization",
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
        let parameters =
            materials::material_parameters(&material, &image_assets, &mut diagnostics)?;
        project::gltf_material::validate(&parameters)?;
        document.resources.insert(
            id,
            project::Resource {
                id,
                label: project::layout::sanitize(label, "Material"),
                location,
                edition: project::Revision::initial(),
                kind: project::ResourceKind::Material,
                texture_value_type: None,
                implementation: project::gltf_material::IMPLEMENTATION.into(),
                parameters,
                definition_scope: None,
                declared_in: None,
                origin: None,
            },
        );
        material_ids.insert(material.index().unwrap_or(usize::MAX), id);
    }
    let mut mesh_assets = std::collections::BTreeMap::new();
    for gltf_mesh in gltf.document.meshes() {
        for primitive in gltf_mesh.primitives() {
            if let Some(value) = meshes::primitive_mesh(&primitive, &buffers, &mut diagnostics) {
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
        let (roots, mut nodes, node_map) = if let Some(scene) = scene {
            let mut roots = Vec::new();
            let mut nodes = std::collections::BTreeMap::new();
            let mut node_map = std::collections::BTreeMap::new();
            for root in scene.nodes() {
                if let Some(id) = nodes::build_node(
                    &gltf.document,
                    root.index(),
                    &mesh_assets,
                    &material_ids,
                    &mut diagnostics,
                    &mut nodes,
                    &mut node_map,
                ) {
                    roots.push(id);
                }
            }
            (roots, nodes, node_map)
        } else {
            nodes::build_nodes(
                &gltf.document,
                &mesh_assets,
                &material_ids,
                &mut diagnostics,
            )
        };
        imported_nodes.extend(node_map.keys().copied());
        for (source, id) in &node_map {
            if let (Some(node), Some(name)) = (nodes.get_mut(id), names.get(source)) {
                node.label = name.clone();
            }
        }
        let label = if scene_index == 0 {
            title.clone()
        } else {
            format!("{title}_{scene_index}")
        };
        let axis = options.target.map(axis_conversion);
        let (mut resource, mut root) =
            nodes::object_definition(label.clone(), roots, &mut nodes, axis);
        root.animator = Some(project::Animator {
            binding: title.clone(),
        });
        resource.location = namer.take(&title, &label, "object");
        document.definition_nodes.extend(nodes);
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
fn parse(bytes: &[u8], warn: &mut Vec<project::ImportDiagnostic>) -> Result<gltf::Gltf, GltfError> {
    let parse_error = |e: &dyn std::fmt::Display| GltfError::Parse(e.to_string());
    let (json, blob) = if bytes.starts_with(b"glTF") {
        let glb = gltf::Glb::from_slice(bytes).map_err(|e| parse_error(&e))?;
        (glb.json.into_owned(), glb.bin.map(|bin| bin.into_owned()))
    } else {
        (bytes.to_vec(), None)
    };
    let mut value: serde_json::Value =
        serde_json::from_slice(&json).map_err(|e| parse_error(&e))?;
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
    Ok(gltf::Gltf {
        document: gltf::Document::from_json_without_validation(root),
        blob,
    })
}

/// Warnings for skins, morph targets and extensions that import ignores.
fn skipped_features(
    document: &gltf::Document,
    supported: &[&str],
    warn: &mut Vec<project::ImportDiagnostic>,
) {
    let warning =
        |code: &str, message: String| project::ImportDiagnostic::warning(code, message, None);
    if document.skins().len() > 0 || document.nodes().any(|node| node.skin().is_some()) {
        warn.push(warning(
            "gltf_skin_skipped",
            "Skins were skipped; meshes keep their bind pose.".into(),
        ));
    }
    if document
        .meshes()
        .flat_map(|mesh| mesh.primitives())
        .any(|primitive| primitive.morph_targets().len() > 0)
    {
        warn.push(warning(
            "gltf_morph_skipped",
            "Morph targets were skipped.".into(),
        ));
    }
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
