use project::math::Mat4;
use project::*;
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
