//! Evaluation of the canonical ordered model. No PBRT syntax or GPU types.
use crate::{
    math::{Mat4, inverse},
    *,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct GraphicsState {
    pub transform: Mat4,
    pub material: MaterialBinding,
    pub inside_medium: Option<ResourceId>,
    pub outside_medium: Option<ResourceId>,
    pub area_light: Option<NodeId>,
    /// State nodes that set the current material / medium binding, if any.
    pub material_node: Option<NodeId>,
    pub medium_node: Option<NodeId>,
    pub reverse_orientation: bool,
    pub color_space: String,
}
impl Default for GraphicsState {
    fn default() -> Self {
        Self {
            transform: Mat4::identity(),
            material: MaterialBinding::Default,
            inside_medium: None,
            outside_medium: None,
            area_light: None,
            material_node: None,
            medium_node: None,
            reverse_orientation: false,
            color_space: "srgb".into(),
        }
    }
}
impl GraphicsState {
    pub fn apply(&mut self, operation: &TransformOperation) -> Result<()> {
        let matrix = match operation {
            TransformOperation::Identity => Mat4::identity(),
            TransformOperation::Translate(v) => Mat4::translation(v[0], v[1], v[2]),
            TransformOperation::Scale(v) => Mat4::scale(v[0], v[1], v[2]),
            TransformOperation::LookAt(v) => {
                crate::math::look_at(v).ok_or_else(|| invalid("degenerate LookAt"))?
            }
            TransformOperation::Rotate { degrees, axis } => {
                Mat4::rotation(*degrees, axis[0], axis[1], axis[2])
            }
            TransformOperation::Replace(m) | TransformOperation::Concat(m) => Mat4(*m),
        };
        let replace = matches!(
            operation,
            TransformOperation::Identity | TransformOperation::Replace(_)
        );
        self.set(matrix, replace)?;
        Ok(())
    }
    pub fn set(&mut self, matrix: Mat4, replace: bool) -> Result<()> {
        self.transform = if replace {
            matrix
        } else {
            self.transform.compose(matrix)
        };
        if self.transform.0.iter().any(|v| !v.is_finite()) {
            return Err(invalid("evaluated transform overflow"));
        }
        Ok(())
    }

    /// State captured where a resource was declared. Material declarations do
    /// not capture state (r4 applies them at the point of use); their
    /// parameters use the default color space.
    pub fn at_declaration(resource: &Resource) -> GraphicsState {
        let mut state = GraphicsState::default();
        let Some(declared) = &resource.declared_in else {
            return state;
        };
        if let Some(transform) = &declared.transform {
            state.transform = Mat4(transform.start);
        }
        if let Some(graphics) = &declared.graphics {
            state.material = graphics.material.clone();
            state.inside_medium = graphics.inside_medium;
            state.outside_medium = graphics.outside_medium;
            state.reverse_orientation = graphics.reverse_orientation;
            state.color_space = graphics.color_space.clone();
        }
        state
    }
}

#[derive(Clone, Debug)]
pub struct EvaluatedScene {
    /// State after each declaration/operation; scopes store their entry state.
    pub nodes: BTreeMap<NodeId, GraphicsState>,
    /// Transform state immediately before each transform or coordinate reset.
    pub transform_before: BTreeMap<NodeId, GraphicsState>,
    /// State captured at each resource's declaration.
    pub resources: BTreeMap<ResourceId, GraphicsState>,
    /// A scope's world transform after its own leading state run. Kept here so
    /// callers do not replay only part of the evaluator's state semantics.
    pub(crate) scope_world: BTreeMap<NodeId, Mat4>,
}

impl EvaluatedScene {
    /// World transform of a node using the evaluator's own leading-run result.
    pub(crate) fn world_from_node(&self, id: NodeId) -> Option<Mat4> {
        self.scope_world
            .get(&id)
            .copied()
            .or_else(|| self.nodes.get(&id).map(|state| state.transform))
    }
}

pub fn evaluate(view: &SceneView) -> Result<EvaluatedScene> {
    view.document.validate()?;
    evaluate_validated(view)
}

/// `evaluate` for a document the caller has just validated.
pub(crate) fn evaluate_validated(view: &SceneView) -> Result<EvaluatedScene> {
    let mut evaluator = Evaluator {
        view: *view,
        result: EvaluatedScene {
            nodes: BTreeMap::new(),
            transform_before: BTreeMap::new(),
            resources: BTreeMap::new(),
            scope_world: BTreeMap::new(),
        },
        coordinates: BTreeMap::new(),
    };
    let mut state = GraphicsState::default();
    for id in &view.scene.options {
        evaluator.node(*id, &mut state)?;
    }
    if let Some(camera) = view.scene.render_camera {
        let state = evaluator
            .result
            .nodes
            .get(&camera)
            .ok_or_else(|| invalid("render camera is missing from scene options"))?;
        // a camera with a pose decides the coordinate system itself;
        // without one (saved projects) the Options state's inverse applies.
        let transform = match camera_pose(view, camera) {
            Some(pose) => Mat4(pose.start),
            None => inverse(state.transform).ok_or_else(|| invalid("singular camera transform"))?,
        };
        evaluator.coordinates.insert("camera".into(), transform);
    } else {
        evaluator.coordinates.remove("camera");
    }
    state.transform = Mat4::identity();
    evaluator
        .coordinates
        .insert("world".into(), state.transform);
    evaluator.node(view.scene.world, &mut state)?;
    // Object definitions are not part of the world tree any more: evaluate
    // each body from the state captured at its declaration so resource
    // parameters and preview emission see the right color space.
    for resource in view.document.resources.values() {
        let declared = GraphicsState::at_declaration(resource);
        evaluator
            .result
            .resources
            .insert(resource.id, declared.clone());
        if let Some(scope) = resource.definition_scope {
            let mut state = declared;
            evaluator.node(scope, &mut state)?;
        }
    }
    Ok(evaluator.result)
}

/// World matrix of every scene and object-definition node in `view`.
/// A scope's own leading transform run is part of its world matrix, matching
/// `FramePose`'s node convention and the export's skinning pose.
pub fn world_matrices(view: &SceneView) -> Result<BTreeMap<NodeId, Mat4>> {
    let evaluated = evaluate(view)?;
    Ok(world_matrices_from_evaluated(view, &evaluated))
}

/// [`world_matrices`] for an already evaluated scene.
pub fn world_matrices_from_evaluated(
    view: &SceneView,
    evaluated: &EvaluatedScene,
) -> BTreeMap<NodeId, Mat4> {
    view.scene
        .nodes
        .keys()
        .chain(view.document.definition_nodes.keys())
        .filter_map(|id| node_world(view, evaluated, *id).map(|matrix| (*id, matrix)))
        .collect()
}

fn node_world(view: &SceneView, evaluated: &EvaluatedScene, id: NodeId) -> Option<Mat4> {
    view.node(id)?;
    evaluated.world_from_node(id)
}
struct Evaluator<'a> {
    view: SceneView<'a>,
    result: EvaluatedScene,
    coordinates: BTreeMap<String, Mat4>,
}
impl Evaluator<'_> {
    fn node(&mut self, id: NodeId, state: &mut GraphicsState) -> Result<()> {
        let view = self.view;
        match view
            .node(id)
            .map(|node| &node.data)
            .ok_or_else(|| invalid("missing node"))?
        {
            NodeKind::Scope {
                scope,
                children,
                parent_camera,
                ..
            } => {
                // a camera-attached group replaces the transform on
                // entry, on both samples — and, like every attribute scope,
                // restores what came before it on exit, so later siblings
                // keep their ambient. The camera lives in Options, so the
                // group references it instead of parenting.
                let previous = state.clone();
                if let Some(camera) = parent_camera {
                    state.transform = self.referenced_camera_to_world(*camera)?;
                }
                self.result.nodes.insert(id, state.clone());
                let mut leading_state_run = true;
                for child in children {
                    let is_state = matches!(
                        view.node(*child).map(|node| &node.data),
                        Some(NodeKind::State { .. })
                    );
                    if leading_state_run && !is_state {
                        self.result.scope_world.insert(id, state.transform);
                        leading_state_run = false;
                    }
                    self.node(*child, state)?;
                }
                if leading_state_run {
                    self.result.scope_world.insert(id, state.transform);
                }
                match scope {
                    ScopeKind::Attribute | ScopeKind::ObjectDefinition => *state = previous,
                    ScopeKind::Transform => {
                        state.transform = previous.transform;
                    }
                    ScopeKind::World => {}
                }
                return Ok(());
            }
            NodeKind::State { operation } => match operation {
                StateOperation::Transform(op) => {
                    self.result.transform_before.insert(id, state.clone());
                    state.apply(op)?;
                }
                StateOperation::Material(binding) => {
                    state.material = binding.clone();
                    state.material_node = Some(id);
                }
                StateOperation::Medium { inside, outside } => {
                    state.inside_medium = *inside;
                    state.outside_medium = *outside;
                    state.medium_node = Some(id);
                }
                StateOperation::ReverseOrientation => {
                    state.reverse_orientation = !state.reverse_orientation
                }
                StateOperation::ColorSpace(name) => state.color_space = name.clone(),
                StateOperation::DefineCoordinates(name) => {
                    self.coordinates.insert(name.clone(), state.transform);
                }
                StateOperation::UseCoordinates(name) => {
                    self.result.transform_before.insert(id, state.clone());
                    let transform = *self
                        .coordinates
                        .get(name)
                        .ok_or_else(|| invalid("unknown coordinate system"))?;
                    state.set(transform, true)?;
                }
            },
            NodeKind::Entity {
                entity: EntityKind::AreaLight,
                implementation,
                ..
            } => {
                state.area_light = (!implementation.is_empty()).then_some(id);
            }
            NodeKind::Entity {
                entity: EntityKind::Camera,
                ..
            } => {
                let transform = self.camera_to_world(id, state)?;
                self.coordinates.insert("camera".into(), transform);
            }
            _ => {}
        }
        self.result.nodes.insert(id, state.clone());
        Ok(())
    }

    /// The camera's camera-to-world matrix: a pose if the camera carries
    /// one, otherwise the inverse of the transform current at its
    /// declaration.
    fn camera_to_world(&self, camera: NodeId, state: &GraphicsState) -> Result<Mat4> {
        if let Some(pose) = camera_pose(&self.view, camera) {
            return Ok(Mat4(pose.start));
        }
        inverse(state.transform).ok_or_else(|| invalid("singular camera transform"))
    }

    /// A referenced camera's camera-to-world matrix: its pose, or the
    /// inverse of its evaluated Options state when it carries no pose.
    fn referenced_camera_to_world(&self, camera: NodeId) -> Result<Mat4> {
        if let Some(pose) = camera_pose(&self.view, camera) {
            return Ok(Mat4(pose.start));
        }
        let state = self
            .result
            .nodes
            .get(&camera)
            .ok_or_else(|| invalid("camera is missing from scene options"))?;
        inverse(state.transform).ok_or_else(|| invalid("singular camera transform"))
    }
}

