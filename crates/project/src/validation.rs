use crate::*;
use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 250_000;
const MAX_DEPTH: usize = 256;

/// `Assets/`-relative placement. Full grammar checks live in the folder store
///; the model only rejects absolute, empty and traversing paths.
fn location(value: &str) -> Result<()> {
    if value.is_empty()
        || value.contains('\\')
        || value.starts_with('/')
        || value
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
    {
        return Err(invalid(
            "location must be a relative path without traversal",
        ));
    }
    Ok(())
}

/// A user item's placement: a valid location outside the reserved
/// `@builtin` folder, which only built-in asset records use.
fn user_location(value: &str) -> Result<()> {
    location(value)?;
    if crate::builtin_assets::is_builtin_location(value) {
        return Err(invalid("built-in locations are reserved"));
    }
    Ok(())
}

fn normalize_location(value: &str) -> String {
    value.to_lowercase()
}

pub(crate) fn validate(doc: &ProjectDocument) -> Result<()> {
    if doc.title.trim().is_empty() {
        return Err(invalid("project title is empty"));
    }
    if let Some(scene) = doc.default_scene
        && !doc.scenes.contains_key(&scene)
    {
        return Err(invalid("default scene does not exist"));
    }
    let scene_nodes = doc.scenes.values().map(|s| s.nodes.len()).sum::<usize>();
    if scene_nodes + doc.definition_nodes.len() > MAX_NODES
        || doc.resources.len() > MAX_NODES
        || doc.assets.len() > MAX_NODES
    {
        return Err(ProjectError::ResourceLimit("project record count".into()));
    }
    validate_imports(doc)?;

    let mut ids = BTreeSet::new();
    let mut uuid_ids = BTreeSet::from([doc.id.0]);
    let mut locations = BTreeMap::<String, String>::new();
    // Built-in asset records sit in the virtual `@builtin` folder.
    let mut builtin_locations = BTreeSet::new();
    for (id, scene) in &doc.scenes {
        if id != &scene.id {
            return Err(invalid("scene id does not match map key"));
        }
        if !uuid_ids.insert(id.0) {
            return Err(invalid("project UUID is repeated across records"));
        }
        if scene.label.trim().is_empty() {
            return Err(invalid("scene label is empty"));
        }
        user_location(&scene.location)?;
        if let Some(other) = locations.insert(normalize_location(&scene.location), "scene".into()) {
            return Err(invalid(format!(
                "duplicate item location (scene and {other})"
            )));
        }
        for node in scene.nodes.keys() {
            if !ids.insert(*node) {
                return Err(invalid("node id is repeated across scenes or definitions"));
            }
            if !uuid_ids.insert(node.0) {
                return Err(invalid("project UUID is repeated across records"));
            }
        }
    }
    for id in doc.definition_nodes.keys() {
        if !ids.insert(*id) {
            return Err(invalid("node id is repeated across scenes or definitions"));
        }
        if !uuid_ids.insert(id.0) {
            return Err(invalid("project UUID is repeated across records"));
        }
    }

    for (id, asset) in &doc.assets {
        if id != &asset.id {
            return Err(invalid("asset id does not match map key"));
        }
        if !uuid_ids.insert(id.0) {
            return Err(invalid("project UUID is repeated across records"));
        }
        if crate::builtin_assets::builtin_asset(*id)
            .is_some_and(|builtin| builtin.location == asset.location)
        {
            builtin_locations.insert(normalize_location(&asset.location));
        } else {
            user_location(&asset.location)?;
        }
        if let Some(other) = locations.insert(normalize_location(&asset.location), "asset".into()) {
            return Err(invalid(format!(
                "duplicate item location (asset and {other})"
            )));
        }
        if asset.media_type.trim().is_empty() {
            return Err(invalid("asset media type is empty"));
        }
        if asset.sha256.len() != 64
            || !asset
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid object SHA-256"));
        }
        if let Some(origin) = &asset.origin {
            if origin.logical_path.trim().is_empty() {
                return Err(invalid("asset origin path is empty"));
            }
            if let Some(origin) = &origin.origin {
                validate_origin(doc, origin)?;
            }
        }
        let mut references = BTreeSet::new();
        for target in &asset.references {
            if target == id || !references.insert(*target) || !doc.assets.contains_key(target) {
                return Err(invalid(
                    "asset payload reference is missing, duplicated, or self-referential",
                ));
            }
        }
    }

    for (id, resource) in &doc.resources {
        if id != &resource.id {
            return Err(invalid("resource id does not match map key"));
        }
        if !uuid_ids.insert(id.0) {
            return Err(invalid("project UUID is repeated across records"));
        }
        revision(&resource.edition)?;
        if resource.label.trim().is_empty() {
            return Err(invalid("resource label is empty"));
        }
        user_location(&resource.location)?;
        if let Some(other) =
            locations.insert(normalize_location(&resource.location), "resource".into())
        {
            return Err(invalid(format!(
                "duplicate item location (resource and {other})"
            )));
        }
        if let Some(origin) = &resource.origin {
            validate_origin(doc, origin)?;
        }
        parameters(doc, &resource.parameters)?;
        if (resource.kind == ResourceKind::Texture) != resource.texture_value_type.is_some() {
            return Err(invalid("texture value type is required only for textures"));
        }
        if resource.kind == ResourceKind::ObjectDefinition {
            let scope = resource
                .definition_scope
                .and_then(|id| doc.definition_nodes.get(&id));
            if !matches!(
                scope.map(|n| &n.data),
                Some(NodeKind::Scope {
                    scope: ScopeKind::ObjectDefinition,
                    ..
                })
            ) {
                return Err(invalid(
                    "object definition requires its own definition scope",
                ));
            }
            if !resource.parameters.is_empty() {
                return Err(invalid("object definition parameters belong to its body"));
            }
        } else if resource.definition_scope.is_some() || resource.implementation.is_empty() {
            return Err(invalid(
                "invalid resource implementation or definition scope",
            ));
        }
        if resource.kind == ResourceKind::SpectrumData {
            spectrum_data(resource)?;
        }
        if let Some(declared) = &resource.declared_in {
            if resource.kind == ResourceKind::Material && declared.transform.is_some() {
                return Err(invalid("material declarations do not capture transforms"));
            }
            if let Some(transform) = &declared.transform {
                if !transform
                    .start
                    .iter()
                    .chain(&transform.end)
                    .all(|v| v.is_finite())
                {
                    return Err(invalid("captured declaration transform is not finite"));
                }
                if transform.start != transform.end {
                    return Err(invalid("captured declaration transform is animated"));
                }
            }
            if let Some(graphics) = &declared.graphics {
                state(doc, &StateOperation::Material(graphics.material.clone()))?;
                state(
                    doc,
                    &StateOperation::Medium {
                        inside: graphics.inside_medium,
                        outside: graphics.outside_medium,
                    },
                )?;
                if graphics.color_space.is_empty() {
                    return Err(invalid("captured color space is empty"));
                }
            }
            if resource.kind == ResourceKind::Texture && declared.graphics.is_some() {
                return Err(invalid("texture captures only its transform"));
            }
        }
    }

    for (id, import) in &doc.imports {
        if id != &import.id || !uuid_ids.insert(id.0) {
            return Err(invalid("project UUID is repeated or mismatched"));
        }
        for source in import.sources.keys() {
            if !uuid_ids.insert(source.0) {
                return Err(invalid("project UUID is repeated across records"));
            }
        }
        for occurrence in import.occurrences.keys() {
            if !uuid_ids.insert(occurrence.0) {
                return Err(invalid("project UUID is repeated across records"));
            }
        }
    }

    for (id, node) in &doc.definition_nodes {
        if id != &node.id {
            return Err(invalid("node id does not match map key"));
        }
        validate_node(doc, node)?;
    }

    for scene in doc.scenes.values() {
        validate_scene(doc, scene)?;
    }
    validate_definitions(doc)?;

    let explicit_folders = doc
        .folders
        .iter()
        .map(|folder| normalize_location(folder))
        .collect::<BTreeSet<_>>();
    let mut item_parent_counts = BTreeMap::<String, usize>::new();
    for path in locations.keys() {
        if let Some((parent, _)) = path.rsplit_once('/') {
            *item_parent_counts.entry(parent.to_owned()).or_default() += 1;
        }
    }
    for path in locations.keys() {
        if let Some((parent, _)) = path.rsplit_once('/')
            && !builtin_locations.contains(path)
            && !explicit_folders.contains(parent)
            && item_parent_counts.get(parent).copied().unwrap_or_default() < 2
        {
            return Err(invalid("item parent folder does not exist"));
        }
    }
    let mut folder_locations = BTreeMap::new();
    for folder in &doc.folders {
        user_location(folder)?;
        let normalized = normalize_location(folder);
        if folder_locations.insert(normalized.clone(), ()).is_some() {
            return Err(invalid("duplicate folder location"));
        }
        if locations.contains_key(&normalized) {
            return Err(invalid("folder location collides with project item"));
        }
        let mut parent = std::path::Path::new(folder).parent();
        while let Some(p) = parent {
            if p.as_os_str().is_empty() {
                break;
            }
            let parent_key = normalize_location(&p.to_string_lossy());
            if !explicit_folders.contains(&parent_key)
                && !item_parent_counts.contains_key(&parent_key)
            {
                return Err(invalid("folder parent does not exist"));
            }
            parent = p.parent();
        }
    }

    validate_resource_cycles(doc)?;
    objects(doc)?;
    Ok(())
}

