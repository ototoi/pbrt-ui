use project::*;
use std::sync::Arc;

fn camera() -> Node {
    Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![],
            pose: None,
        },
    )
}

fn definition(children: Vec<Node>) -> ProjectDocument {
    let mut document = ProjectDocument::new("Camera definition");
    let root = Node::new(
        "Definition",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: children.iter().map(|node| node.id).collect(),
            owned_object: None,
            parent_camera: None,
        },
    );
    let resource = Resource {
        id: ResourceId::new(),
        label: "Definition".into(),
        location: "Objects/Definition.object".into(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: vec![],
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    document.folders.insert("Objects".into());
    document.resources.insert(resource.id, resource);
    document.definition_nodes.insert(root.id, root);
    for child in children {
        document.definition_nodes.insert(child.id, child);
    }
    document
}

#[test]
fn definitions_may_hold_cameras() {
    assert!(definition(vec![camera()]).validate().is_ok());
}

#[test]
fn world_cameras_still_belong_to_options() {
    let mut document = ProjectDocument::new("World camera");
    let camera = camera();
    let scene = Arc::make_mut(
        document
            .scenes
            .get_mut(&document.default_scene.unwrap())
            .unwrap(),
    );
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.push(camera.id);
    scene.nodes.insert(camera.id, camera);
    assert!(document.validate().is_err());
}

#[test]
fn render_camera_cannot_be_a_definition_camera() {
    let document = definition(vec![camera()]);
    let id = document
        .definition_nodes
        .values()
        .find(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    ..
                }
            )
        })
        .unwrap()
        .id;
    let mut document = document;
    let scene = Arc::make_mut(
        document
            .scenes
            .get_mut(&document.default_scene.unwrap())
            .unwrap(),
    );
    scene.render_camera = Some(id);
    assert!(document.validate().is_err());
}
