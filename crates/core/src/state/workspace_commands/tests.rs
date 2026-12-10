use super::*;
use protocol::commands::{LayoutPreset, Limits};

fn reset(core: &mut CoreState, params: Value) -> protocol::Response {
    core.handle(Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: uuid::Uuid::new_v4().to_string(),
        method: Method::WorkspaceResetLayout,
        params,
    })
}

#[test]
fn a_layout_reset_carries_its_preset_into_the_state() {
    let mut core = CoreState::new(Limits::default());
    core.capabilities.workspace_layout = true;
    let response = reset(&mut core, json!({"preset":"animation"}));
    assert_eq!(response.result.unwrap()["preset"], "animation");
    let state = core.snapshot();
    assert_eq!(state.layout_preset, LayoutPreset::Animation);
    assert_eq!(state.layout_revision.as_str(), "1");
    // Without a preset, the default arrangement.
    assert!(reset(&mut core, json!({})).error.is_none());
    assert_eq!(core.snapshot().layout_preset, LayoutPreset::Default);
}

#[test]
fn an_unknown_layout_preset_is_refused() {
    let mut core = CoreState::new(Limits::default());
    core.capabilities.workspace_layout = true;
    let response = reset(&mut core, json!({"preset":"modeling"}));
    assert_eq!(response.error.unwrap().code, ErrorCode::InvalidRequest);
    assert_eq!(core.snapshot().layout_revision.as_str(), "0");
}

#[test]
fn a_headless_host_still_refuses_a_preset() {
    let mut core = CoreState::new(Limits::default());
    let response = reset(&mut core, json!({"preset":"render"}));
    assert_eq!(response.error.unwrap().code, ErrorCode::Unsupported);
}
