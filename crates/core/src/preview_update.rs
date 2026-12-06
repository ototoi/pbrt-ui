//! Prepare reusable preview resources and evaluate frames on a pinned base.
//!
//! Document changes prepare resources in memory on the project I/O thread.
//! Scrubbing a prepared revision only samples and projects the requested
//! frame. The confirmed GPU resource IDs determine which update to send.
use crate::state::CoreState;
use protocol::preview_update::{
    AppliedIds, BoneSegment, DeformedMesh, PreviewFrame, PreviewResources, PreviewUpdate,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// CPU source for one skinned preview mesh. The `.mesh` asset is read once
/// per prepared base; frames only run the shared LBS over it.
pub(crate) struct PreparedSkin {
    pub node: project::NodeId,
    pub skin: project::Skin,
    pub mesh: mesh::Mesh,
    pub origin: [f64; 3],
    /// The bind-pose vertex data already resident in the GPU buffer.
    pub base_vertices: project::DeformedVertices,
}

/// CPU skinning inputs and the base world pose they resolve in. Shared by
/// preview frames and capture jobs so both deform the same source geometry.
pub struct PreparedSkinning {
    pub(crate) skins: BTreeMap<u64, PreparedSkin>,
    pub(crate) base_world: BTreeMap<project::NodeId, project::math::Mat4>,
}

/// Everything a capture job needs from a prepared preview: the package
/// resources plus the skinning inputs that are not part of the wire format.
#[derive(Clone)]
pub struct PreparedCapture {
    pub(crate) resources: Arc<PreviewResources>,
    pub(crate) skinning: Arc<PreparedSkinning>,
}

/// Read the `.mesh` assets behind every active skinned shape and the base
/// world matrices its joints resolve in. Mesh ids come from the same stable
/// shape-node mapping the preview uses.
pub(crate) fn prepare_skinning(
    snapshot: &project::ProjectSnapshot,
    store: &project::ProjectStore,
    preview: &scene_parse::ResolvedPreview,
) -> BTreeMap<u64, PreparedSkin> {
    let document = snapshot.document();
    let has_skin = document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .chain(document.definition_nodes.values())
        .any(|node| node.skin.is_some());
    if !has_skin {
        return BTreeMap::new();
    }
    let mut skins = BTreeMap::new();
    let nodes = document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .chain(document.definition_nodes.values());
    for node in nodes {
        if !node.active {
            continue;
        }
        let Some(skin) = &node.skin else {
            continue;
        };
        let Some(asset_id) = shape_mesh_asset(node) else {
            continue;
        };
        let Some(asset) = document.assets.get(&asset_id) else {
            continue;
        };
        if asset.media_type != mesh::MEDIA_TYPE {
            continue;
        }
        let Some(mesh_id) =
            preview.mesh_id_for_entity(&protocol::EntityId::new(node.id.to_string()))
        else {
            continue;
        };
        let Some(origin) = preview
            .manifest
            .meshes
            .iter()
            .find(|mesh| mesh.mesh_id == mesh_id)
            .map(|mesh| mesh.origin_f64)
        else {
            continue;
        };
        let Ok(path) = snapshot.asset_path(store, asset_id) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            continue;
        }
        let Ok(source) = mesh::decode(&bytes) else {
            continue;
        };
        if source.joints.is_none() || source.weights.is_none() {
            continue;
        }
        let base_vertices = project::deformed_vertices(&source, origin);
        skins.insert(
            mesh_id,
            PreparedSkin {
                node: node.id,
                skin: skin.clone(),
                mesh: source,
                origin,
                base_vertices,
            },
        );
    }
    skins
}

