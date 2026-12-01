use project::{AssetId, ProjectDocument, ProjectSnapshot, ResourceId};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct MeshBoundsCache(HashMap<String, ([f64; 3], [f64; 3])>);

impl MeshBoundsCache {
    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// Lift each viewport drop of an object definition so its lowest point,
/// not its origin, lands where the drop was aimed. The snapshot is only
/// taken when a transaction holds such a drop: every gizmo step goes
/// through apply.
pub(super) fn rest_dropped_instances(
    active: &mut super::ActiveProject,
    edits: &[protocol::project::ProjectEdit],
) -> Vec<protocol::project::ProjectEdit> {
    use protocol::project::ProjectEdit;
    let is_drop = |edit: &ProjectEdit| {
        matches!(edit, ProjectEdit::CreatePreset { preset, definition: Some(_), view: Some(_), .. }
            if *preset == project::presets::INSTANCE_OBJECT.id.0)
    };
    let mut edits = edits.to_vec();
    if !edits.iter().any(is_drop) {
        return edits;
    }
    let snapshot = active.session.snapshot();
    let document = active.session.document();
    let assets_root = active
        .asset_root
        .as_deref()
        .map(std::path::PathBuf::from)
        .or_else(|| {
            active
                .path
                .as_deref()
                .map(|path| std::path::Path::new(path).join("Assets"))
        })
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let up = active
        .session
        .active_scene()
        .and_then(|scene| document.scenes.get(&scene))
        .map(|scene| scene.coordinate_system.up_vector())
        .unwrap_or([0., 1., 0.]);
    for edit in &mut edits {
        if let ProjectEdit::CreatePreset {
            preset,
            definition: Some(definition),
            view: Some(view),
            ..
        } = edit
            && *preset == project::presets::INSTANCE_OBJECT.id.0
            && let Some(lowest) = definition_lowest(
                document,
                &assets_root,
                &snapshot,
                ResourceId(*definition),
                up,
                &mut active.mesh_bounds,
            )
        {
            for (coordinate, up_component) in view.look_at.iter_mut().zip(up) {
                *coordinate -= up_component * lowest;
            }
        }
    }
    edits
}

pub(crate) fn definition_lowest(
    document: &ProjectDocument,
    assets_root: &std::path::Path,
    snapshot: &ProjectSnapshot,
    definition: ResourceId,
    up: [f64; 3],
    cache: &mut MeshBoundsCache,
) -> Option<f64> {
    let resource = document.resources.get(&definition)?;
    let scope = resource.definition_scope?;
    let scene = snapshot.scene_view().ok()?;
    let evaluated = project::evaluate(&scene).ok()?;
    let mut lowest = f64::INFINITY;
    let mut found = false;
    let mut visit = |id: project::NodeId| {
        let node = document.definition_nodes.get(&id)?;
        let project::NodeKind::Entity {
            entity: project::EntityKind::Shape,
            implementation,
            parameters,
            ..
        } = &node.data
        else {
            return None;
        };
        let state = evaluated.nodes.get(&id)?;
        let transform = state.start;
        let parameter = |name: &str| parameters.iter().find(|p| p.name == name);
        let float = |name: &str, default: f64| {
            parameter(name)
                .and_then(|p| match &p.values {
                    project::ParameterValues::Floats(v) => v.first().map(|v| match v {
                        project::FloatValue::Finite(x) => *x,
                        _ => default,
                    }),
                    _ => None,
                })
                .unwrap_or(default)
        };
        let bounds = match implementation.as_str() {
            "sphere" => {
                let radius = float("radius", 1.);
                let center = transform.transform_point([0., 0., 0.]);
                let projected = (0..3)
                    .map(|column| {
                        let value = (0..3)
                            .map(|row| up[row] * transform.0[row * 4 + column])
                            .sum::<f64>();
                        value * value
                    })
                    .sum::<f64>()
                    .sqrt()
                    * radius;
                Some((dot(up, center) - projected, true))
            }
            "cylinder" | "disk" => {
                let radius = float("radius", 1.);
                let z_min = if implementation == "disk" {
                    0.
                } else {
                    float("zmin", 0.)
                };
                let z_max = if implementation == "disk" {
                    0.
                } else {
                    float("zmax", 1.)
                };
                let radial_x = (0..3)
                    .map(|row| up[row] * transform.0[row * 4])
                    .sum::<f64>();
                let radial_y = (0..3)
                    .map(|row| up[row] * transform.0[row * 4 + 1])
                    .sum::<f64>();
                let radial_extent = radius.abs() * radial_x.hypot(radial_y);
                let z_points = [
                    transform.transform_point([0., 0., z_min]),
                    transform.transform_point([0., 0., z_max]),
                ];
                Some((
                    z_points
                        .iter()
                        .map(|point| dot(up, *point) - radial_extent)
                        .fold(f64::INFINITY, f64::min),
                    true,
                ))
            }
            "plymesh" => {
                let asset = parameter("filename").and_then(|p| match &p.values {
                    project::ParameterValues::Assets(ids) => ids.first().copied(),
                    _ => None,
                })?;
                let (min, max) = cached_mesh_bounds(document, assets_root, snapshot, asset, cache)?;
                Some((
                    box_corners(min, max)
                        .into_iter()
                        .map(|p| dot(up, transform.transform_point(p)))
                        .fold(f64::INFINITY, f64::min),
                    true,
                ))
            }
            _ => {
                let values = parameter("P").and_then(|p| match &p.values {
                    project::ParameterValues::Floats(values) => Some(
                        values
                            .iter()
                            .filter_map(|v| match v {
                                project::FloatValue::Finite(x) => Some(*x),
                                _ => None,
                            })
                            .collect::<Vec<_>>(),
                    ),
                    project::ParameterValues::Array {
                        asset,
                        encoding: project::ArrayEncoding::F64Le,
                        count,
                    } => {
                        let bytes =
                            std::fs::read(snapshot.folder_asset_path(assets_root, *asset).ok()?)
                                .ok()?;
                        (bytes.len() as u64 == count.checked_mul(8)?).then(|| {
                            bytes
                                .chunks_exact(8)
                                .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap()))
                                .collect()
                        })
                    }
                    _ => None,
                })?;
                let points = values
                    .chunks_exact(3)
                    .map(|p| [p[0], p[1], p[2]])
                    .collect::<Vec<_>>();
                if points.is_empty() {
                    return None;
                }
                Some((
                    points
                        .iter()
                        .map(|p| dot(up, transform.transform_point(*p)))
                        .fold(f64::INFINITY, f64::min),
                    true,
                ))
            }
        }?;
        Some((bounds.0, bounds.1))
    };
    fn walk(
        document: &ProjectDocument,
        id: project::NodeId,
        visit: &mut impl FnMut(project::NodeId) -> Option<(f64, bool)>,
        lowest: &mut f64,
        found: &mut bool,
    ) {
        let Some(node) = document.definition_nodes.get(&id) else {
            return;
        };
        if let Some(value) = visit(id) {
            *lowest = lowest.min(value.0);
            *found |= value.1;
        }
        if let project::NodeKind::Scope { children, .. } = &node.data {
            for child in children {
                walk(document, *child, visit, lowest, found);
            }
        }
    }
    walk(document, scope, &mut visit, &mut lowest, &mut found);
    (found && lowest.is_finite()).then_some(lowest)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn box_corners(min: [f64; 3], max: [f64; 3]) -> [[f64; 3]; 8] {
    std::array::from_fn(|i| {
        [
            if i & 1 == 0 { min[0] } else { max[0] },
            if i & 2 == 0 { min[1] } else { max[1] },
            if i & 4 == 0 { min[2] } else { max[2] },
        ]
    })
}

