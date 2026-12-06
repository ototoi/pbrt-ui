use scene_view::preview::update::{
    AppliedIds, ApplyResult, PreviewFrame, PreviewResources, PreviewUpdate,
};
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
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
