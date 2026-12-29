use crate::Result;
use crate::emit::{Emitter, TextSink};
use crate::*;
use project::*;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
};

/// The start/end poses for one sequence frame. `end` is absent for GPU
/// (start-only) output and for a sample at the timeline's end.
#[derive(Clone, Debug)]
pub struct FramePoses {
    pub start: project::ExportFrame,
    pub end: Option<project::ExportFrame>,
    /// World matrix of every scene node at the start sample. Empty means
    /// the export uses the evaluated base pose.
    pub world_from_node: BTreeMap<NodeId, project::math::Mat4>,
    pub morph_weights: BTreeMap<NodeId, Vec<f32>>,
    pub expression_weights: BTreeMap<NodeId, BTreeMap<String, f32>>,
}

/// A self-contained sequence input directory: assets are staged once, then
/// each frame's PBRT text is written with the same snapshot and pose data.
#[derive(Clone)]
pub struct SequenceExport<'a> {
    snapshot: ProjectSnapshot,
    job_dir: PathBuf,
    assets: BTreeMap<AssetId, String>,
    channels: BTreeMap<(AssetId, String), String>,
    spectra: BTreeMap<ResourceId, String>,
    names: BTreeMap<ResourceId, String>,
    mirrored_materials: BTreeSet<ResourceId>,
    mesh_uv: BTreeMap<AssetId, crate::mesh_uv::Orientation>,
    source_paths: BTreeMap<AssetId, PathBuf>,
    evaluated: EvaluatedScene,
    cancelled: std::sync::Arc<dyn Fn() -> bool + Send + Sync + 'a>,
}

impl<'a> SequenceExport<'a> {
    /// Stage assets, channels and spectra once into `job_dir`. The returned
    /// writer owns the snapshot and staged paths, so frames can be written
    /// later without the project store.
    pub fn prepare(
        snapshot: &ProjectSnapshot,
        store: &ProjectStore,
        job_dir: &Path,
        cancelled: impl Fn() -> bool + Send + Sync + 'a,
    ) -> Result<Self> {
        check(&cancelled)?;
        let document = snapshot.document();
        let view = snapshot.scene_view()?;
        let evaluated = evaluate(&view)?;
        crate::schema::exportable(document)?;
        crate::schema::missing_required_resources(document)?;
        let normal_maps = normal_map_plan(snapshot, store, &evaluated, &cancelled)?;
        fs::create_dir_all(job_dir)?;
        let assets = stage_snapshot_assets(snapshot, store, job_dir, &cancelled)?;
        // The writer reads inline-mesh sources and array payloads after the
        // store is gone. Point those reads at stable copies in the job dir:
        // staged assets for ordinary files, and a private copy of the source
        // `.mesh` for the tangent/split-UV inline path.
        let mut source_paths = BTreeMap::new();
        let sources_dir = job_dir.join(".sources");
        for (id, asset) in &document.assets {
            if asset.media_type == mesh::MEDIA_TYPE {
                if let Ok(source) = snapshot.asset_path(store, *id) {
                    fs::create_dir_all(&sources_dir)?;
                    let copy = sources_dir.join(format!("{id}.mesh"));
                    fs::copy(source, &copy)?;
                    source_paths.insert(*id, copy);
                }
            } else if let Some(staged) = assets.get(id) {
                source_paths.insert(*id, job_dir.join(staged));
            }
        }
        let channels = stage_channels(snapshot, store, job_dir, &cancelled, &normal_maps.assets)?;
        let spectra = stage_spectrum_files(snapshot, store, job_dir, &cancelled)?;
        let names = crate::emit::resource_names(document);
        project::sync_path(job_dir.join("assets"))?;
        Ok(Self {
            snapshot: snapshot.clone(),
            job_dir: job_dir.to_path_buf(),
            assets,
            channels,
            spectra,
            names,
            mirrored_materials: normal_maps.materials,
            mesh_uv: normal_maps.meshes,
            source_paths,
            evaluated,
            cancelled: std::sync::Arc::new(cancelled),
        })
    }

    /// Write `frame_NNNNNN.pbrt` for one pose pair and return its path.
    pub fn write_frame(&self, index: u64, poses: &FramePoses) -> Result<PathBuf> {
        self.check_cancelled()?;
        let overrides = self.overrides(poses);
        let cancelled = || (self.cancelled)();
        let view = self.snapshot.scene_view()?;
        let prefix = format!("frame_{index:06}_");
        let deformed_meshes = write_deformed_meshes(
            DeformOutput {
                view: &view,
                evaluated: &self.evaluated,
                mesh_uv: &self.mesh_uv,
                directory: &self.job_dir,
                prefix: &prefix,
                active: Some(&poses.start.active),
            },
            Some(&poses.world_from_node),
            Some(&poses.morph_weights),
            Some(&poses.expression_weights),
            |asset| {
                self.source_paths
                    .get(&asset)
                    .cloned()
                    .ok_or_else(|| invalid("missing sequence mesh source"))
            },
            &cancelled,
        )?;
        let path = self.job_dir.join(format!("frame_{index:06}.pbrt"));
        let mut node_sources = BTreeMap::new();
        let file = LineWriter {
            inner: BufWriter::new(File::create(&path)?),
            line: 1,
        };
        {
            let emitter = Emitter {
                preview: false,
                traced: false,
                dialect: crate::Dialect::PbrtR4,
                snapshot: Some(&self.snapshot),
                view,
                evaluated: &self.evaluated,
                store: None,
                assets: &self.assets,
                channels: &self.channels,
                mirrored_materials: &self.mirrored_materials,
                mesh_uv: &self.mesh_uv,
                names: &self.names,
                spectra: &self.spectra,
                cancelled: &cancelled,
                sequence: Some(&overrides),
                asset_paths: Some(&self.source_paths),
                deformed_meshes: &deformed_meshes,
                shared: Default::default(),
                defining: Default::default(),
            };
            let mut sink = TextSink::new(file, &mut node_sources);
            emitter.whole_scene(&mut sink)?;
            let mut file = sink.file;
            file.flush()?;
            file.inner.get_ref().sync_all()?;
        }
        self.check_cancelled()?;
        Ok(path)
    }

    fn check_cancelled(&self) -> Result<()> {
        if (self.cancelled)() {
            Err(project::ProjectError::Cancelled.into())
        } else {
            Ok(())
        }
    }

    fn overrides(&self, poses: &FramePoses) -> crate::emit::SequenceOverrides {
        let Ok(view) = self.snapshot.scene_view() else {
            return crate::emit::SequenceOverrides::default();
        };
        sequence_overrides(&view, &self.evaluated, poses)
    }
}

