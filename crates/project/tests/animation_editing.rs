use project::*;
use sha2::{Digest, Sha256};
use std::io::Cursor;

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

fn clip_bytes() -> Vec<u8> {
    serde_json::to_vec(&AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: vec!["Root".into()],
            property: AnimationProperty::Translation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: vec![AnimationKey {
                time_seconds: 0.0,
                value: vec![0.0, 0.0, 0.0],
                in_tangent: None,
                out_tangent: None,
            }],
        }],
    })
    .unwrap()
}

fn fixture() -> (ProjectDocument, AssetId, AssetId, Vec<u8>) {
    let clip_id = AssetId::new();
    let timeline_id = AssetId::new();
    let clip_bytes = clip_bytes();
    let empty = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![],
    };
    let empty_bytes = serde_json::to_vec(&empty).unwrap();
    let mut document = ProjectDocument::new("Animation editing");
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip_id,
        asset(
            clip_id,
            "Animations/Walk.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes,
        ),
    );
    document.assets.insert(
        timeline_id,
        asset(
            timeline_id,
            "Animations/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &empty_bytes,
        ),
    );
    document.validate().unwrap();
    (document, clip_id, timeline_id, empty_bytes)
}

fn timeline(clip: AssetId, start: f64) -> AnimationTimeline {
    AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "Actor".into(),
            placements: vec![AnimationPlacement {
                id: uuid::Uuid::new_v4(),
                clip,
                start_seconds: start,
                source_start_seconds: 0.0,
                duration_seconds: 0.5,
                hold: false,
            }],
        }],
    }
}

#[test]
fn timeline_payload_replacement_is_undoable_and_snapshot_pinned() {
    let temp = tempfile::tempdir().unwrap();
    let (document, clip, timeline_id, original_bytes) = fixture();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Animation editing",
        session.revision().clone(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == clip {
            clip_bytes()
        } else {
            original_bytes.clone()
        };
        store
            .import_asset(asset, Cursor::new(bytes), || false)
            .unwrap();
    }
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();

    let edited = timeline(clip, 0.0);
    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimationTimeline {
                asset: timeline_id,
                timeline: edited.clone(),
            }],
        )
        .unwrap();
    assert_eq!(session.document().assets[&timeline_id].references, [clip]);
    let snapshot = session.snapshot_for_io().unwrap();
    let new_lease = snapshot.payload_by(timeline_id).unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(&std::fs::read(new_lease.path()).unwrap())
            .unwrap(),
        edited
    );

    session.undo(&session.revision()).unwrap();
    assert!(
        session.document().assets[&timeline_id]
            .references
            .is_empty()
    );
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 1.0,
            tracks: vec![]
        }
    );
    session.redo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline_id].references, [clip]);
    let snapshot = session.snapshot_for_io().unwrap();
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    let reloaded = store.read_document().unwrap();
    assert_eq!(reloaded.assets[&timeline_id].references, [clip]);
    let saved = std::fs::read(project_path.join("Assets/Animations/Shot.timeline")).unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(&saved).unwrap(),
        edited
    );

    let replacement = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: Vec::new(),
    };
    let batched = timeline(clip, 0.5);
    session
        .apply(
            &session.revision(),
            &[
                Edit::SetAnimationTimeline {
                    asset: timeline_id,
                    timeline: replacement.clone(),
                },
                Edit::SetAnimationTimeline {
                    asset: timeline_id,
                    timeline: batched.clone(),
                },
            ],
        )
        .unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        batched
    );
    session.undo(&session.revision()).unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(
                session
                    .snapshot_for_io()
                    .unwrap()
                    .payload_by(timeline_id)
                    .unwrap()
                    .path()
            )
            .unwrap()
        )
        .unwrap(),
        edited
    );
    session.redo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        batched
    );
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    session.undo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert_eq!(
        store.read_document().unwrap().assets[&timeline_id].references,
        [clip]
    );
    session.redo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        batched
    );
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert_eq!(
        store.read_document().unwrap().assets[&timeline_id].references,
        [clip]
    );

    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimationTimeline {
                asset: timeline_id,
                timeline: replacement.clone(),
            }],
        )
        .unwrap();
    // A second consecutive edit keeps both transition versions alive.
    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimationTimeline {
                asset: timeline_id,
                timeline: edited.clone(),
            }],
        )
        .unwrap();
    session.undo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        replacement
    );
    session.redo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        edited
    );
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    session.undo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        replacement
    );
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert!(
        store.read_document().unwrap().assets[&timeline_id]
            .references
            .is_empty()
    );
    session.redo(&session.revision()).unwrap();
    let snapshot = session.snapshot_for_io().unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(
            &std::fs::read(snapshot.payload_by(timeline_id).unwrap().path()).unwrap()
        )
        .unwrap(),
        edited
    );
    let receipt = store.save(&snapshot).unwrap();
    session.mark_saved(&receipt).unwrap();
    assert_eq!(
        store.read_document().unwrap().assets[&timeline_id].references,
        [clip]
    );

    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimationTimeline {
                asset: timeline_id,
                timeline: timeline(clip, 0.25),
            }],
        )
        .unwrap();
    let body_path = project_path.join("Assets/Animations/Shot.timeline");
    let external = serde_json::to_vec(&timeline(AssetId::new(), 0.0)).unwrap();
    std::fs::write(&body_path, external).unwrap();
    assert!(matches!(
        store.save(&session.snapshot()),
        Err(ProjectError::SourceChanged(path)) if path == "Assets/Animations/Shot.timeline"
    ));
    drop(store);
    let reopened = FolderStore::open(&project_path).unwrap();
    assert!(reopened.read_document().is_err());
}

