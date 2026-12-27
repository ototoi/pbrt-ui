use pbrt_io::{ExportFrame, ExportTarget, FramePoses, SequenceExport};
use project::math::Mat4;
use project::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;

fn key(time_seconds: f64, value: Vec<f64>) -> AnimationKey {
    AnimationKey {
        time_seconds,
        value,
        in_tangent: None,
        out_tangent: None,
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

fn clip(channels: Vec<AnimationChannel>) -> AnimationClip {
    AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels,
    }
}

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

struct Fixture {
    _temp: tempfile::TempDir,
    snapshot: ProjectSnapshot,
    store: ProjectStore,
    prepared: PreparedAnimation,
    actor: NodeId,
    shape: NodeId,
    camera: Option<NodeId>,
}

fn fixture(area_light: bool, camera: bool, static_shape: bool) -> Fixture {
    fixture_full(area_light, camera, static_shape, false, false)
}

fn fixture_full(
    area_light: bool,
    camera: bool,
    static_shape: bool,
    shape_animation: bool,
    attach_to_camera: bool,
) -> Fixture {
    fixture_full_ext(
        area_light,
        camera,
        static_shape,
        shape_animation,
        attach_to_camera,
        false,
    )
}

fn fixture_full_ext(
    area_light: bool,
    camera: bool,
    static_shape: bool,
    shape_animation: bool,
    attach_to_camera: bool,
    separate_animated_target: bool,
) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("sequence export");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();

    let transform = Node::new(
        "Actor placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([10.0, 0.0, 0.0])),
        },
    );
    let mut shape = Node::new(
        "Actor sphere",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    if shape_animation {
        shape.animator = Some(Animator {
            binding: "Shape".into(),
        });
    }
    let mut actor_children = vec![transform.id];
    if area_light {
        let area = Node::new(
            "Actor area light",
            NodeKind::Entity {
                entity: EntityKind::AreaLight,
                implementation: "diffuse".into(),
                parameters: vec![Parameter::floats("L", [1.0, 1.0, 1.0])],
                pose: None,
            },
        );
        actor_children.push(area.id);
        scene.nodes.insert(area.id, area);
    }
    actor_children.push(shape.id);
    let mut actor = Node::new(
        "Actor",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: actor_children,
            owned_object: None,
            parent_camera: None,
        },
    );
    actor.animator = Some(Animator {
        binding: "Actor".into(),
    });
    let actor_id = actor.id;
    let shape_id = shape.id;
    scene.nodes.insert(transform.id, transform);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(actor.id, actor);

    let camera_id = camera.then(|| {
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
        let id = camera.id;
        scene.options.push(id);
        scene.render_camera = Some(id);
        scene.nodes.insert(id, camera);
        id
    });
    if attach_to_camera
        && let NodeKind::Scope { parent_camera, .. } =
            &mut scene.nodes.get_mut(&actor_id).unwrap().data
    {
        *parent_camera = camera_id;
    }

    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(actor_id);
    let mut separate_target_id = None;
    if static_shape {
        let static_transform = Node::new(
            "Static placement",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Translate([
                    5.0, 0.0, 0.0,
                ])),
            },
        );
        let mut static_shape = Node::new(
            "Static sphere",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: vec![Parameter::floats("radius", [0.5])],
                pose: None,
            },
        );
        if separate_animated_target {
            static_shape.animator = Some(Animator {
                binding: "StaticTarget".into(),
            });
            separate_target_id = Some(static_shape.id);
        }
        if separate_animated_target {
            let scope = Node::new(
                "Separate animated target",
                NodeKind::Scope {
                    scope: ScopeKind::Attribute,
                    children: vec![static_transform.id, static_shape.id],
                    owned_object: None,
                    parent_camera: None,
                },
            );
            children.push(scope.id);
            scene.nodes.insert(scope.id, scope);
        } else {
            children.push(static_transform.id);
            children.push(static_shape.id);
        }
        scene.nodes.insert(static_transform.id, static_transform);
        scene.nodes.insert(static_shape.id, static_shape);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let actor_clip_id = AssetId::new();
    let actor_clip = clip(vec![channel(
        AnimationProperty::Translation,
        vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
    )]);
    let mut payloads = BTreeMap::new();
    let bytes = serde_json::to_vec(&actor_clip).unwrap();
    document.assets.insert(
        actor_clip_id,
        asset_record(
            actor_clip_id,
            "Animation/Actor.animclip",
            CLIP_MEDIA_TYPE,
            &bytes,
        ),
    );
    payloads.insert(actor_clip_id, bytes);
    let mut clips = BTreeMap::from([(actor_clip_id, actor_clip)]);
    let mut tracks = vec![AnimationTrack {
        name: None,
        binding: "Actor".into(),
        placements: vec![AnimationPlacement {
            id: Default::default(),
            clip: actor_clip_id,
            start_seconds: 0.0,
            source_start_seconds: 0.0,
            duration_seconds: 1.0,
            hold: false,
        }],
    }];
    if shape_animation {
        let shape_clip_id = AssetId::new();
        let shape_clip = clip(vec![channel(
            AnimationProperty::Translation,
            vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![0.0, 2.0, 0.0])],
        )]);
        let bytes = serde_json::to_vec(&shape_clip).unwrap();
        document.assets.insert(
            shape_clip_id,
            asset_record(
                shape_clip_id,
                "Animation/Shape.animclip",
                CLIP_MEDIA_TYPE,
                &bytes,
            ),
        );
        payloads.insert(shape_clip_id, bytes);
        clips.insert(shape_clip_id, shape_clip);
        tracks.push(AnimationTrack {
            name: None,
            binding: "Shape".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: shape_clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        });
    }

    if camera_id.is_some() {
        let camera_clip_id = AssetId::new();
        let camera_clip = clip(vec![
            channel(
                AnimationProperty::Translation,
                vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
            ),
            channel(
                AnimationProperty::Fov,
                vec![key(0.0, vec![30.0]), key(1.0, vec![60.0])],
            ),
        ]);
        let bytes = serde_json::to_vec(&camera_clip).unwrap();
        document.assets.insert(
            camera_clip_id,
            asset_record(
                camera_clip_id,
                "Animation/Camera.animclip",
                CLIP_MEDIA_TYPE,
                &bytes,
            ),
        );
        payloads.insert(camera_clip_id, bytes);
        clips.insert(camera_clip_id, camera_clip);
        tracks.push(AnimationTrack {
            name: None,
            binding: "Camera".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: camera_clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        });
    }

    if separate_target_id.is_some() {
        let separate_clip_id = AssetId::new();
        let separate_clip = clip(vec![channel(
            AnimationProperty::Translation,
            vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![0.0, 3.0, 0.0])],
        )]);
        let bytes = serde_json::to_vec(&separate_clip).unwrap();
        document.assets.insert(
            separate_clip_id,
            asset_record(
                separate_clip_id,
                "Animation/StaticTarget.animclip",
                CLIP_MEDIA_TYPE,
                &bytes,
            ),
        );
        payloads.insert(separate_clip_id, bytes);
        clips.insert(separate_clip_id, separate_clip);
        tracks.push(AnimationTrack {
            name: None,
            binding: "StaticTarget".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: separate_clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        });
    }

    document.folders.insert("Animation".into());
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks,
    };
    let mut session = ProjectSession::new(document).unwrap();
    let path = temp.path().join("project");
    let mut folder = FolderStore::create_v4(
        &path,
        session.document().id,
        "Sequence export",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = payloads.get(&asset.id).expect("payload");
        folder
            .import_asset(asset, Cursor::new(bytes.clone()), || false)
            .unwrap();
    }
    let receipt = folder.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let snapshot = session.snapshot();
    let view = snapshot.scene_view().unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &clips);
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    Fixture {
        _temp: temp,
        snapshot,
        store: ProjectStore::Folder(folder),
        prepared,
        actor: actor_id,
        shape: shape_id,
        camera: camera_id,
    }
}

