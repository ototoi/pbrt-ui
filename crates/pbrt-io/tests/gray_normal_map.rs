use pbrt_io::{export_project, import_project, without_gray_normal_maps};
use std::fs;

/// pbrt stops at a normal map without R, G and B, so an export leaves a
/// grayscale one out and says so; a colour one stays.
#[test]
fn an_export_leaves_out_only_the_grayscale_normal_map() {
    let home = tempfile::tempdir().unwrap();
    image::GrayImage::from_pixel(2, 2, image::Luma([128]))
        .save(home.path().join("gray.png"))
        .unwrap();
    image::RgbImage::from_pixel(2, 2, image::Rgb([128, 128, 255]))
        .save(home.path().join("color.png"))
        .unwrap();
    let source = home.path().join("scene.pbrt");
    fs::write(
        &source,
        "WorldBegin\n\
         MakeNamedMaterial \"bad\" \"string type\" \"diffuse\" \"string normalmap\" \"gray.png\"\n\
         MakeNamedMaterial \"good\" \"string type\" \"diffuse\" \"string normalmap\" \"color.png\"\n\
         NamedMaterial \"bad\"\nShape \"sphere\"\n\
         NamedMaterial \"good\"\nShape \"sphere\"\n",
    )
    .unwrap();
    let (store, session) = import_project(
        &source,
        &home.path().join("project"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let snapshot = session.snapshot();
    let (trimmed, warnings) = without_gray_normal_maps(&snapshot, &store).unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "gray_normal_map_skipped");
    assert!(warnings[0].message.contains("\"bad\""));

    let count = |snapshot, name: &str| {
        let folder = home.path().join(name);
        export_project(snapshot, &store, &folder, None, || false).unwrap();
        fs::read_dir(&folder)
            .unwrap()
            .filter_map(|entry| fs::read_to_string(entry.unwrap().path()).ok())
            .map(|text| text.matches("normalmap").count())
            .sum::<usize>()
    };
    assert_eq!(count(&snapshot, "before"), 2);
    assert_eq!(count(&trimmed, "after"), 1);
}
