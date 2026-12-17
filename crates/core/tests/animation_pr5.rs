//! Unix-only: the renderer and converter are shell/Python fakes.
#![cfg(unix)]
use core::{CoreHandle, CoreHost};
use project::math::Mat4;
use project::*;
use protocol::commands::Limits;
use protocol::{Method, Request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn request(method: Method, params: Value) -> Request {
    Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("r{id}")
        },
        method,
        params,
    }
}

fn call(core: &CoreHandle, method: Method, params: Value) -> Value {
    let response = core.request(request(method, params));
    if let Some(error) = response.error {
        panic!("{error:?}");
    }
    response.result.unwrap()
}

fn wait(core: &CoreHandle, job: &Value) -> Value {
    let id = job["job_id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let value = call(core, Method::JobGet, json!({"job_id":id}));
        if ["succeeded", "failed", "cancelled"].contains(&value["state"].as_str().unwrap()) {
            return value;
        }
        assert!(Instant::now() < deadline, "job did not terminate: {value}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_calls(renderer: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let calls = std::fs::read_to_string(sidecar(renderer, "calls"))
            .unwrap_or_default()
            .lines()
            .count();
        if calls >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "renderer calls: {calls} < {count}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn sidecar(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(extension)
}

fn calls(renderer: &Path) -> usize {
    std::fs::read_to_string(sidecar(renderer, "calls"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn find_named(root: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_named(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|candidate| candidate == name) {
            return Some(path);
        }
    }
    None
}

fn concat_translations(text: &str) -> Vec<f64> {
    text.lines()
        .filter(|line| line.starts_with("ConcatTransform ["))
        .filter_map(|line| {
            let values = line
                .split_whitespace()
                .filter_map(|token| token.parse::<f64>().ok())
                .collect::<Vec<_>>();
            values.get(12).copied()
        })
        .collect()
}

fn key(time_seconds: f64, value: Vec<f64>) -> AnimationKey {
    AnimationKey {
        time_seconds,
        value,
        in_tangent: None,
        out_tangent: None,
    }
}

fn asset(id: AssetId, location: &str, media_type: &str, bytes: &[u8]) -> Asset {
    Asset {
        id,
        location: location.into(),
        media_type: media_type.into(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
        size: bytes.len() as u64,
        origin: None,
        references: Vec::new(),
    }
}

fn fake_renderer(directory: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let renderer = directory.join("renderer.py");
    std::fs::write(
        &renderer,
        r#"#!/usr/bin/python3
from pathlib import Path
import sys, time
program = Path(__file__)
args = sys.argv[1:]
outfile = Path(args[args.index('--outfile') + 1])
calls = program.with_suffix('.calls')
with calls.open('a') as handle:
    handle.write(str(outfile) + '\n')
block_on = program.with_suffix('.block_on')
if block_on.exists():
    target = int(block_on.read_text().strip() or '-1')
    count = len(calls.read_text().splitlines())
    if count - 1 == target:
        block_on.unlink()
        release = program.with_suffix('.release')
        deadline = time.monotonic() + 30
        while not release.exists():
            if time.monotonic() > deadline:
                raise RuntimeError('test did not release renderer')
            time.sleep(0.01)
outfile.write_bytes(bytes([0x76, 0x2f, 0x31, 0x01]) + b'\0' * 64)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&renderer, std::fs::Permissions::from_mode(0o755)).unwrap();
    renderer
}

fn fake_capture(directory: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let capture = directory.join("capture.py");
    std::fs::write(
        &capture,
        r#"#!/usr/bin/python3
from pathlib import Path
import sys
program = Path(__file__)
args = sys.argv[1:]
outfile = Path(args[args.index('--convert') + 2])
with program.with_suffix('.calls').open('a') as handle:
    handle.write(str(outfile) + '\n')
outfile.write_bytes(b'\x89PNG\r\n\x1a\n' + b'\0' * 16)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture
}

struct Fixture {
    _temp: tempfile::TempDir,
    _host: CoreHost,
    core: CoreHandle,
    project: Value,
    timeline: AssetId,
    shape: Value,
    renderer: PathBuf,
    capture: Option<PathBuf>,
}

fn fixture(with_capture: bool) -> Fixture {
    fixture_with_renderer(with_capture, None)
}

fn fixture_with_renderer(with_capture: bool, renderer: Option<PathBuf>) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let renderer = renderer.unwrap_or_else(|| fake_renderer(temp.path()));
    let capture = with_capture.then(|| fake_capture(temp.path()));
    let mut document = ProjectDocument::new("Sequence job");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();

    let placement = Node::new(
        "Placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([1.0, 0.0, 0.0])),
        },
    );
    let mut shape = Node::new(
        "Animated sphere",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "Actor".into(),
    });
    let shape_id = shape.id;
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(placement.id);
    children.push(shape_id);
    scene.nodes.insert(placement.id, placement);
    scene.nodes.insert(shape.id, shape);

    let camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [45.0])],
            pose: Some(CameraPose {
                start: Mat4::identity().0,
                end: Mat4::identity().0,
            }),
        },
    );
    let camera_id = camera.id;
    scene.options.push(camera_id);
    scene.render_camera = Some(camera_id);
    scene.nodes.insert(camera_id, camera);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    document.folders.insert("Animation".into());

    let clip_id = AssetId::new();
    let clip = AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 3.0,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
            property: AnimationProperty::Translation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: vec![key(0.0, vec![0.0, 0.0, 0.0]), key(3.0, vec![3.0, 0.0, 0.0])],
        }],
    };
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    document.assets.insert(
        clip_id,
        asset(
            clip_id,
            "Animation/Actor.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes,
        ),
    );
    let timeline = AnimationTimeline {
        format: 1,
        fps: 1,
        duration_seconds: 3.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Actor".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 3.0,
                hold: false,
            }],
        }],
    };
    let timeline_bytes = serde_json::to_vec(&timeline).unwrap();
    let timeline_id = AssetId::new();
    let mut timeline_asset = asset(
        timeline_id,
        "Animation/Shot.timeline",
        TIMELINE_MEDIA_TYPE,
        &timeline_bytes,
    );
    timeline_asset.references = vec![clip_id];
    document.assets.insert(timeline_id, timeline_asset);
    document.validate().unwrap();

    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create_v4(
        &project_path,
        session.document().id,
        "Sequence job",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == clip_id {
            &clip_bytes
        } else {
            &timeline_bytes
        };
        store
            .import_asset(asset, Cursor::new(bytes.clone()), || false)
            .unwrap();
    }
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    drop(store);

    let host = CoreHost::start_with_services(
        Limits::default(),
        Some(core::services::ServiceConfig {
            gui: false,
            capture: capture.clone(),
            renderer: Some(renderer.clone()),
            directory: std::sync::Arc::new(project::jobs_tempdir_in(temp.path()).unwrap()),
            geometry_cache: Default::default(),
            capture_daemon: Default::default(),
            project_directories: Default::default(),
        }),
    );
    let core = host.handle();
    let state = call(&core, Method::ProjectGetState, json!({}));
    let job = call(
        &core,
        Method::ProjectOpen,
        json!({"path":project_path,"expected_current":state["context"]}),
    );
    assert_eq!(wait(&core, &job)["state"], "succeeded");
    let project = call(&core, Method::ProjectGetState, json!({}))["context"]["project"].clone();
    Fixture {
        _temp: temp,
        _host: host,
        core,
        project,
        timeline: timeline_id,
        shape: serde_json::to_value(shape_id).unwrap(),
        renderer,
        capture,
    }
}