fn write_frame(
    fixture: &Fixture,
    job_dir: &std::path::Path,
    index: u64,
    start_time: f64,
    end_time: Option<f64>,
) -> String {
    let start = fixture.prepared.sample_export(start_time);
    let end = end_time.map(|time| fixture.prepared.sample_export(time));
    let world_from_node = fixture.prepared.sample(start_time).world_from_node;
    let sequence = SequenceExport::prepare(&fixture.snapshot, &fixture.store, job_dir, || false)
        .expect("sequence export prepares");
    let path = sequence
        .write_frame(
            index,
            &FramePoses {
                start,
                end,
                world_from_node,
                morph_weights: BTreeMap::new(),
                expression_weights: BTreeMap::new(),
            },
        )
        .expect("frame writes");
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn moving_targets_split_concat_transforms_and_leave_static_nodes_alone() {
    let fixture = fixture(false, false, true);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.0, Some(0.5));

    assert!(text.contains("ActiveTransform StartTime"), "{text}");
    assert!(text.contains("ActiveTransform EndTime"), "{text}");
    assert!(text.contains("ActiveTransform All"), "{text}");
    assert_eq!(text.matches("ConcatTransform [").count(), 2, "{text}");
    assert!(
        text.contains("Translate 5 0 0"),
        "static node changed: {text}"
    );
    assert!(
        temp.path().join("assets").is_dir(),
        "assets are staged once in the job directory"
    );
}

