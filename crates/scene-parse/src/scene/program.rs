//! The program entry: build preview geometry from an in-memory directive
//! program instead of scene text. The text path (`parse_scene_with_cache`)
//! funnels through here, so analysis uses one implementation.
use super::assets;
use super::declarations::{self, Declarations};
use super::geometry;
use super::measured;
use super::{GeometryCache, ParseOptions, PreviewGeometry};
use crate::document::Document;
use crate::error::{Diagnostic, SceneParseError};
use crate::params::Directive;
use protocol::geometry::FilmRecord;
use sha2::Digest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Source label the direct emitter stamps into synthetic directives.
pub const PREVIEW_PATH: &str = "preview://project";

/// An emitted scene: directives, their file sources (empty for synthetic
/// programs), and the origin table that pins each directive (by its 1-based
/// emit ordinal) to the project node that emitted it.
#[derive(Debug, Default)]
pub struct PreviewProgram {
    pub directives: Vec<Directive>,
    pub origins: BTreeMap<u32, protocol::EntityId>,
    pub sources: BTreeMap<PathBuf, protocol::package::Dependency>,
}

/// Analyze an emitted program directly. `entity_of` pins draws to their
/// project nodes and re-keys meshes by node identity; text parses pass
/// `None` and keep their historical behavior.
pub fn preview_from_program(
    program: PreviewProgram,
    entity_of: Option<&BTreeMap<u32, protocol::EntityId>>,
    root_dir: &Path,
    options: ParseOptions,
    cache: &mut GeometryCache,
) -> Result<PreviewGeometry, SceneParseError> {
    resolve_preview(program, entity_of, root_dir, options, cache)
        .map(ResolvedPreview::into_preview_geometry)
}

/// Prepare an emitted program in memory without publishing a package. The
/// supplied origin table binds project draws independently of source order.
pub fn resolve_preview(
    program: PreviewProgram,
    entity_of: Option<&BTreeMap<u32, protocol::EntityId>>,
    root_dir: &Path,
    options: ParseOptions,
    cache: &mut GeometryCache,
) -> Result<ResolvedPreview, SceneParseError> {
    let PreviewProgram {
        directives,
        origins: _,
        sources,
    } = program;
    analyze(
        Document {
            directives,
            sources,
        },
        entity_of,
        root_dir,
        &options,
        cache,
    )
}

