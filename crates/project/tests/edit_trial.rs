//! Committing the edit a trial copy has already applied.
mod common;
use common::*;
use project::*;

fn moved(node: NodeId, x: f64) -> [Edit; 1] {
    [Edit::SetTransform {
        node,
        value: TransformOperation::Translate([x, 0., 0.]),
    }]
}

fn apply(session: &mut ProjectSession, edits: &[Edit]) -> ChangeSet {
    session.apply(&session.revision(), edits).unwrap()
}

/// The kept evaluation is the one the current document evaluates to.
fn assert_evaluated(session: &ProjectSession) {
    let view = session
        .document()
        .scene_view(session.active_scene())
        .unwrap();
    let fresh = format!("{:?}", evaluate(&view).unwrap());
    assert_eq!(format!("{:?}", session.evaluated().unwrap()), fresh);
    assert_eq!(
        format!("{:?}", session.snapshot().evaluated().unwrap()),
        fresh
    );
}

#[test]
fn an_adopted_trial_equals_a_second_apply() {
    let (document, state, _) = native_scene();
    let mut direct = ProjectSession::new(document.clone()).unwrap();
    let mut session = ProjectSession::new(document.clone()).unwrap();
    // A redo entry that the edit has to drop.
    for session in [&mut direct, &mut session] {
        apply(session, &moved(state, 3.));
        session.undo(&session.revision()).unwrap();
    }
    let expected = apply(&mut direct, &moved(state, 7.));
    let mut trial = session.trial_copy();
    let change = apply(&mut trial, &moved(state, 7.));
    assert!(session.adopt_trial(&mut trial));

    assert_eq!(format!("{change:?}"), format!("{expected:?}"));
    assert_eq!(session.document(), direct.document());
    assert_eq!(session.revision(), direct.revision());
    assert_eq!(session.active_scene(), direct.active_scene());
    assert!(session.is_dirty() && session.can_undo() && !session.can_redo());
    assert_evaluated(&session);

    for session in [&mut direct, &mut session] {
        session.undo(&session.revision()).unwrap();
        assert!(session.can_redo());
        assert_evaluated(session);
    }
    assert_eq!(session.document(), direct.document());
    for session in [&mut direct, &mut session] {
        session.redo(&session.revision()).unwrap();
        assert_evaluated(session);
    }
    assert_eq!(session.document(), direct.document());
}

#[test]
fn a_trial_without_a_change_leaves_the_session_as_it_is() {
    let (document, _, _) = native_scene();
    let mut session = ProjectSession::new(document).unwrap();
    let revision = session.revision();
    assert!(session.adopt_trial(&mut session.trial_copy()));
    assert_eq!(session.revision(), revision);
    assert!(!session.can_undo());
}

#[test]
fn several_edits_or_a_stale_trial_are_not_adopted() {
    let (document, state, _) = native_scene();
    let mut session = ProjectSession::new(document.clone()).unwrap();
    let mut trial = session.trial_copy();
    apply(&mut trial, &moved(state, 1.));
    apply(&mut trial, &moved(state, 2.));
    assert!(!session.adopt_trial(&mut trial));
    let mut trial = session.trial_copy();
    apply(&mut trial, &moved(state, 1.));
    apply(&mut session, &moved(state, 5.));
    let before = session.document().clone();
    assert!(!session.adopt_trial(&mut trial));
    assert_eq!(session.document(), &before);
}

/// The trial has nowhere to keep a deleted file's bytes; the session has.
#[test]
fn an_edit_that_touches_assets_is_applied_in_the_session_itself() {
    let (mut document, _, _) = native_scene();
    let asset = Asset {
        id: AssetId::new(),
        location: "box.ply".into(),
        media_type: "application/octet-stream".into(),
        sha256: "1".repeat(64),
        size: 12,
        origin: None,
        references: Vec::new(),
    };
    let id = asset.id;
    document.assets.insert(id, asset);
    let mut session = ProjectSession::new(document).unwrap();
    let mut trial = session.trial_copy();
    apply(
        &mut trial,
        &[Edit::DeleteItem {
            item: ItemId::Asset(id),
        }],
    );
    assert!(!session.adopt_trial(&mut trial));
    assert!(session.document().assets.contains_key(&id));
}

#[test]
fn opening_another_scene_does_not_reuse_the_evaluation() {
    let (document, _, _) = native_scene();
    let mut session = ProjectSession::new(document).unwrap();
    let first = session.active_scene().unwrap();
    let change = apply(
        &mut session,
        &[Edit::CreateScene {
            location: "Other.scene".into(),
        }],
    );
    let ItemId::Scene(other) = change.created_items[0] else {
        panic!("a scene was created")
    };
    assert_evaluated(&session);
    let snapshot = session.snapshot();
    snapshot.evaluated().unwrap();
    session.open_scene(other).unwrap();
    assert_evaluated(&session);
    let pinned = snapshot.with_scene(other).unwrap();
    assert_eq!(
        format!("{:?}", pinned.evaluated().unwrap()),
        format!("{:?}", session.evaluated().unwrap())
    );
    session.open_scene(first).unwrap();
    assert_evaluated(&session);
}

/// Parent links are kept with the document: an edit and its undo replace them.
#[test]
fn parents_follow_the_document() {
    let (document, state, shape) = native_scene();
    let mut session = ProjectSession::new(document).unwrap();
    let holder = |session: &ProjectSession| {
        let scene = scene(session.document());
        let held = |node: &&Node| match &node.data {
            NodeKind::Scope { children, .. } => children.contains(&shape),
            _ => false,
        };
        scene.nodes.values().find(held).map(|node| node.id)
    };
    let before = session.parents();
    assert_eq!(before.get(&shape).copied(), holder(&session));
    assert!(std::sync::Arc::ptr_eq(&before, &session.parents()));
    apply(&mut session, &moved(state, 3.));
    assert!(!std::sync::Arc::ptr_eq(&before, &session.parents()));
    assert_eq!(session.parents(), before);
}