fn sequence_request(
    fixture: &Fixture,
    output: &Path,
    format: &str,
    frames: Option<(u64, u64)>,
) -> protocol::Response {
    let state = call(&fixture.core, Method::AppGetState, json!({}));
    let mut params = json!({
        "project": fixture.project,
        "timeline": fixture.timeline,
        "output_dir": output,
        "format": format,
        "expected_settings_revision": state["settings_revision"],
    });
    if let Some((start, end)) = frames {
        params["start_frame"] = json!(start);
        params["end_frame"] = json!(end);
    }
    fixture
        .core
        .request(request(Method::AnimationRenderSequence, params))
}

fn start_sequence(
    fixture: &Fixture,
    output: &Path,
    format: &str,
    frames: Option<(u64, u64)>,
) -> Value {
    let response = sequence_request(fixture, output, format, frames);
    if let Some(error) = response.error {
        panic!("{error:?}");
    }
    response.result.unwrap()
}

fn manifest(output: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(output.join("pbrt-ui-sequence.json")).unwrap()).unwrap()
}

#[test]
fn renders_three_frames_and_a_complete_manifest() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(started["frames"], 3);
    assert_eq!(started["motion_blur"], true);
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "render_sequence");
    assert_eq!(job["done"], 3);
    assert_eq!(job["total"], 3);
    assert_eq!(calls(&fixture.renderer), 3);
    for index in 0..3 {
        assert!(output.join(format!("frame_{index:06}.exr")).is_file());
    }
    let manifest = manifest(&output);
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["image_format"], "exr");
    assert_eq!(manifest["frames"].as_object().unwrap().len(), 3);
    for entry in manifest["frames"].as_object().unwrap().values() {
        assert_eq!(entry["state"], "complete");
    }
}

