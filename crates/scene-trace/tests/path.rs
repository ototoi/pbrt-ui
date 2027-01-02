//! GPU: accumulated paths against closed-form answers.
use protocol::view::{Camera, Projection};
use scene_trace::{FrameKind, Model, TraceRenderer};
use std::collections::BTreeMap;
use std::f64::consts::PI;

const SIZE: u32 = 16;
/// A 2x2 quad at the origin facing +Z.
const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"integer indices\" [0 1 2 0 2 3]\n";
/// A closed box around the origin.
const BOX: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 -1  1 -1 -1  1 1 -1  -1 1 -1  -1 -1 1  1 -1 1  1 1 1  -1 1 1] \
\"integer indices\" [0 1 2 0 2 3  4 5 6 4 6 7  0 1 5 0 5 4  3 2 6 3 6 7  0 3 7 0 7 4  1 2 6 1 6 5]\n";
const GLOWING: &str = "AreaLightSource \"diffuse\" \"bool twosided\" true\n";

/// `QUAD` with the texture coordinates of an upright picture.
const PICTURE: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"point2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n";

/// The pictures the scenes name.
fn save_pictures(directory: &std::path::Path) {
    let rgb = |name: &str, color: [u8; 3]| {
        let picture = image::RgbImage::from_pixel(1, 1, image::Rgb(color));
        picture.save(directory.join(name)).unwrap();
    };
    rgb("color.png", [51, 102, 204]);
    rgb("white.png", [255; 3]);
    let sun = image::Rgb32FImage::from_fn(64, 64, |x, y| {
        image::Rgb([if (x, y) == (32, 32) { 1e4 } else { 0. }; 3])
    });
    sun.save(directory.join("sun.exr")).unwrap();
    // Leaning towards +X and +Y.
    rgb("tilt.png", [178, 128, 218]);
    rgb("tilt-y.png", [128, 178, 218]);
    let grey = image::GrayImage::from_pixel(1, 1, image::Luma([77]));
    grey.save(directory.join("grey.png")).unwrap();
    let clear = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 102]));
    clear.save(directory.join("rgba.png")).unwrap();
    let flat = vec![32768u16, 32768, 65535];
    let flat = image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(1, 1, flat).unwrap();
    flat.save(directory.join("flat.png")).unwrap();
    let cut = image::RgbaImage::from_fn(2, 2, |x, y| {
        image::Rgba([255, 0, 0, [[255, 64], [128, 0]][y as usize][x as usize]])
    });
    cut.save(directory.join("cut.png")).unwrap();
    let half = image::GrayImage::from_pixel(1, 1, image::Luma([128]));
    half.save(directory.join("half.png")).unwrap();
    let stripes = image::GrayImage::from_fn(16, 1, |x, _| image::Luma([255 * (x / 4 % 2) as u8]));
    stripes.save(directory.join("stripes.png")).unwrap();
    image::RgbImage::from_fn(16, 16, |x, y| image::Rgb(corner(x / 8, y / 8)))
        .save(directory.join("quad.png"))
        .unwrap();
}

/// The quarters of `quad.png`, from its top left.
fn corner(x: u32, y: u32) -> [u8; 3] {
    [
        [[204, 51, 26], [51, 179, 51]],
        [[26, 51, 204], [230, 230, 230]],
    ][y as usize][x as usize]
}

