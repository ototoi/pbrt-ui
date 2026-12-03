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

#[test]
fn create_cube_references_builtin_and_undo_removes_the_record() {
    let mut session = ProjectSession::new(ProjectDocument::new("Cube")).unwrap();
    let world = session
        .document()
        .scene(session.document().default_scene.unwrap())
        .unwrap()
        .world;
    for _ in 0..2 {
        let change = session
            .apply(
                &session.revision(),
                &[Edit::CreatePreset {
                    preset: presets::SHAPE_CUBE.id,
                    parent: world,
                    after: None,
                    definition: None,
                    node_id: None,
                    view: None,
                }],
            )
            .unwrap();
        assert!(
            change
                .created_items
                .iter()
                .all(|item| *item != ItemId::Asset(builtin_assets::CUBE_MESH.id))
        );
    }
    assert_eq!(session.document().assets.len(), 1);
    assert_eq!(
        session.document().assets[&builtin_assets::CUBE_MESH.id],
        builtin_assets::CUBE_MESH.record()
    );
    session.undo(&session.revision()).unwrap();
    session.undo(&session.revision()).unwrap();
    assert!(
        !session
            .document()
            .assets
            .contains_key(&builtin_assets::CUBE_MESH.id)
    );
}

#[test]
fn builtin_assets_are_read_only() {
    let mut document = referenced_cube_document();
    let mut session = ProjectSession::new(document.clone()).unwrap();
    let reject = |session: &mut ProjectSession, edit: Edit| {
        session
            .apply(&session.revision(), &[edit])
            .unwrap_err()
            .to_string()
    };
    assert!(
        reject(
            &mut session,
            Edit::MoveItem {
                item: ItemId::Asset(builtin_assets::CUBE_MESH.id),
                location: "Meshes/X.mesh".into()
            }
        )
        .contains("built-in assets are read-only")
    );
    assert!(
        reject(
            &mut session,
            Edit::DeleteItem {
                item: ItemId::Asset(builtin_assets::CUBE_MESH.id)
            }
        )
        .contains("built-in assets are read-only")
    );
    let other = Asset {
        id: AssetId::new(),
        location: "Meshes/Other.mesh".into(),
        media_type: mesh::MEDIA_TYPE.into(),
        sha256: builtin_assets::CUBE_MESH.sha256.into(),
        size: builtin_assets::CUBE_MESH.bytes.len() as u64,
        origin: None,

        references: Vec::new(),
    };
    document.assets.insert(other.id, other.clone());
    let mut session = ProjectSession::new(document).unwrap();
    assert!(
        reject(
            &mut session,
            Edit::MoveItem {
                item: ItemId::Asset(other.id),
                location: "@builtin/x.mesh".into()
            }
        )
        .contains("built-in asset locations are reserved")
    );
    assert!(
        reject(
            &mut session,
            Edit::CreateFolder {
                path: "@builtin".into()
            }
        )
        .contains("built-in asset locations are reserved")
    );
    assert!(
        reject(
            &mut session,
            Edit::MoveFolder {
                from: "Meshes".into(),
                to: "@builtin/a".into()
            }
        )
        .contains("built-in assets are read-only")
    );
}

