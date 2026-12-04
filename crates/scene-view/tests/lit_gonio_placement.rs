//! Stage-3: projection/goniometric lights move by separating resource
//! preparation (image + slot + stats, once) from per-frame placement
//! evaluation. Translate + rotate + return restores the initial image;
//! nothing re-reads or re-uploads images or meshes; no per-light-kind list.
use scene_view::{PreviewMode, ViewerCamera};
use std::sync::Mutex;

static GPU: Mutex<()> = Mutex::new(());

const FLOOR: &str = "Material \"diffuse\" \"rgb reflectance\" [0.7 0.7 0.7]\nShape \"trianglemesh\" \"point3 P\" [-4 -4 0 4 -4 0 4 4 0 -4 4 0] \"integer indices\" [0 2 1 0 3 2]\n";

fn write_asymmetric_png(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    // Asymmetric 4x4 image (not symmetric under flip/rotate).
    let mut img = image::RgbaImage::new(4, 4);
    for y in 0..4 {
        for x in 0..4 {
            let v = ((x * 53 + y * 97) % 251) as u8;
            img.put_pixel(x, y, image::Rgba([v, 255 - v, (v / 2) + 20, 255]));
        }
    }
    let path = dir.join(name);
    img.save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    path
}

fn product(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    std::array::from_fn(|i| {
        let (row, column) = (i / 4, i % 4);
        (0..4).map(|k| a[row * 4 + k] * b[k * 4 + column]).sum()
    })
}

fn run(kind: &str) {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let map = write_asymmetric_png(dir.path(), "map.png");
    let source = format!(
        "Film \"rgb\" \"integer xresolution\" 48 \"integer yresolution\" 48\n\
         LookAt 0 0 6 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n\
         LightSource \"{kind}\" \"string filename\" [\"{}\"] \"rgb I\" [1 1 1] \"float scale\" [3]\n{FLOOR}",
        map.display()
    );
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, &source).unwrap();
    let scene = scene_parse::parse_scene(&path, scene_parse::ParseOptions::default()).unwrap();
    assert_eq!(scene.manifest.lights.len(), 1);

    let mut renderer = scene_view::PreviewRenderer::new().unwrap();
    renderer
        .upload_scene(&scene.manifest, &scene.blobs)
        .unwrap();
    // render once to commit lit textures
    let camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
    let _ = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    let baseline = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    let uploads = renderer.stats().mesh_uploads;
    let image_decodes = renderer.stats().image_decodes;
    let env_bakes = renderer.stats().environment_bakes;

    let mut moved = scene.manifest.clone();
    let original_world = moved.lights[0].world_from_light;
    // Translate + rotate (rotate about z 90 deg).
    let rot = [
        0., -1., 0., 0., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let translated = product(
        [
            1., 0., 0., 2., 0., 1., 0., -1., 0., 0., 1., 1., 0., 0., 0., 1.,
        ],
        original_world,
    );
    moved.lights[0].world_from_light = product(rot, translated);
    renderer
        .update_placements(&moved.draws, Some(&moved.lights))
        .unwrap();
    let _ = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    // No image re-decode / re-upload, no mesh upload, no re-scene-install.
    assert_eq!(
        renderer.stats().mesh_uploads,
        uploads,
        "no mesh upload on move"
    );
    assert_eq!(
        renderer.stats().image_decodes,
        image_decodes,
        "no image decode on move"
    );
    assert_eq!(
        renderer.stats().environment_bakes,
        env_bakes,
        "no env rebake on move"
    );

    // Return to base pose; restored image equals initial.
    renderer
        .update_placements(&scene.manifest.draws, Some(&scene.manifest.lights))
        .unwrap();
    let restored = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    assert_eq!(
        restored.rgba, baseline.rgba,
        "move + back restores the initial image for {kind}"
    );
    assert_eq!(renderer.stats().mesh_uploads, uploads);
    assert_eq!(renderer.stats().image_decodes, image_decodes);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn goniometric_light_move_and_back_restores_image() {
    run("goniometric");
}

#[test]
#[ignore = "requires a GPU adapter"]
fn projection_light_move_and_back_restores_image() {
    run("projection");
}

#[test]
#[ignore = "requires a GPU adapter"]
fn rotating_one_environment_light_rebakes_from_resident_sources() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let map = write_asymmetric_png(dir.path(), "environment.png");
    let source = format!(
        "Film \"rgb\" \"integer xresolution\" 48 \"integer yresolution\" 48\n\
         LookAt 0 0 6 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n\
         LightSource \"infinite\" \"string filename\" [\"{}\"]\n\
         LightSource \"infinite\" \"string filename\" [\"{}\"] \"float scale\" [0.2]\n\
         Material \"diffuse\"\nShape \"sphere\" \"float radius\" [0.8]",
        map.display(),
        map.display(),
    );
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let scene = scene_parse::parse_scene(&path, scene_parse::ParseOptions::default()).unwrap();
    let camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
    let mut renderer = scene_view::PreviewRenderer::new().unwrap();
    renderer
        .upload_scene(&scene.manifest, &scene.blobs)
        .unwrap();
    let initial = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap()
        .rgba;
    let before = renderer.stats();
    assert_eq!(before.image_decodes, 1);
    assert_eq!(before.environment_source_uploads, 1);
    let mut moved = scene.manifest.clone();
    let rotation = [
        1., 0., 0., 0., 0., 0., -1., 0., 0., 1., 0., 0., 0., 0., 0., 1.,
    ];
    moved.lights[0].world_from_light = product(rotation, moved.lights[0].world_from_light);
    renderer
        .update_placements(&moved.draws, Some(&moved.lights))
        .unwrap();
    let rotated = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap()
        .rgba;
    assert_ne!(initial, rotated);
    let after = renderer.stats();
    assert_eq!(after.image_decodes, before.image_decodes);
    assert_eq!(
        after.environment_source_uploads,
        before.environment_source_uploads
    );
    assert_eq!(after.environment_bakes, before.environment_bakes + 1);
    assert_eq!(after.mesh_uploads, before.mesh_uploads);

    moved.lights[0].world_from_light[3] += 8.;
    renderer
        .update_placements(&moved.draws, Some(&moved.lights))
        .unwrap();
    assert_eq!(renderer.stats().environment_bakes, after.environment_bakes);

    renderer
        .update_placements(&scene.manifest.draws, Some(&scene.manifest.lights))
        .unwrap();
    assert_eq!(
        renderer
            .render(camera, 48, 48, PreviewMode::Lit, 0.)
            .unwrap()
            .rgba,
        initial
    );
    assert_eq!(
        renderer.stats().environment_source_uploads,
        before.environment_source_uploads
    );
}

