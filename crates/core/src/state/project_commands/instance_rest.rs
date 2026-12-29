//! Rest a viewport drop of an object definition on the floor: lift the
//! drop so the definition's lowest point, not its origin, lands where the
//! drop was aimed.
use project::math::Mat4;
use project::{AssetId, ProjectDocument, ProjectSnapshot, ResourceId};
use protocol::project as dto;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

#[derive(Default)]
pub(crate) struct MeshBoundsCache {
    /// Lowest point of a mesh along a mesh-local direction, by content hash
    /// and direction, so repeated drops of one definition decode its meshes
    /// once.
    lowest: HashMap<(String, [u64; 3]), f64>,
    /// Box corners (min, max) of a mesh by content hash.
    boxes: HashMap<String, [[f64; 3]; 2]>,
}

impl MeshBoundsCache {
    #[cfg(test)]
    fn len(&self) -> usize {
        self.lowest.len()
    }
}

/// The drop with its view lifted along the scene's up axis, or `None` when
/// the edit is not a viewport drop into the scene or nothing can be measured.
/// `session` must already hold the transaction's earlier edits.
pub(super) fn rest_dropped_instance(
    session: &project::ProjectSession,
    assets_root: &Path,
    cache: &mut MeshBoundsCache,
    edit: &dto::ProjectEdit,
) -> Option<dto::ProjectEdit> {
    let dto::ProjectEdit::CreatePreset {
        preset,
        parent,
        after,
        definition: Some(definition),
        view: Some(view),
        ..
    } = edit
    else {
        return None;
    };
    if *preset != project::presets::INSTANCE_OBJECT.id.0 {
        return None;
    }
    let snapshot = session.snapshot();
    let scene = snapshot.scene_view().ok()?;
    // The viewport drops onto the scene itself, which stands for its World.
    let parent = match session.active_scene() {
        Some(active) if *parent == active.0 => scene.scene.world,
        _ => project::NodeId(*parent),
    };
    // Drops into a definition are placed through its first instance; only
    // scene drops land on the floor.
    let project::NodeKind::Scope { children, .. } = &scene.scene.nodes.get(&parent)?.data else {
        return None;
    };
    let evaluated = project::evaluate(&scene).ok()?;
    // The new group inherits the transform at its insertion point.
    let at = after
        .map(project::NodeId)
        .or(children.last().copied())
        .unwrap_or(parent);
    let inherited = evaluated.nodes.get(&at)?.transform;
    let up = scene.scene.coordinate_system.up_vector();
    let lowest = lowest_in(
        scene.document,
        assets_root,
        &snapshot,
        &evaluated,
        ResourceId(*definition),
        linear_transpose_times(inherited, up),
        cache,
    )?;
    let mut edit = edit.clone();
    if let dto::ProjectEdit::CreatePreset {
        view: Some(view_out),
        ..
    } = &mut edit
    {
        // Move the eye with the target: the drop stays a valid view.
        view_out.look_at = std::array::from_fn(|i| view.look_at[i] - up[i] * lowest);
        view_out.position = std::array::from_fn(|i| view.position[i] - up[i] * lowest);
    }
    Some(edit)
}

/// The bottom of the active scene's geometry along its up axis, or `None`
/// when it has no measurable shape. Create uses it as the floor a new
/// shape rests on.
pub(super) fn scene_floor(
    session: &project::ProjectSession,
    assets_root: &Path,
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let snapshot = session.snapshot();
    let scene = snapshot.scene_view().ok()?;
    let evaluated = project::evaluate(&scene).ok()?;
    let up = scene.scene.coordinate_system.up_vector();
    let mut floor = Floor::default();
    let mut stack = vec![scene.scene.world];
    while let Some(id) = stack.pop() {
        let Some(node) = scene.scene.nodes.get(&id) else {
            continue;
        };
        if !node.active {
            continue;
        }
        match &node.data {
            project::NodeKind::Scope { children, .. } => {
                stack.extend(children.iter().copied());
            }
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation,
                parameters,
                ..
            } => {
                let Some(state) = evaluated.nodes.get(&id) else {
                    continue;
                };
                floor.add_shape(
                    scene.document,
                    assets_root,
                    &snapshot,
                    implementation,
                    parameters,
                    state.transform,
                    up,
                    cache,
                );
            }
            project::NodeKind::Instance { definition } => {
                let Some(state) = evaluated.nodes.get(&id) else {
                    continue;
                };
                definition_floor(
                    scene.document,
                    assets_root,
                    &snapshot,
                    &evaluated,
                    *definition,
                    state.transform,
                    up,
                    cache,
                    &mut floor,
                    0,
                );
            }
            _ => {}
        }
    }
    floor
        .lowest(scene.document, assets_root, &snapshot, cache)
        .filter(|value| value.is_finite())
}

