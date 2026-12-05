use pbrt_io::{export_project, import_project_with_report};
use project::*;
use std::fs;

const QUAD: &[u8] = b"ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3\n";

fn import(
    scene: &str,
    files: &[(&str, &[u8])],
) -> (
    tempfile::TempDir,
    ProjectStore,
    ProjectSession,
    pbrt_io::ImportReport,
) {
    let home = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        fs::write(home.path().join(name), bytes).unwrap();
    }
    let source = home.path().join("scene.pbrt");
    fs::write(&source, scene).unwrap();
    let (store, session, report) = import_project_with_report(
        &source,
        &home.path().join("project"),
        &Default::default(),
        || false,
    )
    .unwrap();
    (home, store, session, report)
}

fn shape_nodes(document: &ProjectDocument) -> Vec<&Node> {
    document
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .filter(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Shape,
                    ..
                }
            )
        })
        .collect()
}

fn implementation(node: &Node) -> &str {
    match &node.data {
        NodeKind::Entity { implementation, .. } => implementation,
        _ => panic!("expected shape entity"),
    }
}

fn filename_asset(node: &Node) -> AssetId {
    match &node.data {
        NodeKind::Entity { parameters, .. } => parameters
            .iter()
            .find(|parameter| parameter.name == "filename")
            .and_then(|parameter| match &parameter.values {
                ParameterValues::Assets(ids) => ids.first().copied(),
                _ => None,
            })
            .unwrap(),
        _ => panic!("expected shape entity"),
    }
}

#[test]
fn a_plymesh_imports_as_a_mesh_asset() {
    let (_home, store, session, report) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"quad.ply\"\n",
        &[("quad.ply", QUAD)],
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let document = session.document();
    assert_eq!(document.assets.len(), 1);
    let shape = shape_nodes(document)[0];
    let asset_id = filename_asset(shape);
    let asset = &document.assets[&asset_id];
    assert_eq!(asset.media_type, mesh::MEDIA_TYPE);
    assert_eq!(asset.location, "Meshes/quad.mesh");
    let decoded = mesh::decode(&fs::read(store.asset_path(asset_id).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded, mesh::from_ply("quad.ply", QUAD).unwrap().mesh);
    assert!(
        document
            .assets
            .values()
            .all(|asset| !asset.location.starts_with("Data/"))
    );
}

#[test]
fn a_gzip_ply_imports_as_the_same_mesh() {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gzip, QUAD).unwrap();
    let gzip = gzip.finish().unwrap();
    let (_home, _store, session, _) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"quad.ply\"\nShape \"plymesh\" \"string filename\" \"quad.ply.gz\"\n",
        &[("quad.ply", QUAD), ("quad.ply.gz", &gzip)],
    );
    assert_eq!(session.document().assets.len(), 1);
    let shapes = shape_nodes(session.document());
    assert_eq!(shapes.len(), 2);
    assert_eq!(filename_asset(shapes[0]), filename_asset(shapes[1]));
}

#[test]
fn the_same_ply_twice_is_one_mesh_asset() {
    let (_home, _store, session, _) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"a.ply\"\nShape \"plymesh\" \"string filename\" \"b.ply\"\n",
        &[("a.ply", QUAD), ("b.ply", QUAD)],
    );
    assert_eq!(session.document().assets.len(), 1);
    let shapes = shape_nodes(session.document());
    assert_eq!(filename_asset(shapes[0]), filename_asset(shapes[1]));
}

#[test]
fn an_unreadable_ply_is_kept_with_a_warning() {
    let (_home, _store, session, report) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"bad.ply\"\n",
        &[("bad.ply", b"ply\nformat ascii 1.0\nelement vertex 1\n")],
    );
    let shape = shape_nodes(session.document())[0];
    let asset = &session.document().assets[&filename_asset(shape)];
    assert_eq!(asset.media_type, "application/x-ply");
    assert_eq!(asset.location, "Meshes/bad.ply");
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| d.code == "mesh_kept")
            .count(),
        1
    );
}

