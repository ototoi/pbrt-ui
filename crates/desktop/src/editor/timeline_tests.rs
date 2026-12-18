use super::timeline::*;

#[test]
fn time_and_x_round_trip_at_fit_and_zoomed_scales() {
    for zoom in [1.0, 2.0, 7.5] {
        let x = time_to_x(1.25, 5.0, 800.0, zoom);
        let time = x_to_time(x, 5.0, 800.0, zoom);
        assert!((time - 1.25).abs() < 1e-4, "{time}");
    }
    assert_eq!(time_to_x(0.0, 0.0, 800.0, 1.0), 0.0);
    assert_eq!(x_to_time(-10.0, 5.0, 800.0, 1.0), 0.0);
}

#[test]
fn frames_round_and_truncate_like_the_core() {
    assert_eq!(snap_time_to_frame(0.49, 24), 12.0 / 24.0);
    assert_eq!(snap_time_to_frame(0.47, 24), 11.0 / 24.0);
    assert_eq!(snap_time_to_frame(-1.0, 24), 0.0);
    assert_eq!(frame_at_time(1.99, 24), 47);
    assert_eq!(frame_at_time(-1.0, 24), 0);
}

#[test]
fn seek_clamps_to_a_valid_time_below_the_duration() {
    assert_eq!(clamp_seek_time(0.5, 0.0), 0.0);
    assert_eq!(clamp_seek_time(-1.0, 1.0), 0.0);
    let end = clamp_seek_time(2.0, 1.0);
    assert!(end < 1.0 && end > 0.999);
    assert_eq!(clamp_seek_time(0.25, 1.0), 0.25);
}

#[test]
fn clip_drop_time_uses_the_pointer_and_frame_grid() {
    // The pointer's x is in timeline content coordinates: the header is
    // already subtracted by the caller.
    assert_eq!(drop_time_at_x(-5.0, 2.0, 400.0, 1.0, 24), 0.0);
    assert_eq!(drop_time_at_x(0.0, 2.0, 400.0, 1.0, 24), 0.0);
    assert_eq!(
        drop_time_at_x(100.0, 2.0, 400.0, 1.0, 24),
        snap_time_to_frame(0.5, 24)
    );
    assert_eq!(
        drop_time_at_x(100.0, 2.0, 400.0, 2.0, 24),
        snap_time_to_frame(0.25, 24)
    );
}

fn animation_state(value: serde_json::Value) -> protocol::commands::AnimationState {
    serde_json::from_value(value).unwrap()
}

fn state_with_bindings() -> protocol::commands::AnimationState {
    animation_state(serde_json::json!({
        "project": {
            "project_id": uuid::Uuid::nil(),
            "revision": "1",
            "activation": "1",
        },
        "time_seconds": 0.0,
        "frame": 0,
        "pose_generation": 0,
        "playing": false,
        "diagnostics": [{
            "code": "animation_binding_unresolved",
            "message": "no scene node has Animator binding \"Ghost\"",
            "binding": "Ghost",
        }],
        "bindings": [
            {"binding": "Ghost", "nodes": []},
            {"binding": "Ball", "nodes": [{"id": "n", "kind": "shape", "own_animator": true}]},
        ],
    }))
}

#[test]
fn unresolved_tracks_use_the_core_reason_and_resolved_tracks_have_none() {
    let state = state_with_bindings();
    assert_eq!(
        unresolved_binding_reason(Some(&state), "Ghost").as_deref(),
        Some("no scene node has Animator binding \"Ghost\"")
    );
    assert_eq!(unresolved_binding_reason(Some(&state), "Ball"), None);
    assert_eq!(unresolved_binding_reason(Some(&state), "Missing"), None);
    assert_eq!(unresolved_binding_reason(None, "Ghost"), None);
}

#[test]
fn only_bindings_resolving_to_exactly_one_node_are_keyable() {
    let mut state = state_with_bindings();
    state.bindings.extend([
        protocol::commands::AnimationBinding {
            binding: "Camera".into(),
            nodes: vec![protocol::commands::AnimationBindingNode {
                id: "c".into(),
                kind: "camera".into(),
                own_animator: true,
            }],
        },
        protocol::commands::AnimationBinding {
            binding: "Inherited".into(),
            nodes: vec![protocol::commands::AnimationBindingNode {
                id: "i".into(),
                kind: "instance".into(),
                own_animator: false,
            }],
        },
        protocol::commands::AnimationBinding {
            binding: "Duo".into(),
            nodes: vec![
                protocol::commands::AnimationBindingNode {
                    id: "a".into(),
                    kind: "shape".into(),
                    own_animator: true,
                },
                protocol::commands::AnimationBindingNode {
                    id: "b".into(),
                    kind: "group".into(),
                    own_animator: true,
                },
            ],
        },
    ]);
    assert!(is_keyable_binding(Some(&state), "Ball"));
    assert!(is_keyable_binding(Some(&state), "Camera"));
    assert!(!is_keyable_binding(Some(&state), "Ghost"));
    assert!(!is_keyable_binding(Some(&state), "Inherited"));
    assert!(!is_keyable_binding(Some(&state), "Duo"));
    assert!(!is_keyable_binding(Some(&state), "Missing"));
    assert!(!is_keyable_binding(None, "Ball"));
}

