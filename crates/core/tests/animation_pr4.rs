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
    clip: AssetId,
}

fn fixture() -> Fixture {
    fixture_with_capture(None)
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
        clip: clip_id,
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

#[test]
fn animation_camera_reports_the_pose_and_state_reports_bindings() {
    let fixture = fixture();
    let selected = select(&fixture);
    assert_eq!(selected["bindings"][0]["binding"], "Camera");
    assert_eq!(
        selected["bindings"][0]["nodes"][0]["id"],
        fixture.camera.to_string()
    );
    assert_eq!(selected["bindings"][0]["nodes"][0]["kind"], "camera");
    assert_eq!(selected["bindings"][0]["nodes"][0]["own_animator"], true);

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
    let matrix = camera["camera_to_world"].as_array().unwrap();
    assert!((matrix[3].as_f64().unwrap() - 1.0).abs() < 1e-9, "{camera}");
    assert_eq!(camera["fov_degrees"], 45.0);
    assert_eq!(camera["mirror"], false);
    assert_eq!(camera["time_seconds"], 0.5);
    assert_eq!(camera["pose_generation"], 2);

    let missing = fixture.core.request(request(
        Method::AnimationCamera,
        json!({"project":current_project(&fixture.core),"node":uuid::Uuid::new_v4()}),
    ));
    assert!(missing.error.is_some());
}

#[test]
fn camera_key_edits_cross_the_wire_and_undo_restores_the_clip() {
    let fixture = fixture();
    select(&fixture);
    let before_clip = fixture.core.request(request(
        Method::ProjectGetAsset,
        json!({"project":current_project(&fixture.core),"asset_id":fixture.clip}),
    ));
    assert!(before_clip.error.is_none());
    let before = current_project(&fixture.core);
    let applied = call(
        &fixture.core,
        Method::ProjectApply,
        json!({"project":before,"edits":[{
            "kind":"edit_camera_keys",
            "timeline":fixture.timeline,
            "binding":"Camera",
            "operation":{"kind":"record","time_seconds":0.25}
        }]}),
    );
    assert_ne!(applied["project"]["revision"], before["revision"]);
    let asset = call(
        &fixture.core,
        Method::ProjectGetAsset,
        json!({"project":current_project(&fixture.core),"asset_id":fixture.clip}),
    );
    let bytes = std::fs::read(asset["path"].as_str().unwrap()).unwrap();
    let clip: AnimationClip = serde_json::from_slice(&bytes).unwrap();
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert!(translation.keys.iter().any(|key| key.time_seconds == 0.25));
    let fov = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Fov)
        .unwrap();
    assert!(fov.keys.iter().any(|key| key.time_seconds == 0.25));

    call(
        &fixture.core,
        Method::ProjectUndo,
        json!({"project":current_project(&fixture.core)}),
    );
    let restored = call(
        &fixture.core,
        Method::ProjectGetAsset,
        json!({"project":current_project(&fixture.core),"asset_id":fixture.clip}),
    );
    let bytes = std::fs::read(restored["path"].as_str().unwrap()).unwrap();
    let clip: AnimationClip = serde_json::from_slice(&bytes).unwrap();
    assert!(
        !clip
            .channels
            .iter()
            .flat_map(|channel| &channel.keys)
            .any(|key| key.time_seconds == 0.25)
    );
    call(
        &fixture.core,
        Method::ProjectRedo,
        json!({"project":current_project(&fixture.core)}),
    );
    let redone = call(
        &fixture.core,
        Method::ProjectGetAsset,
        json!({"project":current_project(&fixture.core),"asset_id":fixture.clip}),
    );
    assert_eq!(redone["sha256"], asset["sha256"]);
}

#[test]
fn animation_camera_is_static_without_a_selected_timeline() {
    let fixture = fixture();
    let camera = call(
        &fixture.core,
        Method::AnimationCamera,
        json!({"project":current_project(&fixture.core),"node":fixture.camera}),
    );
    assert_eq!(camera["fov_degrees"], 30.0);
    let matrix = camera["camera_to_world"].as_array().unwrap();
    assert_eq!(matrix[0], 1.0);
    assert_eq!(matrix[5], 1.0);
    assert_eq!(matrix[10], 1.0);
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["bindings"], json!([]));
}