/// Build the per-frame overrides shared by sequence and ordinary export.
fn sequence_overrides(
    view: &SceneView<'_>,
    evaluated: &EvaluatedScene,
    poses: &FramePoses,
) -> crate::emit::SequenceOverrides {
    let mut overrides = crate::emit::SequenceOverrides::default();
    for target in &poses.start.targets {
        // An isolated transform moves the target alone, not its siblings.
        let moved = if target.isolate_local {
            target.node
        } else {
            target.scope
        };
        let area_light = scope_has_area_light(view, evaluated, moved);
        let end = if area_light {
            // PBRT v4 area lights take the frame-start pose only, and
            // must not be wrapped in ActiveTransform selectors.
            Some(target.local)
        } else {
            poses.end.as_ref().and_then(|end| {
                end.targets
                    .iter()
                    .find(|candidate| candidate.node == target.node)
                    .map(|candidate| candidate.local)
            })
        };
        let replacement = crate::emit::SequenceTransform {
            start: target.local,
            end,
        };
        if let Some(first) = target.transform_ids.first().copied() {
            overrides
                .transforms
                .entry(first)
                .or_default()
                .push(replacement);
            overrides
                .skip_transforms
                .extend(target.transform_ids.iter().skip(1).copied());
        } else if target.isolate_local {
            overrides
                .scoped_injections
                .entry(target.node)
                .or_default()
                .push(replacement);
        } else {
            overrides
                .injections
                .entry(target.node)
                .or_default()
                .push(replacement);
        }
    }
    // A motion-blurred frame shows what is active at its start.
    overrides.active.clone_from(&poses.start.active);
    if let Some(node) = view.scene.render_camera {
        overrides.camera = Some(crate::emit::SequenceCamera {
            node,
            start: poses.start.camera_to_world,
            end: poses.end.as_ref().map(|end| end.camera_to_world),
            fov_degrees: poses.start.fov_degrees,
        });
    }
    overrides
}

struct DeformOutput<'a, 'b> {
    view: &'a SceneView<'b>,
    evaluated: &'a EvaluatedScene,
    mesh_uv: &'a BTreeMap<AssetId, crate::mesh_uv::Orientation>,
    directory: &'a Path,
    prefix: &'a str,
    /// Keyed active flags of the frame start, as the emitter reads them.
    active: Option<&'a BTreeMap<NodeId, bool>>,
}

#[derive(Clone, Copy)]
struct SkinPose<'a> {
    shape_world: project::math::Mat4,
    joint_world: &'a BTreeMap<NodeId, project::math::Mat4>,
}

/// Whether a skinned shape exports one deformed PLY per UV handedness
/// group. This mirrors the emitter's non-deformed split condition for the
/// same shape.
fn split_deformed_uv(
    view: &SceneView<'_>,
    evaluated: &EvaluatedScene,
    id: NodeId,
    node: &Node,
    mesh_uv: &BTreeMap<AssetId, crate::mesh_uv::Orientation>,
) -> bool {
    let NodeKind::Entity {
        entity: EntityKind::Shape,
        implementation,
        parameters,
        ..
    } = &node.data
    else {
        return false;
    };
    if implementation != "plymesh" {
        return false;
    }
    let normal_mapped = match evaluated.nodes.get(&id).map(|state| &state.material) {
        Some(MaterialBinding::Resource(material)) => {
            view.resource(*material).is_some_and(|resource| {
                resource.kind == ResourceKind::Material
                    && project::gltf_material::is_gltf_like(&resource.implementation)
                    && resource.parameters.iter().any(|parameter| {
                        parameter.name == project::gltf_material::NORMAL_MAP
                            && matches!(
                                &parameter.values,
                                ParameterValues::Assets(ids) if !ids.is_empty()
                            )
                    })
            })
        }
        _ => false,
    };
    normal_mapped
        && crate::mesh_uv::filename_asset(parameters)
            .and_then(|asset| mesh_uv.get(&asset))
            .is_some_and(|orientation| matches!(orientation, crate::mesh_uv::Orientation::Mixed))
        && !crate::mesh_uv::needs_ply_displacement(parameters)
}

