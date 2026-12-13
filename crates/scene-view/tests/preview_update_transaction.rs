use protocol::preview_update::DeformedMesh;
use scene_view::preview::update::{
    AppliedIds, ApplyResult, PreviewFrame, PreviewResources, PreviewUpdate,
};
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
use std::collections::BTreeMap;
use std::sync::Arc;

#[test]
#[ignore = "requires a GPU adapter"]
fn rejected_appearance_update_leaves_the_committed_frame_and_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, "WorldBegin\nShape \"sphere\"\nWorldEnd\n").unwrap();
    let preview = scene_parse::parse_scene(&path, Default::default()).unwrap();
    let manifest = Arc::new(preview.manifest);
    let mut renderer = PreviewRenderer::new().unwrap();
    let base = AppliedIds {
        base: 1,
        appearance_gen: 1,
        request_id: 1,
    };
    let changed = AppliedIds {
        base: 1,
        appearance_gen: 2,
        request_id: 2,
    };
    let resources = |ids: AppliedIds| {
        Arc::new(PreviewResources {
            base: ids.base,
            appearance_gen: ids.appearance_gen,
            manifest: manifest.clone(),
            blobs: Arc::new(
                preview
                    .blobs
                    .iter()
                    .map(|(name, bytes)| (name.clone(), Arc::from(bytes.as_slice())))
                    .collect(),
            ),
            editions: Default::default(),
            geometry_ids: Default::default(),
            appearance_ids: Default::default(),
            warning_count: 0,
            diagnostic_lines: Default::default(),
            object_bounds: Default::default(),
        })
    };
    let frame = |ids: AppliedIds| PreviewFrame {
        base: ids.base,
        appearance_gen: ids.appearance_gen,
        request_id: ids.request_id,
        draws: manifest.draws.clone(),
        lights: manifest.lights.clone(),
        camera: manifest.camera.clone(),
        bounds: manifest.bounds.clone(),
        supported_times: manifest.supported_times.clone(),
        time_index: 0,
        changed_draws: Vec::new(),
        changed_lights: Vec::new(),
        deformed_meshes: Default::default(),
        bone_segments: Vec::new(),
        animation_seconds: 0.0,
    };
    let install = PreviewUpdate::InstallBase {
        ids: base,
        base_ids: AppliedIds::default(),
        resources: resources(base),
        frame: frame(base),
    };
    assert_eq!(
        renderer.apply_update(&install),
        ApplyResult::Applied { ids: base }
    );
    let camera = ViewerCamera::from_manifest(&manifest, 1.0);
    let before = renderer
        .render(camera, 32, 32, PreviewMode::Solid, 0.0)
        .unwrap();
    let uploads = renderer.stats().mesh_uploads;

    let mut bad = frame(changed);
    bad.draws[0].mesh_id = u64::MAX;
    let invalid = PreviewUpdate::UpdateAppearance {
        ids: changed,
        base_ids: base,
        resources: resources(changed),
        frame: bad,
    };
    assert!(matches!(
        renderer.apply_update(&invalid),
        ApplyResult::Error { .. }
    ));
    assert_eq!(renderer.applied_ids(), base);
    let after = renderer
        .render(camera, 32, 32, PreviewMode::Solid, 0.0)
        .unwrap();
    assert_eq!(after.rgba, before.rgba);
    assert_eq!(after.pick_ids, before.pick_ids);

    let valid = PreviewUpdate::UpdateAppearance {
        ids: changed,
        base_ids: base,
        resources: resources(changed),
        frame: frame(changed),
    };
    assert_eq!(
        renderer.apply_update(&valid),
        ApplyResult::Applied { ids: changed }
    );
    assert!(
        matches!(renderer.apply_update(&install), ApplyResult::OutOfDate { ids, .. } if ids == changed)
    );
    assert_eq!(renderer.stats().mesh_uploads, uploads);
}

fn test_resources(
    preview: &scene_parse::PreviewGeometry,
    ids: AppliedIds,
) -> Arc<PreviewResources> {
    Arc::new(PreviewResources {
        base: ids.base,
        appearance_gen: ids.appearance_gen,
        manifest: Arc::new(preview.manifest.clone()),
        blobs: Arc::new(
            preview
                .blobs
                .iter()
                .map(|(name, bytes)| (name.clone(), Arc::from(bytes.as_slice())))
                .collect(),
        ),
        editions: Default::default(),
        geometry_ids: Default::default(),
        appearance_ids: Default::default(),
        warning_count: 0,
        diagnostic_lines: Default::default(),
        object_bounds: Default::default(),
    })
}

fn test_frame(manifest: &protocol::geometry::GeometryManifest, ids: AppliedIds) -> PreviewFrame {
    PreviewFrame {
        base: ids.base,
        appearance_gen: ids.appearance_gen,
        request_id: ids.request_id,
        draws: manifest.draws.clone(),
        lights: manifest.lights.clone(),
        camera: manifest.camera.clone(),
        bounds: manifest.bounds.clone(),
        supported_times: manifest.supported_times.clone(),
        time_index: 0,
        changed_draws: Vec::new(),
        changed_lights: Vec::new(),
        deformed_meshes: Default::default(),
        bone_segments: Vec::new(),
        animation_seconds: 0.0,
    }
}

