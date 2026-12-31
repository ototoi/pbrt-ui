use core::{CoreHandle, CoreHost};
use project::math::Mat4;
use project::*;
use protocol::commands::Limits;
use protocol::{Method, Request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Cursor;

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

fn wait(core: &CoreHandle, job: Value) -> Value {
    let id = job["job_id"].as_str().unwrap().to_owned();
    loop {
        let value = call(core, Method::JobGet, json!({"job_id":id}));
        if value["state"].is_string()
            && ["succeeded", "failed", "cancelled"].contains(&value["state"].as_str().unwrap())
        {
            return value;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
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

struct Fixture {
    _temp: tempfile::TempDir,
    _host: CoreHost,
    core: CoreHandle,
    camera: NodeId,
    timeline: AssetId,
}

fn fixture_with_capture(capture: Option<std::path::PathBuf>) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project");
    let mut document = ProjectDocument::new_project("Camera wire");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let mut camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [30.0])],
            pose: Some(CameraPose {
                start: Mat4::identity().0,
                end: Mat4::identity().0,
            }),
        },
    );
    camera.animator = Some(Animator {
        binding: "Camera".into(),
    });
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
        duration_seconds: 1.0,
        channels: vec![
            AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Translation,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![
                    AnimationKey {
                        time_seconds: 0.0,
                        value: vec![0.0, 0.0, 0.0],
                        in_tangent: None,
                        out_tangent: None,
                    },
                    AnimationKey {
                        time_seconds: 1.0,
                        value: vec![2.0, 0.0, 0.0],
                        in_tangent: None,
                        out_tangent: None,
                    },
                ],
            },
            AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Fov,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![
                    AnimationKey {
                        time_seconds: 0.0,
                        value: vec![30.0],
                        in_tangent: None,
                        out_tangent: None,
                    },
                    AnimationKey {
                        time_seconds: 1.0,
                        value: vec![60.0],
                        in_tangent: None,
                        out_tangent: None,
                    },
                ],
            },
        ],
    };
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    let timeline = AssetId::new();
    let timeline_value = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Camera".into(),
            placements: vec![AnimationPlacement {
                id: uuid::Uuid::new_v4(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        }],
    };
    let timeline_bytes = serde_json::to_vec(&timeline_value).unwrap();
    document.assets.insert(
        clip_id,
        asset(
            clip_id,
            "Animation/Camera.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes,
        ),
    );
    let mut timeline_asset = asset(
        timeline,
        "Animation/Shot.timeline",
        TIMELINE_MEDIA_TYPE,
        &timeline_bytes,
    );
    timeline_asset.references = vec![clip_id];
    document.assets.insert(timeline, timeline_asset);
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let mut store = FolderStore::create_v4(
        &path,
        session.document().id,
        "Camera wire",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == clip_id {
            clip_bytes.clone()
        } else {
            timeline_bytes.clone()
        };
        store
            .import_asset(asset, Cursor::new(bytes), || false)
            .unwrap();
    }
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    drop(store);

    let host = if let Some(capture) = capture {
        let services = std::sync::Arc::new(project::jobs_tempdir_in(temp.path()).unwrap());
        CoreHost::start_with_services(
            Limits::default(),
            Some(core::services::ServiceConfig {
                gui: false,
                capture: Some(capture),
                renderer: None,
                directory: services,
                geometry_cache: Default::default(),
                capture_daemon: Default::default(),
                project_directories: Default::default(),
            }),
        )
    } else {
        CoreHost::start(Limits::default())
    };
    let core = host.handle();
    let state = call(&core, Method::ProjectGetState, json!({}));
    let job = call(
        &core,
        Method::ProjectOpen,
        json!({"path":path,"expected_current":state["context"]}),
    );
    let opened = wait(&core, job);
    assert_eq!(opened["state"], "succeeded", "{opened}");
    Fixture {
        _temp: temp,
        _host: host,
        core,
        camera: camera_id,
        timeline,
    }
}