/// Write one non-asset PLY per skinned shape, or one per UV handedness
/// group for a mixed-UV normal-mapped shape. Scene shapes use the frame's
/// world matrices when supplied; object-definition shapes use their local
/// evaluated pose, which is invariant under the instance transform.
fn write_deformed_meshes(
    output: DeformOutput<'_, '_>,
    frame_world: Option<&BTreeMap<NodeId, project::math::Mat4>>,
    frame_morph_weights: Option<&BTreeMap<NodeId, Vec<f32>>>,
    frame_expression_weights: Option<&BTreeMap<NodeId, BTreeMap<String, f32>>>,
    source_path: impl Fn(AssetId) -> Result<PathBuf>,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeMap<NodeId, crate::emit::DeformedMesh>> {
    let base_world = project::world_matrices_from_evaluated(output.view, output.evaluated);
    let frame_world = frame_world.filter(|world| !world.is_empty());
    let mut deformed = BTreeMap::new();
    for (id, node) in &output.view.scene.nodes {
        let keyed = output.active.and_then(|active| active.get(id).copied());
        if !keyed.unwrap_or(node.active) {
            continue;
        }
        let Some((shape_world, joint_world)) = frame_world
            .and_then(|world| world.get(id).map(|shape| (shape, world)))
            .or_else(|| base_world.get(id).map(|shape| (shape, &base_world)))
        else {
            continue;
        };
        if let Some(mesh) = write_deformed_mesh(
            &output,
            *id,
            node,
            node.skin.as_ref(),
            SkinPose {
                shape_world: *shape_world,
                joint_world,
            },
            frame_morph_weights,
            frame_expression_weights,
            &source_path,
            cancelled,
        )? {
            deformed.insert(*id, mesh);
        }
    }
    for (id, node) in &output.view.document.definition_nodes {
        if !node.active {
            continue;
        }
        let Some(shape_world) = base_world.get(id) else {
            continue;
        };
        if let Some(mesh) = write_deformed_mesh(
            &output,
            *id,
            node,
            node.skin.as_ref(),
            SkinPose {
                shape_world: *shape_world,
                joint_world: &base_world,
            },
            frame_morph_weights,
            frame_expression_weights,
            &source_path,
            cancelled,
        )? {
            deformed.insert(*id, mesh);
        }
    }
    Ok(deformed)
}

fn write_deformed_mesh(
    output: &DeformOutput<'_, '_>,
    id: NodeId,
    node: &Node,
    skin: Option<&Skin>,
    pose: SkinPose<'_>,
    frame_morph_weights: Option<&BTreeMap<NodeId, Vec<f32>>>,
    frame_expression_weights: Option<&BTreeMap<NodeId, BTreeMap<String, f32>>>,
    source_path: &impl Fn(AssetId) -> Result<PathBuf>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<crate::emit::DeformedMesh>> {
    let NodeKind::Entity { parameters, .. } = &node.data else {
        return Ok(None);
    };
    let Some(asset_id) = crate::mesh_uv::filename_asset(parameters) else {
        return Ok(None);
    };
    let Some(asset) = output.view.document.assets.get(&asset_id) else {
        return Err(invalid("skinned shape references a missing mesh asset"));
    };
    if asset.media_type != mesh::MEDIA_TYPE {
        return Ok(None);
    }
    let vrms = output
        .view
        .scene
        .nodes
        .values()
        .chain(output.view.document.definition_nodes.values())
        .filter_map(|node| node.vrm.as_ref().map(|vrm| (node.id, vrm)))
        .collect::<Vec<_>>();
    // Read the mesh only for shapes a skin, a weight or an expression can move.
    let bound = vrms.iter().any(|(_, vrm)| {
        vrm.expressions
            .values()
            .any(|expression| expression.binds.iter().any(|bind| bind.node == id))
    });
    let weighted = node
        .morph_weights
        .as_ref()
        .is_some_and(|weights| weights.iter().any(|weight| *weight != 0.0));
    let animated = frame_morph_weights.is_some_and(|weights| weights.contains_key(&id));
    if skin.is_none() && !bound && !weighted && !animated {
        return Ok(None);
    }
    check(cancelled)?;
    let source_path = source_path(asset_id)?;
    let source = crate::mesh_uv::read_verified(asset, &source_path)?;
    let weights = project::effective_morph_weights(
        id,
        node.morph_weights.as_deref(),
        source.morph_targets.len(),
        &vrms,
        frame_morph_weights.and_then(|weights| weights.get(&id).map(Vec::as_slice)),
        frame_expression_weights,
    );
    let has_morph = weights.iter().any(|weight| *weight != 0.0);
    if !has_morph && skin.is_none() {
        return Ok(None);
    }
    let morphed = if has_morph {
        project::apply_morph(&source, &weights)
    } else {
        source.clone()
    };
    if split_deformed_uv(output.view, output.evaluated, id, node, output.mesh_uv) {
        let standard = write_deformed_group(output, id, &morphed, skin, pose, false, cancelled)?;
        let mirrored = write_deformed_group(output, id, &morphed, skin, pose, true, cancelled)?;
        Ok(Some(crate::emit::DeformedMesh::Split {
            standard,
            mirrored,
        }))
    } else {
        let deformed = if let Some(skin) = skin {
            project::linear_blend_skinning(&morphed, skin, pose.shape_world, pose.joint_world).mesh
        } else {
            morphed
        };
        let name = format!("{}skin_{id}.ply", output.prefix);
        write_deformed_ply(output, &name, &deformed)?;
        Ok(Some(crate::emit::DeformedMesh::Whole(name)))
    }
}

fn write_deformed_group(
    output: &DeformOutput<'_, '_>,
    id: NodeId,
    source: &mesh::Mesh,
    skin: Option<&Skin>,
    pose: SkinPose<'_>,
    mirrored: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<String> {
    check(cancelled)?;
    let partition = crate::mesh_uv::partition(source, mirrored);
    let deformed = match skin {
        Some(skin) => {
            project::linear_blend_skinning(&partition, skin, pose.shape_world, pose.joint_world)
                .mesh
        }
        None => partition,
    };
    let group = if mirrored { "mirrored" } else { "standard" };
    let name = format!("{}skin_{id}_{group}.ply", output.prefix);
    write_deformed_ply(output, &name, &deformed)?;
    Ok(name)
}

fn write_deformed_ply(output: &DeformOutput<'_, '_>, name: &str, mesh: &mesh::Mesh) -> Result<()> {
    let mut writer = BufWriter::new(File::create(output.directory.join(name))?);
    mesh::to_ply(mesh, &mut writer).map_err(|error| invalid(error.to_string()))?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

/// Whether the target's output scope contains an area light, directly or
/// through an Object Instance's referenced definition. Such scopes are
/// written at the frame-start pose only (PBRT v4 animated area lights are
/// not supported).
fn scope_has_area_light(view: &SceneView<'_>, evaluated: &EvaluatedScene, scope: NodeId) -> bool {
    let mut stack = vec![scope];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        // Inactive nodes count too: a keyed-on emitter must not move
        // within the shutter, and an off one is not written anyway.
        let Some(node) = view.node(id) else {
            continue;
        };
        match &node.data {
            NodeKind::Entity {
                entity: EntityKind::AreaLight,
                ..
            } => return true,
            NodeKind::Entity {
                entity: EntityKind::Shape,
                ..
            } => {
                let state = evaluated.nodes.get(&id);
                if state.is_some_and(|state| state.area_light.is_some()) {
                    return true;
                }
                if !view.document.definition_nodes.contains_key(&id)
                    && let Some(state) = state
                    && let MaterialBinding::Resource(material) = &state.material
                    && let Some(resource) = view.resource(*material)
                    && resource.kind == ResourceKind::Material
                    && project::gltf_material::is_gltf_like(&resource.implementation)
                    && crate::gltf_export::emissive(resource).is_some()
                {
                    return true;
                }
            }
            NodeKind::Scope { children, .. } => stack.extend(children.iter().copied()),
            NodeKind::Instance { definition } => {
                if let Some(root) = view
                    .resource(*definition)
                    .and_then(|resource| resource.definition_scope)
                {
                    stack.push(root);
                }
            }
            _ => {}
        }
    }
    false
}

/// Generate a fixed input bundle. Inputs never refer back to imported sources.
/// Film output is redirected to render.exr; original declarations stay in the project.
pub fn export_project(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    destination: &Path,
    frame: Option<&FramePoses>,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    export_project_as(
        snapshot,
        store,
        destination,
        frame,
        crate::Dialect::PbrtR4,
        cancelled,
    )
}

/// `export_project` for a chosen renderer's dialect.
pub fn export_project_as(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    destination: &Path,
    frame: Option<&FramePoses>,
    dialect: crate::Dialect,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    check(&cancelled)?;
    let document = snapshot.document();
    let view = snapshot.scene_view()?;
    let evaluated = evaluate(&view)?;
    let overrides = frame.map(|poses| sequence_overrides(&view, &evaluated, poses));
    crate::schema::exportable(document)?;
    crate::schema::missing_required_resources(document)?;
    let normal_maps = normal_map_plan(snapshot, store, &evaluated, &cancelled)?;
    let names = crate::emit::resource_names(document);
    let destination = crate::import::absolute_destination(destination)?;
    let temporary = tempfile::tempdir_in(destination.parent().unwrap())?;
    let staged = temporary.path().join("bundle");
    fs::create_dir(&staged)?;
    let assets = stage_snapshot_assets(snapshot, store, &staged, &cancelled)?;
    let channels = stage_channels(snapshot, store, &staged, &cancelled, &normal_maps.assets)?;
    let spectra = stage_spectrum_files(snapshot, store, &staged, &cancelled)?;
    let deformed_meshes = write_deformed_meshes(
        DeformOutput {
            view: &view,
            evaluated: &evaluated,
            mesh_uv: &normal_maps.meshes,
            directory: &staged,
            prefix: "",
            active: frame.map(|poses| &poses.start.active),
        },
        frame.map(|poses| &poses.world_from_node),
        frame.map(|poses| &poses.morph_weights),
        frame.map(|poses| &poses.expression_weights),
        |asset| Ok(snapshot.asset_path(store, asset)?),
        &cancelled,
    )?;
    // Hash while writing: scene.pbrt stays write-only and the previous
    // full re-read of the finished bundle drops out of the export path.
    let mut hash = Sha256::new();
    let mut node_sources = BTreeMap::new();
    // Every handle into the bundle closes before `publish` renames it:
    // Windows refuses to rename a directory with open files.
    {
        let mut file = LineWriter {
            inner: HashingWriter {
                inner: BufWriter::new(File::create(staged.join("scene.pbrt"))?),
                hash: &mut hash,
            },
            line: 1,
        };
        {
            let emitter = Emitter {
                preview: false,
                traced: false,
                dialect,
                snapshot: Some(snapshot),
                view,
                store: Some(store),
                assets: &assets,
                channels: &channels,
                mirrored_materials: &normal_maps.materials,
                mesh_uv: &normal_maps.meshes,
                names: &names,
                spectra: &spectra,
                cancelled: &cancelled,
                evaluated: &evaluated,
                sequence: overrides.as_ref(),
                asset_paths: None,
                deformed_meshes: &deformed_meshes,
                shared: Default::default(),
                defining: Default::default(),
            };
            let mut sink = TextSink::new(file, &mut node_sources);
            emitter.whole_scene(&mut sink)?;
            file = sink.file;
        }
        file.flush()?;
        file.inner.inner.get_ref().sync_all()?;
    }
    let manifest = serde_json::json!({
        "format": "pbrt-ui-render-input", "format_version": 1,
        "project_id": document.id, "project_revision": snapshot.revision(),
        "exporter_version": env!("CARGO_PKG_VERSION"), "dialect": dialect.as_str(), "renderer_semantic_target": crate::R4_SEMANTIC_TARGET,
        "scene_sha256": format!("{:x}", hash.finalize()),
        // An unused asset whose file is gone was not staged.
        "assets": document.assets.iter().filter_map(|(id,a)| Some(serde_json::json!({"id":id,"path":assets.get(id)?,"object":a.object()}))).collect::<Vec<_>>(),
        "film_output": "render.exr",
        "node_sources": node_sources
    });
    {
        let mut manifest_file = File::create(staged.join("export.json"))?;
        serde_json::to_writer_pretty(&mut manifest_file, &manifest).map_err(ProjectError::from)?;
        manifest_file.sync_all()?;
    }
    project::sync_path(staged.join("assets"))?;
    project::sync_path(&staged)?;
    check(&cancelled)?;
    publish(&staged, &destination)?;
    Ok(destination.join("scene.pbrt"))
}
/// Record directive line numbers without changing the exported PBRT bytes.
/// Write-through SHA-256: the scene digest is computed on the same write
/// path that serializes the text, so nothing is read back.
struct HashingWriter<'a, W> {
    inner: W,
    hash: &'a mut Sha256,
}
impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.hash.update(&bytes[..count]);
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
pub(crate) struct LineWriter<W> {
    inner: W,
    pub(crate) line: u64,
}
impl<W: Write> Write for LineWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.line += bytes[..count].iter().filter(|b| **b == b'\n').count() as u64;
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Stage every project asset into `staged/assets` and return the name table
/// (`AssetId` → bundle-relative path). Shared by the text export and the
/// direct-preview program so PLY references resolve identically.
pub fn stage_assets(
    document: &ProjectDocument,
    store: &ProjectStore,
    staged: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeMap<AssetId, String>> {
    stage_assets_resolved(document, store, staged, cancelled, |id| {
        store.asset_path(id)
    })
}

/// Snapshot-aware staging also resolves bytes restored from Undo history.
pub fn stage_snapshot_assets(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    staged: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeMap<AssetId, String>> {
    stage_assets_resolved(snapshot.document(), store, staged, cancelled, |id| {
        snapshot.asset_path(store, id)
    })
}

/// Resolve every asset to its real file in the project store (design
/// instead of staging a verified copy: no read, no sha256, no
/// fsync. The result is keyed like [`stage_snapshot_assets`]'s table but
/// the values are the store (or Undo payload lease) paths themselves, so
/// the program's directives reference the source files directly and
/// `snapshot.asset_path`'s verification stays where it is — the cache
/// miss that reads a PLY checks the model's sha256 on the way in.
pub fn asset_store_paths(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
) -> Result<BTreeMap<AssetId, String>> {
    let mut assets = BTreeMap::new();
    let referenced = referenced_assets(snapshot.document());
    for (id, asset) in &snapshot.document().assets {
        // Folder projects expose assets by stable AssetId location.
        // Legacy format-1 projects resolve the same API to their
        // read-only object.
        let missing = || Error::AssetMissing {
            asset: *id,
            location: asset.location.clone(),
        };
        let path = match snapshot.asset_path(store, *id) {
            Ok(path) => path,
            Err(ProjectError::AssetFileMissing(_)) if !referenced(*id) => continue,
            Err(ProjectError::AssetFileMissing(_)) => return Err(missing()),
            Err(error) => return Err(error.into()),
        };
        let path = if asset.media_type == mesh::MEDIA_TYPE {
            // The program never names an unused mesh: an unreadable one
            // must not stop preview or render.
            if !referenced(*id) {
                continue;
            }
            // A mesh with tangents is written inline as trianglemesh.
            if mesh::info(File::open(&path)?).is_ok_and(|info| info.tangents) {
                continue;
            }
            store.derived_ply(asset, &path)?.path
        } else {
            path
        };
        assets.insert(*id, path.to_string_lossy().into_owned());
    }
    Ok(assets)
}

/// Paths for the G and B grayscale images used by glTF metallic-roughness
/// materials. They remain in the project derived cache for direct render use.
pub fn asset_store_channel_paths(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
) -> Result<BTreeMap<(AssetId, String), String>> {
    let mirrored = normal_map_plan(
        snapshot,
        store,
        &evaluate(&snapshot.scene_view()?)?,
        &|| false,
    )?
    .assets;
    let mut paths = BTreeMap::new();
    for (id, asset) in channel_assets(snapshot.document(), &mirrored) {
        let source = snapshot
            .asset_path(store, id)
            .map_err(|error| match error {
                ProjectError::AssetFileMissing(_) => Error::AssetMissing {
                    asset: id,
                    location: asset.location.clone(),
                },
                error => error.into(),
            })?;
        for key in channel_keys(snapshot.document(), id, &mirrored) {
            let derived = match key.as_str() {
                "g" => store.derived_channel(asset, &source, Channel::G)?,
                "b" => store.derived_channel(asset, &source, Channel::B)?,
                "a" => store.derived_channel(asset, &source, Channel::A)?,
                "normal-flip-g" => store.derived_normal_flip_g(asset, &source)?,
                _ => {
                    let threshold = key
                        .strip_prefix("mask-")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0) as f64
                        / 10_000.;
                    store.derived_mask(asset, &source, threshold)?
                }
            };
            paths.insert((id, key), derived.path.to_string_lossy().into_owned());
        }
    }
    Ok(paths)
}

/// Stage channel images next to the source images in a self-contained bundle.
pub fn stage_snapshot_channels(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    staged: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeMap<(AssetId, String), String>> {
    let mirrored = normal_map_plan(
        snapshot,
        store,
        &evaluate(&snapshot.scene_view()?)?,
        cancelled,
    )?
    .assets;
    stage_channels(snapshot, store, staged, cancelled, &mirrored)
}

fn stage_channels(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    staged: &Path,
    cancelled: &impl Fn() -> bool,
    mirrored: &BTreeSet<AssetId>,
) -> Result<BTreeMap<(AssetId, String), String>> {
    let mut paths = BTreeMap::new();
    for (id, asset) in channel_assets(snapshot.document(), mirrored) {
        check(cancelled)?;
        let source = snapshot
            .asset_path(store, id)
            .map_err(|error| match error {
                ProjectError::AssetFileMissing(_) => Error::AssetMissing {
                    asset: id,
                    location: asset.location.clone(),
                },
                error => error.into(),
            })?;
        let basename = Path::new(&asset.location)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("asset");
        let safe: String = basename
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        for key in channel_keys(snapshot.document(), id, mirrored) {
            check(cancelled)?;
            let name = format!("assets/{id}-{safe}.{key}.png");
            let destination = staged.join(&name);
            let make = || -> project::Result<project::DerivedFile> {
                match key.as_str() {
                    "g" => store.derived_channel(asset, &source, Channel::G),
                    "b" => store.derived_channel(asset, &source, Channel::B),
                    "a" => store.derived_channel(asset, &source, Channel::A),
                    "normal-flip-g" => store.derived_normal_flip_g(asset, &source),
                    _ => {
                        let threshold = key
                            .strip_prefix("mask-")
                            .and_then(|v| v.parse::<u32>().ok())
                            .unwrap_or(0) as f64
                            / 10_000.;
                        store.derived_mask(asset, &source, threshold)
                    }
                }
            };
            let mut derived = make()?;
            let mut copied = copy_hashed(File::open(&derived.path)?, &destination, cancelled)?;
            if copied.1 != derived.sha256 {
                derived = match key.as_str() {
                    "g" => store.rebuild_derived_channel(asset, &source, Channel::G)?,
                    "b" => store.rebuild_derived_channel(asset, &source, Channel::B)?,
                    "a" => store.rebuild_derived_channel(asset, &source, Channel::A)?,
                    "normal-flip-g" => store.rebuild_derived_normal_flip_g(asset, &source)?,
                    _ => {
                        let threshold = key
                            .strip_prefix("mask-")
                            .and_then(|v| v.parse::<u32>().ok())
                            .unwrap_or(0) as f64
                            / 10_000.;
                        store.rebuild_derived_mask(asset, &source, threshold)?
                    }
                };
                copied = copy_hashed(File::open(&derived.path)?, &destination, cancelled)?;
            }
            let actual = fs::metadata(&derived.path)?.len();
            if copied.0 != actual || copied.1 != derived.sha256 {
                return Err(invalid("derived channel image changed during export"));
            }
            paths.insert((id, key), name);
        }
    }
    Ok(paths)
}

fn channel_keys(
    document: &ProjectDocument,
    asset: AssetId,
    mirrored: &BTreeSet<AssetId>,
) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    if metallic_roughness_assets(document).contains_key(&asset) {
        keys.extend(["g".into(), "b".into()]);
    }
    for resource in document
        .resources
        .values()
        .filter(|r| project::gltf_material::is_gltf_like(&r.implementation))
    {
        if mirrored.contains(&asset) && resource.parameters.iter().any(|p| {
            p.name == project::gltf_material::NORMAL_MAP
                && matches!(&p.values, ParameterValues::Assets(ids) if ids.first() == Some(&asset))
        }) {
            keys.insert("normal-flip-g".into());
        }
        let map = resource
            .parameters
            .iter()
            .find(|p| p.name == project::gltf_material::BASE_COLOR_MAP)
            .and_then(|p| match &p.values {
                ParameterValues::Assets(v) => v.first().copied(),
                _ => None,
            });
        if map != Some(asset) {
            continue;
        }
        if let crate::gltf_export::Coverage::Image { key, .. } =
            crate::gltf_export::coverage(resource)
        {
            keys.insert(key);
        }
    }
    keys
}
#[derive(Default)]
struct NormalMapPlan {
    materials: BTreeSet<ResourceId>,
    assets: BTreeSet<AssetId>,
    meshes: BTreeMap<AssetId, crate::mesh_uv::Orientation>,
}

fn normal_map_plan(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    evaluated: &EvaluatedScene,
    cancelled: &impl Fn() -> bool,
) -> Result<NormalMapPlan> {
    use crate::mesh_uv::{self, Orientation};
    use std::collections::btree_map::Entry;
    let view = snapshot.scene_view()?;
    let mut plan = NormalMapPlan::default();
    for (id, state) in &evaluated.nodes {
        let MaterialBinding::Resource(material_id) = state.material else {
            continue;
        };
        let Some(resource) = view.resource(material_id).filter(|resource| {
            resource.kind == ResourceKind::Material
                && project::gltf_material::is_gltf_like(&resource.implementation)
        }) else {
            continue;
        };
        let Some(normal) =
            resource
                .parameters
                .iter()
                .find_map(|parameter| match &parameter.values {
                    ParameterValues::Assets(ids)
                        if parameter.name == project::gltf_material::NORMAL_MAP =>
                    {
                        ids.first().copied()
                    }
                    _ => None,
                })
        else {
            continue;
        };
        let Some(Node {
            data:
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    implementation,
                    parameters,
                    ..
                },
            ..
        }) = view.node(*id)
        else {
            continue;
        };
        let orientation = if implementation == "plymesh"
            && let Some(asset_id) = mesh_uv::filename_asset(parameters)
            && let Some(asset) = view
                .document
                .assets
                .get(&asset_id)
                .filter(|asset| asset.media_type == mesh::MEDIA_TYPE)
        {
            match plan.meshes.entry(asset_id) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    check(cancelled)?;
                    let path = snapshot.asset_path(store, asset_id)?;
                    *entry.insert(mesh_uv::orientation(&mesh_uv::read_verified(asset, &path)?))
                }
            }
        } else {
            Orientation::Standard
        };
        let mirrored_transform = crate::emit::determinant(&state.transform) < 0.;
        let needs_variant = match orientation {
            Orientation::Standard => mirrored_transform,
            Orientation::Mirrored => !mirrored_transform,
            Orientation::Mixed => {
                mirrored_transform || !mesh_uv::needs_ply_displacement(parameters)
            }
        };
        if needs_variant {
            plan.materials.insert(material_id);
            plan.assets.insert(normal);
        }
    }
    Ok(plan)
}