/// World-space bone gizmo lines for one scene: each Bone node to every
/// direct child Bone node. `frame` supplies the posed world matrices when
/// animation is active; `base_world` covers static nodes and definitions.
pub(crate) fn bone_segments_for(
    scene: &project::SceneDocument,
    frame: Option<&project::FramePose>,
    base_world: &BTreeMap<project::NodeId, project::math::Mat4>,
) -> Vec<BoneSegment> {
    let world = |id: project::NodeId| {
        frame
            .and_then(|frame| frame.world_from_node.get(&id))
            .or_else(|| base_world.get(&id))
    };
    let position =
        |id: project::NodeId| world(id).map(|matrix| [matrix.0[3], matrix.0[7], matrix.0[11]]);
    let mut segments = Vec::new();
    for (id, node) in &scene.nodes {
        if !node.active || node.bone.is_none() {
            continue;
        }
        let project::NodeKind::Scope { children, .. } = &node.data else {
            continue;
        };
        let Some(start) = position(*id) else {
            continue;
        };
        for child in children {
            let Some(child_node) = scene.nodes.get(child) else {
                continue;
            };
            if !child_node.active || child_node.bone.is_none() {
                continue;
            }
            if let Some(end) = position(*child) {
                segments.push(BoneSegment { start, end });
            }
        }
    }
    segments
}

/// World-space bone gizmo lines for the active scene: each Bone node to
/// every direct child Bone node. Object-definition skeletons are omitted
/// because one definition can be placed by many instances.
fn bone_segments(
    prepared: &PreparedPreview,
    frame: Option<&project::FramePose>,
) -> Vec<BoneSegment> {
    let Some(scene) = prepared
        .snapshot
        .scene()
        .and_then(|id| prepared.snapshot.document().scene(id))
    else {
        return Vec::new();
    };
    bone_segments_for(scene, frame, &prepared.skinning.base_world)
}

fn shape_mesh_asset(node: &project::Node) -> Option<project::AssetId> {
    let project::NodeKind::Entity {
        entity: project::EntityKind::Shape,
        parameters,
        ..
    } = &node.data
    else {
        return None;
    };
    parameters
        .iter()
        .find_map(|parameter| match &parameter.values {
            project::ParameterValues::Assets(ids) if parameter.name == "filename" => {
                ids.first().copied()
            }
            _ => None,
        })
}

/// A request for the current snapshot and pose. Timeline playback is read
/// from the core session, not from the request.
#[derive(Clone, Debug)]
pub struct PreviewUpdateRequest {
    pub project: protocol::project::ProjectRef,
    pub request_id: u64,
    pub applied: AppliedIds,
}

pub(crate) struct PreparedPreview {
    pub reference: protocol::project::ProjectRef,
    snapshot: project::ProjectSnapshot,
    pub resources: Arc<PreviewResources>,
    mesh_keys: BTreeMap<u64, String>,
    appearance_key: String,
    structure_key: String,
    pub skinning: Arc<PreparedSkinning>,
}

pub(crate) struct CapturePreviewBase {
    pub reference: protocol::project::ProjectRef,
    pub snapshot: project::ProjectSnapshot,
    pub capture: PreparedCapture,
}

pub(crate) fn diagnostic_lines(diagnostics: &[scene_parse::Diagnostic]) -> Arc<[String]> {
    diagnostics
        .iter()
        .filter(|d| d.is_warning() || d.is_info())
        .map(|d| format!("Preview: {}: {}", d.code, d.message))
        .collect()
}

/// Deform every prepared skin for one frame. `frame` is the accepted
/// animation sample, or `None` for the static base pose; `scene` decides
/// whether a skin belongs to the active scene or falls back to `base_world`.
/// Object bounds are updated for each mesh whose geometry actually changes.
pub(crate) fn deform_skinned_meshes(
    scene: Option<&project::SceneDocument>,
    skinning: &PreparedSkinning,
    frame: Option<&project::FramePose>,
    object_bounds: &mut BTreeMap<u64, protocol::Bounds>,
) -> BTreeMap<u64, DeformedMesh> {
    let mut deformed_meshes = BTreeMap::new();
    for (mesh_id, source) in &skinning.skins {
        let in_scene = scene.is_some_and(|scene| scene.nodes.contains_key(&source.node));
        let posed = if in_scene {
            frame.and_then(|frame| {
                frame
                    .world_from_node
                    .get(&source.node)
                    .map(|shape| (shape, &frame.world_from_node))
            })
        } else {
            None
        };
        let (shape_world, joint_world) = match posed {
            Some(posed) => posed,
            None => {
                let Some(shape_world) = skinning.base_world.get(&source.node) else {
                    continue;
                };
                (shape_world, &skinning.base_world)
            }
        };
        let deformed =
            project::linear_blend_skinning(&source.mesh, &source.skin, *shape_world, joint_world);
        let vertices = project::deformed_vertices(&deformed.mesh, source.origin);
        // The GPU already holds the bind-pose buffer; send only a deformation
        // that actually differs from it.
        if vertices.positions == source.base_vertices.positions
            && vertices.normals == source.base_vertices.normals
        {
            continue;
        }
        object_bounds.insert(*mesh_id, vertices.bounds.clone());
        deformed_meshes.insert(
            *mesh_id,
            DeformedMesh {
                positions: vertices.positions,
                normals: vertices.normals,
                bounds: vertices.bounds,
            },
        );
    }
    deformed_meshes
}