fn current_project(core: &CoreHandle) -> Value {
    call(core, Method::ProjectGetState, json!({}))["context"]["project"].clone()
}

fn select(fixture: &Fixture) -> Value {
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":current_project(&fixture.core),"timeline":fixture.timeline}),
    )
}

fn normalized(v: [f64; 3]) -> [f64; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|component| component / length)
}

fn capture_view_for_camera(camera: &Value, scene_view: &Value) -> Value {
    let matrix: [f64; 16] = serde_json::from_value(camera["camera_to_world"].clone()).unwrap();
    let fov = camera["fov_degrees"].as_f64().unwrap();
    let eye = [matrix[3], matrix[7], matrix[11]];
    let forward = normalized([matrix[2], matrix[6], matrix[10]]);
    let up = normalized([matrix[1], matrix[5], matrix[9]]);
    let target: [f64; 3] = std::array::from_fn(|axis| eye[axis] + forward[axis]);
    let size = scene_view["size"].clone();
    let aspect = size[0].as_f64().unwrap() / size[1].as_f64().unwrap();
    let vertical = protocol::view::camera_fov_y(Some(fov), None, None, Some(aspect));
    let mut view_camera = scene_view["camera"].clone();
    view_camera["eye"] = json!(eye);
    view_camera["target"] = json!(target);
    view_camera["up"] = json!(up);
    view_camera["fov_y_degrees"] = json!(vertical);
    json!({
        "camera": view_camera,
        "size": size,
        "mode": scene_view["mode"],
        "time": scene_view["time"],
    })
}

fn artifact_bytes(core: &CoreHandle, job: &Value) -> Vec<u8> {
    let artifact = call(
        core,
        Method::ArtifactGet,
        json!({"artifact_id":job["result"]["artifact_id"]}),
    );
    std::fs::read(artifact["path"].as_str().unwrap()).unwrap()
}

#[cfg(unix)]
fn recording_capture_adapter(directory: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let capture = directory.join("capture.py");
    std::fs::write(
        &capture,
        r#"#!/usr/bin/python3
import json, sys
spec = json.load(open(sys.argv[2]))
open(sys.argv[3], 'wb').write(json.dumps({
    'camera': spec['camera'],
    'size': spec['size'],
    'mode': spec['mode'],
    'time': spec['time'],
}).encode())
"#,
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture
}

#[cfg(unix)]
#[test]
fn capture_composition_matches_the_animation_camera() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = fixture_with_capture(Some(recording_capture_adapter(temp.path())));
    select(&fixture);
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":0.5}),
    );
    let camera = call(
        &fixture.core,
        Method::AnimationCamera,
        json!({"project":current_project(&fixture.core),"node":fixture.camera}),
    );
    let scene_job = wait(
        &fixture.core,
        call(
            &fixture.core,
            Method::ProjectCapture,
            json!({"project":current_project(&fixture.core),"camera":"scene"}),
        ),
    );
    assert_eq!(scene_job["state"], "succeeded", "{scene_job}");
    let scene_view = scene_job["result"]["view"].clone();
    let view = capture_view_for_camera(&camera, &scene_view);
    let project = current_project(&fixture.core);
    let stored = call(
        &fixture.core,
        Method::ProjectGetView,
        json!({"project":project}),
    );
    let set = call(
        &fixture.core,
        Method::ProjectSetCamera,
        json!({
            "project":project,
            "expected_view_revision":stored["view_revision"],
            "camera":view["camera"],
        }),
    );
    call(
        &fixture.core,
        Method::ProjectConfigureView,
        json!({
            "project":project,
            "expected_view_revision":set["view_revision"],
            "size":view["size"],
            "mode":view["mode"],
            "time":view["time"],
        }),
    );
    let view_job = wait(
        &fixture.core,
        call(
            &fixture.core,
            Method::ProjectCapture,
            json!({"project":project}),
        ),
    );
    assert_eq!(view_job["state"], "succeeded", "{view_job}");
    let view_view = view_job["result"]["view"].clone();
    for key in ["eye", "target", "up"] {
        for axis in 0..3 {
            let expected = scene_view["camera"][key][axis].as_f64().unwrap();
            let actual = view_view["camera"][key][axis].as_f64().unwrap();
            assert!(
                (actual - expected).abs() < 1e-9,
                "{key}[{axis}] {actual} != {expected}"
            );
        }
    }
    assert!(
        (view_view["camera"]["fov_y_degrees"].as_f64().unwrap()
            - scene_view["camera"]["fov_y_degrees"].as_f64().unwrap())
        .abs()
            < 1e-9
    );
    assert_eq!(view_view["size"], scene_view["size"]);
    let scene_spec: Value =
        serde_json::from_slice(&artifact_bytes(&fixture.core, &scene_job)).unwrap();
    let view_spec: Value =
        serde_json::from_slice(&artifact_bytes(&fixture.core, &view_job)).unwrap();
    assert_eq!(scene_spec["size"], view_spec["size"]);
    assert_eq!(scene_spec["camera"], view_spec["camera"]);
}