fn load(options: &str, world: &str) -> scene_parse::PreviewGeometry {
    let directory = tempfile::tempdir().unwrap();
    save_pictures(directory.path());
    let path = directory.path().join("scene.pbrt");
    std::fs::write(
        &path,
        format!("PixelFilter \"box\"\n{options}\nWorldBegin\n{world}\n"),
    )
    .unwrap();
    let options = scene_parse::ParseOptions {
        normal_maps: true,
        ..Default::default()
    };
    scene_parse::parse_scene(path, options).unwrap()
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_scene_without_lights_is_black() {
    let world = format!("LightSource \"projection\"\n{QUAD}");
    assert_eq!(average("", &world, &front(), 8), [0.; 3]);
    assert_eq!(renderer("", &world, &front()).notes().len(), 1);
    assert_eq!(average("", "", &front(), 2), [0.; 3]);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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

/// The shader leaves out what a scene does not use.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_scene_looks_the_same_whatever_came_before() {
    let texture = image_texture("c", "spectrum", "color.png", "");
    let quad = QUAD.trim_end();
    let textured = format!(
        "{texture}AttributeBegin\n{GLOWING}Translate 0 0 9\nRotate 180 0 1 0\nScale 9 9 1\n{QUAD}AttributeEnd\n\
         Material \"diffuse\" \"texture reflectance\" \"c\"\n"
    );
    let worlds = [
        format!("{GLOWING}{QUAD}"),
        format!("{GLOWING}{quad} \"float alpha\" .5\n"),
        format!("{textured}{QUAD}"),
        format!("{textured}{quad} \"float alpha\" .5\n"),
        format!("LightSource \"point\" \"point3 from\" [0 0 9]\n{QUAD}"),
    ];
    let trace = |renderer: &mut TraceRenderer| {
        for _ in 0..4 {
            renderer.step().unwrap();
        }
        renderer.radiance().unwrap().rgb
    };
    let alone = worlds
        .each_ref()
        .map(|world| trace(&mut renderer("", world, &front())));
    for (i, image) in alone.iter().enumerate() {
        assert!(image.iter().any(|v| *v > 0.), "world {i} is black");
        assert!(!alone[..i].contains(image), "world {i} is not new");
    }
    let mut shared = renderer("", &worlds[3], &front());
    for i in [0, 3, 4, 1, 2, 0, 4, 1] {
        let scene = load("", &worlds[i]);
        shared.set_scene(&scene.manifest, &scene.blobs).unwrap();
        assert!(trace(&mut shared) == alone[i], "world {i}");
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_failed_load_keeps_the_accumulation() {
    let world = format!("{GLOWING}{QUAD}");
    let mut renderer = renderer("", &world, &front());
    for _ in 0..4 {
        renderer.step().unwrap();
    }
    let broken = load("", &world);
    assert!(
        renderer
            .set_scene(&broken.manifest, &BTreeMap::<String, Vec<u8>>::new())
            .is_err()
    );
    assert!(renderer.set_view(&front(), [0, 0]).is_err());
    assert_eq!(renderer.step().unwrap().samples, 5);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_radiance_without_samples_is_refused() {
    let mut empty = TraceRenderer::new().unwrap();
    assert!(empty.step().is_err());
    assert!(empty.radiance().is_err());
    let mut renderer = renderer("", QUAD, &front());
    assert!(renderer.radiance().is_err());
    assert!(renderer.frame(FrameKind::Raw).is_err());
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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

/// `BOX` with every face outwards, which glass needs.
const CUBE: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 -1  1 -1 -1  1 1 -1  -1 1 -1  -1 -1 1  1 -1 1  1 1 1  -1 1 1] \
\"integer indices\" [0 2 1 0 3 2  4 5 6 4 6 7  0 1 5 0 5 4  3 6 2 3 7 6  0 7 3 0 4 7  1 2 6 1 6 5]\n";
const BLACK: &str = "Material \"diffuse\" \"rgb reflectance\" [0 0 0]\n";

/// `shape` between two large lights, seen from the front. The expected values
/// of the tests that use it were rendered with pbrt-r4 4.7.0.
fn pane(material: &str, shape: &str) -> [f64; 3] {
    pane_with(material, shape, 1024)
}

fn pane_with(material: &str, shape: &str, samples: u32) -> [f64; 3] {
    let world = format!(
        "AttributeBegin\n{BLACK}{GLOWING}Scale 50 50 1\nTranslate 0 0 9\n{QUAD}Translate 0 0 -18\n{QUAD}AttributeEnd\n{material}\n{shape}"
    );
    average(&depth(3), &world, &front(), samples)
}

fn assert_color(actual: [f64; 3], expected: [f64; 3], what: &str) {
    println!("{what}: {actual:?}, expected {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a - e).abs() <= 0.01 * e,
            "{what}: {actual:?} is not {expected:?}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn metals_match_pbrt() {
    for (parameters, expected) in [
        ("\"rgb reflectance\" [.5 .5 .5]", [0.5; 3]),
        (
            "\"rgb reflectance\" [.5 .5 .5] \"float roughness\" .3",
            [0.3132; 3],
        ),
        (
            "\"spectrum eta\" [300 .2 900 .2] \"spectrum k\" [300 3 900 3]",
            [0.9234; 3],
        ),
        (
            "\"rgb eta\" [1.65 .88 .52] \"rgb k\" [9.2 6.27 4.84]",
            [0.9272, 0.9177, 0.9181],
        ),
        // Nothing is said about most wavelengths.
        (
            "\"spectrum eta\" [500 .2 600 .2] \"spectrum k\" [500 3 600 3]",
            [0.5871, 0.9341, 0.4638],
        ),
    ] {
        let material = format!("Material \"conductor\" {parameters}");
        assert_color(pane(&material, QUAD), expected, parameters);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn glass_matches_pbrt() {
    for (material, expected) in [
        ("\"dielectric\"", 0.4667),
        ("\"dielectric\" \"float eta\" 0", 0.4667),
        ("\"dielectric\" \"float roughness\" .3", 0.4416),
        ("\"thindielectric\"", 1.),
    ] {
        let actual = pane(&format!("Material {material}"), QUAD);
        assert_color(actual, [expected; 3], material);
    }
}

/// Light is denser inside the glass, so the wrong side shows at once.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn the_side_of_the_glass_matches_pbrt() {
    let disk = "Shape \"disk\"";
    let subdivided = QUAD.replace("trianglemesh", "loopsubdiv");
    let instance = |inside: &str, outside: &str, shape: &str| {
        format!("ObjectBegin \"o\"\n{inside}\n{shape}\nObjectEnd\n{outside}\nObjectInstance \"o\"")
    };
    for (transform, shape, outside) in [
        ("", QUAD, true),
        ("ReverseOrientation", QUAD, false),
        ("Scale -1 1 1", QUAD, true),
        ("Scale 1 1 -1", QUAD, false),
        ("", subdivided.as_str(), false),
        ("", disk, true),
        ("Scale -1 1 1", disk, false),
        ("", instance("", "", disk).as_str(), true),
        ("", instance("", "Scale -1 1 1", disk).as_str(), true),
        ("", instance("Scale -1 1 1", "", disk).as_str(), false),
        (
            "",
            instance("Scale -1 1 1", "Scale -1 1 1", disk).as_str(),
            false,
        ),
        ("", instance("", "Scale -1 1 1", QUAD).as_str(), true),
    ] {
        let expected = if outside { 0.4667 } else { 2.2 };
        let material = format!("Material \"dielectric\"\n{transform}");
        let actual = pane(&material, shape);
        assert_color(actual, [expected; 3], &format!("{transform} {shape}"));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_mix_adds_up() {
    let mix = "MakeNamedMaterial \"a\" \"string type\" \"conductor\" \"rgb reflectance\" [.5 .5 .5]\n\
MakeNamedMaterial \"b\" \"string type\" \"interface\"\n\
Material \"mix\" \"string materials\" [\"a\" \"b\"] \"float amount\" .25";
    assert_color(pane(mix, QUAD), [0.625; 3], "mix");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_clear_glass_box_disappears_in_a_furnace() {
    let inside = camera([0., 0., 0.9], [0., 0., 0.], 60.);
    for glass in ["dielectric", "thindielectric"] {
        let world = format!(
            "{BLACK}AttributeBegin\n{GLOWING}{BOX}AttributeEnd\n\
             Rotate 30 .2 1 .1\nScale .3 .3 .3\nMaterial \"{glass}\"\n{CUBE}"
        );
        let actual = average(&depth(100), &world, &inside, 1024);
        assert_grey(actual, 1., 0.01, glass);
    }
}

/// Following one wavelength instead of four must not count twice.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn two_dispersive_panes_keep_their_brightness() {
    let picture = |eta: &str| {
        let slab = |z: f64| {
            format!("AttributeBegin\nTranslate 0 0 {z}\nScale 1 1 .1\n{CUBE}AttributeEnd\n")
        };
        let world = format!(
            "AttributeBegin\n{BLACK}{GLOWING}{QUAD}AttributeEnd\nMaterial \"dielectric\" {eta}\n{}{}",
            slab(1.),
            slab(2.)
        );
        average(&depth(100), &world, &front(), 4096)
    };
    let plain = picture("\"float eta\" 1.78");
    let dispersive = picture("\"spectrum eta\" \"glass-F11\"");
    println!("{plain:?} {dispersive:?}");
    for (a, b) in dispersive.iter().zip(plain) {
        assert!((a / b - 1.).abs() < 0.02, "{dispersive:?} is not {plain:?}");
    }
}

/// `path` lets an interface block the light samples, but not the paths.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn path_and_volpath_agree_behind_an_interface() {
    let floor = camera([3., 0., 0.4], [0.; 3], 0.2);
    let world = format!(
        "AttributeBegin\nScale 20 20 1\n{QUAD}AttributeEnd\n\
         AttributeBegin\nMaterial \"interface\"\nTranslate 0 0 .5\nScale 20 20 1\n{QUAD}AttributeEnd\n\
         Translate 0 0 1\n{GLOWING}{QUAD}"
    );
    let expected = 0.5 * form_factor(1., 1.);
    for integrator in ["volpath", "path"] {
        let options = format!("Integrator \"{integrator}\" \"integer maxdepth\" 1");
        let actual = average(&options, &world, &floor, 4096);
        assert_grey(actual, expected, 0.02, integrator);
    }
}

fn image_texture(name: &str, kind: &str, file: &str, options: &str) -> String {
    format!("Texture \"{name}\" \"{kind}\" \"imagemap\" \"string filename\" \"{file}\" {options}\n")
}

/// An image of one pixel is the same as its number.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_plain_image_equals_the_number() {
    let linear = "\"string encoding\" \"linear\"";
    let color = image_texture("c", "spectrum", "color.png", linear);
    let grey = image_texture("g", "float", "grey.png", linear);
    let number = 77. / 255.;
    let mix = "MakeNamedMaterial \"a\" \"string type\" \"diffuse\" \"rgb reflectance\" [.1 .1 .1]\n\
               MakeNamedMaterial \"b\" \"string type\" \"diffuse\" \"rgb reflectance\" [.9 .9 .9]\n\
               Material \"mix\" \"string materials\" [\"a\" \"b\"]";
    for (material, image, plain) in [
        (
            "Material \"diffuse\"",
            "\"texture reflectance\" \"c\"",
            "\"rgb reflectance\" [.2 .4 .8]".to_owned(),
        ),
        (
            "Material \"conductor\"",
            "\"texture reflectance\" \"c\"",
            "\"rgb reflectance\" [.2 .4 .8]".to_owned(),
        ),
        (
            "Material \"conductor\"",
            "\"texture roughness\" \"g\"",
            format!("\"float roughness\" {number}"),
        ),
        (
            "Material \"conductor\" \"bool remaproughness\" false",
            "\"texture roughness\" \"g\"",
            format!("\"float roughness\" {number}"),
        ),
        (
            "Material \"dielectric\"",
            "\"texture vroughness\" \"g\"",
            format!("\"float vroughness\" {number}"),
        ),
        (
            mix,
            "\"texture amount\" \"g\"",
            format!("\"float amount\" {number}"),
        ),
    ] {
        let actual = pane(&format!("{color}{grey}{material} {image}"), PICTURE);
        let expected = pane(&format!("{material} {plain}"), PICTURE);
        println!("{material} {image}: {actual:?} {expected:?}");
        for (a, e) in actual.iter().zip(expected) {
            assert!((a / e - 1.).abs() < 0.005, "{material} {image}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn images_match_pbrt() {
    let texture = image_texture("t", "spectrum", "quad.png", "");
    let material = format!("{texture}Material \"diffuse\" \"texture reflectance\" \"t\"");
    assert_color(pane(&material, PICTURE), [0.3502, 0.3186, 0.3502], "quad");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_float_image_uses_pbrts_channel() {
    for (file, expected) in [("color.png", 119. / 255.), ("rgba.png", 0.4)] {
        let texture = image_texture("f", "float", file, "\"string encoding\" \"linear\"");
        let actual = pane(
            &format!(
                "{texture}Texture \"t\" \"spectrum\" \"scale\" \"rgb tex\" [1 1 1] \"texture scale\" \"f\"\n\
                 Material \"diffuse\" \"texture reflectance\" \"t\""
            ),
            PICTURE,
        );
        let grey = format!("\"rgb reflectance\" [{expected} {expected} {expected}]");
        let expected = pane(&format!("Material \"diffuse\" {grey}"), PICTURE);
        assert_color(actual, expected, file);
    }
}

/// Rough metal under a light at `light`, which is seen best by a surface that
/// leans towards it. The expected values were rendered with pbrt-r4 4.7.0.
fn tilted(light: &str, material: &str, shape: &str) -> f64 {
    let world = format!(
        "AttributeBegin\n{BLACK}{GLOWING}Translate {light}\nScale 2 2 1\n{QUAD}AttributeEnd\n\
         Material \"conductor\" \"rgb reflectance\" [.5 .5 .5] \"float roughness\" .3 {material}\n{shape}"
    );
    average(&depth(3), &world, &front(), 2048)[1]
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_normal_map_turns_the_light() {
    let diffuse = |parameters: &str| {
        let material = format!("Material \"diffuse\" {parameters}");
        pane(&material, PICTURE)
    };
    assert_color(diffuse(""), [0.4871; 3], "flat");
    let mapped = diffuse("\"string normalmap\" \"tilt.png\"");
    assert_color(mapped, [0.4502; 3], "tilted");
    assert_grey([tilted("6 0 5", "", PICTURE); 3], 0.0110, 0.03, "metal");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_normal_map_follows_a_mirror() {
    let flipped = PICTURE.replace("[0 0 1 0 1 1 0 1]", "[1 0 0 0 0 1 1 1]");
    let mirrored = format!("Scale -1 1 1\n{PICTURE}");
    for (file, light) in [("tilt.png", "6 0 5"), ("tilt-y.png", "0 6 5")] {
        let map = format!("\"string normalmap\" \"{file}\"");
        for (shape, expected) in [(PICTURE, 0.0232), (&flipped, 0.0023), (&mirrored, 0.0023)] {
            let actual = tilted(light, &map, shape);
            // The reference is rounded to four digits.
            let near = (actual - expected).abs() < 0.03 * expected + 5e-5;
            println!("{file} {shape}: {actual}, expected {expected}");
            assert!(near, "{file} {shape}: {actual} is not {expected}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_flat_normal_map_changes_nothing() {
    let one_point = PICTURE.replace("[0 0 1 0 1 1 0 1]", "[0 0 0 0 0 0 0 0]");
    let metal = "Material \"conductor\" \"rgb reflectance\" [.5 .5 .5] \"float roughness\" .3";
    for (transform, shape) in [
        ("", QUAD),
        ("", &one_point),
        ("Scale -1 1 1", PICTURE),
        ("ReverseOrientation", PICTURE),
    ] {
        let plain = pane(&format!("{metal}\n{transform}"), shape);
        let map = "\"string normalmap\" \"flat.png\"";
        let mapped = pane(&format!("{metal} {map}\n{transform}"), shape);
        println!("{transform} {shape}: {mapped:?} {plain:?}");
        for (a, b) in mapped.iter().zip(plain) {
            assert!((a / b - 1.).abs() < 0.005, "{transform} {shape}");
        }
    }
}

/// A black pane with `alpha`. The expected values of these tests were rendered
/// with pbrt-r4 4.7.0.
fn holes(texture: &str, alpha: &str) -> [f64; 3] {
    let shape = format!("{} {alpha}\n", PICTURE.trim_end());
    pane(&format!("{texture}{BLACK}"), &shape)
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn alpha_lets_light_through() {
    assert_color(holes("", "\"float alpha\" .3"), [0.6996; 3], "number");
    let linear = "\"string encoding\" \"linear\"";
    for (file, options, expected) in [
        ("half.png", linear, 0.4981),
        ("quad.png", linear, 0.4989),
        ("cut.png", linear, 0.5616),
        ("cut.png", "", 0.6829),
    ] {
        let texture = image_texture("a", "float", file, options);
        let actual = holes(&texture, "\"texture alpha\" \"a\"");
        assert_color(actual, [expected; 3], &format!("{file} {options}"));
    }
}

/// What a square light with `alpha` gives: seen itself, and on a grey floor
/// below it with `between` in front of it.
fn faint_light(alpha: &str) -> f64 {
    let world = format!("{BLACK}{GLOWING}{} {alpha}\n", PICTURE.trim_end());
    average(&depth(3), &world, &front(), 4096)[1]
}

fn lit_floor(between: &str, alpha: &str) -> f64 {
    let world = format!(
        "AttributeBegin\nMaterial \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\nScale 20 20 1\n{QUAD}AttributeEnd\n\
         {between}Translate 0 0 1\n{BLACK}{GLOWING}{} {alpha}\n",
        PICTURE.trim_end()
    );
    let mut camera = camera([3., 0., 0.4], [0.; 3], 0.2);
    camera.up = [0., 0., 1.];
    average(&depth(1), &world, &camera, 4096)[1]
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn alpha_dims_a_light_twice() {
    assert_grey([faint_light("\"float alpha\" .5"); 3], 0.2510, 0.01, "seen");
}

/// pbrt dims rays that sample the light once and rays that find it twice, so
/// the result depends on how the two are weighted. This is the integral for
/// picking points by area and the power heuristic with four candidates; with
/// one it is 0.1166. pbrt-r4 picks directions and uses the balance heuristic,
/// which gives 0.1135.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn alpha_dims_what_a_light_gives() {
    assert_grey([lit_floor("", ""); 3], 0.2770, 0.01, "opaque");
    let half = lit_floor("", "\"float alpha\" .5");
    assert_grey([half; 3], 0.1362, 0.01, "half");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_hidden_light_still_shines() {
    assert_eq!(faint_light("\"float alpha\" 0"), 0.);
    let zero = "Texture \"z\" \"float\" \"constant\" \"float value\" 0\n";
    for (texture, alpha) in [("", "\"float alpha\" 0"), (zero, "\"texture alpha\" \"z\"")] {
        assert_grey([lit_floor(texture, alpha); 3], 0.2770, 0.01, alpha);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn alpha_thins_the_shadow() {
    let between = format!(
        "AttributeBegin\nTranslate 0 0 .5\nScale 20 20 1\n{BLACK}{} \"float alpha\" .4\nAttributeEnd\n",
        PICTURE.trim_end()
    );
    assert_grey([lit_floor(&between, ""); 3], 0.1661, 0.01, "shadow");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_texture_of_zeros_and_ones_is_exact() {
    let texture = image_texture("a", "float", "stripes.png", "");
    let world = format!(
        "{texture}AttributeBegin\n{BLACK}{GLOWING}Scale 50 50 1\nTranslate 0 0 -9\n{QUAD}AttributeEnd\n\
         {BLACK}{} \"texture alpha\" \"a\"\n",
        PICTURE.trim_end()
    );
    // The middles of the four stripes; the last one is white, so opaque.
    for (x, expected) in [(0.75, 0.), (0.25, 1.), (-0.25, 0.), (-0.75, 1.)] {
        let camera = camera([x, 0., 5.], [x, 0., 0.], 0.1);
        let mean = average("PixelFilter \"box\"", &world, &camera, 1024);
        assert_grey(mean, expected, 0.005, &format!("at {x}"));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn many_leaves_let_the_light_through() {
    let leaf = format!(
        "{} \"float alpha\" .1\nTranslate 0 0 -.02\n",
        PICTURE.trim_end()
    );
    let actual = pane_with(BLACK, &leaf.repeat(40), 8192);
    assert_grey(actual, 0.9f64.powi(40), 0.02, "leaves");
}

/// A grey floor facing +Z, seen from the side at its middle.
fn lit_by(light: &str) -> [f64; 3] {
    lit_by_at(light, 0., 1024)
}

fn lit_by_at(light: &str, x: f64, samples: u32) -> [f64; 3] {
    let world = format!(
        "Translate {x} 0 0\n{light}\nMaterial \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n\
         Scale 9 9 1\n{QUAD}"
    );
    let mut camera = camera([x + 3., 0., 1.], [x, 0., 0.], 0.2);
    camera.up = [0., 0., 1.];
    average(&depth(1), &world, &camera, samples)
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn points_spots_and_distant_lights_match_pbrt() {
    let grey = 0.5 / PI;
    let spot = "LightSource \"spot\" \"point3 from\" [0 0 2] \"float coneangle\" 60 \"float conedelta\" 30";
    // Halfway between the cosines of 30 and 60 degrees.
    let middle = (30f64.to_radians().cos() + 0.5) / 2.;
    let aside = 2. * (1. - middle * middle).sqrt() / middle;
    for (light, expected) in [
        (
            "LightSource \"point\" \"point3 from\" [0 0 2]".to_owned(),
            grey / 4.,
        ),
        (
            "LightSource \"point\" \"point3 from\" [0 0 -2]".to_owned(),
            0.,
        ),
        (format!("{spot} \"point3 to\" [0 0 0]"), grey / 4.),
        (format!("{spot} \"point3 to\" [4 0 0]"), 0.),
        // The light turned instead of its target.
        (
            format!(
                "AttributeBegin\nTranslate {aside} 0 0\n{spot} \"point3 to\" [0 0 -5]\nAttributeEnd"
            ),
            0.5 * grey * middle.powi(3) / 4.,
        ),
        (
            "LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0]".to_owned(),
            grey,
        ),
        (
            "AttributeBegin\nRotate 60 1 0 0\nLightSource \"distant\" \"point3 from\" [0 0 3] \
             \"point3 to\" [0 0 0]\nAttributeEnd"
                .to_owned(),
            0.5 * grey,
        ),
        ("LightSource \"distant\"".to_owned(), 0.),
    ] {
        assert_grey(lit_by(&light), expected, 0.01, &light);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_far_point_light_keeps_its_brightness() {
    let light = "LightSource \"point\" \"point3 from\" [0 0 2]";
    let expected = 0.5 / PI / 4.;
    assert_grey(lit_by_at(light, 1e5, 256), expected, 0.01, "far");
    let world = format!("{light}\nMaterial \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n{QUAD}");
    let mut renderer = renderer(&depth(1), &world, &front());
    renderer.step().unwrap();
    renderer
        .set_view(&camera([0., 0., 1.], [0.; 3], 0.2), [SIZE, SIZE])
        .unwrap();
    while renderer.step().unwrap().samples < 256 {}
    let rgb = renderer.radiance().unwrap().rgb;
    let mean = rgb.iter().map(|v| f64::from(*v)).sum::<f64>() / rgb.len() as f64;
    assert_grey([mean; 3], expected, 0.01, "after moving");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_white_sky_lights_like_a_furnace() {
    let grey = "Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n";
    let glass = "Material \"dielectric\"\n";
    for (sky, light) in [
        ("LightSource \"infinite\"\n", 1.),
        (
            "LightSource \"infinite\" \"string filename\" \"white.png\"\n",
            1.,
        ),
        (
            "LightSource \"infinite\" \"float illuminance\" 3\n",
            3. / PI,
        ),
        (
            "LightSource \"infinite\" \"string filename\" \"white.png\" \"float scale\" .5\n\
             LightSource \"infinite\" \"float scale\" .5\n",
            1.,
        ),
    ] {
        let see = |shape: &str| average(&depth(100), &format!("{sky}{shape}"), &front(), 1024);
        assert_grey(
            see("Translate 0 0 99\nShape \"sphere\"\n"),
            light,
            0.01,
            sky,
        );
        assert_grey(see(&format!("{grey}{QUAD}")), 0.5 * light, 0.01, sky);
        assert_grey(
            see(&format!("{glass}Rotate 30 .2 1 .1\n{CUBE}")),
            light,
            0.02,
            sky,
        );
    }
}

/// A single bright pixel, which only light sampling finds.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_small_sun_casts_a_shadow() {
    let sun = "LightSource \"infinite\" \"string filename\" \"sun.exr\"";
    // One of 64 x 64 equal parts of the sphere, almost at the zenith.
    let expected = 0.5 / PI * 1e4 * 4. * PI / 4096.;
    let actual = lit_by_at(sun, 0., 4096);
    assert_grey(actual, expected, 0.02, "sun");
    let roof = "\nAttributeBegin\nTranslate 0 0 .5\nScale .1 .1 1\nShape \"disk\"\nAttributeEnd";
    assert_eq!(lit_by_at(&format!("{sun}{roof}"), 0., 256), [0.; 3]);
}

/// Half of the light is below the floor. Weighing several lights before
/// tracing a shadow, few samples end there.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_light_that_gives_nothing_adds_little_noise() {
    let lights = "LightSource \"point\" \"point3 from\" [0 0 2]\n\
                  LightSource \"point\" \"point3 from\" [0 0 -2]\n";
    let world = format!("{lights}Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n{QUAD}");
    let mut renderer = renderer(&depth(1), &world, &camera([0., 0., 1.], [0.; 3], 0.2));
    renderer.step().unwrap();
    let rgb = renderer.radiance().unwrap().rgb;
    let dark = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|v| **v == [0.; 3])
        .count();
    let share = dark as f64 / f64::from(SIZE * SIZE);
    println!("dark: {share}");
    // A sixteenth, not half.
    assert!((0.02..0.12).contains(&share), "{share}");
}

/// Only the image is found by light sampling too; both skies are as bright.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_coat_looks_the_same_however_its_light_is_found() {
    let coat = "Material \"coateddiffuse\" \"rgb reflectance\" [.8 .8 .8]";
    let see = |sky: &str| {
        let world = format!("LightSource \"infinite\" {sky}\n{coat}\n{QUAD}");
        average(&depth(1), &world, &front(), 4096)[1]
    };
    let expected = see("");
    let actual = see("\"string filename\" \"white.png\"");
    assert!((0.5..0.7).contains(&expected), "{expected}");
    assert_grey([actual; 3], expected, 0.01, "coat");
}

/// The accumulated sums of `samples` steps.
/// Under an even sky a wide sheet gives back what the surface mirrors, and of
/// the rest what its table has for the albedo.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_wide_sheet_gives_back_the_share_of_its_albedo() {
    // At normal incidence, for an eta of 1.33.
    let mirrored = (0.33f64 / 2.33).powi(2);
    for (sigmas, share) in [
        (
            "\"rgb reflectance\" [.5 .5 .5] \"rgb mfp\" [.01 .01 .01]",
            0.5,
        ),
        (
            "\"rgb reflectance\" [.1 .1 .1] \"rgb mfp\" [.05 .05 .05]",
            0.1,
        ),
        // Without absorption pbrt's fit gives a little more than all.
        ("\"rgb sigma_a\" [0 0 0] \"rgb sigma_s\" [50 50 50]", 1.0193),
    ] {
        let world = format!(
            "LightSource \"infinite\" \"rgb L\" [1 1 1]\n\
             Material \"subsurface\" {sigmas}\nScale 9 9 1\n{QUAD}"
        );
        let [_, green, _] = average(&depth(5), &world, &front(), 512);
        let expected = mirrored + (1. - mirrored) * share;
        println!("{sigmas}: {green}, expected {expected}");
        assert!((green / expected - 1.).abs() < 0.01, "{sigmas}: {green}");
    }
}

/// Two sheets, lit from behind the far one only. Each is opaque to light that
/// does not spread from one to the other.
fn sheets(near: &str, far: &str, gap: f64) -> f64 {
    let wax = "\"string type\" \"subsurface\" \"rgb sigma_a\" [.1 .1 .1] \"rgb sigma_s\" [2 2 2]";
    let world = format!(
        "MakeNamedMaterial \"a\" {wax}\nMakeNamedMaterial \"b\" {wax}\n\
         AttributeBegin\nTranslate 0 0 -3\nAreaLightSource \"diffuse\" \"rgb L\" [5 5 5]\n{QUAD}AttributeEnd\n\
         NamedMaterial \"{near}\"\nAttributeBegin\nScale 9 9 1\n{QUAD}AttributeEnd\n\
         NamedMaterial \"{far}\"\nAttributeBegin\nTranslate 0 0 -{gap}\nScale 9 9 -1\n{QUAD}AttributeEnd\n"
    );
    average(&depth(5), &world, &front(), 512)[1]
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn light_spreads_within_one_material_only() {
    let same = sheets("a", "a", 0.1);
    let thicker = sheets("a", "a", 1.);
    let other = sheets("a", "b", 0.1);
    println!("{same} {thicker} {other}");
    assert!(same > 0.01 && thicker < 0.8 * same, "{same} {thicker}");
    assert!(other < 1e-6, "{other}");
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn sheets_behind_take_no_light_from_the_front() {
    // `between` is a sheet in the middle of two that are lit from the front.
    let brightness = |between: &str| {
        let wax =
            "\"string type\" \"subsurface\" \"rgb reflectance\" [.8 .8 .8] \"rgb mfp\" [.5 .5 .5]";
        let world = format!(
            "MakeNamedMaterial \"a\" {wax}\nMakeNamedMaterial \"b\" {wax}\n\
             LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0]\n\
             NamedMaterial \"a\"\nAttributeBegin\nScale 9 9 1\n{QUAD}AttributeEnd\n\
             {between}AttributeBegin\nTranslate 0 0 -.05\nScale 9 9 1\n{QUAD}AttributeEnd\n"
        );
        average(&depth(1), &world, &front(), 2048)[1]
    };
    let sheet = QUAD.trim_end();
    let middle = |rest: &str| {
        brightness(&format!(
            "AttributeBegin\nTranslate 0 0 -.02\nScale 9 9 1\n{sheet} {rest}\nAttributeEnd\n"
        ))
    };
    let none = brightness("");
    let gone = middle("\"float alpha\" 0");
    let solid = middle("");
    let half = middle("\"float alpha\" .5");
    let other = brightness(&format!(
        "AttributeBegin\nNamedMaterial \"b\"\nTranslate 0 0 -.02\nScale 9 9 1\n{QUAD}AttributeEnd\n"
    ));
    println!("none {none} gone {gone} solid {solid} half {half} other {other}");
    let same = |a: f64, b: f64| (a / b - 1.).abs() < 0.01;
    assert!(
        same(gone, none) && same(other, none),
        "{none} {gone} {other}"
    );
    // What leaves from the others is hidden, and takes nothing from the front.
    assert!(
        same(solid, none) && same(half, none),
        "{none} {solid} {half}"
    );
}

fn traced(renderer: &mut TraceRenderer, samples: u32) -> Vec<f32> {
    renderer.set_view(&front_wide(), [SIZE, SIZE]).unwrap();
    for _ in 0..samples {
        renderer.step().unwrap();
    }
    renderer.radiance().unwrap().rgb
}

fn front_wide() -> Camera {
    camera([0., 0., 5.], [0.; 3], 60.)
}

/// A lit quad that a second one, moved along, partly hides.
fn two_quads(offset: &str) -> String {
    format!(
        "LightSource \"infinite\"\n{QUAD}AttributeBegin\nTranslate {offset} 1\nScale 0.5 0.5 0.5\n\
         Material \"diffuse\" \"rgb reflectance\" [0.1 0.6 0.2]\n{QUAD}AttributeEnd\n"
    )
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn moved_shapes_look_as_if_loaded_there() {
    let (before, after) = (load("", &two_quads("-1 0")), load("", &two_quads("1 0.5")));
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&before.manifest, &before.blobs).unwrap();
    let first = traced(&mut renderer, 4);
    // The records of the lights name the file they were read from.
    let lights = &before.manifest.lights;
    let moved = renderer.update_placements(&after.manifest.draws, lights);
    assert!(moved.unwrap());
    let moved = traced(&mut renderer, 4);
    assert_ne!(first, moved);

    let mut fresh = TraceRenderer::new().unwrap();
    fresh.set_scene(&after.manifest, &after.blobs).unwrap();
    assert_eq!(moved, traced(&mut fresh, 4));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn only_moved_shapes_are_updated_in_place() {
    let world = format!("{}{GLOWING}{QUAD}", two_quads("0 0"));
    let scene = load("", &world);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let (draws, lights) = (&scene.manifest.draws, &scene.manifest.lights);
    assert!(renderer.update_placements(draws, lights).unwrap());

    assert!(!renderer.update_placements(&draws[1..], lights).unwrap());
    assert!(!renderer.update_placements(draws, &[]).unwrap());
    let mut glowing = draws.clone();
    glowing[2].world_from_object[0][3] += 1.;
    assert!(!renderer.update_placements(&glowing, lights).unwrap());
    let mut flat = draws.clone();
    flat[1].world_from_object[0][10] = 0.;
    assert!(!renderer.update_placements(&flat, lights).unwrap());
    let mut other = draws.clone();
    other[1].material_id = None;
    assert!(!renderer.update_placements(&other, lights).unwrap());
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn deformed_meshes_replace_the_loaded_vertices() {
    let light = "LightSource \"infinite\"\n";
    let bent = QUAD.replace("1 1 0  -1 1 0", "1 2 1  -1 2 1");
    let (flat, bent) = (
        load("", &format!("{light}{QUAD}")),
        load("", &format!("{light}{bent}")),
    );
    let positions = |scene: &scene_parse::PreviewGeometry| {
        let mesh = &scene.manifest.meshes[0];
        protocol::geometry::read_f32x3_array(&scene.blobs[&mesh.blob], &mesh.positions).unwrap()
    };
    let mut mesh = protocol::preview_update::DeformedMesh {
        positions: positions(&bent),
        // What skinning sends for a mesh without normals.
        normals: Vec::new(),
        bounds: flat.manifest.meshes[0].bounds.clone(),
    };
    let id = flat.manifest.meshes[0].mesh_id;
    let mut renderer = TraceRenderer::new().unwrap();
    let deformed = [(id, mesh.clone())].into();
    renderer
        .set_posed_scene(&flat.manifest, &flat.blobs, &deformed)
        .unwrap();
    let posed = traced(&mut renderer, 2);
    renderer.set_scene(&bent.manifest, &bent.blobs).unwrap();
    assert_eq!(posed, traced(&mut renderer, 2));

    mesh.positions.pop();
    let deformed = [(id, mesh)].into();
    assert!(
        renderer
            .set_posed_scene(&flat.manifest, &flat.blobs, &deformed)
            .is_err()
    );
}

/// The mean of what `step_moving` shows from the second view while the camera
/// goes to and fro between both.
fn mean_while_moving(renderer: &mut TraceRenderer, views: [&Camera; 2], frames: u32) -> f64 {
    let mut sum = 0.;
    for _ in 0..frames {
        for camera in views {
            renderer.set_view(camera, [SIZE, SIZE]).unwrap();
            renderer.restart();
            renderer.step_moving().unwrap();
        }
        sum += mean(renderer);
    }
    sum / f64::from(frames)
}

fn mean(renderer: &mut TraceRenderer) -> f64 {
    let rgb = renderer.radiance().unwrap().rgb;
    assert!(rgb.iter().all(|v| v.is_finite()));
    rgb.iter().map(|v| f64::from(*v)).sum::<f64>() / rgb.len() as f64
}

const LAMP: &str = "AttributeBegin\nTranslate 1.2 0 1\nScale 0.3 0.3 0.3\n\
    AreaLightSource \"diffuse\" \"bool twosided\" true \"rgb L\" [5 5 5]\n\
    Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] \"integer indices\" [0 1 2 0 2 3]\n\
    AttributeEnd\n";

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn reused_light_samples_keep_the_brightness() {
    // Hides the lights from parts of the floor.
    let post = "AttributeBegin\nTranslate 0 0 0.3\nScale 0.1 0.6 0.3\nMaterial \"diffuse\"\n";
    let post = format!("{post}{BOX}AttributeEnd\n");
    let points = "LightSource \"point\" \"point3 from\" [-1 0 1]\n\
                  LightSource \"spot\" \"point3 from\" [1 0 1] \"point3 to\" [0.3 0 0] \"float coneangle\" 40\n\
                  LightSource \"distant\" \"point3 from\" [0 1 1]\n";
    let sky = "LightSource \"infinite\" \"string filename\" \"quad.png\"\n";
    let diffuse = "Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n";
    let metal = "Material \"conductor\" \"float roughness\" 0.2\n";
    let coat =
        "Material \"coateddiffuse\" \"rgb reflectance\" [.5 .5 .5] \"float roughness\" 0.3\n";
    let glass = "Material \"dielectric\" \"float roughness\" 0.5\n";
    for (what, lights, floor) in [
        ("points", points, diffuse),
        ("sky", sky, diffuse),
        ("lamp on metal", LAMP, metal),
        ("lamp on a coat", LAMP, coat),
        ("sky through glass", sky, glass),
    ] {
        let world = format!("{lights}{post}{floor}{QUAD}");
        let here = camera([0., -1.5, 2.5], [0.; 3], 40.);
        let there = camera([0.1, -1.45, 2.55], [0.; 3], 40.);
        let mut renderer = renderer(&depth(1), &world, &here);
        for _ in 0..2048 {
            renderer.step().unwrap();
        }
        let expected = mean(&mut renderer);
        for (how, from) in [("still", &here), ("moving", &there)] {
            let actual = mean_while_moving(&mut renderer, [from, &here], 1000);
            // The edges of shadows are too dark, and these pixels are large.
            let actual = [actual; 3];
            assert_grey(actual, expected, 0.05, &format!("{what}, {how}"));
        }
    }
}

/// Many lights, of which each point of the floor sees a few well.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn reused_light_samples_have_less_noise() {
    let mut world = String::new();
    for at in 0..64 {
        let (x, y) = (f64::from(at % 8) / 4. - 0.9, f64::from(at / 8) / 4. - 0.9);
        world += &format!("LightSource \"point\" \"point3 from\" [{x} {y} 0.1]\n");
    }
    world += &format!("Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n{QUAD}");
    let scene = load(&depth(1), &world);
    let (draws, lights) = (&scene.manifest.draws, &scene.manifest.lights);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    renderer.set_view(&front(), [SIZE, SIZE]).unwrap();
    for _ in 0..4096 {
        renderer.step().unwrap();
    }
    let truth = renderer.radiance().unwrap().rgb;
    let mut error = |moving: bool, edited: bool| {
        let mut sum = 0.;
        for frame in 0..60 {
            let x = if frame % 2 == 0 { 0. } else { 0.01 };
            let view = camera([x, 0., 5.], [x, 0., 0.], 10.);
            renderer.set_view(&view, [SIZE, SIZE]).unwrap();
            if edited {
                assert!(renderer.update_placements(draws, lights).unwrap());
            }
            if moving {
                renderer.step_moving().unwrap();
            } else {
                renderer.step().unwrap();
            }
            if frame >= 20 && frame % 2 == 0 {
                let rgb = renderer.radiance().unwrap().rgb;
                let squares = rgb
                    .iter()
                    .zip(&truth)
                    .map(|(a, b)| f64::from(a - b).powi(2));
                sum += squares.sum::<f64>();
            }
        }
        sum
    };
    let apart = error(false, false);
    for (what, edited) in [("moved view", false), ("moved shapes", true)] {
        let reused = error(true, edited);
        println!("{what}: {apart} {reused}");
        assert!(
            reused < 0.5 * apart,
            "{what}: {reused} is not less than {apart}"
        );
    }
}

/// The mean colour of the pixels `keep` names, over many runs of `steps`.
fn mean_of_runs(
    renderer: &mut TraceRenderer,
    keep: impl Fn(usize) -> bool,
    runs: u32,
    mut steps: impl FnMut(&mut TraceRenderer),
) -> f64 {
    let (mut sum, mut count) = (0., 0u32);
    for _ in 0..runs {
        steps(renderer);
        let rgb = renderer.radiance().unwrap().rgb;
        for (_, rgb) in rgb.chunks(3).enumerate().filter(|(at, _)| keep(*at)) {
            sum += rgb.iter().map(|v| f64::from(*v)).sum::<f64>() / 3.;
            count += 1;
        }
    }
    sum / f64::from(count)
}

/// A box that has left must not leave its shadow behind, nor come without one.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn shadows_move_with_their_shapes() {
    let world = |x: f64| {
        format!(
            "LightSource \"point\" \"point3 from\" [0 0 3]\n\
             LightSource \"point\" \"point3 from\" [0 -3 3]\n\
             Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n{QUAD}\
             AttributeBegin\nTranslate {x} 0 1\nScale .25 .25 .1\n{BOX}AttributeEnd\n"
        )
    };
    let [left, right] = [-0.5, 0.5].map(|x| load(&depth(1), &world(x)));
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&left.manifest, &left.blobs).unwrap();
    // Sees the floor from the side, past the box.
    let view = camera([0., 4., 1.5], [0.; 3], 30.);
    renderer.set_view(&view, [SIZE, SIZE]).unwrap();
    let truth = |renderer: &mut TraceRenderer, scene: &scene_parse::PreviewGeometry| {
        let moved = renderer.update_placements(&scene.manifest.draws, &left.manifest.lights);
        assert!(moved.unwrap());
        while renderer.step().unwrap().samples < 1024 {}
        renderer.radiance().unwrap().rgb
    };
    let at_left = truth(&mut renderer, &left);
    let at_right = truth(&mut renderer, &right);
    for (what, sign) in [("left behind", 1.), ("arrived", -1.)] {
        // Where the box made the floor darker, or makes it so now.
        let changed: Vec<_> = (0..at_left.len() / 3)
            .map(|at| sign * (at_right[at * 3] - at_left[at * 3]) > 0.2 * at_right[at * 3])
            .collect();
        let count = changed.iter().filter(|c| **c).count();
        assert!(count > 5, "{what}: {count} pixels");
        let sum = |rgb: &[f32]| {
            let kept = (0..changed.len()).filter(|at| changed[*at]);
            kept.map(|at| f64::from(rgb[at * 3])).sum::<f64>() / count as f64
        };
        let expected = sum(&at_right);
        let lights = &left.manifest.lights;
        let actual = mean_of_runs(
            &mut renderer,
            |at| changed[at],
            1500,
            |renderer| {
                renderer
                    .update_placements(&left.manifest.draws, lights)
                    .unwrap();
                for _ in 0..3 {
                    renderer
                        .update_placements(&left.manifest.draws, lights)
                        .unwrap();
                    renderer.step_moving().unwrap();
                }
                renderer
                    .update_placements(&right.manifest.draws, lights)
                    .unwrap();
                renderer.step_moving().unwrap();
            },
        );
        println!("{what}: {actual} of {expected}, {count} pixels");
        assert!(
            (actual - expected).abs() < 0.05 * sum(&at_left).max(expected),
            "{what}"
        );
    }
}

/// The lights of the scene before must not be looked up in the new one, and
/// still pictures do not depend on what moved before them.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn reuse_ends_with_the_scene() {
    let floor = format!("Material \"diffuse\" \"rgb reflectance\" [.5 .5 .5]\n{QUAD}");
    let sky = "LightSource \"infinite\"\n";
    let many = load(&depth(1), &format!("{LAMP}{LAMP}{LAMP}{floor}"));
    let one = load(&depth(1), &format!("{sky}{floor}"));
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&one.manifest, &one.blobs).unwrap();
    let still = traced(&mut renderer, 4);

    renderer.set_scene(&many.manifest, &many.blobs).unwrap();
    for size in [[SIZE, SIZE], [SIZE / 2, SIZE / 2], [SIZE, SIZE + 3]] {
        renderer.set_view(&front(), size).unwrap();
        renderer.step_moving().unwrap();
        assert!(mean(&mut renderer) > 0.);
    }
    renderer.set_scene(&one.manifest, &one.blobs).unwrap();
    let actual = mean_while_moving(&mut renderer, [&front(), &front()], 100);
    assert_grey([actual; 3], 0.5, 0.01, "after many lights");
    renderer.restart();
    assert_eq!(still, traced(&mut renderer, 4));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn denoised_pictures_are_closer_to_the_answer() {
    let world = format!(
        "AttributeBegin\nTranslate 0 0 3\n{GLOWING}Scale .3 .3 1\n{QUAD}AttributeEnd\n\
         Material \"diffuse\" \"rgb reflectance\" [.6 .3 .2]\n{QUAD}\
         Translate .3 0 .5 Scale .3 .3 .3\n{BOX}"
    );
    let scene = load("", &world);
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    // Not a multiple of 16.
    let view = camera([1.5, 1., 2.5], [0.; 3], 40.);
    renderer.set_view(&view, [150, 101]).unwrap();
    let image = |renderer: &mut TraceRenderer, kind| renderer.frame(kind).unwrap().rgba;
    let error = |a: &[u8], b: &[u8]| {
        let square = |(a, b): (&u8, &u8)| (f64::from(*a) - f64::from(*b)).powi(2);
        (a.iter().zip(b).map(square).sum::<f64>() / a.len() as f64).sqrt()
    };

    renderer.step().unwrap();
    let radiance = renderer.radiance().unwrap().rgb;
    let raw = image(&mut renderer, FrameKind::Raw);
    let small = image(&mut renderer, FrameKind::Denoised(Model::Small));
    let standard = image(&mut renderer, FrameKind::Denoised(Model::Standard));
    // It leaves the samples as they were.
    assert_eq!(renderer.radiance().unwrap().rgb, radiance);
    assert_eq!(image(&mut renderer, FrameKind::Raw), raw);
    // As the shader has it, but for rounding.
    for (shown, linear) in raw
        .as_chunks::<4>()
        .0
        .iter()
        .zip(radiance.as_chunks::<3>().0)
    {
        for (shown, linear) in shown.iter().zip(linear) {
            let c = f64::from(linear.clamp(0., 1.));
            let low = c <= 0.0031308;
            let srgb = if low {
                12.92 * c
            } else {
                1.055 * c.powf(1. / 2.4) - 0.055
            };
            assert!(
                (f64::from(*shown) - 255. * srgb).abs() < 0.51,
                "{shown} {linear}"
            );
        }
    }

    for _ in 0..1023 {
        renderer.step().unwrap();
    }
    let answer = image(&mut renderer, FrameKind::Raw);
    let errors = [&raw, &small, &standard].map(|picture| error(picture, &answer));
    println!("raw, small, standard: {errors:?}");
    assert!(
        errors[1] < 0.35 * errors[0] && errors[2] < 0.35 * errors[0],
        "{errors:?}"
    );
}
