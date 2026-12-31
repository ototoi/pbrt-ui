//! Move the draws and lights of a prepared preview instead of rebuilding it.
//!
//! An edit that only moves scene nodes changes the placement matrices of the
//! manifest and nothing else, so exporting and parsing the scene again is
//! wasted work. Every move is computed from the last full build, so rounding
//! does not add up over many edits.
use project::math::{Mat4, inverse};
use project::{EntityKind, NodeId, NodeKind, ProjectSnapshot, ResourceId};
use protocol::geometry::GeometryManifest;
use protocol::preview_update::PreviewResources;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

/// The last preview built from the whole scene.
pub(crate) struct PreviewBase {
    pub(crate) snapshot: ProjectSnapshot,
    pub(crate) resources: Arc<PreviewResources>,
    pub(crate) mesh_keys: BTreeMap<u64, String>,
    pub(crate) appearance_key: String,
    pub(crate) structure_key: String,
    /// Built with the materials' normal maps.
    pub(crate) normal_maps: bool,
    pub(crate) diagnostics: Vec<scene_parse::Diagnostic>,
    /// The preview has skins, morphs or bones, which need more than matrices.
    pub(crate) deforms: bool,
    pub(crate) placements: OnceLock<Option<Placements>>,
}

/// World matrices the preview manifest depends on.
pub(crate) struct Placements {
    /// Shapes, instances and lights.
    placed: BTreeMap<NodeId, Mat4>,
    /// Cameras and resource declarations: a full build reads these for the
    /// render camera and for textures, so a change here needs one.
    cameras: BTreeMap<NodeId, (Mat4, Option<project::CameraPose>)>,
    resources: BTreeMap<ResourceId, Mat4>,
}

impl Placements {
    fn of(snapshot: &ProjectSnapshot) -> Option<Self> {
        let view = snapshot.scene_view().ok()?;
        let evaluated = snapshot.evaluated().ok()?;
        let mut placed = BTreeMap::new();
        let mut cameras = BTreeMap::new();
        for (id, node) in &view.scene.nodes {
            let Some(state) = evaluated.nodes.get(id) else {
                continue;
            };
            match &node.data {
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    pose,
                    ..
                } => {
                    cameras.insert(*id, (state.transform, *pose));
                }
                NodeKind::Entity { .. } | NodeKind::Instance { .. } => {
                    placed.insert(*id, state.transform);
                }
                _ => {}
            }
        }
        Some(Self {
            placed,
            cameras,
            resources: evaluated
                .resources
                .iter()
                .map(|(id, state)| (*id, state.transform))
                .collect(),
        })
    }
}

impl PreviewBase {
    /// Whether it will do for a request that wants the normal maps, or not.
    /// Those come with the materials that a glTF one is traced as, and with the
    /// files of measured ones.
    pub(crate) fn has_normal_maps(&self, wanted: bool) -> bool {
        !wanted
            || self.normal_maps
            || !self.resources.manifest.materials.iter().any(|material| {
                project::gltf_material::is_gltf_like(&material.implementation)
                    || material.implementation == "measured"
                    || (material.parameters.iter()).any(|p| p.matches("normalmap"))
            })
    }

    /// The manifest of `snapshot` when it differs from this base only by
    /// moved nodes, or `None` when the preview has to be built in full.
    pub(crate) fn retarget(&self, snapshot: &ProjectSnapshot) -> Option<GeometryManifest> {
        if self.deforms
            || self.snapshot.scene() != snapshot.scene()
            || !crate::state::project_commands::transform_only(
                self.snapshot.document(),
                snapshot.document(),
            )
        {
            return None;
        }
        let before = self
            .placements
            .get_or_init(|| Placements::of(&self.snapshot))
            .as_ref()?;
        let after = Placements::of(snapshot)?;
        if before.cameras != after.cameras || before.resources != after.resources {
            return None;
        }
        // `Some(None)`: the node did not move.
        let delta = |id: Option<&protocol::EntityId>| -> Option<Option<Mat4>> {
            let id = NodeId(uuid::Uuid::parse_str(id?.as_str()).ok()?);
            let (from, to) = (before.placed.get(&id)?, after.placed.get(&id)?);
            if from == to {
                return Some(None);
            }
            let delta = to.compose(inverse(*from)?);
            delta.0.iter().all(|v| v.is_finite()).then_some(Some(delta))
        };
        let mut manifest = self.resources.manifest.as_ref().clone();
        for draw in &mut manifest.draws {
            let node = draw.instance_use_id.as_ref().or(draw.entity_id.as_ref());
            let Some(delta) = delta(node)? else {
                continue;
            };
            let [matrix] = draw.world_from_object.as_mut_slice() else {
                return None;
            };
            *matrix = delta.compose(Mat4(*matrix)).0;
            let local = self.resources.object_bounds.get(&draw.mesh_id)?;
            draw.bounds = Some(project::placed_bounds(local, matrix));
        }
        for light in &mut manifest.lights {
            if let Some(delta) = delta(light.entity_id.as_ref())? {
                light.world_from_light = delta.compose(Mat4(light.world_from_light)).0;
            }
        }
        manifest.bounds = project::draws_world_bounds(&manifest.draws);
        if let (Some(camera), Some(bounds)) = (&mut manifest.camera, &manifest.bounds) {
            scene_parse::aim_camera(camera, bounds);
        }
        Some(manifest)
    }
}

#[cfg(test)]
mod tests;