#[test]
fn a_selected_node_reuses_its_animator_binding_or_falls_back_to_its_label() {
    use super::project_actions::node_binding;
    let tree = serde_json::json!({"nodes": [
        {"id": "n", "label": "Ball", "children": []},
        {"id": "m", "label": "Cube", "animator": "Hero", "children": []},
        {"id": "empty", "label": "", "children": []},
    ]});
    assert_eq!(node_binding(&tree, "n"), Some(("Ball".to_owned(), false)));
    assert_eq!(node_binding(&tree, "m"), Some(("Hero".to_owned(), true)));
    assert_eq!(node_binding(&tree, "empty"), None);
    assert_eq!(node_binding(&tree, "missing"), None);
}

#[test]
fn clip_start_field_accepts_nonnegative_seconds() {
    assert_eq!(parse_start_seconds("0"), Some(0.0));
    assert_eq!(parse_start_seconds(" 1.5 s"), Some(1.5));
    assert_eq!(parse_start_seconds("2"), Some(2.0));
    assert_eq!(parse_start_seconds("-0.1"), None);
    assert_eq!(parse_start_seconds("nan"), None);
    assert_eq!(parse_start_seconds("inf"), None);
    assert_eq!(parse_start_seconds("abc"), None);
}

#[test]
fn clip_start_field_submits_only_text_the_user_changed() {
    // 1/24 s displays as 0.042; focusing and leaving the field must not
    // submit that rounded value and move the clip off its frame.
    let frame_aligned = format!("{:.3}", 1.0 / 24.0);
    assert_eq!(frame_aligned, "0.042");
    assert_eq!(edited_start_seconds(&frame_aligned, &frame_aligned), None);
    assert_eq!(edited_start_seconds(&frame_aligned, " 0.042 "), None);
    assert_eq!(edited_start_seconds(&frame_aligned, "0.5"), Some(0.5));
    assert_eq!(edited_start_seconds("0.500", "0.500"), None);
    assert_eq!(edited_start_seconds("0.500", "0.5"), Some(0.5));
    assert_eq!(edited_start_seconds("0.500", "abc"), None);
}

fn track(binding: &str) -> project::AnimationTrack {
    project::AnimationTrack {
        binding: binding.to_owned(),
        name: None,
        placements: Vec::new(),
    }
}

#[test]
fn retarget_conflict_ignores_the_row_being_retargeted() {
    let tracks = vec![track("Ball"), track("Cube")];
    // An unresolved "Ball" track can be retargeted to a node whose binding
    // is also "Ball": the bind flow adds the missing Animator and skips the
    // rename, so the row's own track is not a conflict.
    assert!(!retarget_binding_conflict(&tracks, 0, "Ball"));
    assert!(!retarget_binding_conflict(&tracks, 1, "Cube"));
    // A different row already uses the binding.
    assert!(retarget_binding_conflict(&tracks, 0, "Cube"));
    assert!(retarget_binding_conflict(&tracks, 1, "Ball"));
    assert!(!retarget_binding_conflict(&tracks, 0, "Missing"));
}

#[test]
fn duplicate_places_a_full_clip_at_the_end_on_the_same_track() {
    let clip = project::AssetId::new();
    let operation = duplicate_placement_operation("Ball", clip, 0.5, 1.25);
    assert_eq!(operation["kind"], "place_clip");
    assert_eq!(operation["binding"], "Ball");
    assert_eq!(operation["clip"], serde_json::json!(clip));
    assert_eq!(operation["start_seconds"], 1.75);
    assert_eq!(placement_end(0.5, 1.25), 1.75);
}

#[test]
fn clip_drag_snaps_to_frames_zero_playhead_and_clip_ends() {
    let fps = 24;
    let pps = 100.0;
    let ends = [0.42];

    // The nearest frame is the baseline.
    assert_eq!(
        snap_clip_drag_start(0.49, fps, pps, 5.0, &[], true),
        snap_time_to_frame(0.49, fps)
    );
    // 0 is a snap target even when the frame grid would round past it.
    assert_eq!(snap_clip_drag_start(0.004, 1, 1000.0, 5.0, &[], true), 0.0);
    // The playhead wins when it is closer than the frame.
    assert_eq!(snap_clip_drag_start(0.401, fps, pps, 0.4, &[], true), 0.4);
    // Another clip's end wins when it is closer than the frame.
    assert_eq!(
        snap_clip_drag_start(0.421, fps, pps, 5.0, &ends, true),
        0.42
    );
    // Outside the pixel threshold the frame remains.
    assert_eq!(
        snap_clip_drag_start(0.5, fps, pps, 5.0, &ends, true),
        snap_time_to_frame(0.5, fps)
    );
    // Shift disables every snap target, including the frame grid.
    assert_eq!(
        snap_clip_drag_start(0.421, fps, pps, 0.4, &ends, false),
        0.421
    );
}

