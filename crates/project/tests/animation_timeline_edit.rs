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
    clip_bytes_for(None)
}

fn clip_bytes_for(default_binding: Option<&str>) -> Vec<u8> {
    serde_json::to_vec(&AnimationClip {
        default_binding: default_binding.map(str::to_owned),
        format: 1,
        duration_seconds: 2.0,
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

fn empty_timeline_bytes() -> Vec<u8> {
    serde_json::to_vec(&AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 0.0,
        tracks: Vec::new(),
    })
    .unwrap()
}

struct Fixture {
    _temp: tempfile::TempDir,
    session: ProjectSession,
    clip: AssetId,
    timeline: AssetId,
}

fn fixture() -> Fixture {
    fixture_with(None)
}

fn fixture_with(default_binding: Option<&str>) -> Fixture {
    let clip_bytes = || clip_bytes_for(default_binding);
    let temp = tempfile::tempdir().unwrap();
    let clip = AssetId::new();
    let timeline = AssetId::new();
    let mut document = ProjectDocument::new("Timeline edit");
    document.folders.insert("Animations".into());
    document.assets.insert(
        clip,
        asset(
            clip,
            "Animations/Walk.animclip",
            CLIP_MEDIA_TYPE,
            &clip_bytes(),
        ),
    );
    document.assets.insert(
        timeline,
        asset(
            timeline,
            "Animations/Shot.timeline",
            TIMELINE_MEDIA_TYPE,
            &empty_timeline_bytes(),
        ),
    );
    document.validate().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Timeline edit",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == clip {
            clip_bytes()
        } else {
            empty_timeline_bytes()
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
    Fixture {
        _temp: temp,
        session,
        clip,
        timeline,
    }
}

fn apply(
    session: &mut ProjectSession,
    timeline: AssetId,
    operation: AnimationTimelineOperation,
) -> Result<ChangeSet> {
    let revision = session.revision();
    session.apply(
        &revision,
        &[Edit::EditAnimationTimeline {
            timeline,
            operation,
        }],
    )
}

fn payload(session: &mut ProjectSession, timeline: AssetId) -> AnimationTimeline {
    let snapshot = session.snapshot_for_io().unwrap();
    let lease = snapshot.payload_by(timeline).unwrap();
    serde_json::from_slice(&std::fs::read(lease.path()).unwrap()).unwrap()
}

fn add_track(binding: &str) -> AnimationTimelineOperation {
    AnimationTimelineOperation::AddTrack {
        binding: binding.into(),
        name: None,
    }
}

fn place(clip: AssetId, binding: &str, start_seconds: f64) -> AnimationTimelineOperation {
    AnimationTimelineOperation::PlaceClip {
        binding: Some(binding.into()),
        clip,
        start_seconds,
    }
}

#[test]
fn add_track_appends_and_undoes_as_one_step() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    let original_sha = session.document().assets[&timeline].sha256.clone();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    let edited_sha = session.document().assets[&timeline].sha256.clone();
    assert_ne!(edited_sha, original_sha);
    let edited = payload(&mut session, timeline);
    assert_eq!(edited.tracks.len(), 1);
    assert_eq!(edited.tracks[0].binding, "Actor");
    assert!(edited.tracks[0].placements.is_empty());

    session.undo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline].sha256, original_sha);
    assert!(payload(&mut session, timeline).tracks.is_empty());
    session.redo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline].sha256, edited_sha);
    assert_eq!(payload(&mut session, timeline), edited);
}

#[test]
fn set_track_binding_changes_only_the_binding() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    let before = payload(&mut session, timeline);
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::SetTrackBinding {
            binding: "Actor".into(),
            to: "Hero".into(),
        },
    )
    .unwrap();
    let renamed = payload(&mut session, timeline);
    assert_eq!(renamed.tracks[0].binding, "Hero");
    assert_eq!(renamed.tracks[0].name, None);
    assert_eq!(renamed.tracks[0].placements, before.tracks[0].placements);
    session.undo(&session.revision()).unwrap();
    assert_eq!(payload(&mut session, timeline), before);
}

