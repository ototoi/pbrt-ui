use core::{CoreHandle, CoreHost};
use protocol::commands::Limits;
use protocol::{Method, Request};
use serde_json::{Value, json};

fn request(method: Method, params: Value) -> Request {
    Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("r{id}")
        },
        method,
        params,
    }
}

fn call(core: &CoreHandle, method: Method, params: Value) -> Value {
    let response = core.request(request(method, params));
    if let Some(error) = response.error {
        panic!("{error:?}");
    }
    response.result.unwrap()
}

fn wait(core: &CoreHandle, job: Value) -> Value {
    let id = job["job_id"].as_str().unwrap().to_owned();
    loop {
        let value = call(core, Method::JobGet, json!({"job_id":id}));
        if value["state"].is_string()
            && ["succeeded", "failed", "cancelled"].contains(&value["state"].as_str().unwrap())
        {
            return value;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    _host: CoreHost,
    core: CoreHandle,
    timeline: Value,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let host = CoreHost::start(Limits::default());
    let core = host.handle();
    let state = call(&core, Method::ProjectGetState, json!({}));
    let job = call(
        &core,
        Method::ProjectCreate,
        json!({"path":temp.path().join("project"),"title":"Animation","expected_current":state["context"]}),
    );
    assert_eq!(wait(&core, job)["state"], "succeeded");
    let project = call(&core, Method::ProjectGetState, json!({}))["context"]["project"].clone();
    let created = call(
        &core,
        Method::ProjectApply,
        json!({"project":project,"edits":[
            {"kind":"create_folder","path":"Animation"},
            {"kind":"create_animation_timeline","location":"Animation/Shot.timeline"}
        ]}),
    );
    let timeline = created["created"][0]["id"].clone();
    let project = created["project"].clone();
    let selected = call(
        &core,
        Method::AnimationSelectTimeline,
        json!({"project":project,"timeline":timeline}),
    );
    assert_eq!(selected["timeline"], timeline);
    Fixture {
        _temp: temp,
        _host: host,
        core,
        timeline,
    }
}

fn playable(fixture: &Fixture) {
    edit(
        fixture,
        json!({"kind":"set_timing","fps":24,"duration_seconds":1.0}),
    );
}

fn state(fixture: &Fixture) -> Value {
    call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    )
}

fn play(fixture: &Fixture) -> Value {
    play_with_loop(fixture, None)
}

fn play_with_loop(fixture: &Fixture, looping: Option<bool>) -> Value {
    let mut params = json!({"project":current_project(&fixture.core)});
    if let Some(looping) = looping {
        params["loop"] = json!(looping);
    }
    call(&fixture.core, Method::AnimationPlay, params)
}

fn pause(fixture: &Fixture) -> Value {
    call(
        &fixture.core,
        Method::AnimationPause,
        json!({"project":current_project(&fixture.core)}),
    )
}

fn advance(fixture: &Fixture, from_frame: u64) -> Value {
    call(
        &fixture.core,
        Method::AnimationAdvance,
        json!({"project":current_project(&fixture.core),"from_frame":from_frame}),
    )
}

fn advance_to(fixture: &Fixture, from_frame: u64, to_frame: u64) -> Value {
    call(
        &fixture.core,
        Method::AnimationAdvance,
        json!({"project":current_project(&fixture.core),
            "from_frame":from_frame,"to_frame":to_frame}),
    )
}

fn current_project(core: &CoreHandle) -> Value {
    call(core, Method::ProjectGetState, json!({}))["context"]["project"].clone()
}

fn edit(fixture: &Fixture, operation: Value) -> Value {
    call(
        &fixture.core,
        Method::ProjectApply,
        json!({"project":current_project(&fixture.core),"edits":[{
            "kind":"edit_animation_timeline",
            "timeline":fixture.timeline,
            "operation":operation,
        }]}),
    )
}

#[test]
fn timeline_operations_cross_the_wire_and_reprepare_the_selection() {
    let fixture = fixture();
    edit(&fixture, json!({"kind":"add_track","binding":"Actor"}));
    edit(
        &fixture,
        json!({"kind":"set_timing","fps":30,"duration_seconds":2.0}),
    );
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["fps"], 30);
    assert_eq!(state["duration_seconds"], 2.0);
    assert_eq!(state["playing"], false);

    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":1.5}),
    );
    edit(
        &fixture,
        json!({"kind":"set_timing","duration_seconds":1.0}),
    );
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["duration_seconds"], 1.0);
    assert!(state["time_seconds"].as_f64().unwrap() < 1.0);
    assert_eq!(state["frame"], 29);

    call(
        &fixture.core,
        Method::ProjectUndo,
        json!({"project":current_project(&fixture.core)}),
    );
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["duration_seconds"], 2.0);
    assert_eq!(state["fps"], 30);
    call(
        &fixture.core,
        Method::ProjectRedo,
        json!({"project":current_project(&fixture.core)}),
    );
    let state = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(state["duration_seconds"], 1.0);
}

