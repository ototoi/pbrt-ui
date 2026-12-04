//! Apply sampled animation poses to existing preview manifests.
use super::*;

pub fn animation_delta(
    prepared: &PreparedAnimation,
    id: NodeId,
    world: Mat4,
    world_from_light: bool,
) -> Option<Mat4> {
    let before = if world_from_light {
        prepared
            .base_frame()
            .world_from_light
            .get(&id)
            .copied()
            .or_else(|| prepared.base_world().get(&id).copied())?
    } else {
        prepared.base_world().get(&id).copied()?
    };
    Some(world.compose(inverse(before)?))
}

/// Apply an evaluated pose to an already-built base preview without changing
/// geometry. `D(t) = W(t) * inverse(W0) * D0`, preserving `origin_f64` in D0.
pub fn apply_pose_to_preview(
    prepared: &PreparedAnimation,
    manifest: &mut protocol::geometry::GeometryManifest,
    time_seconds: f64,
    object_bounds: &BTreeMap<u64, protocol::Bounds>,
) -> Vec<AnimationDiagnostic> {
    let frame = prepared.sample(time_seconds);
    let mut diagnostics = frame.diagnostics.clone();
    for draw in &mut manifest.draws {
        let Some(node) = draw_node(draw) else {
            continue;
        };
        let Some(w) = frame.world_from_node.get(&node).copied() else {
            continue;
        };
        let Some(delta) = animation_delta(prepared, node, w, false) else {
            diagnostics.push(diag(
                "animation_singular_base_world",
                "cannot invert base world matrix; placement is unchanged".into(),
                Some(node),
                None,
                Vec::new(),
                None,
            ));
            continue;
        };
        let matrix = delta.compose(draw_matrix(draw)).0;
        draw.world_from_object = vec![matrix];
        if let Some(local) = object_bounds.get(&draw.mesh_id) {
            draw.bounds = Some(placed_bounds(local, &matrix));
        }
    }
    for light in &mut manifest.lights {
        let Some(id) = light
            .entity_id
            .as_ref()
            .and_then(|id| uuid::Uuid::parse_str(id.as_str()).ok())
            .map(NodeId)
        else {
            continue;
        };
        let Some(w) = frame.world_from_light.get(&id).copied() else {
            continue;
        };
        let Some(delta) = animation_delta(prepared, id, w, true) else {
            continue;
        };
        // Preserve light-local correction B while retargeting W(t).
        light.world_from_light = delta.compose(Mat4(light.world_from_light)).0;
    }
    // Recompute area-light output from already posed draws.
    // scene-view derives emitters from `DrawRecord.area_light` + matrix.
    if let Some(render_camera) = prepared.render_camera()
        && let Some(matrix) = frame.camera_to_world.get(&render_camera).copied()
        && let Some(camera) = manifest.camera.as_mut()
    {
        camera.camera_from_world = matrix.0;
        let eye = [matrix.0[3], matrix.0[7], matrix.0[11]];
        let forward = [matrix.0[2], matrix.0[6], matrix.0[10]];
        let up = [matrix.0[1], matrix.0[5], matrix.0[9]];
        camera.look_at = Some([
            eye,
            [
                eye[0] + forward[0],
                eye[1] + forward[1],
                eye[2] + forward[2],
            ],
            up,
        ]);
    }
    manifest.bounds = draws_world_bounds(&manifest.draws);
    diagnostics
}

fn draw_node(draw: &protocol::geometry::DrawRecord) -> Option<NodeId> {
    draw.instance_use_id
        .as_ref()
        .or(draw.entity_id.as_ref())
        .and_then(|id| uuid::Uuid::parse_str(id.as_str()).ok())
        .map(NodeId)
}

fn draw_matrix(draw: &protocol::geometry::DrawRecord) -> Mat4 {
    Mat4(
        draw.world_from_object
            .first()
            .copied()
            .unwrap_or(Mat4::identity().0),
    )
}

fn placed_bounds(bounds: &protocol::Bounds, matrix: &[f64; 16]) -> protocol::Bounds {
    let mut out = protocol::Bounds {
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
    };
    for corner in 0..8 {
        let point = [
            if corner & 1 == 0 {
                bounds.min[0]
            } else {
                bounds.max[0]
            },
            if corner & 2 == 0 {
                bounds.min[1]
            } else {
                bounds.max[1]
            },
            if corner & 4 == 0 {
                bounds.min[2]
            } else {
                bounds.max[2]
            },
        ];
        for axis in 0..3 {
            let value = matrix[axis * 4] * point[0]
                + matrix[axis * 4 + 1] * point[1]
                + matrix[axis * 4 + 2] * point[2]
                + matrix[axis * 4 + 3];
            out.min[axis] = out.min[axis].min(value);
            out.max[axis] = out.max[axis].max(value);
        }
    }
    out
}

fn draws_world_bounds(draws: &[protocol::geometry::DrawRecord]) -> Option<protocol::Bounds> {
    let mut iter = draws.iter().filter_map(|d| d.bounds.clone());
    let first = iter.next()?;
    Some(iter.fold(first, |a, b| a.union(&b)))
}

#[cfg(test)]
mod evaluation_tests {
    use super::*;

