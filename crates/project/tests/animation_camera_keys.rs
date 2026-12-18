use project::math::Mat4;
use project::*;
use sha2::{Digest, Sha256};
use std::io::Cursor;

const FPS: u32 = 24;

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

fn timeline_bytes() -> Vec<u8> {
    serde_json::to_vec(&AnimationTimeline {
        format: 1,
        fps: FPS,
        duration_seconds: 0.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Camera".into(),
            placements: Vec::new(),
        }],
    })
    .unwrap()
}

fn camera_node(binding: &str, fov: f64, pose: Mat4) -> Node {
    let mut node = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [fov])],
            pose: Some(CameraPose {
                start: pose.0,
                end: pose.0,
            }),
        },
    );
    node.animator = Some(Animator {
        binding: binding.into(),
    });
    node
}

struct Fixture {
    _temp: tempfile::TempDir,
    session: ProjectSession,
    timeline: AssetId,
    camera: NodeId,
    scene: SceneId,
    original_timeline_sha: String,
}

fn fixture_with_camera(camera: Node) -> Fixture {
    fixture_with_extra_nodes(camera, Vec::new())
}

fn fixture_with_extra_nodes(camera: Node, extra_nodes: Vec<Node>) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let timeline = AssetId::new();
    let mut document = ProjectDocument::new("Camera keys");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let camera_id = camera.id;
    if matches!(
        camera.data,
        NodeKind::Entity {
            entity: EntityKind::Camera,
            ..
        }
    ) {
        scene.options.push(camera_id);
        scene.render_camera = Some(camera_id);
    } else if let NodeKind::Scope { children, .. } =
        &mut scene.nodes.get_mut(&scene.world).unwrap().data
    {
        children.push(camera_id);
    }
    scene.nodes.insert(camera_id, camera);
    for node in extra_nodes {
        scene.nodes.insert(node.id, node);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    document.folders.insert("Animations".into());
    document.assets.insert(
        timeline,
        asset(
            timeline,
            "Animations/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &timeline_bytes(),
        ),
    );
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Camera keys",
        session.revision(),
    )
    .unwrap();
    let bytes = timeline_bytes();
    store
        .import_asset(
            &session.document().assets[&timeline],
            Cursor::new(bytes),
            || false,
        )
        .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let original_timeline_sha = session.document().assets[&timeline].sha256.clone();
    Fixture {
        _temp: temp,
        session,
        timeline,
        camera: camera_id,
        scene: scene_id,
        original_timeline_sha,
    }
}

fn fixture() -> Fixture {
    fixture_with_camera(camera_node(
        "Camera",
        40.0,
        Mat4::translation(1.0, 2.0, 3.0),
    ))
}

fn apply_camera(
    session: &mut ProjectSession,
    timeline: AssetId,
    binding: &str,
    operation: CameraKeyOperation,
) -> Result<ChangeSet> {
    let revision = session.revision();
    session.apply(
        &revision,
        &[Edit::EditCameraKeys {
            timeline,
            binding: binding.into(),
            operation,
        }],
    )
}

fn timeline_payload(session: &mut ProjectSession, timeline: AssetId) -> AnimationTimeline {
    let snapshot = session.snapshot_for_io().unwrap();
    let lease = snapshot.payload_by(timeline).unwrap();
    serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap()
}

fn clip_payload(session: &mut ProjectSession, clip: AssetId) -> AnimationClip {
    let snapshot = session.snapshot_for_io().unwrap();
    let lease = snapshot.payload_by(clip).unwrap();
    serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap()
}

fn only_clip(session: &ProjectSession) -> AssetId {
    let clips = session
        .document()
        .assets
        .values()
        .filter(|asset| asset.media_type == CLIP_MEDIA_TYPE)
        .map(|asset| asset.id)
        .collect::<Vec<_>>();
    assert_eq!(clips.len(), 1, "expected one camera clip: {clips:?}");
    clips[0]
}

fn key(channel: &AnimationChannel, time: f64) -> &AnimationKey {
    channel
        .keys
        .iter()
        .find(|key| (key.time_seconds - time).abs() < 1e-9)
        .unwrap_or_else(|| panic!("missing key at {time}: {channel:?}"))
}

