//! GPU: images of the first surface each ray meets.
use protocol::geometry::GeometryManifest;
use protocol::view::{Camera, Projection};
use scene_trace::{Frame, FrameKind, TraceRenderer};

const SIZE: u32 = 65;
const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"integer indices\" [0 1 2 0 2 3]\n";
/// `normal * 0.5 + 0.5` for +Z, sRGB encoded.
const PLUS_Z: [u8; 3] = [188, 188, 255];

fn load(world: &str) -> scene_parse::PreviewGeometry {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scene.pbrt");
    std::fs::write(&path, format!("WorldBegin\n{world}\n")).unwrap();
    scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap()
}

fn camera_at(eye: [f64; 3], target: [f64; 3]) -> Camera {
    Camera {
        eye,
        target,
        up: [0., 1., 0.],
        projection: Projection::Perspective,
        fov_y_degrees: 45.,
        near: 0.01,
        far: 1e6,
        mirror: false,
    }
}

/// A renderer holding `world`, seen from +Z.
fn renderer(world: &str) -> TraceRenderer {
    let scene = load(world);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    renderer
        .set_view(&camera_at([0., 0., 5.], [0.; 3]), [SIZE, SIZE])
        .unwrap();
    renderer
}

fn render(world: &str, kind: FrameKind) -> Frame {
    renderer(world).frame(kind).unwrap()
}

fn pixel(frame: &Frame, x: u32, y: u32) -> ([u8; 3], u32) {
    let at = (y * frame.width + x) as usize;
    let rgba = &frame.rgba[at * 4..at * 4 + 4];
    assert_eq!(rgba[3], 255);
    ([rgba[0], rgba[1], rgba[2]], frame.pick_ids[at])
}

