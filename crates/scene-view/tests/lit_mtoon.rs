//! Vulkan coverage for VRM MToon in Lit: the preview program's `mtoon`
//! material (a glTF material plus MToon's values), its toon step and its
//! inverted-hull outline.
use scene_view::{LitDebug, PreviewMode, PreviewRenderer, ViewerCamera};
use std::sync::Mutex;

static GPU: Mutex<()> = Mutex::new(());
const SIZE: u32 = 64;
const HEADER: &str = "Film \"rgb\" \"integer xresolution\" 64 \"integer yresolution\" 64\nLookAt 0 0 4 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n";
const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0 1 -1 0 1 1 0 -1 1 0] \"normal N\" [0 0 1 0 0 1 0 0 1 0 0 1] \"point2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n";
const CENTER: (usize, usize) = (32, 32);

fn render(source: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scene.pbrt");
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
            LitDebug::Off,
        )
        .unwrap()
        .rgba
}

fn rgb(rgba: &[u8], (x, y): (usize, usize)) -> [u8; 3] {
    let at = (y * SIZE as usize + x) * 4;
    [rgba[at], rgba[at + 1], rgba[at + 2]]
}

/// A red lit color over a blue shade color, a hard toon step.
fn mtoon(extra: &str) -> String {
    format!(
        "MakeNamedMaterial \"m\" \"string type\" \"mtoon\" \"rgb base_color\" [1 0 0] \"float metallic\" 0 \"rgb shade_color\" [0 0 1] \"float shading_toony\" 0.95 \"float shading_shift\" 0 \"rgb rim_color\" [0 0 0] {extra}\n"
    )
}

fn distant(from: &str) -> String {
    format!(
        "LightSource \"distant\" \"point3 from\" [{from}] \"point3 to\" [0 0 0] \"rgb L\" [3 3 3]\n"
    )
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_shows_the_lit_color_toward_the_light_and_the_shade_color_away() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let scene = |light: String| {
        format!(
            "{HEADER}{light}{}AttributeBegin\nNamedMaterial \"m\"\n{QUAD}AttributeEnd\n",
            mtoon("")
        )
    };
    let toward = rgb(&render(&scene(distant("0 0 1"))), CENTER);
    let away = rgb(&render(&scene(distant("0 0 -1"))), CENTER);
    assert!(toward[0] > 100 && toward[2] < 20, "lit side {toward:?}");
    assert!(away[2] > 100 && away[0] < 20, "shade side {away:?}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_outline_rims_the_silhouette_in_its_color() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let scene = |outline: &str| {
        format!(
            "{HEADER}{}{}AttributeBegin\nNamedMaterial \"m\"\nShape \"sphere\" \"float radius\" 1\nAttributeEnd\n",
            distant("0 0 1"),
            mtoon(outline)
        )
    };
    // The sphere's edge sits about 26 pixels from the center; a 0.2 outline
    // reaches about 31.
    let outside = (32 + 28, 32);
    let plain = rgb(&render(&scene("")), outside);
    let outlined = rgb(
        &render(&scene(
            "\"string outline_width_mode\" \"worldCoordinates\" \"float outline_width\" 0.2 \"rgb outline_color\" [0 1 0] \"float outline_lighting_mix\" 0",
        )),
        outside,
    );
    assert!(plain[1] < 20, "no outline: background {plain:?}");
    assert!(
        outlined[1] > 150 && outlined[0] < 30 && outlined[2] < 30,
        "outline {outlined:?}"
    );
    // The hull's near side does not cover the model.
    let center = rgb(
        &render(&scene(
            "\"string outline_width_mode\" \"worldCoordinates\" \"float outline_width\" 0.2 \"rgb outline_color\" [0 1 0] \"float outline_lighting_mix\" 0",
        )),
        CENTER,
    );
    assert!(
        center[0] > 100 && center[1] < 30,
        "model under the outline {center:?}"
    );
}
