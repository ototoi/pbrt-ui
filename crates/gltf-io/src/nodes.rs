use crate::axis::BasisChange;
use project::*;
use std::collections::{BTreeMap, BTreeSet};

/// Nodes built for one imported scene (or for the whole document when the
/// glTF has no scenes), plus the shape nodes each source node produced.
pub struct BuiltNodes {
    pub roots: Vec<NodeId>,
    pub nodes: BTreeMap<NodeId, Node>,
    pub node_map: BTreeMap<usize, NodeId>,
    pub shapes: BTreeMap<usize, Vec<NodeId>>,
}

pub fn build_nodes(
    document: &gltf::Document,
    mesh_assets: &BTreeMap<(usize, usize), AssetId>,
    material_ids: &BTreeMap<usize, ResourceId>,
    warn: &mut Vec<ImportDiagnostic>,
    basis: &BasisChange,
) -> BuiltNodes {
    let roots = document
        .scenes()
        .next()
        .map(|scene| scene.nodes().map(|n| n.index()).collect::<Vec<_>>())
        .unwrap_or_else(|| root_nodes(document));
    build_scene(document, roots, mesh_assets, material_ids, warn, basis)
}

/// Builds `roots` and their descendants with one shared id map, so skin
/// joints can name nodes from any root of the same scene.
pub fn build_scene(
    document: &gltf::Document,
    roots: Vec<usize>,
    mesh_assets: &BTreeMap<(usize, usize), AssetId>,
    material_ids: &BTreeMap<usize, ResourceId>,
    warn: &mut Vec<ImportDiagnostic>,
    basis: &BasisChange,
) -> BuiltNodes {
    let mut nodes = BTreeMap::new();
    let mut node_map = BTreeMap::new();
    let mut shapes = BTreeMap::new();
    let mut state = NodeBuildState {
        nodes: &mut nodes,
        node_map: &mut node_map,
        shapes: &mut shapes,
        ancestors: Vec::new(),
    };
    let root_ids = roots
        .into_iter()
        .filter_map(|index| {
            build_node_below(
                document,
                index,
                mesh_assets,
                material_ids,
                warn,
                &mut state,
                basis,
            )
        })
        .collect();
    drop(state);
    BuiltNodes {
        roots: root_ids,
        nodes,
        node_map,
        shapes,
    }
}