#[test]
fn copy_to_assets_stages_an_editable_mesh_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let document = ProjectDocument::new("Copy");
    let mut session = ProjectSession::new(document).unwrap();
    let mut store = ProjectStore::create_folder(
        &project_path,
        session.document().id,
        "Copy",
        Revision::initial(),
    )
    .unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let change = session
        .apply(
            &session.revision(),
            &[Edit::CopyBuiltinAsset {
                asset: builtin_assets::CUBE_MESH.id,
            }],
        )
        .unwrap();
    let ItemId::Asset(copy_id) = change.created_items[0] else {
        panic!("copy is an asset")
    };
    let copy = &session.document().assets[&copy_id];
    assert_ne!(copy.id, builtin_assets::CUBE_MESH.id);
    assert_eq!(copy.location, "Meshes/Cube.mesh");
    assert_eq!(copy.sha256, builtin_assets::CUBE_MESH.sha256);
    assert!(session.document().folders.contains("Meshes"));
    let second = session
        .apply(
            &session.revision(),
            &[Edit::CopyBuiltinAsset {
                asset: builtin_assets::CUBE_MESH.id,
            }],
        )
        .unwrap();
    let ItemId::Asset(second_id) = second.created_items[0] else {
        panic!("copy is an asset")
    };
    assert_eq!(
        session.document().assets[&second_id].location,
        "Meshes/Cube_1.mesh"
    );
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert_eq!(
        fs::read(project_path.join("Assets/Meshes/Cube.mesh")).unwrap(),
        builtin_assets::CUBE_MESH.bytes
    );
    assert_eq!(
        fs::read(project_path.join("Assets/Meshes/Cube_1.mesh")).unwrap(),
        builtin_assets::CUBE_MESH.bytes
    );
    assert!(
        session
            .apply(
                &session.revision(),
                &[Edit::CopyBuiltinAsset {
                    asset: AssetId::new()
                }]
            )
            .is_err()
    );
    let mut no_grounds = ProjectSession::new(ProjectDocument::new("No grounds")).unwrap();
    assert!(
        no_grounds
            .apply(
                &no_grounds.revision(),
                &[Edit::CopyBuiltinAsset {
                    asset: builtin_assets::CUBE_MESH.id
                }]
            )
            .unwrap_err()
            .to_string()
            .contains("copying a built-in asset needs a project folder")
    );
}

#[test]
fn a_builtin_asset_does_not_force_an_assets_rescan() {
    let temp = tempfile::tempdir().unwrap();
    let invalid_assets_root = temp.path().join("Assets");
    fs::write(&invalid_assets_root, b"not a directory").unwrap();
    let mut session = ProjectSession::new(referenced_cube_document()).unwrap();
    session.enable_payload_staging(temp.path().join("staging"), invalid_assets_root);
    assert!(session.snapshot_for_io().is_ok());
    assert!(session.snapshot_for_io().is_ok());
}

#[test]
fn an_unreferenced_builtin_record_does_not_leave_the_project_dirty() {
    // A Cube created and then deleted leaves the record behind; save writes
    // nothing for it and reopening does not bring it back.
    let mut document = referenced_cube_document();
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    let cube = children.pop().unwrap();
    scene.nodes.remove(&cube);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project");
    let mut session = ProjectSession::new(document).unwrap();
    let mut store = ProjectStore::create_folder(
        &path,
        session.document().id,
        "Built-in",
        Revision::initial(),
    )
    .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert!(!session.is_dirty());
}

#[test]
fn undoing_copy_to_assets_removes_the_folder_it_created() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    // New projects start with Meshes/; this one had it deleted.
    let mut document = ProjectDocument::new("Copy");
    document.folders.remove("Meshes");
    let mut session = ProjectSession::new(document).unwrap();
    let _store = ProjectStore::create_folder(
        &project_path,
        session.document().id,
        "Copy",
        Revision::initial(),
    )
    .unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let before = session.document().folders.clone();
    assert!(!before.contains("Meshes"));
    session
        .apply(
            &session.revision(),
            &[Edit::CopyBuiltinAsset {
                asset: builtin_assets::CUBE_MESH.id,
            }],
        )
        .unwrap();
    session.undo(&session.revision()).unwrap();
    assert_eq!(session.document().folders, before);
}

#[test]
fn user_items_cannot_take_builtin_locations() {
    let document = referenced_cube_document();
    let scene_id = document.default_scene.unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let error = session
        .apply(
            &session.revision(),
            &[Edit::MoveItem {
                item: ItemId::Scene(scene_id),
                location: "@builtin/Hidden.scene".into(),
            }],
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("reserved"), "{error}");
}
