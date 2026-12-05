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
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(group_id);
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
    scene.nodes.insert(transform.id, transform);
    let state_id = scene
        .nodes
        .keys()
        .find(|id| **id != scene.world && **id != shape_id)
        .copied()
        .unwrap();
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(state_id);
        children.push(shape_id);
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
        prepared
            .diagnostics()
            .iter()
            .any(|d| d.code == "animation_base_trs_unavailable"),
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
fn intermediate_transform_state_does_not_make_a_static_object_legacy_animated() {
    let (mut document, scene_id, shape_id) = one_shape_document();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    let active_end = Node::new(
        "ActiveEnd",
        NodeKind::State {
            operation: StateOperation::ActiveTransform(ActiveSamples::End),
        },
    );
    scene.nodes.insert(active_end.id, active_end);
    let state_id = scene
        .nodes
        .keys()
        .find(|id| **id != scene.world && **id != shape_id)
        .copied()
        .unwrap();
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(state_id);
        children.push(shape_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let view = document.scene_view(Some(scene_id)).unwrap();
    assert!(
        legacy_animated_diagnostics(&view).is_empty(),
        "{:?}",
        legacy_animated_diagnostics(&view)
    );
}