fn validate_node(doc: &ProjectDocument, node: &Node) -> Result<()> {
    revision(&node.edition)?;
    // Definition nodes are checked in validate_definitions; an unpacked
    // group carries the humanoid into its scene.
    if let Some(vrm) = &node.vrm
        && !doc.definition_nodes.contains_key(&node.id)
    {
        if !vrm.humanoid.contains_key("hips") {
            return Err(invalid("VRM humanoid is missing required hips bone"));
        }
        let scene = doc
            .scenes
            .values()
            .find(|scene| scene.nodes.contains_key(&node.id));
        if let Some((bone, id)) = vrm
            .humanoid
            .iter()
            .find(|(_, id)| !scene.is_some_and(|scene| scene.nodes.contains_key(id)))
        {
            return Err(invalid(format!(
                "VRM humanoid bone `{bone}` references node {id} outside its scene"
            )));
        }
        if let Some(scene) = scene {
            let members = node_subtree(node.id, &scene.nodes);
            validate_vrm_expressions(vrm, &members)?;
        }
    }
    if node
        .morph_weights
        .as_ref()
        .is_some_and(|weights| weights.iter().any(|weight| !weight.is_finite()))
    {
        return Err(invalid("morph weights must be finite"));
    }
    if let Some(origin) = &node.origin {
        validate_origin(doc, origin)?;
    }
    if node
        .animator
        .as_ref()
        .is_some_and(|animator| animator.binding.trim().is_empty())
    {
        return Err(invalid("Animator binding is empty"));
    }
    if node.animator.is_some()
        && !matches!(
            node.data,
            NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::ObjectDefinition,
                ..
            } | NodeKind::Instance { .. }
                | NodeKind::Entity {
                    entity: EntityKind::Shape
                        | EntityKind::Light
                        | EntityKind::AreaLight
                        | EntityKind::Camera,
                    ..
                }
        )
    {
        return Err(invalid("Animator is not supported on this node kind"));
    }
    if node.binding_override.is_some() && !matches!(node.data, NodeKind::Instance { .. }) {
        return Err(invalid("binding override belongs to a non-instance node"));
    }
    if let Some(skin) = &node.skin {
        if !matches!(
            node.data,
            NodeKind::Entity {
                entity: EntityKind::Shape,
                ..
            }
        ) {
            return Err(invalid("Skin is only supported on shape nodes"));
        }
        if skin.joints.len() != skin.inverse_bind.len() {
            return Err(invalid(
                "Skin joint count does not match the inverse bind matrix count",
            ));
        }
        if skin
            .inverse_bind
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err(invalid("Skin inverse bind matrix is not finite"));
        }
        if let Some(missing) = skin.joints.iter().find(|id| {
            !doc.definition_nodes.contains_key(id)
                && !doc
                    .scenes
                    .values()
                    .any(|scene| scene.nodes.contains_key(id))
        }) {
            return Err(invalid(format!(
                "Skin references missing joint node {missing}"
            )));
        }
    }
    match &node.data {
        NodeKind::State { operation } => state(doc, operation)?,
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation,
            parameters: params,
            ..
        } if implementation.is_empty() => {
            if !params.is_empty() {
                return Err(invalid("cleared area light cannot have parameters"));
            }
        }
        NodeKind::Entity {
            entity,
            implementation,
            parameters: params,
            pose,
        } => {
            if implementation.is_empty() {
                return Err(invalid("empty entity/configuration implementation"));
            }
            if let Some(pose) = pose {
                // a pose is a camera's own value; no other entity kind
                // has a camera-to-world matrix.
                if *entity != EntityKind::Camera {
                    return Err(invalid("only a camera can hold a pose"));
                }
                if !(pose.start.iter().chain(&pose.end).all(|v| v.is_finite())) {
                    return Err(invalid("camera pose is not finite"));
                }
                if pose.start != pose.end {
                    return Err(invalid("camera pose is animated"));
                }
            }
            parameters(doc, params)?;
        }
        NodeKind::Configuration {
            implementation,
            parameters: params,
            ..
        } => {
            if implementation.is_empty() {
                return Err(invalid("empty entity/configuration implementation"));
            }
            parameters(doc, params)?;
        }
        NodeKind::Instance { definition } => {
            resource(doc, *definition, ResourceKind::ObjectDefinition)?
        }
        NodeKind::Option { name, value } => {
            if name.is_empty() {
                return Err(invalid("Option requires a name"));
            }
            if matches!(value, OptionValue::String(text) if text.is_empty()) {
                return Err(invalid("Option string value is empty"));
            }
            if matches!(value, OptionValue::Float(FloatValue::Finite(n)) if !n.is_finite()) {
                return Err(invalid("Option float value is not finite"));
            }
        }
        NodeKind::Scope { .. } => {}
    }
    Ok(())
}