/// The lowest point of many placed shapes. Every turned instance asks for
/// another direction of its mesh, and a direction means reading the file, so
/// meshes wait here with a bound from their box: only those that can still
/// be the lowest are read, once each.
#[derive(Default)]
struct Floor {
    lowest: Option<f64>,
    meshes: Vec<PlacedMesh>,
}

struct PlacedMesh {
    /// The lowest corner of the mesh's box: no vertex is below it. Known
    /// once `Floor::lowest` has measured the boxes.
    bound: f64,
    asset: AssetId,
    direction: [f64; 3],
    offset: f64,
}

impl Floor {
    #[allow(clippy::too_many_arguments)]
    fn add_shape(
        &mut self,
        document: &ProjectDocument,
        assets_root: &Path,
        snapshot: &ProjectSnapshot,
        implementation: &str,
        parameters: &[project::Parameter],
        transform: Mat4,
        up: [f64; 3],
        cache: &mut MeshBoundsCache,
    ) {
        if implementation == "plymesh" {
            let Some(asset) = mesh_asset(parameters) else {
                return;
            };
            self.meshes.push(PlacedMesh {
                bound: f64::NEG_INFINITY,
                asset,
                direction: linear_transpose_times(transform, up),
                offset: dot(up, transform.transform_point([0., 0., 0.])),
            });
        } else if let Some(value) = shape_lowest(
            document,
            assets_root,
            snapshot,
            implementation,
            parameters,
            transform,
            up,
            cache,
        ) {
            self.lower(value);
        }
    }

    fn lower(&mut self, value: f64) {
        self.lowest = Some(self.lowest.map_or(value, |current| current.min(value)));
    }

    fn lowest(
        mut self,
        document: &ProjectDocument,
        assets_root: &Path,
        snapshot: &ProjectSnapshot,
        cache: &mut MeshBoundsCache,
    ) -> Option<f64> {
        let mut meshes = std::mem::take(&mut self.meshes);
        let assets: BTreeSet<_> = meshes.iter().map(|mesh| mesh.asset).collect();
        let paths = if assets.is_empty() {
            BTreeMap::new()
        } else {
            snapshot
                .folder_asset_paths(assets_root, assets)
                .unwrap_or_default()
        };
        let boxes: BTreeMap<_, _> = paths
            .iter()
            .filter_map(|(asset, path)| Some((*asset, mesh_box(document, path, *asset, cache)?)))
            .collect();
        meshes.retain_mut(|mesh| {
            let Some([min, max]) = boxes.get(&mesh.asset) else {
                return false;
            };
            let corner = std::array::from_fn(|i| {
                if mesh.direction[i] < 0. {
                    max[i]
                } else {
                    min[i]
                }
            });
            mesh.bound = dot(mesh.direction, corner) + mesh.offset;
            true
        });
        meshes.sort_by(|a, b| a.bound.total_cmp(&b.bound));
        // Take the mesh that may reach lowest and measure all its copies, so
        // that no file is read twice.
        while let Some(asset) = meshes.first().map(|mesh| mesh.asset) {
            let points = mesh_points(&paths[&asset]).unwrap_or_default();
            for mesh in meshes.iter().filter(|mesh| mesh.asset == asset) {
                if self.lowest.is_some_and(|lowest| lowest <= mesh.bound) {
                    break;
                }
                if let Some(value) = points
                    .iter()
                    .map(|point| dot(mesh.direction, *point))
                    .reduce(f64::min)
                {
                    self.lower(value + mesh.offset);
                }
            }
            let lowest = self.lowest;
            meshes.retain(|mesh| {
                mesh.asset != asset && lowest.is_none_or(|lowest| mesh.bound < lowest)
            });
        }
        self.lowest
    }
}

