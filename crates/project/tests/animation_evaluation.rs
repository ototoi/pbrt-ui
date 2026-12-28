use project::*;
use std::collections::BTreeMap;

fn clip() -> AnimationClip {
    AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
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
        }],
    }
}

#[test]
fn unresolved_track_diagnostics_name_the_track() {
    let document = ProjectDocument::new("animation");
    let scene_id = document.default_scene.unwrap();
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: Some("Hero".into()),
            binding: "Missing".into(),
            placements: Vec::new(),
        }],
    };
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::new());
    let diagnostic = prepared
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == "animation_binding_unresolved")
        .expect("missing binding diagnostic");
    assert_eq!(diagnostic.track.as_deref(), Some("Hero"));
    assert_eq!(diagnostic.clip, None);
}

#[test]
fn target_diagnostics_name_the_track_and_clip() {
    let mut document = ProjectDocument::new("animation");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let mut actor = Node::new(
        "Actor",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    actor.animator = Some(Animator {
        binding: "Actor".into(),
    });
    let actor_id = actor.id;
    scene.nodes.insert(actor_id, actor);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(actor_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let clip_id = AssetId::new();
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Animations/Walk.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let mut clip = clip();
    clip.channels[0].target_path = vec!["Missing".into()];
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: Some("Hero".into()),
            binding: "Actor".into(),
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
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
    let diagnostic = prepared
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == "animation_target_unresolved")
        .unwrap_or_else(|| panic!("missing target diagnostic: {:?}", prepared.diagnostics()));
    assert_eq!(diagnostic.track.as_deref(), Some("Hero"));
    assert_eq!(diagnostic.clip.as_deref(), Some("Walk.animclip"));
}

#[test]
fn prepares_once_and_samples_local_translation_against_unchanged_parent() {
    let mut document = ProjectDocument::new("animation");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let group = Node::new(
        "Actor",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    let group_id = group.id;
    let transform = Node::new(
        "Transform",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Concat(
                math::Mat4::translation(10.0, 0.0, 0.0).0,
            )),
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
    let mut group = group;
    group.animator = Some(Animator {
        binding: "Actor".into(),
    });
    group.data = NodeKind::Scope {
        scope: ScopeKind::Attribute,
        children: vec![transform.id, shape.id],
        owned_object: None,
        parent_camera: None,
    };
    scene.nodes.insert(transform.id, transform);
    scene.nodes.insert(shape.id, shape);
    scene.nodes.insert(group_id, group);
    // A scope no channel targets (a static joint) keeps its own transform.
    let lift = Node::new(
        "Transform",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Concat(
                math::Mat4::translation(0.0, 5.0, 0.0).0,
            )),
        },
    );
    let still = Node::new(
        "Still",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![lift.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let still_id = still.id;
    scene.nodes.insert(lift.id, lift);
    scene.nodes.insert(still_id, still);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(group_id);
        children.push(still_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let clip_id = AssetId::new();
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Animations/Test.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Actor".into(),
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
    let clips = BTreeMap::from([(clip_id, clip())]);
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &clips);
    let frame = prepared.sample(0.5);

    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    assert_eq!(
        frame.world_from_node[&group_id].0[3], 1.0,
        "group={group_id:?} shape={shape_id:?} frame={frame:?}"
    );
    assert_eq!(frame.world_from_node[&shape_id].0[3], 1.0);
    assert_eq!(frame.world_from_node[&still_id].0[7], 5.0);
    // The gizmo's question: the keyed group and the shape whose local is
    // the group's replaced transform both move; the static scope does not.
    assert!(prepared.transform_animated(group_id));
    assert!(prepared.transform_animated(shape_id));
    assert!(!prepared.transform_animated(still_id));
}

fn one_shape_document() -> (ProjectDocument, SceneId, NodeId) {
    let mut document = ProjectDocument::new("animation");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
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
    scene.nodes.insert(shape_id, shape);
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    (document, scene_id, shape_id)
}

#[test]
fn signed_scale_ambiguity_disables_rotation_scale_but_not_translation() {
    let (mut document, scene_id, shape_id) = one_shape_document();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let transform = Node::new(
        "Shear",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Concat([
                1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ])),
        },
    );
    scene.nodes.get_mut(&shape_id).unwrap().animator = Some(Animator {
        binding: "Actor".into(),
    });
    let wrapper = Node::new(
        "Shape wrapper",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![transform.id, shape_id],
            owned_object: Some(shape_id),
            parent_camera: None,
        },
    );
    scene.nodes.insert(transform.id, transform);
    let wrapper_id = wrapper.id;
    scene.nodes.insert(wrapper_id, wrapper);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(wrapper_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));

    let clip_id = AssetId::new();
    let clip = AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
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
    };
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Actor".into(),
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
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Test.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
    assert!(
        prepared.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == "animation_base_trs_unavailable"
                && diagnostic.track.as_deref() == Some("Actor")
                && diagnostic.clip.as_deref() == Some("Test.animclip")
        }),
        "{:?}",
        prepared.diagnostics()
    );
    let base = prepared.sample(0.5);
    assert_eq!(
        base.world_from_node[&shape_id].0[1], 1.0,
        "shear is not arbitrarily decomposed"
    );
}

