//! GPU: images of the first surface each ray meets.
use protocol::geometry::GeometryManifest;
use protocol::view::{Camera, Projection};
use scene_trace::{Frame, FrameKind, TraceRenderer};
use std::collections::BTreeMap;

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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_supported_adapter_opens_a_device() {
    TraceRenderer::support().unwrap();
    TraceRenderer::new().unwrap();
}

/// The NVIDIA driver vanishes from the process after about 12 rounds of
/// loading and unloading it, which leaving the view would do each time.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn the_adapter_stays_available_after_many_openings() {
    for round in 0..20 {
        TraceRenderer::support().unwrap_or_else(|error| panic!("round {round}: {error}"));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
            .set_scene(&scene.manifest, &BTreeMap::<String, Vec<u8>>::new())
            .is_err()
    );
    assert_eq!(frame(&mut renderer).unwrap().rgba, before.rgba);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn an_empty_scene_draws_the_background() {
    let mut renderer = renderer(QUAD);
    renderer
        .set_scene(
            &GeometryManifest::new(),
            &BTreeMap::<String, Vec<u8>>::new(),
        )
        .unwrap();
    let frame = renderer.frame(FrameKind::Normal).unwrap();
    assert!(frame.pick_ids.iter().all(|pick| *pick == 0));
    assert!(frame.rgba.chunks(4).all(|pixel| pixel == [0, 0, 0, 255]));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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

/// macOS moves what the GPU has not used for a few seconds out of its memory.
/// With wgpu 31.0.1, no ray then hit the shapes of a scene put together anew.
/// One shape alone is not moved out.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn shapes_are_still_there_after_a_rest() {
    const ACROSS: usize = 40;
    let mut world = String::new();
    for i in 0..ACROSS * ACROSS {
        let [x, y] = [i % ACROSS, i / ACROSS].map(|v| v as f64 * 0.1 - 2.);
        let (right, top) = (x + 0.1, y + 0.1);
        // Each at its own depth, so that it is a mesh of its own.
        let z = i as f64 * 1e-5;
        world += &format!(
            "Shape \"trianglemesh\" \"point3 P\" [{x} {y} {z}  {right} {y} {z}  {right} {top} {z}  {x} {top} {z}] \"integer indices\" [0 1 2 0 2 3]\n"
        );
    }
    let mut renderer = renderer(&world);
    std::thread::sleep(std::time::Duration::from_secs(5));
    let frame = renderer.frame(FrameKind::Normal).unwrap();
    let hit = frame.pick_ids.iter().filter(|pick| **pick != 0).count();
    // The shapes cover 2 of the 2.07 to each side.
    assert!(hit > 3800, "{hit} pixels");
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
    // In the same place the visible wall is picked, whichever comes first. The
    // two walls must not overlap: which of them is picked depends on the GPU.
    let coincident = format!(
        "AttributeBegin\nMaterial \"interface\"\n{QUAD}AttributeEnd\n{QUAD}Translate 2.1 0 0\n{QUAD}Material \"interface\"\n{QUAD}"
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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

/// `QUAD` with the texture coordinates of an upright picture.
const PICTURE: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"point2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n";

/// The albedo of `PICTURE` under `transform`, showing `picture` as "t".
fn albedo_of(picture: &image::RgbImage, options: &str, transform: &str) -> Frame {
    let directory = tempfile::tempdir().unwrap();
    picture.save(directory.path().join("t.png")).unwrap();
    let path = directory.path().join("scene.pbrt");
    let world = format!(
        "WorldBegin\nTexture \"t\" \"spectrum\" \"imagemap\" \"string filename\" \"t.png\" {options}\n\
         Material \"diffuse\" \"texture reflectance\" \"t\"\n{transform}\n{PICTURE}"
    );
    std::fs::write(&path, world).unwrap();
    let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    assert!(renderer.notes().is_empty(), "{:?}", renderer.notes());
    let camera = camera_at([0., 0., 5.], [0.; 3]);
    renderer.set_view(&camera, [SIZE, SIZE]).unwrap();
    renderer.frame(FrameKind::Albedo).unwrap()
}

/// Every pixel that shows the quad, with its texture coordinates.
fn on_the_picture() -> impl Iterator<Item = (u32, u32, [f64; 2])> {
    let half = 5. * 22.5f64.to_radians().tan();
    let place = move |pixel: u32| ((f64::from(pixel) + 0.5) / f64::from(SIZE) * 2. - 1.) * half;
    let inside = move |v: f64| v.abs() < 0.999;
    (0..SIZE * SIZE).filter_map(move |i| {
        let (x, y) = (i % SIZE, i / SIZE);
        // As in pbrt, +X is on the left when looking along -Z.
        let (at_x, at_y) = (-place(x), -place(y));
        (inside(at_x) && inside(at_y)).then(|| (x, y, [at_x, at_y].map(|v| v * 0.5 + 0.5)))
    })
}

/// pbrt's bilinear lookup, by its definition. `None` is what is outside of a
/// black image.
fn lookup(picture: &image::RgbImage, [u, v]: [f64; 2], wrap: &str) -> [f64; 3] {
    let size = [picture.width(), picture.height()].map(i64::from);
    let texel = |at: [i64; 2]| {
        let mut inside = [0; 2];
        for axis in 0..2 {
            inside[axis] = match wrap {
                "repeat" => at[axis].rem_euclid(size[axis]),
                "clamp" => at[axis].clamp(0, size[axis] - 1),
                _ if (0..size[axis]).contains(&at[axis]) => at[axis],
                _ => return [0.; 3],
            };
        }
        picture
            .get_pixel(inside[0] as u32, inside[1] as u32)
            .0
            .map(|v| f64::from(v) / 255.)
    };
    let p = [u * size[0] as f64 - 0.5, (1. - v) * size[1] as f64 - 0.5];
    let first = p.map(|v| v.floor() as i64);
    let mut sum = [0.; 3];
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let weight = |axis: usize, offset: i64| {
            let after = p[axis] - first[axis] as f64;
            if offset == 1 { after } else { 1. - after }
        };
        let color = texel([first[0] + x, first[1] + y]);
        for (sum, color) in sum.iter_mut().zip(color) {
            *sum += weight(0, x) * weight(1, y) * color;
        }
    }
    sum
}

fn srgb(linear: f64) -> f64 {
    if linear <= 0.0031308 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn images_wrap_like_pbrt() {
    // Odd and not square, so that a power of two cannot hide a mistake.
    let picture = image::RgbImage::from_fn(3, 2, |x, y| {
        image::Rgb([
            60 + 70 * x as u8,
            250 - 100 * y as u8,
            40 * (x + 3 * y) as u8,
        ])
    });
    let mut compared = 0;
    for wrap in ["repeat", "clamp", "black"] {
        let options = format!(
            "\"string encoding\" \"linear\" \"string wrap\" \"{wrap}\" \"float uscale\" 3 \"float udelta\" -1.2 \"float vscale\" 2 \"float vdelta\" -.5"
        );
        let frame = albedo_of(&picture, &options, "");
        for (x, y, [u, v]) in on_the_picture() {
            let expected = lookup(&picture, [3. * u - 1.2, 2. * v - 0.5], wrap);
            let (actual, _) = pixel(&frame, x, y);
            for (a, e) in actual.iter().zip(expected) {
                let off = (f64::from(*a) - srgb(e) * 255.).abs();
                // Steep near black.
                let near = off <= if e < 0.05 { 3. } else { 1.5 };
                assert!(near, "{wrap} at {x} {y}: {actual:?} is not {expected:?}");
            }
            compared += 1;
        }
    }
    assert!(compared > 1000);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn images_stand_upright() {
    let mut picture = image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 255]));
    for (x, y) in (0..4).flat_map(|x| (0..4).map(move |y| (x, y))) {
        picture.put_pixel(x, y, image::Rgb([255, 0, 0]));
    }
    let near = |frame: &Frame, x: u32, y: u32| pixel(frame, x, y).0;
    // Seen from +Z, where u grows to the left.
    for (transform, red) in [("", 44), ("Scale -1 1 1", 20)] {
        let frame = albedo_of(&picture, "", transform);
        assert_eq!(near(&frame, red, 20), [255, 0, 0], "{transform}");
        for (x, y) in [(64 - red, 20), (20, 44), (44, 44)] {
            assert_eq!(near(&frame, x, y), [0, 0, 255], "{transform} {x} {y}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn the_albedo_shows_the_image() {
    let colors = [
        [[204, 51, 26], [51, 179, 51]],
        [[26, 51, 204], [230, 230, 230]],
    ];
    let of = |x: u32, y: u32| colors[y as usize / 8][x as usize / 8];
    let picture = image::RgbImage::from_fn(16, 16, |x, y| image::Rgb(of(x, y)));
    let frame = albedo_of(&picture, "", "");
    let mut compared = 0;
    for (x, y, [u, v]) in on_the_picture() {
        let place = [u * 16., (1. - v) * 16.];
        // Away from where two colors blend.
        if place
            .iter()
            .any(|v| (v - 8.).abs() < 0.6 || *v < 0.6 || *v > 15.4)
        {
            continue;
        }
        let expected = of(place[0] as u32, place[1] as u32);
        let (actual, _) = pixel(&frame, x, y);
        assert!(
            actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
            "{x} {y}: {actual:?} is not {expected:?}"
        );
        compared += 1;
    }
    assert!(compared > 300, "{compared}");
}

/// More images than a Metal shader takes one by one (96 or 128).
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn every_image_of_a_large_scene_is_shown() {
    const ACROSS: usize = 20;
    let color = |i: usize| [(i * 37 % 256) as u8, (i / 2) as u8, 100];
    let place = |i: usize| [i % ACROSS, i / ACROSS].map(|v| (v as f64 - 9.5) * 0.2);
    let directory = tempfile::tempdir().unwrap();
    let mut world = "WorldBegin\n".to_owned();
    for i in 0..ACROSS * ACROSS {
        image::RgbImage::from_pixel(1, 1, image::Rgb(color(i)))
            .save(directory.path().join(format!("{i}.png")))
            .unwrap();
        let [x, y] = place(i);
        world += &format!(
            "AttributeBegin\nTexture \"{i}\" \"spectrum\" \"imagemap\" \"string filename\" \"{i}.png\"\n\
             Material \"diffuse\" \"texture reflectance\" \"{i}\"\n\
             Translate {x} {y} 0\nScale 0.1 0.1 1\n{PICTURE}AttributeEnd\n"
        );
    }
    let path = directory.path().join("scene.pbrt");
    std::fs::write(&path, world).unwrap();
    let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    assert!(renderer.notes().is_empty(), "{:?}", renderer.notes()[0]);
    let camera = camera_at([0., 0., 5.], [0.; 3]);
    renderer.set_view(&camera, [SIZE, SIZE]).unwrap();
    let frame = renderer.frame(FrameKind::Albedo).unwrap();
    let half = 5. * 22.5f64.to_radians().tan();
    for i in 0..ACROSS * ACROSS {
        // +X is on the left, +Y at the top.
        let [x, y] = place(i).map(|v| ((1. - v / half) / 2. * f64::from(SIZE)) as u32);
        let (actual, _) = pixel(&frame, x, y);
        let expected = color(i);
        assert!(
            actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
            "image {i}: {actual:?} is not {expected:?}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn holes_are_not_picked() {
    let directory = tempfile::tempdir().unwrap();
    // The left half of the picture is a hole.
    image::GrayImage::from_fn(8, 8, |x, _| image::Luma([if x < 4 { 0 } else { 255 }]))
        .save(directory.path().join("a.png"))
        .unwrap();
    let path = directory.path().join("scene.pbrt");
    let cut = PICTURE.trim_end();
    let world = format!(
        "WorldBegin\nTexture \"a\" \"float\" \"imagemap\" \"string filename\" \"a.png\"\n\
         {cut} \"texture alpha\" \"a\"\nTranslate 0 0 -1\n{cut}\nTranslate 0 0 2\n\
         AreaLightSource \"diffuse\"\n{cut} \"float alpha\" 0\n"
    );
    std::fs::write(&path, world).unwrap();
    let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let camera = camera_at([0., 0., 5.], [0.; 3]);
    renderer.set_view(&camera, [SIZE, SIZE]).unwrap();
    let ids: Vec<_> = scene.manifest.draws.iter().map(|d| d.pick_id).collect();
    for kind in [FrameKind::Normal, FrameKind::Albedo] {
        let frame = renderer.frame(kind).unwrap();
        // u grows to the left, so the hole is on the right.
        assert_eq!(pixel(&frame, 24, 32).1, ids[0], "{kind:?}");
        assert_eq!(pixel(&frame, 40, 32).1, ids[1], "{kind:?}");
    }
}
