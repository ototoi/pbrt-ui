//! A scene with too many triangles draws small and off-screen meshes reduced,
//! and still looks the same.
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};
use std::fmt::Write;

const SIZE: usize = 129;

/// A near and a far wavy sheet, plus `behind` copies in back of the camera.
fn render(behind: usize) -> Vec<bool> {
    let n = 100;
    let (mut points, mut indices) = (String::new(), String::new());
    for y in 0..=n {
        for x in 0..=n {
            let (u, v) = (x as f64 / 50. - 1., y as f64 / 50. - 1.);
            write!(points, "{u} {v} {} ", (u * 9.).sin() * 0.1).unwrap();
            if x < n && y < n {
                let a = y * (n + 1) + x;
                let (b, c, d) = (a + 1, a + n + 2, a + n + 1);
                write!(indices, "{a} {b} {c} {a} {c} {d} ").unwrap();
            }
        }
    }
    let mut scene = format!(
        "LookAt 0 0 10  0 0 0  0 1 0\nCamera \"perspective\" \"float fov\" 40\nWorldBegin\n\
         ObjectBegin \"sheet\"\nShape \"trianglemesh\" \"point3 P\" [{points}] \
         \"integer indices\" [{indices}]\nObjectEnd\n"
    );
    let mut place = |x: f64, z: f64| {
        writeln!(
            scene,
            "AttributeBegin\nTranslate {x} 0 {z}\nObjectInstance \"sheet\"\nAttributeEnd"
        )
        .unwrap()
    };
    place(-1.5, 0.);
    place(12., -50.);
    for i in 0..behind {
        place(0., 20. + i as f64);
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scene.pbrt");
    std::fs::write(&path, scene).unwrap();
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let mut camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
    (camera.near, camera.far) = (0.1, 1000.);
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .upload_scene(&scene.manifest, &scene.blobs)
        .unwrap();
    let size = SIZE as u32;
    let frame = renderer
        .render(camera, size, size, PreviewMode::Solid, 0.)
        .unwrap();
    let background = &frame.rgba[..4];
    let (pixels, _) = frame.rgba.as_chunks::<4>();
    pixels.iter().map(|pixel| pixel != background).collect()
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_heavy_scene_keeps_its_outlines() {
    // 20,000 triangles each: 2,600 copies pass the 50 million limit.
    let (light, heavy) = (render(0), render(2600));
    let half = |frame: &[bool], right: bool| {
        let covered = |(i, hit): (usize, &bool)| *hit && (i % SIZE > SIZE * 2 / 3) == right;
        frame.iter().enumerate().filter(|hit| covered(*hit)).count()
    };
    for right in [false, true] {
        let (light, heavy) = (half(&light, right), half(&heavy, right));
        assert!(light > 30, "both sheets are in view: {light}");
        assert!(
            light.abs_diff(heavy) * 8 <= light,
            "right {right}: {light} pixels became {heavy}"
        );
    }
}