#[test]
fn rename_track_changes_only_the_shown_name() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        ..
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    let rename = |name: &str| AnimationTimelineOperation::RenameTrack {
        binding: "Actor".into(),
        name: name.into(),
    };
    apply(&mut session, timeline, rename("Hero walk")).unwrap();
    let renamed = payload(&mut session, timeline);
    assert_eq!(renamed.tracks[0].binding, "Actor");
    assert_eq!(renamed.tracks[0].name.as_deref(), Some("Hero walk"));
    // The binding itself, or an empty name, shows the binding again.
    apply(&mut session, timeline, rename("Actor")).unwrap();
    assert_eq!(payload(&mut session, timeline).tracks[0].name, None);
    apply(&mut session, timeline, rename("Walk")).unwrap();
    apply(&mut session, timeline, rename("  ")).unwrap();
    assert_eq!(payload(&mut session, timeline).tracks[0].name, None);
}

#[test]
fn remove_track_removes_its_placements_and_restores_them_on_undo() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    let before = payload(&mut session, timeline);
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::RemoveTrack {
            binding: "Actor".into(),
        },
    )
    .unwrap();
    assert!(payload(&mut session, timeline).tracks.is_empty());
    session.undo(&session.revision()).unwrap();
    assert_eq!(payload(&mut session, timeline), before);
}

#[test]
fn place_clip_uses_the_whole_clip_and_extends_the_duration() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.5)).unwrap();
    let edited = payload(&mut session, timeline);
    assert_eq!(edited.duration_seconds, 2.5);
    let placed = &edited.tracks[0].placements[0];
    assert_eq!(placed.clip, clip);
    assert_eq!(placed.start_seconds, 0.5);
    assert_eq!(placed.source_start_seconds, 0.0);
    assert_eq!(placed.duration_seconds, 2.0);
    assert_ne!(placed.id, uuid::Uuid::nil());

    let edited_sha = session.document().assets[&timeline].sha256.clone();
    session.undo(&session.revision()).unwrap();
    let restored = payload(&mut session, timeline);
    assert_eq!(restored.duration_seconds, 0.0);
    assert!(restored.tracks[0].placements.is_empty());
    session.redo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline].sha256, edited_sha);
    assert_eq!(payload(&mut session, timeline), edited);
}

#[test]
fn move_placement_changes_track_and_time_without_changing_source_or_length() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, add_track("Extra")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    let placed_id = payload(&mut session, timeline).tracks[0].placements[0].id;
    // Give the placement a non-zero source start and a shorter length.
    let revision = session.revision();
    let mut direct = payload(&mut session, timeline);
    direct.tracks[0].placements[0].source_start_seconds = 0.5;
    direct.tracks[0].placements[0].duration_seconds = 1.0;
    session
        .apply(
            &revision,
            &[Edit::SetAnimationTimeline {
                asset: timeline,
                timeline: direct,
            }],
        )
        .unwrap();

    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::MovePlacement {
            placement: placed_id,
            binding: "Extra".into(),
            start_seconds: 1.5,
        },
    )
    .unwrap();
    let moved = payload(&mut session, timeline);
    assert!(moved.tracks[0].placements.is_empty());
    let placed = &moved.tracks[1].placements[0];
    assert_eq!(placed.id, placed_id);
    assert_eq!(placed.start_seconds, 1.5);
    assert_eq!(placed.source_start_seconds, 0.5);
    assert_eq!(placed.duration_seconds, 1.0);
    assert_eq!(moved.duration_seconds, 2.5);
}

#[test]
fn remove_placement_leaves_duration_and_undo_restores_it() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.25)).unwrap();
    let before = payload(&mut session, timeline);
    let placed = before.tracks[0].placements[0].id;
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::RemovePlacement { placement: placed },
    )
    .unwrap();
    let removed = payload(&mut session, timeline);
    assert!(removed.tracks[0].placements.is_empty());
    assert_eq!(removed.duration_seconds, before.duration_seconds);
    session.undo(&session.revision()).unwrap();
    assert_eq!(payload(&mut session, timeline), before);
}