fn channel_assets<'a>(
    document: &'a ProjectDocument,
    mirrored: &BTreeSet<AssetId>,
) -> BTreeMap<AssetId, &'a Asset> {
    let mut assets = metallic_roughness_assets(document);
    for resource in document.resources.values() {
        if !project::gltf_material::is_gltf_like(&resource.implementation) {
            continue;
        }
        let normal = resource
            .parameters
            .iter()
            .find(|p| p.name == project::gltf_material::NORMAL_MAP)
            .and_then(|p| match &p.values {
                ParameterValues::Assets(ids) => ids.first().copied(),
                _ => None,
            });
        if normal.is_some_and(|normal| mirrored.contains(&normal))
            && let Some(asset) = normal.and_then(|normal| document.assets.get(&normal))
        {
            assets.insert(normal.unwrap(), asset);
        }
        let Some(id) = resource
            .parameters
            .iter()
            .find(|p| p.name == project::gltf_material::BASE_COLOR_MAP)
            .and_then(|p| match &p.values {
                ParameterValues::Assets(v) => v.first().copied(),
                _ => None,
            })
        else {
            continue;
        };
        if !channel_keys(document, id, mirrored).is_empty()
            && let Some(asset) = document.assets.get(&id)
        {
            assets.insert(id, asset);
        }
        if mirrored.contains(&id)
            && let Some(asset) = document.assets.get(&id)
        {
            assets.insert(id, asset);
        }
    }
    assets
}