#[test]
fn failed_timeline_replacement_leaves_revision_and_references_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let (document, clip, timeline_id, _) = fixture();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Animation editing",
        session.revision().clone(),
    )
    .unwrap();
    // An empty folder store is enough to establish the private staging root.
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let before = session.revision();
    let missing = AssetId::new();
    let error = session.apply(
        &before,
        &[Edit::SetAnimationTimeline {
            asset: timeline_id,
            timeline: timeline(missing, 0.0),
        }],
    );
    assert!(error.is_err());
    assert_eq!(session.revision(), before);
    assert!(
        session.document().assets[&timeline_id]
            .references
            .is_empty()
    );
    let _ = clip;
}

#[test]
fn unsupported_existing_timeline_format_cannot_be_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let (mut document, _clip, timeline_id, _) = fixture();
    let original = br#"{"format":2,"fps":24,"duration_seconds":1.0,"tracks":[]}"#;
    document.assets.get_mut(&timeline_id).unwrap().sha256 =
        format!("{:x}", Sha256::digest(original));
    document.assets.get_mut(&timeline_id).unwrap().size = original.len() as u64;
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Animation editing",
        session.revision().clone(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == timeline_id {
            original.to_vec()
        } else {
            clip_bytes()
        };
        store
            .import_asset(asset, Cursor::new(bytes), || false)
            .unwrap();
    }
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let revision = session.revision().clone();
    assert!(
        session
            .apply(
                &revision,
                &[Edit::SetAnimationTimeline {
                    asset: timeline_id,
                    timeline: AnimationTimeline {
                        format: 1,
                        fps: 24,
                        duration_seconds: 0.0,
                        tracks: vec![]
                    },
                }]
            )
            .is_err()
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn empty_instance_binding_override_is_the_inheritance_marker() {
    let mut document = ProjectDocument::new("Animation override");
    let definition_id = ResourceId::new();
    let definition_root = Node::new(
        "Definition",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    document
        .definition_nodes
        .insert(definition_root.id, definition_root.clone());
    document.resources.insert(
        definition_id,
        Resource {
            id: definition_id,
            label: "Definition".into(),
            location: "Objects/Definition.object".into(),
            edition: Revision::initial(),
            kind: ResourceKind::ObjectDefinition,
            texture_value_type: None,
            implementation: String::new(),
            parameters: Vec::new(),
            definition_scope: Some(definition_root.id),
            declared_in: None,
            origin: None,
        },
    );
    let instance = Node::new(
        "Instance",
        NodeKind::Instance {
            definition: definition_id,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let mut scene = document.scenes[&scene_id].as_ref().clone();
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(instance.id);
    }
    scene.nodes.insert(instance.id, instance.clone());
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let mut session = ProjectSession::new(document).unwrap();
    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimator {
                node: instance.id,
                animator: None,
                binding_override: Some(Some(String::new())),
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().scenes[&scene_id].nodes[&instance.id]
            .binding_override
            .as_deref(),
        Some("")
    );
}

#[test]
fn creates_and_saves_an_empty_timeline_asset() {
    let temp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new_project("Empty timeline");
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Empty timeline",
        session.revision().clone(),
    )
    .unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    session
        .enable_temporary_payload_staging(&project_path.join("Assets"))
        .unwrap();
    let changes = session
        .apply(
            &session.revision(),
            &[Edit::CreateAnimationTimeline {
                id: None,
                location: "Shot.timeline".into(),
            }],
        )
        .unwrap();
    let id = match changes.created_items[0] {
        ItemId::Asset(id) => id,
        _ => panic!("timeline creation must return its asset ID"),
    };
    let lease = session.snapshot().payload_by(id).unwrap().clone();
    let empty: AnimationTimeline =
        serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap();
    assert_eq!(empty.fps, 24);
    assert!(empty.tracks.is_empty());
    session.undo(&session.revision()).unwrap();
    assert!(!session.document().assets.contains_key(&id));
    session.redo(&session.revision()).unwrap();
    assert!(session.document().assets.contains_key(&id));
    let snapshot = session.snapshot();
    let restored = snapshot.payload_by(id).unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(&std::fs::read(restored.path()).unwrap())
            .unwrap(),
        empty
    );
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    let reopened = store.read_document().unwrap();
    assert_eq!(reopened.assets[&id].media_type, TIMELINE_MEDIA_TYPE);
    let bytes = std::fs::read(project_path.join("Assets/Shot.timeline")).unwrap();
    assert_eq!(
        serde_json::from_slice::<AnimationTimeline>(&bytes).unwrap(),
        empty
    );
}

#[test]
fn timeline_creation_honors_a_caller_id_and_rejects_a_duplicate() {
    let temp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new_project("Timeline ids");
    let mut session = ProjectSession::new(document).unwrap();
    session
        .enable_temporary_payload_staging(&temp.path().join("Assets"))
        .unwrap();
    let id = AssetId::new();
    let changes = session
        .apply(
            &session.revision(),
            &[Edit::CreateAnimationTimeline {
                id: Some(id),
                location: "Shot.timeline".into(),
            }],
        )
        .unwrap();
    assert_eq!(changes.created_items, [ItemId::Asset(id)]);
    assert!(session.document().assets.contains_key(&id));

    let duplicate = session.apply(
        &session.revision(),
        &[Edit::CreateAnimationTimeline {
            id: Some(id),
            location: "Other.timeline".into(),
        }],
    );
    assert!(duplicate.is_err(), "a caller id must be unique");
}

#[test]
fn creating_a_timeline_and_its_first_track_is_one_undo_step() {
    let temp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new_project("Timeline drop");
    let mut session = ProjectSession::new(document).unwrap();
    session
        .enable_temporary_payload_staging(&temp.path().join("Assets"))
        .unwrap();
    let id = AssetId::new();
    session
        .apply(
            &session.revision(),
            &[
                Edit::CreateAnimationTimeline {
                    id: Some(id),
                    location: "Shot.timeline".into(),
                },
                Edit::EditAnimationTimeline {
                    timeline: id,
                    operation: AnimationTimelineOperation::AddTrack {
                        binding: "Hero".into(),
                        name: None,
                    },
                },
            ],
        )
        .unwrap();
    let lease = session.snapshot().payload_by(id).unwrap().clone();
    let timeline: AnimationTimeline =
        serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap();
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.tracks[0].binding, "Hero");

    session.undo(&session.revision()).unwrap();
    assert!(
        !session.document().assets.contains_key(&id),
        "one undo removes the timeline and its first track"
    );
}

#[test]
fn animator_component_edits_are_reversible() {
    let mut document = ProjectDocument::new("Animator edit");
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
    scene.nodes.insert(group_id, group);
    if let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data {
        children.push(group_id);
    }
    document.scenes.insert(scene_id, std::sync::Arc::new(scene));
    let mut session = ProjectSession::new(document).unwrap();
    session
        .apply(
            &session.revision(),
            &[Edit::SetAnimator {
                node: group_id,
                animator: Some(Animator {
                    binding: "Hero".into(),
                }),
                binding_override: None,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().scenes[&scene_id].nodes[&group_id]
            .animator
            .as_ref()
            .unwrap()
            .binding,
        "Hero"
    );
    session.undo(&session.revision()).unwrap();
    assert!(
        session.document().scenes[&scene_id].nodes[&group_id]
            .animator
            .is_none()
    );
    session.redo(&session.revision()).unwrap();
    assert_eq!(
        session.document().scenes[&scene_id].nodes[&group_id]
            .animator
            .as_ref()
            .unwrap()
            .binding,
        "Hero"
    );
}
