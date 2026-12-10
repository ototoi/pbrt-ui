mod common;
use common::*;
use project::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;

fn scope(label: &str, children: Vec<NodeId>) -> Node {
    Node::new(
        label,
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children,
            owned_object: None,
            parent_camera: None,
        },
    )
}

fn translate(v: [f64; 3]) -> Node {
    Node::new(
        "Translate",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate(v)),
        },
    )
}

struct Rig {
    _temp: tempfile::TempDir,
    session: ProjectSession,
    timeline: AssetId,
    group: NodeId,
    armature: NodeId,
}

/// Rig > Armature > Hips > Hair > Tip, the hair bone pointing sideways
/// along +x, so gravity swings it down.
fn rig() -> Rig {
    rig_lasting(1.0)
}

fn rig_lasting(duration_seconds: f64) -> Rig {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("Spring bake");
    let tip_offset = translate([0.2, 0.0, 0.0]);
    let tip = scope("Tip", vec![tip_offset.id]);
    let hair_offset = translate([0.0, 1.0, 0.0]);
    let hair = scope("Hair", vec![hair_offset.id, tip.id]);
    let hips = scope("Hips", vec![hair.id]);
    let armature = scope("Armature", vec![hips.id]);
    let mut group = scope("Rig", vec![armature.id]);
    group.animator = Some(Animator {
        binding: "Rig".into(),
    });
    let joint = |node| SpringJoint {
        node,
        hit_radius: 0.0,
        stiffness: 0.0,
        gravity_power: 1.0,
        gravity_dir: [0.0, -1.0, 0.0],
        drag_force: 0.4,
    };
    group.vrm = Some(Vrm {
        spec_version: "1.0".into(),
        humanoid: BTreeMap::from([("hips".into(), hips.id)]),
        meta: VrmMeta::default(),
        expressions: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
        spring_bone: Some(VrmSpringBone {
            colliders: Vec::new(),
            collider_groups: Vec::new(),
            springs: vec![Spring {
                name: Some("hair".into()),
                joints: vec![joint(hair.id), joint(tip.id)],
                collider_groups: Vec::new(),
                center: None,
            }],
        }),
        node_constraints: Vec::new(),
    });
    let (group_id, armature_id) = (group.id, armature.id);
    append_world(&mut document, group);
    let scene = scene_mut(&mut document);
    for node in [armature, hips, hair, hair_offset, tip, tip_offset] {
        scene.nodes.insert(node.id, node);
    }
    let timeline = AssetId::new();
    let bytes = serde_json::to_vec(&AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds,
        tracks: Vec::new(),
    })
    .unwrap();
    document.assets.insert(
        timeline,
        Asset {
            id: timeline,
            location: "Shot.timeline".into(),
            media_type: TIMELINE_MEDIA_TYPE.into(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            origin: None,
            references: Vec::new(),
        },
    );
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let path = temp.path().join("project");
    let mut store = FolderStore::create(
        &path,
        session.document().id,
        "Spring bake",
        session.revision(),
    )
    .unwrap();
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
        .enable_temporary_payload_staging(&path.join("Assets"))
        .unwrap();
    Rig {
        _temp: temp,
        session,
        timeline,
        group: group_id,
        armature: armature_id,
    }
}

fn payload<T: serde::de::DeserializeOwned>(session: &mut ProjectSession, id: AssetId) -> T {
    let snapshot = session.snapshot_for_io().unwrap();
    let lease = snapshot.payload_by(id).unwrap();
    serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap()
}

fn bake(rig: &mut Rig) {
    let revision = rig.session.revision();
    rig.session
        .apply(
            &revision,
            &[Edit::BakeSpringBones {
                timeline: rig.timeline,
                group: rig.group,
            }],
        )
        .unwrap();
}

fn armature_binding(rig: &Rig) -> Option<String> {
    scene(rig.session.document()).nodes[&rig.armature]
        .animator
        .as_ref()
        .map(|animator| animator.binding.clone())
}