/// Shared analysis for direct programs and text parses.
pub(super) fn analyze(
    document: Document,
    entity_of: Option<&BTreeMap<u32, protocol::EntityId>>,
    root_dir: &Path,
    options: &ParseOptions,
    cache: &mut GeometryCache,
) -> Result<ResolvedPreview, SceneParseError> {
    let Declarations {
        shapes,
        mut diagnostics,
        mut camera,
        instances,
        lights,
        textures,
        film_resolution,
        film_exposure,
        integrator,
        filter,
        mut film,
        color_spaces,
        named_materials,
    } = declarations::collect(document, entity_of)?;
    let geometry::GeometryOutput {
        mut manifest,
        mut blobs,
        scene_bounds,
        mesh_keys,
        object_bounds,
    } = geometry::build(
        shapes,
        &instances,
        root_dir,
        options,
        cache,
        &mut diagnostics,
        entity_of,
    )?;
    manifest.bounds = scene_bounds.clone();
    manifest.lights = lights;
    manifest.integrator = integrator;
    manifest.filter = filter;
    manifest.color_spaces = color_spaces;
    add_mix_children(&mut manifest.materials, &named_materials);
    measured::complete_records(&mut manifest.materials, root_dir, options, &mut diagnostics);
    let mut texture_blobs = BTreeMap::new();
    // Imagemap payloads ride along as package blobs next to the mesh ones;
    // texture-table growth stays bounded by the parse budget.
    manifest.textures = textures;
    for record in &manifest.textures {
        if record.implementation != "imagemap" {
            continue;
        }
        let Some(filename) = record
            .parameters
            .iter()
            .find(|p| p.matches("filename"))
            .and_then(|p| p.texts.first().cloned())
        else {
            diagnostics.push(match record.source.clone() {
                Some(source) => {
                    Diagnostic::warning("texture_failed", "imagemap without a filename")
                        .at(&source.path, source.line)
                }
                None => Diagnostic::warning("texture_failed", "imagemap without a filename"),
            });
            continue;
        };
        let name = format!("texture/{}/{}", record.value_type, record.name);
        let (records, source) = (&mut manifest.blobs, record.source.as_ref());
        let blobs = &mut texture_blobs;
        if let Err(error) = attach(name, &filename, source, root_dir, options, records, blobs) {
            diagnostics.push(unreadable("imagemap", &error, source));
        }
    }
    if options.normal_maps {
        let mut seen = std::collections::BTreeSet::new();
        for record in &manifest.materials {
            for (what, name) in material_files(record) {
                if !seen.insert(name.clone()) {
                    continue;
                }
                let (records, source) = (&mut manifest.blobs, record.source.as_ref());
                let (_, filename) = name.split_once('/').expect("made of two parts");
                let blobs = &mut texture_blobs;
                if let Err(error) = attach(
                    name.clone(),
                    filename,
                    source,
                    root_dir,
                    options,
                    records,
                    blobs,
                ) {
                    diagnostics.push(unreadable(what, &error, source));
                }
            }
        }
    }
    blobs.extend(texture_blobs);
    // Image-based lights ride along too, as `light/{index}` of `manifest.lights`:
    // `infinite` maps as radiance, `goniometric` and `projection` as their
    // control images.
    for (index, record) in manifest.lights.iter().enumerate() {
        let kind = record.implementation.to_ascii_lowercase();
        if !matches!(kind.as_str(), "infinite" | "goniometric" | "projection") {
            continue;
        }
        let Some(filename) = ["filename", "mapname"].iter().find_map(|name| {
            record
                .parameters
                .iter()
                .find(|p| p.matches(name))?
                .texts
                .first()
                .filter(|text| !text.is_empty())
                .cloned()
        }) else {
            continue;
        };
        let asset_sha = options.asset_sha256.get(&filename);
        let stored_sha = asset_sha.filter(|sha| options.stored_blobs.contains_key(*sha));
        let loaded = if stored_sha.is_some() {
            Ok(None)
        } else {
            read_referenced_asset(&filename, record.source.as_ref(), root_dir, options).map(Some)
        };
        match loaded {
            Ok(bytes) => {
                let name = format!("light/{index}");
                let size = stored_sha
                    .and_then(|sha| options.stored_blobs.get(sha).copied())
                    .unwrap_or_else(|| bytes.as_ref().unwrap().len() as u64);
                let sha256 = asset_sha.cloned().unwrap_or_else(|| {
                    format!("{:x}", sha2::Sha256::digest(bytes.as_ref().unwrap()))
                });
                manifest.blobs.insert(
                    name.clone(),
                    protocol::package::PackageFile {
                        size,
                        // As with imagemaps, an asset
                        // source takes the model's sha256.
                        sha256,
                    },
                );
                if let Some(bytes) = bytes {
                    blobs.insert(name, bytes);
                }
            }
            Err(error) => {
                let warning = Diagnostic::warning(
                    "light_image_failed",
                    format!("{kind} light map {filename} could not be read: {error}"),
                );
                diagnostics.push(match &record.source {
                    Some(source) => warning.at(&source.path, source.line),
                    None => warning,
                });
            }
        }
    }
    if let Some(record) = camera.as_mut() {
        record.film_resolution = film_resolution;
        // The film collects light for as long as the shutter stays open.
        let shutter_time = record.shutter[1] - record.shutter[0];
        record.film_exposure = if shutter_time > 0. && shutter_time != 1. {
            Some(film_exposure.unwrap_or(1.) * shutter_time)
        } else {
            film_exposure
        };
        if shutter_time > 0. && shutter_time != 1. {
            film.get_or_insert(FilmRecord {
                sensor: "cie1931".into(),
                white_balance: 0.,
                imaging_ratio: 1.,
                scale: 1.,
                max_component_value: None,
            })
            .imaging_ratio *= shutter_time;
        }
        // Navigation orbits about `up`. The parsed up is the camera's own
        // (tilted with the view); a world axis that gives the same zero-roll
        // pose is what the scene declared (LookAt's `0 0 1`), so use it.
        if let Some([eye, target, up]) = record.look_at {
            record.look_at = Some([eye, target, world_up(sub3(target, eye), up)]);
        }
        if let Some(bounds) = &scene_bounds {
            aim_camera(record, bounds);
        }
    }
    manifest.film = film;
    manifest.camera = camera;
    let (appearance_keys, structure_key) = preview_keys(&manifest);
    Ok(ResolvedPreview {
        manifest,
        blobs,
        diagnostics,
        mesh_keys,
        object_bounds,
        appearance_keys,
        structure_key,
    })
}