/// The shapes of an instanced definition, measured in world space through
/// the instance's transform. A nested instance composes its own local
/// transform into the world matrix it passes down.
#[allow(clippy::too_many_arguments)]
fn definition_floor(
    document: &ProjectDocument,
    assets_root: &Path,
    snapshot: &ProjectSnapshot,
    evaluated: &project::EvaluatedScene,
    definition: ResourceId,
    instance_world: Mat4,
    up: [f64; 3],
    cache: &mut MeshBoundsCache,
    floor: &mut Floor,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(scope) = document
        .resources
        .get(&definition)
        .and_then(|resource| resource.definition_scope)
    else {
        return;
    };
    let mut stack = vec![scope];
    while let Some(id) = stack.pop() {
        let Some(node) = document.definition_nodes.get(&id) else {
            continue;
        };
        if !node.active {
            continue;
        }
        let Some(state) = evaluated.nodes.get(&id) else {
            continue;
        };
        let world = instance_world.compose(state.transform);
        match &node.data {
            project::NodeKind::Scope { children, .. } => {
                stack.extend(children.iter().copied());
            }
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation,
                parameters,
                ..
            } => {
                floor.add_shape(
                    document,
                    assets_root,
                    snapshot,
                    implementation,
                    parameters,
                    world,
                    up,
                    cache,
                );
            }
            project::NodeKind::Instance { definition } => {
                definition_floor(
                    document,
                    assets_root,
                    snapshot,
                    evaluated,
                    *definition,
                    world,
                    up,
                    cache,
                    floor,
                    depth + 1,
                );
            }
            _ => {}
        }
    }
}

/// Move a shape preset's view so its look-at point lies on the scene
/// floor. `make_body` then rests the shape's own bottom on that point;
/// both view points move together so the eye distance (and therefore the
/// created size) is unchanged.
pub(super) fn ground_created_shape(
    session: &project::ProjectSession,
    assets_root: &Path,
    cache: &mut MeshBoundsCache,
    edit: &dto::ProjectEdit,
) -> Option<dto::ProjectEdit> {
    let dto::ProjectEdit::CreatePreset {
        preset,
        view: Some(view),
        ..
    } = edit
    else {
        return None;
    };
    let preset = project::presets::builtin(project::ResourceId(*preset))?;
    if preset.category != "shape" {
        return None;
    }
    let floor = scene_floor(session, assets_root, cache).unwrap_or(0.);
    let snapshot = session.snapshot();
    let scene = snapshot.scene_view().ok()?;
    let up = scene.scene.coordinate_system.up_vector();
    // Move the whole view so its look-at point lies on the floor. The
    // eye moves with it, so the eye distance (and the created size) is
    // unchanged; `make_body` then rests the shape's bottom on look_at.
    let current = (0..3)
        .map(|axis| view.look_at[axis] * up[axis])
        .sum::<f64>();
    let shift = up.map(|axis| axis * (floor - current));
    if shift.iter().all(|value| *value == 0.) {
        return None;
    }
    let mut edit = edit.clone();
    if let dto::ProjectEdit::CreatePreset {
        view: Some(view_out),
        ..
    } = &mut edit
    {
        for point in [&mut view_out.position, &mut view_out.look_at] {
            for (axis, value) in point.iter_mut().enumerate() {
                *value += shift[axis];
            }
        }
    }
    Some(edit)
}

/// Lowest point of a definition along `direction`, in the definition's
/// own coordinates (`direction` need not be unit length).
#[cfg(test)]
fn definition_lowest(
    document: &ProjectDocument,
    assets_root: &Path,
    snapshot: &ProjectSnapshot,
    definition: ResourceId,
    direction: [f64; 3],
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let scene = snapshot.scene_view().ok()?;
    let evaluated = project::evaluate(&scene).ok()?;
    lowest_in(
        document,
        assets_root,
        snapshot,
        &evaluated,
        definition,
        direction,
        cache,
    )
}