#[test]
fn a_refused_timeline_operation_does_not_move_the_playhead() {
    let fixture = fixture();
    edit(
        &fixture,
        json!({"kind":"set_timing","fps":24,"duration_seconds":2.0}),
    );
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":1.25}),
    );
    let before = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    let response = fixture.core.request(request(
        Method::ProjectApply,
        json!({"project":current_project(&fixture.core),"edits":[{
            "kind":"edit_animation_timeline",
            "timeline":fixture.timeline,
            "operation":{"kind":"set_timing","fps":0}
        }]}),
    ));
    assert!(response.error.is_some());
    let after = call(
        &fixture.core,
        Method::AnimationState,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(after, before);
}

#[test]
fn play_advances_every_frame_and_stops_at_the_last_one_without_looping() {
    let fixture = fixture();
    playable(&fixture);
    let state = play(&fixture);
    assert_eq!(state["playing"], true);
    assert_eq!(state["frame"], 0);
    let mut generation = state["pose_generation"].as_u64().unwrap();
    for frame in 1..24 {
        let state = advance(&fixture, frame - 1);
        assert_eq!(state["frame"], frame);
        assert_eq!(state["time_seconds"], frame as f64 / 24.0);
        assert_eq!(state["playing"], true);
        let next = state["pose_generation"].as_u64().unwrap();
        assert_eq!(next, generation + 1);
        generation = next;
    }
    let stopped = advance(&fixture, 23);
    assert_eq!(stopped["frame"], 23);
    assert_eq!(stopped["time_seconds"], 23.0 / 24.0);
    assert_eq!(stopped["playing"], false);
    assert_eq!(stopped["pose_generation"], generation);

    let idle = advance(&fixture, 23);
    assert_eq!(idle["details"]["reason"], "not_playing");
    assert_eq!(idle["frame"], 23);
    assert_eq!(idle["pose_generation"], generation);

    let replayed = play(&fixture);
    assert_eq!(replayed["frame"], 0);
    assert_eq!(replayed["time_seconds"], 0.0);
    assert_eq!(replayed["playing"], true);
    assert_eq!(replayed["pose_generation"], generation + 1);
    let paused = pause(&fixture);
    assert_eq!(paused["playing"], false);
    assert_eq!(paused["pose_generation"], generation + 1);
}

#[test]
fn looping_play_wraps_to_zero_and_reports_looping() {
    let fixture = fixture();
    playable(&fixture);
    let state = play_with_loop(&fixture, Some(true));
    assert_eq!(state["looping"], true);
    assert_eq!(state["playing"], true);
    let mut generation = state["pose_generation"].as_u64().unwrap();
    for frame in 1..24 {
        let state = advance(&fixture, frame - 1);
        assert_eq!(state["frame"], frame);
        assert_eq!(state["looping"], true);
        generation = state["pose_generation"].as_u64().unwrap();
    }
    let wrapped = advance(&fixture, 23);
    assert_eq!(wrapped["frame"], 0);
    assert_eq!(wrapped["time_seconds"], 0.0);
    assert_eq!(wrapped["playing"], true);
    assert_eq!(wrapped["looping"], true);
    assert_eq!(wrapped["pose_generation"], generation + 1);

    // A play request without loop turns looping back off.
    let stopped = play_with_loop(&fixture, None);
    assert_eq!(stopped["looping"], false);
    assert_eq!(stopped["playing"], true);
    let last = (0..24).fold(stopped, |_, frame| advance(&fixture, frame));
    assert_eq!(last["frame"], 23);
    assert_eq!(last["playing"], false);
}

#[test]
fn advance_can_jump_to_a_wall_clock_frame_and_clamps_or_wraps() {
    let fixture = fixture();
    playable(&fixture);
    let state = play(&fixture);
    let mut generation = state["pose_generation"].as_u64().unwrap();

    let jumped = advance_to(&fixture, 0, 10);
    assert_eq!(jumped["frame"], 10);
    assert_eq!(jumped["time_seconds"], 10.0 / 24.0);
    assert_eq!(jumped["playing"], true);
    generation += 1;
    assert_eq!(jumped["pose_generation"], generation);

    // A target past the end clamps to the last frame and stops.
    let clamped = advance_to(&fixture, 10, 99);
    assert_eq!(clamped["frame"], 23);
    assert_eq!(clamped["time_seconds"], 23.0 / 24.0);
    assert_eq!(clamped["playing"], false);
    generation += 1;
    assert_eq!(clamped["pose_generation"], generation);

    let state = play_with_loop(&fixture, Some(true));
    assert_eq!(state["frame"], 0);
    let mut generation = state["pose_generation"].as_u64().unwrap();
    let wrapped = advance_to(&fixture, 0, 25);
    assert_eq!(wrapped["frame"], 1);
    assert_eq!(wrapped["playing"], true);
    generation += 1;
    assert_eq!(wrapped["pose_generation"], generation);
    let wrapped = advance_to(&fixture, 1, 48);
    assert_eq!(wrapped["frame"], 0);
    assert_eq!(wrapped["playing"], true);
    generation += 1;
    assert_eq!(wrapped["pose_generation"], generation);
}

