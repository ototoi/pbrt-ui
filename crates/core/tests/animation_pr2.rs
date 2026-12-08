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

#[test]
fn animation_state_starts_unselected_and_does_not_change_project_revision() {
    let temp = tempfile::tempdir().unwrap();
    let host = CoreHost::start(Limits::default());
    let core = host.handle();
    let job = call(
        &core,
        Method::ProjectCreate,
        json!({"path":temp.path().join("project"),"title":"Animation","expected_current":call(&core, Method::ProjectGetState, json!({}))["context"].clone()}),
    );
    assert_eq!(wait(&core, job)["state"], "succeeded");
    let project = call(&core, Method::ProjectGetState, json!({}))["context"]["project"].clone();
    let before_revision = project["revision"].clone();
    let state = call(&core, Method::AnimationState, json!({"project":project}));
    assert!(state["timeline"].is_null());
    assert_eq!(state["time_seconds"], 0.0);
    assert_eq!(state["frame"], 0);
    assert_eq!(state["playing"], false);
    assert_eq!(state["pose_generation"], 0);
    let after = call(&core, Method::ProjectGetState, json!({}))["context"]["project"].clone();
    assert_eq!(after["revision"], before_revision);
}

#[test]
fn project_apply_creates_a_selectable_and_undoable_timeline() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("project");
    let host = CoreHost::start(Limits::default());
    let core = host.handle();
    let project_state = || call(&core, Method::ProjectGetState, json!({}));
    let job = call(
        &core,
        Method::ProjectCreate,
        json!({"path":folder,"title":"Timeline","expected_current":project_state()["context"]}),
    );
    assert_eq!(wait(&core, job)["state"], "succeeded");
    let created = call(
        &core,
        Method::ProjectApply,
        json!({"project":project_state()["context"]["project"],"edits":[
            {"kind":"create_folder","path":"Animation"},
            {"kind":"create_animation_timeline","location":"Animation/Timeline.timeline"}
        ]}),
    );
    let entry = &created["created"][0];
    assert_eq!(entry["kind"], "asset");
    let timeline = entry["id"].clone();
    let selected = call(
        &core,
        Method::AnimationSelectTimeline,
        json!({"project":created["project"],"timeline":timeline}),
    );
    assert_eq!(selected["timeline"], timeline);
    assert_eq!(selected["fps"], 24);
    assert_eq!(selected["duration_seconds"], 0.0);

    // An empty track changes no pose, but clients refresh on the generation.
    let tracked = call(
        &core,
        Method::ProjectApply,
        json!({"project":created["project"],"edits":[{"kind":"edit_animation_timeline",
            "timeline":timeline,"operation":{"kind":"add_track","binding":"Camera"}}]}),
    );
    let state = call(
        &core,
        Method::AnimationState,
        json!({"project":tracked["project"]}),
    );
    assert!(state["pose_generation"].as_u64() > selected["pose_generation"].as_u64());

    call(
        &core,
        Method::ProjectUndo,
        json!({"project":tracked["project"]}),
    );
    call(
        &core,
        Method::ProjectUndo,
        json!({"project":project_state()["context"]["project"]}),
    );
    // Undoing the selected timeline's creation clears the selection.
    let state = call(
        &core,
        Method::AnimationState,
        json!({"project":project_state()["context"]["project"]}),
    );
    assert!(state["timeline"].is_null());
    assert_eq!(state["diagnostics"], json!([]));
    let missing = core.request(request(
        Method::AnimationSelectTimeline,
        json!({"project":project_state()["context"]["project"],"timeline":timeline}),
    ));
    assert!(missing.error.is_some());
    call(
        &core,
        Method::ProjectRedo,
        json!({"project":project_state()["context"]["project"]}),
    );
    let job = call(
        &core,
        Method::ProjectSave,
        json!({"project":project_state()["context"]["project"]}),
    );
    assert_eq!(wait(&core, job)["state"], "succeeded");
    let path = folder.join("Assets/Animation/Timeline.timeline");
    let payload: project::AnimationTimeline =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(payload.fps, 24);
    assert!(payload.tracks.is_empty());
}
