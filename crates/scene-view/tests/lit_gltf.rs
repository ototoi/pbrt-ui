//! Vulkan coverage for the glTF metallic-roughness lobe. The scenes are the
//! preview program's shape: a `gltf` material with factors, and maps as
//! imagemaps (float ones read one `channel`).
use scene_view::{LitDebug, PreviewMode, PreviewRenderer, ViewerCamera};
use std::path::Path;
use std::sync::Mutex;

static GPU: Mutex<()> = Mutex::new(());
const SIZE: u32 = 64;
const HEADER: &str = "Film \"rgb\" \"integer xresolution\" 64 \"integer yresolution\" 64\nLookAt 0 0 4 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n";
/// A unit quad facing the camera; uv runs with world +x and +y.
const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0 1 -1 0 1 1 0 -1 1 0] \"normal N\" [0 0 1 0 0 1 0 0 1 0 0 1] \"point2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n";
// pbrt's LookAt is left-handed: world +x, where u grows, is on the image's
// left. The first texel of a 2×1 map (u < 0.5) shows on the right.
const FIRST_TEXEL: (usize, usize) = (44, 32);
const SECOND_TEXEL: (usize, usize) = (20, 32);
const CENTER: (usize, usize) = (32, 32);

fn scene(lights: &str, material: &str, shape_extra: &str) -> String {
    format!(
        "{HEADER}{lights}\n{material}\nAttributeBegin\nNamedMaterial \"m\"\n{}AttributeEnd\n",
        QUAD.replace("\n", &format!(" {shape_extra}\n"))
    )
}

fn gltf(props: &str) -> String {
    format!("MakeNamedMaterial \"m\" \"string type\" \"gltf\" {props}")
}

fn png(dir: &Path, name: &str, pixels: &[[u8; 4]]) {
    let mut image = image::RgbaImage::new(pixels.len() as u32, 1);
    for (x, pixel) in pixels.iter().enumerate() {
        image.put_pixel(x as u32, 0, image::Rgba(*pixel));
    }
    image.save(dir.join(name)).unwrap();
}

fn render_in(dir: &Path, source: &str, debug: LitDebug) -> Vec<u8> {
    let path = dir.join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .update_scene(&scene.manifest, &scene.blobs, &Default::default())
        .unwrap();
    renderer
        .render_with_options(
            ViewerCamera::from_manifest(&scene.manifest, 1.),
            SIZE,
            SIZE,
            PreviewMode::Lit,
            0.,
            debug,
        )
        .unwrap()
        .rgba
}

fn render(source: &str, debug: LitDebug) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    render_in(dir.path(), source, debug)
}