/// One scene's roots and owned nodes. This also rejects cycles and nodes that
/// no root reaches.
fn validate_scene(doc: &ProjectDocument, scene: &SceneDocument) -> Result<()> {
    for (id, node) in &scene.nodes {
        if id != &node.id {
            return Err(invalid("node id does not match map key"));
        }
    }
    if !matches!(
        scene.nodes.get(&scene.world).map(|n| &n.data),
        Some(NodeKind::Scope {
            scope: ScopeKind::World,
            ..
        })
    ) {
        return Err(invalid("scene world must reference a World scope"));
    }
    if let Some(camera) = scene.render_camera
        && (!scene.options.contains(&camera)
            || !matches!(
                scene.nodes.get(&camera).map(|node| &node.data),
                Some(NodeKind::Entity {
                    entity: EntityKind::Camera,
                    ..
                })
            ))
    {
        return Err(invalid(
            "render camera must reference a Camera in the same scene",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut owned_objects = BTreeSet::new();
    let mut stack = vec![(scene.world, 0usize, false, false, false)];
    stack.extend(scene.options.iter().map(|id| (*id, 0, true, false, false)));
    while let Some((id, depth, options, in_definition, world_direct)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err(ProjectError::ResourceLimit("project scope depth".into()));
        }
        if !seen.insert(id) {
            return Err(invalid("node has multiple owners or forms a cycle"));
        }
        let node = scene
            .nodes
            .get(&id)
            .ok_or_else(|| invalid("missing child node"))?;
        validate_node(doc, node)?;
        match &node.data {
            NodeKind::Scope {
                scope,
                children,
                owned_object,
                parent_camera,
            } => {
                if options {
                    return Err(invalid("graphics scopes require World"));
                }
                if *scope == ScopeKind::World && id != scene.world {
                    return Err(invalid("nested World scope"));
                }
                if *scope == ScopeKind::ObjectDefinition {
                    return Err(invalid(
                        "object definition scopes belong to definition_nodes",
                    ));
                }
                if let Some(camera) = *parent_camera {
                    // a camera-attached group sits at the World level and
                    // points at a Camera of the same scene's Options; the
                    // camera itself cannot own children.
                    if *scope != ScopeKind::Attribute {
                        return Err(invalid("parent camera is valid only on an Attribute scope"));
                    }
                    if !world_direct {
                        return Err(invalid(
                            "a parent camera group must be a direct child of World",
                        ));
                    }
                    if !scene.options.contains(&camera)
                        || !matches!(
                            scene.nodes.get(&camera).map(|node| &node.data),
                            Some(NodeKind::Entity {
                                entity: EntityKind::Camera,
                                ..
                            })
                        )
                    {
                        return Err(invalid(
                            "parent camera must reference a Camera in the scene options",
                        ));
                    }
                }
                validate_owned_object(
                    *scope,
                    *owned_object,
                    children,
                    &scene.nodes,
                    &mut owned_objects,
                )?;
                let parent_is_world = id == scene.world;
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .map(move |id| (*id, depth + 1, options, in_definition, parent_is_world)),
                );
            }
            NodeKind::State {
                operation: StateOperation::Material(_) | StateOperation::ReverseOrientation,
            } if options => {
                return Err(invalid("world graphics state in Options"));
            }
            NodeKind::Configuration { .. } | NodeKind::Option { .. } if !options => {
                return Err(invalid("render configuration must be in Options"));
            }
            NodeKind::Entity {
                entity: EntityKind::Camera,
                ..
            } if !options => return Err(invalid("camera must be in Options")),
            NodeKind::Entity {
                entity: EntityKind::Shape | EntityKind::Light | EntityKind::AreaLight,
                ..
            }
            | NodeKind::Instance { .. }
                if options =>
            {
                return Err(invalid("world entity in Options"));
            }
            NodeKind::Instance { .. } if in_definition => {
                return Err(invalid(
                    "nested instances are not supported in object definitions",
                ));
            }
            _ => {}
        }
    }
    if seen.len() != scene.nodes.len() {
        return Err(invalid("unreachable scene nodes"));
    }
    Ok(())
}

/// Every definition node is owned by exactly one object definition, rooted at
/// the resource's `definition_scope`.
fn validate_definitions(doc: &ProjectDocument) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut owned_objects = BTreeSet::new();
    let mut roots = BTreeSet::new();
    for resource in doc.resources.values() {
        let Some(root) = resource.definition_scope else {
            continue;
        };
        if !roots.insert(root) {
            return Err(invalid(
                "definition scope belongs to more than one resource",
            ));
        }
        if !matches!(
            doc.definition_nodes.get(&root).map(|n| &n.data),
            Some(NodeKind::Scope {
                scope: ScopeKind::ObjectDefinition,
                ..
            })
        ) {
            return Err(invalid(
                "definition scope must be an ObjectDefinition scope",
            ));
        }
        let mut stack = vec![(root, 0usize)];
        let mut definition_nodes = BTreeSet::new();
        while let Some((id, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(ProjectError::ResourceLimit("project scope depth".into()));
            }
            if !seen.insert(id) {
                return Err(invalid(
                    "definition node has multiple owners or forms a cycle",
                ));
            }
            definition_nodes.insert(id);
            let node = doc
                .definition_nodes
                .get(&id)
                .ok_or_else(|| invalid("missing definition node"))?;
            match &node.data {
                NodeKind::Scope {
                    scope: ScopeKind::ObjectDefinition,
                    ..
                } if id != root => {
                    return Err(invalid("nested object definition scope"));
                }
                NodeKind::Scope {
                    scope,
                    children,
                    owned_object,
                    parent_camera,
                } => {
                    if *scope == ScopeKind::World {
                        return Err(invalid("nested World scope"));
                    }
                    if parent_camera.is_some() {
                        // only a World-level group can attach to a
                        // camera; a definition tree has no World.
                        return Err(invalid(
                            "a camera-attached group must be a direct child of World",
                        ));
                    }
                    validate_owned_object(
                        *scope,
                        *owned_object,
                        children,
                        &doc.definition_nodes,
                        &mut owned_objects,
                    )?;
                    stack.extend(children.iter().rev().map(|child| (*child, depth + 1)));
                }
                NodeKind::Configuration { .. } | NodeKind::Option { .. } => {
                    return Err(invalid("render configuration must be in Options"));
                }
                NodeKind::Instance { .. } => {
                    return Err(invalid(
                        "nested instances are not supported in object definitions",
                    ));
                }
                _ => {}
            }
        }
        // Any node of the definition may carry the VRM humanoid (a copied
        // unpacked group sits below the new root); its bones stay inside.
        for id in &definition_nodes {
            let owner = &doc.definition_nodes[id];
            let Some(vrm) = owner.vrm.as_ref() else {
                continue;
            };
            if !vrm.humanoid.contains_key("hips") {
                return Err(invalid("VRM humanoid is missing required hips bone"));
            }
            if let Some((bone, id)) = vrm
                .humanoid
                .iter()
                .find(|(_, id)| !definition_nodes.contains(id))
            {
                return Err(invalid(format!(
                    "VRM humanoid bone `{bone}` references node {id} outside its Object Definition"
                )));
            }
            let members = node_subtree(*id, &doc.definition_nodes);
            validate_vrm_expressions(vrm, &members)?;
        }
    }
    if seen.len() != doc.definition_nodes.len() {
        return Err(invalid("unreachable definition nodes"));
    }
    Ok(())
}