fn key_of<T: serde::Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).expect("preview records are serializable");
    format!("{:x}", Sha256::digest(bytes))
}

/// Failure preparing/evaluating; caller keeps last applied frame.
#[derive(Debug)]
pub enum PreviewUpdateError {
    NoActiveScene,
    StaleProject(String),
    EvaluationFailed(String),
}

pub type PreviewUpdateReceiver =
    std::sync::mpsc::Receiver<Result<PreviewUpdate, PreviewUpdateError>>;
type PreviewUpdateReply = std::sync::mpsc::Sender<Result<PreviewUpdate, PreviewUpdateError>>;

impl CoreState {
    /// Bone gizmo lines for the active scene at the current pose. Internal
    /// typed read; the public wire is unchanged.
    pub(crate) fn preview_bones(&self) -> Vec<BoneSegment> {
        let Some(active) = self.projects.active.as_ref() else {
            return Vec::new();
        };
        let Some(scene_id) = active.session.active_scene() else {
            return Vec::new();
        };
        let Ok(view) = active.session.document().scene_view(scene_id) else {
            return Vec::new();
        };
        let base_world = project::world_matrices(&view).unwrap_or_default();
        let frame = self
            .projects
            .animation
            .prepared
            .as_ref()
            .map(|animation| animation.sample(self.projects.animation.time_seconds));
        bone_segments_for(view.scene, frame.as_ref(), &base_world)
    }

    /// Reuse the prepared snapshot or dispatch preparation to its store owner.
    pub(crate) fn start_preview_update(
        &mut self,
        request: PreviewUpdateRequest,
        reply: PreviewUpdateReply,
    ) {
        let result = self.enqueue_preview_update(request, reply);
        if let Err((reply, err)) = result {
            let _ = reply.send(Err(err));
        }
    }

