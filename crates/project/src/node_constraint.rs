//! VRM 1.0 node constraints (`VRMC_node_constraint`): rotation, roll and
//! aim, solved per frame from the posed scene so they can be baked.
//!
//! Each constraint gives its node's local rotation, blended from the rest
//! rotation by its weight:
//! - rotation: the rest rotation turned by the source's turn from its rest;
//! - roll: only the part of that turn about the axis, in the node's frame;
//! - aim: the rest rotation turned so the axis points at the source.
//!
//! A constraint is solved after any constraint on its source; an aim also
//! after any on an ancestor of its node or source, and reads the pose those
//! results give.
use crate::animation::quaternion_multiply;
use crate::animation_evaluation::{BaseTrs, slerp};
use crate::math::{Mat4, inverse};
use crate::spring_bone::{conjugate, from_to, normalize_quaternion, normalized, rotate};
use crate::vrma::rotation_of;
use crate::{NodeConstraint, NodeConstraintKind, NodeId};
use std::collections::{BTreeMap, BTreeSet};

pub struct ConstraintSolver {
    /// In dependency order.
    steps: Vec<Step>,
    /// Parents along every path from a constrained node or source upward.
    parents: BTreeMap<NodeId, NodeId>,
    /// Rest transforms of the constrained nodes.
    rests: BTreeMap<NodeId, BaseTrs>,
}

struct Step {
    constraint: NodeConstraint,
    /// Nodes whose constraints run first: the source, and for aim (which
    /// reads world positions) the ancestors of node and source.
    after: BTreeSet<NodeId>,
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
        let mut parents = BTreeMap::new();
        let mut ancestors = |node: NodeId| {
            let mut found = BTreeSet::new();
            let mut current = node;
            while let Some(up) = parent(current) {
                parents.insert(current, up);
                if !found.insert(up) {
                    break;
                }
                current = up;
            }
            found
        };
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
            // Rotation and roll read only the source's local rotation.
            let mut after = BTreeSet::from([constraint.source]);
            if matches!(constraint.kind, NodeConstraintKind::Aim { .. }) {
                after.extend(ancestors(constraint.node));
                after.extend(ancestors(constraint.source));
            }
            pending.push(Step {
                constraint: constraint.clone(),
                after,
                node_rest,
                node_parent,
                source_rest,
                source_parent,
            });
        }
        // A step runs once no pending step constrains a node it depends on.
        let mut steps = Vec::new();
        while !pending.is_empty() {
            let ready: Vec<usize> = (0..pending.len())
                .filter(|&i| {
                    !pending
                        .iter()
                        .any(|other| pending[i].after.contains(&other.constraint.node))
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
        let rests = steps
            .iter()
            .map(|step| (step.constraint.node, step.node_rest.clone()))
            .collect();
        (
            Self {
                steps,
                parents,
                rests,
            },
            skipped,
        )
    }

    /// Each constrained node's local rotation (x, y, z, w) for the frame
    /// whose world matrices `world` gives.
    pub fn solve(&self, world: &dyn Fn(NodeId) -> Option<Mat4>) -> Vec<(NodeId, [f64; 4])> {
        let mut solved: BTreeMap<NodeId, [f64; 4]> = BTreeMap::new();
        let mut results = Vec::new();
        let parent = |node: NodeId| self.parents.get(&node).copied();
        for step in &self.steps {
            let constraint = &step.constraint;
            // The frame pose with the constraints solved so far applied.
            let posed = |node: NodeId| {
                posed_world(
                    node,
                    world,
                    &parent,
                    &solved,
                    &self.rests,
                    &mut BTreeMap::new(),
                )
            };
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
                        (posed(step.node_parent), posed(constraint.source))
                    else {
                        continue;
                    };
                    let parent_rotation = rotation_of(&parent);
                    // Where the node is this frame; its rest rotation stays the baseline.
                    let position = posed(constraint.node)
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

/// `node`'s world matrix with the `solved` local rotations applied: the
/// nearest solved ancestor (or `node` itself) is re-posed under its own
/// re-posed parent, and the rest of the path keeps its frame pose (`raw`).
pub(crate) fn posed_world(
    node: NodeId,
    raw: &dyn Fn(NodeId) -> Option<Mat4>,
    parent: &dyn Fn(NodeId) -> Option<NodeId>,
    solved: &BTreeMap<NodeId, [f64; 4]>,
    rest: &BTreeMap<NodeId, BaseTrs>,
    cache: &mut BTreeMap<NodeId, Option<Mat4>>,
) -> Option<Mat4> {
    if let Some(known) = cache.get(&node) {
        return *known;
    }
    let mut anchor = Some(node);
    while let Some(current) = anchor {
        if solved.contains_key(&current) {
            break;
        }
        anchor = parent(current);
    }
    let result = match anchor {
        None => raw(node),
        Some(anchor) => (|| {
            let anchor_parent = parent(anchor)?;
            let parent_world = posed_world(anchor_parent, raw, parent, solved, rest, cache)?;
            // Keep the frame's local translation and scale; only the rotation
            // is the solved one.
            let mut local = rest.get(&anchor)?.clone();
            if let (Some(up), Some(here)) = (raw(anchor_parent), raw(anchor))
                && let Some(up) = inverse(up)
            {
                let frame = up.compose(here);
                local.translation = frame.transform_point([0.0; 3]);
                let m = frame.0;
                local.scale = std::array::from_fn(|j| {
                    (m[j] * m[j] + m[4 + j] * m[4 + j] + m[8 + j] * m[8 + j]).sqrt()
                });
            }
            let anchor_world =
                parent_world.compose(crate::spring_bone::local_matrix(&local, solved[&anchor]));
            if anchor == node {
                return Some(anchor_world);
            }
            Some(
                anchor_world
                    .compose(inverse(raw(anchor)?)?)
                    .compose(raw(node)?),
            )
        })(),
    };
    cache.insert(node, result);
    result
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(test)]
#[path = "node_constraint/tests.rs"]
mod tests;
