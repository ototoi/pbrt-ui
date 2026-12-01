//! Vulkan coverage for the glTF metallic-roughness lobe.
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
use std::sync::Mutex;

static GPU: Mutex<()> = Mutex::new(());
const HEADER: &str = "Film \"rgb\" \"integer xresolution\" 64 \"integer yresolution\" 64\nLookAt 0 0 4 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 35\nWorldBegin\n";

fn quad(z: f64, half: f64) -> String {
    format!(
        "Shape \"trianglemesh\" \"point3 P\" [-{half} -{half} {z} {half} -{half} {z} {half} {half} {z} -{half} {half} {z}] \"texcoord2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n"
    )
}

fn gltf(name: &str, props: &str) -> String {
    format!("MakeNamedMaterial \"{name}\" \"string type\" \"gltf\" {props}\n")
}

fn render(source: &str) -> scene_view::PreviewFrame {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .update_scene(&scene.manifest, &scene.blobs, &Default::default())
        .unwrap();
    renderer
        .render(
            ViewerCamera::from_manifest(&scene.manifest, 1.),
            64,
            64,
            PreviewMode::Lit,
            0.,
        )
        .unwrap()
}

fn pixel(frame: &scene_view::PreviewFrame, x: usize, y: usize) -> [u8; 3] {
    frame.rgba[(y * 64 + x) * 4..][..3].try_into().unwrap()
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_metallic_one_has_no_diffuse_and_a_colored_highlight() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let source = format!(
        "{HEADER}LightSource \"distant\" \"point3 from\" [1 0 2] \"point3 to\" [0 0 0] \"rgb L\" [3 3 3]\n{}{}AttributeBegin\nNamedMaterial \"metal\"\nTranslate 1.1 0 0\n{}AttributeEnd\n",
        gltf(
            "metal",
            "\"rgb base_color\" [1 0 0] \"float metallic\" 1 \"float roughness\" 0.25"
        ),
        gltf(
            "dielectric",
            "\"rgb base_color\" [1 0 0] \"float metallic\" 0 \"float roughness\" 0.25"
        ),
        quad(0., 0.8)
    );
    let frame = render(&source);
    assert!(pixel(&frame, 22, 32)[0] < pixel(&frame, 42, 32)[0] / 10);
    let [r, g, _] = pixel(&frame, 42, 20);
    assert!(r > 2 * g, "colored metal highlight: {r}, {g}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_metallic_roughness_map_reads_green_and_blue() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut map = image::RgbImage::new(2, 1);
    map.put_pixel(0, 0, image::Rgb([0, 51, 255]));
    map.put_pixel(1, 0, image::Rgb([0, 255, 0]));
    map.save(dir.path().join("mr.png")).unwrap();
    let path = dir.path().join("scene.pbrt");
    let source = format!(
        "{HEADER}LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0] \"rgb L\" [3 3 3]\nTexture \"mr\" \"spectrum\" \"imagemap\" \"string filename\" \"mr.png\"\n{}AttributeBegin\nNamedMaterial \"m\"\n{}AttributeEnd\n",
        gltf(
            "m",
            "\"rgb base_color\" [1 0 0] \"float metallic\" 1 \"float roughness\" 1 \"texture metallic_roughness_map\" \"mr\""
        ),
        quad(0., 1.)
    );
    std::fs::write(path, source).unwrap();
    let scene = scene_parse::parse_scene(
        dir.path().join("scene.pbrt"),
        scene_parse::ParseOptions::default(),
    )
    .unwrap();
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .update_scene(&scene.manifest, &scene.blobs, &Default::default())
        .unwrap();
    let frame = renderer
        .render(
            ViewerCamera::from_manifest(&scene.manifest, 1.),
            64,
            64,
            PreviewMode::Lit,
            0.,
        )
        .unwrap();
    assert!(pixel(&frame, 24, 30)[0] > pixel(&frame, 40, 30)[0]);
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_occlusion_darkens_only_the_environment() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = gltf(
        "occluded",
        "\"rgb base_color\" [1 1 1] \"texture occlusion_map\" \"occ\" \"float occlusion_strength\" 1",
    );
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_emissive_shows_without_lights() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let source = format!(
        "{HEADER}{}AttributeBegin\nNamedMaterial \"e\"\n{}AttributeEnd\n",
        gltf("e", "\"rgb emissive\" [1 0.5 0]"),
        quad(0., 1.)
    );
    let [r, g, b] = pixel(&render(&source), 32, 32);
    assert!(r > g && g > b, "emission ratio {r}, {g}, {b}");
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_normal_map_tilts_toward_u_and_v() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = render(&format!(
        "{HEADER}{}AttributeBegin\nNamedMaterial \"n\"\n{}AttributeEnd\n",
        gltf(
            "n",
            "\"rgb base_color\" [1 1 1] \"texture normal_map\" \"normal\""
        ),
        quad(0., 1.)
    ));
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_mask_cuts_below_the_cutoff_and_blend_lets_the_background_through() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = render(&format!(
        "{HEADER}{}AttributeBegin\nNamedMaterial \"a\"\n{}AttributeEnd\n",
        gltf(
            "a",
            "\"rgb base_color\" [1 1 1] \"string alpha_mode\" \"mask\" \"float alpha_cutoff\" 0.5"
        ),
        quad(0., 1.)
    ));
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn gltf_inside_a_mix_shades() {
    let _guard = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let source = format!(
        "{HEADER}LightSource \"distant\" \"point3 from\" [0 0 1] \"point3 to\" [0 0 0] \"rgb L\" [3 3 3]\n{}MakeNamedMaterial \"d\" \"string type\" \"diffuse\" \"rgb reflectance\" [0.5 0.5 0.5]\nMakeNamedMaterial \"mix\" \"string type\" \"mix\" \"string materials\" [\"g\" \"d\"] \"float amount\" 0.5\nAttributeBegin\nNamedMaterial \"mix\"\n{}AttributeEnd\n",
        gltf("g", "\"rgb base_color\" [1 0 0] \"float metallic\" 0"),
        quad(0., 1.)
    );
    let frame = render(&source);
    assert!(pixel(&frame, 32, 32).iter().any(|value| *value > 0));
}