#[test]
fn area_light_targets_use_only_the_start_pose() {
    let fixture = fixture(true, false, false);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.0, Some(0.5));

    assert!(text.contains("AreaLightSource"), "{text}");
    assert_eq!(text.matches("ConcatTransform [").count(), 1, "{text}");
    assert!(!text.contains("ActiveTransform"), "{text}");
}

#[test]
fn camera_uses_start_and_end_poses_start_fov_and_unit_shutter() {
    let fixture = fixture(false, true, false);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.0, Some(0.5));
    assert!(fixture.camera.is_some());

    let camera_line = text
        .lines()
        .position(|line| line.starts_with("Camera \"perspective\""))
        .expect("camera directive");
    let camera_block =
        text.lines().collect::<Vec<_>>()[camera_line.saturating_sub(8)..=camera_line].join("\n");
    assert!(
        camera_block.contains("ActiveTransform StartTime"),
        "{camera_block}"
    );
    assert!(
        camera_block.contains("ActiveTransform EndTime"),
        "{camera_block}"
    );
    assert!(
        camera_block.contains("ActiveTransform All"),
        "{camera_block}"
    );
    assert_eq!(
        camera_block.matches("Transform [").count(),
        2,
        "{camera_block}"
    );
    assert!(text.contains("\"float fov\" [ 30 ]"), "{text}");
    assert!(text.contains("\"float shutteropen\" [ 0 ]"), "{text}");
    assert!(text.contains("\"float shutterclose\" [ 1 ]"), "{text}");
}

/// The exposure depends on how long the shutter stays open, so frames keep the
/// brightness of a still image although they use a shutter of their own.
#[test]
fn film_makes_up_for_the_replaced_shutter() {
    let mut fixture = fixture(false, true, false);
    let text = |fixture: &Fixture| {
        let temp = tempfile::tempdir().unwrap();
        write_frame(fixture, temp.path(), 0, 0.0, Some(0.5))
    };
    assert!(!text(&fixture).contains("\"float iso\""));

    let mut document = fixture.snapshot.document().clone();
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let camera = scene.nodes.get_mut(&fixture.camera.unwrap()).unwrap();
    let NodeKind::Entity { parameters, .. } = &mut camera.data else {
        unreachable!()
    };
    parameters.push(Parameter::floats("shutterclose", [0.25]));
    let film = Node::new(
        "Film",
        NodeKind::Configuration {
            configuration: ConfigurationKind::Film,
            implementation: "rgb".into(),
            parameters: vec![Parameter::floats("iso", [200.0])],
        },
    );
    let mut replace = |scene: &SceneDocument| {
        document
            .scenes
            .insert(scene_id, std::sync::Arc::new(scene.clone()));
        fixture.snapshot = ProjectSession::new(document.clone()).unwrap().snapshot();
        text(&fixture)
    };
    let without_film = replace(&scene);
    assert!(
        without_film.contains("\"float iso\" [ 25 ]"),
        "{without_film}"
    );

    scene.options.push(film.id);
    scene.nodes.insert(film.id, film);
    let with_film = replace(&scene);
    assert!(with_film.contains("\"float iso\" [ 50 ]"), "{with_film}");
    assert_eq!(with_film.matches("\"float iso\"").count(), 1);
}

