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

/// The noise of a sample times the time it takes: of two ways to sample, the
/// one with less gets a clean picture first.
#[test]
#[ignore = "manual: set SCENE_TRACE_SCENE to a .pbrt file"]
fn noise_for_the_time() {
    let path = std::env::var("SCENE_TRACE_SCENE").expect("set SCENE_TRACE_SCENE to a .pbrt file");
    let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let camera = protocol::view::manifest_camera(&scene.manifest).unwrap_or_else(|| {
        protocol::view::framing_camera(scene.manifest.bounds.as_ref(), 16. / 9.)
    });
    renderer.set_view(&camera, [960, 540]).unwrap();
    renderer.step().unwrap();
    let mut until = |samples| {
        let started = Instant::now();
        while renderer.step().unwrap().samples < samples {}
        (started.elapsed(), renderer.radiance().unwrap().rgb)
    };
    let (_, first) = until(64);
    let (time, both) = until(128);
    // As shown, so that a few bright dots do not decide.
    let shown = |v: f32| f64::from(v.clamp(0., 1.));
    let squares = first.iter().zip(&both).map(|(first, both)| {
        let second = 2. * both - first;
        (shown(*first) - shown(second)).powi(2) / 2.
    });
    let variance = 64. * squares.sum::<f64>() / first.len() as f64;
    let milliseconds = time.as_secs_f64() * 1e3 / 64.;
    println!(
        "variance {variance:.5}, {milliseconds:.2} ms, together {:.5}",
        variance * milliseconds
    );
}

/// The error of what is shown while the camera turns around its target, with
/// `step` and with `step_moving`.
#[test]
#[ignore = "manual: set SCENE_TRACE_SCENE to a .pbrt file"]
fn error_while_moving() {
    let path = std::env::var("SCENE_TRACE_SCENE").expect("set SCENE_TRACE_SCENE to a .pbrt file");
    let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
    let mut renderer = TraceRenderer::new().unwrap();
    renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
    let last = protocol::view::manifest_camera(&scene.manifest).unwrap_or_else(|| {
        protocol::view::framing_camera(scene.manifest.bounds.as_ref(), 16. / 9.)
    });
    let size = [960, 540];
    renderer.set_view(&last, size).unwrap();
    let started = Instant::now();
    while started.elapsed().as_secs() < 12 {
        renderer.step().unwrap();
    }
    let truth = renderer.radiance().unwrap().rgb;
    let shown = |v: f32| f64::from(v.clamp(0., 1.));
    for moving in [false, true, false, true] {
        let mut time = 0.;
        const FRAMES: u32 = 24;
        for frame in (0..FRAMES).rev() {
            // Half a degree per frame.
            let (sin, cos) = (f64::from(frame) * 0.5).to_radians().sin_cos();
            let mut camera = last.clone();
            let d: [f64; 3] = std::array::from_fn(|i| last.eye[i] - last.target[i]);
            let up = last.up;
            let length = up.iter().map(|v| v * v).sum::<f64>().sqrt();
            let up = up.map(|v| v / length);
            let along = (0..3).map(|i| up[i] * d[i]).sum::<f64>();
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let side = up[j] * d[k] - up[k] * d[j];
                camera.eye[i] =
                    last.target[i] + d[i] * cos + side * sin + up[i] * along * (1. - cos);
            }
            renderer.set_view(&camera, size).unwrap();
            renderer.restart();
            let started = Instant::now();
            if moving {
                renderer.step_moving().unwrap();
            } else {
                renderer.step().unwrap();
            }
            if frame < FRAMES / 2 {
                time += started.elapsed().as_secs_f64() * 2e3 / f64::from(FRAMES);
            }
        }
        let rgb = renderer.radiance().unwrap().rgb;
        let squares = rgb.iter().zip(&truth);
        let squares = squares.map(|(a, b)| (shown(*a) - shown(*b)).powi(2));
        let error = squares.sum::<f64>() / rgb.len() as f64;
        let mean = |rgb: &[f32]| rgb.iter().map(|v| shown(*v)).sum::<f64>() / rgb.len() as f64;
        println!(
            "moving {moving}: squared error {error:.5}, {time:.2} ms, together {:.4}, mean {:.4} of {:.4}",
            error * time,
            mean(&rgb),
            mean(&truth)
        );
    }
}
