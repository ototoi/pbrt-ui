use project::math::Mat4;
use project::*;
use sha2::Digest;
use std::collections::BTreeMap;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn mesh(positions: Vec<[f32; 3]>, joints: Vec<[u16; 4]>, weights: Vec<[f32; 4]>) -> mesh::Mesh {
    mesh::Mesh {
        positions: mesh::Positions::F32(positions),
        triangles: vec![[0, 1, 2]],
        normals: Some(vec![[1., 0., 0.]; 3]),
        joints: Some(joints),
        weights: Some(weights),
        ..Default::default()
    }
}

fn positions(mesh: &mesh::Mesh) -> Vec<[f64; 3]> {
    match &mesh.positions {
        mesh::Positions::F32(values) => values.iter().map(|p| p.map(f64::from)).collect(),
        mesh::Positions::F64(values) => values.clone(),
    }
}

fn assert_position(actual: [f64; 3], expected: [f64; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-6,
            "{actual:?} != {expected:?}"
        );
    }
}

fn assert_normal(actual: [f32; 3], expected: [f32; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-6,
            "{actual:?} != {expected:?}"
        );
    }
}

#[test]
fn one_joint_rotates_its_weighted_vertices() {
    let hip = NodeId::new();
    let other = NodeId::new();
    let skin = Skin {
        joints: vec![hip, other],
        inverse_bind: vec![IDENTITY, IDENTITY],
    };
    let source = mesh(
        vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]],
        vec![[0, 0, 0, 0], [0, 0, 0, 0], [0, 1, 0, 0]],
        vec![[1., 0., 0., 0.], [1., 0., 0., 0.], [0.5, 0.5, 0., 0.]],
    );
    let joint_world = BTreeMap::from([
        (hip, Mat4::rotation(90., 0., 0., 1.)),
        (other, Mat4::identity()),
    ]);

    let deformed = linear_blend_skinning(&source, &skin, Mat4::identity(), &joint_world);

    assert!(
        deformed.diagnostics.is_empty(),
        "{:?}",
        deformed.diagnostics
    );
    let positions = positions(&deformed.mesh);
    assert_position(positions[0], [0., 1., 0.]);
    assert_position(positions[1], [-1., 0., 0.]);
    assert_position(positions[2], [0.5, 0.5, 0.]);
}

