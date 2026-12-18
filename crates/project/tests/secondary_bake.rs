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
            &[Edit::BakeSecondaryMotion {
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
    assert_eq!(armature_binding(&rig).as_deref(), Some("Rig.secondary"));
    let timeline: AnimationTimeline = payload(&mut rig.session, rig.timeline);
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.binding == "Rig.secondary")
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
        .find(|track| track.binding == "Rig.secondary")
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
            &[Edit::BakeSecondaryMotion {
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
                hold: false,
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
    let error =
        secondary_motion::bake(&view, &timeline, &clips, rig.group, "Rig.secondary").unwrap_err();
    assert!(error.to_string().contains("another track"), "{error}");
}

/// Group "Rig" > Armature > {Leader, Follower > Hair > Tip}: Follower copies
/// Leader's rotation, Hair hangs sideways from Follower with gravity, and a
/// clip on "Rig" turns Leader `degrees` about z.
fn constrained_rig(
    with_spring: bool,
    degrees: f64,
) -> (
    ProjectDocument,
    NodeId,
    AnimationTimeline,
    BTreeMap<AssetId, AnimationClip>,
    NodeId,
    NodeId,
) {
    let mut document = ProjectDocument::new("Constraints");
    let tip_offset = translate([0.2, 0.0, 0.0]);
    let tip = scope("Tip", vec![tip_offset.id]);
    let hair_offset = translate([0.0; 3]);
    let hair = scope("Hair", vec![hair_offset.id, tip.id]);
    let follower_offset = translate([0.0; 3]);
    let follower = scope("Follower", vec![follower_offset.id, hair.id]);
    let leader_offset = translate([0.0; 3]);
    let leader = scope("Leader", vec![leader_offset.id]);
    let armature = scope("Armature", vec![leader.id, follower.id]);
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
        drag_force: 0.6,
    };
    group.vrm = Some(Vrm {
        spec_version: "1.0".into(),
        humanoid: BTreeMap::from([("hips".into(), armature.id)]),
        meta: VrmMeta::default(),
        expressions: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
        spring_bone: with_spring.then(|| VrmSpringBone {
            colliders: Vec::new(),
            collider_groups: Vec::new(),
            springs: vec![Spring {
                name: None,
                joints: vec![joint(hair.id), joint(tip.id)],
                collider_groups: Vec::new(),
                center: None,
            }],
        }),
        node_constraints: vec![NodeConstraint {
            node: follower.id,
            source: leader.id,
            kind: NodeConstraintKind::Rotation,
            weight: 1.0,
        }],
    });
    let (group_id, hair_id, follower_id) = (group.id, hair.id, follower.id);
    append_world(&mut document, group);
    let scene = scene_mut(&mut document);
    for node in [
        armature,
        leader,
        leader_offset,
        follower,
        follower_offset,
        hair,
        hair_offset,
        tip,
        tip_offset,
    ] {
        scene.nodes.insert(node.id, node);
    }
    let clip = AssetId::new();
    // Clips are read from `clips`; the timeline only needs the asset listed.
    document.assets.insert(
        clip,
        Asset {
            id: clip,
            location: "Turn.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let half = degrees.to_radians() / 2.0;
    let turned = vec![0.0, 0.0, half.sin(), half.cos()];
    let key = |time_seconds| AnimationKey {
        time_seconds,
        value: turned.clone(),
        in_tangent: None,
        out_tangent: None,
    };
    let clips = BTreeMap::from([(
        clip,
        AnimationClip {
            format: 1,
            duration_seconds: 2.0,
            default_binding: None,
            channels: vec![AnimationChannel {
                target_path: vec!["Armature".into(), "Leader".into()],
                property: AnimationProperty::Rotation,
                expression: None,
                interpolation: AnimationInterpolation::Linear,
                keys: vec![key(0.0), key(2.0)],
            }],
        },
    )]);
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 2.0,
        tracks: vec![AnimationTrack {
            binding: "Rig".into(),
            name: None,
            placements: vec![AnimationPlacement {
                id: uuid::Uuid::new_v4(),
                clip,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 2.0,
                hold: false,
            }],
        }],
    };
    (document, group_id, timeline, clips, follower_id, hair_id)
}

fn last_rotation(clip: &AnimationClip, path: &[&str]) -> [f64; 4] {
    let channel = clip
        .channels
        .iter()
        .find(|channel| channel.target_path == path)
        .unwrap_or_else(|| panic!("no channel {path:?}"));
    let v = &channel.keys.last().unwrap().value;
    [v[0], v[1], v[2], v[3]]
}

fn turns(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let angle = 2.0 * q[3].clamp(-1.0, 1.0).acos().to_degrees();
    math::Mat4::rotation(angle, q[0], q[1], q[2]).transform_point(v)
}

#[test]
fn a_constraint_bakes_its_source_turn() {
    let (document, group, timeline, clips, _, _) = constrained_rig(false, 90.0);
    let view = document.scene_view(document.default_scene).unwrap();
    let baked = secondary_motion::bake(&view, &timeline, &clips, group, "Rig.secondary").unwrap();
    let follower = turns(last_rotation(&baked.clip, &["Follower"]), [1.0, 0.0, 0.0]);
    assert!((follower[1] - 1.0).abs() < 1e-9, "{follower:?}");
}

#[test]
fn a_spring_below_a_constrained_node_hangs_in_its_turned_frame() {
    let (document, group, timeline, clips, _, _) = constrained_rig(true, 45.0);
    let view = document.scene_view(document.default_scene).unwrap();
    let baked = secondary_motion::bake(&view, &timeline, &clips, group, "Rig.secondary").unwrap();
    eprintln!("skipped {:?}", baked.skipped);
    for c in &baked.clip.channels {
        eprintln!(
            "{:?} {:?} {:?}",
            c.target_path,
            c.keys[1].value,
            c.keys.last().unwrap().value
        );
    }
    // Follower turns 45° about z; the hair hangs to world -y, which in
    // Follower's frame is (-0.71, -0.71, 0). Without the turned frame it
    // would read (0, -1, 0).
    let hair = turns(
        last_rotation(&baked.clip, &["Follower", "Hair"]),
        [1.0, 0.0, 0.0],
    );
    assert!(
        hair[0] < -0.6 && hair[1] < -0.6,
        "hair in Follower's frame: {hair:?}"
    );
}

#[test]
fn a_partly_baked_group_lists_what_it_left_out() {
    // Another track rotates the spring's joint: the spring is left out, but
    // the constraint is still baked, and the skip is reported.
    let (document, group, timeline, mut clips, _, _) = constrained_rig(true, 45.0);
    let clip = clips.values_mut().next().unwrap();
    let mut hair = clip.channels[0].clone();
    hair.target_path = vec!["Armature".into(), "Follower".into(), "Hair".into()];
    clip.channels.push(hair);
    let view = document.scene_view(document.default_scene).unwrap();
    let baked = secondary_motion::bake(&view, &timeline, &clips, group, "Rig.secondary").unwrap();
    assert!(
        baked
            .clip
            .channels
            .iter()
            .any(|c| c.target_path.last().unwrap() == "Follower"),
        "{:?}",
        baked.clip.channels
    );
    assert!(
        baked
            .skipped
            .iter()
            .any(|skip| skip.contains("another track")),
        "{:?}",
        baked.skipped
    );
}
