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
