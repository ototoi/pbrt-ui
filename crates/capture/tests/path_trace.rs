//! Path-traced captures through the resident server.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

const CAPTURE: &str = env!("CARGO_BIN_EXE_pbrt-ui-capture");
const SCENE: &str = r#"WorldBegin
LightSource "infinite" "rgb L" [1 1 1]
Material "diffuse" "rgb reflectance" [0.8 0.2 0.2]
Shape "sphere"
"#;

fn spec(root: &Path, mode: &str) -> Value {
    let scene = root.join("scene.pbrt");
    std::fs::write(&scene, SCENE).unwrap();
    let preview = scene_parse::parse_scene(&scene, Default::default()).unwrap();
    let package = root.join("geometry");
    if !package.exists() {
        scene_parse::write_preview(&preview, &package, true).unwrap();
    }
    json!({
        "geometry_path": package.join("geometry.json"),
        "camera": {
            "eye": [0., 0., 5.], "target": [0., 0., 0.], "up": [0., 1., 0.],
            "projection": "perspective", "fov_y_degrees": 45., "near": 0.1, "far": 100.
        },
        "size": [64, 64], "mode": mode,
        "frame_key": {
            "scene_id": "00000000-0000-0000-0000-000000000001",
            "scene_revision": "1", "view_revision": "1"
        }
    })
}

#[test]
#[ignore = "needs a GPU with ray query"]
fn the_server_switches_between_raster_and_path_tracing() {
    let temp = tempfile::tempdir().unwrap();
    let mut server = Command::new(CAPTURE)
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut requests = server.stdin.take().unwrap();
    let mut replies = BufReader::new(server.stdout.take().unwrap()).lines();
    replies.next();
    let mut draw = |name: &str, mode: &str, samples: Option<u32>| {
        let output = temp.path().join(name);
        let mut spec = spec(temp.path(), mode);
        if let Some(samples) = samples {
            spec["samples"] = json!(samples);
            spec["denoise"] = json!(name.starts_with("clean"));
        }
        let mut request = json!({"geometry_key": "one", "spec": spec, "output": output});
        if name.starts_with("clean_long") {
            request["progress"] = json!(temp.path().join("so-far-"));
        }
        writeln!(requests, "{request}").unwrap();
        let mut reply: Value;
        let mut before = 0;
        loop {
            reply = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
            let Some(progress) = reply.get("progress") else {
                break;
            };
            let done = progress["done"].as_u64().unwrap();
            assert!(before < done && done < samples.unwrap().into(), "{reply}");
            assert_eq!(progress["total"], samples.unwrap());
            let image = image::open(progress["image"].as_str().unwrap()).unwrap();
            assert_eq!(image.to_rgba8().dimensions(), (64, 64));
            before = done;
        }
        assert_eq!(before > 0, request.get("progress").is_some(), "{reply}");
        assert_eq!(reply["ok"], true, "{reply}");
        let image = image::open(&output).unwrap().to_rgba8().into_raw();
        let picks = std::fs::read(output.with_extension("pick")).unwrap();
        (image, picks, reply)
    };
    let (_, solid, _) = draw("solid.png", "solid", None);
    let (one, traced, reply) = draw("one.png", "path_trace", Some(1));
    assert_eq!(reply["trace_notes"], json!([]), "{reply}");
    let differing = solid.iter().zip(&traced).filter(|(a, b)| a != b).count();
    assert!(differing < 64, "{differing} of {} pick bytes", solid.len());
    // The samples of the capture before must not count.
    let (many, _, _) = draw("many.png", "path_trace", Some(16));
    let (again, _, _) = draw("again.png", "path_trace", Some(1));
    assert_ne!(one, many);
    assert_eq!(one, again);
    // sRGB of the sphere's middle: 0.8 and 0.2 under a white sky of 1.
    let middle = &many[(32 * 64 + 32) * 4..][..3];
    assert!(middle[0] > 200 && middle[1] < 150, "{middle:?}");
    let (clean, _, _) = draw("clean.png", "path_trace", Some(1));
    let (default, _, _) = draw("default.png", "path_trace", None);
    let off = |image: &[u8]| -> u64 {
        let pairs = image.iter().zip(&default);
        pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum()
    };
    assert!(2 * off(&clean) < off(&one), "{} {}", off(&clean), off(&one));
    // Pictures on the way do not change the last one.
    let (reported, _, _) = draw("clean_long.png", "path_trace", Some(6000));
    let (silent, _, _) = draw("clean_quiet.png", "path_trace", Some(6000));
    assert!(reported == silent);
    draw("lit.png", "lit", None);
    drop(requests);
    assert!(server.wait().unwrap().success());
}

#[test]
fn a_single_run_refuses_to_path_trace() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("spec.json");
    std::fs::write(&path, spec(temp.path(), "path_trace").to_string()).unwrap();
    let output = temp.path().join("image.png");
    let run = Command::new(CAPTURE)
        .arg("--spec")
        .arg(&path)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!run.status.success() && !output.exists());
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(error.contains("--server"), "{error}");
}
