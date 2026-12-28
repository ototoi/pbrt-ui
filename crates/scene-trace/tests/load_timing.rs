//! Manual: how long a real scene takes to load and to trace once.
//!
//! `SCENE_TRACE_SCENE=/path/to/scene.pbrt cargo test --release -p scene-trace
//! --test load_timing -- --ignored --nocapture`
use scene_trace::{FrameKind, TraceRenderer};
use std::time::Instant;

fn timed<T>(label: &str, work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = work();
    println!("{label}: {:.1} ms", started.elapsed().as_secs_f64() * 1e3);
    value
}

#[test]
#[ignore = "manual: set SCENE_TRACE_SCENE to a .pbrt file"]
fn a_scene_loads_and_traces() {
    let path = std::env::var("SCENE_TRACE_SCENE").expect("set SCENE_TRACE_SCENE to a .pbrt file");
    let scene = timed("parse", || {
        scene_parse::parse_scene(&path, scene_parse::ParseOptions::default()).unwrap()
    });
    let triangles: u64 = scene
        .manifest
        .meshes
        .iter()
        .map(|m| m.indices.count / 3)
        .sum();
    println!(
        "{triangles} triangles, {} meshes, {} draws",
        scene.manifest.meshes.len(),
        scene.manifest.draws.len()
    );
    let mut renderer = timed("open", || TraceRenderer::new().unwrap());
    timed("set_scene", || {
        renderer.set_scene(&scene.manifest, &scene.blobs).unwrap()
    });
    println!("{} notes", renderer.notes().len());
    let camera = protocol::view::manifest_camera(&scene.manifest).unwrap_or_else(|| {
        protocol::view::framing_camera(scene.manifest.bounds.as_ref(), 16. / 9.)
    });
    renderer.set_view(&camera, [1920, 1080]).unwrap();
    timed("first frame, with the placements", || {
        renderer.frame(FrameKind::Normal).unwrap()
    });
    let frame = timed("second frame", || {
        renderer.frame(FrameKind::Normal).unwrap()
    });
    assert!(frame.pick_ids.iter().any(|pick| *pick != 0));
}