    fn enqueue_preview_update(
        &mut self,
        request: PreviewUpdateRequest,
        reply: PreviewUpdateReply,
    ) -> Result<(), (PreviewUpdateReply, PreviewUpdateError)> {
        let active = match self.projects.active.as_mut() {
            Some(a) => a,
            None => return Err((reply, PreviewUpdateError::NoActiveScene)),
        };
        let reference = request.project.clone();
        if reference.project_id != active.session.document().id.0 {
            return Err((reply, PreviewUpdateError::StaleProject("project id".into())));
        }
        if reference.revision != active.session.revision() {
            return Err((reply, PreviewUpdateError::StaleProject("revision".into())));
        }
        if reference.activation != protocol::Revision::from_u64(self.projects.activation) {
            return Err((reply, PreviewUpdateError::StaleProject("activation".into())));
        }
        if active.session.active_scene().is_none() {
            return Err((reply, PreviewUpdateError::NoActiveScene));
        }
        if let Some(prepared) = self.projects.prepared_preview.as_ref()
            && prepared.reference == reference
            && std::ptr::eq(prepared.snapshot.document(), active.session.document())
        {
            let update = self.preview_update_from_resources(&request, prepared);
            let _ = reply.send(Ok(update));
            return Ok(());
        }
        if self.projects.pending.len() >= self.limits.command_queue {
            return Err((
                reply,
                PreviewUpdateError::EvaluationFailed("project I/O queue is full".into()),
            ));
        }
        let snapshot = match active.session.snapshot_for_io() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                return Err((
                    reply,
                    PreviewUpdateError::EvaluationFailed(error.to_string()),
                ));
            }
        };
        let store_id = active.store_id;
        let stored_blobs = self
            .projects
            .prepared_preview
            .as_ref()
            .map(|p| {
                p.resources
                    .manifest
                    .blobs
                    .iter()
                    .filter(|(name, _)| p.resources.blobs.contains_key(*name))
                    .map(|(_, file)| (file.sha256.clone(), file.size))
                    .collect()
            })
            .unwrap_or_default();
        let job_id = uuid::Uuid::new_v4();
        let geometry_cache = self
            .service_config
            .as_ref()
            .map(|c| c.geometry_cache.clone());
        self.projects.pending.insert(
            job_id,
            crate::state::project_commands::Pending::PreviewUpdate {
                snapshot: snapshot.clone(),
                previous_resources: self
                    .projects
                    .prepared_preview
                    .as_ref()
                    .map(|p| p.resources.clone()),
                request,
                reply,
            },
        );
        self.projects
            .queue
            .push_back(crate::state::project_commands::IoCommand::Run(
                crate::state::project_commands::IoTask {
                    control: crate::LoadTask {
                        scene_id: uuid::Uuid::nil(),
                        scene_revision: protocol::Revision::initial(),
                        job_id,
                        absolute_path: String::new(),
                        cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    },
                    work: crate::state::project_commands::Work::PreviewUpdate {
                        store_id,
                        snapshot,
                        geometry_cache,
                        stored_blobs,
                    },
                },
            ));
        Ok(())
    }

    pub(crate) fn finish_preview_update(
        &mut self,
        request: &PreviewUpdateRequest,
        preview: scene_parse::ResolvedPreview,
        previous_resources: Option<&PreviewResources>,
        snapshot: project::ProjectSnapshot,
        skins: BTreeMap<u64, PreparedSkin>,
        base_world: BTreeMap<project::NodeId, project::math::Mat4>,
    ) -> Result<PreviewUpdate, PreviewUpdateError> {
        if self.projects.reference().as_ref() != Some(&request.project) {
            return Err(PreviewUpdateError::StaleProject(
                "preparation superseded".into(),
            ));
        }
        if !self
            .projects
            .active
            .as_ref()
            .is_some_and(|active| std::ptr::eq(active.session.document(), snapshot.document()))
        {
            return Err(PreviewUpdateError::StaleProject(
                "asset snapshot superseded".into(),
            ));
        }
        let manifest = preview.manifest;
        let structure_key = key_of(&(
            &preview.structure_key,
            manifest.draws.iter().map(|d| d.pick_id).collect::<Vec<_>>(),
            &manifest.supported_times,
        ));
        let warning_count = preview
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_warning())
            .count();
        let appearance_key = key_of(&(&preview.appearance_keys, &manifest.camera));
        let mesh_keys = preview.mesh_keys;
        let prior = self.projects.prepared_preview.as_ref();
        let same_geometry =
            prior.is_some_and(|p| p.structure_key == structure_key && p.mesh_keys == mesh_keys);
        let same_appearance = prior.is_some_and(|p| p.appearance_key == appearance_key);
        self.projects.preview_resource_generation += 1;
        let generation = self.projects.preview_resource_generation;
        let base = prior
            .filter(|_| same_geometry)
            .map_or(generation, |p| p.resources.base);
        let appearance_gen = prior
            .filter(|_| same_appearance)
            .map_or(generation, |p| p.resources.appearance_gen);
        let editions = mesh_keys
            .iter()
            .map(|(id, key)| {
                let edition = prior
                    .filter(|p| p.mesh_keys.get(id) == Some(key))
                    .and_then(|p| p.resources.editions.get(id).copied())
                    .unwrap_or(generation);
                (*id, edition)
            })
            .collect();
        let retained_blobs: BTreeMap<_, _> = previous_resources
            .into_iter()
            .flat_map(|resources| {
                resources.manifest.blobs.iter().filter_map(|(name, file)| {
                    resources.blobs.get(name).map(|bytes| (&file.sha256, bytes))
                })
            })
            .collect();
        let mut fresh = preview.blobs;
        let blobs: Result<BTreeMap<_, _>, _> = manifest
            .blobs
            .iter()
            .map(|(name, file)| {
                let bytes = retained_blobs
                    .get(&file.sha256)
                    .map(|bytes| (*bytes).clone())
                    .or_else(|| fresh.remove(name).map(Arc::from))
                    .ok_or_else(|| {
                        PreviewUpdateError::EvaluationFailed(format!("missing preview blob {name}"))
                    })?;
                Ok((name.clone(), bytes))
            })
            .collect();
        let blobs = blobs?;
        let resources = Arc::new(PreviewResources {
            base,
            manifest: Arc::new(manifest),
            blobs: Arc::new(blobs),
            editions,
            appearance_gen,
            geometry_ids: mesh_keys.keys().map(|id| (*id, *id)).collect(),
            appearance_ids: preview.appearance_keys,
            warning_count,
            diagnostic_lines: diagnostic_lines(&preview.diagnostics),
            object_bounds: Arc::new(preview.object_bounds),
        });
        let prepared = PreparedPreview {
            reference: request.project.clone(),
            snapshot,
            resources,
            mesh_keys,
            appearance_key,
            structure_key,
            skinning: Arc::new(PreparedSkinning { skins, base_world }),
        };
        let result = self.preview_update_from_resources(request, &prepared);
        self.projects.prepared_preview = Some(prepared);
        Ok(result)
    }

    fn preview_update_from_resources(
        &self,
        request: &PreviewUpdateRequest,
        prepared: &PreparedPreview,
    ) -> PreviewUpdate {
        let resources = &prepared.resources;
        let mut manifest = resources.manifest.as_ref().clone();
        let animation = self.projects.animation.prepared.as_ref();
        let sampled =
            animation.map(|animation| animation.sample(self.projects.animation.time_seconds));
        let scene = prepared
            .snapshot
            .scene()
            .and_then(|id| prepared.snapshot.document().scene(id));
        let mut object_bounds = resources.object_bounds.as_ref().clone();
        let deformed_meshes = deform_skinned_meshes(
            scene,
            &prepared.skinning,
            sampled.as_ref(),
            &mut object_bounds,
        );
        if let (Some(animation), Some(frame)) = (animation, &sampled) {
            project::apply_frame_to_preview(animation, frame, &mut manifest, &object_bounds);
        } else if !deformed_meshes.is_empty() {
            project::apply_bounds_to_preview(&mut manifest, &object_bounds);
        }
        let ids = AppliedIds {
            base: resources.base,
            appearance_gen: resources.appearance_gen,
            request_id: request.request_id,
        };
        let frame = PreviewFrame {
            base: ids.base,
            appearance_gen: ids.appearance_gen,
            request_id: ids.request_id,
            time_index: 0,
            draws: manifest.draws,
            lights: manifest.lights,
            camera: manifest.camera,
            bounds: manifest.bounds,
            supported_times: manifest.supported_times,
            changed_draws: Vec::new(),
            changed_lights: Vec::new(),
            deformed_meshes,
            bone_segments: bone_segments(prepared, sampled.as_ref()),
        };
        if request.applied.base != ids.base {
            PreviewUpdate::InstallBase {
                ids,
                base_ids: request.applied,
                resources: resources.clone(),
                frame,
            }
        } else if request.applied.appearance_gen != ids.appearance_gen {
            PreviewUpdate::UpdateAppearance {
                ids,
                base_ids: request.applied,
                resources: resources.clone(),
                frame,
            }
        } else {
            PreviewUpdate::ApplyFrame { ids, frame }
        }
    }

    pub(crate) fn capture_preview_resources(
        &self,
        reference: &protocol::project::ProjectRef,
        snapshot: &project::ProjectSnapshot,
    ) -> Option<PreparedCapture> {
        let matches = |other: &project::ProjectSnapshot| {
            other.scene() == snapshot.scene() && std::ptr::eq(other.document(), snapshot.document())
        };
        self.projects
            .prepared_preview
            .as_ref()
            .filter(|p| p.reference == *reference && matches(&p.snapshot))
            .map(|p| PreparedCapture {
                resources: p.resources.clone(),
                skinning: p.skinning.clone(),
            })
            .or_else(|| {
                let base = self.projects.capture_base.as_ref()?;
                (base.reference == *reference && matches(&base.snapshot))
                    .then(|| base.capture.clone())
            })
    }
}