#[test]
fn advance_reports_stale_frames_without_changing_state() {
    let fixture = fixture();
    playable(&fixture);
    play(&fixture);
    let before = state(&fixture);
    let stale = advance(&fixture, 5);
    assert_eq!(stale["details"]["reason"], "stale_frame");
    assert_eq!(stale["frame"], before["frame"]);
    assert_eq!(stale["time_seconds"], before["time_seconds"]);
    assert_eq!(stale["pose_generation"], before["pose_generation"]);
    assert_eq!(stale["playing"], true);
}

#[test]
fn play_refuses_an_unselected_or_zero_length_timeline() {
    let fixture = fixture();
    let response = fixture.core.request(request(
        Method::AnimationPlay,
        json!({"project":current_project(&fixture.core)}),
    ));
    let error = response
        .error
        .expect("zero-length timeline must refuse play");
    assert_eq!(error.details.unwrap()["reason"], "empty_timeline");

    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":current_project(&fixture.core),"timeline":Value::Null}),
    );
    let response = fixture.core.request(request(
        Method::AnimationPlay,
        json!({"project":current_project(&fixture.core)}),
    ));
    let error = response.error.expect("no selection must refuse play");
    assert_eq!(error.details.unwrap()["reason"], "no_timeline_selected");
}

#[test]
fn playback_and_seek_do_not_touch_revision_history_or_dirty_state() {
    let fixture = fixture();
    playable(&fixture);
    let job = call(
        &fixture.core,
        Method::ProjectSave,
        json!({"project":current_project(&fixture.core)}),
    );
    assert_eq!(wait(&fixture.core, job)["state"], "succeeded");
    let before = call(&fixture.core, Method::ProjectGetState, json!({}));
    play(&fixture);
    advance(&fixture, 0);
    advance(&fixture, 1);
    pause(&fixture);
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":0.5}),
    );
    play(&fixture);
    pause(&fixture);
    let after = call(&fixture.core, Method::ProjectGetState, json!({}));
    assert_eq!(after, before);
}

#[test]
fn seek_select_deselect_scene_switch_and_edit_stop_playback() {
    let fixture = fixture();
    playable(&fixture);

    play(&fixture);
    call(
        &fixture.core,
        Method::AnimationSeek,
        json!({"project":current_project(&fixture.core),"time_seconds":0.5}),
    );
    assert_eq!(state(&fixture)["playing"], false);

    play(&fixture);
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":current_project(&fixture.core),"timeline":fixture.timeline}),
    );
    let selected = state(&fixture);
    assert_eq!(selected["playing"], false);
    assert_eq!(selected["time_seconds"], 0.0);

    play(&fixture);
    edit(&fixture, json!({"kind":"add_track","binding":"Actor"}));
    assert_eq!(state(&fixture)["playing"], false);

    play(&fixture);
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":current_project(&fixture.core),"timeline":Value::Null}),
    );
    let cleared = state(&fixture);
    assert_eq!(cleared["playing"], false);
    assert!(cleared["timeline"].is_null());

    let created = call(
        &fixture.core,
        Method::ProjectApply,
        json!({"project":current_project(&fixture.core),"edits":[
            {"kind":"create_scene","location":"Second.scene"}
        ]}),
    );
    let scene = created["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "scene")
        .unwrap()["id"]
        .clone();
    call(
        &fixture.core,
        Method::AnimationSelectTimeline,
        json!({"project":current_project(&fixture.core),"timeline":fixture.timeline}),
    );
    play(&fixture);
    call(
        &fixture.core,
        Method::ProjectOpenScene,
        json!({"project":current_project(&fixture.core),"scene":scene}),
    );
    let switched = state(&fixture);
    assert_eq!(switched["playing"], false);
    assert!(switched["timeline"].is_null());
}

#[test]
fn play_pause_and_advance_emit_animation_changed_events() {
    let fixture = fixture();
    playable(&fixture);
    let cursor = call(&fixture.core, Method::AppGetState, json!({}))["event_sequence"].clone();
    play(&fixture);
    advance(&fixture, 0);
    pause(&fixture);
    let events = call(
        &fixture.core,
        Method::EventsRead,
        json!({"after":cursor,"limit":100}),
    );
    let events = events["events"].as_array().cloned().unwrap_or_default();
    let animation = events
        .iter()
        .filter(|event| event["kind"] == "animation.changed")
        .collect::<Vec<_>>();
    assert_eq!(animation.len(), 3, "{events:?}");
    assert_eq!(animation[0]["payload"]["playing"], true);
    assert_eq!(animation[1]["payload"]["frame"], 1);
    assert_eq!(animation[2]["payload"]["playing"], false);
}

#[test]
fn playback_reaches_the_end_at_fps_where_frame_times_round_down() {
    // 29 / 25 * 25 is 28.999…, which must still read back as frame 29.
    let fixture = fixture();
    edit(
        &fixture,
        json!({"kind":"set_timing","fps":25,"duration_seconds":2.0}),
    );
    play(&fixture);
    for frame in 1..50 {
        let state = advance(&fixture, frame - 1);
        assert_eq!(state["frame"], frame, "advance from {}", frame - 1);
    }
    assert_eq!(advance(&fixture, 49)["playing"], false);
}