#[test]
fn identity_pose_returns_the_input_mesh() {
    let hip = NodeId::new();
    let other = NodeId::new();
    let skin = Skin {
        joints: vec![hip, other],
        inverse_bind: vec![IDENTITY, IDENTITY],
    };
    let source = mesh(
        vec![[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        vec![[0, 1, 0, 0]; 3],
        vec![[0.5, 0.5, 0., 0.]; 3],
    );
    let shape_world = Mat4::translation(5., 0., 0.);
    let joint_world = BTreeMap::from([(hip, shape_world), (other, shape_world)]);

    let deformed = linear_blend_skinning(&source, &skin, shape_world, &joint_world);

    assert!(
        deformed.diagnostics.is_empty(),
        "{:?}",
        deformed.diagnostics
    );
    assert_eq!(deformed.mesh.positions, source.positions);
    assert_eq!(deformed.mesh.normals, source.normals);
}

#[test]
fn a_missing_joint_reports_a_diagnostic_and_uses_the_bind_pose() {
    let hip = NodeId::new();
    let missing = NodeId::new();
    let skin = Skin {
        joints: vec![hip, missing],
        inverse_bind: vec![IDENTITY, IDENTITY],
    };
    let source = mesh(
        vec![[1., 0., 0.], [1., 0., 0.], [1., 0., 0.]],
        vec![[0, 1, 0, 0]; 3],
        vec![[0.5, 0.5, 0., 0.]; 3],
    );
    let joint_world = BTreeMap::from([(hip, Mat4::identity())]);

    let deformed = linear_blend_skinning(&source, &skin, Mat4::identity(), &joint_world);

    assert_eq!(deformed.diagnostics.len(), 1, "{:?}", deformed.diagnostics);
    assert_eq!(deformed.diagnostics[0].code, "skin_joint_missing");
    assert_eq!(deformed.diagnostics[0].node, Some(missing));
    for position in positions(&deformed.mesh) {
        assert_position(position, [1., 0., 0.]);
    }
}

#[test]
fn deformed_vertices_are_rebased_and_carry_bounds_and_normals() {
    let hip = NodeId::new();
    let skin = Skin {
        joints: vec![hip],
        inverse_bind: vec![IDENTITY],
    };
    let source = mesh(
        vec![[1., 0., 0.], [0., 1., 0.], [1., 0., 0.]],
        vec![[0, 0, 0, 0]; 3],
        vec![[1., 0., 0., 0.]; 3],
    );
    let joint_world = BTreeMap::from([(hip, Mat4::identity())]);

    let deformed = linear_blend_skinning(&source, &skin, Mat4::identity(), &joint_world);
    let vertices = deformed_vertices(&deformed.mesh, [1., 0., 0.]);

    assert_eq!(
        vertices.positions,
        vec![[0., 0., 0.], [-1., 1., 0.], [0., 0., 0.]]
    );
    assert_eq!(vertices.normals, source.normals.clone().unwrap());
    assert_eq!(vertices.bounds.min, [-1., 0., 0.]);
    assert_eq!(vertices.bounds.max, [0., 1., 0.]);
}

#[test]
fn normals_use_the_inverse_transpose_of_the_blend() {
    let hip = NodeId::new();
    let other = NodeId::new();
    let skin = Skin {
        joints: vec![hip, other],
        inverse_bind: vec![IDENTITY, IDENTITY],
    };
    let source = mesh(
        vec![[1., 0., 0.]; 3],
        vec![[0, 1, 0, 0]; 3],
        vec![[0.5, 0.5, 0., 0.]; 3],
    );
    let joint_world = BTreeMap::from([
        (hip, Mat4::rotation(90., 0., 0., 1.)),
        (other, Mat4::identity()),
    ]);

    let deformed = linear_blend_skinning(&source, &skin, Mat4::identity(), &joint_world);

    let normals = deformed.mesh.normals.unwrap();
    let expected = [std::f32::consts::FRAC_1_SQRT_2; 2];
    for normal in normals {
        assert_normal(normal, [expected[0], expected[1], 0.]);
    }
}

fn state(label: &str, operation: StateOperation) -> Node {
    Node::new(label, NodeKind::State { operation })
}

#[test]
fn joint_scope_coordinate_reset_matches_the_evaluated_world_in_both_paths() {
    let mut document = ProjectDocument::new("Joint coordinates");
    let scene_id = document.default_scene.unwrap();
    let world = document.scenes[&scene_id].world;
    let setup = state(
        "Rig origin",
        StateOperation::Transform(TransformOperation::Translate([5., 0., 0.])),
    );
    let define = state(
        "Define rig",
        StateOperation::DefineCoordinates("rig".into()),
    );
    let ambient = state(
        "Ambient offset",
        StateOperation::Transform(TransformOperation::Translate([10., 0., 0.])),
    );
    let use_rig = state("Use rig", StateOperation::UseCoordinates("rig".into()));
    let local = state(
        "Joint local",
        StateOperation::Transform(TransformOperation::Translate([1., 0., 0.])),
    );
    let marker = Node::new(
        "Joint leaf",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let mut joint = Node::new(
        "Joint",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![use_rig.id, local.id, marker.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    joint.bone = Some(Bone {});
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.extend([setup.id, define.id, ambient.id, joint.id]);
    for node in [
        setup,
        define,
        ambient,
        use_rig,
        local,
        marker.clone(),
        joint.clone(),
    ] {
        scene.nodes.insert(node.id, node);
    }
    document.validate().unwrap();

    let view = document.default_scene_view().unwrap();
    let evaluated = evaluate(&view).unwrap();
    let expected = Mat4::translation(6., 0., 0.);
    assert_eq!(evaluated.nodes[&marker.id].transform, expected);
    assert_eq!(world_matrices(&view).unwrap()[&joint.id], expected);

    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: Vec::new(),
    };
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::new());
    assert_eq!(prepared.base_world()[&joint.id], expected);
    assert_eq!(prepared.base_frame().world_from_node[&joint.id], expected);
    assert_eq!(prepared.sample(0.0).world_from_node[&joint.id], expected);
}

#[test]
fn a_non_target_parent_scope_keeps_its_leading_run_when_a_child_animates() {
    let mut document = ProjectDocument::new("Animated child scope");
    let scene_id = document.default_scene.unwrap();
    let world = document.scenes[&scene_id].world;
    let placement = state(
        "Child placement",
        StateOperation::Transform(TransformOperation::Translate([1., 0., 0.])),
    );
    let mut shape = Node::new(
        "Animated shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    shape.animator = Some(Animator {
        binding: "shape".into(),
    });
    let parent = Node::new(
        "Parent scope",
        NodeKind::Scope {
            scope: ScopeKind::Attribute,
            children: vec![placement.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&world).unwrap().data else {
        unreachable!()
    };
    children.push(parent.id);
    for node in [placement, shape, parent.clone()] {
        scene.nodes.insert(node.id, node);
    }
    document.validate().unwrap();
    let clip = AnimationClip {
        default_binding: Some("shape".into()),
        format: 1,
        duration_seconds: 1.0,
        channels: vec![AnimationChannel {
            target_path: Vec::new(),
            property: AnimationProperty::Translation,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: vec![
                AnimationKey {
                    time_seconds: 0.0,
                    value: vec![1.0, 0.0, 0.0],
                    in_tangent: None,
                    out_tangent: None,
                },
                AnimationKey {
                    time_seconds: 1.0,
                    value: vec![1.0, 0.0, 0.0],
                    in_tangent: None,
                    out_tangent: None,
                },
            ],
        }],
    };
    let clip_id = AssetId::new();
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    document.assets.insert(
        clip_id,
        Asset {
            id: clip_id,
            location: "Shape.animclip".into(),
            media_type: CLIP_MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&clip_bytes)),
            size: clip_bytes.len() as u64,
            origin: None,
            references: Vec::new(),
        },
    );
    let view = document.default_scene_view().unwrap();
    let timeline = AnimationTimeline {
        format: 1,
        fps: 24,
        duration_seconds: 1.0,
        tracks: vec![AnimationTrack {
            name: None,
            binding: "shape".into(),
            placements: vec![AnimationPlacement {
                id: Default::default(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds: 1.0,
                hold: false,
            }],
        }],
    };
    let prepared = PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
    let expected = Mat4::translation(1., 0., 0.);
    assert_eq!(prepared.base_frame().world_from_node[&parent.id], expected);
    let frame = prepared.sample(0.5);
    assert_eq!(
        frame.world_from_node[&parent.id], expected,
        "the parent scope keeps the leading run its animated child replaces"
    );
}