fn lowest_in(
    document: &ProjectDocument,
    assets_root: &Path,
    snapshot: &ProjectSnapshot,
    evaluated: &project::EvaluatedScene,
    definition: ResourceId,
    direction: [f64; 3],
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let scope = document.resources.get(&definition)?.definition_scope?;
    let mut lowest = None::<f64>;
    let mut stack = vec![scope];
    while let Some(id) = stack.pop() {
        let Some(node) = document.definition_nodes.get(&id) else {
            continue;
        };
        // Export skips inactive nodes and their subtrees.
        if !node.active {
            continue;
        }
        match &node.data {
            project::NodeKind::Scope { children, .. } => stack.extend(children.iter().copied()),
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation,
                parameters,
                ..
            } => {
                let Some(state) = evaluated.nodes.get(&id) else {
                    continue;
                };
                if let Some(value) = shape_lowest(
                    document,
                    assets_root,
                    snapshot,
                    implementation,
                    parameters,
                    state.transform,
                    direction,
                    cache,
                ) {
                    lowest = Some(lowest.map_or(value, |lowest| lowest.min(value)));
                }
            }
            _ => {}
        }
    }
    lowest.filter(|value| value.is_finite())
}

#[allow(clippy::too_many_arguments)]
fn shape_lowest(
    document: &ProjectDocument,
    assets_root: &Path,
    snapshot: &ProjectSnapshot,
    implementation: &str,
    parameters: &[project::Parameter],
    transform: Mat4,
    direction: [f64; 3],
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let parameter = |name: &str| parameters.iter().find(|p| p.name == name);
    let float = |name: &str, default: f64| match parameter(name).map(|p| &p.values) {
        Some(project::ParameterValues::Floats(values)) => match values.first() {
            Some(project::FloatValue::Finite(value)) => *value,
            _ => default,
        },
        _ => default,
    };
    // Measure in the shape's own space: d·(T p) = (Tᵀd)·p + d·t.
    let local = linear_transpose_times(transform, direction);
    let offset = dot(direction, transform.transform_point([0., 0., 0.]));
    let phi_max = float("phimax", 360.).clamp(0., 360.).to_radians();
    let local_min = match implementation {
        "sphere" => {
            let radius = float("radius", 1.);
            let z_min = float("zmin", -radius).clamp(-radius, radius);
            let z_max = float("zmax", radius).clamp(-radius, radius);
            let (z_min, z_max) = (z_min.min(z_max), z_min.max(z_max));
            let length = dot(local, local).sqrt();
            // The full sphere's support point, when the clipping keeps it.
            let support = (length > 0.)
                .then(|| local.map(|v| -radius * v / length))
                .filter(|p| p[2] >= z_min && p[2] <= z_max && azimuth(*p) <= phi_max);
            // shortcut: a sampled clipped surface may sit up to ~1e-3 of the
            // radius high; solve the boundary arcs exactly if that shows.
            let samples = (0..=32).flat_map(|i| {
                let z = z_min + (z_max - z_min) * i as f64 / 32.;
                let ring = (radius * radius - z * z).max(0.).sqrt();
                ring_points(ring, z, phi_max)
            });
            support
                .into_iter()
                .chain(samples)
                .map(|p| dot(local, p))
                .reduce(f64::min)
        }
        "cylinder" => {
            let radius = float("radius", 1.);
            let (z_min, z_max) = (float("zmin", -1.), float("zmax", 1.));
            ring_points(radius, z_min, phi_max)
                .chain(ring_points(radius, z_max, phi_max))
                .map(|p| dot(local, p))
                .reduce(f64::min)
        }
        "disk" => {
            let height = float("height", 0.);
            ring_points(float("radius", 1.), height, phi_max)
                .chain(ring_points(float("innerradius", 0.), height, phi_max))
                .map(|p| dot(local, p))
                .reduce(f64::min)
        }
        "plymesh" => {
            let asset = mesh_asset(parameters)?;
            mesh_lowest(document, assets_root, snapshot, asset, local, cache)
        }
        _ => {
            let values: Vec<f64> = match &parameter("P")?.values {
                project::ParameterValues::Floats(values) => values
                    .iter()
                    .filter_map(|v| match v {
                        project::FloatValue::Finite(x) => Some(*x),
                        _ => None,
                    })
                    .collect(),
                project::ParameterValues::Array {
                    asset,
                    encoding: project::ArrayEncoding::F64Le,
                    count,
                } => {
                    let bytes =
                        std::fs::read(snapshot.folder_asset_path(assets_root, *asset).ok()?)
                            .ok()?;
                    if bytes.len() as u64 != count.checked_mul(8)? {
                        return None;
                    }
                    bytes
                        .chunks_exact(8)
                        .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap()))
                        .collect()
                }
                _ => return None,
            };
            values
                .chunks_exact(3)
                .map(|p| dot(local, [p[0], p[1], p[2]]))
                .reduce(f64::min)
        }
    }?;
    Some(local_min + offset)
}