#[cfg(unix)]
#[test]
#[ignore = "requires PBRT_UI_CAPTURE and a GPU adapter"]
fn camera_follow_capture_matches_scene_capture_pixels() {
    let Some(capture) = std::env::var_os("PBRT_UI_CAPTURE") else {
        eprintln!("skipped: PBRT_UI_CAPTURE is not set");
        return;
    };
    let fixture = fixture_with_capture(Some(std::path::PathBuf::from(capture)));
    select(&fixture);
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":0.5}),
    );
    let camera = call(
        &fixture.core,
        Method::AnimationCamera,
        json!({"project":current_project(&fixture.core),"node":fixture.camera}),
    );
    let scene_job = wait(
        &fixture.core,
        call(
            &fixture.core,
            Method::ProjectCapture,
            json!({"project":current_project(&fixture.core),"camera":"scene"}),
        ),
    );
    assert_eq!(scene_job["state"], "succeeded", "{scene_job}");
    let scene_view = scene_job["result"]["view"].clone();
    let view = capture_view_for_camera(&camera, &scene_view);
    let project = current_project(&fixture.core);
    let stored = call(
        &fixture.core,
        Method::ProjectGetView,
        json!({"project":project}),
    );
    let set = call(
        &fixture.core,
        Method::ProjectSetCamera,
        json!({
            "project":project,
            "expected_view_revision":stored["view_revision"],
            "camera":view["camera"],
        }),
    );
    call(
        &fixture.core,
        Method::ProjectConfigureView,
        json!({
            "project":project,
            "expected_view_revision":set["view_revision"],
            "size":view["size"],
            "mode":view["mode"],
            "time":view["time"],
        }),
    );
    let view_job = wait(
        &fixture.core,
        call(
            &fixture.core,
            Method::ProjectCapture,
            json!({"project":project}),
        ),
    );
    assert_eq!(view_job["state"], "succeeded", "{view_job}");
    let scene = image::load_from_memory(&artifact_bytes(&fixture.core, &scene_job))
        .unwrap()
        .to_rgba8();
    let view = image::load_from_memory(&artifact_bytes(&fixture.core, &view_job))
        .unwrap()
        .to_rgba8();
    assert_eq!(scene.dimensions(), view.dimensions());
    let mut different = 0usize;
    let mut total_error = 0u64;
    for (a, b) in scene.pixels().zip(view.pixels()) {
        let mut pixel_different = false;
        for channel in 0..4 {
            let delta = (i32::from(a[channel]) - i32::from(b[channel])).unsigned_abs();
            total_error += u64::from(delta);
            pixel_different |= delta > 2;
        }
        different += usize::from(pixel_different);
    }
    let pixels = scene.width() as usize * scene.height() as usize;
    assert!(
        different * 100 <= pixels,
        "{different} of {pixels} pixels differ by more than 2"
    );
    assert!(
        total_error as usize <= pixels * 4,
        "mean channel error exceeds 1: {total_error}"
    );
}

