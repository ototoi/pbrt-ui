//! GPU: accumulated paths against closed-form answers.
use protocol::view::{Camera, Projection};
use scene_trace::{FrameKind, TraceRenderer};
use std::f64::consts::PI;

const SIZE: u32 = 16;
/// A 2x2 quad at the origin facing +Z.
const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"integer indices\" [0 1 2 0 2 3]\n";
/// A closed box around the origin.
const BOX: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 -1  1 -1 -1  1 1 -1  -1 1 -1  -1 -1 1  1 -1 1  1 1 1  -1 1 1] \
\"integer indices\" [0 1 2 0 2 3  4 5 6 4 6 7  0 1 5 0 5 4  3 2 6 3 6 7  0 3 7 0 7 4  1 2 6 1 6 5]\n";
const GLOWING: &str = "AreaLightSource \"diffuse\" \"bool twosided\" true\n";

fn load(options: &str, world: &str) -> scene_parse::PreviewGeometry {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scene.pbrt");
    std::fs::write(
        &path,
        format!("PixelFilter \"box\"\n{options}\nWorldBegin\n{world}\n"),
    )
    .unwrap();
    scene_parse::parse_scene(path, Default::default()).unwrap()
}

fn camera(eye: [f64; 3], target: [f64; 3], fov_y_degrees: f64) -> Camera {
    Camera {
        eye,
        target,
        up: [0., 1., 0.],
        projection: Projection::Perspective,
        fov_y_degrees,
        near: 0.01,
        far: 1e6,
        mirror: false,
    }
}

/// From +Z, seeing only the middle of `QUAD`.
fn front() -> Camera {
    camera([0., 0., 5.], [0.; 3], 10.)
}

fn renderer(options: &str, world: &str, camera: &Camera) -> TraceRenderer {
    let scene = load(options, world);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    renderer.set_view(camera, [SIZE, SIZE]).unwrap();
    renderer
}

/// The mean color, after checking that every pixel is finite.
fn average(options: &str, world: &str, camera: &Camera, samples: u32) -> [f64; 3] {
    let mut renderer = renderer(options, world, camera);
    for sample in 1..=samples {
        assert_eq!(renderer.step().unwrap().samples, sample);
    }
    let radiance = renderer.radiance().unwrap();
    assert_eq!((radiance.width, radiance.height), (SIZE, SIZE));
    assert_eq!(radiance.rgb.len(), 3 * (SIZE * SIZE) as usize);
    assert!(radiance.rgb.iter().all(|v| v.is_finite()));
    let mut sum = [0.; 3];
    for pixel in radiance.rgb.as_chunks::<3>().0 {
        for (sum, v) in sum.iter_mut().zip(pixel) {
            *sum += f64::from(*v);
        }
    }
    sum.map(|v| v / f64::from(SIZE * SIZE))
}

fn assert_grey(actual: [f64; 3], expected: f64, tolerance: f64, what: &str) {
    println!("{what}: {actual:?}, expected {expected}");
    for v in actual {
        assert!(
            (v - expected).abs() <= expected * tolerance,
            "{what}: {actual:?} is not {expected}"
        );
    }
}