fn center(frame: &Frame) -> ([u8; 3], u32) {
    pixel(frame, SIZE / 2, SIZE / 2)
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_supported_adapter_opens_a_device() {
    TraceRenderer::support().unwrap();
    TraceRenderer::new().unwrap();
}

/// The NVIDIA driver vanishes from the process after about 12 rounds of
/// loading and unloading it, which leaving the view would do each time.
#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn the_adapter_stays_available_after_many_openings() {
    for round in 0..20 {
        TraceRenderer::support().unwrap_or_else(|error| panic!("round {round}: {error}"));
    }
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn normal_albedo_and_pick_at_the_center() {
    let world = format!("Material \"diffuse\" \"rgb reflectance\" [1 0 0.2122307]\n{QUAD}");
    let normal = render(&world, FrameKind::Normal);
    assert_eq!((normal.width, normal.height), (SIZE, SIZE));
    let (color, pick) = center(&normal);
    assert_eq!(color, PLUS_Z);
    assert_ne!(pick, 0);
    assert_eq!(pixel(&normal, 0, 0), ([0; 3], 0), "background");
    let (color, _) = center(&render(&world, FrameKind::Albedo));
    assert_eq!(color, [255, 0, 127]);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn an_interface_is_seen_through_but_picked() {
    let world = format!(
        "{QUAD}AttributeBegin\nMaterial \"interface\"\nTranslate 0 0 1\nRotate 30 0 1 0\nScale 0.2 0.2 1\n{QUAD}AttributeEnd\n"
    );
    let frame = render(&world, FrameKind::Normal);
    let (color, pick) = center(&frame);
    let (_, wall) = pixel(&frame, 22, 32); // beside the small interface quad
    assert_eq!(color, PLUS_Z);
    assert!(pick != 0 && wall != 0 && pick != wall);
    // Behind the wall it is hidden, and the wall is picked.
    let behind = render(
        &world.replace("0 0 1\nRotate", "0 0 -1\nRotate"),
        FrameKind::Normal,
    );
    assert_eq!(center(&behind).1, wall);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_scene_far_from_the_origin_looks_the_same() {
    let draw = |x: f64| {
        let scene = load(&format!(
            // Tilted, so that no ray meets the pole, where triangles tie.
            "Translate {x} 0 0\nRotate 30 1 1 0\nShape \"sphere\" \"float radius\" 1"
        ));
        let mut renderer = TraceRenderer::new().unwrap();
        renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
        renderer
            .set_view(&camera_at([x, 0., 5.], [x, 0., 0.]), [SIZE, SIZE])
            .unwrap();
        renderer.frame(FrameKind::Normal).unwrap()
    };
    let (near, far) = (draw(0.), draw(1e7));
    assert_ne!(center(&near).1, 0);
    assert_eq!(near.pick_ids, far.pick_ids);
    assert!(
        near.rgba
            .iter()
            .zip(&far.rgba)
            .all(|(a, b)| a.abs_diff(*b) <= 1)
    );
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_failed_load_keeps_the_previous_scene() {
    let scene = load(QUAD);
    let mut renderer = TraceRenderer::new().unwrap();
    let frame = |renderer: &mut TraceRenderer| renderer.frame(FrameKind::Normal);
    renderer
        .set_view(&camera_at([0., 0., 5.], [0.; 3]), [SIZE, SIZE])
        .unwrap();
    assert_eq!(frame(&mut renderer).unwrap_err(), "no scene uploaded");
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let before = frame(&mut renderer).unwrap();
    assert!(
        renderer
            .set_scene(&scene.manifest, &Default::default())
            .is_err()
    );
    assert_eq!(frame(&mut renderer).unwrap().rgba, before.rgba);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_frame_without_a_view_is_refused() {
    let scene = load(QUAD);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    assert_eq!(
        renderer.frame(FrameKind::Normal).unwrap_err(),
        "no view set"
    );
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn an_empty_scene_draws_the_background() {
    let mut renderer = renderer(QUAD);
    renderer
        .set_scene(&GeometryManifest::new(), &Default::default())
        .unwrap();
    let frame = renderer.frame(FrameKind::Normal).unwrap();
    assert!(frame.pick_ids.iter().all(|pick| *pick == 0));
    assert!(frame.rgba.chunks(4).all(|pixel| pixel == [0, 0, 0, 255]));
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_flattened_shape_does_not_hide_the_rest() {
    let mut renderer = renderer(&format!(
        "AttributeBegin\nScale 1 1 0\n{QUAD}AttributeEnd\n{QUAD}"
    ));
    assert_eq!(renderer.notes().len(), 1);
    let left_out = renderer.notes()[0].pick_id;
    let (_, pick) = center(&renderer.frame(FrameKind::Normal).unwrap());
    assert!(pick != 0 && Some(pick) != left_out);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn moving_the_camera_moves_the_picture() {
    let mut renderer = renderer(QUAD);
    let before = renderer.frame(FrameKind::Normal).unwrap();
    renderer
        .set_view(&camera_at([10., 0., 5.], [10., 0., 0.]), [SIZE, SIZE])
        .unwrap();
    assert_eq!(center(&renderer.frame(FrameKind::Normal).unwrap()).1, 0);
    renderer
        .set_view(&camera_at([0., 0., 5.], [0.; 3]), [SIZE, SIZE])
        .unwrap();
    let after = renderer.frame(FrameKind::Normal).unwrap();
    assert_eq!((after.rgba, after.pick_ids), (before.rgba, before.pick_ids));
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn invalid_views_are_refused() {
    let mut renderer = renderer(QUAD);
    let good = camera_at([0., 0., 5.], [0.; 3]);
    for size in [[0, 10], [20_000, 1], [4000, 4000]] {
        assert!(renderer.set_view(&good, size).is_err(), "{size:?}");
    }
    assert!(
        renderer
            .set_view(&camera_at([0.; 3], [0.; 3]), [10, 10])
            .is_err()
    );
}

/// Scenes to compare with the viewport: the shared fixtures, and every kind
/// of placement with and without normals.
fn comparison_scenes() -> Vec<(&'static str, scene_parse::PreviewGeometry)> {
    let fixture = |name: &str| {
        let path = format!("{}/../../tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap()
    };
    let with_normals = QUAD.replace(
        "\"integer indices\"",
        "\"normal3 N\" [0 0 1  0.5 0 1  0 0.5 1  0 0 1] \"integer indices\"",
    );
    let mut placements = String::new();
    for (row, placement) in [
        "Scale -1 1 1",
        "Scale 1 1 -1",
        "ReverseOrientation\nRotate 20 0 1 0",
        "Rotate 30 1 1 0\nScale 1 2 0.5",
    ]
    .iter()
    .enumerate()
    {
        for (column, quad) in [QUAD, &with_normals].iter().enumerate() {
            placements += &format!(
                "AttributeBegin\nTranslate {} {} 0\nScale 0.4 0.4 0.4\n{placement}\n{quad}AttributeEnd\n",
                column as f64 * 1.5 - 0.75,
                row as f64 - 1.5,
            );
        }
    }
    placements += &format!(
        "AttributeBegin\nMaterial \"interface\"\nTranslate 0.75 0 1\nScale 0.3 0.3 1\n{QUAD}AttributeEnd\n"
    );
    // In the same place the visible wall is picked, whichever comes first.
    let coincident = format!(
        "AttributeBegin\nMaterial \"interface\"\n{QUAD}AttributeEnd\n{QUAD}Translate 1.5 0 0\n{QUAD}Material \"interface\"\n{QUAD}"
    );
    vec![
        ("coincident interface", load(&coincident)),
        ("editor-preview", fixture("editor-preview.pbrt")),
        ("instances-preview", fixture("instances-preview.pbrt")),
        ("placements", load(&placements)),
    ]
}

/// scene-view rasterises the same pixel centers, so apart from edges both
/// agree. Never widen the limits to make this pass.
#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn normals_and_picks_match_the_viewport() {
    let [width, height] = [320, 240];
    let total = (width * height) as usize;
    let mut viewport = scene_view::PreviewRenderer::new().unwrap();
    viewport.set_fxaa(false);
    let mut tracer = TraceRenderer::new().unwrap();
    for (name, scene) in comparison_scenes() {
        viewport
            .upload_scene(&scene.manifest, &scene.blobs)
            .unwrap();
        tracer.set_scene(&scene.manifest, &scene.blobs).unwrap();
        for mirror in [false, true] {
            let mut camera = if scene.manifest.camera.is_some() {
                scene_view::ViewerCamera::from_manifest(&scene.manifest, 4. / 3.)
            } else {
                scene_view::ViewerCamera::from_protocol(camera_at([0.5, 0.3, 6.], [0.; 3]))
            };
            camera.mirror ^= mirror;
            let theirs = viewport
                .render(camera, width, height, scene_view::PreviewMode::Normal, 0.)
                .unwrap();
            tracer
                .set_view(&camera.to_protocol(), [width, height])
                .unwrap();
            let ours = tracer.frame(FrameKind::Normal).unwrap();
            let covered = ours.pick_ids.iter().filter(|pick| **pick != 0).count();
            let picks = (0..total)
                .filter(|at| ours.pick_ids[*at] != theirs.pick_ids[*at])
                .count();
            // Where both picked the same shape. Behind an interface that can
            // be the background, which the two color differently.
            let color = |rgba: &[u8], at: usize| [rgba[at * 4], rgba[at * 4 + 1], rgba[at * 4 + 2]];
            let backgrounds = (color(&ours.rgba, 0), color(&theirs.rgba, 0));
            assert_eq!((ours.pick_ids[0], theirs.pick_ids[0]), (0, 0), "{name}");
            let normals = (0..total)
                .filter(|at| {
                    let (a, b) = (color(&ours.rgba, *at), color(&theirs.rgba, *at));
                    ours.pick_ids[*at] != 0
                        && ours.pick_ids[*at] == theirs.pick_ids[*at]
                        && (a, b) != backgrounds
                        && a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 2)
                })
                .count();
            println!("{name} mirror {mirror}: covered {covered}, picks {picks}, normals {normals}");
            assert!(covered > total / 20, "{name}: only {covered} pixels hit");
            assert!(picks * 200 <= total, "{name}: {picks} picks differ");
            assert!(normals * 100 <= total, "{name}: {normals} normals differ");
        }
    }
}
