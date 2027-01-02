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
    let (manifest, blobs) = if scene.starts_with("gltf") {
        gltf::preview(scene, options)
    } else {
        let scene = scene_parse::parse_scene(path, options).unwrap();
        (scene.manifest, scene.blobs)
    };
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&manifest, &blobs).unwrap();
    let estimated = "declared vertex normals are estimated from the shape";
    for note in renderer.notes() {
        // placed-5 declares the very normals that are estimated.
        assert_eq!(note.message, estimated);
    }
    let camera = protocol::view::manifest_camera(&manifest).unwrap();
    renderer.set_view(&camera, [size, size]).unwrap();
    renderer
}

/// Scenes with glTF materials: export makes the reference's, and the preview
/// of the same project is traced.
mod gltf {
    use super::reference;
    use pbrt_io::{ImportOptions, export_project, import_project};
    use project::{AssetId, ColorSpaceBinding, FloatValue, Parameter, ParameterValues};
    use project::{ProjectSession, ProjectSnapshot, ProjectStore};
    use protocol::geometry::GeometryManifest;
    use std::collections::BTreeMap;

    enum Is {
        Float(f64),
        Rgb([f64; 3]),
        Word(&'static str),
        Map(&'static str),
    }
    use Is::*;

    /// What the materials of `scene` are, by their names there.
    fn materials(scene: &str) -> Vec<(&'static str, Vec<(&'static str, Is)>)> {
        let base = |r, g, b| ("base_color", Rgb([r, g, b]));
        let metallic = |v| ("metallic", Float(v));
        let roughness = |v| ("roughness", Float(v));
        if scene == "gltf-5" {
            vec![
                // Glossy enough for a coat, partly metal.
                (
                    "floor",
                    vec![base(0.8, 0.5, 0.3), metallic(0.4), roughness(0.45)],
                ),
                // Rough: diffuse.
                (
                    "back",
                    vec![base(0.3, 0.4, 0.8), metallic(0.), roughness(0.8)],
                ),
                (
                    "left",
                    vec![
                        base(0.9, 0.6, 0.3),
                        metallic(1.),
                        roughness(0.6),
                        ("clearcoat", Float(0.7)),
                        ("clearcoat_roughness", Float(0.3)),
                    ],
                ),
                (
                    "right",
                    vec![
                        base(0.2, 0.7, 0.3),
                        metallic(0.5),
                        roughness(0.5),
                        ("ior", Float(1.8)),
                        ("clearcoat", Float(0.5)),
                        ("clearcoat_roughness", Float(0.4)),
                    ],
                ),
                (
                    "near",
                    vec![
                        base(0.8, 0.8, 0.8),
                        metallic(0.),
                        roughness(0.3),
                        ("transmission", Float(0.6)),
                        ("ior", Float(1.4)),
                    ],
                ),
                // One color: a light that is sampled.
                (
                    "far",
                    vec![
                        base(0.5, 0.5, 0.5),
                        metallic(0.),
                        roughness(1.),
                        ("emissive", Rgb([0.9, 0.3, 0.1])),
                        ("emissive_strength", Float(2.)),
                        ("alpha", Float(0.6)),
                        ("alpha_mode", Word("blend")),
                    ],
                ),
            ]
        } else {
            vec![
                (
                    "floor",
                    vec![
                        base(0.8, 0.8, 0.8),
                        ("base_color_map", Map("tiles")),
                        metallic(0.),
                        roughness(0.5),
                        ("normal_map", Map("domes")),
                    ],
                ),
                (
                    "back",
                    vec![
                        base(0.8, 0.7, 0.6),
                        metallic(0.9),
                        roughness(0.9),
                        ("metallic_roughness_map", Map("tiles")),
                    ],
                ),
                // Lit from within by a picture, which light sampling skips.
                (
                    "left",
                    vec![
                        base(0.2, 0.2, 0.2),
                        metallic(0.),
                        roughness(1.),
                        ("emissive", Rgb([0.6, 0.9, 0.7])),
                        ("emissive_map", Map("tiles")),
                    ],
                ),
                (
                    "right",
                    vec![
                        ("base_color_map", Map("cutout")),
                        metallic(1.),
                        roughness(0.5),
                        ("clearcoat", Float(1.)),
                    ],
                ),
                (
                    "near",
                    vec![
                        ("base_color_map", Map("cutout")),
                        metallic(0.),
                        roughness(0.9),
                        ("alpha_mode", Word("mask")),
                        ("alpha_cutoff", Float(0.3)),
                        ("alpha", Float(0.9)),
                    ],
                ),
                // Its texture is mirrored.
                (
                    "far",
                    vec![
                        base(0.8, 0.8, 0.8),
                        metallic(1.),
                        roughness(0.6),
                        ("normal_map", Map("domes")),
                    ],
                ),
            ]
        }
    }

