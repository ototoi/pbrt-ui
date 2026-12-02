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

/// A mirroring transform (negative scale, as a left-handed project's glTF
/// import has) flips the shading normal; the normal map's tangent space stays
/// on the mesh's own normal, so the map still tilts along +u and +v.
#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_normal_map_follows_a_mirrored_mesh() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // Scale -1 1 1: +u is world −x, +v stays +y.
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
        let source = scene(&lights, &material, "").replace(
            "NamedMaterial \"m\"\n",
            "NamedMaterial \"m\"\nScale -1 1 1\n",
        );
        luminance(linear(
            &render_in(dir.path(), &source, LitDebug::Off),
            CENTER,
        ))
    };
    let flat = [128, 128, 255, 255];
    for (toward, away, light) in [
        ([191, 128, 238, 255], [64, 128, 238, 255], "-1 0 1"),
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

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_transmission_lets_the_background_through() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let background = format!(
        "AttributeBegin\nAreaLightSource \"diffuse\" \"rgb L\" [4 4 4]\nScale 4 4 1\nTranslate 0 0 -1\n{}AttributeEnd\n",
        QUAD
    );
    let material = |t| {
        gltf(&format!(
            "\"rgb base_color\" [1 1 1] \"float metallic\" 0 \"float roughness\" 1 \"float transmission\" {t}"
        ))
    };
    let source = |t, bg: bool| {
        format!(
            "{HEADER}{HEAD_ON}\n{}\nAttributeBegin\nNamedMaterial \"m\"\n{QUAD}AttributeEnd\n",
            if bg {
                format!("{background}{}", material(t))
            } else {
                material(t)
            }
        )
    };
    let through = linear(&render(&source(0.8, true), LitDebug::Off), CENTER);
    let dark = linear(&render(&source(0.8, false), LitDebug::Off), CENTER);
    let clear = linear(&render(&source(0., false), LitDebug::Off), CENTER);
    assert!(
        luminance(through) > luminance(dark) && luminance(through) > luminance(clear),
        "background did not show through: {through:?}, dark {dark:?}, clear {clear:?}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_metal_ignores_transmission() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let frame = |t| {
        render(
            &scene(
                HEAD_ON,
                &gltf(&format!(
                    "\"rgb base_color\" [0.8 0.4 0.2] \"float metallic\" 1 \"float roughness\" 0.4 \"float transmission\" {t}"
                )),
                "",
            ),
            LitDebug::Off,
        )
    };
    let (a, b) = (linear(&frame(0.), CENTER), linear(&frame(1.), CENTER));
    for c in 0..3 {
        assert!(
            (a[c] - b[c]).abs() <= a[c].max(0.01) * 0.02,
            "metal channel {c}: {a:?} vs {b:?}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_clearcoat_adds_a_highlight_on_a_rough_base() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let shade = |coat| {
        render(
            &scene(
                HEAD_ON,
                &gltf(&format!(
                    "\"rgb base_color\" [0 0 0] \"float metallic\" 0 \"float roughness\" 1 \"float clearcoat\" {coat} \"float clearcoat_roughness\" 0.05"
                )),
                "",
            ),
            LitDebug::Off,
        )
    };
    let (base, coated) = (
        luminance(linear(&shade(0.), CENTER)),
        luminance(linear(&shade(1.), CENTER)),
    );
    assert!(
        coated >= base.max(0.001) * 2.,
        "coat {coated} vs base {base}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_dielectric_f0_sets_the_highlight_color() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let source = scene(
        "LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0] \"rgb L\" [1 1 1]",
        &gltf(
            "\"rgb base_color\" [0 0 0] \"float metallic\" 0 \"float roughness\" 0.3 \"rgb dielectric_f0\" [0.2 0.02 0.02]",
        ),
        "",
    );
    let rgb = linear(&render(&source, LitDebug::Off), CENTER);
    assert!(rgb[0] > 4. * rgb[1], "highlight is not red: {rgb:?}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_blend_and_transmission_multiply() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let background = format!(
        "AttributeBegin\nAreaLightSource \"diffuse\" \"rgb L\" [0.25 0.25 0.25]\nScale 1 1 1\nTranslate 0 0 -1\n{}AttributeEnd\n",
        QUAD
    );
    let front = |coverage: f64, transmission: f64| {
        format!(
            "Texture \"cov\" \"float\" \"constant\" \"float value\" {coverage}\n{}AttributeBegin\nNamedMaterial \"m\"\n{QUAD}AttributeEnd\n",
            gltf(&format!(
                "\"rgb base_color\" [1 1 1] \"float metallic\" 0 \"float roughness\" 1 \"string alpha_mode\" \"blend\" \"float transmission\" {transmission} \"texture coverage_map\" \"cov\""
            ))
        )
    };
    let run = |coverage, transmission| {
        let src = format!("{HEADER}{background}{}", front(coverage, transmission));
        luminance(linear(&render(&src, LitDebug::Off), CENTER))
    };
    let background_only = luminance(linear(
        &render(&format!("{HEADER}{background}"), LitDebug::Off),
        CENTER,
    ));
    let both = run(0.5, 0.5);
    let only_coverage = run(0.5, 0.);
    let only_transmission = run(1., 0.5);
    let toward_background = |v: f64| (background_only - v).abs();
    assert!(
        toward_background(both) < toward_background(only_coverage),
        "background {background_only}, combined {both}, coverage only {only_coverage}"
    );
    assert!(
        toward_background(both) < toward_background(only_transmission),
        "background {background_only}, combined {both}, coverage only {only_coverage}, transmission only {only_transmission}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_a_faint_clearcoat_barely_changes_the_base() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    // The coat grows with its factor: a 2% coat must not darken the diffuse
    // by the full coat's η² (gray, so the coat's terms do not cancel).
    let shade = |coat: f64| {
        luminance(linear(
            &render(
                &scene(
                    HEAD_ON,
                    &gltf(&format!(
                        "\"rgb base_color\" [0.3 0.3 0.3] \"float metallic\" 0 \"float roughness\" 1 \"float clearcoat\" {coat} \"float clearcoat_roughness\" 0.5"
                    )),
                    "",
                ),
                LitDebug::Off,
            ),
            CENTER,
        ))
    };
    let (bare, faint) = (shade(0.), shade(0.02));
    assert!(
        (faint - bare).abs() <= bare * 0.05,
        "bare {bare}, faint coat {faint}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_faint_clearcoat_on_a_smooth_base_barely_changes_it() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let shade = |coat: f64| {
        luminance(linear(
            &render(
                &scene(
                    HEAD_ON,
                    &gltf(&format!(
                        "\"rgb base_color\" [0.3 0.3 0.3] \"float metallic\" 0 \"float roughness\" 0.05 \"float clearcoat\" {coat} \"float clearcoat_roughness\" 0.5"
                    )),
                    "",
                ),
                LitDebug::Off,
            ),
            CENTER,
        ))
    };
    let (bare, faint) = (shade(0.), shade(0.02));
    assert!(
        (faint - bare).abs() <= bare * 0.05,
        "bare {bare}, faint coat {faint}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_full_transmission_keeps_its_highlight() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    // Nothing behind it: all that shows of clear glass is its reflection.
    let material = gltf(
        "\"rgb base_color\" [1 1 1] \"float metallic\" 0 \"float roughness\" 0.3 \"float transmission\" 1",
    );
    let highlight = luminance(linear(
        &render(&scene(HEAD_ON, &material, ""), LitDebug::Off),
        CENTER,
    ));
    assert!(
        highlight > 0.01,
        "fully transmissive glass vanished: {highlight}"
    );
}