#[test]
fn set_placement_hold_turns_hold_on_and_refuses_an_unknown_placement() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    let placed = payload(&mut session, timeline).tracks[0].placements[0].clone();
    // A placed clip returns to the node's own value past its end.
    assert!(!placed.hold);
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::SetPlacementHold {
            placement: placed.id,
            hold: true,
        },
    )
    .unwrap();
    assert!(payload(&mut session, timeline).tracks[0].placements[0].hold);
    assert!(
        apply(
            &mut session,
            timeline,
            AnimationTimelineOperation::SetPlacementHold {
                placement: uuid::Uuid::new_v4(),
                hold: true,
            },
        )
        .is_err()
    );
}

#[test]
fn set_timing_updates_fps_and_duration() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::SetTiming {
            fps: Some(30),
            duration_seconds: Some(3.5),
        },
    )
    .unwrap();
    let edited = payload(&mut session, timeline);
    assert_eq!(edited.fps, 30);
    assert_eq!(edited.duration_seconds, 3.5);
    apply(
        &mut session,
        timeline,
        AnimationTimelineOperation::SetTiming {
            fps: None,
            duration_seconds: Some(4.0),
        },
    )
    .unwrap();
    let edited = payload(&mut session, timeline);
    assert_eq!(edited.fps, 30);
    assert_eq!(edited.duration_seconds, 4.0);
}

#[test]
fn refused_edits_leave_payload_revision_and_history_untouched() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    apply(&mut session, timeline, add_track("Extra")).unwrap();
    apply(&mut session, timeline, place(clip, "Actor", 0.0)).unwrap();
    let before = payload(&mut session, timeline);
    let before_sha = session.document().assets[&timeline].sha256.clone();
    let before_revision = session.revision();
    let before_undo = session.can_undo();
    let before_redo = session.can_redo();
    let placed = before.tracks[0].placements[0].id;

    let refused = vec![
        add_track("Actor"),
        add_track(""),
        add_track("   "),
        AnimationTimelineOperation::SetTrackBinding {
            binding: "Missing".into(),
            to: "New".into(),
        },
        AnimationTimelineOperation::SetTrackBinding {
            binding: "Actor".into(),
            to: "Extra".into(),
        },
        AnimationTimelineOperation::SetTrackBinding {
            binding: "Actor".into(),
            to: " ".into(),
        },
        AnimationTimelineOperation::RenameTrack {
            binding: "Missing".into(),
            name: "New".into(),
        },
        AnimationTimelineOperation::RemoveTrack {
            binding: "Missing".into(),
        },
        place(AssetId::new(), "Actor", 3.0),
        place(clip, "Missing", 0.0),
        place(clip, "Actor", -1.0),
        AnimationTimelineOperation::MovePlacement {
            placement: uuid::Uuid::new_v4(),
            binding: "Actor".into(),
            start_seconds: 0.0,
        },
        AnimationTimelineOperation::MovePlacement {
            placement: placed,
            binding: "Actor".into(),
            start_seconds: -0.5,
        },
        AnimationTimelineOperation::MovePlacement {
            placement: placed,
            binding: "Extra".into(),
            start_seconds: f64::NAN,
        },
        AnimationTimelineOperation::RemovePlacement {
            placement: uuid::Uuid::new_v4(),
        },
        AnimationTimelineOperation::SetTiming {
            fps: Some(0),
            duration_seconds: None,
        },
        AnimationTimelineOperation::SetTiming {
            fps: None,
            duration_seconds: Some(1.0),
        },
        AnimationTimelineOperation::SetTiming {
            fps: None,
            duration_seconds: Some(-1.0),
        },
    ];
    for operation in refused {
        let revision = session.revision();
        assert!(
            apply(&mut session, timeline, operation.clone()).is_err(),
            "{operation:?} must be refused"
        );
        assert_eq!(session.revision(), revision, "{operation:?}");
        assert_eq!(
            session.document().assets[&timeline].sha256,
            before_sha,
            "{operation:?}"
        );
        assert_eq!(payload(&mut session, timeline), before, "{operation:?}");
        assert_eq!(session.can_undo(), before_undo, "{operation:?}");
        assert_eq!(session.can_redo(), before_redo, "{operation:?}");
    }
    assert_eq!(session.revision(), before_revision);

    // The failed attempts did not bury the last successful edit.
    session.undo(&session.revision()).unwrap();
    let undone = payload(&mut session, timeline);
    assert_eq!(undone.tracks[0].binding, "Actor");
    assert!(undone.tracks[0].placements.is_empty());
}

