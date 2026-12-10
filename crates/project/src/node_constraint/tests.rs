use super::*;

fn rest_at(translation: [f64; 3]) -> BaseTrs {
    BaseTrs {
        translation,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    }
}

/// A quaternion turning `degrees` about unit `axis`.
fn turn(degrees: f64, axis: [f64; 3]) -> [f64; 4] {
    let half = degrees.to_radians() / 2.0;
    [
        axis[0] * half.sin(),
        axis[1] * half.sin(),
        axis[2] * half.sin(),
        half.cos(),
    ]
}

fn close(a: [f64; 4], b: [f64; 4]) -> bool {
    let dot: f64 = (0..4).map(|i| a[i] * b[i]).sum();
    dot.abs() > 1.0 - 1e-9
}

struct Scene {
    root: NodeId,
    source: NodeId,
    node: NodeId,
    /// The source's local rotation this frame.
    source_rotation: [f64; 4],
    source_at: [f64; 3],
    /// Where the constrained node is this frame.
    node_at: [f64; 3],
}

impl Scene {
    fn new(source_rotation: [f64; 4]) -> Self {
        Self {
            root: NodeId::new(),
            source: NodeId::new(),
            node: NodeId::new(),
            source_rotation,
            source_at: [0.0, 1.0, 0.0],
            node_at: [0.0; 3],
        }
    }

    fn solve(&self, kind: NodeConstraintKind, weight: f64) -> [f64; 4] {
        let constraint = NodeConstraint {
            node: self.node,
            source: self.source,
            kind,
            weight,
        };
        let (solver, skipped) = ConstraintSolver::new(
            &[constraint],
            &|node| {
                (node == self.source)
                    .then(|| rest_at(self.source_at))
                    .or((node == self.node).then(|| rest_at([0.0; 3])))
            },
            &|node| (node != self.root).then_some(self.root),
        );
        assert!(skipped.is_empty());
        let rotation = crate::animation_evaluation::quaternion_matrix(self.source_rotation);
        let (at, node_at) = (self.source_at, self.node_at);
        let results = solver.solve(&|node| {
            if node == self.source {
                Some(Mat4::translation(at[0], at[1], at[2]).compose(rotation))
            } else if node == self.node {
                Some(Mat4::translation(node_at[0], node_at[1], node_at[2]))
            } else {
                Some(Mat4::identity())
            }
        });
        results[0].1
    }
}

#[test]
fn rotation_copies_the_source_turn_and_weight_blends_it() {
    let scene = Scene::new(turn(90.0, [0.0, 0.0, 1.0]));
    assert!(close(
        scene.solve(NodeConstraintKind::Rotation, 1.0),
        turn(90.0, [0.0, 0.0, 1.0])
    ));
    assert!(close(
        scene.solve(NodeConstraintKind::Rotation, 0.5),
        turn(45.0, [0.0, 0.0, 1.0])
    ));
    assert!(close(
        scene.solve(NodeConstraintKind::Rotation, 0.0),
        [0.0, 0.0, 0.0, 1.0]
    ));
}

#[test]
fn roll_keeps_only_the_turn_about_its_axis() {
    // A twist about x, then a swing about z: roll on x keeps the twist.
    let twisted = quaternion_multiply(turn(30.0, [0.0, 0.0, 1.0]), turn(60.0, [1.0, 0.0, 0.0]));
    let scene = Scene::new(twisted);
    let roll = scene.solve(
        NodeConstraintKind::Roll {
            axis: [1.0, 0.0, 0.0],
        },
        1.0,
    );
    assert!(close(roll, turn(60.0, [1.0, 0.0, 0.0])), "{roll:?}");
}

#[test]
fn aim_points_its_axis_at_the_source() {
    let scene = Scene::new([0.0, 0.0, 0.0, 1.0]);
    let aim = scene.solve(
        NodeConstraintKind::Aim {
            axis: [1.0, 0.0, 0.0],
        },
        1.0,
    );
    let pointed = rotate(aim, [1.0, 0.0, 0.0]);
    assert!((pointed[1] - 1.0).abs() < 1e-9, "{pointed:?}");
}

#[test]
fn a_constraint_on_a_constrained_source_reads_its_result_and_loops_are_skipped() {
    let [root, a, b, c] = [(); 4].map(|_| NodeId::new());
    let rotation = |node, source| NodeConstraint {
        node,
        source,
        kind: NodeConstraintKind::Rotation,
        weight: 1.0,
    };
    // `a` follows `b`, listed first; `b` follows `c`, which is turned.
    let (solver, skipped) = ConstraintSolver::new(
        &[rotation(a, b), rotation(b, c)],
        &|_| Some(rest_at([0.0; 3])),
        &|node| (node != root).then_some(root),
    );
    assert!(skipped.is_empty());
    let c_turn = turn(40.0, [0.0, 1.0, 0.0]);
    let results: BTreeMap<_, _> = solver
        .solve(&|node| {
            Some(if node == c {
                crate::animation_evaluation::quaternion_matrix(c_turn)
            } else {
                Mat4::identity()
            })
        })
        .into_iter()
        .collect();
    assert!(close(results[&a], c_turn));

    let (solver, skipped) = ConstraintSolver::new(
        &[rotation(a, b), rotation(b, a)],
        &|_| Some(rest_at([0.0; 3])),
        &|node| (node != root).then_some(root),
    );
    assert_eq!(skipped.len(), 2);
    assert!(solver.solve(&|_| Some(Mat4::identity())).is_empty());
}

