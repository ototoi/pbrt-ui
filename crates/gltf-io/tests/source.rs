mod support;
use gltf_io::test_source;
use project::ImportDiagnostic;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, path::Path};

fn temp_dir() -> std::path::PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "gltf-source-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn load(
    path: &Path,
) -> (
    test_source::Buffers,
    test_source::Images,
    Vec<ImportDiagnostic>,
) {
    let gltf = gltf::Gltf::open(path).unwrap();
    let mut warn = vec![];
    let (buffers, images) =
        test_source::load(&gltf.document, gltf.blob, path.parent().unwrap(), &mut warn).unwrap();
    (buffers, images, warn)
}

#[test]
fn reads_glb_data_uri_and_external_buffers() {
    let dir = temp_dir();
    fs::create_dir_all(&dir).unwrap();
    let f = support::Fixture::new();
    for path in [f.gltf(&dir), f.glb(&dir), f.gltf_with_external(&dir)] {
        assert_eq!(load(&path).0.0[&0][..4], f.bytes);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn refuses_buffers_outside_the_source_folder() {
    let dir = temp_dir();
    fs::create_dir_all(&dir).unwrap();
    let f = support::Fixture::new();
    for uri in [
        "../outside.bin",
        "/etc/passwd",
        "http://example.invalid/a.bin",
    ] {
        let p = dir.join("bad.gltf");
        fs::write(
            &p,
            format!(
                r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":4,"uri":"{uri}"}}]}}"#
            ),
        )
        .unwrap();
        let g = gltf::Gltf::open(&p).unwrap();
        assert!(test_source::load(&g.document, g.blob, &dir, &mut vec![]).is_err());
    }
    let _ = f;
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn decodes_percent_escapes_in_relative_uris() {
    let dir = temp_dir();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("my tex.bin"), [4, 3, 2, 1]).unwrap();
    let p = dir.join("x.gltf");
    fs::write(
        &p,
        r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4,"uri":"my%20tex.bin"}]}"#,
    )
    .unwrap();
    assert_eq!(load(&p).0.0[&0], [4, 3, 2, 1]);
    fs::remove_dir_all(dir).unwrap();
}