#[test]
fn cancel_then_resume_renders_only_the_remaining_frames() {
    let fixture = fixture(false);
    std::fs::write(sidecar(&fixture.renderer, "block_on"), "1").unwrap();
    let output = fixture._temp.path().join("frames");
    let first = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    wait_calls(&fixture.renderer, 2);
    call(
        &fixture.core,
        Method::JobCancel,
        json!({"job_id":first["job_id"]}),
    );
    let cancelled = wait(&fixture.core, &first);
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert_eq!(calls(&fixture.renderer), 2);
    assert!(
        find_named(fixture._temp.path(), "frame_000001.pbrt").is_some(),
        "the in-flight frame was written"
    );
    assert!(
        find_named(fixture._temp.path(), "frame_000002.pbrt").is_none(),
        "later frames are not written before their turn"
    );

    let resumed = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    let done = wait(&fixture.core, &resumed);
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(calls(&fixture.renderer), 4, "only two more frames render");
    for index in 0..3 {
        assert!(output.join(format!("frame_{index:06}.exr")).is_file());
    }
    assert!(
        manifest(&output)["frames"]
            .as_object()
            .unwrap()
            .values()
            .all(|entry| entry["state"] == "complete")
    );
}

#[test]
fn pending_resume_handles_completed_file_temp_file_and_missing_files() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(wait(&fixture.core, &started)["state"], "succeeded");
    assert_eq!(calls(&fixture.renderer), 3);

    let mut manifest_value = manifest(&output);
    let frames = manifest_value["frames"].as_object_mut().unwrap();
    let first = frames.get_mut("0").unwrap();
    first["state"] = json!("pending");
    first.as_object_mut().unwrap().remove("temp");
    let second = frames.get_mut("1").unwrap();
    let second_file = output.join(second["file"].as_str().unwrap());
    let second_temp = output.join(".frame_000001-resume.exr");
    std::fs::rename(&second_file, &second_temp).unwrap();
    second["state"] = json!("pending");
    second["temp"] = json!(".frame_000001-resume.exr");
    let third = frames.get_mut("2").unwrap();
    let third_file = output.join(third["file"].as_str().unwrap());
    std::fs::remove_file(third_file).unwrap();
    third["state"] = json!("pending");
    third.as_object_mut().unwrap().remove("temp");
    std::fs::write(
        output.join("pbrt-ui-sequence.json"),
        serde_json::to_vec_pretty(&manifest_value).unwrap(),
    )
    .unwrap();

    let resumed = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    let done = wait(&fixture.core, &resumed);
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        calls(&fixture.renderer),
        4,
        "only the missing frame renders"
    );
    let manifest = manifest(&output);
    for index in 0..3 {
        assert!(output.join(format!("frame_{index:06}.exr")).is_file());
        assert_eq!(manifest["frames"][index.to_string()]["state"], "complete");
    }
}

#[test]
fn sequence_samples_override_is_validated_and_recorded() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    let state = call(&fixture.core, Method::AppGetState, json!({}));
    let response = fixture.core.request(request(
        Method::AnimationRenderSequence,
        json!({
            "project": fixture.project,
            "timeline": fixture.timeline,
            "output_dir": output,
            "format": "exr",
            "start_frame": 0,
            "end_frame": 3,
            "samples_per_pixel": 5,
            "expected_settings_revision": state["settings_revision"],
        }),
    ));
    if let Some(error) = response.error {
        panic!("{error:?}");
    }
    let started = response.result.unwrap();
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(manifest(&output)["settings"]["samples_per_pixel"], 5);

    for bad in [0, 1_048_577] {
        let state = call(&fixture.core, Method::AppGetState, json!({}));
        let response = fixture.core.request(request(
            Method::AnimationRenderSequence,
            json!({
                "project": fixture.project,
                "timeline": fixture.timeline,
                "output_dir": fixture._temp.path().join(format!("bad-{bad}")),
                "format": "exr",
                "samples_per_pixel": bad,
                "expected_settings_revision": state["settings_revision"],
            }),
        ));
        let error = response.error.unwrap();
        assert_eq!(
            error.details.unwrap()["reason"],
            "invalid_samples_per_pixel"
        );
    }
}

