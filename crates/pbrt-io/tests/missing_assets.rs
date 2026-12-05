use pbrt_io::{Error, asset_store_paths, export_project, import_project, stage_snapshot_assets};
use project::*;
use std::fs;

const PLY: &str = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";

/// A file deleted outside the application only matters when something
/// still refers to it: an unused asset's missing file must not stop
/// preview, render or Export.
#[test]
fn an_unreferenced_missing_asset_does_not_block_staging_or_export() {
    let home = tempfile::tempdir().unwrap();
    // Different bytes, or import stores the two files as one asset.
    fs::write(home.path().join("used.ply"), PLY).unwrap();
    fs::write(
        home.path().join("unused.ply"),
        PLY.replace("0 1 0", "0 2 0"),
    )
    .unwrap();
    fs::write(
        home.path().join("scene.pbrt"),
        "WorldBegin\n\
         Shape \"plymesh\" \"string filename\" [\"used.ply\"]\n\
         Shape \"plymesh\" \"string filename\" [\"unused.ply\"]\n",
    )
    .unwrap();
    let project = home.path().join("project");
    let (store, mut session) = import_project(
        &home.path().join("scene.pbrt"),
        &project,
        &Default::default(),
        || false,
    )
    .unwrap();
    let asset = |suffix: &str| {
        session
            .snapshot()
            .document()
            .assets
            .values()
            .find(|asset| asset.location.ends_with(suffix))
            .cloned()
            .unwrap()
    };
    let (used, unused) = (asset("/used.mesh"), asset("/unused.mesh"));
    // Delete the shape that refers to unused.mesh, then its file.
    let shape = session
        .snapshot()
        .document()
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .find(|node| match &node.data {
            NodeKind::Entity { parameters, .. } => parameters
                .iter()
                .any(|p| p.values == ParameterValues::Assets(vec![unused.id])),
            _ => false,
        })
        .map(|node| node.id)
        .unwrap();
    session
        .apply(&session.revision(), &[Edit::DeleteNode { node: shape }])
        .unwrap();
    fs::remove_file(project.join("Assets").join(&unused.location)).unwrap();

    let snapshot = session.snapshot();
    let staged = home.path().join("staged");
    fs::create_dir(&staged).unwrap();
    let names = stage_snapshot_assets(&snapshot, &store, &staged, &|| false).unwrap();
    assert!(names.contains_key(&used.id));
    assert!(!names.contains_key(&unused.id));
    let paths = asset_store_paths(&snapshot, &store).unwrap();
    assert!(!paths.contains_key(&unused.id));
    export_project(&snapshot, &store, &home.path().join("export"), None, || {
        false
    })
    .unwrap();

    // A referenced asset's missing file is still an error.
    fs::remove_file(project.join("Assets").join(&used.location)).unwrap();
    let staged = home.path().join("staged-again");
    fs::create_dir(&staged).unwrap();
    let error = stage_snapshot_assets(&snapshot, &store, &staged, &|| false).unwrap_err();
    assert!(
        matches!(error, Error::AssetMissing { asset, .. } if asset == used.id),
        "{error}"
    );
    assert!(matches!(
        asset_store_paths(&snapshot, &store),
        Err(Error::AssetMissing { .. })
    ));
}