#[test]
fn gpu_frames_have_no_animated_transform() {
    let fixture = fixture(false, true, false);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.25, None);

    assert!(!text.contains("StartTime"), "{text}");
    assert!(!text.contains("EndTime"), "{text}");
    assert!(text.contains("ActiveTransform All"), "{text}");
    assert!(text.contains("ConcatTransform ["), "{text}");
}

#[test]
fn static_frame_round_trips_through_scene_parse_with_sample_world_matrices() {
    let fixture = fixture(false, false, false);
    let temp = tempfile::tempdir().unwrap();
    let time = 0.5;
    let text = write_frame(&fixture, temp.path(), 0, time, None);
    assert!(!text.contains("StartTime"), "{text}");
    assert!(!text.contains("EndTime"), "{text}");

    let scene_path = temp.path().join("frame_000000.pbrt");
    let parsed = scene_parse::parse_scene(&scene_path, Default::default()).unwrap();
    let sampled = fixture.prepared.sample(time);
    let expected = sampled.world_from_node[&fixture.shape];
    let draw = parsed
        .manifest
        .draws
        .iter()
        .find(|draw| draw.shape_type == "sphere")
        .expect("sphere draw");
    let origin = parsed.manifest.meshes[draw.mesh_id as usize].origin_f64;
    let actual = Mat4(draw.world_from_object[0])
        .compose(Mat4::translation(-origin[0], -origin[1], -origin[2]));
    for (index, (actual, expected)) in actual.0.iter().zip(expected.0.iter()).enumerate() {
        let scale = expected.abs().max(1.0);
        assert!(
            (actual - expected).abs() <= 1e-9 * scale,
            "matrix element {index}: {actual} != {expected}"
        );
    }
    assert_eq!(fixture.prepared.sample_export(time).targets.len(), 1);
    assert_eq!(
        fixture.prepared.sample_export(time).targets[0].scope,
        fixture.actor
    );
}

#[test]
fn area_light_inside_a_referenced_definition_uses_only_the_start_pose() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("definition area light");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();

    let placement = Node::new(
        "Instance placement",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Translate([2.0, 0.0, 0.0])),
        },
    );
    let mut instance = Node::new(
        "Instance",
        NodeKind::Instance {
            definition: ResourceId::new(),
        },
    );
    let definition_id = match instance.data {
        NodeKind::Instance { definition } => definition,
        _ => unreachable!(),
    };
    instance.animator = Some(Animator {
        binding: "Instance".into(),
    });
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(placement.id);
    children.push(instance.id);
    scene.nodes.insert(placement.id, placement);
    scene.nodes.insert(instance.id, instance);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let area = Node::new(
        "Defined area",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: "diffuse".into(),
            parameters: vec![Parameter::floats("L", [1.0, 1.0, 1.0])],
            pose: None,
        },
    );
    let shape = Node::new(
        "Defined shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    let root = Node::new(
        "Definition",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: vec![area.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    document.definition_nodes.insert(area.id, area);
    document.definition_nodes.insert(shape.id, shape);
    document.definition_nodes.insert(root.id, root.clone());
    document.resources.insert(
        definition_id,
        Resource {
            id: definition_id,
            label: "Emitter".into(),
            location: "Objects/emitter.object".into(),
            edition: Revision::initial(),
            kind: ResourceKind::ObjectDefinition,
            texture_value_type: None,
            implementation: String::new(),
            parameters: Vec::new(),
            definition_scope: Some(root.id),
            declared_in: None,
            origin: None,
        },
    );

    let clip_id = AssetId::new();
    let clip = clip(vec![channel(
        AnimationProperty::Translation,
        vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![2.0, 0.0, 0.0])],
    )]);
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    document.folders.insert("Animation".into());
    document.assets.insert(
        clip_id,
        asset_record(
            clip_id,
            "Animation/Instance.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes,
        ),
    );
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Instance".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        }],
    };
    let mut session = ProjectSession::new(document).unwrap();
    let mut store = FolderStore::create_v4(
        &temp.path().join("project"),
        session.document().id,
        "Definition area light",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        store
            .import_asset(asset, Cursor::new(clip_bytes.clone()), || false)
            .unwrap();
    }
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let snapshot = session.snapshot();
    let store = ProjectStore::Folder(store);
    let prepared = PreparedAnimation::prepare(
        &snapshot.scene_view().unwrap(),
        &timeline,
        &BTreeMap::from([(clip_id, clip)]),
    );
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    let start = prepared.sample_export(0.0);
    let end = prepared.sample_export(0.5);
    let world_from_node = prepared.sample(0.0).world_from_node;
    let sequence = SequenceExport::prepare(&snapshot, &store, temp.path(), || false).unwrap();
    let path = sequence
        .write_frame(
            0,
            &FramePoses {
                start,
                end: Some(end),
                world_from_node,
                morph_weights: BTreeMap::new(),
                expression_weights: BTreeMap::new(),
            },
        )
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("ObjectInstance"), "{text}");
    assert_eq!(text.matches("ConcatTransform [").count(), 1, "{text}");
    assert!(!text.contains("ActiveTransform"), "{text}");
}