#[test]
fn first_record_creates_a_clip_and_keys_the_base_pose_and_fov() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        original_timeline_sha,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.5 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    assert_eq!(
        session.document().assets[&clip_id].location,
        "Animations/Camera.animclip"
    );
    assert_eq!(clip.duration_seconds, 0.5 + 1.0 / f64::from(FPS));
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(key(translation, 0.5).value, vec![1.0, 2.0, 3.0]);
    let rotation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Rotation)
        .unwrap();
    assert_eq!(key(rotation, 0.5).value, vec![0.0, 0.0, 0.0, 1.0]);
    let fov = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Fov)
        .unwrap();
    assert_eq!(key(fov, 0.5).value, vec![40.0]);

    let timeline_value = timeline_payload(&mut session, timeline);
    // The empty timeline gets room for more keys, not a single frame.
    assert_eq!(timeline_value.duration_seconds, 5.0);
    assert_eq!(timeline_value.tracks[0].placements.len(), 1);
    let placement = &timeline_value.tracks[0].placements[0];
    assert_eq!(placement.clip, clip_id);
    assert_eq!(placement.start_seconds, 0.0);
    assert_eq!(placement.source_start_seconds, 0.0);
    assert_eq!(placement.duration_seconds, clip.duration_seconds);
    // A key clip holds its last key to the timeline's end.
    assert!(placement.hold);

    let edited_timeline_sha = session.document().assets[&timeline].sha256.clone();
    let edited_clip_sha = session.document().assets[&clip_id].sha256.clone();
    session.undo(&session.revision()).unwrap();
    assert_eq!(
        session.document().assets[&timeline].sha256,
        original_timeline_sha
    );
    assert!(!session.document().assets.contains_key(&clip_id));
    assert_eq!(
        timeline_payload(&mut session, timeline).tracks[0].binding,
        "Camera"
    );
    assert!(
        timeline_payload(&mut session, timeline).tracks[0]
            .placements
            .is_empty()
    );
    session.redo(&session.revision()).unwrap();
    assert_eq!(
        session.document().assets[&timeline].sha256,
        edited_timeline_sha
    );
    assert_eq!(session.document().assets[&clip_id].sha256, edited_clip_sha);
    assert_eq!(clip_payload(&mut session, clip_id), clip);
}

#[test]
fn recording_in_a_held_gap_extends_the_held_placement() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    // A second placement later on the same track leaves a held gap before it.
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::EditAnimationTimeline {
                timeline,
                operation: AnimationTimelineOperation::PlaceClip {
                    binding: Some("Camera".into()),
                    clip: clip_id,
                    start_seconds: 3.0,
                },
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.5 },
    )
    .unwrap();
    let placements = timeline_payload(&mut session, timeline).tracks[0]
        .placements
        .clone();
    assert_eq!(placements.len(), 2);
    let first = placements
        .iter()
        .find(|placement| placement.start_seconds == 0.0)
        .unwrap();
    assert!(first.hold);
    assert_eq!(first.duration_seconds, 1.5 + 1.0 / f64::from(FPS));
}

#[test]
fn recording_a_key_adds_a_missing_track_in_the_same_edit() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    // Leave the timeline without the Camera track.
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::EditAnimationTimeline {
                timeline,
                operation: AnimationTimelineOperation::RemoveTrack {
                    binding: "Camera".into(),
                },
            }],
        )
        .unwrap();
    let before = timeline_payload(&mut session, timeline);
    assert!(before.tracks.is_empty());
    // Moving a key still needs the track.
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Delete { time_seconds: 0.0 },
        )
        .is_err()
    );
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.5 },
    )
    .unwrap();
    let after = timeline_payload(&mut session, timeline);
    assert_eq!(after.tracks.len(), 1);
    assert_eq!(after.tracks[0].binding, "Camera");
    assert_eq!(after.tracks[0].placements.len(), 1);
    // One undo takes back the track and the key.
    session.undo(&session.revision()).unwrap();
    assert_eq!(timeline_payload(&mut session, timeline), before);
}

#[test]
fn recording_twice_uses_the_same_clip_and_extends_the_durations() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.5 },
    )
    .unwrap();
    assert_eq!(only_clip(&session), clip_id);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(translation.keys.len(), 2);
    assert_eq!(translation.keys[0].time_seconds, 0.0);
    assert_eq!(translation.keys[1].time_seconds, 1.5);
    assert_eq!(clip.duration_seconds, 1.5 + 1.0 / f64::from(FPS));
    let timeline_value = timeline_payload(&mut session, timeline);
    assert_eq!(timeline_value.duration_seconds, 5.0);
    assert_eq!(
        timeline_value.tracks[0].placements[0].duration_seconds,
        clip.duration_seconds
    );
}

