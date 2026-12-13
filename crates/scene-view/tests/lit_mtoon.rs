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

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_screen_outline_is_a_share_of_the_view_height() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    // A tenth of the 64-pixel view: about 6 pixels past the 26-pixel edge.
    let scene = format!(
        "{HEADER}{}{}AttributeBegin\nNamedMaterial \"m\"\nShape \"sphere\" \"float radius\" 1\nAttributeEnd\n",
        distant("0 0 1"),
        mtoon(
            "\"string outline_width_mode\" \"screenCoordinates\" \"float outline_width\" 0.1 \"rgb outline_color\" [0 1 0] \"float outline_lighting_mix\" 0"
        )
    );
    let outlined = rgb(&render(&scene), (32 + 29, 32));
    assert!(
        outlined[1] > 150 && outlined[0] < 30,
        "outline {outlined:?}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_matcap_top_shows_on_upward_normals() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // A 1×2 matcap: red on top, blue below.
    let mut image = image::RgbaImage::new(1, 2);
    image.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
    image.put_pixel(0, 1, image::Rgba([0, 0, 255, 255]));
    image.save(dir.path().join("matcap.png")).unwrap();
    let source = format!(
        "{HEADER}{}Texture \"mc\" \"spectrum\" \"imagemap\" \"string filename\" \"matcap.png\" \"string encoding\" \"linear\"\nMakeNamedMaterial \"m\" \"string type\" \"mtoon\" \"rgb base_color\" [0 0 0] \"float metallic\" 0 \"rgb shade_color\" [0 0 0] \"rgb rim_color\" [0 0 0] \"float rim_lighting_mix\" 0 \"rgb matcap_color\" [1 1 1] \"texture matcap_map\" \"mc\"\nAttributeBegin\nNamedMaterial \"m\"\nShape \"sphere\" \"float radius\" 1\nAttributeEnd\n",
        distant("0 0 1")
    );
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .update_scene(&scene.manifest, &scene.blobs, &Default::default())
        .unwrap();
    let rgba = renderer
        .render_with_options(
            ViewerCamera::from_manifest(&scene.manifest, 1.),
            SIZE,
            SIZE,
            PreviewMode::Lit,
            0.,
            LitDebug::Off,
        )
        .unwrap()
        .rgba;
    let top = rgb(&rgba, (32, 32 - 20));
    let bottom = rgb(&rgba, (32, 32 + 20));
    assert!(
        top[0] > top[2],
        "upper sphere shows the matcap's top: {top:?}"
    );
    assert!(
        bottom[2] > bottom[0],
        "lower sphere shows its bottom: {bottom:?}"
    );
}

