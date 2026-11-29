use project::*;
use sha2::{Digest, Sha256};
use std::path::Path;

fn triangle(z: f32) -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(vec![[0., 0., z], [1., 0., z], [0., 1., z]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[0., 0., 1.]; 3]),
        ..mesh::Mesh::default()
    }
}

fn encoded(mesh: &mesh::Mesh) -> Vec<u8> {
    let mut bytes = Vec::new();
    mesh::encode(mesh, &mut bytes).unwrap();
    bytes
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Fixture {
    _temporary: tempfile::TempDir,
    store: ProjectStore,
    session: ProjectSession,
}

impl Fixture {
    fn asset(&self, location: &str) -> Asset {
        self.session
            .document()
            .assets
            .values()
            .find(|asset| asset.location == location)
            .unwrap()
            .clone()
    }

    fn derived(&self, location: &str) -> Result<DerivedPly> {
        let asset = self.asset(location);
        self.store
            .derived_ply(&asset, &self.store.asset_path(asset.id).unwrap())
    }

    fn save(&mut self) {
        let receipt = self.store.save(&self.session.snapshot()).unwrap();
        self.session.mark_saved(&receipt).unwrap();
    }
}

/// A saved folder project holding `Meshes/tri.mesh` and `Meshes/other.mesh`.
fn fixture() -> Fixture {
    let temporary = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new_empty("Project")).unwrap();
    let store = ProjectStore::Folder(
        FolderStore::create_v4(
            &temporary.path().join("project"),
            session.document().id,
            "Project",
            Revision::initial(),
        )
        .unwrap(),
    );
    let sources = tempfile::tempdir().unwrap();
    let mut staging = ImportStaging::new().unwrap();
    let mut document = ProjectDocument::new_empty("Detached");
    document.folders.insert("Meshes".into());
    let mut leases = Vec::new();
    for (name, z) in [("tri", 0.), ("other", 1.)] {
        let bytes = encoded(&triangle(z));
        let source = sources.path().join(format!("{name}.mesh"));
        std::fs::write(&source, &bytes).unwrap();
        let asset = Asset {
            id: AssetId::new(),
            location: format!("Meshes/{name}.mesh"),
            media_type: mesh::MEDIA_TYPE.into(),
            sha256: sha(&bytes),
            size: bytes.len() as u64,
            origin: None,
        };
        leases.push(staging.stage_file(&asset, &source).unwrap());
        document.assets.insert(asset.id, asset);
    }
    let batch = PreparedImport::new(document, leases).unwrap();
    session
        .apply(&session.revision(), &[Edit::ImportBatch { batch }])
        .unwrap();
    let mut fixture = Fixture {
        _temporary: temporary,
        store,
        session,
    };
    fixture.save();
    fixture
}

fn sidecar(ply: &Path) -> std::path::PathBuf {
    ply.with_extension("ply.sha256")
}

#[test]
fn derived_ply_is_made_once_and_reused() {
    let fixture = fixture();
    let asset = fixture.asset("Meshes/tri.mesh");
    let first = fixture.derived("Meshes/tri.mesh").unwrap();
    assert_eq!(
        first.path,
        fixture
            .store
            .derived_root()
            .join(format!("{}.ply", asset.sha256))
    );
    assert_eq!(
        fixture.store.derived_root(),
        fixture.store.directory().join("Library/Derived/1")
    );
    let bytes = std::fs::read(&first.path).unwrap();
    assert_eq!(first.sha256, sha(&bytes));
    assert_eq!(
        std::fs::read_to_string(sidecar(&first.path)).unwrap(),
        first.sha256
    );
    let read = mesh::from_ply(&first.path.to_string_lossy(), &bytes).unwrap();
    assert_eq!(read.mesh, triangle(0.));
    let modified = std::fs::metadata(&first.path).unwrap().modified().unwrap();
    let second = fixture.derived("Meshes/tri.mesh").unwrap();
    assert_eq!(
        (second.path.clone(), second.sha256),
        (first.path.clone(), first.sha256)
    );
    assert_eq!(
        std::fs::metadata(&first.path).unwrap().modified().unwrap(),
        modified
    );
}

#[test]
fn a_deleted_derived_ply_is_made_again() {
    let fixture = fixture();
    let first = fixture.derived("Meshes/tri.mesh").unwrap();
    std::fs::remove_file(&first.path).unwrap();
    let again = fixture.derived("Meshes/tri.mesh").unwrap();
    assert_eq!(again.sha256, sha(&std::fs::read(&again.path).unwrap()));
}

