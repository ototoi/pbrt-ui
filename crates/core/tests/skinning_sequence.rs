//! Unix-only: the renderer is a fake executable.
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

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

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
import sys
args = sys.argv[1:]
outfile = Path(args[args.index('--outfile') + 1])
outfile.write_bytes(bytes([0x76, 0x2f, 0x31, 0x01]) + b'\0' * 64)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&renderer, std::fs::Permissions::from_mode(0o755)).unwrap();
    renderer
}

fn key(time_seconds: f64, value: Vec<f64>) -> AnimationKey {
    AnimationKey {
        time_seconds,
        value,
        in_tangent: None,
        out_tangent: None,
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    _host: CoreHost,
    core: CoreHandle,
    project: Value,
    timeline: AssetId,
    shape: NodeId,
    jobs: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let renderer = fake_renderer(temp.path());
    let jobs = std::sync::Arc::new(project::jobs_tempdir_in(temp.path()).unwrap());

    let mut document = ProjectDocument::new("Skinned sequence");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    document.folders.insert("Meshes".into());
    document.folders.insert("Animation".into());

    let mesh_asset = AssetId::new();
    let source = mesh::Mesh {
        positions: mesh::Positions::F32(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        joints: Some(vec![[0, 0, 0, 0], [0, 0, 0, 0], [0, 1, 0, 0]]),
        weights: Some(vec![[1., 0., 0., 0.], [1., 0., 0., 0.], [0.5, 0.5, 0., 0.]]),
        ..Default::default()
    };
    let mut mesh_bytes = Vec::new();
    mesh::encode(&source, &mut mesh_bytes).unwrap();
    document.assets.insert(
        mesh_asset,
        asset(
            mesh_asset,
            "Meshes/Skinned.mesh",
            mesh::MEDIA_TYPE,
            &mesh_bytes,
        ),
    );

    let joint0_transform = Node::new(
        "Joint0 rotation",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Rotate {
                degrees: 0.,
                axis: [0., 0., 1.],
            }),
        },
    );
    let mut joint0 = Node::new(
        "Joint0",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![joint0_transform.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    joint0.bone = Some(Bone {});
    joint0.animator = Some(Animator {
        binding: "Joint0".into(),
    });
    let mut joint1 = Node::new(
        "Joint1",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    joint1.bone = Some(Bone {});

    let mut shape = Node::new(
        "Skinned shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Assets(vec![mesh_asset]),
            }],
            pose: None,
        },
    );
    shape.skin = Some(Skin {
        joints: vec![joint0.id, joint1.id],
        inverse_bind: vec![IDENTITY, IDENTITY],
    });
    let shape_id = shape.id;

    let rig = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![joint0.id, joint1.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(rig.id);
    scene.nodes.insert(joint0_transform.id, joint0_transform);
    scene.nodes.insert(joint0.id, joint0);
    scene.nodes.insert(joint1.id, joint1);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(rig.id, rig);

    let camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [45.])],
            pose: Some(CameraPose {
                start: Mat4::identity().0,
                end: Mat4::identity().0,
            }),
        },
    );
    scene.options.push(camera.id);
    scene.render_camera = Some(camera.id);
    scene.nodes.insert(camera.id, camera);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let clip = AnimationClip {
        default_binding: Some("Joint0".into()),
        format: 1,
        duration_seconds: 2.0,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
            property: AnimationProperty::Rotation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: vec![
                key(0.0, vec![0., 0., 0., 1.]),
                key(
                    2.0,
                    vec![
                        0.,
                        0.,
                        std::f64::consts::FRAC_1_SQRT_2,
                        std::f64::consts::FRAC_1_SQRT_2,
                    ],
                ),
            ],
        }],
    };
    let clip_id = AssetId::new();
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    document.assets.insert(
        clip_id,
        asset(
            clip_id,
            "Animation/Joint0.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes,
        ),
    );
    let timeline = AnimationTimeline {
        format: 1,
        fps: 1,
        duration_seconds: 2.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Joint0".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 2.0,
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
    let job_root = project_path.join("Library/Jobs");
    {
        let mut store = FolderStore::create_v4(
            &project_path,
            session.document().id,
            "Skinned sequence",
            session.revision(),
        )
        .unwrap();
        for asset in session.document().assets.values() {
            let bytes = if asset.id == mesh_asset {
                &mesh_bytes
            } else if asset.id == clip_id {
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
    }

    let host = CoreHost::start_with_services(
        Limits::default(),
        Some(core::services::ServiceConfig {
            gui: false,
            capture: None,
            renderer: Some(renderer),
            directory: jobs,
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
        shape: shape_id,
        jobs: job_root,
    }
}

fn sequence_job_dir(jobs: &Path) -> PathBuf {
    fn visit(directory: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if !path.is_dir() {
                continue;
            }
            if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("sequence-input-"))
            {
                found.push(path);
            } else {
                visit(&path, found);
            }
        }
    }

    let mut found = Vec::new();
    visit(jobs, &mut found);
    found.sort();
    assert_eq!(found.len(), 1, "sequence job dirs: {found:?}");
    found.remove(0)
}

fn positions(path: &Path) -> Vec<[f64; 3]> {
    let mesh = mesh::from_ply(
        &path.to_string_lossy(),
        &std::fs::read(path).expect("deformed PLY exists"),
    )
    .expect("deformed PLY parses")
    .mesh;
    match mesh.positions {
        mesh::Positions::F32(values) => values.iter().map(|p| p.map(f64::from)).collect(),
        mesh::Positions::F64(values) => values,
    }
}

fn assert_position(actual: [f64; 3], expected: [f64; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-5,
            "{actual:?} != {expected:?}"
        );
    }
}

#[test]
fn a_two_frame_sequence_writes_two_different_deformed_plys() {
    let fixture = fixture();
    let output = fixture._temp.path().join("frames");
    let state = call(&fixture.core, Method::AppGetState, json!({}));
    let started = call(
        &fixture.core,
        Method::AnimationRenderSequence,
        json!({
            "project": fixture.project,
            "timeline": fixture.timeline,
            "output_dir": output,
            "format": "exr",
            "start_frame": 0,
            "end_frame": 2,
            "expected_settings_revision": state["settings_revision"],
        }),
    );
    let job = wait(&fixture.core, &started);
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["done"], 2, "{job}");

    let job_dir = sequence_job_dir(&fixture.jobs);
    let first_name = format!("frame_000000_skin_{}.ply", fixture.shape);
    let second_name = format!("frame_000001_skin_{}.ply", fixture.shape);
    let first = job_dir.join(&first_name);
    let second = job_dir.join(&second_name);
    assert!(first.is_file(), "{first_name}");
    assert!(second.is_file(), "{second_name}");
    assert_ne!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap()
    );

    let first_text = std::fs::read_to_string(job_dir.join("frame_000000.pbrt")).unwrap();
    let second_text = std::fs::read_to_string(job_dir.join("frame_000001.pbrt")).unwrap();
    assert!(
        first_text.contains(&format!("\"{first_name}\"")),
        "{first_text}"
    );
    assert!(
        second_text.contains(&format!("\"{second_name}\"")),
        "{second_text}"
    );

    assert_position(positions(&first)[0], [1., 0., 0.]);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(positions(&second)[0], [half, half, 0.]);
}