#[test]
fn move_refuses_an_existing_destination_and_delete_removes_all_three_components() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    for time in [0.0, 1.0] {
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: time },
        )
        .unwrap();
    }
    let clip_id = only_clip(&session);
    let revision = session.revision();
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Move {
                from_seconds: 0.0,
                to_seconds: 1.0,
            },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Move {
            from_seconds: 0.0,
            to_seconds: 0.5,
        },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    for property in [
        AnimationProperty::Translation,
        AnimationProperty::Rotation,
        AnimationProperty::Fov,
    ] {
        let channel = clip
            .channels
            .iter()
            .find(|channel| channel.property == property)
            .unwrap();
        assert!(channel.keys.iter().any(|key| key.time_seconds == 0.5));
        assert!(!channel.keys.iter().any(|key| key.time_seconds == 0.0));
    }

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Delete { time_seconds: 0.5 },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    for property in [
        AnimationProperty::Translation,
        AnimationProperty::Rotation,
        AnimationProperty::Fov,
    ] {
        let channel = clip
            .channels
            .iter()
            .find(|channel| channel.property == property)
            .unwrap();
        assert!(!channel.keys.iter().any(|key| key.time_seconds == 0.5));
        assert!(channel.keys.iter().any(|key| key.time_seconds == 1.0));
    }
}