#[test]
fn targets_without_a_transform_run_are_injected_and_times_are_normalized() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("transformless target");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let shape = Node::new(
        "Loose sphere",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.0])],
            pose: None,
        },
    );
    let world = scene.world;
    let shape_id = shape.id;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(shape_id);
    scene.nodes.insert(shape_id, shape);
    // A lamp that stays put beside it does not take its motion blur away.
    let lamp_parts = [
        (EntityKind::AreaLight, "diffuse"),
        (EntityKind::Shape, "disk"),
    ]
    .map(|(entity, implementation)| {
        Node::new(
            implementation,
            NodeKind::Entity {
                entity,
                implementation: implementation.into(),
                parameters: Vec::new(),
                pose: None,
            },
        )
    });
    let lamp = Node::new(
        "Lamp",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: lamp_parts.iter().map(|node| node.id).collect(),
            owned_object: None,
            parent_camera: None,
        },
    );
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(lamp.id);
    for node in lamp_parts.into_iter().chain([lamp]) {
        scene.nodes.insert(node.id, node);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let mut session = ProjectSession::new(document).unwrap();
    let mut folder = FolderStore::create_v4(
        &temp.path().join("project"),
        session.document().id,
        "Transformless",
        session.revision(),
    )
    .unwrap();
    let receipt = folder.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let snapshot = session.snapshot();
    let store = ProjectStore::Folder(folder);
    let sequence = SequenceExport::prepare(&snapshot, &store, temp.path(), || false).unwrap();
    let start = ExportFrame {
        targets: vec![ExportTarget {
            scope: world,
            transform_ids: Vec::new(),
            local: Mat4::translation(1.0, 0.0, 0.0),
            node: shape_id,
            run_start: 1,
            isolate_local: true,
        }],
        camera_to_world: Mat4::identity(),
        fov_degrees: 45.0,
        active: BTreeMap::new(),
    };
    let end = ExportFrame {
        targets: vec![ExportTarget {
            local: Mat4::translation(2.0, 0.0, 0.0),
            ..start.targets[0].clone()
        }],
        ..start.clone()
    };
    let path = sequence
        .write_frame(
            0,
            &FramePoses {
                start,
                end: Some(end),
                world_from_node: BTreeMap::new(),
                morph_weights: BTreeMap::new(),
                expression_weights: BTreeMap::new(),
            },
        )
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert_eq!(text.matches("ConcatTransform [").count(), 2, "{text}");
    assert!(text.contains("ActiveTransform StartTime"), "{text}");
    assert!(text.contains("ActiveTransform EndTime"), "{text}");
    assert!(text.contains("TransformTimes 0 1"), "{text}");
    assert!(!text.contains("0.2"), "{text}");
    let begin = text.find("AttributeBegin").unwrap();
    let transform = text.find("ConcatTransform [").unwrap();
    let end = text.find("AttributeEnd").unwrap();
    assert!(begin < transform && transform < end, "{text}");
}

