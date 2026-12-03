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

fn png_rgba() -> Vec<u8> {
    let image = image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 255, 40, 50, 60, 255]).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn png_rgba_with(values: [u8; 6]) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(
        2,
        1,
        vec![
            values[0], values[1], values[2], 255, values[3], values[4], values[5], 255,
        ],
    )
    .unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn png_rgba_alpha(values: &[u8]) -> Vec<u8> {
    let pixels = values
        .iter()
        .flat_map(|alpha| [100, 110, 120, *alpha])
        .collect();
    let image = image::RgbaImage::from_raw(values.len() as u32, 1, pixels).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn image_asset(bytes: &[u8]) -> Asset {
    Asset {
        id: AssetId::new(),
        location: "Textures/image.png".into(),
        media_type: "image/png".into(),
        sha256: sha(bytes),
        size: bytes.len() as u64,
        origin: None,

        references: Vec::new(),
    }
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

            references: Vec::new(),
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

#[test]
fn derived_channel_extracts_one_channel_as_gray() {
    let fixture = fixture();
    let source_bytes = png_rgba();
    let source = fixture._temporary.path().join("source.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    for (channel, values) in [(Channel::G, [20, 50]), (Channel::B, [30, 60])] {
        let derived = fixture
            .store
            .derived_channel(&asset, &source, channel)
            .unwrap();
        assert_eq!(
            derived.path,
            fixture
                .store
                .derived_root()
                .join(format!("{}.{}.png", asset.sha256, channel.as_str()))
        );
        let actual = match image::open(&derived.path).unwrap() {
            image::DynamicImage::ImageLuma8(image) => image,
            other => panic!("expected 8-bit grayscale PNG, got {:?}", other.color()),
        };
        assert_eq!(actual.dimensions(), (2, 1));
        assert_eq!(actual.as_raw(), &values);
        let encoded = std::fs::read(&derived.path).unwrap();
        assert_eq!(derived.sha256, sha(&encoded));
        assert_eq!(
            std::fs::read_to_string(format!("{}.sha256", derived.path.display())).unwrap(),
            derived.sha256
        );
    }
}

#[test]
fn derived_channel_keeps_sixteen_bits() {
    let fixture = fixture();
    let image = image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_raw(
        2,
        1,
        vec![100, 12345, 300, 400, 54321, 600],
    )
    .unwrap();
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb16(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let source_bytes = encoded.into_inner();
    let source = fixture._temporary.path().join("sixteen.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);
    let derived = fixture
        .store
        .derived_channel(&asset, &source, Channel::G)
        .unwrap();
    let extracted = match image::open(&derived.path).unwrap() {
        image::DynamicImage::ImageLuma16(image) => image,
        other => panic!("expected 16-bit grayscale PNG, got {:?}", other.color()),
    };
    assert_eq!(extracted.as_raw(), &[12345, 54321]);
}

#[test]
fn derived_channel_is_reused() {
    let fixture = fixture();
    let source_bytes = png_rgba();
    let source = fixture._temporary.path().join("source.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);
    let first = fixture
        .store
        .derived_channel(&asset, &source, Channel::G)
        .unwrap();
    let modified = std::fs::metadata(&first.path).unwrap().modified().unwrap();
    let second = fixture
        .store
        .derived_channel(&asset, &source, Channel::G)
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        fixture.store.existing_derived_channel(&asset, Channel::G),
        Some(first.clone())
    );
    assert_eq!(
        std::fs::metadata(&first.path).unwrap().modified().unwrap(),
        modified
    );
}

#[test]
fn derived_channel_refuses_a_changed_asset() {
    let fixture = fixture();
    let source_bytes = png_rgba();
    let source = fixture._temporary.path().join("source.png");
    std::fs::write(&source, b"changed").unwrap();
    let asset = image_asset(&source_bytes);
    assert!(matches!(
        fixture.store.derived_channel(&asset, &source, Channel::G),
        Err(ProjectError::Invalid(_))
    ));
}

#[test]
fn prune_keeps_channels_of_images_in_use_and_drops_the_rest() {
    let mut fixture = fixture();
    let used_bytes = png_rgba();
    let unused_bytes = png_rgba_with([1, 2, 3, 4, 5, 6]);
    let used = image_asset(&used_bytes);
    let unused = image_asset(&unused_bytes);
    let source = fixture._temporary.path().join("source.png");
    std::fs::write(&source, &used_bytes).unwrap();
    let kept = fixture
        .store
        .derived_channel(&used, &source, Channel::G)
        .unwrap();
    let unused_source = fixture._temporary.path().join("unused.png");
    std::fs::write(&unused_source, &unused_bytes).unwrap();
    // Seed a valid derived image for the unused asset; pruning only considers the saved asset list.
    let dropped = fixture
        .store
        .derived_channel(&unused, &unused_source, Channel::B)
        .unwrap();

    let import_source = fixture._temporary.path().join("import.png");
    std::fs::write(&import_source, &used_bytes).unwrap();
    let mut staging = ImportStaging::new().unwrap();
    let lease = staging.stage_file(&used, &import_source).unwrap();
    let mut document = ProjectDocument::new_empty("Images");
    document.assets.insert(used.id, used);
    let batch = PreparedImport::new(document, vec![lease]).unwrap();
    fixture
        .session
        .apply(&fixture.session.revision(), &[Edit::ImportBatch { batch }])
        .unwrap();
    fixture.save();
    assert!(kept.path.exists());
    assert!(kept.path.with_extension("png.sha256").exists());
    assert!(!dropped.path.exists());
    assert!(!dropped.path.with_extension("png.sha256").exists());
}

#[test]
fn a_mask_keeps_texels_at_or_above_the_threshold() {
    let fixture = fixture();
    let source_bytes = png_rgba_alpha(&[0, 127, 128, 255]);
    let source = fixture._temporary.path().join("mask-source.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    let derived = fixture.store.derived_mask(&asset, &source, 0.5).unwrap();
    let mask = match image::open(&derived.path).unwrap() {
        image::DynamicImage::ImageLuma8(image) => image,
        other => panic!("expected 8-bit grayscale PNG, got {:?}", other.color()),
    };
    assert_eq!(mask.as_raw(), &[0, 0, 255, 255]);

    let exact_threshold = 128. / 255.;
    let exact = fixture
        .store
        .derived_mask(&asset, &source, exact_threshold)
        .unwrap();
    let exact_mask = image::open(&exact.path).unwrap().to_luma8();
    assert_eq!(exact_mask.as_raw(), &[0, 0, 255, 255]);
}

#[test]
fn a_mask_is_shared_per_threshold() {
    let fixture = fixture();
    let source_bytes = png_rgba_alpha(&[0, 128, 255]);
    let source = fixture._temporary.path().join("shared-mask.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    let half_a = fixture.store.derived_mask(&asset, &source, 0.5).unwrap();
    let half_b = fixture.store.derived_mask(&asset, &source, 0.5).unwrap();
    let quarter = fixture.store.derived_mask(&asset, &source, 0.25).unwrap();
    assert_eq!(half_a, half_b);
    assert_ne!(half_a.path, quarter.path);
    assert!(half_a.path.to_string_lossy().contains("mask-5000"));
    assert!(quarter.path.to_string_lossy().contains("mask-2500"));
}

#[test]
fn sixteen_bit_alpha_is_compared_at_full_precision() {
    let fixture = fixture();
    let image = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_raw(
        2,
        1,
        vec![100, 200, 300, 32767, 400, 500, 600, 32768],
    )
    .unwrap();
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba16(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let source_bytes = encoded.into_inner();
    let source = fixture._temporary.path().join("sixteen-mask.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    let derived = fixture.store.derived_mask(&asset, &source, 0.5).unwrap();
    let mask = match image::open(&derived.path).unwrap() {
        image::DynamicImage::ImageLuma8(image) => image,
        other => panic!("expected 8-bit grayscale PNG, got {:?}", other.color()),
    };
    assert_eq!(mask.as_raw(), &[0, 255]);
}

#[test]
fn a_changed_mask_is_rebuilt() {
    let fixture = fixture();
    let source_bytes = png_rgba_alpha(&[0, 255]);
    let source = fixture._temporary.path().join("rebuild-mask.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);
    let derived = fixture.store.derived_mask(&asset, &source, 0.5).unwrap();

    std::fs::write(&derived.path, b"changed").unwrap();
    let rebuilt = fixture
        .store
        .rebuild_derived_mask(&asset, &source, 0.5)
        .unwrap();
    let mask = image::open(&rebuilt.path).unwrap().to_luma8();
    assert_eq!(mask.as_raw(), &[0, 255]);
    let bytes = std::fs::read(&rebuilt.path).unwrap();
    assert_eq!(rebuilt.sha256, sha(&bytes));
    assert_eq!(
        std::fs::read_to_string(rebuilt.path.with_extension("png.sha256")).unwrap(),
        rebuilt.sha256
    );
}

#[test]
fn prune_keeps_used_masks_and_drops_the_rest() {
    let mut fixture = fixture();
    let used_bytes = png_rgba_alpha(&[0, 255]);
    let unused_bytes = png_rgba_alpha(&[128, 255]);
    let used = image_asset(&used_bytes);
    let unused = image_asset(&unused_bytes);
    let source = fixture._temporary.path().join("used-mask.png");
    std::fs::write(&source, &used_bytes).unwrap();
    let kept = fixture.store.derived_mask(&used, &source, 0.5).unwrap();
    let unused_source = fixture._temporary.path().join("unused-mask.png");
    std::fs::write(&unused_source, &unused_bytes).unwrap();
    let dropped = fixture
        .store
        .derived_mask(&unused, &unused_source, 0.5)
        .unwrap();

    let import_source = fixture._temporary.path().join("import-mask.png");
    std::fs::write(&import_source, &used_bytes).unwrap();
    let mut staging = ImportStaging::new().unwrap();
    let lease = staging.stage_file(&used, &import_source).unwrap();
    let mut document = ProjectDocument::new_empty("Images");
    document.assets.insert(used.id, used);
    let batch = PreparedImport::new(document, vec![lease]).unwrap();
    fixture
        .session
        .apply(&fixture.session.revision(), &[Edit::ImportBatch { batch }])
        .unwrap();
    fixture.save();

    assert!(kept.path.exists());
    assert!(kept.path.with_extension("png.sha256").exists());
    assert!(!dropped.path.exists());
    assert!(!dropped.path.with_extension("png.sha256").exists());
}

#[test]
fn a_flipped_normal_map_inverts_only_green() {
    let fixture = fixture();
    let image = image::RgbImage::from_raw(2, 1, vec![10, 20, 30, 200, 128, 255]).unwrap();
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let source_bytes = encoded.into_inner();
    let source = fixture._temporary.path().join("normal.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    let derived = fixture
        .store
        .derived_normal_flip_g(&asset, &source)
        .unwrap();
    let flipped = image::open(&derived.path).unwrap().to_rgb8();
    assert_eq!(flipped.dimensions(), (2, 1));
    assert_eq!(flipped.as_raw(), &[10, 235, 30, 200, 127, 255]);
    let bytes = std::fs::read(&derived.path).unwrap();
    assert_eq!(derived.sha256, sha(&bytes));
    assert_eq!(
        std::fs::read_to_string(derived.path.with_extension("png.sha256")).unwrap(),
        derived.sha256
    );
}

#[test]
fn sixteen_bit_normal_maps_flip_at_full_precision() {
    let fixture = fixture();
    let image =
        image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_raw(1, 1, vec![300, 1000, 600])
            .unwrap();
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb16(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let source_bytes = encoded.into_inner();
    let source = fixture._temporary.path().join("normal-16.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);

    let derived = fixture
        .store
        .derived_normal_flip_g(&asset, &source)
        .unwrap();
    let flipped = image::open(&derived.path).unwrap().to_rgb16();
    assert_eq!(flipped.as_raw(), &[300, 64535, 600]);
}

#[test]
fn a_changed_flipped_map_is_rebuilt() {
    let fixture = fixture();
    let source_bytes = png_rgba();
    let source = fixture._temporary.path().join("rebuild-normal.png");
    std::fs::write(&source, &source_bytes).unwrap();
    let asset = image_asset(&source_bytes);
    let derived = fixture
        .store
        .derived_normal_flip_g(&asset, &source)
        .unwrap();

    std::fs::write(&derived.path, b"changed").unwrap();
    let rebuilt = fixture
        .store
        .rebuild_derived_normal_flip_g(&asset, &source)
        .unwrap();
    assert_eq!(
        image::open(&rebuilt.path).unwrap().to_rgba8().as_raw(),
        &[10, 235, 30, 255, 40, 205, 60, 255]
    );
    let bytes = std::fs::read(&rebuilt.path).unwrap();
    assert_eq!(rebuilt.sha256, sha(&bytes));
    assert_eq!(
        std::fs::read_to_string(rebuilt.path.with_extension("png.sha256")).unwrap(),
        rebuilt.sha256
    );
}

#[test]
fn prune_keeps_used_flipped_maps_and_drops_the_rest() {
    let mut fixture = fixture();
    let used_bytes = png_rgba();
    let unused_bytes = png_rgba_with([1, 2, 3, 4, 5, 6]);
    let used = image_asset(&used_bytes);
    let unused = image_asset(&unused_bytes);
    let used_source = fixture._temporary.path().join("used-normal.png");
    let unused_source = fixture._temporary.path().join("unused-normal.png");
    std::fs::write(&used_source, &used_bytes).unwrap();
    std::fs::write(&unused_source, &unused_bytes).unwrap();
    let kept = fixture
        .store
        .derived_normal_flip_g(&used, &used_source)
        .unwrap();
    let dropped = fixture
        .store
        .derived_normal_flip_g(&unused, &unused_source)
        .unwrap();

    let import_source = fixture._temporary.path().join("import-normal.png");
    std::fs::write(&import_source, &used_bytes).unwrap();
    let mut staging = ImportStaging::new().unwrap();
    let lease = staging.stage_file(&used, &import_source).unwrap();
    let mut document = ProjectDocument::new_empty("Images");
    document.assets.insert(used.id, used);
    let batch = PreparedImport::new(document, vec![lease]).unwrap();
    fixture
        .session
        .apply(&fixture.session.revision(), &[Edit::ImportBatch { batch }])
        .unwrap();
    fixture.save();

    assert!(kept.path.exists());
    assert!(kept.path.with_extension("png.sha256").exists());
    assert!(!dropped.path.exists());
    assert!(!dropped.path.with_extension("png.sha256").exists());
}

#[test]
fn derived_normal_flip_g_rejects_non_image_assets() {
    let fixture = fixture();
    let bytes = encoded(&triangle(0.));
    let source = fixture._temporary.path().join("mesh.mesh");
    std::fs::write(&source, &bytes).unwrap();
    let asset = Asset {
        id: AssetId::new(),
        location: "Meshes/normal.mesh".into(),
        media_type: mesh::MEDIA_TYPE.into(),
        sha256: sha(&bytes),
        size: bytes.len() as u64,
        origin: None,

        references: Vec::new(),
    };

    assert!(matches!(
        fixture.store.derived_normal_flip_g(&asset, &source),
        Err(ProjectError::Invalid(_))
    ));
}

#[test]
fn derived_mask_rejects_non_image_assets() {
    let fixture = fixture();
    let bytes = encoded(&triangle(0.));
    let source = fixture._temporary.path().join("mesh.mesh");
    std::fs::write(&source, &bytes).unwrap();
    let asset = Asset {
        id: AssetId::new(),
        location: "Meshes/mask.mesh".into(),
        media_type: mesh::MEDIA_TYPE.into(),
        sha256: sha(&bytes),
        size: bytes.len() as u64,
        origin: None,

        references: Vec::new(),
    };

    assert!(matches!(
        fixture.store.derived_mask(&asset, &source, 0.5),
        Err(ProjectError::Invalid(_))
    ));
}