#[test]
fn a_non_clip_asset_is_refused_as_a_placement_source() {
    let Fixture {
        _temp,
        session,
        timeline,
        ..
    } = fixture();
    let other = AssetId::new();
    let mut document = (*session.document()).clone();
    document.assets.insert(
        other,
        asset(other, "Animations/Notes.txt", "text/plain", b"not a clip"),
    );
    // Rebuild the session around the changed document through a fresh store.
    let temp = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(document).unwrap();
    let project_path = temp.path().join("project");
    let mut store = FolderStore::create(
        &project_path,
        session.document().id,
        "Timeline edit",
        session.revision(),
    )
    .unwrap();
    for asset in session.document().assets.values() {
        let bytes = if asset.id == other {
            b"not a clip".to_vec()
        } else if asset.media_type == CLIP_MEDIA_TYPE {
            clip_bytes()
        } else {
            empty_timeline_bytes()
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
    apply(&mut session, timeline, add_track("Actor")).unwrap();
    let revision = session.revision();
    assert!(apply(&mut session, timeline, place(other, "Actor", 0.0)).is_err());
    assert_eq!(session.revision(), revision);
}

#[test]
fn several_operations_in_one_apply_are_one_undo_step() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    let original_sha = session.document().assets[&timeline].sha256.clone();
    let revision = session.revision();
    session
        .apply(
            &revision,
            &[
                Edit::EditAnimationTimeline {
                    timeline,
                    operation: add_track("Actor"),
                },
                Edit::EditAnimationTimeline {
                    timeline,
                    operation: place(clip, "Actor", 0.25),
                },
            ],
        )
        .unwrap();
    let edited = payload(&mut session, timeline);
    assert_eq!(edited.tracks.len(), 1);
    assert_eq!(edited.tracks[0].placements.len(), 1);
    assert_eq!(edited.duration_seconds, 2.25);
    let edited_sha = session.document().assets[&timeline].sha256.clone();
    assert_ne!(edited_sha, original_sha);

    session.undo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline].sha256, original_sha);
    assert!(payload(&mut session, timeline).tracks.is_empty());
    session.redo(&session.revision()).unwrap();
    assert_eq!(session.document().assets[&timeline].sha256, edited_sha);
    assert_eq!(payload(&mut session, timeline), edited);
}

fn place_by_default(clip: AssetId, start_seconds: f64) -> AnimationTimelineOperation {
    AnimationTimelineOperation::PlaceClip {
        binding: None,
        clip,
        start_seconds,
    }
}

#[test]
fn a_clip_placed_without_a_binding_uses_its_default_binding_and_reuses_the_track() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture_with(Some("BoxAnimated"));
    apply(&mut session, timeline, place_by_default(clip, 0.0)).unwrap();
    apply(&mut session, timeline, place_by_default(clip, 3.0)).unwrap();
    let placed = payload(&mut session, timeline);
    assert_eq!(placed.tracks.len(), 1);
    assert_eq!(placed.tracks[0].binding, "BoxAnimated");
    assert_eq!(placed.tracks[0].placements.len(), 2);
    // An overlap on that track is still refused and changes nothing.
    let revision = session.revision();
    assert!(apply(&mut session, timeline, place_by_default(clip, 1.0)).is_err());
    assert_eq!(session.revision(), revision);
}

#[test]
fn a_clip_without_a_default_binding_falls_back_to_its_file_name() {
    let Fixture {
        _temp,
        mut session,
        timeline,
        clip,
    } = fixture();
    apply(&mut session, timeline, place_by_default(clip, 0.0)).unwrap();
    let placed = payload(&mut session, timeline);
    assert_eq!(placed.tracks[0].binding, "Walk");
    // Placing alone creates the track in the same Undo step.
    session.undo(&session.revision()).unwrap();
    assert!(payload(&mut session, timeline).tracks.is_empty());
}