/// Points around a circle of `radius` at height `z`, from 0 to `phi_max`.
fn ring_points(radius: f64, z: f64, phi_max: f64) -> impl Iterator<Item = [f64; 3]> {
    (0..=256).map(move |i| {
        let phi = phi_max * i as f64 / 256.;
        [radius * phi.cos(), radius * phi.sin(), z]
    })
}

fn azimuth(p: [f64; 3]) -> f64 {
    let phi = p[1].atan2(p[0]);
    if phi < 0. {
        phi + std::f64::consts::TAU
    } else {
        phi
    }
}

fn mesh_asset(parameters: &[project::Parameter]) -> Option<AssetId> {
    match &parameters.iter().find(|p| p.name == "filename")?.values {
        project::ParameterValues::Assets(ids) => ids.first().copied(),
        _ => None,
    }
}

fn mesh_points(path: &Path) -> Option<Vec<[f64; 3]>> {
    Some(
        match mesh::decode(&std::fs::read(path).ok()?).ok()?.positions {
            mesh::Positions::F32(points) => points.into_iter().map(|p| p.map(f64::from)).collect(),
            mesh::Positions::F64(points) => points,
        },
    )
}

fn mesh_box(
    document: &ProjectDocument,
    path: &Path,
    asset: AssetId,
    cache: &mut MeshBoundsCache,
) -> Option<[[f64; 3]; 2]> {
    let sha256 = &document.assets.get(&asset)?.sha256;
    if let Some(corners) = cache.boxes.get(sha256) {
        return Some(*corners);
    }
    let corners = mesh_points(path)?
        .into_iter()
        .map(|p| [p, p])
        .reduce(|[min, max], [p, _]| {
            [
                std::array::from_fn(|i| min[i].min(p[i])),
                std::array::from_fn(|i| max[i].max(p[i])),
            ]
        })?;
    cache.boxes.insert(sha256.clone(), corners);
    Some(corners)
}

/// The lowest vertex along a mesh-local direction. Box corners would
/// overshoot once the direction is not along an axis.
fn mesh_lowest(
    document: &ProjectDocument,
    assets_root: &Path,
    snapshot: &ProjectSnapshot,
    asset: AssetId,
    direction: [f64; 3],
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let record = document.assets.get(&asset)?;
    let key = (record.sha256.clone(), direction.map(f64::to_bits));
    if let Some(lowest) = cache.lowest.get(&key) {
        return Some(*lowest);
    }
    let lowest = mesh_points(&snapshot.folder_asset_path(assets_root, asset).ok()?)?
        .into_iter()
        .map(|p| dot(direction, p))
        .reduce(f64::min)?;
    cache.lowest.insert(key, lowest);
    Some(lowest)
}

