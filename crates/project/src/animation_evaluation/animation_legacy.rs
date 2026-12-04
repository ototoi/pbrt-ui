//! Legacy shutter-animation compatibility checks.
use super::*;
use std::collections::{BTreeSet, VecDeque};

pub(super) fn matching_animators_from_scene(
    scene: &SceneDocument,
    document: &ProjectDocument,
    binding: &str,
) -> Vec<NodeId> {
    scene
        .nodes
        .values()
        .filter(|node| {
            effective_binding(scene, document, node).is_some_and(|b| b == binding)
                && animation_target_kind(&node.data)
        })
        .map(|node| node.id)
        .collect()
}

pub(super) fn old_animated_diagnostics(
    view: &SceneView<'_>,
    evaluated: &EvaluatedScene,
) -> Vec<AnimationDiagnostic> {
    let mut ids: BTreeSet<NodeId> = view.scene.nodes.keys().copied().collect();
    ids.extend(referenced_definition_nodes(view));
    let mut result = Vec::new();
    for id in ids {
        let node = view
            .scene
            .nodes
            .get(&id)
            .or_else(|| view.document.definition_nodes.get(&id));
        // Intermediate transform/state nodes do not count. Only actual final
        // object poses and camera poses may make a scene legacy-animated.
        if !node.is_some_and(is_object_node) {
            continue;
        }
        let scene = view.scene;
        let start = node_world(evaluated, scene, id).or_else(|| {
            // Referenced definitions are evaluated separately in `EvaluatedScene`.
            evaluated.nodes.get(&id).map(|s| s.start)
        });
        let end = node_world_end(evaluated, scene, id)
            .or_else(|| evaluated.nodes.get(&id).map(|s| s.end));
        if let (Some(start), Some(end)) = (start, end)
            && start != end
        {
            result.push(diag(
                "animation_legacy_animated_transform",
                "scene has legacy AnimatedTransform; timeline selection requires a static base pose".into(),
                Some(id),
                None,
                Vec::new(),
                None,
            ));
        }
        if let Some(node) = node
            && let NodeKind::Entity {
                pose: Some(pose), ..
            } = &node.data
            && pose.start != pose.end
        {
            result.push(diag(
                "animation_legacy_animated_transform",
                "camera has legacy animated pose; timeline selection requires a static base pose"
                    .into(),
                Some(id),
                None,
                Vec::new(),
                None,
            ));
        }
    }
    result
}

pub fn legacy_animated_diagnostics(view: &SceneView<'_>) -> Vec<AnimationDiagnostic> {
    match evaluate(view) {
        Ok(evaluated) => old_animated_diagnostics(view, &evaluated),
        Err(error) => vec![diag(
            "animation_base_evaluation_failed",
            error.to_string(),
            None,
            None,
            Vec::new(),
            None,
        )],
    }
}

fn referenced_definition_nodes(view: &SceneView<'_>) -> BTreeSet<NodeId> {
    let mut queue = VecDeque::new();
    let mut seen_resources = BTreeSet::new();
    let mut seen_nodes = BTreeSet::new();
    let mut roots = Vec::new();
    for node in view.scene.nodes.values() {
        if let NodeKind::Instance { definition } = node.data {
            roots.push(definition);
        }
    }
    queue.extend(roots);
    while let Some(resource) = queue.pop_front() {
        if !seen_resources.insert(resource) {
            continue;
        }
        let Some(res) = view.document.resources.get(&resource) else {
            continue;
        };
        if res.kind != ResourceKind::ObjectDefinition {
            continue;
        }
        if let Some(root) = res.definition_scope {
            seen_nodes.insert(root);
            queue.extend(definition_instances(view, root));
        }
    }
    // Expand referenced definition bodies into their node ids.
    let mut out = BTreeSet::new();
    let mut node_queue: VecDeque<NodeId> = seen_nodes.iter().copied().collect();
    while let Some(id) = node_queue.pop_front() {
        if !out.insert(id) {
            continue;
        }
        if let Some(NodeKind::Scope { children, .. }) =
            view.document.definition_nodes.get(&id).map(|n| &n.data)
        {
            node_queue.extend(children.iter().copied());
        }
    }
    out
}

fn definition_instances(view: &SceneView<'_>, root: NodeId) -> Vec<ResourceId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(node) = view.document.definition_nodes.get(&id) {
            if let NodeKind::Instance { definition } = node.data {
                out.push(definition);
            }
            if let NodeKind::Scope { children, .. } = &node.data {
                stack.extend(children.iter().copied());
            }
        }
    }
    out
}
