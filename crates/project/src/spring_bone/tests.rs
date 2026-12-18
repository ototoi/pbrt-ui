use super::*;
use crate::{Spring, SpringCollider};
use std::collections::BTreeMap;

/// A one-bone chain: `parent` at the origin, `joint` on it, `tail` one unit
/// along +x from the joint.
struct Rig {
    parent: NodeId,
    joint: NodeId,
    tail: NodeId,
    collider: NodeId,
}

fn rig() -> Rig {
    Rig {
        parent: NodeId::new(),
        joint: NodeId::new(),
        tail: NodeId::new(),
        collider: NodeId::new(),
    }
}

fn joint(node: NodeId, stiffness: f64, gravity_power: f64, drag_force: f64) -> SpringJoint {
    SpringJoint {
        node,
        hit_radius: 0.0,
        stiffness,
        gravity_power,
        gravity_dir: [0.0, -1.0, 0.0],
        drag_force,
    }
}

fn spring_bone(rig: &Rig, settings: SpringJoint, colliders: Vec<SpringCollider>) -> VrmSpringBone {
    let with_collider = !colliders.is_empty();
    VrmSpringBone {
        colliders,
        collider_groups: if with_collider {
            vec![vec![0]]
        } else {
            Vec::new()
        },
        springs: vec![Spring {
            name: None,
            joints: vec![settings, joint(rig.tail, 0.0, 0.0, 0.0)],
            collider_groups: if with_collider { vec![0] } else { Vec::new() },
            center: None,
        }],
    }
}

