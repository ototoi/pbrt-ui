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
fn a_spring_whose_joints_are_not_a_chain_is_skipped() {
    let rig = rig();
    let spring_bone = spring_bone(&rig, joint(rig.joint, 1.0, 0.0, 0.5), Vec::new());
    let (simulation, skipped) = SpringSimulation::new(&spring_bone, &|_| None, &|_| None, &|_| {
        Some(Mat4::identity())
    });
    assert_eq!(skipped.len(), 1);
    assert!(simulation.inputs().is_empty());
}
