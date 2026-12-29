//! A skinned shape's preview frame carries deformed vertices; a static
//! shape sharing the same mesh asset carries none.
use core::preview_update::PreviewUpdateRequest;
use core::{CoreHandle, CoreHost};
use project::math::Mat4;
use project::*;
use protocol::commands::Limits;
use protocol::preview_update::{AppliedIds, PreviewUpdate};
use protocol::{Method, Request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::time::{Duration, Instant};

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn request(method: Method, params: Value) -> Request {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: format!(
            "skinning-preview-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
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
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let value = call(core, Method::JobGet, json!({"job_id":id}));
        if ["succeeded", "failed", "cancelled"].contains(&value["state"].as_str().unwrap()) {
            return value;
        }
        assert!(Instant::now() < deadline, "job did not terminate: {value}");
        std::thread::sleep(Duration::from_millis(2));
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
    skinned: NodeId,
    statically_shaded: NodeId,
}

fn fixture() -> Fixture {
    fixture_with_capture(None)
}

fn fixture_with_capture(capture: Option<std::path::PathBuf>) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("Skinned preview");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    document.folders.insert("Meshes".into());
    document.folders.insert("Animation".into());

    let mesh_asset = AssetId::new();
    let source = mesh::Mesh {
        positions: mesh::Positions::F32(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[0., 0., 1.]; 3]),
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
    let joint1_transform = Node::new(
        "Joint1 translation",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([1., 0., 0.])),
        },
    );
    let mut joint0 = Node::new(
        "Joint0",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            // joint1 is attached below as a child bone.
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
            children: vec![joint1_transform.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    joint1.bone = Some(Bone {});
    if let NodeKind::Scope { children, .. } = &mut joint0.data {
        children.push(joint1.id);
    }

    let shape_parameters = || {
        vec![Parameter {
            value_type: "string".into(),
            name: "filename".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Assets(vec![mesh_asset]),
        }]
    };
    let mut shape = Node::new(
        "Skinned shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: shape_parameters(),
            pose: None,
        },
    );
    shape.skin = Some(Skin {
        joints: vec![joint0.id, joint1.id],
        // Joint1 sits one unit along x at bind time, so its inverse bind
        // cancels that translation and the bind pose stays undeformed.
        inverse_bind: vec![IDENTITY, Mat4::translation(-1., 0., 0.).0],
    });
    // Same mesh asset, no Skin component: a static draw.
    let static_shape = Node::new(
        "Static shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: shape_parameters(),
            pose: None,
        },
    );

    let rig = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![joint0.id, shape.id, static_shape.id],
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
    scene.nodes.insert(joint1_transform.id, joint1_transform);
    scene.nodes.insert(joint0.id, joint0);
    scene.nodes.insert(joint1.id, joint1);
    let skinned_id = shape.id;
    let static_id = static_shape.id;
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(static_shape.id, static_shape);
    scene.nodes.insert(rig.id, rig);

    let camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [45.])],
            pose: Some(CameraPose {
                start: Mat4::translation(0., 0., -5.).0,
                end: Mat4::translation(0., 0., -5.).0,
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
    {
        let mut store = FolderStore::create_v4(
            &project_path,
            session.document().id,
            "Skinned preview",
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

    let host = if let Some(capture) = capture {
        CoreHost::start_with_services(
            Limits::default(),
            Some(core::services::ServiceConfig {
                gui: false,
                capture: Some(capture),
                renderer: None,
                directory: std::sync::Arc::new(project::jobs_tempdir_in(temp.path()).unwrap()),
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
        skinned: skinned_id,
        statically_shaded: static_id,
    }
}

fn mesh_for(frame: &protocol::preview_update::PreviewFrame, node: NodeId) -> u64 {
    frame
        .draws
        .iter()
        .find(|draw| {
            draw.entity_id
                .as_ref()
                .is_some_and(|entity| entity.as_str() == node.to_string())
        })
        .unwrap_or_else(|| panic!("draw for {node}"))
        .mesh_id
}

#[test]
fn seeking_deforms_the_skinned_draw_and_sends_nothing_for_the_static_draw() {
    let fixture = fixture();
    // The static base pose already answers the bone gizmo.
    let base_bones = fixture.core.preview_bones();
    assert_eq!(base_bones.len(), 1);
    assert!(base_bones[0].start.iter().all(|value| value.abs() < 1e-9));
    assert!((base_bones[0].end[0] - 1.).abs() < 1e-9 && base_bones[0].end[1].abs() < 1e-9);
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":fixture.project,"timeline":fixture.timeline}),
    );
    let resolve = |request_id, time| {
        call(
            &fixture.core,
            Method::AnimationSeek,
            json!({"project":fixture.project,"time_seconds":time}),
        );
        let project: protocol::project::ProjectRef =
            serde_json::from_value(fixture.project.clone()).unwrap();
        fixture
            .core
            .preview_update(PreviewUpdateRequest {
                project,
                request_id,
                applied: AppliedIds::default(),
                normal_maps: false,
            })
            .unwrap()
    };

    let PreviewUpdate::InstallBase { ids, frame, .. } = resolve(1, 0.0) else {
        panic!("expected the first base")
    };
    let skinned_mesh = mesh_for(&frame, fixture.skinned);
    let static_mesh = mesh_for(&frame, fixture.statically_shaded);
    assert!(!frame.deformed_meshes.contains_key(&skinned_mesh));
    assert!(!frame.deformed_meshes.contains_key(&static_mesh));
    assert_eq!(frame.bone_segments.len(), 1);
    let bone = frame.bone_segments[0];
    assert!(bone.start.iter().all(|value| value.abs() < 1e-9));
    assert!(
        (bone.end[0] - 1.).abs() < 1e-9 && bone.end[1].abs() < 1e-9,
        "bone={bone:?}"
    );
    assert!(
        frame
            .draws
            .iter()
            .find(|draw| draw.mesh_id == skinned_mesh)
            .unwrap()
            .bounds
            .is_some()
    );

    let PreviewUpdate::InstallBase { frame: moved, .. } = resolve(2, 1.0) else {
        panic!("expected a fresh request to install the same base")
    };
    assert_eq!(moved.animation_seconds, 1.0, "MToon UV animation reads it");
    let at_middle = moved.deformed_meshes[&skinned_mesh].positions.clone();
    let bind_positions = vec![[0., 0., 0.], [-1., 1., 0.], [0., 0., 0.]];
    assert_ne!(at_middle, bind_positions);
    let moved_bone = moved.bone_segments[0];
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert!((moved_bone.end[0] - half).abs() < 1e-9 && (moved_bone.end[1] - half).abs() < 1e-9);
    assert_ne!(
        frame.bone_segments[0], moved.bone_segments[0],
        "the bone gizmo follows the pose"
    );
    assert_ne!(
        moved.deformed_meshes[&skinned_mesh].bounds,
        protocol::Bounds {
            min: [-1., 0., 0.],
            max: [0., 1., 0.],
        }
    );
    assert!(!moved.deformed_meshes.contains_key(&static_mesh));

    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":fixture.project,"time_seconds":0.0}),
    );
    let project: protocol::project::ProjectRef =
        serde_json::from_value(fixture.project.clone()).unwrap();
    let PreviewUpdate::ApplyFrame { frame: applied, .. } = fixture
        .core
        .preview_update(PreviewUpdateRequest {
            project,
            request_id: 3,
            applied: ids,
            normal_maps: false,
        })
        .unwrap()
    else {
        panic!("the same base should apply a frame")
    };
    assert!(!applied.deformed_meshes.contains_key(&skinned_mesh));
    assert!(!applied.deformed_meshes.contains_key(&static_mesh));
}

#[cfg(unix)]
fn geometry_recording_capture_adapter(directory: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let capture = directory.join("capture-geometry.py");
    std::fs::write(
        &capture,
        r#"#!/usr/bin/python3
import json, os, struct, sys
spec = json.load(open(sys.argv[2]))
manifest = json.load(open(spec['geometry_path']))
root = os.path.dirname(spec['geometry_path'])
def f32x3(mesh, key):
    array = mesh.get(key)
    if array is None:
        return None
    with open(os.path.join(root, mesh['blob']), 'rb') as source:
        blob = source.read()
    values = []
    for index in range(array['count']):
        offset = array['offset'] + index * array['stride']
        values.append(list(struct.unpack_from('<3f', blob, offset)))
    return values
arrays = {}
for mesh in manifest['meshes']:
    arrays[str(mesh['mesh_id'])] = {
        'positions': f32x3(mesh, 'positions'),
        'normals': f32x3(mesh, 'normals'),
    }
with open(sys.argv[3], 'w') as output:
    json.dump({'manifest': manifest, 'arrays': arrays}, output)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&capture, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture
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
#[test]
fn capture_uses_the_posed_skinned_geometry() {
    let adapter_dir = tempfile::tempdir().unwrap();
    let fixture =
        fixture_with_capture(Some(geometry_recording_capture_adapter(adapter_dir.path())));
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":fixture.project,"timeline":fixture.timeline}),
    );
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":fixture.project,"time_seconds":1.0}),
    );
    let project: protocol::project::ProjectRef =
        serde_json::from_value(fixture.project.clone()).unwrap();
    let update = fixture
        .core
        .preview_update(PreviewUpdateRequest {
            project,
            request_id: 1,
            applied: AppliedIds::default(),
            normal_maps: false,
        })
        .unwrap();
    let frame = match update {
        PreviewUpdate::InstallBase { frame, .. }
        | PreviewUpdate::UpdateAppearance { frame, .. }
        | PreviewUpdate::ApplyFrame { frame, .. } => frame,
        _ => panic!("expected a preview frame"),
    };
    let skinned_mesh = mesh_for(&frame, fixture.skinned);
    let expected = frame.deformed_meshes[&skinned_mesh].positions.clone();
    assert!(
        expected != vec![[0., 0., 0.], [-1., 1., 0.], [0., 0., 0.]],
        "the posed frame must actually deform the capture geometry"
    );

    let job = wait(
        &fixture.core,
        &call(
            &fixture.core,
            Method::ProjectCapture,
            json!({"project":fixture.project}),
        ),
    );
    assert_eq!(job["state"], "succeeded", "{job}");
    let captured: Value = serde_json::from_slice(&artifact_bytes(&fixture.core, &job)).unwrap();
    assert_eq!(
        captured["manifest"]["animation_seconds"], 1.0,
        "posed at the seek time"
    );
    let actual: Vec<[f32; 3]> = captured["arrays"][skinned_mesh.to_string()]["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|position| {
            let values = position.as_array().unwrap();
            [
                values[0].as_f64().unwrap() as f32,
                values[1].as_f64().unwrap() as f32,
                values[2].as_f64().unwrap() as f32,
            ]
        })
        .collect();
    assert_eq!(actual, expected);
}