#[test]
fn two_expressions_in_one_clip_both_animate() {
    let mut document = ProjectDocument::new("expressions");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let mut group = Node::new(
        "Face",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    group.animator = Some(Animator {
        binding: "Face".into(),
    });
    let group_id = group.id;
    scene.nodes.insert(group_id, group);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(group_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let channel = |name: &str, value: f64| AnimationChannel {
        target_path: Vec::new(),
        property: AnimationProperty::Expression,
        expression: Some(name.into()),
        interpolation: AnimationInterpolation::Linear,
        keys: vec![AnimationKey {
            time_seconds: 0.0,
            value: vec![value],
            in_tangent: None,
            out_tangent: None,
        }],
    };
    let clip_id = AssetId::new();
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Animations/Face.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let clip = AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![channel("blink", 1.0), channel("happy", 0.5)],
    };
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Face".into(),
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
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
    let frame = prepared.sample(0.5);
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    assert_eq!(
        frame.expression_weights[&group_id],
        BTreeMap::from([("blink".to_owned(), 1.0), ("happy".to_owned(), 0.5)])
    );
}

#[test]
fn active_keys_show_and_hide_draws_and_lights_in_the_preview() {
    let mut document = ProjectDocument::new("animation");
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let mut shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    // Keyed on throughout: an off group still hides it, as in export.
    shape.animator = Some(Animator {
        binding: "Child".into(),
    });
    let other = Node::new(
        "Other",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let light = Node::new(
        "Light",
        NodeKind::Entity {
            entity: EntityKind::Light,
            implementation: "point".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    // Off at rest: only the key turns it on.
    let mut group = Node::new(
        "Beam",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![shape.id, light.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    group.active = false;
    group.animator = Some(Animator {
        binding: "Beam".into(),
    });
    let (group_id, shape_id, other_id, light_id) = (group.id, shape.id, other.id, light.id);
    scene.nodes.insert(light_id, light);
    scene.nodes.insert(shape_id, shape);
    scene.nodes.insert(other_id, other);
    scene.nodes.insert(group_id, group);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.extend([group_id, other_id]);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let (clip_id, child_id) = (AssetId::new(), AssetId::new());
    document.folders.insert("Animations".into());
    for (id, name) in [(clip_id, "Beam"), (child_id, "Child")] {
        document.assets.insert(
            id,
            Asset {
                id,
                location: format!("Animations/{name}.animclip"),
                media_type: CLIP_MEDIA_TYPE.into(),
                sha256: "0".repeat(64),
                size: 0,
                origin: None,
                references: Vec::new(),
            },
        );
    }
    let clip = AnimationClip {
        format: 1,
        duration_seconds: 1.0,
        default_binding: None,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
            property: AnimationProperty::Active,
            expression: None,
            interpolation: AnimationInterpolation::Step,
            keys: [(0.0, 1.0), (0.5, 0.0)]
                .map(|(time_seconds, on)| AnimationKey {
                    time_seconds,
                    value: vec![on],
                    in_tangent: None,
                    out_tangent: None,
                })
                .to_vec(),
        }],
    };
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: ["Beam", "Child"]
            .map(|binding| AnimationTrack {
                name: None,
                binding: binding.into(),
                placements: vec![AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: if binding == "Beam" { clip_id } else { child_id },
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            })
            .to_vec(),
    };
    let mut child = clip.clone();
    child.channels[0].keys = vec![AnimationKey {
        time_seconds: 0.0,
        value: vec![1.0],
        in_tangent: None,
        out_tangent: None,
    }];
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(
        &view,
        &timeline,
        &BTreeMap::from([(clip_id, clip), (child_id, child)]),
    );
    let draw = |mesh_id: u64, node: NodeId| -> protocol::geometry::DrawRecord {
        serde_json::from_value(serde_json::json!({
            "mesh_id": mesh_id, "shape_index": mesh_id, "source": null, "shape_type": "sphere",
            "pick_id": mesh_id, "entity_id": node.0.to_string(), "instance_use_id": null,
            "world_from_object": [math::Mat4::identity().0], "reverse_orientation": false,
            "material_id": null,
        }))
        .unwrap()
    };
    let base = protocol::geometry::GeometryManifest {
        draws: vec![draw(0, shape_id), draw(1, other_id)],
        lights: vec![
            serde_json::from_value(serde_json::json!({
                "implementation": "point", "entity_id": light_id.0.to_string(),
                "world_from_light": math::Mat4::identity().0, "parameters": [],
            }))
            .unwrap(),
        ],
        ..Default::default()
    };
    let placed = |manifest: &protocol::geometry::GeometryManifest| {
        manifest
            .draws
            .iter()
            .map(|draw| draw.world_from_object[0])
            .chain(manifest.lights.iter().map(|light| light.world_from_light))
            .map(|m| m[..12].iter().any(|v| *v != 0.))
            .collect::<Vec<_>>()
    };
    let shown = |time: f64| {
        let mut manifest = base.clone();
        project::apply_frame_to_preview(
            &prepared,
            &prepared.sample(time),
            &mut manifest,
            &BTreeMap::new(),
        );
        placed(&manifest)
    };
    assert!(
        prepared.diagnostics().is_empty(),
        "{:?}",
        prepared.diagnostics()
    );
    // Shape, other shape, light: the key turns the inactive group on, then off.
    assert_eq!(shown(0.25), [true, true, true]);
    assert_eq!(shown(0.75), [false, true, false]);
    // With no frame the group is off at rest.
    let mut still = base.clone();
    hide_inactive_in_preview(document.scene(Some(scene_id)).unwrap(), &mut still);
    assert_eq!(placed(&still), [false, true, false]);
}

#[test]
fn a_held_placement_keeps_its_last_value_until_the_next_placement() {
    let (mut document, scene_id, shape_id) = one_shape_document();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    scene.nodes.get_mut(&shape_id).unwrap().animator = Some(Animator {
        binding: "S".into(),
    });
    let world = scene.world;
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data {
        children.push(shape_id);
    }
    let active_clip = |value: f64| AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
            property: AnimationProperty::Active,
            expression: None,
            interpolation: AnimationInterpolation::Step,
            keys: vec![AnimationKey {
                time_seconds: 0.0,
                value: vec![value],
                in_tangent: None,
                out_tangent: None,
            }],
        }],
    };
    let (off, on) = (AssetId::new(), AssetId::new());
    document.folders.insert("Animations".into());
    for (id, name) in [(off, "Off"), (on, "On")] {
        document.assets.insert(
            id,
            Asset {
                id,
                location: format!("Animations/{name}.animclip"),
                media_type: CLIP_MEDIA_TYPE.into(),
                sha256: "0".repeat(64),
                size: 0,
                origin: None,
                references: Vec::new(),
            },
        );
    }
    let place = |clip, start_seconds, hold| AnimationPlacement {
        id: uuid::Uuid::new_v4(),
        clip,
        start_seconds,
        source_start_seconds: 0.0,
        duration_seconds: 1.0,
        hold,
    };
    let track = |placements| AnimationTrack {
        name: None,
        binding: "S".into(),
        placements,
    };
    let sample = |hold: bool| {
        // Off at 0 (held or not), on at 1.5 for 0.5 s, on at 3; none of the on ones hold.
        let timeline = AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 5.0,
            tracks: vec![track(vec![
                place(off, 0.0, hold),
                AnimationPlacement {
                    duration_seconds: 0.5,
                    ..place(on, 1.5, false)
                },
                place(on, 3.0, false),
            ])],
        };
        let view = document.scene_view(Some(scene_id)).unwrap();
        let prepared = PreparedAnimation::prepare(
            &view,
            &timeline,
            &BTreeMap::from([(off, active_clip(0.0)), (on, active_clip(1.0))]),
        );
        assert!(
            prepared.diagnostics().is_empty(),
            "{:?}",
            prepared.diagnostics()
        );
        [0.5, 1.2, 1.7, 2.5, 3.5, 4.5].map(|t| prepared.sample(t).active.get(&shape_id).copied())
    };
    let (f, t) = (Some(false), Some(true));
    // Held until the next placement starts; that one does not hold.
    assert_eq!(sample(true), [f, f, t, None, t, None]);
    assert_eq!(sample(false), [f, None, t, None, t, None]);
}