#[test]
fn targets_sharing_a_transform_run_keep_both_replacements() {
    let fixture = fixture_full(false, false, false, true, false);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.0, Some(0.5));
    assert_eq!(text.matches("ConcatTransform [").count(), 4, "{text}");
    assert!(text.contains("ActiveTransform StartTime"), "{text}");
    assert!(text.contains("ActiveTransform EndTime"), "{text}");
}

#[test]
fn a_group_attached_to_the_render_camera_follows_its_sampled_pose() {
    let fixture = fixture_full(false, true, false, false, true);
    let temp = tempfile::tempdir().unwrap();
    let text = write_frame(&fixture, temp.path(), 0, 0.0, Some(0.5));
    // Two camera samples plus two for the attached group.
    let transforms = text
        .lines()
        .filter(|line| line.trim_start().starts_with("Transform ["))
        .count();
    assert_eq!(transforms, 4, "{text}");
}

fn export_with_frame(fixture: &Fixture, start_time: f64, end_time: f64) -> String {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("bundle");
    let poses = FramePoses {
        start: fixture.prepared.sample_export(start_time),
        end: Some(fixture.prepared.sample_export(end_time)),
        world_from_node: fixture.prepared.sample(start_time).world_from_node,
        morph_weights: BTreeMap::new(),
        expression_weights: BTreeMap::new(),
    };
    let scene = pbrt_io::export_project(
        &fixture.snapshot,
        &fixture.store,
        &destination,
        Some(&poses),
        || false,
    )
    .expect("timeline export writes a bundle");
    std::fs::read_to_string(scene).unwrap()
}

#[test]
fn timeline_export_uses_start_and_end_samples_for_targets_and_camera() {
    let fixture = fixture(false, true, true);
    let text = export_with_frame(&fixture, 0.25, 0.5);

    assert!(text.contains("TransformTimes 0 1"), "{text}");
    assert_eq!(
        text.matches("ActiveTransform StartTime").count(),
        2,
        "{text}"
    );
    assert_eq!(text.matches("ActiveTransform EndTime").count(), 2, "{text}");
    assert_eq!(text.matches("ActiveTransform All").count(), 2, "{text}");

    let camera_line = text
        .lines()
        .position(|line| line.starts_with("Camera \"perspective\""))
        .expect("camera directive");
    let camera_block =
        text.lines().collect::<Vec<_>>()[camera_line.saturating_sub(8)..=camera_line].join("\n");
    assert_eq!(
        camera_block.matches("Transform [").count(),
        2,
        "{camera_block}"
    );
}

#[test]
fn timeline_export_keeps_area_light_targets_at_the_start_pose() {
    let fixture = fixture(true, false, false);
    let text = export_with_frame(&fixture, 0.25, 0.5);

    assert!(text.contains("AreaLightSource"), "{text}");
    assert_eq!(text.matches("ConcatTransform [").count(), 1, "{text}");
    assert!(!text.contains("ActiveTransform"), "{text}");
}

#[test]
fn timeline_export_gives_moving_targets_two_samples_and_area_lights_one() {
    let fixture = fixture_full_ext(true, true, true, false, false, true);
    let text = export_with_frame(&fixture, 0.25, 0.5);

    assert_eq!(
        text.matches("ActiveTransform StartTime").count(),
        2,
        "{text}"
    );
    assert_eq!(text.matches("ActiveTransform EndTime").count(), 2, "{text}");
    assert_eq!(text.matches("ConcatTransform [").count(), 3, "{text}");
    assert!(text.contains("AreaLightSource"), "{text}");
}

#[test]
fn equal_timeline_endpoints_write_one_static_transform() {
    let fixture = fixture(false, false, false);
    let text = export_with_frame(&fixture, 0.25, 0.25);

    assert!(!text.contains("ActiveTransform"), "{text}");
    assert!(text.contains("ConcatTransform ["), "{text}");
}
