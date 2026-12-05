//! PR 6a: PBRT import folds equal shutter samples into static transforms
//! and refuses genuinely animated input.
use pbrt_io::{Error, ImportOptions, export_project, import_project, parse_unresolved};
use project::*;

fn shape_world(document: &ProjectDocument) -> project::math::Mat4 {
    let view = document.default_scene_view().unwrap();
    let evaluated = evaluate(&view).unwrap();
    let shape = view
        .scene
        .nodes
        .values()
        .find(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    ..
                }
            )
        })
        .unwrap();
    evaluated.nodes[&shape.id].start
}

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn write_scene(source: &std::path::Path, text: &str) {
    std::fs::write(source, text).unwrap();
}

fn assert_no_legacy_state(document: &ProjectDocument) {
    for node in document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .chain(document.definition_nodes.values())
    {
        if let NodeKind::State { operation } = &node.data {
            assert!(
                !matches!(
                    operation,
                    StateOperation::ActiveTransform(_) | StateOperation::TransformTimes(_)
                ),
                "unexpected legacy state node: {operation:?}"
            );
        }
    }
}

#[test]
fn equal_start_and_end_samples_fold_into_static_transforms() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("equal.pbrt");
    write_scene(
        &source,
        "WorldBegin\n\
         ActiveTransform StartTime\n\
         Translate 1 2 3\n\
         ActiveTransform EndTime\n\
         Translate 1 2 3\n\
         ActiveTransform All\n\
         Shape \"sphere\" \"float radius\" [1]\n",
    );
    let document = parse_unresolved(&source, &ImportOptions::default()).unwrap();
    assert_no_legacy_state(&document);
    let scene = document.scenes.values().next().unwrap();
    let shape = scene
        .nodes
        .values()
        .find(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    ..
                }
            )
        })
        .unwrap();
    let view = document.default_scene_view().unwrap();
    let evaluated = evaluate(&view).unwrap();
    assert_eq!(
        evaluated.nodes[&shape.id].start,
        project::math::Mat4::translation(1.0, 2.0, 3.0)
    );
}

#[test]
fn equal_camera_samples_become_a_static_pose() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("camera.pbrt");
    write_scene(
        &source,
        "ActiveTransform StartTime\n\
         LookAt 0 0 5 0 0 0 0 1 0\n\
         ActiveTransform EndTime\n\
         LookAt 0 0 5 0 0 0 0 1 0\n\
         ActiveTransform All\n\
         Camera \"perspective\"\n\
         WorldBegin\n\
         Shape \"sphere\"\n",
    );
    let destination = temp.path().join("project");
    let (_store, session) =
        import_project(&source, &destination, &ImportOptions::default(), || false).unwrap();
    assert_no_legacy_state(session.document());
    let scene = session.document().scenes.values().next().unwrap();
    let camera = scene
        .nodes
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
        .unwrap();
    let NodeKind::Entity {
        pose: Some(pose), ..
    } = &camera.data
    else {
        panic!("camera has no pose")
    };
    assert_eq!(pose.start, pose.end);
}

#[test]
fn samples_that_converge_before_the_shape_fold_to_the_start_sample() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("converge.pbrt");
    write_scene(
        &source,
        "WorldBegin\n\
         ActiveTransform StartTime\n\
         Translate 1 0 0\n\
         ActiveTransform EndTime\n\
         Translate 2 0 0\n\
         ActiveTransform All\n\
         Identity\n\
         Shape \"sphere\"\n",
    );
    let document = parse_unresolved(&source, &ImportOptions::default()).unwrap();
    assert_no_legacy_state(&document);
    assert_eq!(shape_world(&document), project::math::Mat4::identity());
}

#[test]
fn folded_static_transforms_survive_an_export_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("roundtrip.pbrt");
    write_scene(
        &source,
        "WorldBegin\n\
         ActiveTransform StartTime\n\
         Translate 1 2 3\n\
         ActiveTransform EndTime\n\
         Translate 1 2 3\n\
         ActiveTransform All\n\
         Shape \"sphere\" \"float radius\" [1]\n",
    );
    let (store, session) = import_project(
        &source,
        &temp.path().join("project"),
        &ImportOptions::default(),
        || false,
    )
    .unwrap();
    let before = shape_world(session.document());
    let exported = export_project(
        &session.snapshot(),
        &store,
        &temp.path().join("bundle"),
        || false,
    )
    .unwrap();
    let (_store, reimported) = import_project(
        &exported,
        &temp.path().join("reimported"),
        &ImportOptions::default(),
        || false,
    )
    .unwrap();
    assert_no_legacy_state(reimported.document());
    assert_eq!(shape_world(reimported.document()), before);
}

#[test]
fn differing_samples_fail_the_import_with_the_source_location() {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("project");
    let source = fixture("animated-transform.pbrt");
    let error = match import_project(&source, &destination, &ImportOptions::default(), || false) {
        Ok(_) => panic!("animated input unexpectedly imported"),
        Err(error) => error,
    };
    match &error {
        Error::AnimatedTransformUnsupported { path, line, .. } => {
            assert!(path.ends_with("animated-transform.pbrt"), "{path}");
            assert_eq!(*line, 8);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(error.to_string().contains("animated_transform_unsupported"));
    assert!(!destination.exists());
}