#[test]
fn recording_over_a_key_replaces_it_and_delete_of_the_last_key_removes_channels() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.25 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    // Change the camera's stored pose through the normal edit path, then
    // record the same time again.
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: fixture_camera_id(&session),
                value: LocalTransform::Matrix(Mat4::translation(9.0, 8.0, 7.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.25 },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(translation.keys.len(), 1);
    assert_eq!(key(translation, 0.25).value, vec![9.0, 8.0, 7.0]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Delete { time_seconds: 0.25 },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    assert!(clip.channels.is_empty());
    assert!(session.document().assets.contains_key(&clip_id));
    assert_eq!(
        timeline_payload(&mut session, timeline).tracks[0]
            .placements
            .len(),
        1
    );
}

fn fixture_camera_id(session: &ProjectSession) -> NodeId {
    session
        .document()
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .find(|node| {
            matches!(
                node.data,
                NodeKind::Entity {
                    entity: EntityKind::Camera,
                    ..
                }
            )
        })
        .unwrap()
        .id
}

#[test]
fn keying_a_group_at_two_times_interpolates_its_translation() {
    let mut group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    group.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let Fixture {
        _temp,
        mut session,
        timeline,
        camera: group,
        scene,
        ..
    } = fixture_with_camera(group);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: group,
                value: LocalTransform::Matrix(Mat4::translation(4.0, 0.0, 0.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();

    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(key(translation, 0.0).value, vec![0.0, 0.0, 0.0]);
    assert_eq!(key(translation, 1.0).value, vec![4.0, 0.0, 0.0]);
    for property in [AnimationProperty::Rotation, AnimationProperty::Scale] {
        let channel = clip
            .channels
            .iter()
            .find(|channel| channel.property == property)
            .unwrap();
        assert!(channel.keys.iter().any(|key| key.time_seconds == 0.0));
        assert!(channel.keys.iter().any(|key| key.time_seconds == 1.0));
    }
    assert!(
        !clip
            .channels
            .iter()
            .any(|channel| channel.property == AnimationProperty::Fov),
        "non-camera keys must not create an fov channel"
    );

    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(0.5);
    assert!(
        (frame.world_from_node[&group].0[3] - 2.0).abs() < 1e-9,
        "{frame:?}"
    );
}

#[test]
fn keying_an_object_before_its_first_move_keeps_the_parent_transform() {
    let transform = Node::new(
        "Group placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let mut shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let shape_id = shape.id;
    let group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, shape_id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![transform, shape]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: shape_id,
                value: LocalTransform::Matrix(Mat4::translation(2.0, 0.0, 0.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();

    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(0.5);
    assert!(
        (frame.world_from_node[&shape_id].0[3] - 11.0).abs() < 1e-9,
        "{frame:?}"
    );
}

#[test]
fn keying_a_group_and_its_first_child_does_not_apply_the_group_run_twice() {
    let transform = Node::new(
        "Group placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let mut shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "Shape".into(),
    });
    let shape_id = shape.id;
    let mut group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, shape_id],
            owned_object: None,
            parent_camera: None,
        },
    );
    group.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![transform, shape]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::EditAnimationTimeline {
                timeline,
                operation: AnimationTimelineOperation::AddTrack {
                    binding: "Shape".into(),
                    name: None,
                },
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Shape",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();

    let timeline_value = timeline_payload(&mut session, timeline);
    let clip_ids = timeline_value
        .tracks
        .iter()
        .flat_map(|track| track.placements.iter().map(|placement| placement.clip))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(clip_ids.len(), 2);
    let clips = clip_ids
        .into_iter()
        .map(|clip| (clip, clip_payload(&mut session, clip)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline_value, &clips);
    let frame = prepared.sample(0.0);
    assert!(
        (frame.world_from_node[&shape_id].0[3] - 10.0).abs() < 1e-9,
        "{frame:?}"
    );
}

#[test]
fn keying_a_shape_with_an_area_light_keeps_its_local_transform() {
    let transform = Node::new(
        "Placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let area = Node::new(
        "Area light",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: "diffuse".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let area_id = area.id;
    let mut shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let shape_id = shape.id;
    let group = Node::new(
        "Shape group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, area_id, shape_id],
            owned_object: Some(shape_id),
            parent_camera: None,
        },
    );
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![transform, area, shape]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(key(translation, 0.0).value, vec![10.0, 0.0, 0.0]);

    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: shape_id,
                value: LocalTransform::Matrix(Mat4::translation(2.0, 0.0, 0.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(0.5);
    assert!(
        (frame.world_from_node[&shape_id].0[3] - 6.0).abs() < 1e-9,
        "{frame:?}"
    );
    assert!(
        (frame.world_from_light[&area_id].0[3] - 6.0).abs() < 1e-9,
        "the area light left the shape: {frame:?}"
    );
    let exported = prepared.sample_export(0.5);
    let target = exported
        .targets
        .iter()
        .find(|target| target.node == shape_id)
        .unwrap();
    assert!(!target.isolate_local, "{target:?}");
    assert!((target.local.0[3] - 6.0).abs() < 1e-9, "{target:?}");
}

#[test]
fn an_objects_local_key_does_not_leak_to_following_siblings() {
    let transform = Node::new(
        "Group placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let mut first = Node::new(
        "First",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    first.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let first_id = first.id;
    let second = Node::new(
        "Second",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let second_id = second.id;
    let group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, first_id, second_id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![transform, first, second]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: first_id,
                value: LocalTransform::Matrix(Mat4::translation(2.0, 0.0, 0.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: first_id,
                value: LocalTransform::Matrix(Mat4::identity().0),
            }],
        )
        .unwrap();

    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(1.0);
    assert!(
        (frame.world_from_node[&first_id].0[3] - 12.0).abs() < 1e-9,
        "{frame:?}"
    );
    assert!(
        (frame.world_from_node[&second_id].0[3] - 10.0).abs() < 1e-9,
        "the local transform leaked to a sibling: {frame:?}"
    );
}

#[test]
fn a_group_key_includes_transforms_after_its_area_light() {
    let area = Node::new(
        "Area light",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: "diffuse".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let transform = Node::new(
        "Placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([1.0, 0.0, 0.0])),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let shape_id = shape.id;
    let area_id = area.id;
    let mut group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![area_id, transform.id, shape_id],
            owned_object: None,
            parent_camera: None,
        },
    );
    group.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let group_id = group.id;
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![area, transform, shape]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(key(translation, 0.0).value, vec![1.0, 0.0, 0.0]);

    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: group_id,
                value: LocalTransform::Matrix(Mat4::translation(3.0, 0.0, 0.0).0),
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    // Back to a transform-less group: the key must still apply at the
    // group head, including the area light, in preview and export.
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetLocalTransform {
                node: group_id,
                value: LocalTransform::Matrix(Mat4::identity().0),
            }],
        )
        .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(0.5);
    assert!(
        (frame.world_from_node[&shape_id].0[3] - 2.0).abs() < 1e-9,
        "{frame:?}"
    );
    assert!(
        (frame.world_from_light[&area_id].0[3] - 2.0).abs() < 1e-9,
        "the head area light must follow the group key: {frame:?}"
    );
    let exported = prepared.sample_export(0.5);
    let target = exported
        .targets
        .iter()
        .find(|target| target.node == group_id)
        .unwrap();
    assert_eq!(target.run_start, 0, "{target:?}");
    assert!((target.local.0[3] - 2.0).abs() < 1e-9, "{target:?}");
}

#[test]
fn an_area_light_key_stays_in_its_shapes_attribute_scope() {
    let mut area = Node::new(
        "Area light",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: "diffuse".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    area.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let area_id = area.id;
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let group = Node::new(
        "Shared light",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![area_id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture_with_extra_nodes(group, vec![area, shape]);

    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let exported = prepared.sample_export(0.0);
    let target = exported
        .targets
        .iter()
        .find(|target| target.node == area_id)
        .unwrap();
    assert!(!target.isolate_local, "{target:?}");
}

#[test]
fn a_binding_with_two_nodes_is_refused_without_changes() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        scene,
        ..
    } = fixture();
    let revision = session.revision();
    let created = session
        .apply(&revision, &[Edit::CreateCamera { scene }])
        .unwrap();
    let second = created.created[0];
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetAnimator {
                node: second,
                animator: Some(Animator {
                    binding: "Camera".into(),
                }),
                binding_override: None,
            }],
        )
        .unwrap();
    let revision = session.revision();
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: 0.0 },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn non_perspective_cameras_refuse_recording_and_keys_outside_a_placement_are_refused() {
    let mut camera = camera_node("Camera", 45.0, Mat4::identity());
    let NodeKind::Entity { implementation, .. } = &mut camera.data else {
        unreachable!()
    };
    *implementation = "orthographic".into();
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture_with_camera(camera);
    let revision = session.revision();
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: 0.0 },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);

    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let revision = session.revision();
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Delete { time_seconds: 10.0 },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn camera_keys_interpolate_translation_rotation_and_fov() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        camera,
        scene,
        ..
    } = fixture_with_camera(camera_node("Camera", 30.0, Mat4::identity()));
    for time in [0.0, 1.0] {
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: time },
        )
        .unwrap();
    }
    let clip_id = only_clip(&session);
    let mut clip = clip_payload(&mut session, clip_id);
    for channel in &mut clip.channels {
        match channel.property {
            AnimationProperty::Translation => {
                channel.keys[0].value = vec![0.0, 0.0, 0.0];
                channel.keys[1].value = vec![2.0, 0.0, 0.0];
            }
            AnimationProperty::Rotation => {
                channel.keys[0].value = vec![0.0, 0.0, 0.0, 1.0];
                channel.keys[1].value = vec![0.0, 0.0, 1.0, 0.0];
            }
            AnimationProperty::Fov => {
                channel.keys[0].value = vec![30.0];
                channel.keys[1].value = vec![60.0];
            }
            AnimationProperty::Scale => {}
            AnimationProperty::MorphWeights
            | AnimationProperty::Expression
            | AnimationProperty::Active => {}
        }
    }
    let timeline_value = timeline_payload(&mut session, timeline);
    let mut document = (*session.document()).clone();
    let mut scene_doc = document.scenes[&scene].as_ref().clone();
    scene_doc.nodes.get_mut(&camera).unwrap().animator = Some(Animator {
        binding: "Camera".into(),
    });
    document
        .scenes
        .insert(scene, std::sync::Arc::new(scene_doc));
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let frame = prepared.sample(0.5);
    assert_eq!(frame.fov_degrees[&camera], 45.0);
    let expected = Mat4::translation(1.0, 0.0, 0.0).compose(Mat4::rotation(90.0, 0.0, 0.0, 1.0));
    assert!(transform_trs::approx_eq(
        &frame.camera_to_world[&camera],
        &expected
    ));
}

