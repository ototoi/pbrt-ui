//! A mesh without normals is shaded flat, as pbrt does; quadrics stay smooth
//! and face outward.
use scene_view::{PreviewMode, PreviewRenderer, ViewerCamera};

/// The Normal mode colour at the middle of a 65-pixel image and next to it.
fn normals(world: &str, camera_mirror: bool) -> [[u8; 3]; 2] {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scene.pbrt");
    std::fs::write(
        &path,
        format!("LookAt 3 2 4  0 0 0  0 1 0\nCamera \"perspective\" \"float fov\" 30\nWorldBegin\n{world}\n"),
    )
    .unwrap();
    let scene = scene_parse::parse_scene(path, scene_parse::ParseOptions::default()).unwrap();
    let mut camera = ViewerCamera::from_manifest(&scene.manifest, 1.0);
    camera.mirror = camera_mirror;
    let mut renderer = PreviewRenderer::new().unwrap();
    renderer
        .upload_scene(&scene.manifest, &scene.blobs)
        .unwrap();
    let frame = renderer
        .render(camera, 65, 65, PreviewMode::Normal, 0.)
        .unwrap();
    [32 * 65 + 32, 30 * 65 + 34].map(|pixel| {
        let at = pixel * 4;
        [frame.rgba[at], frame.rgba[at + 1], frame.rgba[at + 2]]
    })
}

/// A wall through the origin facing +Z, sharing its corners with a floor.
const CORNER: &str = "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0  -1 -1 2  1 -1 2] \"integer indices\" [0 1 2 0 2 3  0 4 5 0 5 1]";
/// `normal * 0.5 + 0.5` for +Z and −Z, sRGB encoded.
const PLUS_Z: [u8; 3] = [188, 188, 255];
const MINUS_Z: [u8; 3] = [188, 188, 0];

fn assert_near(actual: [[u8; 3]; 2], expected: [u8; 3], what: &str) {
    for pixel in actual {
        assert!(
            pixel.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
            "{what}: {pixel:?}, not {expected:?}"
        );
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn meshes_without_normals_are_flat_and_keep_their_side() {
    assert_near(normals(CORNER, false), PLUS_Z, "plain");
    assert_near(normals(CORNER, true), PLUS_Z, "mirrored view");
    // Declared normals are interpolated instead.
    let declared = CORNER.replace(
        "\"integer indices\"",
        "\"normal3 N\" [0 0 1 0 0 1 0 0 1 0 0 1 0 1 0 0 1 0] \"integer indices\"",
    );
    assert_ne!(normals(&declared, false)[0], PLUS_Z);
    let reversed = format!("ReverseOrientation\n{CORNER}");
    assert_near(normals(&reversed, false), MINUS_Z, "reversed");
}

/// Flat and smooth agree on the side of every placement: compare with the
/// same wall alone, whose own normals point along +Z.
#[test]
#[ignore = "requires a GPU adapter"]
fn flat_normals_follow_mirrored_placements_like_smooth_ones() {
    let wall = |normals: &str| {
        format!(
            "Shape \"trianglemesh\" \"point3 P\" [-1 -1 0  1 -1 0  1 1 0  -1 1 0] {normals} \"integer indices\" [0 1 2 0 2 3]"
        )
    };
    let smooth = wall("\"normal3 N\" [0 0 1 0 0 1 0 0 1 0 0 1]");
    for placement in [
        "",
        "Scale -1 1 1\n",
        "Scale 1 1 -1\n",
        "ReverseOrientation\nScale -1 1 1\n",
    ] {
        for mirror in [false, true] {
            let expected = normals(&format!("{placement}{smooth}"), mirror)[0];
            let flat = normals(&format!("{placement}{}", wall("")), mirror);
            assert_near(flat, expected, &format!("{placement:?} mirror {mirror}"));
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cylinders_and_cones_face_outward() {
    for shape in [
        "Shape \"cylinder\" \"float radius\" 0.5",
        "Translate 0 0 -0.5\nShape \"cone\" \"float radius\" 1 \"float height\" 2",
    ] {
        for [x, _, z] in normals(shape, false) {
            // The camera looks from +X +Y +Z, so what it sees faces +X.
            assert!(x > 188, "{shape}: {x} {z}");
        }
    }
}