#[test]
fn baking_puts_the_swing_on_its_own_track_and_rebaking_reuses_the_clip() {
    let mut rig = rig();
    bake(&mut rig);
    assert_eq!(armature_binding(&rig).as_deref(), Some("Rig.springs"));
    let timeline: AnimationTimeline = payload(&mut rig.session, rig.timeline);
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.binding == "Rig.springs")
        .unwrap();
    let [placement] = track.placements.as_slice() else {
        panic!("one placement: {:?}", track.placements)
    };
    let clip: AnimationClip = payload(&mut rig.session, placement.clip);
    let [channel] = clip.channels.as_slice() else {
        panic!("one channel: {:?}", clip.channels)
    };
    assert_eq!(channel.target_path, ["Hips", "Hair"]);
    assert_eq!(channel.property, AnimationProperty::Rotation);
    assert_eq!(channel.keys.len(), 25);
    // By the end the sideways bone hangs well below horizontal.
    let q = &channel.keys.last().unwrap().value;
    let tail = math::Mat4::rotation(
        2.0 * q[3].clamp(-1.0, 1.0).acos().to_degrees(),
        q[0],
        q[1],
        q[2],
    )
    .transform_point([0.2, 0.0, 0.0]);
    assert!(tail[1] < -0.1, "tail {tail:?}");

    let assets = rig.session.document().assets.len();
    bake(&mut rig);
    let again: AnimationTimeline = payload(&mut rig.session, rig.timeline);
    let track = again
        .tracks
        .iter()
        .find(|track| track.binding == "Rig.springs")
        .unwrap();
    assert_eq!(track.placements.len(), 1);
    assert_eq!(track.placements[0].clip, placement.clip);
    assert_eq!(rig.session.document().assets.len(), assets);
}

#[test]
fn undoing_a_bake_removes_the_track_clip_and_animator() {
    let mut rig = rig();
    let assets = rig.session.document().assets.len();
    bake(&mut rig);
    let revision = rig.session.revision();
    rig.session.undo(&revision).unwrap();
    assert_eq!(armature_binding(&rig), None);
    assert_eq!(rig.session.document().assets.len(), assets);
    let timeline: AnimationTimeline = payload(&mut rig.session, rig.timeline);
    assert!(timeline.tracks.is_empty());
}

#[test]
fn a_group_without_springs_is_refused() {
    let mut rig = rig();
    let revision = rig.session.revision();
    let armature = rig.armature;
    let error = rig
        .session
        .apply(
            &revision,
            &[Edit::BakeSpringBones {
                timeline: rig.timeline,
                group: armature,
            }],
        )
        .unwrap_err();
    assert!(error.to_string().contains("Animator"), "{error}");
}

#[test]
fn a_timeline_between_frames_is_baked_to_its_exact_end() {
    let mut rig = rig_lasting(1.01);
    bake(&mut rig);
    let timeline: AnimationTimeline = payload(&mut rig.session, rig.timeline);
    assert_eq!(timeline.duration_seconds, 1.01);
    let placement = &timeline.tracks[0].placements[0];
    assert_eq!(placement.duration_seconds, 1.01);
    let clip: AnimationClip = payload(&mut rig.session, placement.clip);
    assert_eq!(clip.duration_seconds, 1.01);
    let keys = &clip.channels[0].keys;
    // Frames 0..=24, then the end at 1.01.
    assert_eq!(keys.len(), 26);
    assert_eq!(keys.last().unwrap().time_seconds, 1.01);
}

#[test]
fn a_spring_whose_joint_another_track_rotates_is_left_out() {
    let rig = rig();
    let document = rig.session.document();
    let view = document.scene_view(document.default_scene).unwrap();
    let clip = AssetId::new();
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            binding: "Rig".into(),
            name: None,
            placements: vec![AnimationPlacement {
                id: uuid::Uuid::new_v4(),
                clip,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
            }],
        }],
    };
    let clips = BTreeMap::from([(
        clip,
        AnimationClip {
            format: 1,
            duration_seconds: 1.0,
            default_binding: None,
            channels: vec![AnimationChannel {
                target_path: vec!["Armature".into(), "Hips".into(), "Hair".into()],
                property: AnimationProperty::Rotation,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![AnimationKey {
                    time_seconds: 0.0,
                    value: vec![0.0, 0.0, 0.0, 1.0],
                    in_tangent: None,
                    out_tangent: None,
                }],
            }],
        },
    )]);
    let error = spring_bone::bake(&view, &timeline, &clips, rig.group, "Rig.springs").unwrap_err();
    assert!(error.to_string().contains("another track"), "{error}");
}