#[test]
fn record_snaps_the_timeline_time_to_a_frame() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let mut edited = timeline_payload(&mut session, timeline);
    edited.duration_seconds = 2.0;
    edited.tracks[0].placements[0].start_seconds = 0.1;
    edited.tracks[0].placements[0].source_start_seconds = 0.05;
    edited.tracks[0].placements[0].duration_seconds = 0.9;
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetAnimationTimeline {
                asset: timeline,
                timeline: edited,
            }],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.5 },
    )
    .unwrap();
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    // timeline 0.5 is frame 12; clip time = 0.05 + (0.5 - 0.1)
    let expected = 0.45;
    assert!(
        translation
            .keys
            .iter()
            .any(|key| (key.time_seconds - expected).abs() < 1e-9),
        "{:?}",
        translation.keys
    );
}

fn option_camera_fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let timeline = AssetId::new();
    let mut document = ProjectDocument::new("Option camera keys");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let camera_transform = Node::new(
        "Camera transform",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([0.0, 0.0, 10.0])),
        },
    );
    let mut camera = Node::new(
        "Camera",
        NodeKind::Entity {
            entity: EntityKind::Camera,
            implementation: "perspective".into(),
            parameters: vec![Parameter::floats("fov", [40.0])],
            pose: None,
        },
    );
    camera.animator = Some(Animator {
        binding: "Camera".into(),
    });
    let camera_id = camera.id;
    scene.options.push(camera_transform.id);
    scene.options.push(camera_id);
    scene.nodes.insert(camera_transform.id, camera_transform);
    scene.nodes.insert(camera_id, camera);
    scene.render_camera = Some(camera_id);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    document.folders.insert("Animations".into());
    document.assets.insert(
        timeline,
        asset(
            timeline,
            "Animations/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &timeline_bytes(),
        ),
    );
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Option camera keys",
        session.revision(),
    )
    .unwrap();
    let bytes = timeline_bytes();
    store
        .import_asset(
            &session.document().assets[&timeline],
            Cursor::new(bytes),
            || false,
        )
        .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let original_timeline_sha = session.document().assets[&timeline].sha256.clone();
    Fixture {
        _temp: temp,
        session,
        timeline,
        camera: camera_id,
        scene: scene_id,
        original_timeline_sha,
    }
}

