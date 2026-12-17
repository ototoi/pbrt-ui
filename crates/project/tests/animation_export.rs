use project::math::Mat4;
use project::*;
use std::collections::BTreeMap;

fn key(time_seconds: f64, value: Vec<f64>) -> AnimationKey {
    AnimationKey {
        time_seconds,
        value,
        in_tangent: None,
        out_tangent: None,
    }
}

fn clip(channels: Vec<AnimationChannel>) -> AnimationClip {
    AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels,
    }
}

fn channel(property: AnimationProperty, keys: Vec<AnimationKey>) -> AnimationChannel {
    AnimationChannel {
        target_path: Vec::new(),
        property,
        expression: None,
        interpolation: AnimationInterpolation::Linear,
        keys,
    }
}

fn asset(id: AssetId, location: &str, media_type: &str) -> Asset {
    Asset {
        id,
        location: location.into(),
        media_type: media_type.into(),
        sha256: "0".repeat(64),
        size: 0,
        origin: None,
        references: Vec::new(),
    }
}

#[test]
fn sample_export_locals_and_camera_match_sample() {
    let mut document = ProjectDocument::new("export frames");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();

    let transform = Node::new(
        "Placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let shape = Node::new(
        "Sphere",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    let mut actor = Node::new(
        "Actor",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    actor.animator = Some(Animator {
        binding: "Actor".into(),
    });
    let actor_id = actor.id;
    let transform_id = transform.id;
    scene.nodes.insert(transform.id, transform);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(actor.id, actor);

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

    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(actor_id);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let actor_clip_id = AssetId::new();
    let camera_clip_id = AssetId::new();
    document.assets.insert(
        actor_clip_id,
        asset(actor_clip_id, "Animation/Actor.animclip", CLIP_MEDIA_TYPE),
    );
    document.assets.insert(
        camera_clip_id,
        asset(camera_clip_id, "Animation/Camera.animclip", CLIP_MEDIA_TYPE),
    );
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![
            AnimationTrack {
                name: None,
                binding: "Actor".into(),
                placements: vec![AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: actor_clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            },
            AnimationTrack {
                name: None,
                binding: "Camera".into(),
                placements: vec![AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: camera_clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            },
        ],
    };
    let clips = BTreeMap::from([
        (
            actor_clip_id,
            clip(vec![channel(
                AnimationProperty::Translation,
                vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
            )]),
        ),
        (
            camera_clip_id,
            clip(vec![
                channel(
                    AnimationProperty::Translation,
                    vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
                ),
                channel(
                    AnimationProperty::Fov,
                    vec![key(0.0, vec![30.0]), key(1.0, vec![60.0])],
                ),
            ]),
        ),
    ]);

    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &clips);
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    let sampled = prepared.sample(0.5);
    let exported = prepared.sample_export(0.5);

    let target = exported
        .targets
        .iter()
        .find(|target| target.scope == actor_id)
        .expect("actor export target");
    assert_eq!(target.transform_ids, vec![transform_id]);
    assert_eq!(target.local, sampled.world_from_node[&actor_id]);
    assert_eq!(
        exported.camera_to_world,
        sampled.camera_to_world[&camera_id]
    );
    assert_eq!(exported.fov_degrees, sampled.fov_degrees[&camera_id]);
    assert_eq!(exported.fov_degrees, 45.0);
}

#[test]
fn a_transform_run_shared_by_inactive_targets_is_exported_once() {
    let mut document = ProjectDocument::new("shared run");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let transform = Node::new(
        "Placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let mut shape = Node::new(
        "Sphere",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "Sphere".into(),
    });
    let mut actor = Node::new(
        "Actor",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    actor.animator = Some(Animator {
        binding: "Actor".into(),
    });
    let actor_id = actor.id;
    let transform_id = transform.id;
    scene.nodes.insert(transform.id, transform);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(actor.id, actor);
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(actor_id);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let clip_id = AssetId::new();
    document
        .assets
        .insert(clip_id, asset(clip_id, "Move.animclip", CLIP_MEDIA_TYPE));
    // Both placements start later, so neither is active at t = 0.
    let track = |binding: &str| AnimationTrack {
        name: None,
        binding: binding.into(),
        placements: vec![AnimationPlacement {
            id: uuid::Uuid::new_v4(),
            clip: clip_id,
            start_seconds: 0.5,
            source_start_seconds: 0.0,
            duration_seconds: 0.5,
            hold: false,
        }],
    };
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![track("Actor"), track("Sphere")],
    };
    let clips = BTreeMap::from([(
        clip_id,
        clip(vec![channel(
            AnimationProperty::Translation,
            vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
        )]),
    )]);
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &clips);
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    let exported = prepared.sample_export(0.0);
    let writers = exported
        .targets
        .iter()
        .filter(|target| target.transform_ids.first() == Some(&transform_id))
        .count();
    assert_eq!(writers, 1, "{:?}", exported.targets);
}
