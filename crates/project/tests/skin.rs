mod common;
use common::*;
use project::*;
use serde_json::json;
use std::collections::BTreeMap;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn joint(label: &str) -> Node {
    let mut node = Node::new(
        label,
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: Vec::new(),
            owned_object: None,
            parent_camera: None,
        },
    );
    node.bone = Some(Bone {});
    node
}

fn skinned_shape(label: &str, joint: NodeId) -> Node {
    let mut node = Node::new(
        label,
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    node.skin = Some(Skin {
        joints: vec![joint],
        inverse_bind: vec![IDENTITY],
    });
    node
}

fn group_with(children: &[&Node]) -> Node {
    Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: children.iter().map(|node| node.id).collect(),
            owned_object: None,
            parent_camera: None,
        },
    )
}

#[test]
fn skin_and_bone_round_trip_through_json_and_default_to_absent() {
    let hip = joint("Hip");
    let mut shape = skinned_shape("Skinned", hip.id);
    shape.bone = Some(Bone {});
    let value = serde_json::to_value(&shape).unwrap();
    assert_eq!(value["skin"]["joints"], json!([hip.id]));
    assert_eq!(value["skin"]["inverse_bind"], json!([IDENTITY]));
    assert_eq!(value["bone"], json!({}));
    let back: Node = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(back, shape);

    let mut old = value;
    let object = old.as_object_mut().unwrap();
    object.remove("skin");
    object.remove("bone");
    let old: Node = serde_json::from_value(old).unwrap();
    assert!(old.skin.is_none());
    assert!(old.bone.is_none());
}

#[test]
fn validation_checks_skin_shape_lengths_and_joint_references() {
    let mut document = ProjectDocument::new("Skin validation");
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    append_world(&mut document, hip.clone());
    append_world(&mut document, shape.clone());
    document.validate().unwrap();

    let mut missing = document.clone();
    let mut bad = missing.scenes.values().next().unwrap().as_ref().clone();
    let mut bad_shape = bad.nodes[&shape.id].clone();
    bad_shape.skin.as_mut().unwrap().joints.push(NodeId::new());
    bad.nodes.insert(shape.id, bad_shape);
    missing.scenes.insert(bad.id, std::sync::Arc::new(bad));
    let error = missing.validate().unwrap_err().to_string();
    assert!(error.contains("joint"), "{error}");

    let mut mismatched = document.clone();
    let mut bad = mismatched.scenes.values().next().unwrap().as_ref().clone();
    let mut bad_shape = bad.nodes[&shape.id].clone();
    bad_shape.skin.as_mut().unwrap().joints.push(hip.id);
    bad.nodes.insert(shape.id, bad_shape);
    mismatched.scenes.insert(bad.id, std::sync::Arc::new(bad));
    assert!(mismatched.validate().is_err());

    let mut non_finite = document.clone();
    let mut bad = non_finite.scenes.values().next().unwrap().as_ref().clone();
    let mut bad_shape = bad.nodes[&shape.id].clone();
    bad_shape.skin.as_mut().unwrap().inverse_bind[0][0] = f64::NAN;
    bad.nodes.insert(shape.id, bad_shape);
    non_finite.scenes.insert(bad.id, std::sync::Arc::new(bad));
    assert!(non_finite.validate().is_err());

    let mut wrong_kind = document.clone();
    let mut group = joint("Group");
    group.skin = Some(Skin {
        joints: vec![hip.id],
        inverse_bind: vec![IDENTITY],
    });
    append_world(&mut wrong_kind, group);
    assert!(wrong_kind.validate().is_err());
}

#[test]
fn skin_and_bone_are_part_of_the_content_identity() {
    let (mut document, _, shape_id) = native_scene();
    let baseline = ContentId::of(&document);
    let hip = joint("Hip");
    append_world(&mut document, hip.clone());
    let with_joint = ContentId::of(&document);
    assert_ne!(baseline, with_joint);

    let scene = scene_mut(&mut document);
    let shape = scene.nodes.get_mut(&shape_id).unwrap();
    shape.skin = Some(Skin {
        joints: vec![hip.id],
        inverse_bind: vec![IDENTITY],
    });
    assert_ne!(with_joint, ContentId::of(&document));

    let scene = scene_mut(&mut document);
    scene.nodes.get_mut(&hip.id).unwrap().bone = None;
    assert_ne!(with_joint, ContentId::of(&document));
}