#[test]
fn a_pose_less_camera_records_its_local_trs_and_animates_in_world_space() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        camera,
        scene,
        ..
    } = option_camera_fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(key(translation, 0.0).value, vec![0.0, 0.0, -10.0]);

    let timeline_value = timeline_payload(&mut session, timeline);
    let document = session.document();
    let view = document.scene_view(Some(scene)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline_value,
        &std::collections::BTreeMap::from([(clip_id, clip)]),
    );
    let base = PreparedAnimation::prepare(
        &view,
        &AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 0.0,
            tracks: Vec::new(),
        },
        &std::collections::BTreeMap::new(),
    );
    let sampled = prepared.sample(0.0);
    assert!(transform_trs::approx_eq(
        &sampled.camera_to_world[&camera],
        &base.base_frame().camera_to_world[&camera]
    ));
    let expected = Mat4::translation(0.0, 0.0, -10.0);
    assert!(transform_trs::approx_eq(
        &sampled.camera_to_world[&camera],
        &expected
    ));
}

#[test]
fn editing_a_shared_camera_clip_duplicates_it_for_the_target_placement() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let original_clip = only_clip(&session);
    let original_sha = session.document().assets[&original_clip].sha256.clone();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[
                Edit::EditAnimationTimeline {
                    timeline,
                    operation: AnimationTimelineOperation::AddTrack {
                        binding: "Actor".into(),
                        name: None,
                    },
                },
                Edit::EditAnimationTimeline {
                    timeline,
                    operation: AnimationTimelineOperation::PlaceClip {
                        binding: Some("Actor".into()),
                        clip: original_clip,
                        start_seconds: 0.0,
                    },
                },
            ],
        )
        .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    assert_eq!(
        session.document().assets[&original_clip].sha256,
        original_sha
    );
    let clips = session
        .document()
        .assets
        .values()
        .filter(|asset| asset.media_type == CLIP_MEDIA_TYPE)
        .map(|asset| asset.id)
        .collect::<Vec<_>>();
    assert_eq!(clips.len(), 2, "{clips:?}");
    let copy = *clips.iter().find(|id| **id != original_clip).unwrap();
    let edited = timeline_payload(&mut session, timeline);
    let camera_track = edited
        .tracks
        .iter()
        .find(|track| track.binding == "Camera")
        .unwrap();
    let actor_track = edited
        .tracks
        .iter()
        .find(|track| track.binding == "Actor")
        .unwrap();
    assert_eq!(camera_track.placements[0].clip, copy);
    assert_eq!(actor_track.placements[0].clip, original_clip);
    let copy_clip = clip_payload(&mut session, copy);
    let translation = copy_clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert!(translation.keys.iter().any(|key| key.time_seconds == 1.0));
    let original = clip_payload(&mut session, original_clip);
    let translation = original
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert!(!translation.keys.iter().any(|key| key.time_seconds == 1.0));

    session.undo(&session.revision()).unwrap();
    let restored = timeline_payload(&mut session, timeline);
    let camera_track = restored
        .tracks
        .iter()
        .find(|track| track.binding == "Camera")
        .unwrap();
    assert_eq!(camera_track.placements[0].clip, original_clip);
    assert!(!session.document().assets.contains_key(&copy));
    session.redo(&session.revision()).unwrap();
    assert!(session.document().assets.contains_key(&copy));
}

