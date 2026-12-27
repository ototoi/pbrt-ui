//! A light keyed off reaches the preview collapsed to a point: Lit drops it
//! and brings it back, whatever its kind.
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};

const OFF: [f64; 16] = [
    0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 1.,
];

#[test]
#[ignore = "requires a GPU adapter"]
fn keyed_off_lights_leave_the_lit_view_dark_until_they_return() {
    let directory = tempfile::tempdir().unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 200, 200]))
        .save(directory.path().join("sky.png"))
        .unwrap();
    let mut renderer = PreviewRenderer::new().unwrap();
    for light in [
        "\"infinite\" \"rgb L\" [1 1 1]",
        "\"infinite\" \"string filename\" \"sky.png\"",
        "\"distant\" \"point3 from\" [0 0 5] \"rgb L\" [3 3 3]",
        "\"point\" \"point3 from\" [0 0 5] \"rgb I\" [50 50 50]",
    ] {
        let path = directory.path().join("scene.pbrt");
        std::fs::write(
            &path,
            format!("LookAt 0 0 5  0 0 0  0 1 0\nCamera \"perspective\" \"float fov\" 40\nWorldBegin\nLightSource {light}\nShape \"sphere\"\n"),
        )
        .unwrap();
        let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
        let camera = ViewerCamera::from_manifest(&scene.manifest, 1.);
        let on = scene.manifest.lights.clone();
        let mut off = on.clone();
        off[0].world_from_light = OFF;
        let mut render = |renderer: &mut PreviewRenderer| {
            let frame = renderer
                .render(camera, 33, 33, PreviewMode::Lit, 0.)
                .unwrap();
            // The background's corner and the middle of the sphere.
            [0, 16 * 33 + 16].map(|pixel| frame.rgba[pixel * 4])
        };
        renderer
            .upload_scene(&scene.manifest, &scene.blobs)
            .unwrap();
        let lit = render(&mut renderer);
        assert!(lit[1] > 60, "{light}: {lit:?}");
        renderer
            .update_placements(&scene.manifest.draws, Some(&off))
            .unwrap();
        assert_eq!(render(&mut renderer), [0, 0], "{light}: keyed off");
        renderer
            .update_placements(&scene.manifest.draws, Some(&on))
            .unwrap();
        assert_eq!(render(&mut renderer), lit, "{light}: keyed on again");
        let mut manifest = scene.manifest.clone();
        manifest.lights = off;
        renderer.upload_scene(&manifest, &scene.blobs).unwrap();
        assert_eq!(render(&mut renderer), [0, 0], "{light}: off from the start");
    }
}