fn validate_vrm_expressions(vrm: &crate::Vrm, members: &BTreeSet<NodeId>) -> Result<()> {
    for (name, weight) in &vrm.expression_weights {
        if !vrm.expressions.contains_key(name)
            || !weight.is_finite()
            || !(0.0..=1.0).contains(weight)
        {
            return Err(invalid("VRM expression weight is invalid"));
        }
    }
    for expression in vrm.expressions.values() {
        for bind in &expression.binds {
            if !members.contains(&bind.node) {
                return Err(invalid(
                    "VRM expression bind references a node outside its definition or scene",
                ));
            }
            if !bind.weight.is_finite() {
                return Err(invalid("VRM morph bind weight must be finite"));
            }
        }
    }
    if let Some(spring_bone) = &vrm.spring_bone {
        validate_vrm_spring_bone(spring_bone, members)?;
    }
    for constraint in &vrm.node_constraints {
        if !members.contains(&constraint.node) || !members.contains(&constraint.source) {
            return Err(invalid(
                "VRM node constraint references a node outside its definition or scene",
            ));
        }
        let axis_ok = |axis: &[f64; 3]| {
            axis.iter().all(|v| v.is_finite())
                && (axis.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-6
        };
        let kind_ok = match &constraint.kind {
            crate::NodeConstraintKind::Rotation => true,
            crate::NodeConstraintKind::Roll { axis } | crate::NodeConstraintKind::Aim { axis } => {
                axis_ok(axis)
            }
        };
        if constraint.node == constraint.source
            || !kind_ok
            || !(0.0..=1.0).contains(&constraint.weight)
        {
            return Err(invalid("VRM node constraint settings are invalid"));
        }
    }
    Ok(())
}

fn validate_vrm_spring_bone(
    spring_bone: &crate::VrmSpringBone,
    members: &BTreeSet<NodeId>,
) -> Result<()> {
    let finite = |values: &[f64]| values.iter().all(|v| v.is_finite());
    for collider in &spring_bone.colliders {
        if !members.contains(&collider.node) {
            return Err(invalid(
                "VRM spring collider references a node outside its definition or scene",
            ));
        }
        let valid = match &collider.shape {
            crate::SpringShape::Sphere { offset, radius } => {
                finite(offset) && radius.is_finite() && *radius >= 0.0
            }
            crate::SpringShape::Capsule {
                offset,
                radius,
                tail,
            } => finite(offset) && finite(tail) && radius.is_finite() && *radius >= 0.0,
        };
        if !valid {
            return Err(invalid("VRM spring collider shape is invalid"));
        }
    }
    if spring_bone
        .collider_groups
        .iter()
        .flatten()
        .any(|index| *index >= spring_bone.colliders.len())
    {
        return Err(invalid("VRM spring collider group index is out of range"));
    }
    for spring in &spring_bone.springs {
        if spring.joints.len() < 2 {
            return Err(invalid("a VRM spring needs at least two joints"));
        }
        if spring
            .collider_groups
            .iter()
            .any(|index| *index >= spring_bone.collider_groups.len())
        {
            return Err(invalid("VRM spring collider group is out of range"));
        }
        if spring
            .center
            .is_some_and(|center| !members.contains(&center))
        {
            return Err(invalid(
                "VRM spring center references a node outside its definition or scene",
            ));
        }
        for joint in &spring.joints {
            if !members.contains(&joint.node) {
                return Err(invalid(
                    "VRM spring joint references a node outside its definition or scene",
                ));
            }
            if !finite(&[
                joint.hit_radius,
                joint.stiffness,
                joint.gravity_power,
                joint.drag_force,
            ]) || !finite(&joint.gravity_dir)
                || joint.hit_radius < 0.0
                || joint.stiffness < 0.0
                || joint.gravity_power < 0.0
                || !(0.0..=1.0).contains(&joint.drag_force)
            {
                return Err(invalid("VRM spring joint settings are invalid"));
            }
        }
    }
    Ok(())
}

fn node_subtree(root: NodeId, nodes: &BTreeMap<NodeId, Node>) -> BTreeSet<NodeId> {
    let mut result = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !result.insert(id) {
            continue;
        }
        if let Some(Node {
            data: NodeKind::Scope { children, .. },
            ..
        }) = nodes.get(&id)
        {
            stack.extend(children.iter().copied());
        }
    }
    result
}