fn renderer_with_base() -> (PreviewRenderer, scene_parse::PreviewGeometry, AppliedIds) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, "WorldBegin\nShape \"sphere\"\nWorldEnd\n").unwrap();
    let preview = scene_parse::parse_scene(&path, Default::default()).unwrap();
    let ids = AppliedIds {
        base: 1,
        appearance_gen: 1,
        request_id: 1,
    };
    let mut renderer = PreviewRenderer::new().unwrap();
    let install = PreviewUpdate::InstallBase {
        ids,
        base_ids: AppliedIds::default(),
        resources: test_resources(&preview, ids),
        frame: test_frame(&preview.manifest, ids),
    };
    assert_eq!(
        renderer.apply_update(&install),
        ApplyResult::Applied { ids }
    );
    (renderer, preview, ids)
}

fn deformed(positions: Vec<[f32; 3]>) -> DeformedMesh {
    DeformedMesh {
        positions,
        normals: Vec::new(),
        bounds: protocol::geometry::Bounds {
            min: [0.; 3],
            max: [0.; 3],
        },
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn rejected_deformed_frame_leaves_the_committed_scene_and_can_be_retried() {
    let (mut renderer, preview, base) = renderer_with_base();
    let camera = ViewerCamera::from_manifest(&preview.manifest, 1.0);
    let before = renderer
        .render(camera, 32, 32, PreviewMode::Solid, 0.0)
        .unwrap();
    let mesh_id = preview.manifest.meshes[0].mesh_id;
    let mesh = &preview.manifest.meshes[0];
    let positions = protocol::geometry::read_f32x3_array(
        preview.blobs.get(&mesh.blob).unwrap(),
        &mesh.positions,
    )
    .unwrap();
    let mut nonfinite = positions.clone();
    nonfinite[0][0] = f32::NAN;
    let mut moved_draws = preview.manifest.draws.clone();
    for matrix in &mut moved_draws[0].world_from_object {
        matrix[3] += 1.;
    }
    let changed = AppliedIds {
        request_id: 2,
        ..base
    };
    let invalid = [
        BTreeMap::from([(mesh_id, deformed(vec![[0.; 3]; positions.len() + 1]))]),
        BTreeMap::from([(mesh_id, deformed(nonfinite))]),
        BTreeMap::from([(u64::MAX, deformed(Vec::new()))]),
    ];
    for deformed_meshes in invalid {
        let mut frame = test_frame(&preview.manifest, changed);
        frame.draws = moved_draws.clone();
        frame.deformed_meshes = deformed_meshes;
        let update = PreviewUpdate::ApplyFrame {
            ids: changed,
            frame,
        };
        assert!(matches!(
            renderer.apply_update(&update),
            ApplyResult::Error { .. }
        ));
        assert_eq!(renderer.applied_ids(), base);
        let after = renderer
            .render(camera, 32, 32, PreviewMode::Solid, 0.0)
            .unwrap();
        assert_eq!(after.rgba, before.rgba);
        assert_eq!(after.pick_ids, before.pick_ids);
    }

    let mut frame = test_frame(&preview.manifest, changed);
    frame.draws = moved_draws;
    let valid = PreviewUpdate::ApplyFrame {
        ids: changed,
        frame,
    };
    assert_eq!(
        renderer.apply_update(&valid),
        ApplyResult::Applied { ids: changed }
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn rejected_deformed_resource_update_leaves_the_committed_scene_and_can_be_retried() {
    let (mut renderer, preview, base) = renderer_with_base();
    let camera = ViewerCamera::from_manifest(&preview.manifest, 1.0);
    let before = renderer
        .render(camera, 32, 32, PreviewMode::Solid, 0.0)
        .unwrap();
    let changed = AppliedIds {
        appearance_gen: 2,
        request_id: 2,
        ..base
    };
    let mut bad = test_frame(&preview.manifest, changed);
    bad.draws[0].world_from_object[0][3] += 1.;
    bad.deformed_meshes =
        BTreeMap::from([(preview.manifest.meshes[0].mesh_id, deformed(Vec::new()))]);
    let invalid = PreviewUpdate::UpdateAppearance {
        ids: changed,
        base_ids: base,
        resources: test_resources(&preview, changed),
        frame: bad,
    };
    assert!(matches!(
        renderer.apply_update(&invalid),
        ApplyResult::Error { .. }
    ));
    assert_eq!(renderer.applied_ids(), base);
    let after = renderer
        .render(camera, 32, 32, PreviewMode::Solid, 0.0)
        .unwrap();
    assert_eq!(after.rgba, before.rgba);
    assert_eq!(after.pick_ids, before.pick_ids);

    let mut frame = test_frame(&preview.manifest, changed);
    frame.draws[0].world_from_object[0][3] += 1.;
    let valid = PreviewUpdate::UpdateAppearance {
        ids: changed,
        base_ids: base,
        resources: test_resources(&preview, changed),
        frame,
    };
    assert_eq!(
        renderer.apply_update(&valid),
        ApplyResult::Applied { ids: changed }
    );
}
