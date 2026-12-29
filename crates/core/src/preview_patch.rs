//! Add and remove shapes in a prepared preview instead of rebuilding it.
//!
//! Creating, duplicating or deleting a shape changes one attribute group. Such
//! a group restores the graphics state it was entered with, so nothing else in
//! the scene changes: only the group is exported and parsed.
use crate::preview_retarget::PreviewBase;
use project::{
    AssetId, EntityKind, MaterialBinding, Node, NodeId, NodeKind, ProjectDocument, ProjectSnapshot,
    ProjectStore, SceneDocument, ScopeKind, StateOperation,
};
use protocol::geometry::{GeometryManifest, MaterialRecord};
use protocol::preview_update::PreviewResources;
use scene_parse::{Diagnostic, GeometryCache, ParseOptions, ResolvedPreview};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The preview on screen: its full build and the moves since then.
pub(crate) struct Shown {
    pub(crate) snapshot: ProjectSnapshot,
    pub(crate) resources: Arc<PreviewResources>,
    pub(crate) base: Arc<PreviewBase>,
}

/// Whole attribute groups that hold shapes and nothing the rest can see.
#[derive(Default)]
struct Groups {
    nodes: BTreeSet<NodeId>,
    roots: Vec<NodeId>,
}

impl Shown {
    /// The preview of `snapshot` when it differs from this one only by added
    /// and removed shapes, or `None` when it has to be built in full.
    pub(crate) fn patch(
        &self,
        snapshot: &ProjectSnapshot,
        store: &ProjectStore,
        assets: &BTreeMap<AssetId, String>,
        options: &ParseOptions,
        cache: &mut GeometryCache,
    ) -> Option<ResolvedPreview> {
        if self.base.deforms || self.snapshot.scene() != snapshot.scene() {
            return None;
        }
        let (removed, added) = changed_groups(
            self.snapshot.document(),
            snapshot.document(),
            snapshot.scene()?,
        )?;
        if !crate::preview_update::movable_nodes(snapshot.document()).is_empty() {
            return None;
        }
        let mut build = |snapshot: &ProjectSnapshot,
                         assets: &BTreeMap<AssetId, String>,
                         options: &ParseOptions,
                         groups: &Groups| {
            let mut preview = if groups.roots.is_empty() {
                ResolvedPreview::default()
            } else {
                let traced = self.base.normal_maps;
                let program = pbrt_io::program_from_scopes(
                    snapshot,
                    store,
                    assets,
                    &groups.roots,
                    traced,
                    || false,
                )
                .ok()?;
                let origins = program.origins.clone();
                let mut preview = scene_parse::resolve_preview(
                    program,
                    Some(&origins),
                    store.directory(),
                    options.clone(),
                    cache,
                )
                .ok()?;
                // Those of the materials belong to the preview on screen.
                preview.diagnostics.retain(|diagnostic| {
                    diagnostic
                        .line
                        .and_then(|line| origins.get(&line))
                        .and_then(|id| uuid::Uuid::parse_str(id.as_str()).ok())
                        .is_some_and(|id| groups.nodes.contains(&NodeId(id)))
                });
                preview
            };
            preview
                .blobs
                .retain(|name, _| name.starts_with("geometry/"));
            Some(preview)
        };
        // A removed shape may have taken its mesh asset along.
        let old = if removed.roots.is_empty() {
            ResolvedPreview::default()
        } else {
            let assets = pbrt_io::asset_store_paths(&self.snapshot, store).ok()?;
            let options = ParseOptions {
                asset_sha256: pbrt_io::program_asset_sha256(&self.snapshot, store, &assets).ok()?,
                ..options.clone()
            };
            build(&self.snapshot, &assets, &options, &removed)?
        };
        let new = build(snapshot, assets, options, &added)?;
        self.merge(&removed, &old, new, options.max_geometry_bytes)
    }