pub(crate) fn final_names(document: &gltf::Document) -> BTreeMap<usize, String> {
    let source_names = document
        .nodes()
        .map(|node| {
            (
                node.index(),
                node.name()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut roots = document
        .scenes()
        .flat_map(|s| s.nodes().map(|n| n.index()))
        .collect::<Vec<_>>();
    let mut seen_roots = BTreeSet::new();
    roots.retain(|index| seen_roots.insert(*index));
    if roots.is_empty() {
        let child_nodes = document
            .nodes()
            .flat_map(|node| node.children().map(|child| child.index()))
            .collect::<std::collections::BTreeSet<_>>();
        roots = document
            .nodes()
            .map(|node| node.index())
            .filter(|index| !child_nodes.contains(index))
            .collect();
    }
    let mut sibling_groups = vec![roots];
    for node in document.nodes() {
        let mut seen = BTreeSet::new();
        sibling_groups.push(
            node.children()
                .map(|child| child.index())
                .filter(|index| seen.insert(*index))
                .collect(),
        );
    }
    let mut result = BTreeMap::new();
    for siblings in sibling_groups {
        let mut counts = BTreeMap::<String, usize>::new();
        for &index in &siblings {
            let unnamed = format!("Node_{index}");
            let base = source_names
                .get(&index)
                .and_then(Option::as_deref)
                .unwrap_or(&unnamed);
            *counts.entry(base.to_owned()).or_default() += 1;
        }
        let mut used = counts
            .iter()
            .filter(|(_, count)| **count == 1)
            .map(|(name, _)| name.clone())
            .collect::<std::collections::BTreeSet<_>>();
        for index in siblings {
            let unnamed = format!("Node_{index}");
            let base = source_names
                .get(&index)
                .and_then(Option::as_deref)
                .unwrap_or(&unnamed);
            let name = if counts.get(base).copied().unwrap_or(0) > 1 {
                let mut candidate = format!("{base}_{index}");
                let mut collision = 1;
                while used.contains(&candidate) {
                    candidate = format!("{base}_{index}_{collision}");
                    collision += 1;
                }
                used.insert(candidate.clone());
                candidate
            } else {
                base.to_owned()
            };
            result.insert(index, name);
        }
    }
    result
}

fn root_nodes(document: &gltf::Document) -> Vec<usize> {
    let children = document
        .nodes()
        .flat_map(|n| n.children().map(|c| c.index()))
        .collect::<BTreeSet<_>>();
    document
        .nodes()
        .map(|n| n.index())
        .filter(|i| !children.contains(i))
        .collect()
}

#[cfg(test)]
pub fn build_node(
    document: &gltf::Document,
    index: usize,
    meshes: &BTreeMap<(usize, usize), AssetId>,
    materials: &BTreeMap<usize, ResourceId>,
    warn: &mut Vec<ImportDiagnostic>,
    nodes: &mut BTreeMap<NodeId, Node>,
    node_map: &mut BTreeMap<usize, NodeId>,
) -> Option<NodeId> {
    let mut shapes = BTreeMap::new();
    let mut state = NodeBuildState {
        nodes,
        node_map,
        shapes: &mut shapes,
        ancestors: Vec::new(),
    };
    build_node_below(
        document,
        index,
        meshes,
        materials,
        warn,
        &mut state,
        &BasisChange::identity(),
    )
}

/// glTF node depth that still fits the project's scope depth (256) together
/// with the definition root and each primitive's scope; it also bounds the
/// recursion.
const MAX_NODE_DEPTH: usize = 240;

struct NodeBuildState<'a> {
    nodes: &'a mut BTreeMap<NodeId, Node>,
    node_map: &'a mut BTreeMap<usize, NodeId>,
    shapes: &'a mut BTreeMap<usize, Vec<NodeId>>,
    ancestors: Vec<usize>,
}

/// `ancestors` holds the glTF node indices above `index`; a node that is its
/// own ancestor (a cycle, which validation does not catch) is cut.
fn build_node_below(
    document: &gltf::Document,
    index: usize,
    meshes: &BTreeMap<(usize, usize), AssetId>,
    materials: &BTreeMap<usize, ResourceId>,
    warn: &mut Vec<ImportDiagnostic>,
    state: &mut NodeBuildState<'_>,
    basis: &BasisChange,
) -> Option<NodeId> {
    if state.ancestors.len() >= MAX_NODE_DEPTH {
        warn.push(warning(
            "gltf_node_too_deep",
            "Nodes nested deeper than the project allows were cut.",
        ));
        return None;
    }
    if state.ancestors.contains(&index) {
        warn.push(warning(
            "gltf_node_cycle",
            "A node that contains itself was cut from the hierarchy.",
        ));
        return None;
    }
    let source = document.nodes().nth(index)?;
    let (mut children, shape_ids) = own_children(
        &source,
        document,
        meshes,
        materials,
        warn,
        state.nodes,
        basis,
    );
    state.shapes.insert(index, shape_ids);
    state.ancestors.push(index);
    for child in source.children() {
        if let Some(id) = build_node_below(
            document,
            child.index(),
            meshes,
            materials,
            warn,
            state,
            basis,
        ) {
            children.push(state.nodes.remove(&id).unwrap());
        }
    }
    state.ancestors.pop();
    let id = finish_node(&source, children, state.nodes);
    if let gltf::scene::Transform::Decomposed {
        translation,
        rotation,
        scale,
    } = source.transform()
        && let Some(node) = state.nodes.get_mut(&id)
    {
        let (translation, rotation, scale) = basis.trs(
            translation.map(|v| v as f64),
            rotation.map(|v| v as f64),
            scale.map(|v| v as f64),
        );
        node.base_trs = Some(project::BaseTrs {
            translation,
            rotation,
            scale,
        });
    }
    state.node_map.insert(index, id);
    Some(id)
}

/// The node's transform, light and primitives: everything but its child
/// nodes. Kept out of the recursive function so each level's stack frame
/// stays small (deep hierarchies overflowed it in debug builds).
#[inline(never)]
fn own_children(
    source: &gltf::Node<'_>,
    document: &gltf::Document,
    meshes: &BTreeMap<(usize, usize), AssetId>,
    materials: &BTreeMap<usize, ResourceId>,
    warn: &mut Vec<ImportDiagnostic>,
    nodes: &mut BTreeMap<NodeId, Node>,
    basis: &BasisChange,
) -> (Vec<Node>, Vec<NodeId>) {
    let mut children = Vec::new();
    let mut shape_ids = Vec::new();
    let transform = source.transform();
    let base_trs = match &transform {
        gltf::scene::Transform::Matrix { matrix: _ } => None,
        gltf::scene::Transform::Decomposed {
            translation,
            rotation,
            scale,
        } => {
            let (translation, rotation, scale) = basis.trs(
                translation.map(|v| v as f64),
                rotation.map(|v| v as f64),
                scale.map(|v| v as f64),
            );
            Some(project::BaseTrs {
                translation,
                rotation,
                scale,
            })
        }
    };
    let transform = transform.matrix();
    let matrix = [
        transform[0][0] as f64,
        transform[1][0] as f64,
        transform[2][0] as f64,
        transform[3][0] as f64,
        transform[0][1] as f64,
        transform[1][1] as f64,
        transform[2][1] as f64,
        transform[3][1] as f64,
        transform[0][2] as f64,
        transform[1][2] as f64,
        transform[2][2] as f64,
        transform[3][2] as f64,
        transform[0][3] as f64,
        transform[1][3] as f64,
        transform[2][3] as f64,
        transform[3][3] as f64,
    ];
    let matrix = basis.conjugate(matrix);
    if matrix != identity() {
        let mut transform = Node::new(
            "Transform",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Concat(matrix)),
            },
        );
        transform.base_trs = base_trs;
        children.push(transform);
    }
    if let Some(camera) = source.camera() {
        let (implementation, parameters) = match camera.projection() {
            gltf::camera::Projection::Perspective(projection) => (
                "perspective",
                vec![Parameter::floats(
                    "fov",
                    [projection.yfov().to_degrees() as f64],
                )],
            ),
            gltf::camera::Projection::Orthographic(projection) => (
                "orthographic",
                vec![Parameter::floats(
                    "screenwindow",
                    [
                        -(projection.xmag() as f64),
                        projection.xmag() as f64,
                        -(projection.ymag() as f64),
                        projection.ymag() as f64,
                    ],
                )],
            ),
        };
        // Own scope, so the flip does not mirror the node's meshes, lights or children.
        // The flip is the camera's local frame, so the basis change applies
        // on its left (C·Z), not as a node-matrix conjugation.
        let camera_children = [
            Node::new(
                "Camera Z flip",
                NodeKind::State {
                    operation: StateOperation::Transform(TransformOperation::Concat(
                        basis.local_frame([
                            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
                        ]),
                    )),
                },
            ),
            Node::new(
                camera.name().unwrap_or("Camera"),
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    implementation: implementation.into(),
                    parameters,
                    pose: None,
                },
            ),
        ];
        children.push(Node::new(
            "Camera",
            NodeKind::Scope {
                scope: ScopeKind::Attribute,
                children: camera_children.iter().map(|n| n.id).collect(),
                owned_object: None,
                parent_camera: None,
            },
        ));
        for child in camera_children {
            nodes.insert(child.id, child);
        }
    }
    if let Some(light) = source.light() {
        // glTF gives candela (point, spot) or lux (directional); pbrt's
        // scale is radiometric, 683 lm/W apart.
        let photometric_scale = |intensity: f32| intensity as f64 / 683.;
        let (implementation, mut params) = match light.kind() {
            gltf::khr_lights_punctual::Kind::Point => (
                "point",
                vec![
                    rgb("I", light.color()),
                    Parameter::floats("scale", [photometric_scale(light.intensity())]),
                ],
            ),
            gltf::khr_lights_punctual::Kind::Directional => (
                "distant",
                vec![
                    rgb("L", light.color()),
                    Parameter::floats("scale", [photometric_scale(light.intensity())]),
                ],
            ),
            gltf::khr_lights_punctual::Kind::Spot {
                inner_cone_angle,
                outer_cone_angle,
            } => (
                "spot",
                vec![
                    rgb("I", light.color()),
                    Parameter::floats("scale", [photometric_scale(light.intensity())]),
                    Parameter::floats("coneangle", [outer_cone_angle.to_degrees() as f64]),
                    Parameter::floats(
                        "conedelta",
                        [(outer_cone_angle - inner_cone_angle).to_degrees() as f64],
                    ),
                    point3("from", basis.point([0., 0., 0.])),
                    point3("to", basis.point([0., 0., -1.])),
                ],
            ),
        };
        if implementation == "distant" {
            params.extend([
                point3("from", basis.point([0., 0., 0.])),
                point3("to", basis.point([0., 0., -1.])),
            ]);
        }
        children.push(Node::new(
            "Light",
            NodeKind::Entity {
                entity: EntityKind::Light,
                implementation: implementation.into(),
                parameters: params,
                pose: None,
            },
        ));
    }
    if let Some(gltf_mesh) = source.mesh() {
        for primitive in gltf_mesh.primitives() {
            let Some(asset) = meshes.get(&(gltf_mesh.index(), primitive.index())).copied() else {
                continue;
            };
            let mut primitive_children = Vec::new();
            let explicit_material = document.as_json().meshes[gltf_mesh.index()].primitives
                [primitive.index()]
            .material
            .as_ref()
            .map(|index| index.value());
            // No index means glTF's default material (keyed usize::MAX).
            if let Some(material) = materials
                .get(&explicit_material.unwrap_or(usize::MAX))
                .copied()
            {
                primitive_children.push(Node::new(
                    "Material",
                    NodeKind::State {
                        operation: StateOperation::Material(MaterialBinding::Resource(material)),
                    },
                ));
            }
            let parameters = vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Assets(vec![asset]),
            }];
            let shape = Node::new(
                "Shape",
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    implementation: "plymesh".into(),
                    parameters,
                    pose: None,
                },
            );
            let mut shape = shape;
            let source_weights = document.as_json().nodes[source.index()].weights.clone();
            let mesh_weights = document.as_json().meshes[gltf_mesh.index()].weights.clone();
            let defaults = source_weights.or(mesh_weights);
            if let Some(weights) = defaults {
                let target_count = primitive.morph_targets().len();
                if weights.len() == target_count && weights.iter().all(|value| value.is_finite()) {
                    shape.morph_weights = Some(weights);
                } else {
                    warn.push(warning(
                        "gltf_morph_weights_invalid",
                        "Morph weight count or value is invalid; default weights were skipped.",
                    ));
                    if target_count > 0 {
                        shape.morph_weights = Some(vec![0.0; target_count]);
                    }
                }
            } else if primitive.morph_targets().len() > 0 {
                shape.morph_weights = Some(vec![0.0; primitive.morph_targets().len()]);
            }
            shape_ids.push(shape.id);
            primitive_children.push(shape);
            children.push(Node::new(
                "Primitive",
                NodeKind::Scope {
                    scope: ScopeKind::Attribute,
                    children: primitive_children.iter().map(|n| n.id).collect(),
                    owned_object: None,
                    parent_camera: None,
                },
            ));
            for child in primitive_children {
                nodes.insert(child.id, child);
            }
        }
    }
    (children, shape_ids)
}

