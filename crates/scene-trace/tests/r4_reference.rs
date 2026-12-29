//! GPU: accumulated pictures against pbrt-r4's (`tests/reference`), and how
//! fast they converge.
use scene_trace::TraceRenderer;
use std::path::{Path, PathBuf};

const BLOCK: usize = 8;

fn reference(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reference")
        .join(name)
}

fn renderer(scene: &str, size: u32) -> TraceRenderer {
    let path = reference(&format!("{scene}.pbrt"));
    let options = scene_parse::ParseOptions {
        normal_maps: true,
        ..Default::default()
    };
    let scene = scene_parse::parse_scene(path, options).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let estimated = "declared vertex normals are estimated from the shape";
    for note in renderer.notes() {
        // placed-5 declares the very normals that are estimated.
        assert_eq!(note.message, estimated);
    }
    let camera = protocol::view::manifest_camera(&scene.manifest).unwrap();
    renderer.set_view(&camera, [size, size]).unwrap();
    renderer
}

fn accumulate(renderer: &mut TraceRenderer, samples: u32) -> Vec<f32> {
    while renderer.step().unwrap().samples < samples {}
    renderer.radiance().unwrap().rgb
}

/// The mean of every 8x8 pixels and channel, row by row.
fn blocks(rgb: &[f32], width: usize) -> Vec<[f64; 3]> {
    let across = width / BLOCK;
    let mut sums = vec![[0.; 3]; across * (rgb.len() / 3 / width / BLOCK)];
    for (index, pixel) in rgb.as_chunks::<3>().0.iter().enumerate() {
        let (x, y) = (index % width, index / width);
        let sum = &mut sums[y / BLOCK * across + x / BLOCK];
        for (sum, v) in sum.iter_mut().zip(pixel) {
            *sum += f64::from(*v) / (BLOCK * BLOCK) as f64;
        }
    }
    sums
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn the_picture_matches_r4() {
    // To compare only one scene.
    let only = std::env::var("SCENE_TRACE_ONLY").unwrap_or_default();
    let mut wrong = Vec::new();
    for (scene, samples) in [
        ("cornell-box-1", 16_384),
        ("cornell-box-5", 16_384),
        ("cornell-gaussian-5", 16_384),
        ("power-1", 16_384),
        ("spectra-1", 16_384),
        ("clamp-5", 16_384),
        ("placed-5", 16_384),
        ("quadric-power-1", 16_384),
        ("loopsubdiv-1", 16_384),
        ("ground-1", 16_384),
        // Light focused by glass is noisier.
        ("conductor-5", 65_536),
        ("dielectric-8", 65_536),
        ("dispersion-8", 65_536),
        ("mix-5", 65_536),
        ("path-regularize-5", 65_536),
        ("texture-5", 65_536),
        ("alpha-5", 65_536),
        ("normalmap-5", 65_536),
        ("delta-5", 16_384),
        ("sky-5", 65_536),
        ("lights-5", 65_536),
        ("coated-5", 65_536),
        ("coated-sky-5", 65_536),
    ] {
        if !scene.starts_with(&only) {
            continue;
        }
        let expected = image::open(reference(&format!("{scene}.exr")))
            .unwrap()
            .to_rgb32f();
        let size = expected.width();
        let actual = accumulate(&mut renderer(scene, size), samples);
        let actual = blocks(&actual, size as usize);
        let expected = blocks(&expected, size as usize);
        let bright = |block: &&[f64; 3]| block.iter().any(|v| *v > 0.01);
        assert!(
            2 * expected.iter().filter(bright).count() > expected.len(),
            "{scene} is too dark to compare"
        );
        let mut worst: f64 = 0.;
        for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            for channel in 0..3 {
                let (a, e) = (actual[channel], expected[channel]);
                let limit = (0.03 * e.abs()).max(0.001);
                worst = worst.max((a - e).abs() / limit * 0.03);
                if (a - e).abs() > limit {
                    wrong.push(format!(
                        "{scene} block {index} channel {channel}: {a} is not {e}"
                    ));
                }
            }
        }
        println!("{scene}: at most {:.2}% off", worst * 100.);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn four_times_the_samples_halve_the_error() {
    let mut renderer = renderer("cornell-box-5", 32);
    let few = accumulate(&mut renderer, 256);
    let more = accumulate(&mut renderer, 1024);
    let truth = accumulate(&mut renderer, 65_536);
    let error = |picture: &[f32]| {
        let squares = picture
            .iter()
            .zip(&truth)
            .map(|(a, b)| f64::from(a - b).powi(2));
        (squares.sum::<f64>() / truth.len() as f64).sqrt()
    };
    let ratio = error(&few) / error(&more);
    println!("256 to 1024 samples: the error falls {ratio:.2} times");
    assert!((1.8..=2.2).contains(&ratio), "{ratio}");
}