/// Choose a target on the camera's forward ray at the scene's depth.
/// This preserves the parsed pose while giving navigation/clipping a
/// useful distance even for matrix-only camera declarations. The
/// depth is that of the scene's center, not its size: a huge floor
/// must not push the pivot far past what the camera looks at.
pub fn aim_camera(record: &mut protocol::geometry::CameraRecord, bounds: &protocol::Bounds) {
    if let Some([eye, target, up]) = record.look_at {
        let forward = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
        let length = forward.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length > 0. && length.is_finite() {
            let forward = forward.map(|v| v / length);
            let center = bounds.center();
            let depth = (0..3)
                .map(|i| (center[i] - eye[i]) * forward[i])
                .sum::<f64>();
            // Behind or at the eye: fall back to the scene's size.
            let distance = if depth > bounds.half_diagonal() * 1e-3 {
                depth
            } else {
                bounds.half_diagonal()
            }
            .max(1e-3);
            record.look_at = Some([
                eye,
                [
                    eye[0] + forward[0] * distance,
                    eye[1] + forward[1] * distance,
                    eye[2] + forward[2] * distance,
                ],
                up,
            ]);
        }
    }
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The world axis (±X/±Y/±Z) nearest the camera's `up` when it yields the
/// same pose (no roll about `forward`); otherwise `up` unchanged.
fn world_up(forward: [f64; 3], up: [f64; 3]) -> [f64; 3] {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let length = |a: [f64; 3]| dot(a, a).sqrt();
    let (Some(axis), true) = (
        (0..3).max_by(|&a, &b| up[a].abs().total_cmp(&up[b].abs())),
        length(forward) > 0. && length(up) > 0.,
    ) else {
        return up;
    };
    let mut snapped = [0.; 3];
    snapped[axis] = up[axis].signum();
    // Same pose: the snapped axis lies in the plane of forward and up,
    // i.e. it has no component along the camera's right.
    let right = [
        forward[1] * up[2] - forward[2] * up[1],
        forward[2] * up[0] - forward[0] * up[2],
        forward[0] * up[1] - forward[1] * up[0],
    ];
    let along_forward = dot(snapped, forward) / length(forward);
    if dot(snapped, right).abs() <= 1e-9 * length(right) && along_forward.abs() < 1. - 1e-6 {
        snapped
    } else {
        up
    }
}

/// Append the named materials a `mix` or a traced glTF material refers to
/// (`"string materials"`),
/// recursively, so the preview can resolve them by name. Draws keep their
/// material ids: children only ever append.
fn add_mix_children(
    materials: &mut Vec<protocol::geometry::MaterialRecord>,
    named: &BTreeMap<String, protocol::geometry::MaterialRecord>,
) {
    let mut index = 0;
    while index < materials.len() {
        if matches!(
            materials[index].implementation.as_str(),
            "mix" | "add" | "gltf" | "mtoon"
        ) {
            let children = materials[index]
                .parameters
                .iter()
                .find(|parameter| parameter.matches("materials"))
                .map(|parameter| parameter.texts.clone())
                .unwrap_or_default();
            for child in children {
                let present = materials
                    .iter()
                    .any(|material| material.name.as_deref() == Some(child.as_str()));
                if let (false, Some(record)) = (present, named.get(&child)) {
                    materials.push(record.clone());
                }
            }
        }
        index += 1;
    }
}

/// Record the image `filename` as the blob `name`, with its bytes unless the
/// content store has them already.
fn attach(
    name: String,
    filename: &str,
    source: Option<&protocol::SourceLocation>,
    root_dir: &Path,
    options: &ParseOptions,
    records: &mut BTreeMap<String, protocol::package::PackageFile>,
    blobs: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SceneParseError> {
    // A source that is a project asset takes the model's sha256.
    let asset_sha = options.asset_sha256.get(filename);
    let stored = asset_sha.and_then(|sha| Some((sha, options.stored_blobs.get(sha)?)));
    let (sha256, size) = if let Some((sha, size)) = stored {
        (sha.clone(), *size)
    } else {
        let bytes = read_referenced_asset(filename, source, root_dir, options)?;
        let sha256 = asset_sha
            .cloned()
            .unwrap_or_else(|| format!("{:x}", sha2::Sha256::digest(&bytes)));
        let size = bytes.len() as u64;
        blobs.insert(name.clone(), bytes);
        (sha256, size)
    };
    records.insert(name, protocol::package::PackageFile { size, sha256 });
    Ok(())
}

/// The files path tracing wants with a material: what each is, and the blob
/// that carries it.
fn material_files(
    record: &protocol::geometry::MaterialRecord,
) -> impl Iterator<Item = (&'static str, String)> {
    let file = |name: &str| {
        let parameter = record.parameters.iter().find(|p| p.matches(name));
        let filename = parameter.and_then(|p| p.texts.first());
        filename.filter(|f| !f.is_empty())
    };
    let normal_map = file("normalmap").map(|f| ("normal map", format!("normalmap/{f}")));
    let measured = file("filename").filter(|_| record.implementation == "measured");
    let measured = measured.map(|f| ("measured BRDF", format!("measured/{f}")));
    normal_map.into_iter().chain(measured)
}

fn unreadable(
    what: &str,
    error: &SceneParseError,
    source: Option<&protocol::SourceLocation>,
) -> Diagnostic {
    let warning = Diagnostic::warning(
        "texture_failed",
        format!("{what} could not be read: {error}"),
    );
    match source {
        Some(source) => warning.at(&source.path, source.line),
        None => warning,
    }
}

/// A file a declaration names, next to that declaration or under the scene root.
fn read_referenced_asset(
    filename: &str,
    source: Option<&protocol::SourceLocation>,
    root_dir: &Path,
    options: &ParseOptions,
) -> Result<Vec<u8>, SceneParseError> {
    let path = resolve_referenced_asset(filename, source, root_dir)?;
    assets::read_asset_bytes(&path, options.max_asset_bytes)
}

pub(super) fn resolve_referenced_asset(
    filename: &str,
    source: Option<&protocol::SourceLocation>,
    root_dir: &Path,
) -> Result<PathBuf, SceneParseError> {
    let source_dir = Path::new(source.map(|s| s.path.as_str()).unwrap_or(""))
        .parent()
        .unwrap_or(Path::new("."));
    let candidates = if Path::new(filename).is_absolute() {
        vec![PathBuf::from(filename)]
    } else {
        vec![source_dir.join(filename), root_dir.join(filename)]
    };
    candidates
        .iter()
        .find(|c| c.is_file())
        .cloned()
        .ok_or_else(|| SceneParseError::unreadable(filename, "file is missing"))
}

/// Prepared preview data and the input keys used to compare resources across
/// project revisions. Package export uses the same prepared records.
#[derive(Clone, Debug, Default)]
pub struct ResolvedPreview {
    pub manifest: protocol::geometry::GeometryManifest,
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub diagnostics: Vec<Diagnostic>,
    /// Keys used by the tessellation cache, indexed by mesh identity.
    pub mesh_keys: BTreeMap<u64, String>,
    /// Bounds in the rebased object space of the vertex buffer.
    pub object_bounds: BTreeMap<u64, protocol::Bounds>,
    pub appearance_keys: BTreeMap<String, String>,
    pub structure_key: String,
}

impl ResolvedPreview {
    /// The stable preview mesh id for a project node's shape directive, when
    /// this preview actually contains that mesh. Mesh ids derive from the
    /// shape node's entity id, so unrelated node edits keep them stable.
    pub fn mesh_id_for_entity(&self, entity: &protocol::EntityId) -> Option<u64> {
        let mesh_id = super::geometry::stable_mesh_id(entity);
        self.manifest
            .meshes
            .iter()
            .any(|mesh| mesh.mesh_id == mesh_id)
            .then_some(mesh_id)
    }

    pub fn into_preview_geometry(self) -> PreviewGeometry {
        PreviewGeometry {
            manifest: self.manifest,
            blobs: self.blobs,
            diagnostics: self.diagnostics,
        }
    }
}

fn resolved_key<T: serde::Serialize>(value: &T) -> String {
    let json = serde_json::to_vec(value).expect("preview key values are JSON serializable");
    format!("{:x}", sha2::Sha256::digest(json))
}

/// The `appearance_keys` and `structure_key` of a manifest.
pub fn preview_keys(
    manifest: &protocol::geometry::GeometryManifest,
) -> (BTreeMap<String, String>, String) {
    let structure = manifest
        .draws
        .iter()
        .map(|draw| (draw_identity(draw), draw.reverse_orientation))
        .collect::<Vec<_>>();
    (appearance_keys(manifest), resolved_key(&structure))
}

fn draw_identity(
    draw: &protocol::geometry::DrawRecord,
) -> (Option<&protocol::EntityId>, u64, Option<u32>) {
    let entity = draw.instance_use_id.as_ref().or(draw.entity_id.as_ref());
    // Text scenes have no project entity table. Project draws use the
    // placement node together with the mesh identity of the defining shape.
    (
        entity,
        draw.mesh_id,
        entity.is_none().then_some(draw.pick_id),
    )
}

fn appearance_keys(manifest: &protocol::geometry::GeometryManifest) -> BTreeMap<String, String> {
    let mut keys = BTreeMap::new();
    let blob = |key: &str| manifest.blobs.get(key).map(|record| record.sha256.as_str());
    let material_keys: Vec<_> = manifest
        .materials
        .iter()
        .map(|record| {
            let files: Vec<_> = material_files(record)
                .map(|(_, name)| blob(&name))
                .collect();
            resolved_key(&(
                &record.resource_id,
                &record.name,
                &record.implementation,
                &record.parameters,
                files,
            ))
        })
        .collect();
    // Table order participates in renderer lookup and budget decisions.
    keys.insert("materials".into(), resolved_key(&material_keys));
    let textures: Vec<_> = manifest
        .textures
        .iter()
        .map(|record| {
            let name = format!("texture/{}/{}", record.value_type, record.name);
            (
                &record.name,
                &record.value_type,
                &record.implementation,
                &record.parameters,
                &record.world_from_texture,
                blob(&name),
            )
        })
        .collect();
    keys.insert("textures".into(), resolved_key(&textures));
    let lights: Vec<_> = manifest
        .lights
        .iter()
        .enumerate()
        .map(|(index, record)| {
            (
                &record.entity_id,
                &record.implementation,
                &record.parameters,
                blob(&format!("light/{index}")),
            )
        })
        .collect();
    keys.insert("lights".into(), resolved_key(&lights));
    let draws: Vec<_> = manifest
        .draws
        .iter()
        .map(|draw| {
            let material = draw
                .material_id
                .and_then(|id| material_keys.get(id as usize));
            let area = draw
                .area_light
                .as_ref()
                .map(|area| (&area.implementation, &area.parameters));
            (
                draw_identity(draw),
                material,
                draw.interface,
                area,
                &draw.emitter_shape,
                &draw.alpha,
            )
        })
        .collect();
    keys.insert("draws".into(), resolved_key(&draws));
    keys
}