/// An area light is a draw: moving its emitter moves the light. The moved
/// frame matches a scene built directly at the new pose, and moving back
/// restores the first image, with no mesh upload or image decode.
#[test]
#[ignore = "requires a GPU adapter"]
fn area_light_move_matches_a_direct_build_and_back_restores_image() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let scene_at = |x: f64| {
        let source = format!(
            "Film \"rgb\" \"integer xresolution\" 48 \"integer yresolution\" 48\n\
             LookAt 0 0 6 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n\
             AttributeBegin\nTranslate {x} 0.5 1.5\n\
             AreaLightSource \"diffuse\" \"rgb L\" [6 6 6] \"bool twosided\" true\n\
             Shape \"trianglemesh\" \"point3 P\" [-0.5 -0.5 0 0.5 -0.5 0 0.5 0.5 0 -0.5 0.5 0] \"integer indices\" [0 1 2 0 2 3]\n\
             AttributeEnd\n{FLOOR}"
        );
        let path = dir.path().join(format!("scene-{x}.pbrt"));
        std::fs::write(&path, &source).unwrap();
        scene_parse::parse_scene(&path, scene_parse::ParseOptions::default()).unwrap()
    };
    let render_fresh = |scene: &scene_parse::PreviewGeometry| {
        let mut renderer = scene_view::PreviewRenderer::new().unwrap();
        renderer
            .upload_scene(&scene.manifest, &scene.blobs)
            .unwrap();
        let camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
        let _ = renderer
            .render(camera, 48, 48, PreviewMode::Lit, 0.)
            .unwrap();
        renderer
            .render(camera, 48, 48, PreviewMode::Lit, 0.)
            .unwrap()
    };
    let here = scene_at(0.);
    let there = scene_at(1.);
    let emitter = here
        .manifest
        .draws
        .iter()
        .position(|draw| draw.area_light.is_some())
        .expect("an area-light draw");
    let direct_moved = render_fresh(&there);

    let mut renderer = scene_view::PreviewRenderer::new().unwrap();
    renderer.upload_scene(&here.manifest, &here.blobs).unwrap();
    let camera = ViewerCamera::from_manifest(&here.manifest, 1.0);
    let _ = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    let baseline = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    let uploads = renderer.stats().mesh_uploads;
    let decodes = renderer.stats().image_decodes;

    let mut moved = here.manifest.clone();
    moved.draws[emitter].world_from_object =
        there.manifest.draws[emitter].world_from_object.clone();
    renderer
        .update_placements(&moved.draws, Some(&moved.lights))
        .unwrap();
    let updated = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    assert_ne!(updated.rgba, baseline.rgba, "the move changes the lighting");
    let worst = updated
        .rgba
        .iter()
        .zip(&direct_moved.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        worst <= 2,
        "updated vs direct build differ by up to {worst}"
    );

    renderer
        .update_placements(&here.manifest.draws, Some(&here.manifest.lights))
        .unwrap();
    let restored = renderer
        .render(camera, 48, 48, PreviewMode::Lit, 0.)
        .unwrap();
    assert_eq!(
        restored.rgba, baseline.rgba,
        "moving back restores the first image"
    );
    assert_eq!(renderer.stats().mesh_uploads, uploads, "no mesh upload");
    assert_eq!(renderer.stats().image_decodes, decodes, "no image decode");
}