/// The quad with an eight-texel base color map, red then blue (left to right,
/// or top to bottom when `tall`), drawn at `seconds` with MToon's UV animation.
fn animated(tall: bool, uv: &str, mask: Option<u8>, seconds: f64) -> Vec<u8> {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (w, h) = if tall { (1, 8) } else { (8, 1) };
    let image = image::RgbaImage::from_fn(w, h, |x, y| {
        if x + y < 4 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    });
    image.save(dir.path().join("base.png")).unwrap();
    let mut textures = "Texture \"base\" \"spectrum\" \"imagemap\" \"string filename\" \"base.png\" \"string encoding\" \"linear\"\n".to_owned();
    let mut extra = uv.to_owned();
    if let Some(blue) = mask {
        image::RgbaImage::from_pixel(1, 1, image::Rgba([blue, blue, blue, 255]))
            .save(dir.path().join("mask.png"))
            .unwrap();
        textures.push_str("Texture \"mask\" \"float\" \"imagemap\" \"string filename\" \"mask.png\" \"string encoding\" \"linear\"\n");
        extra.push_str(" \"texture uv_animation_mask_map\" \"mask\"");
    }
    let source = format!(
        "{HEADER}{}{textures}MakeNamedMaterial \"m\" \"string type\" \"mtoon\" \"rgb base_color\" [1 1 1] \"texture base_color_map\" \"base\" \"float metallic\" 0 \"rgb shade_color\" [0 0 0] \"rgb rim_color\" [0 0 0] {extra}\nAttributeBegin\nNamedMaterial \"m\"\n{QUAD}AttributeEnd\n",
        distant("0 0 1")
    );
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let mut scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    scene.manifest.animation_seconds = seconds;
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

/// A quarter of the quad off center, mid height (the camera may mirror x).
const SIDE: (usize, usize) = (22, 32);
/// v ≈ 0.2 (pbrt's v, up the quad): glTF's v ≈ 0.8, the image's lower half.
const LOW: (usize, usize) = (32, 47);

// Mostly one texel color: filtering near a wrap blends in a little of the other.
fn is_red(c: [u8; 3]) -> bool {
    c[0] > 150 && u16::from(c[0]) > 2 * u16::from(c[2])
}
fn is_blue(c: [u8; 3]) -> bool {
    c[2] > 150 && u16::from(c[2]) > 2 * u16::from(c[0])
}
/// One clear color, then the other.
fn swapped(before: [u8; 3], after: [u8; 3]) -> bool {
    is_red(before) && is_blue(after) || is_blue(before) && is_red(after)
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_uv_scroll_moves_the_maps_with_the_animation_time() {
    let scroll = "\"float uv_animation_scroll_x\" 0.5";
    let still = rgb(&animated(false, scroll, None, 0.), SIDE);
    let moved = rgb(&animated(false, scroll, None, 1.), SIDE);
    assert!(
        swapped(still, moved),
        "half a map's scroll: {still:?} -> {moved:?}"
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_uv_scroll_y_runs_down_the_image_like_gltf_v() {
    // Top red, bottom blue. glTF's v grows down the image: a quarter's +y
    // scroll takes v 0.8 past the bottom, around to the top's 0.05 (the
    // other way would land on 0.55, still blue).
    let scroll = "\"float uv_animation_scroll_y\" 0.25";
    let still = rgb(&animated(true, scroll, None, 0.), LOW);
    let moved = rgb(&animated(true, scroll, None, 1.), LOW);
    assert!(is_blue(still), "t = 0 samples the bottom half: {still:?}");
    assert!(is_red(moved), "t = 1 wrapped to the top: {moved:?}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_uv_rotation_turns_about_the_center_and_the_mask_blue_scales_it() {
    let half_turn = "\"float uv_animation_rotation\" 3.14159265";
    let still = rgb(&animated(false, half_turn, None, 0.), SIDE);
    let turned = rgb(&animated(false, half_turn, None, 1.), SIDE);
    assert!(
        swapped(still, turned),
        "half a turn swaps the sides: {still:?} -> {turned:?}"
    );
    let masked = rgb(&animated(false, half_turn, Some(0), 1.), SIDE);
    assert_eq!(masked, still, "a mask with no blue holds the UV still");
}

/// Renders `source` (written beside `images`) at `seconds`.
fn render_at(source: &str, images: &[(&str, image::RgbaImage)], seconds: f64) -> Vec<u8> {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    for (name, image) in images {
        image.save(dir.path().join(name)).unwrap();
    }
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let mut scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    scene.manifest.animation_seconds = seconds;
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

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_uv_animation_filters_with_the_mask_s_own_gradient() {
    // Sixteen red and blue stripes, a few pixels each. A mask ramping 0 -> 1
    // across the quad scrolls its right side 16x faster than its left, so the
    // moved UV runs ~16x faster across the screen: the map is minified and
    // the stripes blur together. Rotating only the original gradient (the
    // mask's change left out) would keep them sharp.
    let stripes = image::RgbaImage::from_fn(16, 1, |x, _| {
        if x % 2 == 0 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    });
    let ramp = image::RgbaImage::from_fn(64, 1, |x, _| {
        let v = (x * 4) as u8;
        image::Rgba([v, v, v, 255])
    });
    let source = |speed: f64| {
        format!(
            "{HEADER}{}Texture \"base\" \"spectrum\" \"imagemap\" \"string filename\" \"stripes.png\" \"string encoding\" \"linear\"\nTexture \"mask\" \"float\" \"imagemap\" \"string filename\" \"ramp.png\" \"string encoding\" \"linear\"\nMakeNamedMaterial \"m\" \"string type\" \"mtoon\" \"rgb base_color\" [1 1 1] \"texture base_color_map\" \"base\" \"float metallic\" 0 \"rgb shade_color\" [0 0 0] \"rgb rim_color\" [0 0 0] \"float uv_animation_scroll_x\" {speed} \"texture uv_animation_mask_map\" \"mask\"\nAttributeBegin\nNamedMaterial \"m\"\n{QUAD}AttributeEnd\n",
            distant("0 0 1")
        )
    };
    let images = [("stripes.png", stripes), ("ramp.png", ramp)];
    let row = |rgba: &[u8]| (24..40).map(|x| rgb(rgba, (x, 32))).collect::<Vec<_>>();
    // Largest red-blue gap along the row: sharp stripes reach ~255.
    let contrast = |pixels: &[[u8; 3]]| {
        pixels
            .iter()
            .map(|c| (i32::from(c[0]) - i32::from(c[2])).abs())
            .max()
            .unwrap()
    };
    let still = contrast(&row(&render_at(&source(15.), &images, 0.)));
    let moving = contrast(&row(&render_at(&source(15.), &images, 1.)));
    assert!(still > 200, "t = 0 shows sharp stripes: {still}");
    assert!(moving < 120, "the minified, moving stripes blur: {moving}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn mtoon_uv_animation_moves_the_cutout_shadow() {
    // A quad cut to its one half, lit from the side onto a floor behind it.
    // Half a map's scroll moves the opaque half to the other side, and its
    // shadow on the floor goes with it.
    let alpha = image::RgbaImage::from_fn(8, 1, |x, _| {
        let v = if x < 4 { 255 } else { 0 };
        image::Rgba([v, v, v, 255])
    });
    let source = format!(
        "{HEADER}LightSource \"distant\" \"point3 from\" [1 0 1] \"point3 to\" [0 0 0] \"rgb L\" [3 3 3]\nTexture \"cut\" \"float\" \"imagemap\" \"string filename\" \"cut.png\" \"string encoding\" \"linear\"\nMakeNamedMaterial \"m\" \"string type\" \"mtoon\" \"rgb base_color\" [1 1 1] \"float metallic\" 0 \"rgb shade_color\" [0 0 0] \"rgb rim_color\" [0 0 0] \"float uv_animation_scroll_x\" 0.5\nAttributeBegin\nNamedMaterial \"m\"\nScale 0.5 0.5 1\nShape \"trianglemesh\" \"point3 P\" [-1 -1 0 1 -1 0 1 1 0 -1 1 0] \"normal N\" [0 0 1 0 0 1 0 0 1 0 0 1] \"point2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3] \"texture alpha\" \"cut\"\nAttributeEnd\nAttributeBegin\nMaterial \"diffuse\" \"rgb reflectance\" [0.8 0.8 0.8]\nTranslate 0 0 -1\nShape \"trianglemesh\" \"point3 P\" [-4 -4 0 4 -4 0 4 4 0 -4 4 0] \"normal N\" [0 0 1 0 0 1 0 0 1 0 0 1] \"integer indices\" [0 1 2 0 2 3]\nAttributeEnd\n"
    );
    let images = [("cut.png", alpha)];
    // The floor beside the quad, where the halves' shadows land (either side:
    // the camera may mirror x). Positive: the outer point is the darker one.
    let lean = |rgba: &[u8]| {
        let luma = |p| {
            let c = rgb(rgba, p);
            i32::from(c[0]) + i32::from(c[1]) + i32::from(c[2])
        };
        (luma((17, 32)) - luma((7, 32))) + (luma((47, 32)) - luma((57, 32)))
    };
    let still = lean(&render_at(&source, &images, 0.));
    let moved = lean(&render_at(&source, &images, 1.));
    assert!(
        still.signum() == -moved.signum() && still.abs() > 60 && moved.abs() > 60,
        "the shadow changes sides: {still} -> {moved}"
    );
}