fn trim_single_placement(session: &mut ProjectSession, timeline: AssetId) {
    let mut edited = timeline_payload(session, timeline);
    edited.duration_seconds = 2.0;
    edited.tracks[0].placements[0].start_seconds = 0.5;
    edited.tracks[0].placements[0].source_start_seconds = 0.25;
    edited.tracks[0].placements[0].duration_seconds = 0.75;
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetAnimationTimeline {
                asset: timeline,
                timeline: edited,
            }],
        )
        .unwrap();
}

#[test]
fn record_before_a_single_trimmed_placement_is_refused() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    trim_single_placement(&mut session, timeline);
    let revision = session.revision();
    // clip time would be 0.0, inside the clip but before the visible placement
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: 0.25 },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn delete_at_a_frame_without_a_key_is_refused_without_a_history_step() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    let revision = session.revision();
    assert!(
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Delete { time_seconds: 0.5 },
        )
        .is_err()
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn keys_left_off_the_grid_by_an_fps_change_can_still_be_moved_and_deleted() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    for time in [1.0 / 24.0, 1.0] {
        apply_camera(
            &mut session,
            timeline,
            "Camera",
            CameraKeyOperation::Record { time_seconds: time },
        )
        .unwrap();
    }
    let mut edited = timeline_payload(&mut session, timeline);
    edited.fps = 30;
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[Edit::SetAnimationTimeline {
                asset: timeline,
                timeline: edited,
            }],
        )
        .unwrap();
    // The diamond reports the exact stored time, which is not a 30 fps frame.
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Move {
            from_seconds: 1.0 / 24.0,
            to_seconds: 0.5,
        },
    )
    .unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Delete { time_seconds: 0.5 },
    )
    .unwrap();
    let clip_id = only_clip(&session);
    let clip = clip_payload(&mut session, clip_id);
    let translation = clip
        .channels
        .iter()
        .find(|channel| channel.property == AnimationProperty::Translation)
        .unwrap();
    assert_eq!(translation.keys.len(), 1, "{:?}", translation.keys);
    assert!((translation.keys[0].time_seconds - 1.0).abs() < 1e-9);
}

#[test]
fn a_posed_camera_under_an_option_transform_keeps_its_world_pose() {
    let mut document = ProjectDocument::new("Posed option camera");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let transform = Node::new(
        "Camera transform",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([0.0, 0.0, 10.0])),
        },
    );
    let pose = Mat4::translation(1.0, 2.0, 3.0);
    let camera = camera_node("Camera", 40.0, pose);
    let camera_id = camera.id;
    scene.options.push(transform.id);
    scene.options.push(camera_id);
    scene.nodes.insert(transform.id, transform);
    scene.nodes.insert(camera_id, camera);
    scene.render_camera = Some(camera_id);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    document.validate().unwrap();
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 0.0,
            tracks: Vec::new(),
        },
        &std::collections::BTreeMap::new(),
    );
    // Static evaluation and export use the stored pose as camera-to-world.
    assert!(transform_trs::approx_eq(
        &prepared.base_frame().camera_to_world[&camera_id],
        &pose
    ));
}

#[test]
fn recording_after_a_save_updates_the_saved_clip() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 0.0 },
    )
    .unwrap();
    let mut store = FolderStore::open(&_temp.path().join("project")).unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    apply_camera(
        &mut session,
        timeline,
        "Camera",
        CameraKeyOperation::Record { time_seconds: 1.0 },
    )
    .unwrap();
    let id = only_clip(&session);
    let clip = clip_payload(&mut session, id);
    assert_eq!(clip.channels[0].keys.len(), 2, "{clip:?}");
}

#[test]
fn a_camera_refuses_active_keys() {
    let mut fixture = fixture_with_camera(camera_node("Camera", 45.0, Mat4::identity()));
    let error = apply_camera(
        &mut fixture.session,
        fixture.timeline,
        "Camera",
        CameraKeyOperation::RecordActive { time_seconds: 0.0 },
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("a camera cannot take active keys"),
        "{error}"
    );
}
