//! GPU: a preview frame's deformed vertices rewrite the resident vertex
//! buffer, so picking follows the deformed mesh without a re-upload.
use protocol::geometry::{
    ArrayRef, Bounds, DrawRecord, GeometryManifest, INDEX_STRIDE, MeshRecord, POSITION_STRIDE,
    append_aligned_array, blob_header, indices_bytes, positions_bytes,
};
use protocol::preview_update::DeformedMesh;
use scene_view::preview::gizmo::Projector;
use scene_view::preview::update::{
    AppliedIds, ApplyResult, PreviewFrame, PreviewResources, PreviewUpdate,
};
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
use std::collections::BTreeMap;
use std::sync::Arc;

static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn triangle() -> (GeometryManifest, BTreeMap<String, Vec<u8>>) {
    let mut blob = blob_header().to_vec();
    let positions = ArrayRef {
        offset: append_aligned_array(
            &mut blob,
            &positions_bytes(&[[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]),
        ),
        count: 3,
        stride: POSITION_STRIDE,
    };
    let indices = ArrayRef {
        offset: append_aligned_array(&mut blob, &indices_bytes(&[0, 1, 2])),
        count: 3,
        stride: INDEX_STRIDE,
    };
    let mut manifest = GeometryManifest::new();
    manifest.supported_times = vec![0.];
    manifest.meshes.push(MeshRecord {
        mesh_id: 0,
        blob: "triangle.bin".into(),
        positions,
        indices,
        normals: None,
        uv: None,
        origin_f64: [0.; 3],
        bounds: Bounds {
            min: [-1., -1., 0.],
            max: [1., 1., 0.],
        },
    });
    manifest.draws.push(DrawRecord {
        mesh_id: 0,
        shape_index: 0,
        source: None,
        shape_type: "trianglemesh".into(),
        pick_id: 7,
        entity_id: None,
        instance_use_id: None,
        instance_source: None,
        bounds: Some(Bounds {
            min: [-1., -1., 0.],
            max: [1., 1., 0.],
        }),
        world_from_object: vec![[
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ]],
        reverse_orientation: false,
        material_id: None,
        interface: false,
        area_light: None,
        emitter_shape: None,
        alpha: None,
    });
    manifest.bounds = manifest.draws[0].bounds.clone();
    (manifest, BTreeMap::from([("triangle.bin".into(), blob)]))
}

fn resources(
    manifest: &GeometryManifest,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Arc<PreviewResources> {
    Arc::new(PreviewResources {
        base: 1,
        manifest: Arc::new(manifest.clone()),
        blobs: Arc::new(
            blobs
                .iter()
                .map(|(name, bytes)| (name.clone(), Arc::from(bytes.as_slice())))
                .collect(),
        ),
        editions: Default::default(),
        appearance_gen: 1,
        geometry_ids: Default::default(),
        appearance_ids: Default::default(),
        warning_count: 0,
        diagnostic_lines: Default::default(),
        object_bounds: Arc::new(BTreeMap::from([(
            0,
            Bounds {
                min: [-1., -1., 0.],
                max: [1., 1., 0.],
            },
        )])),
    })
}

fn frame(
    manifest: &GeometryManifest,
    request_id: u64,
    deformed_meshes: BTreeMap<u64, DeformedMesh>,
) -> PreviewFrame {
    PreviewFrame {
        base: 1,
        appearance_gen: 1,
        request_id,
        draws: manifest.draws.clone(),
        lights: manifest.lights.clone(),
        camera: manifest.camera.clone(),
        bounds: manifest.bounds.clone(),
        supported_times: manifest.supported_times.clone(),
        time_index: 0,
        changed_draws: Vec::new(),
        changed_lights: Vec::new(),
        deformed_meshes,
        bone_segments: Vec::new(),
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_deformed_frame_rewrites_the_vertex_buffer_and_pick_follows_it() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (manifest, blobs) = triangle();
    let mut renderer = PreviewRenderer::new().unwrap();
    let ids = AppliedIds {
        base: 1,
        appearance_gen: 1,
        request_id: 1,
    };
    let install = PreviewUpdate::InstallBase {
        ids,
        base_ids: AppliedIds::default(),
        resources: resources(&manifest, &blobs),
        frame: frame(&manifest, 1, BTreeMap::new()),
    };
    assert_eq!(
        renderer.apply_update(&install),
        ApplyResult::Applied { ids }
    );
    let uploads = renderer.stats().mesh_uploads;

    let camera = ViewerCamera {
        eye: [0., 0., 5.],
        target: [0.; 3],
        up: [0., 1., 0.],
        fov_y_degrees: 45.,
        near: 0.1,
        far: 100.,
        mirror: false,
    };
    let before = renderer
        .render(camera, 64, 64, PreviewMode::Solid, 0.0)
        .unwrap();
    let projector = Projector::new(&camera, 64, 64).unwrap();
    let original = projector.project([0., 0., 0.]).unwrap();
    assert_eq!(
        before
            .pick_at([original[0] / 64., original[1] / 64.])
            .unwrap(),
        7
    );

    let shifted = [[0.5, -1., 0.], [2.5, -1., 0.], [1.5, 1., 0.]];
    let deformed = DeformedMesh {
        positions: shifted.to_vec(),
        normals: vec![[0., 0., 1.]; 3],
        bounds: Bounds {
            min: [0.5, -1., 0.],
            max: [2.5, 1., 0.],
        },
    };
    let applied = AppliedIds {
        base: 1,
        appearance_gen: 1,
        request_id: 2,
    };
    let update = PreviewUpdate::ApplyFrame {
        ids: applied,
        frame: frame(&manifest, 2, BTreeMap::from([(0, deformed)])),
    };
    assert_eq!(
        renderer.apply_update(&update),
        ApplyResult::Applied { ids: applied }
    );
    assert_eq!(
        renderer.stats().mesh_uploads,
        uploads,
        "skinning must rewrite the existing buffer, not re-upload the mesh"
    );

    let after = renderer
        .render(camera, 64, 64, PreviewMode::Solid, 0.0)
        .unwrap();
    let moved = projector.project([1.5, 0., 0.]).unwrap();
    assert_eq!(
        after.pick_at([moved[0] / 64., moved[1] / 64.]).unwrap(),
        7,
        "the deformed triangle is pickable at its new position"
    );
    assert_eq!(
        after
            .pick_at([original[0] / 64., original[1] / 64.])
            .unwrap(),
        0,
        "the bind-pose position is empty"
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn deforming_and_restoring_a_mesh_rerenders_lit_shadow_maps() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skinned-shadow.pbrt");
    std::fs::write(
        &path,
        "WorldBegin\n\
         LightSource \"point\" \"point from\" [0 0 3] \"rgb I\" [20 20 20]\n\
         Shape \"trianglemesh\" \"point3 P\" [-1 -1 0 1 -1 0 0 1 0] \"integer indices\" [0 1 2]\n\
         WorldEnd\n",
    )
    .unwrap();
    let preview = scene_parse::parse_scene(&path, Default::default()).unwrap();
    let manifest = preview.manifest;
    let blobs = preview.blobs;
    let mut renderer = PreviewRenderer::new().unwrap();
    let ids = AppliedIds {
        base: 1,
        appearance_gen: 1,
        request_id: 1,
    };
    let install = PreviewUpdate::InstallBase {
        ids,
        base_ids: AppliedIds::default(),
        resources: resources(&manifest, &blobs),
        frame: frame(&manifest, 1, BTreeMap::new()),
    };
    assert_eq!(
        renderer.apply_update(&install),
        ApplyResult::Applied { ids }
    );
    let camera = ViewerCamera {
        eye: [0., 0., 5.],
        target: [0.; 3],
        up: [0., 1., 0.],
        fov_y_degrees: 45.,
        near: 0.1,
        far: 100.,
        mirror: false,
    };
    renderer
        .render(camera, 64, 64, PreviewMode::Lit, 0.0)
        .unwrap();
    assert_eq!(renderer.stats().shadow_renders, 1);

    let deformed = DeformedMesh {
        positions: vec![[-0.5, -1., 0.], [1.5, -1., 0.], [1., 1., 0.]],
        normals: Vec::new(),
        bounds: Bounds {
            min: [-0.5, -1., 0.],
            max: [1.5, 1., 0.],
        },
    };
    let deformed_ids = AppliedIds {
        request_id: 2,
        ..ids
    };
    let deformed_frame = PreviewUpdate::ApplyFrame {
        ids: deformed_ids,
        frame: frame(&manifest, 2, BTreeMap::from([(0, deformed)])),
    };
    assert_eq!(
        renderer.apply_update(&deformed_frame),
        ApplyResult::Applied { ids: deformed_ids }
    );
    renderer
        .render(camera, 64, 64, PreviewMode::Lit, 0.0)
        .unwrap();
    assert_eq!(
        renderer.stats().shadow_renders,
        2,
        "a deformed pose must invalidate the Lit shadow maps"
    );

    let bind_ids = AppliedIds {
        request_id: 3,
        ..ids
    };
    let bind_frame = PreviewUpdate::ApplyFrame {
        ids: bind_ids,
        frame: frame(&manifest, 3, BTreeMap::new()),
    };
    assert_eq!(
        renderer.apply_update(&bind_frame),
        ApplyResult::Applied { ids: bind_ids }
    );
    renderer
        .render(camera, 64, 64, PreviewMode::Lit, 0.0)
        .unwrap();
    assert_eq!(
        renderer.stats().shadow_renders,
        3,
        "restoring bind pose must invalidate the Lit shadow maps"
    );
}