#[test]
fn a_ply_over_the_resource_limits_fails_the_import_before_decoding() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("huge.ply"),
        b"ply\nformat binary_little_endian 1.0\nelement vertex 20000000\nproperty float x\nproperty float y\nproperty float z\nend_header\n",
    )
    .unwrap();
    let source = home.path().join("scene.pbrt");
    fs::write(
        &source,
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"huge.ply\"\n",
    )
    .unwrap();
    let result = import_project_with_report(
        &source,
        &home.path().join("project"),
        &Default::default(),
        || false,
    );
    assert!(
        matches!(
            result,
            Err(pbrt_io::Error::Project(ProjectError::ResourceLimit(_)))
        ),
        "{:?}",
        result.map(|_| ())
    );
}

#[test]
fn a_trianglemesh_st_becomes_the_mesh_uvs() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0 0 0 1 0 0 0 1 0] "point2 st" [0 0 1 0 0 1]
"#;
    let (_home, store, session, report) = import(scene, &[]);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let shape = shape_nodes(session.document())[0];
    let NodeKind::Entity { parameters, .. } = &shape.data else {
        unreachable!();
    };
    assert_eq!(
        parameters
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["filename"]
    );
    let asset_id = filename_asset(shape);
    let decoded = mesh::decode(&fs::read(store.asset_path(asset_id).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded.uvs, Some(vec![[0., 0.], [1., 0.], [0., 1.]]));
}

#[test]
fn a_trianglemesh_uv_wins_over_st_like_r4() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0 0 0 1 0 0 0 1 0]
    "point2 st" [9 9 9 9 9 9] "point2 uv" [0 0 1 0 0 1]
"#;
    let (_home, store, session, _report) = import(scene, &[]);
    let shape = shape_nodes(session.document())[0];
    let NodeKind::Entity { parameters, .. } = &shape.data else {
        unreachable!();
    };
    assert_eq!(parameters.len(), 1, "st must not stay on the shape");
    let decoded =
        mesh::decode(&fs::read(store.asset_path(filename_asset(shape)).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded.uvs, Some(vec![[0., 0.], [1., 0.], [0., 1.]]));
}

#[test]
fn skipped_faces_are_reported() {
    let pentagon = b"ply\nformat ascii 1.0\nelement vertex 5\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n2 0 0\n2 1 0\n0 1 0\n5 0 1 2 3 4\n";
    let (_home, _store, session, report) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"pentagon.ply\"\n",
        &[("pentagon.ply", pentagon)],
    );
    let asset = session.document().assets.values().next().unwrap();
    assert_eq!(asset.media_type, mesh::MEDIA_TYPE);
    let skipped = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "mesh_faces_skipped")
        .collect::<Vec<_>>();
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].message.contains('1'));
}

#[test]
fn an_imported_mesh_renders_through_its_derived_ply() {
    let (home, store, session, _) = import(
        "WorldBegin\nShape \"plymesh\" \"string filename\" \"quad.ply\"\n",
        &[("quad.ply", QUAD)],
    );
    let asset = session.document().assets.values().next().unwrap();
    let output = export_project(
        &session.snapshot(),
        &store,
        &home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let scene = fs::read_to_string(output).unwrap();
    let bundle_path = format!("assets/{}-quad.ply", asset.id);
    assert!(scene.contains(&bundle_path));
    let exported = home.path().join("export").join(bundle_path);
    assert_eq!(
        mesh::from_ply(
            &exported.display().to_string(),
            &fs::read(exported).unwrap()
        )
        .unwrap()
        .mesh,
        mesh::from_ply("quad.ply", QUAD).unwrap().mesh
    );
}

#[test]
fn a_trianglemesh_imports_as_a_plymesh() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0.1 0 0 1 0 0 0 1 0 1 1 0]
    "integer indices" [0 1 2 1 3 2]
    "normal3 N" [0 0 1 0 0 1 0 0 1 0 0 1]
    "point2 uv" [0 0 1 0 0 1 1 1]
    "integer faceIndices" [4 7]
    "float alpha" 0.5
"#;
    let (_home, store, session, report) = import(scene, &[]);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let shape = shape_nodes(session.document())[0];
    assert_eq!(implementation(shape), "plymesh");
    let NodeKind::Entity { parameters, .. } = &shape.data else {
        unreachable!();
    };
    assert_eq!(
        parameters
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["filename", "alpha"]
    );
    let asset_id = filename_asset(shape);
    let asset = &session.document().assets[&asset_id];
    assert_eq!(asset.media_type, mesh::MEDIA_TYPE);
    assert_eq!(asset.location, "Meshes/trianglemesh.mesh");
    let decoded = mesh::decode(&fs::read(store.asset_path(asset_id).unwrap()).unwrap()).unwrap();
    assert_eq!(
        decoded.positions,
        mesh::Positions::F64(vec![
            [0.1, 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 1., 0.]
        ])
    );
    assert_eq!(decoded.normals, Some(vec![[0., 0., 1.]; 4]));
    assert_eq!(
        decoded.uvs,
        Some(vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]])
    );
    assert_eq!(decoded.face_indices, Some(vec![4, 7]));
    assert!(
        session
            .document()
            .assets
            .values()
            .all(|asset| !asset.location.starts_with("Data/"))
    );
}