    #[test]
    fn matching_gltf_hint_preserves_signed_scale() {
        let base = LocalTrs {
            translation: [1.0, -2.0, 3.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [-2.0, 3.0, 4.0],
        };
        let matrix = compose_local_trs(&base);
        let hint = BaseTrs {
            translation: base.translation,
            rotation: base.rotation,
            scale: base.scale,
        };
        let recovered = base_trs_from_local(matrix, Some(hint)).unwrap();
        assert_eq!(recovered.scale, [-2.0, 3.0, 4.0]);
        assert_eq!(recovered.translation, base.translation);
    }

    #[test]
    fn pose_injections_keep_original_positions_after_multiple_transform_runs_are_removed() {
        let first_transform = NodeId(uuid::Uuid::from_u128(1));
        let second_transform = NodeId(uuid::Uuid::from_u128(2));
        let first_object = NodeId(uuid::Uuid::from_u128(3));
        let second_object = NodeId(uuid::Uuid::from_u128(4));
        let children = [
            first_transform,
            NodeId(uuid::Uuid::from_u128(5)),
            first_object,
            second_transform,
            second_object,
        ];
        let ordered = ordered_pose_children(
            &children,
            &BTreeSet::from([
                first_transform,
                NodeId(uuid::Uuid::from_u128(5)),
                second_transform,
            ]),
            &[(0, first_object), (3, second_object)],
        );
        assert_eq!(
            ordered,
            vec![
                PoseChild::Target(first_object),
                PoseChild::Node(first_object),
                PoseChild::Target(second_object),
                PoseChild::Node(second_object),
            ]
        );
    }

    #[test]
    fn area_light_declarations_are_not_preview_delta_targets() {
        let mut document = ProjectDocument::new("area light preview");
        let scene_id = document.default_scene.unwrap();
        let mut scene = document.scenes[&scene_id].as_ref().clone();
        let area_light = Node::new(
            "AreaLight",
            NodeKind::Entity {
                entity: EntityKind::AreaLight,
                implementation: "diffuse".into(),
                parameters: Vec::new(),
                pose: None,
            },
        );
        let area_light_id = area_light.id;
        scene.nodes.insert(area_light_id, area_light);
        if let NodeKind::Scope { children, .. } =
            &mut scene.nodes.get_mut(&scene.world).unwrap().data
        {
            children.push(area_light_id);
        }
        document.scenes.insert(scene_id, std::sync::Arc::new(scene));
        let view = document.scene_view(Some(scene_id)).unwrap();
        let prepared = PreparedAnimation::prepare(
            &view,
            &AnimationTimeline {
                format: 1,
                fps: 24,
                duration_seconds: 0.0,
                tracks: Vec::new(),
            },
            &BTreeMap::new(),
        );

        assert!(!prepared.is_preview_target(area_light_id));
        assert!(!prepared.is_preview_light_target(area_light_id));
    }

    fn key(time: f64, value: &[f64], in_tangent: &[f64], out_tangent: &[f64]) -> AnimationKey {
        AnimationKey {
            time_seconds: time,
            value: value.to_vec(),
            in_tangent: Some(in_tangent.to_vec()),
            out_tangent: Some(out_tangent.to_vec()),
        }
    }

    #[test]
    fn step_holds_previous_value_and_linear_interpolates() {
        let keys = vec![
            AnimationKey {
                time_seconds: 0.0,
                value: vec![0.0],
                in_tangent: None,
                out_tangent: None,
            },
            AnimationKey {
                time_seconds: 1.0,
                value: vec![2.0],
                in_tangent: None,
                out_tangent: None,
            },
        ];
        let linear = AnimationChannel {
            target_path: vec![],
            property: AnimationProperty::Translation,
            interpolation: AnimationInterpolation::Linear,
            keys: keys.clone(),
        };
        let step = AnimationChannel {
            interpolation: AnimationInterpolation::Step,
            ..linear.clone()
        };
        assert_eq!(sample_channel(&linear, 0.25), Some(vec![0.5]));
        assert_eq!(sample_channel(&step, 0.25), Some(vec![0.0]));
        assert_eq!(sample_channel(&step, 1.0), Some(vec![2.0]));
        assert_eq!(sample_channel(&linear, 4.0), Some(vec![2.0]));
    }

    #[test]
    fn cubic_spline_uses_seconds_scaled_tangents() {
        let channel = AnimationChannel {
            target_path: vec![],
            property: AnimationProperty::Translation,
            interpolation: AnimationInterpolation::CubicSpline,
            keys: vec![
                key(0.0, &[0.0], &[0.0], &[1.0]),
                key(2.0, &[0.0], &[0.0], &[0.0]),
            ],
        };
        // Hermite at u=.5, dt=2, m0=1,m1=0,zero endpoints => .25.
        assert_eq!(sample_channel(&channel, 1.0), Some(vec![0.25]));
    }

    #[test]
    fn quaternion_linear_uses_shortest_arc_and_cubic_preserves_sign() {
        let a = [0.0, 0.0, 0.0, 1.0];
        let b = [0.0, 0.0, 0.0, -1.0];
        assert_eq!(slerp(&a, &b, 0.5), a);
        // Same input signs are retained for cubic; output is normalized.
        let cubic = AnimationChannel {
            target_path: vec![],
            property: AnimationProperty::Rotation,
            interpolation: AnimationInterpolation::CubicSpline,
            keys: vec![
                key(0.0, &a, &[0.0; 4], &[0.0; 4]),
                key(1.0, &b, &[0.0; 4], &[0.0; 4]),
            ],
        };
        assert_eq!(
            sample_channel(&cubic, 0.75),
            Some(vec![0.0, 0.0, 0.0, -1.0])
        );
    }
}