#[test]
fn running_sequence_reports_progress_and_the_last_finished_frame_file() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    // Block the second frame so the first frame's published status can be
    // inspected while the job is still running.
    std::fs::write(sidecar(&fixture.renderer, "block_on"), "1").unwrap();
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    let id = started["job_id"].as_str().unwrap().to_owned();
    wait_calls(&fixture.renderer, 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    let job = loop {
        let job = call(&fixture.core, Method::JobGet, json!({"job_id": id}));
        if job["done"] == 1 {
            break job;
        }
        assert!(Instant::now() < deadline, "{job}");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(job["total"], 3);
    assert_eq!(
        job["last_frame_file"],
        output
            .join("frame_000000.exr")
            .to_string_lossy()
            .into_owned()
    );
    let events = call(
        &fixture.core,
        Method::EventsRead,
        json!({"after":"0","limit":1000}),
    );
    assert!(events["events"].as_array().unwrap().iter().any(|event| {
        event["kind"] == "job.changed"
            && event["job_id"] == id.as_str()
            && event["payload"]["last_frame_file"] == job["last_frame_file"]
    }));

    std::fs::write(sidecar(&fixture.renderer, "release"), "").unwrap();
    let done = wait(&fixture.core, &started);
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["done"], 3);
    assert_eq!(done["total"], 3);
    assert_eq!(
        done["last_frame_file"],
        output
            .join("frame_000002.exr")
            .to_string_lossy()
            .into_owned()
    );
}

#[test]
fn refuses_changed_input_nonempty_output_and_live_lock() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(wait(&fixture.core, &started)["state"], "succeeded");

    let settings = call(&fixture.core, Method::RenderGetSettings, json!({}));
    call(
        &fixture.core,
        Method::RenderSetSettings,
        json!({"settings":{"samples_per_pixel":7,"threads":null,"max_depth":null},
               "expected_settings_revision":settings["settings_revision"]}),
    );
    let changed = sequence_request(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(
        changed.error.unwrap().details.unwrap()["reason"],
        "sequence_input_changed"
    );

    let nonempty = fixture._temp.path().join("nonempty");
    std::fs::create_dir_all(&nonempty).unwrap();
    std::fs::write(nonempty.join("frame_000000.exr"), b"image").unwrap();
    let error = sequence_request(&fixture, &nonempty, "exr", Some((0, 3)))
        .error
        .unwrap();
    assert_eq!(error.details.unwrap()["reason"], "output_not_empty");

    let locked = fixture._temp.path().join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    // Another owner holds the OS lock on the lock file.
    let holder = std::fs::File::create(locked.join(".pbrt-ui-sequence.lock")).unwrap();
    holder.lock().unwrap();
    let error = sequence_request(&fixture, &locked, "exr", Some((0, 3)))
        .error
        .unwrap();
    assert_eq!(error.details.unwrap()["reason"], "output_busy");
}