/// A camera node's pose, if it carries one.
fn camera_pose(view: &SceneView, camera: NodeId) -> Option<CameraPose> {
    view.node(camera).and_then(|node| match &node.data {
        NodeKind::Entity {
            pose: Some(pose), ..
        } => Some(*pose),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [f64; 16] = [
        1., 0., 0., 1., 0., 1., 0., 2., 0., 0., 1., 3., 0., 0., 0., 1.,
    ];

    fn camera(pose: Option<CameraPose>) -> Node {
        Node::new(
            "Camera",
            NodeKind::Entity {
                entity: EntityKind::Camera,
                implementation: "perspective".into(),
                parameters: Vec::new(),
                pose,
            },
        )
    }

    fn lamp() -> Node {
        Node::new(
            "Lamp",
            NodeKind::Entity {
                entity: EntityKind::Light,
                implementation: "point".into(),
                parameters: Vec::new(),
                pose: None,
            },
        )
    }

    /// A world-level attribute group, optionally attached to a camera.
    fn group(child: Node, parent_camera: Option<NodeId>) -> Node {
        Node::new(
            "Group",
            NodeKind::Scope {
                scope: ScopeKind::Attribute,
                children: vec![child.id],
                owned_object: None,
                parent_camera,
            },
        )
    }

    fn document(camera: Node, group: Node, child: Node) -> ProjectDocument {
        let mut document = ProjectDocument::new("Pose");
        let scene_id = document.default_scene.unwrap();
        let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
        scene.options.push(camera.id);
        scene.render_camera = Some(camera.id);
        let world = scene.world;
        let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data
        else {
            unreachable!()
        };
        children.push(group.id);
        for node in [camera, group, child] {
            scene.nodes.insert(node.id, node);
        }
        document
    }

    fn world_group_of(document: &ProjectDocument) -> NodeId {
        let view = document.default_scene_view().unwrap();
        match &view.scene.nodes[&view.scene.world].data {
            NodeKind::Scope { children, .. } => children[0],
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_pose_camera_decides_the_camera_coordinate_system() {
        // The options resolve to translate ∘ camera; with a pose, the camera
        // coordinate system is the pose itself, not the inverse of that
        // composed stream.
        let pose = CameraPose {
            start: FLAT,
            end: FLAT,
        };
        let camera = camera(Some(pose));
        let camera_id = camera.id;
        let translate = Node::new(
            "Translate",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Translate([9., 0., 0.])),
            },
        );
        let translate_id = translate.id;
        let use_node = Node::new(
            "CoordSysTransform",
            NodeKind::State {
                operation: StateOperation::UseCoordinates("camera".into()),
            },
        );
        let use_id = use_node.id;
        let group = Node::new(
            "Group",
            NodeKind::Scope {
                scope: ScopeKind::Attribute,
                children: vec![use_id],
                owned_object: None,
                parent_camera: None,
            },
        );
        let group_id = group.id;
        let mut document = ProjectDocument::new("Pose");
        let scene_id = document.default_scene.unwrap();
        let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
        scene.options = vec![translate_id, camera_id];
        scene.render_camera = Some(camera_id);
        let world = scene.world;
        let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data
        else {
            unreachable!()
        };
        children.push(group_id);
        for node in [camera, translate, use_node, group] {
            scene.nodes.insert(node.id, node);
        }
        let view = document.default_scene_view().unwrap();
        let evaluated = evaluate(&view).unwrap();
        let state = &evaluated.nodes[&use_id];
        assert_eq!(
            state.transform.0, FLAT,
            "the pose defines the coordinate system"
        );
    }

    #[test]
    fn a_parent_camera_group_enters_at_the_camera_pose() {
        let pose = CameraPose {
            start: [
                1., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 5., 0., 0., 0., 1.,
            ],
            end: [
                1., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 5., 0., 0., 0., 1.,
            ],
        };
        let camera = camera(Some(pose));
        let group_child = lamp();
        let group = group(group_child.clone(), Some(camera.id));
        let group_child_id = group_child.id;
        let document = document(camera, group, group_child);
        let view = document.default_scene_view().unwrap();
        let evaluated = evaluate(&view).unwrap();
        let group_id = world_group_of(&document);
        let state = &evaluated.nodes[&group_id];
        assert_eq!(state.transform.0, pose.start);
        assert_eq!(evaluated.nodes[&group_child_id].transform.0, pose.start);
    }

    #[test]
    fn a_parent_camera_group_restores_the_ambient_on_exit() {
        // The attachment replaces the transform on entry; on exit the
        // group is an ordinary attribute scope, so later world siblings keep
        // the ambient they had — not the pose.
        let pose = CameraPose {
            start: [
                1., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 5., 0., 0., 0., 1.,
            ],
            end: [
                1., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 5., 0., 0., 0., 1.,
            ],
        };
        let camera = camera(Some(pose));
        let group_child = lamp();
        let group = group(group_child.clone(), Some(camera.id));
        let shape = lamp();
        let shape_id = shape.id;
        let document = {
            let mut built = document(camera, group, group_child);
            let scene_id = built.default_scene.unwrap();
            let scene = std::sync::Arc::make_mut(built.scenes.get_mut(&scene_id).unwrap());
            let world = scene.world;
            scene.nodes.insert(shape_id, shape);
            if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data
            {
                children.push(shape_id);
            }
            built
        };
        let view = document.default_scene_view().unwrap();
        let evaluated = evaluate(&view).unwrap();
        let identity = Mat4::identity().0;
        assert_eq!(
            evaluated.nodes[&shape_id].transform.0, identity,
            "the world sibling after the group keeps the ambient"
        );
    }

    #[test]
    fn a_pose_less_reference_falls_back_to_the_options_state() {
        // Saved projects without poses keep working: the group attaches to
        // the inverse of the camera's evaluated Options transform.
        let camera = camera(None);
        let camera_id = camera.id;
        let lamp_node = lamp();
        let group = group(lamp_node.clone(), Some(camera_id));
        let mut document = document(camera, group, lamp_node);
        // A translation before the camera in the Options stream.
        let look_at = Node::new(
            "Translate",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Translate([2., 0., 0.])),
            },
        );
        let scene_id = document.default_scene.unwrap();
        let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
        let index = scene
            .options
            .iter()
            .position(|id| *id == camera_id)
            .unwrap();
        scene.options.insert(index, look_at.id);
        scene.nodes.insert(look_at.id, look_at);
        let view = document.default_scene_view().unwrap();
        let evaluated = evaluate(&view).unwrap();
        let group_id = world_group_of(&document);
        let state = &evaluated.nodes[&group_id];
        let camera_state = &evaluated.nodes[&camera_id];
        assert_eq!(state.transform, inverse(camera_state.transform).unwrap());
    }
}