fn metallic_roughness_assets(document: &ProjectDocument) -> BTreeMap<AssetId, &Asset> {
    document
        .resources
        .values()
        .filter(|resource| {
            resource.kind == ResourceKind::Material
                && project::gltf_material::is_gltf_like(&resource.implementation)
        })
        .filter_map(|resource| {
            resource
                .parameters
                .iter()
                .find(|parameter| parameter.name == project::gltf_material::METALLIC_ROUGHNESS_MAP)
        })
        .filter_map(|parameter| match &parameter.values {
            ParameterValues::Assets(ids) => ids.first().copied(),
            _ => None,
        })
        .filter_map(|id| document.assets.get(&id).map(|asset| (id, asset)))
        .collect()
}

/// Program filename → the sha256 of that file's bytes, which keys the
/// preview geometry cache and is checked when the file is read. A mesh
/// asset's program file is its derived PLY, so it gets the PLY's sha256.
/// `assets` is the table from [`asset_store_paths`] or
/// [`stage_snapshot_assets`].
pub fn program_asset_sha256(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    assets: &BTreeMap<AssetId, String>,
) -> Result<BTreeMap<String, String>> {
    let mut table = BTreeMap::new();
    for (id, filename) in assets {
        let Some(asset) = snapshot.document().assets.get(id) else {
            continue;
        };
        let sha256 = if asset.media_type == mesh::MEDIA_TYPE {
            // The table was just made, so the sidecar is there; resolving
            // the source again would rescan the Assets folder per mesh.
            match store.existing_derived_ply(asset) {
                Some(derived) => derived.sha256,
                None => {
                    store
                        .derived_ply(asset, &snapshot.asset_path(store, *id)?)?
                        .sha256
                }
            }
        } else {
            asset.sha256.clone()
        };
        table.insert(filename.clone(), sha256);
    }
    Ok(table)
}