fn validate_owned_object(
    scope: ScopeKind,
    owner: Option<NodeId>,
    children: &[NodeId],
    nodes: &BTreeMap<NodeId, Node>,
    assigned: &mut BTreeSet<NodeId>,
) -> Result<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    if scope != ScopeKind::Attribute {
        return Err(invalid("owned object is valid only on an Attribute scope"));
    }
    let object_children = children
        .iter()
        .filter(|id| nodes.get(id).is_some_and(is_owned_visible_object))
        .copied()
        .collect::<Vec<_>>();
    if object_children != [owner] {
        return Err(invalid(
            "owned object must be the Attribute scope's sole visible object child",
        ));
    }
    if !assigned.insert(owner) {
        return Err(invalid("object is owned by multiple Attribute scopes"));
    }
    Ok(())
}

fn is_owned_visible_object(node: &Node) -> bool {
    matches!(
        &node.data,
        NodeKind::Entity {
            entity: EntityKind::Shape | EntityKind::Light | EntityKind::Camera,
            ..
        } | NodeKind::Instance { .. }
            | NodeKind::Scope {
                scope: ScopeKind::Attribute | ScopeKind::Transform,
                owned_object: None,
                ..
            }
    )
}

pub(crate) fn revision(value: &Revision) -> Result<u64> {
    value
        .to_u64()
        .ok_or_else(|| invalid("invalid edition/revision"))
}

