//! VRM 1.0 node constraints (`VRMC_node_constraint`): rotation, roll and
//! aim, solved per frame from the posed scene so they can be baked.
//!
//! Each constraint gives its node's local rotation, blended from the rest
//! rotation by its weight:
//! - rotation: the rest rotation turned by the source's turn from its rest;
//! - roll: only the part of that turn about the axis, in the node's frame;
//! - aim: the rest rotation turned so the axis points at the source.
//!
//! shortcut: aim reads its parent's frame pose, not a pose another
//! constraint solved this frame; chain them through `source` only.
use crate::animation::quaternion_multiply;
use crate::animation_evaluation::{BaseTrs, slerp};
use crate::math::{Mat4, inverse};
use crate::spring_bone::{conjugate, from_to, normalize_quaternion, normalized, rotate};
use crate::vrma::rotation_of;
use crate::{NodeConstraint, NodeConstraintKind, NodeId};
use std::collections::BTreeMap;

pub struct ConstraintSolver {
    /// Sources first, so a constraint on a constrained node reads its result.
    steps: Vec<Step>,
}

struct Step {
    constraint: NodeConstraint,
    node_rest: BaseTrs,
    node_parent: NodeId,
    source_rest: BaseTrs,
    source_parent: NodeId,
}

impl ConstraintSolver {
    /// `rest` gives a node's local rest transform and `parent` its parent.
    /// A constraint whose nodes have no rest pose or parent, or that sits in
    /// a loop of constraints, is left out and named in the second value.
    pub fn new(
        constraints: &[NodeConstraint],
        rest: &dyn Fn(NodeId) -> Option<BaseTrs>,
        parent: &dyn Fn(NodeId) -> Option<NodeId>,
    ) -> (Self, Vec<(NodeId, &'static str)>) {
        let mut skipped = Vec::new();
        let mut pending: Vec<Step> = Vec::new();
        for constraint in constraints {
            let (Some(node_rest), Some(node_parent), Some(source_rest), Some(source_parent)) = (
                rest(constraint.node),
                parent(constraint.node),
                rest(constraint.source),
                parent(constraint.source),
            ) else {
                skipped.push((constraint.node, "its node or source has no rest pose"));
                continue;
            };
            pending.push(Step {
                constraint: constraint.clone(),
                node_rest,
                node_parent,
                source_rest,
                source_parent,
            });
        }
        // Order by source: a step runs once no pending step drives its source.
        let mut steps = Vec::new();
        while !pending.is_empty() {
            let ready: Vec<usize> = (0..pending.len())
                .filter(|&i| {
                    !pending
                        .iter()
                        .any(|other| other.constraint.node == pending[i].constraint.source)
                })
                .collect();
            if ready.is_empty() {
                skipped.extend(
                    pending
                        .drain(..)
                        .map(|step| (step.constraint.node, "it is part of a loop of constraints")),
                );
                break;
            }
            for i in ready.into_iter().rev() {
                steps.push(pending.remove(i));
            }
        }
        (Self { steps }, skipped)
    }

    /// Each constrained node's local rotation (x, y, z, w) for the frame
    /// whose world matrices `world` gives.
    pub fn solve(&self, world: &dyn Fn(NodeId) -> Option<Mat4>) -> Vec<(NodeId, [f64; 4])> {
        let mut solved: BTreeMap<NodeId, [f64; 4]> = BTreeMap::new();
        let mut results = Vec::new();
        for step in &self.steps {
            let constraint = &step.constraint;
            let source_local = match solved.get(&constraint.source) {
                Some(rotation) => *rotation,
                None => {
                    let (Some(parent), Some(source)) =
                        (world(step.source_parent), world(constraint.source))
                    else {
                        continue;
                    };
                    let Some(parent_inverse) = inverse(parent) else {
                        continue;
                    };
                    rotation_of(&parent_inverse.compose(source))
                }
            };
            let rest = step.node_rest.rotation;
            let target = match constraint.kind {
                NodeConstraintKind::Rotation => quaternion_multiply(
                    rest,
                    quaternion_multiply(conjugate(step.source_rest.rotation), source_local),
                ),
                NodeConstraintKind::Roll { axis } => {
                    // The source's turn, seen in the node's rest frame.
                    let turn =
                        quaternion_multiply(source_local, conjugate(step.source_rest.rotation));
                    let turn =
                        quaternion_multiply(conjugate(rest), quaternion_multiply(turn, rest));
                    let swing = from_to(axis, rotate(turn, axis));
                    quaternion_multiply(rest, quaternion_multiply(conjugate(swing), turn))
                }
                NodeConstraintKind::Aim { axis } => {
                    let (Some(parent), Some(source)) =
                        (world(step.node_parent), world(constraint.source))
                    else {
                        continue;
                    };
                    let parent_rotation = rotation_of(&parent);
                    // Where the node is this frame; its rest rotation stays the baseline.
                    let position = world(constraint.node)
                        .map(|node| node.transform_point([0.0; 3]))
                        .unwrap_or_else(|| parent.transform_point(step.node_rest.translation));
                    let from = rotate(quaternion_multiply(parent_rotation, rest), axis);
                    let Some(to) = normalized(sub(source.transform_point([0.0; 3]), position))
                    else {
                        continue;
                    };
                    let turn = quaternion_multiply(
                        conjugate(parent_rotation),
                        quaternion_multiply(from_to(from, to), parent_rotation),
                    );
                    quaternion_multiply(turn, rest)
                }
            };
            let local = normalize_quaternion(slerp(
                &rest,
                &normalize_quaternion(target),
                constraint.weight,
            ));
            solved.insert(constraint.node, local);
            results.push((constraint.node, local));
        }
        results
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(test)]
#[path = "node_constraint/tests.rs"]
mod tests;