#[test]
fn wheel_zoom_direction_and_scroll_clamp_are_consistent() {
    assert!(zoom_after_wheel(1.0, 0.12) > 1.0);
    assert!(zoom_after_wheel(2.0, -0.12) < 2.0);
    assert_eq!(zoom_after_wheel(1.0, 0.0), 1.0);
    assert_eq!(zoom_after_wheel(1.0, 1000.0), MAX_ZOOM);
    assert_eq!(zoom_after_wheel(1.0, -1000.0), MIN_ZOOM);

    assert_eq!(scroll_after_wheel(0.0, -30.0, 100.0), -30.0);
    assert_eq!(scroll_after_wheel(-90.0, -30.0, 100.0), -100.0);
    assert_eq!(scroll_after_wheel(-10.0, 30.0, 100.0), 0.0);
    assert_eq!(scroll_after_wheel(-10.0, 30.0, 0.0), 0.0);
}

#[test]
fn fps_field_accepts_only_1_to_240() {
    assert_eq!(parse_fps("24"), Some(24));
    assert_eq!(parse_fps(" 240 "), Some(240));
    assert_eq!(parse_fps("1"), Some(1));
    assert_eq!(parse_fps("0"), None);
    assert_eq!(parse_fps("241"), None);
    assert_eq!(parse_fps("23.976"), None);
    assert_eq!(parse_fps("abc"), None);
}

#[test]
fn frame_transport_math_clamps_to_first_and_last_frame() {
    assert_eq!(last_frame(1.0, 24), 23);
    assert_eq!(last_frame(0.5, 24), 11);
    assert_eq!(last_frame(0.0, 24), 0);
    assert_eq!(frame_time(12, 24), 0.5);
    assert_eq!(step_frame(5, -1, 1.0, 24), 4);
    assert_eq!(step_frame(5, 1, 1.0, 24), 6);
    assert_eq!(step_frame(0, -1, 1.0, 24), 0);
    assert_eq!(step_frame(23, 1, 1.0, 24), 23);
    assert_eq!(step_frame(23, 5, 1.0, 24), 23);
    assert_eq!(step_frame(0, 1, 0.0, 24), 0);
}

#[test]
fn frame_steps_accumulate_against_the_latest_requested_seek() {
    let fps = 24;
    let duration = 1.0;
    // No seek outstanding: the step starts at the acknowledged frame.
    assert_eq!(
        step_frame(step_base_frame(None, 10, fps), 1, duration, fps),
        11
    );

    // The previous step's seek is still outstanding: the next step starts
    // at the requested frame, not the acknowledged one.
    let requested = frame_time(11, fps);
    assert_eq!(step_base_frame(Some(requested), 10, fps), 11);
    assert_eq!(
        step_frame(step_base_frame(Some(requested), 10, fps), 1, duration, fps),
        12
    );
    // Right then Left returns to the acknowledged frame.
    assert_eq!(
        step_frame(step_base_frame(Some(requested), 10, fps), -1, duration, fps),
        10
    );
}

#[test]
fn ruler_seek_snaps_to_frame_boundaries_and_stays_inside() {
    assert_eq!(snap_seek_time(-1.0, 1.0, 24), 0.0);
    assert_eq!(snap_seek_time(0.49, 1.0, 24), 0.5);
    assert_eq!(snap_seek_time(9.0, 1.0, 24), frame_time(23, 24));
    assert_eq!(snap_seek_time(0.5, 0.0, 24), 0.0);
}

#[test]
fn new_track_names_use_the_requested_suffix_rule() {
    let existing = vec!["Track".into(), "Track_1".into(), "Walk".into()];
    assert_eq!(unique_track_name(&existing, "Track"), "Track_2");
    assert_eq!(unique_track_name(&existing, "Run"), "Run");
    assert_eq!(unique_track_name(&existing, " "), "Track_2");
}

#[test]
fn drop_rows_and_tick_steps_are_bounded() {
    assert_eq!(drop_row(-1.0, 3), None);
    assert_eq!(drop_row(0.0, 3), Some(0));
    assert_eq!(drop_row(ROW_HEIGHT * 2.5, 3), Some(2));
    assert_eq!(drop_row(ROW_HEIGHT * 3.0, 3), None);
    assert!(frame_step(24, 160.0, 80.0) >= 12);
    assert!(frame_step(24, 0.0, 80.0) >= 1);
}

#[test]
fn hold_menu_flips_the_placements_hold() {
    let placement = uuid::Uuid::new_v4();
    assert_eq!(
        toggle_hold_operation(placement, false),
        serde_json::json!({"kind":"set_placement_hold","placement":placement,"hold":true})
    );
    assert_eq!(toggle_hold_operation(placement, true)["hold"], false);
}