#[test]
fn a_three_point_trianglemesh_needs_no_indices() {
    let (_home, store, session, _) = import(
        "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0]\n",
        &[],
    );
    let shape = shape_nodes(session.document())[0];
    assert_eq!(implementation(shape), "plymesh");
    let asset = &session.document().assets[&filename_asset(shape)];
    let decoded = mesh::decode(&fs::read(store.asset_path(asset.id).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded.triangles, [[0, 1, 2]]);
}

#[test]
fn a_trianglemesh_with_s_keeps_tangents() {
    let (_home, store, session, report) = import(
        "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"vector3 S\" [1 0 0 1 0 0 1 0 0]\n",
        &[],
    );
    let shape = shape_nodes(session.document())[0];
    assert_eq!(implementation(shape), "plymesh");
    let asset = &session.document().assets[&filename_asset(shape)];
    let decoded = mesh::decode(&fs::read(store.asset_path(asset.id).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded.tangents.as_deref(), Some(&[[1., 0., 0.]; 3][..]));
    assert!(report.diagnostics.is_empty());
}

#[test]
fn a_trianglemesh_with_normal_spelling_s_keeps_tangents() {
    // pbrt accepts S written as vector, vector3, normal or normal3.
    for spelling in ["normal", "normal3", "vector"] {
        let (_home, store, session, report) = import(
            &format!(
                "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"{spelling} S\" [1 0 0 1 0 0 1 0 0]\n"
            ),
            &[],
        );
        let shape = shape_nodes(session.document())[0];
        let asset = &session.document().assets[&filename_asset(shape)];
        let decoded =
            mesh::decode(&fs::read(store.asset_path(asset.id).unwrap()).unwrap()).unwrap();
        assert_eq!(
            decoded.tangents.as_deref(),
            Some(&[[1., 0., 0.]; 3][..]),
            "{spelling}"
        );
        assert!(
            report.diagnostics.is_empty(),
            "{spelling}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn a_tangent_mesh_exports_as_the_same_trianglemesh() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0.1 0 0 1 0 0 0 1 0] "integer indices" [0 1 2] "normal N" [0 0 1 0 0 1 0 0 1] "vector3 S" [1 0 0 1 0 0 1 0 0] "point2 uv" [0 0 1 0 0 1]
"#;
    let (home, store, session, _) = import(scene, &[]);
    let output = export_project(
        &session.snapshot(),
        &store,
        &home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let exported_text = fs::read_to_string(&output).unwrap();
    for expected in [
        "Shape \"trianglemesh\"",
        "\"point3 P\"",
        "\"integer indices\"",
        "\"normal3 N\"",
        "\"vector3 S\"",
        "\"point2 uv\"",
    ] {
        assert!(
            exported_text.contains(expected),
            "missing {expected}: {exported_text}"
        );
    }
    let exported_scene = scene_parse::document::read_document(&output).unwrap();
    let directive = exported_scene
        .directives
        .iter()
        .find(|directive| directive.name == "Shape")
        .unwrap();
    let source_scene =
        scene_parse::document::read_document(&home.path().join("scene.pbrt")).unwrap();
    let source = source_scene
        .directives
        .iter()
        .find(|directive| directive.name == "Shape")
        .unwrap();
    assert_eq!(directive.positional_text(0), Some("trianglemesh"));
    for name in ["P", "indices", "N", "S", "uv"] {
        let value = |directive: &scene_parse::Directive| {
            directive
                .parameters
                .iter()
                .find(|parameter| parameter.name == name)
                .map(|parameter| parameter.values.clone())
        };
        assert_eq!(value(directive), value(source), "{name}");
    }
    assert!(
        !home
            .path()
            .join("export/assets")
            .read_dir()
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "ply"))
    );
}

#[test]
fn a_tangent_mesh_drops_plymesh_only_parameters() {
    // Exercise an imported tangent shape with a plymesh-only parameter added in the project.
    let (home, store, session, _) = import(
        "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 2] \"vector3 S\" [1 0 0 1 0 0 1 0 0]\n",
        &[],
    );
    let mut session = session;
    let id = shape_nodes(session.document())[0].id;
    session
        .apply(
            &session.revision(),
            &[Edit::SetParameter {
                target: ParameterTarget::Node(id),
                name: "edgelength".into(),
                value_type: "float".into(),
                value: Some(Parameter::floats("edgelength", [1.])),
            }],
        )
        .unwrap();
    let output = export_project(
        &session.snapshot(),
        &store,
        &home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    assert!(!fs::read_to_string(output).unwrap().contains("edgelength"));
}

#[test]
fn the_preview_program_inlines_a_tangent_mesh() {
    let (home, store, session, _) = import(
        "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 2] \"vector3 S\" [1 0 0 1 0 0 1 0 0]\n",
        &[],
    );
    let program =
        pbrt_io::program_from_project(&session.snapshot(), &store, &Default::default(), || false)
            .unwrap();
    let shape = program
        .directives
        .iter()
        .find(|directive| directive.name == "Shape")
        .unwrap();
    assert_eq!(shape.positional_text(0), Some("trianglemesh"));
    assert!(
        shape
            .parameters
            .iter()
            .any(|parameter| parameter.name == "S")
    );
    let _ = home;
}

#[test]
fn a_broken_trianglemesh_is_kept_with_a_warning() {
    let (_home, _store, session, report) = import(
        "WorldBegin\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 7]\n",
        &[],
    );
    assert_eq!(
        implementation(shape_nodes(session.document())[0]),
        "trianglemesh"
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "mesh_kept")
            .count(),
        1
    );
}

#[test]
fn an_imported_trianglemesh_renders_like_before() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0.1 0 0 1 0 0 0 1 0] "integer indices" [0 1 2]
"#;
    let (home, store, session, _) = import(scene, &[]);
    let asset = session.document().assets.values().next().unwrap();
    let output = export_project(
        &session.snapshot(),
        &store,
        &home.path().join("export"),
        None,
        || false,
    )
    .unwrap();
    let exported_scene = fs::read_to_string(output).unwrap();
    let bundle_path = format!("assets/{}-trianglemesh.ply", asset.id);
    assert!(exported_scene.contains(&bundle_path));
    let exported = home.path().join("export").join(bundle_path);
    let result = mesh::from_ply(
        &exported.display().to_string(),
        &fs::read(exported).unwrap(),
    )
    .unwrap()
    .mesh;
    assert_eq!(
        result.positions,
        mesh::Positions::F32(vec![[0.1, 0., 0.], [1., 0., 0.], [0., 1., 0.]])
    );
    assert_eq!(result.triangles, [[0, 1, 2]]);
}

/// A tangent mesh is emitted inline from its `.mesh` bytes; bytes changed
/// outside the app since the snapshot are refused, as staged assets are.
#[test]
fn a_tangent_mesh_changed_outside_is_refused_at_export() {
    let scene = r#"WorldBegin
Shape "trianglemesh" "point3 P" [0.1 0 0 1 0 0 0 1 0] "integer indices" [0 1 2] "normal N" [0 0 1 0 0 1 0 0 1] "vector3 S" [1 0 0 1 0 0 1 0 0] "point2 uv" [0 0 1 0 0 1]
"#;
    let (home, store, session, _) = import(scene, &[]);
    let asset = session
        .document()
        .assets
        .values()
        .find(|asset| asset.media_type == mesh::MEDIA_TYPE)
        .unwrap()
        .id;
    let path = store.asset_path(asset).unwrap();
    let mut changed = mesh::decode(&fs::read(&path).unwrap()).unwrap();
    let mesh::Positions::F64(points) = &mut changed.positions else {
        panic!("expected f64 positions")
    };
    points[0][0] = 5.;
    let mut bytes = Vec::new();
    mesh::encode(&changed, &mut bytes).unwrap();
    fs::write(&path, bytes).unwrap();
    let error = export_project(
        &session.snapshot(),
        &store,
        &home.path().join("export"),
        None,
        || false,
    )
    .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
}