/// A SpectrumData resource's invariants:
/// exactly `wavelengths` and `values`, both float tables of equal length,
/// finite samples, positive ascending wavelengths, and at most
/// `MAX_SPECTRUM_SAMPLES` pairs — r4's `PiecewiseLinearSpectrum` input
/// contract. Inline tables are checked completely; `.array`-backed tables
/// can only be counted here (the bytes are content-addressed store data;
/// r4 sorts samples itself when it loads a file).
fn spectrum_data(resource: &Resource) -> Result<()> {
    if resource.implementation != "piecewise" {
        return Err(invalid("spectrum implementation must be piecewise"));
    }
    if resource.parameters.len() != 2 {
        return Err(invalid(
            "spectrum data takes exactly wavelengths and values",
        ));
    }
    let mut wavelengths = None;
    let mut values = None;
    for parameter in &resource.parameters {
        match parameter.name.as_str() {
            "wavelengths" if wavelengths.is_none() => wavelengths = Some(parameter),
            "values" if values.is_none() => values = Some(parameter),
            _ => {
                return Err(invalid(
                    "spectrum data takes exactly wavelengths and values",
                ));
            }
        }
    }
    let (Some(wavelengths), Some(values)) = (wavelengths, values) else {
        return Err(invalid(
            "spectrum data takes exactly wavelengths and values",
        ));
    };
    let count = |parameter: &Parameter| -> Result<usize> {
        if parameter.value_type != "float" {
            return Err(invalid("spectrum parameters must be floats"));
        }
        match &parameter.values {
            ParameterValues::Floats(samples) => {
                if samples
                    .iter()
                    .any(|sample| !matches!(sample, FloatValue::Finite(n) if n.is_finite()))
                {
                    return Err(invalid("spectrum samples must be finite"));
                }
                Ok(samples.len())
            }
            ParameterValues::Array {
                encoding, count, ..
            } => {
                if *encoding != ArrayEncoding::F64Le {
                    return Err(invalid("spectrum parameters must be floats"));
                }
                Ok(*count as usize)
            }
            _ => Err(invalid("spectrum parameters must be floats")),
        }
    };
    let wavelength_count = count(wavelengths)?;
    let value_count = count(values)?;
    if wavelength_count != value_count {
        return Err(invalid("spectrum sample counts differ"));
    }
    if wavelength_count == 0 {
        return Err(invalid("spectrum has no samples"));
    }
    if wavelength_count > MAX_SPECTRUM_SAMPLES {
        return Err(invalid("spectrum sample count exceeds the limit"));
    }
    if let ParameterValues::Floats(samples) = &wavelengths.values {
        for pair in samples.windows(2) {
            if matches!(pair, [FloatValue::Finite(a), FloatValue::Finite(b)] if b < a) {
                return Err(invalid("spectrum wavelengths must be ascending"));
            }
        }
        for sample in samples {
            if matches!(sample, FloatValue::Finite(n) if *n <= 0.) {
                return Err(invalid("spectrum wavelengths must be positive"));
            }
        }
    }
    Ok(())
}

mod imports;
mod objects;
mod parameters;
mod resource_cycles;
use imports::{validate_imports, validate_origin};
pub(crate) use objects::objects;
use parameters::{parameters, resource, state};
use resource_cycles::validate_resource_cycles;