    fn merge(
        &self,
        removed: &Groups,
        old: &ResolvedPreview,
        new: ResolvedPreview,
        max_geometry_bytes: usize,
    ) -> Option<ResolvedPreview> {
        let diagnostics = merged_diagnostics(&self.base.diagnostics, old, &new)?;
        let mut manifest: GeometryManifest = self.resources.manifest.as_ref().clone();
        let mut mesh_keys = self.base.mesh_keys.clone();
        let mut object_bounds = self.resources.object_bounds.as_ref().clone();
        if !removed.nodes.is_empty() {
            let ids = removed
                .nodes
                .iter()
                .map(NodeId::to_string)
                .collect::<BTreeSet<_>>();
            let before = manifest.draws.len();
            manifest.draws.retain(|draw| {
                !draw
                    .entity_id
                    .as_ref()
                    .is_some_and(|id| ids.contains(id.as_str()))
            });
            if before - manifest.draws.len() != old.manifest.draws.len() {
                return None;
            }
            let used = manifest
                .draws
                .iter()
                .map(|draw| draw.mesh_id)
                .collect::<BTreeSet<_>>();
            let blobs = &mut manifest.blobs;
            manifest.meshes.retain(|mesh| {
                let kept = used.contains(&mesh.mesh_id);
                if !kept {
                    blobs.remove(&mesh.blob);
                    mesh_keys.remove(&mesh.mesh_id);
                    object_bounds.remove(&mesh.mesh_id);
                }
                kept
            });
        }
        if !new.manifest.draws.is_empty() {
            let geometry = |manifest: &GeometryManifest, mesh: &protocol::geometry::MeshRecord| {
                let sha256 = manifest.blobs.get(&mesh.blob)?.sha256.clone();
                Some((sha256, mesh.origin_f64.map(f64::to_bits)))
            };
            let resident = manifest
                .meshes
                .iter()
                .map(|mesh| Some((geometry(&manifest, mesh)?, mesh.mesh_id)))
                .collect::<Option<BTreeMap<_, _>>>()?;
            let mut mesh_ids = BTreeMap::new();
            for mesh in &new.manifest.meshes {
                let id = mesh.mesh_id;
                if let Some(shared) = resident.get(&geometry(&new.manifest, mesh)?) {
                    mesh_ids.insert(id, *shared);
                    continue;
                }
                // The first shape of a shared mesh names it, and may be gone.
                if mesh_keys.contains_key(&id) {
                    return None;
                }
                mesh_ids.insert(id, id);
                manifest.blobs.insert(
                    mesh.blob.clone(),
                    new.manifest.blobs.get(&mesh.blob)?.clone(),
                );
                mesh_keys.insert(id, new.mesh_keys.get(&id)?.clone());
                object_bounds.insert(id, new.object_bounds.get(&id)?.clone());
                manifest.meshes.push(mesh.clone());
            }
            let material_ids = new
                .manifest
                .materials
                .iter()
                .map(|material| material_id(&mut manifest.materials, material))
                .collect::<Vec<_>>();
            let next = |last: Option<u32>| last.unwrap_or(0).checked_add(1);
            let mut pick_id = next(manifest.draws.iter().map(|draw| draw.pick_id).max())?;
            let mut shape_index = manifest
                .draws
                .iter()
                .map(|draw| draw.shape_index + 1)
                .max()
                .unwrap_or(0);
            for mut draw in new.manifest.draws {
                draw.mesh_id = *mesh_ids.get(&draw.mesh_id)?;
                draw.material_id = match draw.material_id {
                    Some(id) => Some(*material_ids.get(id as usize)?),
                    None => None,
                };
                draw.pick_id = pick_id;
                draw.shape_index = shape_index;
                pick_id = next(Some(pick_id))?;
                shape_index += 1;
                manifest.draws.push(draw);
            }
        }
        let geometry_bytes = manifest
            .meshes
            .iter()
            .map(|mesh| manifest.blobs.get(&mesh.blob).map(|blob| blob.size))
            .sum::<Option<u64>>()?;
        if geometry_bytes > max_geometry_bytes as u64 {
            return None;
        }
        manifest.bounds = project::draws_world_bounds(&manifest.draws);
        if let (Some(camera), Some(bounds)) = (&mut manifest.camera, &manifest.bounds) {
            scene_parse::aim_camera(camera, bounds);
        }
        let (appearance_keys, structure_key) = scene_parse::preview_keys(&manifest);
        Some(ResolvedPreview {
            manifest,
            blobs: new.blobs,
            diagnostics,
            mesh_keys,
            object_bounds,
            appearance_keys,
            structure_key,
        })
    }
}

/// The position of `material` in the table. Its declaration's line differs
/// between a full build and a partial one.
fn material_id(materials: &mut Vec<MaterialRecord>, material: &MaterialRecord) -> u64 {
    let same = |other: &MaterialRecord| {
        other.name == material.name
            && other.resource_id == material.resource_id
            && other.implementation == material.implementation
            && other.parameters == material.parameters
    };
    let index = materials.iter().position(same).unwrap_or_else(|| {
        materials.push(material.clone());
        materials.len() - 1
    });
    index as u64
}

fn merged_diagnostics(
    shown: &[Diagnostic],
    old: &ResolvedPreview,
    new: &ResolvedPreview,
) -> Option<Vec<Diagnostic>> {
    // Past the budget the order of the shapes decides what is drawn.
    if shown
        .iter()
        .chain(&new.diagnostics)
        .any(|diagnostic| diagnostic.code == "preview_geometry_limit")
    {
        return None;
    }
    let mut diagnostics = shown.to_vec();
    for gone in &old.diagnostics {
        let index = diagnostics
            .iter()
            .position(|kept| kept.code == gone.code && kept.message == gone.message)?;
        diagnostics.remove(index);
    }
    diagnostics.extend(new.diagnostics.iter().cloned());
    Some(diagnostics)
}