#[test]
fn png_sequence_converts_and_publishes_png_frames() {
    let fixture = fixture(true);
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "png", Some((0, 3)));
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(calls(&fixture.renderer), 3);
    assert_eq!(
        std::fs::read_to_string(sidecar(fixture.capture.as_ref().unwrap(), "calls"))
            .unwrap()
            .lines()
            .count(),
        3
    );
    for index in 0..3 {
        assert!(output.join(format!("frame_{index:06}.png")).is_file());
        assert!(!output.join(format!("frame_{index:06}.exr")).exists());
    }
    let manifest = manifest(&output);
    assert_eq!(manifest["image_format"], "png");
    assert!(
        manifest["frames"]
            .as_object()
            .unwrap()
            .values()
            .all(|entry| entry["file"].as_str().unwrap().ends_with(".png"))
    );
}
#[test]
fn refuses_missing_camera_png_converter_and_invalid_ranges() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");

    let png = sequence_request(&fixture, &output, "png", Some((0, 1)))
        .error
        .unwrap();
    assert_eq!(png.details.unwrap()["reason"], "png_unavailable");

    for range in [(3, 3), (0, 99)] {
        let error = sequence_request(&fixture, &output, "exr", Some(range))
            .error
            .unwrap();
        assert_eq!(
            error.details.unwrap()["reason"],
            "invalid_frame_range",
            "{range:?}"
        );
    }

    let state = call(&fixture.core, Method::ProjectGetState, json!({}));
    let scene = state["active_scene"].clone();
    let applied = call(
        &fixture.core,
        Method::ProjectApply,
        json!({"project":state["context"]["project"],"edits":[{
            "kind":"set_render_camera","scene":scene,"camera":Value::Null
        }]}),
    );
    let app_state = call(&fixture.core, Method::AppGetState, json!({}));
    let mut params = json!({
        "project": applied["project"],
        "timeline": fixture.timeline,
        "output_dir": output,
        "format": "exr",
        "start_frame": 0,
        "end_frame": 1,
        "expected_settings_revision": app_state["settings_revision"],
    });
    params["scene"] = scene;
    let error = fixture
        .core
        .request(request(Method::AnimationRenderSequence, params))
        .error
        .unwrap();
    assert_eq!(error.details.unwrap()["reason"], "no_render_camera");
}

#[test]
fn gpu_renders_keep_motion_blur_and_refuse_a_second_render() {
    let fixture = fixture(false);
    let settings = call(&fixture.core, Method::RenderGetSettings, json!({}));
    call(
        &fixture.core,
        Method::RenderSetSettings,
        json!({"settings":{"samples_per_pixel":null,"threads":null,"gpu":true,"max_depth":null},
               "expected_settings_revision":settings["settings_revision"]}),
    );
    let output = fixture._temp.path().join("frames");
    std::fs::write(sidecar(&fixture.renderer, "block_on"), "0").unwrap();
    let first = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(first["motion_blur"], true);
    wait_calls(&fixture.renderer, 1);
    let other = fixture._temp.path().join("other");
    let busy = sequence_request(&fixture, &other, "exr", Some((0, 3)))
        .error
        .unwrap();
    assert_eq!(busy.code, protocol::ErrorCode::Busy);
    call(
        &fixture.core,
        Method::JobCancel,
        json!({"job_id":first["job_id"]}),
    );
    assert_eq!(wait(&fixture.core, &first)["state"], "cancelled");
}

#[test]
fn last_frame_exposure_uses_the_left_limit_at_the_timeline_end() {
    let fixture = fixture(false);
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    let last = find_named(fixture._temp.path(), "frame_000002.pbrt")
        .expect("last frame scene was written");
    let text = std::fs::read_to_string(last).unwrap();
    let translations = concat_translations(&text);
    assert_eq!(translations.len(), 2, "{text}");
    assert!((translations[0] - 2.0).abs() < 1e-9, "{text}");
    assert!(
        (translations[1] - 3.0).abs() < 1e-9,
        "the end sample must use the left-hand pose, not the base pose: {text}"
    );
}

#[test]
#[ignore = "requires pbrt-r4 (PBRT_R4 or ../pbrt-r4/target/release/pbrt-r4)"]
fn real_pbrt_r4_renders_a_cpu_sequence() {
    let renderer = std::env::var_os("PBRT_R4")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../pbrt-r4/target/release/pbrt-r4")
        });
    if !renderer.is_file() {
        eprintln!("skipped: no pbrt-r4 binary");
        return;
    }
    let fixture = fixture_with_renderer(false, Some(renderer));
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(started["motion_blur"], true);
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    for index in 0..3 {
        let path = output.join(format!("frame_{index:06}.exr"));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], &[0x76, 0x2f, 0x31, 0x01], "{path:?}");
        assert!(bytes.len() > 100, "real EXR payload: {path:?}");
    }
    let manifest = manifest(&output);
    assert!(
        manifest["frames"]
            .as_object()
            .unwrap()
            .values()
            .all(|entry| entry["state"] == "complete")
    );
}

