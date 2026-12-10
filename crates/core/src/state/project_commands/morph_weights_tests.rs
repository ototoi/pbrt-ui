//! `project.get_morph_weights`: the weights the preview and export use,
//! with expression values passed for one read.
use super::*;
use project::{MorphBind, NodeId, Vrm, VrmExpression};
use std::sync::Arc;

fn request(method: Method, params: Value) -> Request {
    Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: Uuid::new_v4().to_string(),
        method,
        params,
    }
}

fn expression(index: usize, node: NodeId, binary: bool, blink: &str) -> VrmExpression {
    VrmExpression {
        binds: vec![MorphBind {
            node,
            index,
            weight: 1.0,
        }],
        is_binary: binary,
        override_blink: blink.into(),
        override_look_at: "none".into(),
        override_mouth: "none".into(),
    }
}

/// A project whose World carries a VRM with `blink` (target 0), `happy`
/// (target 1, blocks blink) and a binary `surprised` (target 2), all bound
/// to World itself; `blink` is stored at 1.0.
fn open_with_vrm(core: &mut CoreState) -> NodeId {
    let mut document = project::ProjectDocument::new("Target");
    let scene_id = document.default_scene.unwrap();
    let mut scene = (*document.scenes[&scene_id]).clone();
    let world = scene.world;
    scene.nodes.get_mut(&world).unwrap().vrm = Some(Vrm {
        spec_version: "1.0".into(),
        humanoid: BTreeMap::from([("hips".into(), world)]),
        meta: Default::default(),
        expressions: BTreeMap::from([
            ("blink".into(), expression(0, world, false, "none")),
            ("happy".into(), expression(1, world, false, "block")),
            ("surprised".into(), expression(2, world, true, "none")),
        ]),
        expression_weights: BTreeMap::from([("blink".into(), 1.0)]),
        spring_bone: None,
        node_constraints: Vec::new(),
    });
    document.scenes.insert(scene_id, Arc::new(scene));
    let snapshot = project::ProjectSession::new(document).unwrap().snapshot();
    let open = {
        let context = core.projects.context();
        let response = core.handle(request(
            Method::ProjectOpen,
            json!({"path":crate::TEST_PROJECT,"expected_current":context}),
        ));
        assert!(response.error.is_none(), "{:?}", response.error);
        serde_json::from_value(response.result.unwrap()["job_id"].clone()).unwrap()
    };
    core.project_io_finished(
        open,
        Ok(IoOutput::Loaded {
            snapshot,
            store_id: Uuid::new_v4(),
            path: Some(crate::TEST_PROJECT.into()),
            source_path: None,
            unregistered: vec![],
            published: false,
            report: None,
            mode: dto::ProjectMode::Project,
            asset_root: None,
            staging_owner: None,
        }),
    );
    world
}

fn weights(
    core: &mut CoreState,
    node: NodeId,
    expressions: Value,
) -> Result<Vec<f64>, ErrorPayload> {
    let reference = core.projects.reference().unwrap();
    let response = core.handle(request(
        Method::ProjectGetMorphWeights,
        json!({"project":reference,"node_id":node.0,"expressions":expressions}),
    ));
    match response.error {
        Some(error) => Err(error),
        None => Ok(serde_json::from_value(response.result.unwrap()["weights"].clone()).unwrap()),
    }
}

#[test]
fn stored_values_give_the_stored_weights() {
    let mut core = CoreState::new(Limits::default());
    let world = open_with_vrm(&mut core);
    assert_eq!(
        weights(&mut core, world, json!({})).unwrap(),
        vec![1.0, 0.0, 0.0]
    );
}

#[test]
fn passed_values_apply_binary_and_block_without_changing_the_project() {
    let mut core = CoreState::new(Limits::default());
    let world = open_with_vrm(&mut core);
    let before = serde_json::to_value(core.projects.context()).unwrap();
    // happy blocks blink; surprised is binary, so 0.6 becomes 1.
    let passed = json!({ world.0.to_string(): {"happy": 0.25, "surprised": 0.6} });
    assert_eq!(
        weights(&mut core, world, passed).unwrap(),
        vec![0.0, 0.25, 1.0]
    );
    let below = json!({ world.0.to_string(): {"surprised": 0.4} });
    assert_eq!(
        weights(&mut core, world, below).unwrap(),
        vec![1.0, 0.0, 0.0]
    );
    assert_eq!(
        serde_json::to_value(core.projects.context()).unwrap(),
        before
    );
    assert_eq!(
        weights(&mut core, world, json!({})).unwrap(),
        vec![1.0, 0.0, 0.0]
    );
}

#[test]
fn an_unknown_node_is_not_found() {
    let mut core = CoreState::new(Limits::default());
    open_with_vrm(&mut core);
    let error = weights(&mut core, NodeId::new(), json!({})).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
}