fn depth(depth: u32) -> String {
    format!("Integrator \"volpath\" \"integer maxdepth\" {depth}")
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_furnace_gives_the_geometric_series() {
    let world = format!("{GLOWING}{BOX}");
    let inside = camera([0.; 3], [0.3, 0.2, -1.], 60.);
    for (bounces, expected) in [(0, 1.), (1, 1.5), (5, 1.96875)] {
        let actual = average(&depth(bounces), &world, &inside, 1024);
        assert_grey(actual, expected, 0.01, &format!("depth {bounces}"));
    }
}

/// The part of a point's hemisphere, cosine weighted, that a centered
/// parallel square covers.
fn form_factor(half_side: f64, height: f64) -> f64 {
    let a = half_side / height;
    let s = (1. + a * a).sqrt();
    4. / PI * a / s * (a / s).atan()
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn light_sampling_and_bsdf_sampling_agree() {
    // A speck of the floor under the light's center.
    let floor = camera([3., 0., 0.5], [0.; 3], 0.2);
    // Light sampling finds the small light, BSDF sampling the large one.
    for half_side in [0.05, 0.5, 10.] {
        let world = format!(
            "AttributeBegin\nScale 20 20 1\n{QUAD}AttributeEnd\nTranslate 0 0 1\nScale {half_side} {half_side} 1\n{GLOWING}{QUAD}"
        );
        let actual = average(&depth(1), &world, &floor, 4096);
        let expected = 0.5 * form_factor(half_side, 1.);
        assert_grey(actual, expected, 0.02, &format!("light of {half_side}"));
    }
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn an_interface_emitter_glows_and_is_seen_through() {
    let world = format!(
        "AttributeBegin\nMaterial \"interface\"\nAreaLightSource \"diffuse\"\n{QUAD}AttributeEnd\n\
         Translate 0 0 -1\nScale 3 3 1\nMaterial \"diffuse\" \"rgb reflectance\" [0 0 0]\n\
         AreaLightSource \"diffuse\" \"float scale\" 2\n{QUAD}"
    );
    for bounces in [0, 5] {
        let actual = average(&depth(bounces), &world, &front(), 512);
        assert_grey(actual, 3., 0.01, &format!("depth {bounces}"));
    }
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_light_emits_from_its_front_only() {
    let behind = camera([0., 0., -5.], [0.; 3], 10.);
    let one = format!("AreaLightSource \"diffuse\"\n{QUAD}");
    let two = format!("{GLOWING}{QUAD}");
    assert_grey(average(&depth(0), &one, &front(), 512), 1., 0.01, "front");
    assert_eq!(average(&depth(5), &one, &behind, 16), [0.; 3]);
    assert_grey(average(&depth(0), &two, &behind, 512), 1., 0.01, "both");
}

/// Light sampling must keep to the same side as hits do.
#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_light_facing_away_leaves_the_floor_dark() {
    let floor = camera([3., 0., 0.5], [0.; 3], 0.2);
    let world = |light: &str| {
        format!(
            "AttributeBegin\nScale 20 20 1\n{QUAD}AttributeEnd\nTranslate 0 0 1\n{light}\nAreaLightSource \"diffuse\"\n{QUAD}"
        )
    };
    assert_eq!(average(&depth(1), &world(""), &floor, 64), [0.; 3]);
    let expected = 0.5 * form_factor(1., 1.);
    for light in ["ReverseOrientation", "Rotate 180 1 0 0", "Scale 1 1 -1"] {
        let actual = average(&depth(1), &world(light), &floor, 4096);
        assert_grey(actual, expected, 0.02, light);
    }
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn the_film_scales_after_clamping() {
    let world = format!("AreaLightSource \"diffuse\"\n{QUAD}");
    let film = "Film \"rgb\" \"float iso\" 200 \"float scale\" 0.5";
    assert_grey(
        average(film, &world, &front(), 512),
        1.,
        0.01,
        "iso and scale",
    );
    let clamped = average(
        &format!("{film} \"float maxcomponentvalue\" 1e-3"),
        &world,
        &front(),
        512,
    );
    println!("clamped: {clamped:?}");
    // XYZ up to 1e-3, halved, is at most this much sRGB.
    assert!(clamped.iter().all(|v| v.abs() < 2e-3));
    assert!(clamped[1] > 1e-5);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_scene_without_lights_is_black() {
    let world = format!("LightSource \"point\"\n{QUAD}");
    assert_eq!(average("", &world, &front(), 8), [0.; 3]);
    assert_eq!(renderer("", &world, &front()).notes().len(), 1);
    assert_eq!(average("", "", &front(), 2), [0.; 3]);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_scene_far_from_the_origin_has_no_shadow_acne() {
    for (offset, scale) in [(1e7, 1.), (0., 1e-3), (0., 1e3)] {
        let world =
            format!("Translate {offset} 0 {offset}\nScale {scale} {scale} {scale}\n{GLOWING}{BOX}");
        let eye = [offset, 0., offset];
        let inside = camera(
            eye,
            [eye[0] + 0.3 * scale, 0.2 * scale, eye[2] - scale],
            60.,
        );
        let actual = average(&depth(5), &world, &inside, 1024);
        assert_grey(actual, 1.96875, 0.01, &format!("{scale} at {offset}"));
    }
}

/// The ground has no extent along its normal, so only its other coordinates
/// tell how far off a hit can be.
#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_large_flat_ground_does_not_shadow_itself() {
    let light = "AttributeBegin\nAreaLightSource \"diffuse\"\nShape \"trianglemesh\" \
\"point3 P\" [-.5 2 -.5  .5 2 -.5  .5 2 .5  -.5 2 .5] \"integer indices\" [0 1 2 0 2 3]\nAttributeEnd\n";
    let picture = |half_side: f64| {
        let h = half_side;
        let world = format!(
            "{light}Shape \"trianglemesh\" \"point3 P\" [-{h} 0 {h}  {h} 0 {h}  {h} 0 -{h}  -{h} 0 -{h}] \
\"integer indices\" [0 1 2 0 2 3]\n"
        );
        // Far enough aside that light arrives at a slant.
        let view = camera([0., 1., 4.], [0., 0., 2.6], 10.);
        average(&depth(1), &world, &view, 1024)
    };
    let expected = picture(3.);
    for half_side in [20., 1e3, 1e5] {
        let actual = picture(half_side);
        assert_grey(actual, expected[1], 0.02, &format!("ground {half_side}"));
    }
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn changing_the_view_or_scene_restarts() {
    let world = format!("{GLOWING}{QUAD}");
    let mut renderer = renderer("", &world, &front());
    let steps = |renderer: &mut TraceRenderer, count: u32| {
        (0..count).map(|_| renderer.step().unwrap().samples).last()
    };
    assert_eq!(steps(&mut renderer, 4), Some(4));
    renderer.set_view(&front(), [SIZE, SIZE]).unwrap();
    assert_eq!(steps(&mut renderer, 1), Some(5));
    // Nothing of the light may be left after looking away from it.
    let away = camera([0., 0., 5.], [0., 0., 9.], 10.);
    renderer.set_view(&away, [SIZE, SIZE]).unwrap();
    assert_eq!(steps(&mut renderer, 1), Some(1));
    assert!(renderer.radiance().unwrap().rgb.iter().all(|v| *v == 0.));
    renderer.set_view(&away, [SIZE, 2 * SIZE]).unwrap();
    assert_eq!(steps(&mut renderer, 2), Some(2));
    let scene = load("", &world);
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    assert_eq!(steps(&mut renderer, 1), Some(1));
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_failed_load_keeps_the_accumulation() {
    let world = format!("{GLOWING}{QUAD}");
    let mut renderer = renderer("", &world, &front());
    for _ in 0..4 {
        renderer.step().unwrap();
    }
    let broken = load("", &world);
    assert!(
        renderer
            .set_scene(&broken.manifest, &Default::default())
            .is_err()
    );
    assert!(renderer.set_view(&front(), [0, 0]).is_err());
    assert_eq!(renderer.step().unwrap().samples, 5);
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_radiance_without_samples_is_refused() {
    let mut empty = TraceRenderer::new().unwrap();
    assert!(empty.step().is_err());
    assert!(empty.radiance().is_err());
    let mut renderer = renderer("", QUAD, &front());
    assert!(renderer.radiance().is_err());
    assert!(renderer.frame(FrameKind::Raw).is_err());
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn the_raw_frame_shows_the_radiance_in_srgb() {
    let wide = camera([0., 0., 5.], [0.; 3], 45.);
    let mut renderer = renderer("", &format!("{GLOWING}{QUAD}"), &wide);
    renderer.step().unwrap();
    let radiance = renderer.radiance().unwrap();
    let raw = renderer.frame(FrameKind::Raw).unwrap();
    assert_eq!(
        raw.pick_ids,
        renderer.frame(FrameKind::Normal).unwrap().pick_ids
    );
    let pixels = radiance.rgb.as_chunks::<3>().0;
    for (linear, shown) in pixels.iter().zip(raw.rgba.as_chunks::<4>().0) {
        assert_eq!(shown[3], 255);
        for (v, byte) in linear.iter().zip(shown) {
            let v = v.clamp(0., 1.);
            let encoded = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            assert!((encoded * 255. - f32::from(*byte)).abs() <= 1.);
        }
    }
}