#[test]
#[ignore = "requires pbrt-r4 with a GPU backend"]
fn real_pbrt_r4_gpu_sequence_renders_motion_blur() {
    let renderer = std::env::var_os("PBRT_R4")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../pbrt-r4/target/release/pbrt-r4")
        });
    if !renderer.is_file() {
        eprintln!("skipped: no pbrt-r4 binary");
        return;
    }
    let fixture = fixture_with_renderer(false, Some(renderer));
    let settings = call(&fixture.core, Method::RenderGetSettings, json!({}));
    call(
        &fixture.core,
        Method::RenderSetSettings,
        json!({"settings":{"samples_per_pixel":null,"threads":null,"gpu":true,"max_depth":null},
               "expected_settings_revision":settings["settings_revision"]}),
    );
    let output = fixture._temp.path().join("frames");
    let started = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(started["motion_blur"], true);
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    for index in 0..3 {
        let path = output.join(format!("frame_{index:06}.exr"));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], &[0x76, 0x2f, 0x31, 0x01], "{path:?}");
    }
    let manifest = manifest(&output);
    assert_eq!(manifest["policy"], "gpu");
    let last = find_named(fixture._temp.path(), "frame_000002.pbrt").unwrap();
    let text = std::fs::read_to_string(last).unwrap();
    assert!(text.contains("ActiveTransform StartTime"), "{text}");
    assert!(text.contains("ActiveTransform EndTime"), "{text}");
}

fn export_request(fixture: &Fixture, destination: &str, extra: Value) -> protocol::Response {
    let mut params = json!({
        "project": fixture.project,
        "destination": fixture._temp.path().join(destination),
    });
    for (key, value) in extra.as_object().into_iter().flatten() {
        params[key.as_str()] = value.clone();
    }
    fixture.core.request(request(Method::ProjectExport, params))
}

#[test]
fn project_export_requires_timeline_and_time_together() {
    let fixture = fixture(false);
    let timeline_only = export_request(
        &fixture,
        "timeline-only",
        json!({"timeline": fixture.timeline}),
    );
    let error = timeline_only.error.unwrap();
    assert_eq!(error.code, protocol::ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.as_deref(),
        Some(&json!({"reason":"timeline_and_time_required"}))
    );

    let time_only = export_request(&fixture, "time-only", json!({"time_seconds": 0.5}));
    let error = time_only.error.unwrap();
    assert_eq!(error.code, protocol::ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.as_deref(),
        Some(&json!({"reason":"timeline_and_time_required"}))
    );
}

#[test]
fn project_export_rejects_unknown_timelines_and_out_of_range_times() {
    let fixture = fixture(false);
    let unknown = export_request(
        &fixture,
        "unknown-timeline",
        json!({"timeline": uuid::Uuid::new_v4(), "time_seconds": 0.5}),
    );
    let error = unknown.error.unwrap();
    assert_eq!(error.code, protocol::ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.as_deref(),
        Some(&json!({"reason":"timeline_not_found"}))
    );

    for time in [-0.5, 3.0] {
        let response = export_request(
            &fixture,
            "bad-time",
            json!({"timeline": fixture.timeline, "time_seconds": time}),
        );
        let error = response.error.unwrap();
        assert_eq!(error.code, protocol::ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.as_deref(),
            Some(&json!({"reason":"invalid_time", "time_seconds": time, "duration_seconds": 3.0}))
        );
    }
}

#[test]
fn project_export_writes_the_requested_timeline_frame() {
    let fixture = fixture(false);
    let response = export_request(
        &fixture,
        "timeline-export",
        json!({"timeline": fixture.timeline, "time_seconds": 0.5}),
    );
    let job = response.result.unwrap();
    let job = wait(&fixture.core, &job);
    assert_eq!(job["state"], "succeeded", "{job}");
    let scene = std::fs::read_to_string(job["result"]["scene_path"].as_str().unwrap()).unwrap();
    assert!(scene.contains("TransformTimes 0 1"), "{scene}");
    assert_eq!(
        scene.matches("ActiveTransform StartTime").count(),
        1,
        "{scene}"
    );
    assert_eq!(
        scene.matches("ActiveTransform EndTime").count(),
        1,
        "{scene}"
    );
    assert!(scene.contains("ConcatTransform ["), "{scene}");
    let translations = concat_translations(&scene);
    assert_eq!(translations.len(), 2, "{scene}");
    assert!((translations[0] - 0.5).abs() < 1e-9, "{translations:?}");
    assert!((translations[1] - 1.0).abs() < 1e-6, "{translations:?}");
}