/// A capture adapter that writes a valid 1×1 PNG carrying the spec it was
/// given in a `tEXt` chunk, so a sequence's published frames can be read back.
#[cfg(unix)]
fn png_recording_capture_adapter(directory: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    // The first start of python3 on macOS can take longer than core waits for
    // the adapter.
    std::process::Command::new("/usr/bin/python3")
        .args(["-c", "import json, zlib"])
        .status()
        .unwrap();
    let capture = directory.join("capture-png.py");
    std::fs::write(
        &capture,
        r#"#!/usr/bin/python3
import json, struct, sys, zlib
def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
def draw(spec, output):
    keys = ['camera', 'size', 'mode', 'samples', 'denoise', 'supersample']
    text = json.dumps({key: spec.get(key) for key in keys}).encode()
    open(output, 'wb').write(b'\x89PNG\r\n\x1a\n'
        + chunk(b'IHDR', struct.pack('>IIBBBBB', 1, 1, 8, 2, 0, 0, 0))
        + chunk(b'tEXt', b'spec\0' + text)
        + chunk(b'IDAT', zlib.compress(b'\0\0\0\0'))
        + chunk(b'IEND', b''))
    # Like the real adapter, leave a pick buffer beside the image.
    open(output[:-4] + '.pick', 'wb').write(b'\0\0\0\0')
if sys.argv[1] == '--spec':
    draw(json.load(open(sys.argv[2])), sys.argv[3])
    sys.exit(0)
print(json.dumps({'ready': True, 'protocol': 1}), flush=True)
for line in sys.stdin:
    request = json.loads(line)
    if 'progress' in request:
        image = request['progress'] + '000.png'
        draw(request['spec'], image)
        print(json.dumps({'progress': {'done': 3, 'total': request['spec']['samples'], 'image': image}}), flush=True)
    draw(request['spec'], request['output'])
    print(json.dumps({'ok': True}), flush=True)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture
}

fn png_spec(path: &std::path::Path) -> Value {
    let bytes = std::fs::read(path).unwrap();
    let at = bytes
        .windows(9)
        .position(|w| w == b"tEXtspec\0")
        .expect("the frame carries its spec");
    let length = u32::from_be_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
    serde_json::from_slice(&bytes[at + 9..at + 4 + length]).unwrap()
}

fn use_lit_renderer(core: &CoreHandle) -> Value {
    use_renderer(core, "lit", None)
}

fn use_renderer(core: &CoreHandle, renderer: &str, samples: Option<u32>) -> Value {
    let settings = call(core, Method::RenderGetSettings, json!({}));
    call(
        core,
        Method::RenderSetSettings,
        json!({"settings":{"samples_per_pixel":samples,"threads":null,"renderer":renderer,
                "lit_supersample":2,"max_depth":null},
            "expected_settings_revision":settings["settings_revision"]}),
    );
    call(core, Method::RenderGetSettings, json!({}))
}

#[cfg(unix)]
#[test]
fn lit_sequence_draws_each_frame_from_its_posed_camera_without_r4() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = fixture_with_capture(Some(png_recording_capture_adapter(temp.path())));
    let settings = use_lit_renderer(&fixture.core);
    let output = temp.path().join("frames");
    let job = wait(
        &fixture.core,
        call(
            &fixture.core,
            Method::AnimationRenderSequence,
            json!({
                "project":current_project(&fixture.core),
                "timeline":fixture.timeline,
                "output_dir":output,
                "format":"png",
                "samples_per_pixel":64,
                "start_frame":0,
                "end_frame":3,
                "expected_settings_revision":settings["settings_revision"],
            }),
        ),
    );
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "render_sequence");
    let specs: Vec<Value> = (0..3)
        .map(|index| png_spec(&output.join(format!("frame_{index:06}.png"))))
        .collect();
    for spec in &specs {
        assert_eq!(spec["mode"], "lit");
    }
    let names: Vec<String> = std::fs::read_dir(&output)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|name| name.ends_with(".pick")),
        "pick buffers left in the output: {names:?}"
    );
    // The clip widens the fov from 30° to 60° over the second, so each
    // frame's camera is the one posed at its own time.
    let fov = |spec: &Value| spec["camera"]["fov_y_degrees"].as_f64().unwrap();
    assert!(
        fov(&specs[0]) < fov(&specs[1]) && fov(&specs[1]) < fov(&specs[2]),
        "{specs:?}"
    );
}