#[test]
fn unpack_remaps_skin_joints_across_the_definition_body() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let root = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: vec![hip.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let definition = Resource {
        id: ResourceId::new(),
        label: "Rig".into(),
        location: "Objects/Rig.object".into(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: Vec::new(),
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    document.definition_nodes.insert(hip.id, hip.clone());
    document.definition_nodes.insert(shape.id, shape.clone());
    document.definition_nodes.insert(root.id, root);
    let definition_id = definition.id;
    document.resources.insert(definition_id, definition);
    let instance = Node::new(
        "Rig instance",
        NodeKind::Instance {
            definition: definition_id,
        },
    );
    append_world(&mut document, instance.clone());
    let mut session = ProjectSession::new(document).unwrap();

    session
        .apply(
            &session.revision(),
            &[Edit::UnpackObjectInstance { node: instance.id }],
        )
        .unwrap();

    let scene = scene(session.document());
    let copied_hip = scene
        .nodes
        .values()
        .find(|node| node.label == "Hip" && node.id != hip.id)
        .unwrap();
    let copied_shape = scene
        .nodes
        .values()
        .find(|node| node.label == "Skinned" && node.id != shape.id)
        .unwrap();
    assert_ne!(copied_hip.id, hip.id);
    assert!(copied_hip.bone.is_some());
    assert_eq!(
        copied_shape.skin.as_ref().unwrap().joints,
        vec![copied_hip.id]
    );
    assert_eq!(
        copied_shape.skin.as_ref().unwrap().inverse_bind,
        vec![IDENTITY]
    );
    session.document().validate().unwrap();
}

#[test]
fn unpack_keeps_vrm_humanoid_on_the_copied_root() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let mut root = Node::new(
        "Rig",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: vec![hip.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let root_id = root.id;
    root.vrm = Some(project::Vrm {
        spec_version: "1.0".into(),
        humanoid: [("hips".to_owned(), hip.id)].into(),
        meta: Default::default(),
        expressions: BTreeMap::from([(
            "happy".into(),
            project::VrmExpression {
                binds: vec![project::MorphBind {
                    node: shape.id,
                    index: 0,
                    weight: 1.0,
                }],
                is_binary: false,
                override_blink: "none".into(),
                override_look_at: "none".into(),
                override_mouth: "none".into(),
            },
        )]),
        expression_weights: Default::default(),
        spring_bone: None,
        node_constraints: Vec::new(),
    });
    let definition = Resource {
        id: ResourceId::new(),
        label: "Rig".into(),
        location: "Objects/Rig.object".into(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: Vec::new(),
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    document.definition_nodes.insert(hip.id, hip.clone());
    document.definition_nodes.insert(shape.id, shape.clone());
    document.definition_nodes.insert(root.id, root);
    let definition_id = definition.id;
    document.resources.insert(definition_id, definition);
    let instance = Node::new(
        "Rig instance",
        NodeKind::Instance {
            definition: definition_id,
        },
    );
    append_world(&mut document, instance.clone());
    let mut session = ProjectSession::new(document).unwrap();

    session
        .apply(
            &session.revision(),
            &[Edit::UnpackObjectInstance { node: instance.id }],
        )
        .unwrap();

    let scene = scene(session.document());
    let copied_hip = scene
        .nodes
        .values()
        .find(|node| node.label == "Hip" && node.id != hip.id)
        .unwrap();
    let copied_root = scene
        .nodes
        .values()
        .find(|node| node.vrm.is_some())
        .unwrap();
    assert_eq!(
        copied_root.vrm.as_ref().unwrap().humanoid["hips"],
        copied_hip.id
    );
    let copied_shape = scene
        .nodes
        .values()
        .find(|node| node.label == "Skinned" && node.id != shape.id)
        .unwrap();
    assert_eq!(
        copied_root.vrm.as_ref().unwrap().expressions["happy"].binds[0].node,
        copied_shape.id
    );
    session.document().validate().unwrap();

    // The unpacked group can become an Object Definition again.
    let group = copied_root.id;
    session
        .apply(
            &session.revision(),
            &[Edit::CopyObjectDefinition {
                node: group,
                folder: "Objects".into(),
                label: Some("Rig again".into()),
            }],
        )
        .unwrap();
    let document = session.document();
    let copied = document
        .definition_nodes
        .values()
        .find(|node| node.vrm.is_some() && node.id != root_id)
        .unwrap();
    assert!(
        document
            .definition_nodes
            .contains_key(&copied.vrm.as_ref().unwrap().humanoid["hips"])
    );
    let copied_shape = document
        .definition_nodes
        .values()
        .find(|node| node.label == "Skinned" && node.id != shape.id)
        .unwrap();
    assert_eq!(
        copied.vrm.as_ref().unwrap().expressions["happy"].binds[0].node,
        copied_shape.id
    );
}

#[test]
fn duplicate_node_remaps_skin_joints_inside_the_copy() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let group = group_with(&[&hip, &shape]);
    let world = scene(&document).world;
    let NodeKind::Scope { children, .. } =
        &mut scene_mut(&mut document).nodes.get_mut(&world).unwrap().data
    else {
        unreachable!()
    };
    children.push(group.id);
    let scene_doc = scene_mut(&mut document);
    scene_doc.nodes.insert(hip.id, hip.clone());
    scene_doc.nodes.insert(shape.id, shape.clone());
    scene_doc.nodes.insert(group.id, group.clone());
    let mut session = ProjectSession::new(document).unwrap();

    let change = session
        .apply(
            &session.revision(),
            &[Edit::DuplicateNode { node: group.id }],
        )
        .unwrap();
    let copy_group = change.created[0];
    let scene = scene(session.document());
    let NodeKind::Scope { children, .. } = &scene.nodes[&copy_group].data else {
        unreachable!()
    };
    let copied_hip = children
        .iter()
        .map(|id| &scene.nodes[id])
        .find(|node| node.label == "Hip")
        .unwrap();
    let copied_shape = children
        .iter()
        .map(|id| &scene.nodes[id])
        .find(|node| node.label == "Skinned")
        .unwrap();
    assert!(copied_hip.bone.is_some());
    assert_eq!(
        copied_shape.skin.as_ref().unwrap().joints,
        vec![copied_hip.id]
    );
    assert_ne!(copied_hip.id, hip.id);
    session.document().validate().unwrap();
}

#[test]
fn copy_object_definition_remaps_skin_joints() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let group = group_with(&[&hip, &shape]);
    let world = scene(&document).world;
    let NodeKind::Scope { children, .. } =
        &mut scene_mut(&mut document).nodes.get_mut(&world).unwrap().data
    else {
        unreachable!()
    };
    children.push(group.id);
    let scene = scene_mut(&mut document);
    scene.nodes.insert(hip.id, hip.clone());
    scene.nodes.insert(shape.id, shape.clone());
    scene.nodes.insert(group.id, group.clone());
    let mut session = ProjectSession::new(document).unwrap();

    session
        .apply(
            &session.revision(),
            &[Edit::CopyObjectDefinition {
                node: group.id,
                folder: "Objects".into(),
                label: Some("Rig copy".into()),
            }],
        )
        .unwrap();

    let document = session.document();
    let copied_hip = document
        .definition_nodes
        .values()
        .find(|node| node.label == "Hip")
        .unwrap();
    let copied_shape = document
        .definition_nodes
        .values()
        .find(|node| node.label == "Skinned")
        .unwrap();
    assert!(copied_hip.bone.is_some());
    assert_eq!(
        copied_shape.skin.as_ref().unwrap().joints,
        vec![copied_hip.id]
    );
    assert_ne!(copied_hip.id, hip.id);
    document.validate().unwrap();
}

#[test]
fn make_object_definition_keeps_joint_ids_because_nodes_move() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let group = group_with(&[&hip, &shape]);
    let world = scene(&document).world;
    let NodeKind::Scope { children, .. } =
        &mut scene_mut(&mut document).nodes.get_mut(&world).unwrap().data
    else {
        unreachable!()
    };
    children.push(group.id);
    let scene = scene_mut(&mut document);
    scene.nodes.insert(hip.id, hip.clone());
    scene.nodes.insert(shape.id, shape.clone());
    scene.nodes.insert(group.id, group.clone());
    let mut session = ProjectSession::new(document).unwrap();

    session
        .apply(
            &session.revision(),
            &[Edit::MakeObjectDefinition {
                node: group.id,
                label: Some("Rig".into()),
            }],
        )
        .unwrap();

    let document = session.document();
    let moved_shape = &document.definition_nodes[&shape.id];
    assert_eq!(moved_shape.skin.as_ref().unwrap().joints, vec![hip.id]);
    assert!(document.definition_nodes[&hip.id].bone.is_some());
    document.validate().unwrap();
}

#[test]
fn duplicate_scene_remaps_skin_joints_to_the_copied_scene() {
    let (mut document, _, _) = native_scene();
    let hip = joint("Hip");
    let shape = skinned_shape("Skinned", hip.id);
    let scene = scene_mut(&mut document);
    let world = scene.world;
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(hip.id);
    children.push(shape.id);
    scene.nodes.insert(hip.id, hip.clone());
    scene.nodes.insert(shape.id, shape.clone());
    let original_scene = document.default_scene.unwrap();
    let mut session = ProjectSession::new(document).unwrap();

    session
        .apply(
            &session.revision(),
            &[Edit::DuplicateScene {
                scene: original_scene,
                location: "Scenes/Copy.scene".into(),
            }],
        )
        .unwrap();

    let document = session.document();
    let copy = document
        .scenes
        .values()
        .find(|scene| scene.id != original_scene)
        .unwrap();
    let copied_hip = copy
        .nodes
        .values()
        .find(|node| node.label == "Hip")
        .unwrap();
    let copied_shape = copy
        .nodes
        .values()
        .find(|node| node.label == "Skinned")
        .unwrap();
    assert_ne!(copied_hip.id, hip.id);
    assert!(copied_hip.bone.is_some());
    assert_eq!(
        copied_shape.skin.as_ref().unwrap().joints,
        vec![copied_hip.id]
    );
    document.validate().unwrap();
}

#[test]
fn morph_weights_are_part_of_the_content_identity() {
    let (mut document, _, shape_id) = native_scene();
    let baseline = ContentId::of(&document);
    let scene = scene_mut(&mut document);
    scene.nodes.get_mut(&shape_id).unwrap().morph_weights = Some(vec![0.5]);
    assert_ne!(baseline, ContentId::of(&document));
}