#[test]
fn aim_starts_from_where_the_node_is_posed() {
    let mut scene = Scene::new([0.0, 0.0, 0.0, 1.0]);
    // Rests at the origin but is posed at +x; the source sits at +y.
    scene.node_at = [1.0, 0.0, 0.0];
    let aim = scene.solve(
        NodeConstraintKind::Aim {
            axis: [1.0, 0.0, 0.0],
        },
        1.0,
    );
    let pointed = rotate(aim, [1.0, 0.0, 0.0]);
    let expected = [-(0.5f64.sqrt()), 0.5f64.sqrt(), 0.0];
    assert!(
        (0..3).all(|i| (pointed[i] - expected[i]).abs() < 1e-9),
        "{pointed:?}"
    );
}

#[test]
fn aim_under_a_constrained_parent_reads_its_solved_pose() {
    // `follower` copies `leader`'s 90° turn about z; `aimer`, one unit along
    // follower's +x, aims its +x at `target` (1, 1, 0).
    let [root, leader, follower, aimer, target] = [(); 5].map(|_| NodeId::new());
    let parents = BTreeMap::from([
        (leader, root),
        (follower, root),
        (aimer, follower),
        (target, root),
    ]);
    let constraints = [
        // Listed first: the solver must still solve follower before it.
        NodeConstraint {
            node: aimer,
            source: target,
            kind: NodeConstraintKind::Aim {
                axis: [1.0, 0.0, 0.0],
            },
            weight: 1.0,
        },
        NodeConstraint {
            node: follower,
            source: leader,
            kind: NodeConstraintKind::Rotation,
            weight: 1.0,
        },
    ];
    let (solver, skipped) = ConstraintSolver::new(
        &constraints,
        &|node| {
            Some(rest_at(if node == aimer {
                [1.0, 0.0, 0.0]
            } else {
                [0.0; 3]
            }))
        },
        &|node| parents.get(&node).copied(),
    );
    assert!(skipped.is_empty());
    let turned = crate::animation_evaluation::quaternion_matrix(turn(90.0, [0.0, 0.0, 1.0]));
    let results: BTreeMap<_, _> = solver
        .solve(&|node| {
            Some(if node == leader {
                turned
            } else if node == aimer {
                Mat4::translation(1.0, 0.0, 0.0)
            } else if node == target {
                Mat4::translation(1.0, 1.0, 0.0)
            } else {
                Mat4::identity()
            })
        })
        .into_iter()
        .collect();
    // Under the turned follower the aimer sits at (0, 1, 0), so +x must point
    // along world +x: in follower's frame that is -y.
    let pointed = rotate(results[&aimer], [1.0, 0.0, 0.0]);
    assert!((pointed[1] + 1.0).abs() < 1e-9, "{pointed:?}");
}

#[test]
fn rotation_from_a_descendant_source_is_not_a_loop() {
    // `node` copies the turn of `source`, its own child.
    let [root, node, source] = [(); 3].map(|_| NodeId::new());
    let parents = BTreeMap::from([(node, root), (source, node)]);
    let (solver, skipped) = ConstraintSolver::new(
        &[NodeConstraint {
            node,
            source,
            kind: NodeConstraintKind::Rotation,
            weight: 1.0,
        }],
        &|_| Some(rest_at([0.0; 3])),
        &|n| parents.get(&n).copied(),
    );
    assert!(skipped.is_empty(), "{skipped:?}");
    let q = turn(30.0, [0.0, 1.0, 0.0]);
    let results = solver.solve(&|n| {
        Some(if n == source {
            crate::animation_evaluation::quaternion_matrix(q)
        } else {
            Mat4::identity()
        })
    });
    assert!(close(results[0].1, q));
}

#[test]
fn posed_world_keeps_the_frame_translation_and_scale() {
    let [root, node] = [(); 2].map(|_| NodeId::new());
    // Rests at the origin, but this frame moves it to (2, 0, 0) and scales it 3×.
    let frame = Mat4::translation(2.0, 0.0, 0.0).compose(Mat4::scale(3.0, 3.0, 3.0));
    let solved = BTreeMap::from([(node, turn(90.0, [0.0, 0.0, 1.0]))]);
    let rests = BTreeMap::from([(node, rest_at([0.0; 3]))]);
    let world = posed_world(
        node,
        &|n| Some(if n == node { frame } else { Mat4::identity() }),
        &|n| (n == node).then_some(root),
        &solved,
        &rests,
        &mut BTreeMap::new(),
    )
    .unwrap();
    let origin = world.transform_point([0.0; 3]);
    let x = world.transform_point([1.0, 0.0, 0.0]);
    assert!((origin[0] - 2.0).abs() < 1e-9, "{origin:?}");
    // Turned 90° about z and still 3× long: +x lands at (2, 3, 0).
    assert!(
        (x[0] - 2.0).abs() < 1e-9 && (x[1] - 3.0).abs() < 1e-9,
        "{x:?}"
    );
}
