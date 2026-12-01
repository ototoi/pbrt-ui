use scene_view::{LitDebug, PreviewMode, PreviewRenderer, ViewerCamera};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use tempfile::TempDir;

static GPU: Mutex<()> = Mutex::new(());
const EDITIONS: BTreeMap<u64, u64> = BTreeMap::new();

fn parse(dir: &Path, text: &str) -> scene_parse::PreviewGeometry {
    let path = dir.join("scene.pbrt");
    std::fs::write(&path, text).unwrap();
    scene_parse::parse_scene(&path, scene_parse::ParseOptions::default()).unwrap()
}

fn scene(dir: &Path, channel: &str) -> scene_parse::PreviewGeometry {
    let image = image::RgbaImage::from_pixel(1, 1, image::Rgba([26, 51, 77, 102]));
    image.save(dir.join("rgba.png")).unwrap();
    parse(
        dir,
        &format!(
            "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [40]\nWorldBegin\n\
             Texture \"channel\" \"spectrum\" \"imagemap\" \"string filename\" \"rgba.png\" \"string channel\" \"{channel}\"\n\
             Material \"diffuse\" \"texture reflectance\" \"channel\"\n\
             Shape \"trianglemesh\" \"point3 P\" [-1 -1 0 1 -1 0 1 1 0 -1 1 0] \"texcoord2 uv\" [0 0 1 0 1 1 0 1] \"integer indices\" [0 1 2 0 2 3]\n"
        ),
    )
}

#[test]
#[ignore = "requires a Vulkan GPU"]
fn texture_vm_channel_broadcasts_one_channel() {
    let _guard = GPU.lock().unwrap_or_else(|error| error.into_inner());
    for (channel, expected) in [("r", 26), ("g", 51), ("b", 77), ("a", 170)] {
        let dir = TempDir::new().unwrap();
        let geometry = scene(dir.path(), channel);
        let mut renderer = PreviewRenderer::new().unwrap();
        renderer
            .update_scene(&geometry.manifest, &geometry.blobs, &EDITIONS)
            .unwrap();
        let capture = renderer
            .render_with_options(
                ViewerCamera::from_manifest(&geometry.manifest, 1.),
                64,
                64,
                PreviewMode::Lit,
                geometry
                    .manifest
                    .supported_times
                    .first()
                    .copied()
                    .unwrap_or(0.),
                LitDebug::Albedo,
            )
            .unwrap();
        let pixel = &capture.rgba[((32 * 64 + 32) * 4) as usize..][..3];
        assert!(
            pixel.iter().all(|value| value.abs_diff(expected) <= 1),
            "{channel} channel should broadcast {expected}, got {pixel:?}; notes: {:?}",
            renderer.lit_notes()
        );
    }
}
