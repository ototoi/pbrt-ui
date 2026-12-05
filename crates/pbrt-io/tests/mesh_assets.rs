use pbrt_io::{
    asset_store_paths, export_project, import_project, program_asset_sha256, stage_snapshot_assets,
};
use project::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const PLY: &str = "ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement face 2\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n3 0 1 2\n4 0 1 2 3\n";

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn the_mesh() -> mesh::Mesh {
    mesh::from_ply("tri.ply", PLY.as_bytes()).unwrap().mesh
}

struct Fixture {
    home: tempfile::TempDir,
    store: ProjectStore,
    session: ProjectSession,
    shape: NodeId,
    ply: AssetId,
    mesh: AssetId,
}

impl Fixture {
    fn project(&self) -> std::path::PathBuf {
        self.home.path().join("project")
    }
    fn apply(&mut self, edits: &[Edit]) {
        self.session.apply(&self.session.revision(), edits).unwrap();
    }
    /// Releases the store (and its lock), keeping the folder.
    fn close(self) -> tempfile::TempDir {
        self.home
    }
    fn save(&mut self) {
        let receipt = self.store.save(&self.session.snapshot()).unwrap();
        self.session.mark_saved(&receipt).unwrap();
    }
}

/// A `plymesh` scene imported, then its shape pointed at a `.mesh` asset of
/// the same mesh (the way the Array Editor adds an asset), and saved.
fn fixture() -> Fixture {
    let home = tempfile::tempdir().unwrap();
    // Keep one malformed legacy PLY beside the mesh asset so these tests can
    // exercise an unreferenced mesh independently of the imported PLY path.
    fs::write(home.path().join("tri.ply"), b"not a readable PLY").unwrap();
    fs::write(
        home.path().join("scene.pbrt"),
        "WorldBegin\nShape \"plymesh\" \"string filename\" [\"tri.ply\"]\n",
    )
    .unwrap();
    let (store, session) = import_project(
        &home.path().join("scene.pbrt"),
        &home.path().join("project"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let document = session.snapshot().document().clone();
    let ply = *document.assets.keys().next().unwrap();
    let shape = document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .find(|node| match &node.data {
            NodeKind::Entity { parameters, .. } => parameters
                .iter()
                .any(|p| p.values == ParameterValues::Assets(vec![ply])),
            _ => false,
        })
        .unwrap()
        .id;
    let mut bytes = Vec::new();
    mesh::encode(&the_mesh(), &mut bytes).unwrap();
    let source = home.path().join("tri.mesh");
    fs::write(&source, &bytes).unwrap();
    let asset = Asset {
        id: AssetId::new(),
        location: "Meshes/tri.mesh".into(),
        media_type: mesh::MEDIA_TYPE.into(),
        sha256: sha(&bytes),
        size: bytes.len() as u64,
        origin: None,

        references: Vec::new(),
    };
    let mesh = asset.id;
    let mut staging = ImportStaging::new().unwrap();
    let lease = staging.stage_file(&asset, &source).unwrap();
    let mut detached = ProjectDocument::new_empty("Detached");
    detached.folders.insert("Meshes".into());
    detached.assets.insert(asset.id, asset);
    let batch = PreparedImport::new(detached, vec![lease]).unwrap();
    let mut fixture = Fixture {
        home,
        store,
        session,
        shape,
        ply,
        mesh,
    };
    fixture.apply(&[
        Edit::ImportBatch { batch },
        Edit::SetAssetReference {
            target: ParameterTarget::Node(shape),
            parameter: "filename".into(),
            asset: mesh,
        },
    ]);
    fixture.save();
    fixture
}

fn read_mesh(path: &Path) -> mesh::Mesh {
    mesh::from_ply(&path.to_string_lossy(), &fs::read(path).unwrap())
        .unwrap()
        .mesh
}

#[test]
fn export_writes_the_derived_ply() {
    let fixture = fixture();
    for round in ["first", "again"] {
        let destination = fixture.home.path().join(format!("export-{round}"));
        let scene = export_project(
            &fixture.session.snapshot(),
            &fixture.store,
            &destination,
            None,
            || false,
        )
        .unwrap();
        let name = format!("assets/{}-tri.ply", fixture.mesh);
        assert!(
            fs::read_to_string(&scene)
                .unwrap()
                .contains(&format!("\"{name}\"")),
            "{}",
            fs::read_to_string(&scene).unwrap()
        );
        assert_eq!(read_mesh(&destination.join(&name)), the_mesh());
        fs::remove_dir_all(fixture.store.derived_root()).unwrap();
    }
}

#[test]
fn program_paths_point_at_derived_plies() {
    let fixture = fixture();
    let snapshot = fixture.session.snapshot();
    let paths = asset_store_paths(&snapshot, &fixture.store).unwrap();
    let path = Path::new(&paths[&fixture.mesh]);
    assert!(path.starts_with(fixture.store.derived_root()), "{path:?}");
    assert_eq!(read_mesh(path), the_mesh());
    let table = program_asset_sha256(&snapshot, &fixture.store, &paths).unwrap();
    assert_eq!(table[&paths[&fixture.mesh]], sha(&fs::read(path).unwrap()));
    let ply = &snapshot.document().assets[&fixture.ply];
    assert_eq!(table[&paths[&fixture.ply]], ply.sha256);
}

#[test]
fn a_builtin_cube_exports_as_a_derived_ply() {
    let home = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new("Built-in Cube")).unwrap();
    let world = session
        .document()
        .scene(session.document().default_scene.unwrap())
        .unwrap()
        .world;
    session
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
    let store = ProjectStore::create_folder(
        &home.path().join("project"),
        session.document().id,
        "Built-in Cube",
        Revision::initial(),
    )
    .unwrap();
    let destination = home.path().join("export");
    let scene = export_project(&session.snapshot(), &store, &destination, None, || false).unwrap();
    let text = fs::read_to_string(&scene).unwrap();
    let derived = store
        .derived_root()
        .join(format!("{}.ply", builtin_assets::CUBE_MESH.sha256));
    assert!(
        text.contains(&derived.to_string_lossy().to_string())
            || text.contains(&format!("assets/{}-Cube.ply", builtin_assets::CUBE_MESH.id))
    );
    let exported = fs::read_dir(destination.join("assets"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mesh = read_mesh(&exported);
    assert_eq!((mesh.vertex_count(), mesh.triangles.len()), (8, 12));
}

#[test]
fn staging_resolves_mesh_assets_from_undo_payloads() {
    let mut fixture = fixture();
    let (shape, mesh) = (fixture.shape, fixture.mesh);
    fixture.apply(&[Edit::DeleteNode { node: shape }]);
    fixture.apply(&[Edit::DeleteItem {
        item: ItemId::Asset(mesh),
    }]);
    fixture.save();
    assert!(!fixture.project().join("Assets/Meshes/tri.mesh").exists());
    fixture.session.undo(&fixture.session.revision()).unwrap();
    fixture.session.undo(&fixture.session.revision()).unwrap();
    let _ = fs::remove_dir_all(fixture.store.derived_root());
    let staged = fixture.home.path().join("staged");
    fs::create_dir(&staged).unwrap();
    let snapshot = fixture.session.snapshot();
    let names = stage_snapshot_assets(&snapshot, &fixture.store, &staged, &|| false).unwrap();
    assert_eq!(names[&mesh], format!("assets/{mesh}-tri.ply"));
    assert_eq!(read_mesh(&staged.join(&names[&mesh])), the_mesh());
    let table = program_asset_sha256(&snapshot, &fixture.store, &names).unwrap();
    assert_eq!(
        table[&names[&mesh]],
        sha(&fs::read(staged.join(&names[&mesh])).unwrap())
    );
}

#[test]
fn an_unreferenced_missing_mesh_is_skipped() {
    let mut fixture = fixture();
    let (shape, ply, mesh) = (fixture.shape, fixture.ply, fixture.mesh);
    fixture.apply(&[Edit::SetAssetReference {
        target: ParameterTarget::Node(shape),
        parameter: "filename".into(),
        asset: ply,
    }]);
    fixture.save();
    // Reopened, so no Undo payload still holds the bytes.
    let home = fixture.close();
    let project = home.path().join("project");
    let (store, session) = FolderStore::open_project(&project).unwrap();
    let mut fixture = Fixture {
        home,
        store: ProjectStore::Folder(store),
        session,
        shape,
        ply,
        mesh,
    };
    fixture.save();
    fs::remove_file(fixture.project().join("Assets/Meshes/tri.mesh")).unwrap();
    let _ = fs::remove_dir_all(fixture.store.derived_root());
    let snapshot = fixture.session.snapshot();
    let staged = fixture.home.path().join("staged");
    fs::create_dir(&staged).unwrap();
    let names = stage_snapshot_assets(&snapshot, &fixture.store, &staged, &|| false).unwrap();
    assert!(!names.contains_key(&mesh));
    let paths = asset_store_paths(&snapshot, &fixture.store).unwrap();
    assert!(!paths.contains_key(&mesh));
    export_project(
        &snapshot,
        &fixture.store,
        &fixture.home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
}

/// Saved with the shape pointing back at the PLY, then reopened so no Undo
/// payload still holds the mesh bytes.
fn reopened_with_unused_mesh() -> Fixture {
    let mut fixture = fixture();
    let (shape, ply, mesh) = (fixture.shape, fixture.ply, fixture.mesh);
    fixture.apply(&[Edit::SetAssetReference {
        target: ParameterTarget::Node(shape),
        parameter: "filename".into(),
        asset: ply,
    }]);
    fixture.save();
    let home = fixture.close();
    let (store, session) = FolderStore::open_project(&home.path().join("project")).unwrap();
    Fixture {
        home,
        store: ProjectStore::Folder(store),
        session,
        shape,
        ply,
        mesh,
    }
}

fn other_mesh_bytes() -> Vec<u8> {
    let mut other = the_mesh();
    other.triangles = vec![[0, 2, 1]];
    let mut bytes = Vec::new();
    mesh::encode(&other, &mut bytes).unwrap();
    bytes
}

#[test]
fn export_refuses_a_mesh_changed_outside_even_with_a_derived_ply() {
    let mut fixture = reopened_with_unused_mesh();
    let (shape, mesh) = (fixture.shape, fixture.mesh);
    fixture.apply(&[Edit::SetAssetReference {
        target: ParameterTarget::Node(shape),
        parameter: "filename".into(),
        asset: mesh,
    }]);
    // The derived PLY exists before the rewrite.
    asset_store_paths(&fixture.session.snapshot(), &fixture.store).unwrap();
    fs::write(
        fixture.project().join("Assets/Meshes/tri.mesh"),
        other_mesh_bytes(),
    )
    .unwrap();
    assert!(
        export_project(
            &fixture.session.snapshot(),
            &fixture.store,
            &fixture.home.path().join("export"),
            None,
            || false
        )
        .is_err()
    );
}

#[test]
fn an_unreferenced_unreadable_mesh_does_not_stop_preview_render_or_export() {
    let fixture = reopened_with_unused_mesh();
    let _ = fs::remove_dir_all(fixture.store.derived_root());
    fs::write(
        fixture.project().join("Assets/Meshes/tri.mesh"),
        b"not a mesh",
    )
    .unwrap();
    let snapshot = fixture.session.snapshot();
    let paths = asset_store_paths(&snapshot, &fixture.store).unwrap();
    assert!(!paths.contains_key(&fixture.mesh));
    let staged = fixture.home.path().join("staged");
    fs::create_dir(&staged).unwrap();
    let names = stage_snapshot_assets(&snapshot, &fixture.store, &staged, &|| false).unwrap();
    assert!(!names.contains_key(&fixture.mesh));
    export_project(
        &snapshot,
        &fixture.store,
        &fixture.home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
}

#[test]
fn the_program_sha256_of_a_mesh_comes_from_its_sidecar() {
    let fixture = reopened_with_unused_mesh();
    let snapshot = fixture.session.snapshot();
    let asset = &snapshot.document().assets[&fixture.mesh];
    let derived = fixture
        .store
        .derived_ply(asset, &fixture.store.asset_path(fixture.mesh).unwrap())
        .unwrap();
    // Not resolved again: with the source gone the table still answers.
    fs::remove_file(fixture.project().join("Assets/Meshes/tri.mesh")).unwrap();
    let table = BTreeMap::from([(fixture.mesh, derived.path.to_string_lossy().into_owned())]);
    let sha256 = program_asset_sha256(&snapshot, &fixture.store, &table).unwrap();
    assert_eq!(sha256[&table[&fixture.mesh]], derived.sha256);
}

#[test]
fn export_rebuilds_a_corrupted_derived_ply() {
    let fixture = fixture();
    let snapshot = fixture.session.snapshot();
    let paths = asset_store_paths(&snapshot, &fixture.store).unwrap();
    let derived = Path::new(&paths[&fixture.mesh]);
    let mut bytes = fs::read(derived).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(derived, &bytes).unwrap();
    let destination = fixture.home.path().join("export");
    export_project(&snapshot, &fixture.store, &destination, None, || false).unwrap();
    let name = format!("assets/{}-tri.ply", fixture.mesh);
    assert_eq!(read_mesh(&destination.join(&name)), the_mesh());
    assert_eq!(read_mesh(derived), the_mesh());
}