/// A group whose transform cannot be animated still turns on and off.
#[test]
fn active_keys_work_on_a_group_with_a_named_coordinate_system() {
    let (mut document, scene_id, shape_id) = one_shape_document();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let coordinates = Node::new(
        "Coordinates",
        NodeKind::State {
            operation: StateOperation::DefineCoordinates("here".into()),
        },
    );
    let mut group = Node::new(
        "Group",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![coordinates.id, shape_id],
            owned_object: None,
            parent_camera: None,
        },
    );
    group.animator = Some(Animator {
        binding: "G".into(),
    });
    let (group_id, world) = (group.id, scene.world);
    scene.nodes.insert(coordinates.id, coordinates);
    scene.nodes.insert(group_id, group);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data {
        children.retain(|id| *id != shape_id);
        children.push(group_id);
    }
    let clip_id = AssetId::new();
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Animations/Off.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: "0".repeat(64),
            size: 0,
            origin: None,
            references: Vec::new(),
        },
    );
    let channel = |property, value: Vec<f64>| AnimationChannel {
        target_path: Vec::new(),
        property,
        expression: None,
        interpolation: AnimationInterpolation::Step,
        keys: vec![AnimationKey {
            time_seconds: 0.0,
            value,
            in_tangent: None,
            out_tangent: None,
        }],
    };
    let clip = AnimationClip {
        format: 1,
        duration_seconds: 1.0,
        default_binding: None,
        channels: vec![
            channel(AnimationProperty::Active, vec![0.0]),
            channel(AnimationProperty::Translation, vec![1.0, 0.0, 0.0]),
        ],
    };
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "G".into(),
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
    let view = document.scene_view(Some(scene_id)).unwrap();
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
    // Only the translation is refused.
    let codes = prepared
        .diagnostics()
        .iter()
        .map(|d| (d.code.as_str(), d.property))
        .collect::<Vec<_>>();
    assert_eq!(
        codes,
        [(
            "animation_target_invalid",
            Some(AnimationProperty::Translation)
        )]
    );
    let frame = prepared.sample_export(0.5);
    assert_eq!(frame.active.get(&group_id), Some(&false));
    assert!(frame.targets.is_empty());
}