/// Linear RGB at a pixel (the frame is sRGB-encoded).
fn linear(rgba: &[u8], (x, y): (usize, usize)) -> [f64; 3] {
    let at = (y * SIZE as usize + x) * 4;
    std::array::from_fn(|c| {
        let v = rgba[at + c] as f64 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn luminance(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

const HEAD_ON: &str =
    "LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0] \"rgb L\" [2 2 2]";

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_metallic_one_has_no_diffuse_and_a_colored_highlight() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let red = |metallic: f64| {
        gltf(&format!(
            "\"rgb base_color\" [1 0 0] \"float metallic\" {metallic} \"float roughness\" 0.4"
        ))
    };
    // Albedo is base × (1 − metallic).
    let metal = linear(
        &render(&scene(HEAD_ON, &red(1.), ""), LitDebug::Albedo),
        CENTER,
    );
    let dielectric = linear(
        &render(&scene(HEAD_ON, &red(0.), ""), LitDebug::Albedo),
        CENTER,
    );
    assert!(metal[0] < 0.01, "metal albedo {metal:?}");
    assert!(dielectric[0] > 0.9, "dielectric albedo {dielectric:?}");
    // The metal's highlight takes the base color; a dielectric's would be white.
    let shaded = linear(
        &render(&scene(HEAD_ON, &red(1.), ""), LitDebug::Off),
        CENTER,
    );
    assert!(shaded[0] > 0.05, "metal highlight {shaded:?}");
    assert!(
        shaded[1] < shaded[0] * 0.05,
        "metal highlight is red: {shaded:?}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_metallic_roughness_map_reads_green_and_blue() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let maps = "Texture \"rough\" \"float\" \"imagemap\" \"string filename\" \"mr.png\" \"string encoding\" \"linear\" \"string channel\" \"g\"\nTexture \"metal\" \"float\" \"imagemap\" \"string filename\" \"mr.png\" \"string encoding\" \"linear\" \"string channel\" \"b\"\n";
    let material = |base: &str| {
        format!(
            "{maps}{}",
            gltf(&format!(
                "\"rgb base_color\" [{base}] \"float metallic\" 1 \"float roughness\" 1 \"texture roughness_map\" \"rough\" \"texture metallic_map\" \"metal\""
            ))
        )
    };
    // Metallic from blue: the first texel is metal (no albedo), the second dielectric.
    png(
        dir.path(),
        "mr.png",
        &[[0, 255, 255, 255], [0, 255, 0, 255]],
    );
    let albedo = render_in(
        dir.path(),
        &scene(HEAD_ON, &material("1 1 1"), ""),
        LitDebug::Albedo,
    );
    assert!(
        linear(&albedo, FIRST_TEXEL)[0] < 0.02,
        "{:?}",
        linear(&albedo, FIRST_TEXEL)
    );
    assert!(
        linear(&albedo, SECOND_TEXEL)[0] > 0.9,
        "{:?}",
        linear(&albedo, SECOND_TEXEL)
    );
    // Roughness from green, on a black dielectric (specular only): off the
    // highlight's center a mirror is dark, a rough surface is not.
    png(dir.path(), "mr.png", &[[0, 0, 0, 255], [0, 255, 0, 255]]);
    let shaded = render_in(
        dir.path(),
        &scene(HEAD_ON, &material("0 0 0"), ""),
        LitDebug::Off,
    );
    let (smooth, rough) = (
        luminance(linear(&shaded, FIRST_TEXEL)),
        luminance(linear(&shaded, SECOND_TEXEL)),
    );
    assert!(
        rough > 0.005 && smooth < rough * 0.25,
        "smooth {smooth}, rough {rough}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_occlusion_darkens_only_the_environment() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    png(dir.path(), "occlusion.png", &[[0, 0, 0, 255]]);
    let material = |occluded: bool| {
        let map = if occluded {
            "Texture \"occ\" \"float\" \"imagemap\" \"string filename\" \"occlusion.png\" \"string encoding\" \"linear\" \"string channel\" \"r\"\n"
        } else {
            ""
        };
        let slot = if occluded {
            "\"texture occlusion_map\" \"occ\""
        } else {
            ""
        };
        format!(
            "{map}{}",
            gltf(&format!(
                "\"rgb base_color\" [0.8 0.8 0.8] \"float metallic\" 0 \"float roughness\" 1 \"float occlusion_strength\" 1 {slot}"
            ))
        )
    };
    let environment = "LightSource \"infinite\" \"rgb L\" [1 1 1]";
    let open = luminance(linear(
        &render_in(
            dir.path(),
            &scene(environment, &material(false), ""),
            LitDebug::Off,
        ),
        CENTER,
    ));
    let occluded = luminance(linear(
        &render_in(
            dir.path(),
            &scene(environment, &material(true), ""),
            LitDebug::Off,
        ),
        CENTER,
    ));
    assert!(
        open > 0.05 && occluded < open * 0.2,
        "environment: {open} → {occluded}"
    );
    let open = luminance(linear(
        &render_in(
            dir.path(),
            &scene(HEAD_ON, &material(false), ""),
            LitDebug::Off,
        ),
        CENTER,
    ));
    let occluded = luminance(linear(
        &render_in(
            dir.path(),
            &scene(HEAD_ON, &material(true), ""),
            LitDebug::Off,
        ),
        CENTER,
    ));
    assert!(
        (occluded - open).abs() <= open * 0.02,
        "distant light: {open} vs {occluded}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_emissive_shows_without_lights() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let material = gltf("\"rgb base_color\" [0 0 0] \"rgb emissive\" [1 0.5 0]");
    let [r, g, b] = linear(&render(&scene("", &material, ""), LitDebug::Off), CENTER);
    assert!(
        (r - 1.).abs() < 0.03 && (g - 0.5).abs() < 0.03 && b < 0.01,
        "{r} {g} {b}"
    );
    // Albedo shows reflectance, not emission.
    let albedo = linear(&render(&scene("", &material, ""), LitDebug::Albedo), CENTER);
    assert!(albedo[0] < 0.01, "{albedo:?}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_normal_map_tilts_toward_u_and_v() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // +u is world +x and +v is +y; glTF's green (+Y) runs along +v.
    let shade = |pixel: [u8; 4], light_from: &str| {
        png(dir.path(), "normal.png", &[pixel]);
        let material = format!(
            "Texture \"n\" \"spectrum\" \"imagemap\" \"string filename\" \"normal.png\" \"string encoding\" \"linear\"\n{}",
            gltf(
                "\"rgb base_color\" [1 1 1] \"float metallic\" 0 \"float roughness\" 1 \"texture normal_map\" \"n\""
            )
        );
        let lights = format!(
            "LightSource \"distant\" \"point3 from\" [{light_from}] \"point3 to\" [0 0 0] \"rgb L\" [2 2 2]"
        );
        luminance(linear(
            &render_in(dir.path(), &scene(&lights, &material, ""), LitDebug::Off),
            CENTER,
        ))
    };
    let flat = [128, 128, 255, 255];
    for (toward, away, light) in [
        ([191, 128, 238, 255], [64, 128, 238, 255], "1 0 1"),
        ([128, 191, 238, 255], [128, 64, 238, 255], "0 1 1"),
    ] {
        let (level, lit, unlit) = (shade(flat, light), shade(toward, light), shade(away, light));
        assert!(
            lit > level * 1.1,
            "light from {light}: toward {lit} vs flat {level}"
        );
        assert!(
            unlit < level * 0.9,
            "light from {light}: away {unlit} vs flat {level}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_mask_cuts_below_the_cutoff_and_blend_lets_the_background_through() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // Alpha 0.2 in the first texel, 0.8 in the second, over a black background.
    png(
        dir.path(),
        "base.png",
        &[[255, 255, 255, 51], [255, 255, 255, 204]],
    );
    let alpha = "Texture \"a\" \"float\" \"imagemap\" \"string filename\" \"base.png\" \"string encoding\" \"linear\" \"string channel\" \"a\"\n";
    let white = "\"rgb base_color\" [1 1 1] \"float metallic\" 0 \"float roughness\" 1";
    // A mask cuts through the shape's alpha (cutoff 0.5 is the cutout itself).
    let mask = format!(
        "{alpha}{}",
        gltf(&format!("{white} \"string alpha_mode\" \"mask\""))
    );
    let frame = render_in(
        dir.path(),
        &scene(HEAD_ON, &mask, "\"texture alpha\" \"a\""),
        LitDebug::Off,
    );
    assert!(
        luminance(linear(&frame, FIRST_TEXEL)) < 0.001,
        "{:?}",
        linear(&frame, FIRST_TEXEL)
    );
    assert!(
        luminance(linear(&frame, SECOND_TEXEL)) > 0.1,
        "{:?}",
        linear(&frame, SECOND_TEXEL)
    );
    // Blend: coverage scales what the surface adds over the background.
    let blend = format!(
        "{alpha}{}",
        gltf(&format!(
            "{white} \"string alpha_mode\" \"blend\" \"texture coverage_map\" \"a\""
        ))
    );
    // The albedo view blends the same way.
    for debug in [LitDebug::Off, LitDebug::Albedo] {
        let frame = render_in(dir.path(), &scene(HEAD_ON, &blend, ""), debug);
        let (left, right) = (
            luminance(linear(&frame, FIRST_TEXEL)),
            luminance(linear(&frame, SECOND_TEXEL)),
        );
        let ratio = left / right;
        assert!(
            (ratio - 0.25).abs() < 0.06,
            "{debug:?}: coverage 0.2 vs 0.8: {left} / {right} = {ratio}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_inside_a_mix_shades() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let leaf = "MakeNamedMaterial \"g\" \"string type\" \"gltf\" \"rgb base_color\" [1 0 0] \"float metallic\" 0 \"float roughness\" 1\nMakeNamedMaterial \"d\" \"string type\" \"diffuse\" \"rgb reflectance\" [0 0 0.5]\n";
    let alone = |name: &str| {
        let material = format!(
            "{leaf}MakeNamedMaterial \"m\" \"string type\" \"mix\" \"string materials\" [\"{name}\" \"{name}\"] \"float amount\" 0"
        );
        linear(
            &render(&scene(HEAD_ON, &material, ""), LitDebug::Off),
            CENTER,
        )
    };
    let (g, d) = (alone("g"), alone("d"));
    let mixed = format!(
        "{leaf}MakeNamedMaterial \"m\" \"string type\" \"mix\" \"string materials\" [\"g\" \"d\"] \"float amount\" 0.5"
    );
    let both = linear(&render(&scene(HEAD_ON, &mixed, ""), LitDebug::Off), CENTER);
    for c in 0..3 {
        let expected = (g[c] + d[c]) / 2.;
        assert!(
            (both[c] - expected).abs() <= expected.max(0.01) * 0.1,
            "channel {c}: {both:?} vs {g:?} and {d:?}"
        );
    }
}
