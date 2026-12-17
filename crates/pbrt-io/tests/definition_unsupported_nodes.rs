use pbrt_io::{
    ImportOptions, export_project, export_warnings, import_project, program_from_project,
};
use project::{EntityKind, Node, NodeKind, ProjectSession};

fn imported(
    temp: &tempfile::TempDir,
    source: &str,
) -> (project::ProjectSession, project::ProjectStore) {
    let source_path = temp.path().join("source.pbrt");
    std::fs::write(&source_path, source).unwrap();
    let (store, session) = import_project(
        &source_path,
        &temp.path().join("project"),
        &ImportOptions::default(),
        || false,
    )
    .unwrap();
    (session, store)
}

const CAMERA: &str = "Camera \"perspective\" \"float fov\" [40]\nFilm \"rgb\" \"integer xresolution\" [16] \"integer yresolution\" [16]\n";

#[test]
fn lights_in_definitions_are_left_out_with_one_warning() {
    let temp = tempfile::tempdir().unwrap();
    let source = format!(
        "{CAMERA}WorldBegin\nObjectBegin \"Thing\"\nLightSource \"point\" \"rgb I\" [1 1 1]\nShape \"sphere\" \"float radius\" [1]\nObjectEnd\nObjectInstance \"Thing\"\nObjectInstance \"Thing\"\nWorldEnd\n"
    );
    let (session, store) = imported(&temp, &source);
    let exported = export_project(
        &session.snapshot(),
        &store,
        &temp.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(exported).unwrap();
    let begin = text.find("ObjectBegin").unwrap();
    let end = text.find("ObjectEnd").unwrap();
    assert!(!text[begin..end].contains("LightSource"));
    assert!(!text.contains("LightSource"));
    let warnings = export_warnings(&session.snapshot()).unwrap();
    let skipped = warnings
        .iter()
        .filter(|warning| warning.code == "object_definition_nodes_skipped")
        .collect::<Vec<_>>();
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].message.contains("light"));

    let program =
        program_from_project(&session.snapshot(), &store, &Default::default(), || false).unwrap();
    assert!(
        !program
            .directives
            .iter()
            .any(|directive| directive.name == "LightSource")
    );
}

#[test]
fn area_lights_in_definitions_are_left_out_and_the_shape_stays() {
    let temp = tempfile::tempdir().unwrap();
    let source = format!(
        "{CAMERA}WorldBegin\nObjectBegin \"Thing\"\nAreaLightSource \"diffuse\" \"rgb L\" [1 1 1]\nShape \"sphere\" \"float radius\" [1]\nObjectEnd\nObjectInstance \"Thing\"\nWorldEnd\n"
    );
    let (session, store) = imported(&temp, &source);
    let exported = export_project(
        &session.snapshot(),
        &store,
        &temp.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(exported).unwrap();
    assert!(!text.contains("AreaLightSource"));
    assert!(text.contains("Shape \"sphere\""));
    assert!(
        export_warnings(&session.snapshot())
            .unwrap()
            .iter()
            .any(|warning| warning.code == "object_definition_nodes_skipped"
                && warning.message.contains("area light"))
    );
}

#[test]
fn definition_cameras_are_omitted_but_world_lights_are_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let source = format!(
        "{CAMERA}WorldBegin\nObjectBegin \"Thing\"\nCamera \"perspective\" \"float fov\" [20]\nShape \"sphere\" \"float radius\" [1]\nObjectEnd\nObjectInstance \"Thing\"\nLightSource \"point\" \"rgb I\" [1 1 1]\nWorldEnd\n"
    );
    let (session, store) = imported(&temp, &source);
    let mut document = session.document().clone();
    let definition = document
        .resources
        .values()
        .find(|resource| resource.kind == project::ResourceKind::ObjectDefinition)
        .unwrap()
        .definition_scope
        .unwrap();
    let camera = Node::new(
        "Definition camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![],
            pose: None,
        },
    );
    let NodeKind::Scope { children, .. } =
        &mut document.definition_nodes.get_mut(&definition).unwrap().data
    else {
        unreachable!()
    };
    children.push(camera.id);
    document.definition_nodes.insert(camera.id, camera);
    let session = ProjectSession::new(document).unwrap();
    let definition_cameras = session
        .document()
        .definition_nodes
        .values()
        .filter(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    ..
                }
            )
        })
        .count();
    assert_eq!(definition_cameras, 1);
    let exported = export_project(
        &session.snapshot(),
        &store,
        &temp.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(exported).unwrap();
    assert_eq!(text.matches("Camera \"perspective\"").count(), 1);
    assert!(text.contains("LightSource \"point\""));
    let warning = export_warnings(&session.snapshot())
        .unwrap()
        .into_iter()
        .find(|warning| warning.code == "object_definition_nodes_skipped")
        .unwrap();
    assert!(warning.message.contains("camera"));
}

/// The preview keeps an inactive node with an Animator, since an active key
/// may turn it on; keys never reach definition nodes, so an inactive shape
/// inside an object definition stays out of the preview.
#[test]
fn the_preview_keeps_inactive_animated_scene_nodes_but_not_definition_nodes() {
    let temp = tempfile::tempdir().unwrap();
    let source = format!(
        "{CAMERA}WorldBegin\nObjectBegin \"Thing\"\nShape \"sphere\" \"float radius\" [1]\nShape \"cylinder\"\nObjectEnd\nObjectInstance \"Thing\"\nShape \"disk\"\nWorldEnd\n"
    );
    let (session, store) = imported(&temp, &source);
    let mut document = session.document().clone();
    let animated = |node: &mut Node| {
        node.active = false;
        node.animator = Some(project::Animator {
            binding: node.label.clone(),
        });
    };
    let implementation = |node: &Node, name: &str| matches!(&node.data, NodeKind::Entity { entity: EntityKind::Shape, implementation, .. } if implementation == name);
    for node in document.definition_nodes.values_mut() {
        if implementation(node, "sphere") {
            animated(node);
        }
    }
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    for node in scene.nodes.values_mut() {
        if implementation(node, "disk") {
            animated(node);
        }
    }
    let session = ProjectSession::new(document).unwrap();
    let program =
        program_from_project(&session.snapshot(), &store, &Default::default(), || false).unwrap();
    let shapes = program
        .directives
        .iter()
        .filter(|directive| directive.name == "Shape")
        .flat_map(|directive| directive.positional_tokens.clone())
        .collect::<Vec<_>>();
    assert!(
        shapes.iter().any(|shape| shape.contains("disk")),
        "{shapes:?}"
    );
    assert!(
        shapes.iter().any(|shape| shape.contains("cylinder")),
        "{shapes:?}"
    );
    assert!(
        !shapes.iter().any(|shape| shape.contains("sphere")),
        "{shapes:?}"
    );
}
