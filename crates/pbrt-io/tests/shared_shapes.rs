use pbrt_io::{export_project, import_project};
use project::*;
use std::fs;

const PLY: &str = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";

const SCENE: &str = r#"WorldBegin
MakeNamedMaterial "red" "string type" ["diffuse"] "rgb reflectance" [ 1 0 0 ]
AttributeBegin
Translate 0 0 0
Shape "plymesh" "string filename" ["tri.ply"]
AttributeEnd
AttributeBegin
Translate 2 0 0
Shape "plymesh" "string filename" ["tri.ply"]
AttributeEnd
AttributeBegin
Translate 4 0 0
NamedMaterial "red"
Shape "plymesh" "string filename" ["tri.ply"]
AttributeEnd
AttributeBegin
AreaLightSource "diffuse"
Translate 0 2 0
Shape "plymesh" "string filename" ["tri.ply"]
Translate 2 0 0
Shape "plymesh" "string filename" ["tri.ply"]
AttributeEnd
"#;

fn count(text: &str, directive: &str) -> usize {
    text.lines()
        .filter(|line| line.trim_start().starts_with(directive))
        .count()
}

/// The same mesh and material placed twice is written once as an object;
/// a shape with another material, or under an area light, stays in place.
#[test]
fn repeated_shapes_export_as_one_object() {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("tri.ply"), PLY).unwrap();
    fs::write(home.path().join("scene.pbrt"), SCENE).unwrap();
    let (store, session) = import_project(
        &home.path().join("scene.pbrt"),
        &home.path().join("project"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let destination = home.path().join("export");
    let scene = export_project(&session.snapshot(), &store, &destination, None, || false).unwrap();
    let text = fs::read_to_string(&scene).unwrap();
    assert_eq!(count(&text, "ObjectBegin"), 1, "{text}");
    assert_eq!(
        count(&text, "ObjectInstance \"shared-shape-1\""),
        2,
        "{text}"
    );
    // One inside the object, the red one, and the two area lights.
    assert_eq!(count(&text, "Shape"), 4, "{text}");

    // The written objects read back as one definition with two instances.
    drop(store);
    let (_, reread) = import_project(
        &scene,
        &home.path().join("reread"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let document = reread.snapshot().document().clone();
    let instances = document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .filter(|node| matches!(node.data, NodeKind::Instance { .. }))
        .count();
    assert_eq!(instances, 2);
}
