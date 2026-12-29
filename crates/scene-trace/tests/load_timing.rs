//! Manual: how long a real scene takes to load, and each sample to trace.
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
        let options = scene_parse::ParseOptions {
            normal_maps: true,
            ..Default::default()
        };
        scene_parse::parse_scene(&path, options).unwrap()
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
    let mut steps: Vec<_> = (0..16)
        .map(|_| {
            let started = Instant::now();
            renderer.step().unwrap();
            started.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    steps.sort_by(f64::total_cmp);
    println!(
        "one sample per pixel: {:.1} ms, at most {:.1} ms",
        steps[8], steps[15]
    );
    let radiance = timed("radiance", || renderer.radiance().unwrap());
    assert!(radiance.rgb.iter().all(|v| v.is_finite()));
    assert!(frame.pick_ids.iter().any(|pick| *pick != 0));
}
