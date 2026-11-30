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
    let gltf = gltf::Gltf::from_slice_without_validation(&bytes)
        .map_err(|e| GltfError::Parse(e.to_string()))?;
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
    let mut diagnostics = Vec::new();
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let (buffers, images) = source::load(&gltf.document, gltf.blob, base, &mut diagnostics)?;
    let title = project::layout::sanitize(
        source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Model"),
        "Model",
    );
    let mut document = project::ProjectDocument::new_empty(title.clone());
    document.folders.extend([
        title.clone(),
        format!("{title}/Meshes"),
        format!("{title}/Materials"),
        format!("{title}/Textures"),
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
    for material in gltf.document.materials() {
        let id = project::ResourceId::new();
        let label = material.name().unwrap_or("Material");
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
        let path = staging_base.join(format!("gltf-stage-{id}"));
        std::fs::write(&path, data)?;
        let asset = document.assets.get(id).unwrap();
        leases.push(staging.stage_file_cancellable(asset, &path, &cancelled)?);
        std::fs::remove_file(path)?;
    }
    let scenes = gltf.document.scenes().collect::<Vec<_>>();
    let scene_roots = if scenes.is_empty() {
        vec![None]
    } else {
        scenes.iter().map(|s| Some(s.clone())).collect()
    };
    for (scene_index, scene) in scene_roots.into_iter().enumerate() {
        if cancelled() {
            return Err(GltfError::Cancelled);
        }
        let (roots, mut nodes) = if let Some(scene) = scene {
            let mut roots = Vec::new();
            let mut node_map = std::collections::BTreeMap::new();
            for root in scene.nodes() {
                if let Some(id) = nodes::build_node(
                    &gltf.document,
                    root.index(),
                    &buffers,
                    &mesh_assets,
                    &material_ids,
                    &mut diagnostics,
                    &mut node_map,
                ) {
                    roots.push(id);
                }
            }
            (roots, node_map)
        } else {
            nodes::build_nodes(
                &gltf.document,
                &buffers,
                &mesh_assets,
                &material_ids,
                &mut diagnostics,
            )
        };
        let label = if scene_index == 0 {
            title.clone()
        } else {
            format!("{title}_{scene_index}")
        };
        let axis = options.target.map(axis_conversion);
        let (mut resource, root) = nodes::object_definition(label.clone(), roots, &mut nodes, axis);
        resource.location = namer.take(&title, &label, "object");
        document.definition_nodes.extend(nodes);
        document.definition_nodes.insert(root.id, root.clone());
        document.resources.insert(resource.id, resource);
    }
    let prepared = project::PreparedImport::new(document, leases)?;
    Ok(GltfImport {
        prepared,
        diagnostics,
    })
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
    }
}

#[doc(hidden)]
pub mod test_source {
    pub use crate::source::{Buffers, Images, load};
}