#[test]
fn set_animator_crosses_the_wire_and_rebinds_the_camera() {
    let fixture = fixture();
    select(&fixture);
    let set = |binding: Value| {
        fixture.core.request(request(
            Method::ProjectApply,
            json!({"project":current_project(&fixture.core),"edits":[{
                "kind":"set_animator","node_id":fixture.camera,"binding":binding,
            }]}),
        ))
    };
    assert!(set(json!("")).error.is_some());
    assert!(set(Value::Null).error.is_none());
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["bindings"][0]["nodes"], json!([]), "{state}");
    assert!(set(json!("Camera")).error.is_none());
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(
        state["bindings"][0]["nodes"][0]["id"],
        fixture.camera.to_string(),
        "{state}"
    );
    assert_eq!(
        state["bindings"][0]["nodes"][0]["own_animator"], true,
        "{state}"
    );
}

#[test]
fn animation_node_world_follows_the_playhead_and_flags_keyed_nodes() {
    let fixture = fixture();
    let node_world = |fixture: &Fixture| {
        call(
            &fixture.core,
            Method::AnimationNodeWorld,
            json!({"project":current_project(&fixture.core),"node":fixture.camera}),
        )
    };
    let still = node_world(&fixture);
    assert_eq!(still["animated"], false, "no timeline: nothing animates");
    select(&fixture);
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":0.5}),
    );
    let posed = node_world(&fixture);
    assert_eq!(posed["animated"], true, "{posed}");
    assert_eq!(posed["time_seconds"], 0.5);
    assert_eq!(posed["pose_generation"], 2);
    assert_ne!(posed["world"], still["world"], "the keyed camera moved");

    let missing = fixture.core.request(request(
        Method::AnimationNodeWorld,
        json!({"project":current_project(&fixture.core),"node":uuid::Uuid::new_v4()}),
    ));
    assert!(missing.error.is_some());
}

/// The gizmo draws a camera at `animation.node_world`, so it must report the
/// world the Inspector does, mirror included. (A camera's transform parent
/// is always root, so the gizmo never re-derives one from it.)
#[test]
fn node_world_matches_the_inspector_world_for_a_mirrored_camera() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project");
    let mut document = ProjectDocument::new_project("Camera mirror");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let pose = Mat4::translation(1.0, 2.0, 3.0)
        .compose(Mat4::rotation(30.0, 0.0, 1.0, 0.0))
        .compose(Mat4::scale(-1.0, 1.0, 1.0));
    let camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [30.0])],
            pose: Some(CameraPose {
                start: pose.0,
                end: pose.0,
            }),
        },
    );
    let camera_id = camera.id;
    scene.options.push(camera_id);
    scene.render_camera = Some(camera_id);
    scene.nodes.insert(camera_id, camera);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let mut store = FolderStore::create_v4(
        &path,
        session.document().id,
        "Camera mirror",
        session.revision(),
    )
    .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    drop(store);
    let host = CoreHost::start(Limits::default());
    let core = host.handle();
    let state = call(&core, Method::ProjectGetState, json!({}));
    let job = call(
        &core,
        Method::ProjectOpen,
        json!({"path":path,"expected_current":state["context"]}),
    );
    assert_eq!(wait(&core, job)["state"], "succeeded");

    let details = call(
        &core,
        Method::ProjectGetNode,
        json!({"project":current_project(&core),"node_id":camera_id}),
    );
    let transform = details["components"]
        .as_array()
        .or_else(|| details["node"]["components"].as_array())
        .unwrap()
        .iter()
        .find(|component| component["kind"] == "transform")
        .unwrap()
        .clone();
    assert_eq!(transform["local"]["parent"], "root");
    let inspector: Vec<f64> = serde_json::from_value(transform["world"]["start"].clone()).unwrap();
    let posed = call(
        &core,
        Method::AnimationNodeWorld,
        json!({"project":current_project(&core),"node":camera_id}),
    );
    let posed: Vec<f64> = serde_json::from_value(posed["world"].clone()).unwrap();
    for (a, b) in inspector.iter().zip(&posed) {
        assert!(
            (a - b).abs() < 1e-9,
            "inspector {inspector:?} posed {posed:?}"
        );
    }
}