/// The groups only in `base` and only in `current`, when they are the only
/// difference the preview can show.
fn changed_groups(
    base: &ProjectDocument,
    current: &ProjectDocument,
    active: project::SceneId,
) -> Option<(Groups, Groups)> {
    // The pattern names every field, so a new one has to be decided here.
    let ProjectDocument {
        id,
        title: _,
        default_scene: _,
        scenes,
        resources,
        definition_nodes,
        assets,
        folders: _,
        imports: _,
    } = base;
    let (before, after) = (scenes.get(&active)?, current.scenes.get(&active)?);
    if *id != current.id
        || *resources != current.resources
        || *definition_nodes != current.definition_nodes
        // One only in `base` or `current` belongs to a changed group.
        || !assets
            .iter()
            .all(|(id, asset)| current.assets.get(id).is_none_or(|other| other == asset))
    {
        return None;
    }
    let SceneDocument {
        id: _,
        label: _,
        location: _,
        options,
        render_camera,
        coordinate_system,
        world,
        nodes,
    } = before.as_ref();
    if *options != after.options
        || *render_camera != after.render_camera
        || *coordinate_system != after.coordinate_system
        || *world != after.world
    {
        return None;
    }
    let only_in = |a: &BTreeMap<NodeId, Node>, b: &BTreeMap<NodeId, Node>| Groups {
        nodes: a.keys().filter(|id| !b.contains_key(id)).copied().collect(),
        roots: Vec::new(),
    };
    let mut removed = only_in(nodes, &after.nodes);
    let mut added = only_in(&after.nodes, nodes);
    if removed.nodes.is_empty() && added.nodes.is_empty() {
        return None;
    }
    for (id, node) in nodes {
        let Some(other) = after.nodes.get(id) else {
            continue;
        };
        if node == other {
            continue;
        }
        let (NodeKind::Scope { children: a, .. }, NodeKind::Scope { children: b, .. }) =
            (&node.data, &other.data)
        else {
            return None;
        };
        if !a
            .iter()
            .filter(|id| !removed.nodes.contains(id))
            .eq(b.iter().filter(|id| !added.nodes.contains(id)))
        {
            return None;
        }
        let mut same = node.clone();
        same.edition.clone_from(&other.edition);
        if let NodeKind::Scope { children, .. } = &mut same.data {
            children.clone_from(b);
        }
        if same != *other {
            return None;
        }
        let is_new = a.len() != b.len() || a != b;
        if is_new && !(is_shown(before, *id) && is_shown(after, *id)) {
            return None;
        }
        removed
            .roots
            .extend(a.iter().filter(|id| removed.nodes.contains(id)));
        added
            .roots
            .extend(b.iter().filter(|id| added.nodes.contains(id)));
    }
    (is_self_contained(before, &removed) && is_self_contained(after, &added))
        .then_some((removed, added))
}

/// Whether no scope from `id` up to the world is switched off.
fn is_shown(scene: &SceneDocument, mut id: NodeId) -> bool {
    let is_active = |id: &NodeId| scene.nodes.get(id).is_some_and(|node| node.active);
    loop {
        let Some(node) = scene.nodes.get(&id) else {
            return false;
        };
        let NodeKind::Scope { owned_object, .. } = &node.data else {
            return false;
        };
        if !node.active || !owned_object.as_ref().is_none_or(is_active) {
            return false;
        }
        if id == scene.world {
            return true;
        }
        let parent = scene.nodes.values().find(
            |node| matches!(&node.data, NodeKind::Scope { children, .. } if children.contains(&id)),
        );
        match parent {
            Some(parent) => id = parent.id,
            None => return false,
        }
    }
}

/// Every node belongs to one of the root groups, and none has an effect
/// outside its group or needs more than its own shape directive.
fn is_self_contained(scene: &SceneDocument, groups: &Groups) -> bool {
    let is_group = |id: &NodeId| {
        matches!(
            scene.nodes.get(id).map(|node| &node.data),
            Some(NodeKind::Scope {
                scope: ScopeKind::Attribute,
                ..
            })
        )
    };
    if !groups.roots.iter().all(is_group) {
        return false;
    }
    let mut pending = groups.roots.clone();
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        let Some(node) = scene.nodes.get(&id) else {
            return false;
        };
        if !groups.nodes.contains(&id) || !seen.insert(id) {
            return false;
        }
        if node.animator.is_some()
            || node.skin.is_some()
            || node.morph_weights.is_some()
            || node.vrm.is_some()
            || node.bone.is_some()
        {
            return false;
        }
        match &node.data {
            NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::Transform,
                children,
                parent_camera: None,
                ..
            } => pending.extend(children),
            NodeKind::Entity {
                entity: EntityKind::Shape | EntityKind::AreaLight,
                ..
            } => {}
            NodeKind::State { operation } => match operation {
                StateOperation::Transform(_)
                | StateOperation::Material(MaterialBinding::Resource(_) | MaterialBinding::None)
                | StateOperation::Medium { .. }
                | StateOperation::ReverseOrientation
                | StateOperation::ColorSpace(_) => {}
                _ => return false,
            },
            _ => return false,
        }
    }
    seen.len() == groups.nodes.len()
}

#[cfg(test)]
mod tests;