    fn project(scene: &str, directory: &std::path::Path) -> (ProjectStore, ProjectSnapshot) {
        let (store, session) = import_project(
            &reference(&format!("{scene}.pbrt")),
            &directory.join("project"),
            &ImportOptions::default(),
            || false,
        )
        .unwrap();
        let mut document = session.snapshot().document().clone();
        let assets: BTreeMap<String, AssetId> = document
            .assets
            .values()
            .map(|asset| (asset.location.clone(), asset.id))
            .collect();
        for (name, parameters) in materials(scene) {
            let mut resources = document.resources.values_mut();
            let resource = resources.find(|r| r.label == name).expect(name);
            resource.implementation = "gltf".into();
            resource.parameters = parameters
                .into_iter()
                .map(|(name, value)| {
                    let (value_type, values) = match value {
                        Float(v) => (
                            "float",
                            ParameterValues::Floats(vec![FloatValue::Finite(v)]),
                        ),
                        Rgb(v) => (
                            "rgb",
                            ParameterValues::Floats(v.map(FloatValue::Finite).into()),
                        ),
                        Word(v) => ("string", ParameterValues::Strings(vec![v.into()])),
                        Map(v) => {
                            let mut assets = assets.iter();
                            let (_, id) = assets.find(|(at, _)| at.contains(v)).expect(v);
                            ("string", ParameterValues::Assets(vec![*id]))
                        }
                    };
                    Parameter {
                        value_type: value_type.into(),
                        name: name.into(),
                        color_space: ColorSpaceBinding::Inherit,
                        values,
                    }
                })
                .collect();
        }
        (store, ProjectSession::new(document).unwrap().snapshot())
    }

    pub fn preview(
        scene: &str,
        options: scene_parse::ParseOptions,
    ) -> (GeometryManifest, BTreeMap<String, Vec<u8>>) {
        let directory = tempfile::tempdir().unwrap();
        let (store, snapshot) = project(scene, directory.path());
        let assets = pbrt_io::asset_store_paths(&snapshot, &store).unwrap();
        let program =
            pbrt_io::traced_program_from_project(&snapshot, &store, &assets, || false).unwrap();
        let origins = program.origins.clone();
        let preview = scene_parse::resolve_preview(
            program,
            Some(&origins),
            store.directory(),
            options,
            &mut Default::default(),
        )
        .unwrap();
        (preview.manifest, preview.blobs)
    }

    /// What pbrt-r4 is to render: see `tests/reference/README.md`.
    #[test]
    #[ignore = "writes to SCENE_TRACE_OUT"]
    fn export_for_r4() {
        let out = std::env::var_os("SCENE_TRACE_OUT").expect("SCENE_TRACE_OUT");
        for scene in ["gltf-5", "gltf-maps-5"] {
            let directory = tempfile::tempdir().unwrap();
            let (store, snapshot) = project(scene, directory.path());
            let destination = std::path::Path::new(&out).join(scene);
            export_project(&snapshot, &store, &destination, None, || false).unwrap();
        }
    }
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
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
        ("leaf-5", 65_536),
        ("measured-5", 65_536),
        ("hair-5", 65_536),
        ("subsurface-5", 65_536),
        ("subsurface-sky-5", 65_536),
        ("alpha-5", 65_536),
        ("normalmap-5", 65_536),
        ("delta-5", 16_384),
        ("sky-5", 65_536),
        ("lights-5", 65_536),
        ("coated-5", 65_536),
        ("coated-sky-5", 65_536),
        ("coated-metal-5", 65_536),
        ("coated-metal-sky-5", 65_536),
        ("gltf-5", 65_536),
        ("gltf-maps-5", 65_536),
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
        if std::env::var_os("SCENE_TRACE_MAP").is_some() {
            for channel in 0..3 {
                for row in actual.chunks(8).zip(expected.chunks(8)) {
                    let off = row
                        .0
                        .iter()
                        .zip(row.1)
                        .map(|(a, e)| format!("{:6.2}", 100. * (a[channel] / e[channel] - 1.)));
                    println!("{}", off.collect::<String>());
                }
                println!();
            }
        }
        println!("{scene}: at most {:.2}% off", worst * 100.);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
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
