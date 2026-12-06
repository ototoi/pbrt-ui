use pbrt_io::{FramePoses, SequenceExport, export_project};
use project::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn asset_record(id: AssetId, location: &str, media_type: &str, bytes: &[u8]) -> Asset {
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

fn skinned_mesh() -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]]),
        joints: Some(vec![[0, 0, 0, 0], [0, 0, 0, 0], [0, 1, 0, 0]]),
        weights: Some(vec![[1., 0., 0., 0.], [1., 0., 0., 0.], [0.5, 0.5, 0., 0.]]),
        ..Default::default()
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
    snapshot: ProjectSnapshot,
    store: ProjectStore,
    shape: NodeId,
    prepared: Option<PreparedAnimation>,
}

fn fixture(timeline: bool, base_rotation_degrees: f64) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("Skinned export");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    document.folders.insert("Meshes".into());
    document.folders.insert("Animation".into());

    let mesh_asset = AssetId::new();
    let mut mesh_bytes = Vec::new();
    mesh::encode(&skinned_mesh(), &mut mesh_bytes).unwrap();
    document.assets.insert(
        mesh_asset,
        asset_record(
            mesh_asset,
            "Meshes/Skinned.mesh",
            mesh::MEDIA_TYPE,
            &mesh_bytes,
        ),
    );

    let rig_transform = Node::new(
        "Rig placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10., 0., 0.])),
        },
    );
    let joint0_transform = Node::new(
        "Joint0 rotation",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Rotate {
                degrees: base_rotation_degrees,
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
    if timeline {
        joint0.animator = Some(Animator {
            binding: "Joint0".into(),
        });
    }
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

    let mut rig = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![rig_transform.id, joint0.id, joint1.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    rig.bone = None;
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(rig.id);
    scene.nodes.insert(rig_transform.id, rig_transform);
    scene.nodes.insert(joint0_transform.id, joint0_transform);
    scene.nodes.insert(joint0.id, joint0);
    scene.nodes.insert(joint1.id, joint1);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(rig.id, rig);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let mut payloads = BTreeMap::from([(mesh_asset, mesh_bytes)]);
    let mut timeline_id = None;
    let mut clips = BTreeMap::new();
    if timeline {
        let clip = AnimationClip {
            default_binding: Some("Joint0".into()),
            format: 1,
            duration_seconds: 1.0,
            channels: vec![AnimationChannel {
                target_path: Vec::new(),
                property: AnimationProperty::Rotation,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![
                    key(0.0, vec![0., 0., 0., 1.]),
                    key(
                        1.0,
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
            asset_record(
                clip_id,
                "Animation/Joint0.animclip",
                CLIP_MEDIA_TYPE,
                &clip_bytes,
            ),
        );
        payloads.insert(clip_id, clip_bytes);
        clips.insert(clip_id, clip);

        let timeline = AnimationTimeline {
            format: 1,
            fps: 1,
            duration_seconds: 1.0,
            tracks: vec![AnimationTrack {
                name: None,
                binding: "Joint0".into(),
                placements: vec![AnimationPlacement {
                    id: Default::default(),
                    clip: clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                }],
            }],
        };
        let timeline_bytes = serde_json::to_vec(&timeline).unwrap();
        let id = AssetId::new();
        let mut record = asset_record(
            id,
            "Animation/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &timeline_bytes,
        );
        record.references = vec![clip_id];
        document.assets.insert(id, record);
        payloads.insert(id, timeline_bytes);
        timeline_id = Some(id);
    }

    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let mut folder = FolderStore::create_v4(
        &temp.path().join("project"),
        session.document().id,
        "Skinned export",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        folder
            .import_asset(
                asset,
                Cursor::new(payloads.get(&asset.id).unwrap().clone()),
                || false,
            )
            .unwrap();
    }
    let receipt = folder.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let snapshot = session.snapshot();
    let prepared = timeline_id.map(|id| {
        let timeline_asset = &snapshot.document().assets[&id];
        let bytes = payloads.get(&id).unwrap();
        assert_eq!(timeline_asset.media_type, TIMELINE_MEDIA_TYPE);
        let timeline: AnimationTimeline = serde_json::from_slice(bytes).unwrap();
        PreparedAnimation::prepare(&snapshot.scene_view().unwrap(), &timeline, &clips)
    });
    if let Some(prepared) = &prepared {
        assert!(
            prepared.diagnostics().is_empty(),
            "{:?}",
            prepared.diagnostics()
        );
    }
    Fixture {
        _temp: temp,
        snapshot,
        store: ProjectStore::Folder(folder),
        shape: shape_id,
        prepared,
    }
}

fn read_ply(path: &Path) -> mesh::Mesh {
    mesh::from_ply(
        &path.to_string_lossy(),
        &std::fs::read(path).expect("deformed PLY exists"),
    )
    .expect("deformed PLY parses")
    .mesh
}

fn positions(mesh: &mesh::Mesh) -> Vec<[f64; 3]> {
    match &mesh.positions {
        mesh::Positions::F32(values) => values.iter().map(|p| p.map(f64::from)).collect(),
        mesh::Positions::F64(values) => values.clone(),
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

fn deformed_name(shape: NodeId) -> String {
    format!("skin_{shape}.ply")
}

fn frame_deformed_name(index: u64, shape: NodeId) -> String {
    format!("frame_{index:06}_skin_{shape}.ply")
}

fn frame_poses(prepared: &PreparedAnimation, start_time: f64, end_time: Option<f64>) -> FramePoses {
    let start = prepared.sample_export(start_time);
    let end = end_time.map(|time| prepared.sample_export(time));
    let world_from_node = prepared.sample(start_time).world_from_node;
    FramePoses {
        start,
        end,
        world_from_node,
    }
}

#[test]
fn static_export_writes_a_deformed_ply_outside_the_asset_folder() {
    let fixture = fixture(false, 90.);
    let destination = fixture._temp.path().join("export");
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        None,
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let name = deformed_name(fixture.shape);

    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    assert!(destination.join(&name).is_file(), "{name}");
    assert!(!destination.join("assets").join(&name).exists());
    let deformed = read_ply(&destination.join(&name));
    let positions = positions(&deformed);
    assert_position(positions[0], [0., 1., 0.]);
    assert_position(positions[1], [-1., 0., 0.]);
    assert_position(positions[2], [0.5, 0.5, 0.]);
}

#[test]
fn timeline_export_deforms_with_the_start_pose() {
    let fixture = fixture(true, 0.);
    let prepared = fixture.prepared.as_ref().unwrap();
    let destination = fixture._temp.path().join("timeline-export");
    let poses = frame_poses(prepared, 0.5, Some(0.75));
    let scene = export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        Some(&poses),
        || false,
    )
    .unwrap();
    let text = std::fs::read_to_string(scene).unwrap();
    let name = deformed_name(fixture.shape);

    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    let deformed = read_ply(&destination.join(&name));
    let positions = positions(&deformed);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(positions[0], [half, half, 0.]);
    assert_position(positions[1], [-half, half, 0.]);
    assert_position(positions[2], [0.5 * (half + 1.), 0.5 * half, 0.]);
}

#[test]
fn sequence_frames_write_distinct_deformed_plys() {
    let fixture = fixture(true, 0.);
    let prepared = fixture.prepared.as_ref().unwrap();
    let job = fixture._temp.path().join("sequence");
    let sequence = SequenceExport::prepare(&fixture.snapshot, &fixture.store, &job, || false)
        .expect("sequence prepares");

    let first = sequence
        .write_frame(0, &frame_poses(prepared, 0.0, None))
        .unwrap();
    let second = sequence
        .write_frame(1, &frame_poses(prepared, 0.5, None))
        .unwrap();

    let first_name = frame_deformed_name(0, fixture.shape);
    let second_name = frame_deformed_name(1, fixture.shape);
    assert!(job.join(&first_name).is_file(), "{first_name}");
    assert!(job.join(&second_name).is_file(), "{second_name}");
    assert_ne!(
        std::fs::read(job.join(&first_name)).unwrap(),
        std::fs::read(job.join(&second_name)).unwrap()
    );
    let first_text = std::fs::read_to_string(first).unwrap();
    let second_text = std::fs::read_to_string(second).unwrap();
    assert!(
        first_text.contains(&format!("\"{first_name}\"")),
        "{first_text}"
    );
    assert!(
        second_text.contains(&format!("\"{second_name}\"")),
        "{second_text}"
    );
    let first_positions = positions(&read_ply(&job.join(&first_name)));
    let second_positions = positions(&read_ply(&job.join(&second_name)));
    assert_position(first_positions[0], [1., 0., 0.]);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_position(second_positions[0], [half, half, 0.]);
}