#[cfg(unix)]
#[test]
fn lit_sequence_refuses_exr() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = fixture_with_capture(Some(png_recording_capture_adapter(temp.path())));
    let settings = use_lit_renderer(&fixture.core);
    let response = fixture.core.request(request(
        Method::AnimationRenderSequence,
        json!({
            "project":current_project(&fixture.core),
            "timeline":fixture.timeline,
            "output_dir":temp.path().join("frames"),
            "format":"exr",
            "expected_settings_revision":settings["settings_revision"],
        }),
    ));
    let error = response.error.expect("EXR is refused for Lit");
    assert_eq!(error.details.unwrap()["reason"], "lit_sequence_png_only");
}

#[cfg(unix)]
#[test]
fn path_trace_renders_stills_and_sequences_with_its_samples() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = fixture_with_capture(Some(png_recording_capture_adapter(temp.path())));
    let core = &fixture.core;
    let traced = |spec: &Value, samples: u32| {
        assert_eq!(spec["mode"], "path_trace", "{spec}");
        assert_eq!(spec["samples"], samples, "{spec}");
        assert_eq!(spec["denoise"], true, "{spec}");
        // The Lit supersample setting is not for this renderer.
        assert!(spec["supersample"].is_null(), "{spec}");
    };
    for (chosen, drawn) in [(None, 64), (Some(8), 8)] {
        let settings = use_renderer(core, "path_trace", chosen);
        let job = wait(
            core,
            call(
                core,
                Method::ProjectRender,
                json!({"project":current_project(core),
                    "expected_settings_revision":settings["settings_revision"]}),
            ),
        );
        assert_eq!(job["state"], "succeeded", "{job}");
        assert_eq!(job["kind"], "render");
        // The samples and the picture that came on the way.
        assert_eq!((&job["done"], &job["total"]), (&json!(3), &json!(drawn)));
        let get = |id: &Value| call(core, Method::ArtifactGet, json!({"artifact_id":id}));
        assert_eq!(get(&job["artifacts"][0])["metadata"]["partial"], true);
        assert_eq!(job["artifacts"][1], job["result"]["artifact_id"]);
        let artifact = get(&job["result"]["artifact_id"]);
        traced(
            &png_spec(std::path::Path::new(artifact["path"].as_str().unwrap())),
            drawn,
        );
    }

    let settings = call(core, Method::RenderGetSettings, json!({}));
    let sequence = |output: &std::path::Path, format: &str, samples: Option<u32>| {
        core.request(request(
            Method::AnimationRenderSequence,
            json!({
                "project":current_project(core),
                "timeline":fixture.timeline,
                "output_dir":output,
                "format":format,
                "samples_per_pixel":samples,
                "start_frame":0,
                "end_frame":2,
                "expected_settings_revision":settings["settings_revision"],
            }),
        ))
    };
    let output = temp.path().join("frames");
    let job = wait(core, sequence(&output, "png", Some(16)).result.unwrap());
    assert_eq!(job["state"], "succeeded", "{job}");
    let specs = [0, 1].map(|index| png_spec(&output.join(format!("frame_{index:06}.png"))));
    for spec in &specs {
        traced(spec, 16);
    }
    assert_ne!(
        specs[0]["camera"], specs[1]["camera"],
        "each frame has its pose"
    );

    let refused = temp.path().join("refused");
    let error = sequence(&refused, "exr", None).error.unwrap();
    assert_eq!(
        error.details.unwrap()["reason"],
        "path_trace_sequence_png_only"
    );
    let error = sequence(&refused, "png", Some(65_537)).error.unwrap();
    assert!(error.message.contains("65536"), "{}", error.message);
}
