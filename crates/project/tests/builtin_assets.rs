use project::*;
use std::fs;

fn referenced_cube_document() -> ProjectDocument {
    let mut document = ProjectDocument::new("Built-in");
    let shape = Node::new(
        "Cube",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: Default::default(),
                values: ParameterValues::Assets(vec![builtin_assets::CUBE_MESH.id]),
            }],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.push(shape.id);
    scene.nodes.insert(shape.id, shape);
    document.assets.insert(
        builtin_assets::CUBE_MESH.id,
        builtin_assets::CUBE_MESH.record(),
    );
    document
}

fn has_builtin_files(path: &std::path::Path) -> bool {
    fs::read_dir(path)
        .map(|entries| {
            entries.flatten().any(|entry| {
                entry.file_name().to_string_lossy().contains("@builtin")
                    || entry.file_name().to_string_lossy()
                        == format!("{}.mesh", builtin_assets::CUBE_MESH.sha256)
                    || (entry.path().is_dir() && has_builtin_files(&entry.path()))
            })
        })
        .unwrap_or(false)
}

#[test]
fn a_saved_builtin_cube_reopens_clean_without_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project");
    let document = referenced_cube_document();
    let session = ProjectSession::new(document).unwrap();
    let mut store = ProjectStore::create_folder(
        &path,
        session.document().id,
        "Built-in",
        Revision::initial(),
    )
    .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    assert!(!has_builtin_files(&path.join("Assets")));
    let mut reopened_session = ProjectSession::new(store.read_document().unwrap()).unwrap();
    assert_eq!(
        reopened_session
            .document()
            .assets
            .get(&builtin_assets::CUBE_MESH.id),
        Some(&builtin_assets::CUBE_MESH.record())
    );
    reopened_session.mark_saved(&receipt).unwrap();
    assert!(!reopened_session.is_dirty());
    let _ = receipt;
}

#[test]
fn save_as_copies_no_builtin_files() {
    let temp = tempfile::tempdir().unwrap();
    let document = referenced_cube_document();
    let session = ProjectSession::new(document).unwrap();
    let source_path = temp.path().join("source");
    let source = FolderStore::create_v4(
        &source_path,
        session.document().id,
        "Built-in",
        Revision::initial(),
    )
    .unwrap();
    let destination = temp.path().join("copy");
    let (store, _) = source
        .save_as_snapshot_cancellable(&destination, &session.snapshot(), || false)
        .unwrap();
    assert!(!has_builtin_files(&destination.join("Assets")));
    drop(store);
}