fn cached_mesh_bounds(
    document: &ProjectDocument,
    assets_root: &std::path::Path,
    snapshot: &ProjectSnapshot,
    asset: AssetId,
    cache: &mut MeshBoundsCache,
) -> Option<([f64; 3], [f64; 3])> {
    let record = document.assets.get(&asset)?;
    if let Some(bounds) = cache.0.get(&record.sha256) {
        return Some(*bounds);
    }
    let path = snapshot.folder_asset_path(assets_root, asset).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let mesh = mesh::decode(&bytes).ok()?;
    let positions = match mesh.positions {
        mesh::Positions::F32(points) => points
            .into_iter()
            .map(|p| p.map(f64::from))
            .collect::<Vec<_>>(),
        mesh::Positions::F64(points) => points,
    };
    let first = *positions.first()?;
    let bounds = positions
        .iter()
        .skip(1)
        .fold((first, first), |(mut min, mut max), point| {
            for i in 0..3 {
                min[i] = min[i].min(point[i]);
                max[i] = max[i].max(point[i]);
            }
            (min, max)
        });
    cache.0.insert(record.sha256.clone(), bounds);
    Some(bounds)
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

    fn fixture(
        centred: bool,
        translated: bool,
        sphere: bool,
    ) -> (
        tempfile::TempDir,
        project::ProjectDocument,
        project::ProjectStore,
        project::ProjectSnapshot,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let mut document = project::ProjectDocument::new("Bounds");
        let definition_id = project::ResourceId::new();
        let asset_id = AssetId::new();
        let mesh_bytes = if !sphere {
            let mut bytes = Vec::new();
            let positions = if centred {
                vec![
                    [-1., -1., -1.],
                    [1., -1., -1.],
                    [-1., 1., -1.],
                    [1., 1., -1.],
                    [-1., -1., 1.],
                    [1., -1., 1.],
                    [-1., 1., 1.],
                    [1., 1., 1.],
                ]
            } else {
                vec![
                    [-1., 0., -1.],
                    [1., 0., -1.],
                    [-1., 2., -1.],
                    [1., 2., -1.],
                    [-1., 0., 1.],
                    [1., 0., 1.],
                    [-1., 2., 1.],
                    [1., 2., 1.],
                ]
            };
            mesh::encode(
                &mesh::Mesh {
                    positions: mesh::Positions::F64(positions),
                    triangles: vec![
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
                    ],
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
        let mut shape_parameters = if sphere {
            vec![Parameter::floats("radius", [0.5])]
        } else {
            Vec::new()
        };
        let implementation = if sphere { "sphere" } else { "plymesh" };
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
            };
            document.assets.insert(asset_id, asset.clone());
            shape_parameters = vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: Default::default(),
                values: ParameterValues::Assets(vec![asset_id]),
            }];
        }
        let shape = project::Node::new(
            "Shape",
            project::NodeKind::Entity {
                entity: project::EntityKind::Shape,
                implementation: implementation.into(),
                parameters: shape_parameters,
                pose: None,
            },
        );
        children.push(shape.id);
        definition_nodes.push(shape);
        if translated {
            let translate = project::Node::new(
                "Translate",
                project::NodeKind::State {
                    operation: project::StateOperation::Transform(
                        project::TransformOperation::Translate([0., 3., 0.]),
                    ),
                },
            );
            children.insert(0, translate.id);
            definition_nodes.push(translate);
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