/// Whether anything in the project refers to an asset. A file deleted outside
/// the application only stops preview, render and Export when it is used.
fn referenced_assets(document: &ProjectDocument) -> impl Fn(AssetId) -> bool {
    let index = project::ReferenceIndex::build(document);
    move |id| index.count(project::ItemId::Asset(id)) > 0
}

fn stage_assets_resolved(
    document: &ProjectDocument,
    store: &ProjectStore,
    staged: &Path,
    cancelled: &impl Fn() -> bool,
    resolve: impl Fn(AssetId) -> project::Result<PathBuf>,
) -> Result<BTreeMap<AssetId, String>> {
    check(cancelled)?;
    fs::create_dir(staged.join("assets"))?;
    let mut assets = BTreeMap::new();
    let referenced = referenced_assets(document);
    for (id, asset) in &document.assets {
        check(cancelled)?;
        let basename = Path::new(&asset.location)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("asset.bin");
        let safe: String = basename
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let is_mesh = asset.media_type == mesh::MEDIA_TYPE;
        // As in `asset_store_paths`: the program never names an unused mesh,
        // so an unreadable one must not stop preview, render or Export.
        if is_mesh && !referenced(*id) {
            continue;
        }
        // pbrt reads a mesh asset as its derived PLY.
        let name = match safe.strip_suffix(".mesh") {
            Some(stem) if is_mesh => format!("assets/{id}-{stem}.ply"),
            _ if is_mesh => format!("assets/{id}-{safe}.ply"),
            _ => format!("assets/{id}-{safe}"),
        };
        // Folder projects expose assets by stable AssetId location. Legacy
        // format-1 projects resolve the same API to their read-only object.
        let missing = || Error::AssetMissing {
            asset: *id,
            location: asset.location.clone(),
        };
        let source = match resolve(*id) {
            Ok(source) => source,
            Err(ProjectError::AssetFileMissing(_)) if !referenced(*id) => continue,
            Err(ProjectError::AssetFileMissing(_)) => return Err(missing()),
            Err(error) => return Err(error.into()),
        };
        if is_mesh && mesh::info(File::open(&source)?).is_ok_and(|info| info.tangents) {
            continue;
        }
        let (path, mut expected) = if is_mesh {
            // A cached derived PLY says nothing about the `.mesh` now on
            // disk: Export refuses one rewritten outside, as for any asset.
            if file_sha256(&source, cancelled)? != asset.sha256 {
                return Err(invalid("asset changed during export"));
            }
            let derived = store.derived_ply(asset, &source)?;
            (derived.path, (None, derived.sha256))
        } else {
            (source.clone(), (Some(asset.size), asset.sha256.clone()))
        };
        let destination = staged.join(&name);
        let input = match File::open(&path) {
            Ok(input) => input,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !referenced(*id) {
                    continue;
                }
                return Err(missing());
            }
            Err(error) => return Err(error.into()),
        };
        let (mut size, mut sha256) = copy_hashed(input, &destination, cancelled)?;
        if is_mesh && sha256 != expected.1 {
            // A derived PLY broken on disk keeps its sidecar: make it again
            // once from the `.mesh` verified above.
            let derived = store.rebuild_derived_ply(asset, &source)?;
            expected.1 = derived.sha256;
            (size, sha256) = copy_hashed(File::open(&derived.path)?, &destination, cancelled)?;
        }
        if expected.0.is_some_and(|expected| expected != size) || sha256 != expected.1 {
            return Err(invalid("asset changed during export"));
        }
        assets.insert(*id, name);
    }
    Ok(assets)
}