#[test]
fn a_broken_sidecar_is_made_again() {
    let fixture = fixture();
    let first = fixture.derived("Meshes/tri.mesh").unwrap();
    std::fs::write(sidecar(&first.path), "xyz").unwrap();
    let again = fixture.derived("Meshes/tri.mesh").unwrap();
    assert_eq!(again.sha256, first.sha256);
    assert_eq!(
        std::fs::read_to_string(sidecar(&first.path)).unwrap(),
        first.sha256
    );
    std::fs::remove_file(&first.path).unwrap();
    let again = fixture.derived("Meshes/tri.mesh").unwrap();
    assert!(again.path.is_file());
    assert_eq!(again.sha256, first.sha256);
}

#[test]
fn changed_mesh_bytes_are_refused() {
    let fixture = fixture();
    let first = fixture.derived("Meshes/tri.mesh").unwrap();
    std::fs::remove_file(&first.path).unwrap();
    let asset = fixture.asset("Meshes/tri.mesh");
    std::fs::write(
        fixture.store.asset_path(asset.id).unwrap(),
        encoded(&triangle(5.)),
    )
    .unwrap();
    assert!(matches!(
        fixture.derived("Meshes/tri.mesh"),
        Err(ProjectError::Invalid(_))
    ));
    assert!(!first.path.exists());
}

#[test]
fn save_prunes_derived_plies_of_removed_assets() {
    let mut fixture = fixture();
    let removed = fixture.derived("Meshes/tri.mesh").unwrap();
    let kept = fixture.derived("Meshes/other.mesh").unwrap();
    let id = fixture.asset("Meshes/tri.mesh").id;
    fixture
        .session
        .apply(
            &fixture.session.revision(),
            &[Edit::DeleteItem {
                item: ItemId::Asset(id),
            }],
        )
        .unwrap();
    fixture.save();
    assert!(!removed.path.exists());
    assert!(!sidecar(&removed.path).exists());
    assert!(kept.path.exists());
    assert!(sidecar(&kept.path).exists());
}

#[test]
fn save_prunes_derived_plies_of_other_versions() {
    let mut fixture = fixture();
    let old = fixture.store.directory().join("Library/Derived/0");
    let current = fixture.store.directory().join("Library/Derived/1");
    let notes = fixture.store.directory().join("Library/Derived/notes");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&current).unwrap();
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(old.join("old.ply"), b"old").unwrap();
    std::fs::write(current.join("keep.ply"), b"current").unwrap();
    std::fs::write(notes.join("keep.txt"), b"notes").unwrap();

    fixture.save();

    assert!(!old.exists());
    assert_eq!(std::fs::read(current.join("keep.ply")).unwrap(), b"current");
    assert_eq!(std::fs::read(notes.join("keep.txt")).unwrap(), b"notes");
}

#[test]
fn save_as_does_not_copy_derived_plies() {
    let fixture = fixture();
    fixture.derived("Meshes/tri.mesh").unwrap();
    let destination = fixture._temporary.path().join("copy");
    let copy = fixture
        .store
        .save_as(&destination, &fixture.session.snapshot())
        .unwrap();
    let derived = copy.derived_root();
    assert!(
        !derived.exists() || std::fs::read_dir(&derived).unwrap().next().is_none(),
        "{derived:?}"
    );
}

#[test]
fn a_derived_ply_held_open_is_kept_when_made_again() {
    let fixture = fixture();
    let first = fixture.derived("Meshes/tri.mesh").unwrap();
    // Windows refuses to rename over a file another process has open.
    let _open = std::fs::File::open(&first.path).unwrap();
    std::fs::remove_file(sidecar(&first.path)).unwrap();
    let again = fixture.derived("Meshes/tri.mesh").unwrap();
    assert_eq!(again, first);
    assert_eq!(
        std::fs::read_to_string(sidecar(&first.path)).unwrap(),
        first.sha256
    );
}

#[test]
fn save_prunes_stale_temporary_files() {
    let mut fixture = fixture();
    fixture.derived("Meshes/tri.mesh").unwrap();
    let root = fixture.store.derived_root();
    let stale = root.join(".derived-stale");
    let fresh = root.join(".derived-fresh");
    std::fs::write(&stale, b"x").unwrap();
    std::fs::write(&fresh, b"x").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600))
        .unwrap();
    let id = fixture.asset("Meshes/other.mesh").id;
    fixture
        .session
        .apply(
            &fixture.session.revision(),
            &[Edit::DeleteItem {
                item: ItemId::Asset(id),
            }],
        )
        .unwrap();
    fixture.save();
    assert!(!stale.exists());
    assert!(fresh.exists());
}
