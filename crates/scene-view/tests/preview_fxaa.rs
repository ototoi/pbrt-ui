//! FXAA softens Lit's stair-steps without touching picking; Solid stays raw.
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
use std::path::PathBuf;

#[test]
#[ignore = "requires a GPU adapter"]
fn fxaa_blends_lit_edges_and_keeps_pick_ids() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/lit_reference/sphere_light_floor.pbrt");
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .upload_scene(&scene.manifest, &scene.blobs)
        .unwrap();
    for mode in [PreviewMode::Solid, PreviewMode::Lit] {
        renderer.set_fxaa(false);
        let raw = renderer.render(camera, 128, 128, mode, 0.).unwrap();
        renderer.set_fxaa(true);
        let smooth = renderer.render(camera, 128, 128, mode, 0.).unwrap();
        assert_eq!(
            raw.pick_ids, smooth.pick_ids,
            "{mode:?}: picking is unchanged"
        );
        let changed = raw
            .rgba
            .chunks(4)
            .zip(smooth.rgba.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        if mode == PreviewMode::Solid {
            assert_eq!(changed, 0, "Solid is drawn without FXAA");
            continue;
        }
        // Only edge pixels change: the sphere and floor outlines (a wrong
        // edge walk blends only a tenth of them), far from all.
        assert!(
            changed > 100 && changed < 128 * 128 / 4,
            "{mode:?}: FXAA changed {changed} pixels"
        );
    }
}