#[inline(never)]
fn finish_node(
    source: &gltf::Node<'_>,
    children: Vec<Node>,
    nodes: &mut BTreeMap<NodeId, Node>,
) -> NodeId {
    let mut label = source.name().unwrap_or("Node").to_owned();
    if label.is_empty() {
        label = "Node".to_owned();
    }
    let node = Node::new(
        label,
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: children.iter().map(|n| n.id).collect(),
            owned_object: None,
            parent_camera: None,
        },
    );
    for child in children {
        nodes.insert(child.id, child);
    }
    let id = node.id;
    nodes.insert(id, node);
    id
}

fn identity() -> [f64; 16] {
    [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ]
}
fn rgb(name: &str, color: [f32; 3]) -> Parameter {
    Parameter {
        value_type: "rgb".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Floats(
            color
                .into_iter()
                .map(|v| FloatValue::Finite(v as f64))
                .collect(),
        ),
    }
}
fn point3(name: &str, value: [f64; 3]) -> Parameter {
    Parameter {
        value_type: "point3".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Floats(value.into_iter().map(FloatValue::Finite).collect()),
    }
}
fn warning(code: &str, message: &str) -> ImportDiagnostic {
    ImportDiagnostic::warning(code, message, None)
}

pub fn object_definition(
    label: String,
    roots: Vec<NodeId>,
    _nodes: &mut BTreeMap<NodeId, Node>,
) -> (Resource, Node) {
    // The basis change is baked into the nodes and meshes themselves, so
    // the definition root stays the identity.
    let children = roots;
    let root = Node::new(
        label.clone(),
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children,
            owned_object: None,
            parent_camera: None,
        },
    );
    let resource = Resource {
        id: ResourceId::new(),
        label,
        location: String::new(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: Vec::new(),
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    (resource, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_trs_hint_survives_without_an_emitted_transform_node() {
        let gltf =
            gltf::Gltf::from_slice(br#"{"asset":{"version":"2.0"},"nodes":[{"name":"Animated"}]}"#)
                .unwrap();
        let mut nodes = BTreeMap::new();
        let id = build_node(
            &gltf.document,
            0,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut Vec::new(),
            &mut nodes,
            &mut BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            nodes[&id].base_trs,
            Some(project::BaseTrs {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            })
        );
        assert!(
            matches!(nodes[&id].data, NodeKind::Scope { ref children, .. } if children.is_empty())
        );
    }
}