fn simulation(rig: &Rig, spring_bone: &VrmSpringBone) -> SpringSimulation {
    let rest = BTreeMap::from([
        (
            rig.joint,
            BaseTrs {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        ),
        (
            rig.tail,
            BaseTrs {
                translation: [1.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        ),
    ]);
    let parents = BTreeMap::from([(rig.joint, rig.parent), (rig.tail, rig.joint)]);
    let (simulation, skipped) = SpringSimulation::new(
        spring_bone,
        &|node| rest.get(&node).cloned(),
        &|node| parents.get(&node).copied(),
        &|_| Some(Mat4::identity()),
    );
    assert!(skipped.is_empty(), "{skipped:?}");
    simulation
}

/// Where the joint's rotation sends the rest tail direction (+x).
fn tail_direction(rotation: [f64; 4]) -> [f64; 3] {
    rotate(rotation, [1.0, 0.0, 0.0])
}

fn run(
    simulation: &mut SpringSimulation,
    world: &dyn Fn(NodeId) -> Option<Mat4>,
    steps: usize,
) -> [f64; 4] {
    let mut last = [0.0, 0.0, 0.0, 1.0];
    for _ in 0..steps {
        last = simulation.step(world, 1.0 / 30.0)[0].1;
    }
    last
}

#[test]
fn gravity_pulls_a_loose_bone_down_and_drag_settles_it() {
    let rig = rig();
    let mut simulation = simulation(
        &rig,
        &spring_bone(&rig, joint(rig.joint, 0.0, 1.0, 0.4), Vec::new()),
    );
    let rotation = run(&mut simulation, &|_| Some(Mat4::identity()), 600);
    let direction = tail_direction(rotation);
    assert!(direction[1] < -0.99, "hangs down: {direction:?}");
    // Settled: one more step barely moves it.
    let next = tail_direction(simulation.step(&|_| Some(Mat4::identity()), 1.0 / 30.0)[0].1);
    assert!(distance(direction, next) < 1e-3, "{direction:?} → {next:?}");
}

#[test]
fn stiffness_brings_the_bone_back_after_its_parent_turns() {
    let rig = rig();
    let mut simulation = simulation(
        &rig,
        &spring_bone(&rig, joint(rig.joint, 4.0, 0.0, 0.4), Vec::new()),
    );
    let turned = Mat4::rotation(90.0, 0.0, 0.0, 1.0);
    // Right after the parent turns, the tail lags behind: the joint turns back.
    let first = simulation.step(&|_| Some(turned), 1.0 / 30.0)[0].1;
    let lag = tail_direction(first);
    assert!(lag[1] < -0.5, "lags behind the turn: {lag:?}");
    // Given time, it returns to its rest pose under the parent.
    let settled = tail_direction(run(&mut simulation, &|_| Some(turned), 600));
    assert!(distance(settled, [1.0, 0.0, 0.0]) < 1e-2, "{settled:?}");
}

#[test]
fn a_sphere_collider_keeps_the_tail_outside() {
    let rig = rig();
    // A sphere below the tip, in the way of the fall.
    let collider = SpringCollider {
        node: rig.collider,
        shape: SpringShape::Sphere {
            offset: [0.8, -0.8, 0.0],
            radius: 0.5,
        },
    };
    let mut settings = joint(rig.joint, 0.0, 1.0, 0.4);
    settings.hit_radius = 0.05;
    let mut simulation = simulation(&rig, &spring_bone(&rig, settings, vec![collider]));
    let direction = tail_direction(run(&mut simulation, &|_| Some(Mat4::identity()), 600));
    let gap = distance(direction, [0.8, -0.8, 0.0]);
    // Putting the tail back at the bone's length after the push-out may
    // leave it a hair inside, as in the VRM reference.
    assert!(
        gap >= 0.55 - 1e-3,
        "tail inside the sphere: {direction:?}, gap {gap}"
    );
    assert!(
        direction[1] > -0.99,
        "the sphere holds it up: {direction:?}"
    );
}

#[test]
fn each_collider_tests_the_tail_back_at_the_bone_length() {
    let rig = rig();
    let sphere = |offset, radius| SpringCollider {
        node: rig.collider,
        shape: SpringShape::Sphere { offset, radius },
    };
    // The first sphere pushes the tail up to (1, 0.5); back at the bone's
    // length it lands at about (0.894, 0.447), inside the second sphere,
    // which (1, 0.5) itself misses.
    let mut spring_bone = spring_bone(&rig, joint(rig.joint, 0.0, 0.0, 1.0), Vec::new());
    spring_bone.colliders = vec![sphere([1.0, -0.5, 0.0], 1.0), sphere([0.8, 0.5, 0.0], 0.12)];
    spring_bone.collider_groups = vec![vec![0, 1]];
    spring_bone.springs[0].collider_groups = vec![0];
    let mut simulation = simulation(&rig, &spring_bone);
    let direction = tail_direction(simulation.step(&|_| Some(Mat4::identity()), 1.0 / 30.0)[0].1);
    let gap = distance(direction, [0.8, 0.5, 0.0]);
    assert!(
        gap > 0.113,
        "the second sphere missed: {direction:?}, gap {gap}"
    );
}

#[test]
fn a_spring_whose_joints_are_not_a_chain_is_skipped() {
    let rig = rig();
    let spring_bone = spring_bone(&rig, joint(rig.joint, 1.0, 0.0, 0.5), Vec::new());
    let (simulation, skipped) = SpringSimulation::new(&spring_bone, &|_| None, &|_| None, &|_| {
        Some(Mat4::identity())
    });
    assert_eq!(skipped.len(), 1);
    assert!(simulation.inputs().is_empty());
}

fn rest_at(translation: [f64; 3], scale: [f64; 3]) -> BaseTrs {
    BaseTrs {
        translation,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale,
    }
}

fn chain(joints: Vec<SpringJoint>) -> Spring {
    Spring {
        name: None,
        joints,
        collider_groups: Vec::new(),
        center: None,
    }
}

#[test]
fn a_scaled_joint_with_no_forces_stays_at_rest() {
    let rig = rig();
    let rest = BTreeMap::from([
        (rig.joint, rest_at([0.0; 3], [2.0, 1.0, 1.0])),
        (rig.tail, rest_at([1.0, 1.0, 0.0], [1.0; 3])),
    ]);
    let parents = BTreeMap::from([(rig.joint, rig.parent), (rig.tail, rig.joint)]);
    let spring_bone = VrmSpringBone {
        colliders: Vec::new(),
        collider_groups: Vec::new(),
        springs: vec![chain(vec![
            joint(rig.joint, 0.0, 0.0, 0.5),
            joint(rig.tail, 0.0, 0.0, 0.0),
        ])],
    };
    let (mut simulation, _) = SpringSimulation::new(
        &spring_bone,
        &|node| rest.get(&node).cloned(),
        &|node| parents.get(&node).copied(),
        &|_| Some(Mat4::identity()),
    );
    let rotation = simulation.step(&|_| Some(Mat4::identity()), 1.0 / 30.0)[0].1;
    assert!(
        rotation[3].abs() > 1.0 - 1e-9,
        "moved at rest: {rotation:?}"
    );
}

#[test]
fn a_chain_below_another_hangs_from_its_swung_pose() {
    // Chain A swings j1 (tail j2); chain B swings j3, a child of j2.
    let [root, j1, j2, j3, j4] = [(); 5].map(|_| NodeId::new());
    let rest = BTreeMap::from([
        (j1, rest_at([0.0; 3], [1.0; 3])),
        (j2, rest_at([1.0, 0.0, 0.0], [1.0; 3])),
        (j3, rest_at([0.5, 0.0, 0.0], [1.0; 3])),
        (j4, rest_at([1.0, 0.0, 0.0], [1.0; 3])),
    ]);
    let parents = BTreeMap::from([(j1, root), (j2, j1), (j3, j2), (j4, j3)]);
    let input = BTreeMap::from([
        (root, Mat4::identity()),
        (j1, Mat4::identity()),
        (j2, Mat4::translation(1.0, 0.0, 0.0)),
        (j3, Mat4::translation(1.5, 0.0, 0.0)),
    ]);
    let spring_bone = VrmSpringBone {
        colliders: Vec::new(),
        collider_groups: Vec::new(),
        // B first: the simulation must still step A before it.
        springs: vec![
            chain(vec![joint(j3, 1.0, 0.0, 0.5), joint(j4, 0.0, 0.0, 0.0)]),
            chain(vec![joint(j1, 0.0, 1.0, 0.4), joint(j2, 0.0, 0.0, 0.0)]),
        ],
    };
    let (mut simulation, skipped) = SpringSimulation::new(
        &spring_bone,
        &|node| rest.get(&node).cloned(),
        &|node| parents.get(&node).copied(),
        &|node| input.get(&node).copied(),
    );
    assert!(skipped.is_empty());
    for _ in 0..30 {
        let rotations: BTreeMap<NodeId, [f64; 4]> = simulation
            .step(&|node| input.get(&node).copied(), 1.0 / 30.0)
            .into_iter()
            .collect();
        // Pose j3 from the returned rotations: its head must sit where B's
        // simulated tail is one bone length away.
        let j1_world = local_matrix(&rest[&j1], rotations[&j1]);
        let j3_head = j1_world
            .compose(local_matrix(&rest[&j2], [0.0, 0.0, 0.0, 1.0]))
            .transform_point(rest[&j3].translation);
        let b = simulation
            .chains
            .iter()
            .find(|chain| chain.joints[0].node == j3)
            .unwrap();
        let gap = distance(j3_head, b.joints[0].current_tail);
        assert!(
            (gap - 1.0).abs() < 1e-9,
            "B simulated off its posed head: {gap}"
        );
    }
}

#[test]
fn a_scaled_collider_node_grows_the_sphere() {
    let rig = rig();
    // In world space the same sphere as above: the node doubles it.
    let collider = SpringCollider {
        node: rig.collider,
        shape: SpringShape::Sphere {
            offset: [0.4, -0.4, 0.0],
            radius: 0.25,
        },
    };
    let mut settings = joint(rig.joint, 0.0, 1.0, 0.4);
    settings.hit_radius = 0.05;
    let mut simulation = simulation(&rig, &spring_bone(&rig, settings, vec![collider]));
    let collider_node = rig.collider;
    let world = move |node| {
        Some(if node == collider_node {
            Mat4::scale(2.0, 2.0, 2.0)
        } else {
            Mat4::identity()
        })
    };
    let direction = tail_direction(run(&mut simulation, &world, 600));
    let gap = distance(direction, [0.8, -0.8, 0.0]);
    assert!(gap >= 0.55 - 1e-3, "{direction:?}, gap {gap}");
}

/// The tail's direction after the whole rig (parent and center) is carried
/// along +y, 0.1 a step, for a few steps.
fn carried(center: Option<NodeId>, rig: &Rig) -> [f64; 3] {
    let mut bone = spring_bone(rig, joint(rig.joint, 0.0, 0.0, 0.4), Vec::new());
    bone.springs[0].center = center;
    let mut simulation = simulation(rig, &bone);
    let mut last = [0.0, 0.0, 0.0, 1.0];
    for step in 1..=5 {
        let moved = Mat4::translation(0.0, 0.1 * step as f64, 0.0);
        last = simulation.step(&|_| Some(moved), 1.0 / 30.0)[0].1;
    }
    tail_direction(last)
}

#[test]
fn a_center_moving_with_the_rig_carries_no_inertia() {
    let rig = rig();
    // In world space the tail lags behind the move.
    let lagging = carried(None, &rig);
    assert!(lagging[1] < -0.1, "{lagging:?}");
    // Kept in the parent's space, it rides along at rest.
    let riding = carried(Some(rig.parent), &rig);
    assert!(distance(riding, [1.0, 0.0, 0.0]) < 1e-9, "{riding:?}");
}