/// Copies `input` to `destination` (synced) and returns its size and sha256.
fn copy_hashed(
    mut input: File,
    destination: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<(u64, String)> {
    let mut output = File::create(destination)?;
    let mut buffer = [0; 65536];
    let mut hash = Sha256::new();
    let mut size = 0u64;
    loop {
        check(cancelled)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        size += count as u64;
    }
    output.sync_all()?;
    Ok((size, format!("{:x}", hash.finalize())))
}

fn file_sha256(path: &Path, cancelled: &impl Fn() -> bool) -> Result<String> {
    let mut input = File::open(path)?;
    let mut buffer = [0; 65536];
    let mut hash = Sha256::new();
    loop {
        check(cancelled)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

/// Write one `spds/<name>.spd` per SpectrumData resource into the bundle
/// and return the paths (`ResourceId` → bundle-relative), so
/// `spectrum` parameters can reference the files like any other dependency.
/// Names come from the resource labels with the bundle's dependency-file
/// character rule, numbered `_N` after the first collision.
pub fn stage_spectrum_files(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    staged: &std::path::Path,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeMap<ResourceId, String>> {
    check(cancelled)?;
    let mut names = BTreeMap::new();
    let mut resources = snapshot
        .document()
        .resources
        .values()
        .filter(|resource| resource.kind == ResourceKind::SpectrumData)
        .collect::<Vec<_>>();
    resources.sort_by(|a, b| a.location.cmp(&b.location).then(a.id.cmp(&b.id)));
    if resources.is_empty() {
        return Ok(names);
    }
    fs::create_dir(staged.join("spds"))?;
    // Placement names compare case-insensitively everywhere else (B.3);
    // the bundle numbers the same way so `Gold`/`gold` from two resources
    // cannot overwrite one file on case-insensitive filesystems.
    let mut used = BTreeSet::<String>::new();
    for resource in resources {
        check(cancelled)?;
        let (wavelengths, values) =
            crate::emit::spectrum_samples(resource, |id| Ok(snapshot.asset_path(store, id)?))?;
        let mut base = resource
            .label
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        if base.is_empty() {
            base = "spectrum".into();
        }
        let mut candidate = base.clone();
        let mut number = 1;
        while !used.insert(candidate.to_lowercase()) {
            candidate = format!("{base}_{number}");
            number += 1;
        }
        let path = format!("spds/{candidate}.spd");
        let mut text = String::new();
        for (wavelength, value) in wavelengths.into_iter().zip(values) {
            text.push_str(&wavelength.to_string());
            text.push(' ');
            text.push_str(&value.to_string());
            text.push('\n');
        }
        let mut file = File::create(staged.join(&path))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        names.insert(resource.id, path);
    }
    Ok(names)
}

/// Compose the direct-preview program for a snapshot: the same emitter the
/// text export uses, captured as directives plus the origin table instead
/// of scene.pbrt bytes. Runs the same `evaluate` / `schema::exportable`
/// gates as the text path.
pub fn program_from_project(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    assets: &BTreeMap<AssetId, String>,
    cancelled: impl Fn() -> bool,
) -> Result<scene_parse::PreviewProgram> {
    preview_program(snapshot, store, assets, None, false, cancelled)
}

/// [`program_from_project`] for Path Trace: glTF materials also name the
/// materials that render gets in their place.
pub fn traced_program_from_project(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    assets: &BTreeMap<AssetId, String>,
    cancelled: impl Fn() -> bool,
) -> Result<scene_parse::PreviewProgram> {
    preview_program(snapshot, store, assets, None, true, cancelled)
}

/// The part of [`program_from_project`] that draws these world scopes: the
/// materials and the scopes, without the camera, textures and lights. `traced`
/// as in [`traced_program_from_project`].
pub fn program_from_scopes(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    assets: &BTreeMap<AssetId, String>,
    scopes: &[NodeId],
    traced: bool,
    cancelled: impl Fn() -> bool,
) -> Result<scene_parse::PreviewProgram> {
    preview_program(snapshot, store, assets, Some(scopes), traced, cancelled)
}

fn preview_program(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
    assets: &BTreeMap<AssetId, String>,
    scopes: Option<&[NodeId]>,
    traced: bool,
    cancelled: impl Fn() -> bool,
) -> Result<scene_parse::PreviewProgram> {
    check(&cancelled)?;
    let document = snapshot.document();
    let view = snapshot.scene_view()?;
    let evaluated = snapshot.evaluated()?;
    crate::schema::exportable(document)?;
    // No missing-reference check: the preview never reaches pbrt-r4, and a
    // fresh mix must not blank the viewport before its materials are set.
    let names = crate::emit::resource_names(document);
    // The program expands SpectrumData references itself; until that
    // lands, no staged files exist and the emitter keeps its resource-name
    // fallback for the parameter's text.
    let spectra = BTreeMap::new();
    let channels = BTreeMap::new();
    let mirrored_materials = BTreeSet::new();
    let emitter = Emitter {
        preview: true,
        traced,
        dialect: crate::Dialect::PbrtR4,
        snapshot: Some(snapshot),
        view,
        evaluated: &evaluated,
        store: Some(store),
        assets,
        channels: &channels,
        mirrored_materials: &mirrored_materials,
        mesh_uv: &BTreeMap::new(),
        names: &names,
        spectra: &spectra,
        cancelled: &cancelled,
        sequence: None,
        asset_paths: None,
        deformed_meshes: &BTreeMap::new(),
        shared: Default::default(),
        defining: Default::default(),
    };
    let sink = {
        let mut sink = crate::emit::ProgramSink::new();
        match scopes {
            Some(scopes) => emitter.scopes_only(&mut sink, scopes)?,
            None => emitter.whole_scene(&mut sink)?,
        }
        sink
    };
    Ok(sink.finish())
}

/// Something an export that succeeded left out (the wire's `warnings`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportWarning {
    pub code: &'static str,
    pub resource: ResourceId,
    pub message: String,
}

/// Drops the normal maps whose image is grayscale: pbrt stops at one without
/// R, G and B, and it holds no directions anyway.
pub fn without_gray_normal_maps(
    snapshot: &ProjectSnapshot,
    store: &ProjectStore,
) -> Result<(ProjectSnapshot, Vec<ExportWarning>)> {
    // JPEG metadata may come before the frame header.
    const HEADER: u64 = 1024 * 1024;
    let mut gray = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut document = None;
    for resource in snapshot.document().resources.values() {
        if resource.kind != ResourceKind::Material {
            continue;
        }
        for parameter in &resource.parameters {
            let ParameterValues::Assets(ids) = &parameter.values else {
                continue;
            };
            let (true, Some(id)) = (
                ["normalmap", project::gltf_material::NORMAL_MAP]
                    .contains(&parameter.name.as_str()),
                ids.first(),
            ) else {
                continue;
            };
            if !gray.contains_key(id) {
                // A missing file is reported by the export itself.
                let is_gray = match snapshot.asset_path(store, *id) {
                    Ok(path) => {
                        let mut header = Vec::new();
                        File::open(path)?.take(HEADER).read_to_end(&mut header)?;
                        project::image_header::is_grayscale(&header)
                    }
                    Err(_) => false,
                };
                gray.insert(*id, is_gray);
            }
            if !gray[id] {
                continue;
            }
            document
                .get_or_insert_with(|| snapshot.document().clone())
                .resources
                .get_mut(&resource.id)
                .expect("the resource of this document")
                .parameters
                .retain(|kept| kept.name != parameter.name);
            warnings.push(ExportWarning {
                code: "gray_normal_map_skipped",
                resource: resource.id,
                message: format!(
                    "material \"{}\": its normal map is a grayscale image and was left out",
                    resource.label
                ),
            });
        }
    }
    let snapshot = match document {
        Some(document) => snapshot.with_document(document),
        None => snapshot.clone(),
    };
    Ok((snapshot, warnings))
}

/// The warnings exporting `snapshot`'s active scene raises: today, the
/// imagemaps without an image it leaves out. Errs as the export would when
/// one of them is written or referred to.
pub fn export_warnings(snapshot: &ProjectSnapshot) -> Result<Vec<ExportWarning>> {
    let view = snapshot.scene_view()?;
    let mut warnings = crate::emit::unset_imagemaps(&view, &snapshot.reference_index())?
        .into_iter()
        .map(|resource| ExportWarning {
            code: "imagemap_without_image_skipped",
            resource: resource.id,
            message: format!(
                "imagemap texture \"{}\" has no image and was left out",
                resource.label
            ),
        })
        .collect::<Vec<_>>();
    let occupied = snapshot
        .document()
        .resources
        .values()
        .map(|resource| resource.label.to_ascii_lowercase())
        .collect::<std::collections::BTreeSet<_>>();
    for resource in snapshot.document().resources.values().filter(|resource| {
        resource.kind == ResourceKind::Material
            && project::gltf_material::is_gltf_like(&resource.implementation)
    }) {
        let (_, lost, _, _) = crate::gltf_export::declarations(
            resource,
            &resource.label,
            &occupied,
            Some(&BTreeMap::new()),
            crate::Dialect::PbrtR4,
        );
        // The approximation itself is expected; only what it drops is news.
        if !lost.is_empty() {
            warnings.push(ExportWarning {
                code: "gltf_material_approximated",
                resource: resource.id,
                message: format!(
                    "glTF material \"{}\": features approximated or omitted: {}",
                    resource.label,
                    lost.join(", ")
                ),
            });
        }
    }
    for resource in snapshot
        .document()
        .resources
        .values()
        .filter(|resource| resource.kind == ResourceKind::ObjectDefinition)
    {
        let Some(root) = resource.definition_scope else {
            continue;
        };
        let mut stack = vec![root];
        let mut skipped = std::collections::BTreeSet::new();
        while let Some(id) = stack.pop() {
            let Some(node) = snapshot.document().definition_nodes.get(&id) else {
                continue;
            };
            match &node.data {
                NodeKind::Scope { children, .. } => stack.extend(children.iter().copied()),
                NodeKind::Entity {
                    entity: EntityKind::Light,
                    ..
                } => {
                    skipped.insert("light");
                }
                NodeKind::Entity {
                    entity: EntityKind::AreaLight,
                    ..
                } => {
                    skipped.insert("area light");
                }
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    ..
                } => {
                    skipped.insert("camera");
                }
                _ => {}
            }
        }
        if !skipped.is_empty() {
            warnings.push(ExportWarning {
                code: "object_definition_nodes_skipped",
                resource: resource.id,
                message: format!(
                    "Object definition nodes were skipped: {}",
                    skipped.into_iter().collect::<Vec<_>>().join(", ")
                ),
            });
        }
    }
    Ok(warnings)
}