#[test]
fn project_export_uses_the_next_boundary_for_times_just_below_it() {
    let fixture = fixture(false);
    let response = export_request(
        &fixture,
        "boundary-export",
        json!({"timeline": fixture.timeline, "time_seconds": 0.9999999}),
    );
    let job = response.result.unwrap();
    let job = wait(&fixture.core, &job);
    assert_eq!(job["state"], "succeeded", "{job}");
    let scene = std::fs::read_to_string(job["result"]["scene_path"].as_str().unwrap()).unwrap();
    let translations = concat_translations(&scene);
    assert_eq!(translations.len(), 2, "{scene}");
    assert!(
        (translations[0] - 0.9999999).abs() < 1e-6,
        "{translations:?}"
    );
    assert!((translations[1] - 1.0).abs() < 1e-6, "{translations:?}");
}

fn render_input_scenes(root: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            render_input_scenes(&path, found);
        } else if path.extension().is_some_and(|e| e == "pbrt")
            && path.ancestors().any(|dir| {
                dir.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("project-input-"))
            })
        {
            found.push(std::fs::read_to_string(path).unwrap());
        }
    }
}

#[test]
fn project_render_writes_the_selected_timeline_at_the_playhead() {
    let fixture = fixture(false);
    let render = |fixture: &Fixture| {
        let settings = call(&fixture.core, Method::RenderGetSettings, json!({}));
        let job = call(
            &fixture.core,
            Method::ProjectRender,
            json!({"project":fixture.project,"expected_settings_revision":settings["settings_revision"]}),
        );
        assert_eq!(wait(&fixture.core, &job)["state"], "succeeded");
        let mut scenes = Vec::new();
        render_input_scenes(fixture._temp.path(), &mut scenes);
        scenes
    };
    // No timeline selected: the base pose, without motion samples.
    let base = render(&fixture);
    assert_eq!(base.len(), 1);
    assert!(
        !base[0].contains("ActiveTransform StartTime"),
        "{}",
        base[0]
    );

    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":fixture.project,"timeline":fixture.timeline}),
    );
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":fixture.project,"time_seconds":0.5}),
    );
    let scenes = render(&fixture);
    let posed = scenes
        .iter()
        .find(|scene| *scene != &base[0])
        .expect("a render at the playhead");
    // One sample: the still has no motion blur.
    assert!(!posed.contains("ActiveTransform EndTime"), "{posed}");
    let translations = concat_translations(posed);
    assert_eq!(translations.len(), 1, "{posed}");
    assert!((translations[0] - 0.5).abs() < 1e-9, "{translations:?}");
}

#[test]
fn active_keys_drop_a_node_from_the_frames_where_it_is_off() {
    let mut fixture = fixture(false);
    let apply = |fixture: &mut Fixture, edit: Value| {
        call(
            &fixture.core,
            Method::ProjectApply,
            json!({"project":fixture.project,"edits":[edit]}),
        );
        fixture.project =
            call(&fixture.core, Method::ProjectGetState, json!({}))["context"]["project"].clone();
    };
    // On at 0 s, off at 1 s, on at 2 s; then the node itself is left off,
    // so the keys also turn on a node that is inactive at rest.
    for (time, active) in [(0.0, true), (1.0, false), (2.0, true)] {
        let shape = fixture.shape.clone();
        apply(
            &mut fixture,
            json!({"kind":"set_node_active","node_id":shape,"active":active}),
        );
        let timeline = fixture.timeline;
        apply(
            &mut fixture,
            json!({"kind":"edit_camera_keys","timeline":timeline,"binding":"Actor",
                   "operation":{"kind":"record_active","time_seconds":time}}),
        );
    }
    let shape = fixture.shape.clone();
    apply(
        &mut fixture,
        json!({"kind":"set_node_active","node_id":shape,"active":false}),
    );
    let output = fixture._temp.path().join("frames");
    let job = start_sequence(&fixture, &output, "exr", Some((0, 3)));
    assert_eq!(wait(&fixture.core, &job)["state"], "succeeded");
    let written = (0..3)
        .map(|frame| {
            let path = find_named(fixture._temp.path(), &format!("frame_{frame:06}.pbrt")).unwrap();
            std::fs::read_to_string(path)
                .unwrap()
                .contains("Shape \"sphere\"")
        })
        .collect::<Vec<_>>();
    assert_eq!(written, [true, false, true]);
}