/// `Lᵀ v` for the linear part `L` of a row-major affine matrix.
fn linear_transpose_times(matrix: Mat4, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|column| (0..3).map(|row| v[row] * matrix.0[row * 4 + column]).sum())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::{Asset, AssetId, Parameter, ParameterValues, Resource, ResourceKind};

    #[test]
    fn a_centred_mesh_definition_reaches_down_by_half_its_height() {
        assert_eq!(measure(&fixture(true, false, false), up_y()), Some(-1.));
    }

    #[test]
    fn z_up_uses_the_z_extent() {
        assert_eq!(
            measure(&fixture(true, false, false), [0., 0., 1.]),
            Some(-1.)
        );
    }

    #[test]
    fn a_definition_with_its_origin_at_the_bottom_stays() {
        assert_eq!(measure(&fixture(false, false, false), up_y()), Some(0.));
    }

    #[test]
    fn a_transformed_node_moves_the_box() {
        assert_eq!(measure(&fixture(true, true, false), up_y()), Some(2.));
    }

    #[test]
    fn a_sphere_counts_its_radius() {
        assert_eq!(measure(&fixture(false, false, true), up_y()), Some(-0.5));
    }

    #[test]
    fn an_empty_definition_has_no_lowest_point() {
        assert_eq!(measure(&empty_fixture(), up_y()), None);
    }

    #[test]
    fn the_mesh_is_decoded_once() {
        let (temp, document, _store, snapshot) = fixture(true, false, false);
        let mut cache = MeshBoundsCache::default();
        let definition = definition_id(&document);
        assert_eq!(
            definition_lowest(
                &document,
                &temp.path().join("project/Assets"),
                &snapshot,
                definition,
                up_y(),
                &mut cache
            ),
            Some(-1.)
        );
        assert_eq!(
            definition_lowest(
                &document,
                &temp.path().join("project/Assets"),
                &snapshot,
                definition,
                up_y(),
                &mut cache
            ),
            Some(-1.)
        );
        assert_eq!(cache.len(), 1);
    }

    /// The triangle's box has a corner at the origin that no vertex holds:
    /// rotated, the vertices stay 0.707 up while that corner stays at 0.
    #[test]
    fn a_rotated_mesh_counts_its_vertices_not_its_box() {
        let triangle = vec![[1., 0., 0.], [0., 1., 0.], [1., 1., 0.]];
        let rotate = project::TransformOperation::Rotate {
            degrees: 45.,
            axis: [0., 0., 1.],
        };
        let lowest = measure(&build(Shape::Mesh(triangle), vec![rotate], vec![]), up_y());
        let expected = std::f64::consts::FRAC_1_SQRT_2;
        assert!((lowest.unwrap() - expected).abs() < 1e-12, "{lowest:?}");
    }

    /// Turned copies of one mesh: the floor is the lowest vertex of all of
    /// them.
    #[test]
    fn a_floor_under_many_turned_meshes_is_their_lowest_vertex() {
        let triangle = vec![[1., 0., 0.], [0., 1., 0.], [1., 1., 0.]];
        let (temp, document, _store, snapshot) = build(Shape::Mesh(triangle), vec![], vec![]);
        let assets_root = temp.path().join("project/Assets");
        let asset = *document.assets.keys().next().unwrap();
        let parameters = [Parameter {
            value_type: "string".into(),
            name: "filename".into(),
            color_space: Default::default(),
            values: ParameterValues::Assets(vec![asset]),
        }];
        let mut cache = MeshBoundsCache::default();
        let mut floor = Floor::default();
        let mut expected = f64::INFINITY;
        for i in 0..100 {
            let transform = Mat4::translation(0., i as f64 * 0.01, 0.).compose(Mat4::rotation(
                i as f64 * 7.,
                0.,
                0.,
                1.,
            ));
            floor.add_shape(
                &document,
                &assets_root,
                &snapshot,
                "plymesh",
                &parameters,
                transform,
                up_y(),
                &mut cache,
            );
            for point in [[1., 0., 0.], [0., 1., 0.], [1., 1., 0.]] {
                expected = expected.min(transform.transform_point(point)[1]);
            }
        }
        let lowest = floor
            .lowest(&document, &assets_root, &snapshot, &mut cache)
            .unwrap();
        assert!((lowest - expected).abs() < 1e-12, "{lowest} {expected}");
    }

    /// A Z-up hemisphere (zmin 0) already rests on its origin.
    #[test]
    fn a_clipped_sphere_counts_only_what_it_keeps() {
        let hemisphere = Shape::Other(
            "sphere",
            vec![
                Parameter::floats("radius", [1.]),
                Parameter::floats("zmin", [0.]),
            ],
        );
        let lowest = measure(&build(hemisphere, vec![], vec![]), [0., 0., 1.]).unwrap();
        assert!(lowest.abs() < 1e-12, "{lowest}");
        let full = Shape::Other("sphere", vec![Parameter::floats("radius", [1.])]);
        assert_eq!(
            measure(&build(full, vec![], vec![]), [0., 0., 1.]),
            Some(-1.)
        );
    }

    /// pbrt-v4's cylinder spans z -1 to 1 unless told otherwise.
    #[test]
    fn a_default_cylinder_reaches_its_zmin() {
        let cylinder = Shape::Other("cylinder", vec![]);
        let lowest = measure(&build(cylinder, vec![], vec![]), [0., 0., 1.]);
        assert_eq!(lowest, Some(-1.));
    }

    /// Export skips an inactive shape, so it cannot hold the drop up.
    #[test]
    fn an_inactive_shape_is_not_measured() {
        let mut hidden = project::Node::new(
            "Hidden",
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: vec![Parameter::floats("radius", [5.])],
                pose: None,
            },
        );
        hidden.active = false;
        let sphere = Shape::Other("sphere", vec![Parameter::floats("radius", [0.5])]);
        assert_eq!(
            measure(&build(sphere, vec![], vec![hidden]), up_y()),
            Some(-0.5)
        );
    }

    fn up_y() -> [f64; 3] {
        [0., 1., 0.]
    }

    fn measure(
        input: &(
            tempfile::TempDir,
            project::ProjectDocument,
            project::ProjectStore,
            project::ProjectSnapshot,
        ),
        up: [f64; 3],
    ) -> Option<f64> {
        let (temp, document, _store, snapshot) = input;
        definition_lowest(
            document,
            &temp.path().join("project/Assets"),
            snapshot,
            definition_id(document),
            up,
            &mut MeshBoundsCache::default(),
        )
    }

    fn definition_id(document: &project::ProjectDocument) -> project::ResourceId {
        *document
            .resources
            .keys()
            .next()
            .expect("fixture has a definition")
    }

    type Fixture = (
        tempfile::TempDir,
        project::ProjectDocument,
        project::ProjectStore,
        project::ProjectSnapshot,
    );

    fn fixture(centred: bool, translated: bool, sphere: bool) -> Fixture {
        let shape = if sphere {
            Shape::Other("sphere", vec![Parameter::floats("radius", [0.5])])
        } else if centred {
            Shape::Mesh(cube(-1.))
        } else {
            Shape::Mesh(cube(0.))
        };
        let prefix = if translated {
            vec![project::TransformOperation::Translate([0., 3., 0.])]
        } else {
            vec![]
        };
        build(shape, prefix, vec![])
    }

    enum Shape {
        Mesh(Vec<[f64; 3]>),
        Other(&'static str, Vec<Parameter>),
    }

    /// A 2-unit cube from `bottom` up in Y, centred in X and Z.
    fn cube(bottom: f64) -> Vec<[f64; 3]> {
        (0..8)
            .map(|i| {
                [
                    if i & 1 == 0 { -1. } else { 1. },
                    bottom + if i & 2 == 0 { 0. } else { 2. },
                    if i & 4 == 0 { -1. } else { 1. },
                ]
            })
            .collect()
    }

    /// One definition: `prefix` transforms, then the shape, then `extra`
    /// nodes after it.
    fn build(
        shape: Shape,
        prefix: Vec<project::TransformOperation>,
        extra: Vec<project::Node>,
    ) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let mut document = project::ProjectDocument::new("Bounds");
        let definition_id = project::ResourceId::new();
        let asset_id = AssetId::new();
        let sphere = matches!(shape, Shape::Other(..));
        let mesh_bytes = if let Shape::Mesh(positions) = &shape {
            let mut bytes = Vec::new();
            let positions = positions.clone();
            let triangles = if positions.len() == 8 {
                vec![
                    [0, 1, 2],
                    [1, 3, 2],
                    [4, 6, 5],
                    [5, 6, 7],
                    [0, 4, 1],
                    [1, 4, 5],
                    [2, 3, 6],
                    [3, 7, 6],
                    [0, 2, 4],
                    [2, 6, 4],
                    [1, 5, 3],
                    [3, 5, 7],
                ]
            } else {
                vec![[0, 1, 2]]
            };
            mesh::encode(
                &mesh::Mesh {
                    positions: mesh::Positions::F64(positions),
                    triangles,
                    ..mesh::Mesh::default()
                },
                &mut bytes,
            )
            .unwrap();
            bytes
        } else {
            Vec::new()
        };
        let mut children = Vec::new();
        let mut definition_nodes = Vec::new();
        let (implementation, mut shape_parameters) = match shape {
            Shape::Other(implementation, parameters) => (implementation, parameters),
            Shape::Mesh(_) => ("plymesh", Vec::new()),
        };
        if !sphere {
            use sha2::Digest;
            let sha256 = format!("{:x}", sha2::Sha256::digest(&mesh_bytes));
            let asset = Asset {
                id: asset_id,
                location: "Meshes/Test.mesh".into(),
                media_type: mesh::MEDIA_TYPE.into(),
                sha256,
                size: mesh_bytes.len() as u64,
                origin: None,

                references: Vec::new(),
            };
            document.assets.insert(asset_id, asset.clone());
            shape_parameters = vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: Default::default(),
                values: ParameterValues::Assets(vec![asset_id]),
            }];
        }
        let shape_node = project::Node::new(
            "Shape",
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation: implementation.into(),
                parameters: shape_parameters,
                pose: None,
            },
        );
        for operation in prefix {
            let node = project::Node::new(
                "Transform",
                project::NodeKind::State {
                    operation: project::StateOperation::Transform(operation),
                },
            );
            children.push(node.id);
            definition_nodes.push(node);
        }
        children.push(shape_node.id);
        definition_nodes.push(shape_node);
        for node in extra {
            children.push(node.id);
            definition_nodes.push(node);
        }
        let scope = project::Node::new(
            "Definition",
            project::NodeKind::Scope {
                scope: project::ScopeKind::ObjectDefinition,
                children,
                owned_object: None,
                parent_camera: None,
            },
        );
        let scope_id = scope.id;
        definition_nodes.push(scope);
        document
            .definition_nodes
            .extend(definition_nodes.into_iter().map(|node| (node.id, node)));
        document.resources.insert(
            definition_id,
            Resource {
                id: definition_id,
                label: "Definition".into(),
                location: "Objects/Test.object".into(),
                edition: project::Revision::initial(),
                kind: ResourceKind::ObjectDefinition,
                texture_value_type: None,
                implementation: String::new(),
                parameters: Vec::new(),
                definition_scope: Some(scope_id),
                declared_in: None,
                origin: None,
            },
        );
        let store_path = temp.path().join("project");
        let session = project::ProjectSession::new(document).unwrap();
        let mut store = project::ProjectStore::create_folder(
            &store_path,
            session.document().id,
            "Bounds",
            project::Revision::initial(),
        )
        .unwrap();
        if !sphere {
            let project::ProjectStore::Folder(folder) = &mut store else {
                unreachable!()
            };
            folder
                .import_asset(
                    &session.document().assets[&asset_id],
                    mesh_bytes.as_slice(),
                    || false,
                )
                .unwrap();
        }
        let snapshot = session.snapshot();
        (temp, session.document().clone(), store, snapshot)
    }

    fn empty_fixture() -> (
        tempfile::TempDir,
        project::ProjectDocument,
        project::ProjectStore,
        project::ProjectSnapshot,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let mut document = project::ProjectDocument::new("Empty");
        let scope = project::Node::new(
            "Definition",
            project::NodeKind::Scope {
                scope: project::ScopeKind::ObjectDefinition,
                children: Vec::new(),
                owned_object: None,
                parent_camera: None,
            },
        );
        let scope_id = scope.id;
        document.definition_nodes.insert(scope.id, scope);
        let definition = Resource {
            id: project::ResourceId::new(),
            label: "Definition".into(),
            location: "Objects/Empty.object".into(),
            edition: project::Revision::initial(),
            kind: ResourceKind::ObjectDefinition,
            texture_value_type: None,
            implementation: String::new(),
            parameters: Vec::new(),
            definition_scope: Some(scope_id),
            declared_in: None,
            origin: None,
        };
        document.resources.insert(definition.id, definition);
        let session = project::ProjectSession::new(document.clone()).unwrap();
        let store = project::ProjectStore::create_folder(
            &temp.path().join("project"),
            document.id,
            "Empty",
            project::Revision::initial(),
        )
        .unwrap();
        (temp, document, store, session.snapshot())
    }
}
