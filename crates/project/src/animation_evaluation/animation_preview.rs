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
    apply_frame_to_preview(prepared, &frame, manifest, object_bounds)
}

/// Apply an already sampled pose. Callers that also need the pose (for
/// example to deform skinned meshes) sample once and share the frame.
pub fn apply_frame_to_preview(
    prepared: &PreparedAnimation,
    frame: &FramePose,
    manifest: &mut protocol::geometry::GeometryManifest,
    object_bounds: &BTreeMap<u64, protocol::Bounds>,
) -> Vec<AnimationDiagnostic> {
    let mut diagnostics = frame.diagnostics.clone();
    let off = prepared
        .document
        .scene(Some(prepared.scene_id))
        .map(|scene| preview_off(scene, &frame.active));
    let keyed_off = |node| off.as_ref().is_some_and(|off| off(node));
    for draw in &mut manifest.draws {
        let Some(node) = draw_node(draw) else {
            continue;
        };
        // A draw keyed off collapses to a point (still affine): the
        // renderers keep one instance per draw, and it covers no pixel.
        if keyed_off(node) {
            draw.world_from_object = vec![collapsed()];
            draw.bounds = None;
            continue;
        }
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
        // A light keyed off collapses too; Lit skips a collapsed light.
        if keyed_off(id) {
            light.world_from_light = collapsed();
            continue;
        }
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
        if let Some(fov) = frame.fov_degrees.get(&render_camera) {
            camera.fov_degrees = Some(*fov);
        }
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

/// The matrix of a draw or light that is off: every point to the origin,
/// still affine.
fn collapsed() -> [f64; 16] {
    let mut point = [0.; 16];
    point[15] = 1.;
    point
}

/// Whether a node is off in the preview: any node on its parent chain that
/// is off, by its key at this frame or else by its own flag, hides it, as
/// the exporter stops at an inactive scope. The preview program keeps
/// inactive scene nodes with an Animator, since a key may turn them on.
fn preview_off<'a>(
    scene: &'a SceneDocument,
    active: &'a BTreeMap<NodeId, bool>,
) -> impl Fn(NodeId) -> bool + 'a {
    let mut parent = BTreeMap::new();
    for (id, node) in &scene.nodes {
        if let NodeKind::Scope { children, .. } = &node.data {
            for child in children {
                parent.insert(*child, *id);
            }
        }
    }
    move |mut node| loop {
        let on = active
            .get(&node)
            .copied()
            .unwrap_or_else(|| scene.nodes.get(&node).is_none_or(|n| n.active));
        if !on {
            return true;
        }
        match parent.get(&node) {
            Some(up) => node = *up,
            None => return false,
        }
    }
}

/// Hide what is off in a preview with no animation frame: inactive nodes
/// the preview program kept because they have an Animator.
pub fn hide_inactive_in_preview(
    scene: &SceneDocument,
    manifest: &mut protocol::geometry::GeometryManifest,
) {
    let active = BTreeMap::new();
    let off = preview_off(scene, &active);
    for draw in &mut manifest.draws {
        if draw_node(draw).is_some_and(&off) {
            draw.world_from_object = vec![collapsed()];
            draw.bounds = None;
        }
    }
    for light in &mut manifest.lights {
        if light_node(light).is_some_and(&off) {
            light.world_from_light = collapsed();
        }
    }
}

fn light_node(light: &protocol::geometry::LightRecord) -> Option<NodeId> {
    light
        .entity_id
        .as_ref()
        .and_then(|id| uuid::Uuid::parse_str(id.as_str()).ok())
        .map(NodeId)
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

/// Recompute every draw's world bounds from its current matrix and the
/// supplied object-space bounds. Used when a static base pose deforms a
/// skinned mesh without an animation frame.
pub fn apply_bounds_to_preview(
    manifest: &mut protocol::geometry::GeometryManifest,
    object_bounds: &BTreeMap<u64, protocol::Bounds>,
) {
    for draw in &mut manifest.draws {
        if let Some(local) = object_bounds.get(&draw.mesh_id) {
            let matrix = draw_matrix(draw);
            draw.bounds = Some(placed_bounds(local, &matrix.0));
        }
    }
    manifest.bounds = draws_world_bounds(&manifest.draws);
}

/// World bounds of object-space `bounds` placed by a row-major `matrix`.
pub fn placed_bounds(bounds: &protocol::Bounds, matrix: &[f64; 16]) -> protocol::Bounds {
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

/// The union of every draw's world bounds.
pub fn draws_world_bounds(draws: &[protocol::geometry::DrawRecord]) -> Option<protocol::Bounds> {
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
            expression: None,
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
            expression: None,
            interpolation: AnimationInterpolation::CubicSpline,
            keys: vec![
                key(0.0, &[0.0], &[0.0], &[1.0]),
                key(2.0, &[0.0], &[0.0], &[0.0]),
            ],
        };
        // Hermite at u=.5, dt=2, m0=1,m1=0,zero endpoints => .25.
        assert_eq!(sample_channel(&channel, 1.0), Some(vec![0.25]));
    }

    fn camera_scene(fov: Parameter, pose: [f64; 16]) -> (ProjectDocument, SceneId, NodeId) {
        let mut document = ProjectDocument::new("camera evaluation");
        let scene_id = document.default_scene.unwrap();
        let mut scene = document.scenes[&scene_id].as_ref().clone();
        let mut camera = Node::new(
            "Camera",
            NodeKind::Entity {
                entity: EntityKind::Camera,
                implementation: "perspective".into(),
                parameters: vec![fov],
                pose: Some(CameraPose {
                    start: pose,
                    end: pose,
                }),
            },
        );
        camera.base_trs = Some(BaseTrs {
            translation: [pose[3], pose[7], pose[11]],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        });
        let camera_id = camera.id;
        scene.options.push(camera_id);
        scene.render_camera = Some(camera_id);
        scene.nodes.insert(camera_id, camera);
        document.scenes.insert(scene_id, std::sync::Arc::new(scene));
        (document, scene_id, camera_id)
    }

    fn camera_clip(duration_seconds: f64, channels: Vec<AnimationChannel>) -> AnimationClip {
        AnimationClip {
            default_binding: None,
            format: 1,
            duration_seconds,
            channels,
        }
    }

    fn camera_channel(property: AnimationProperty, keys: Vec<(f64, Vec<f64>)>) -> AnimationChannel {
        AnimationChannel {
            target_path: Vec::new(),
            property,
            expression: None,
            interpolation: AnimationInterpolation::Linear,
            keys: keys
                .into_iter()
                .map(|(time_seconds, value)| AnimationKey {
                    time_seconds,
                    value,
                    in_tangent: None,
                    out_tangent: None,
                })
                .collect(),
        }
    }

    #[test]
    fn fov_channel_interpolates_and_static_fallback_stays_unchanged() {
        let pose = Mat4::translation(1.0, 2.0, 3.0).0;
        let (document, scene_id, camera_id) = camera_scene(Parameter::floats("fov", [30.0]), pose);
        let clip = camera_clip(
            1.0,
            vec![
                camera_channel(
                    AnimationProperty::Translation,
                    vec![(0.0, vec![0.0, 0.0, 0.0]), (1.0, vec![2.0, 0.0, 0.0])],
                ),
                camera_channel(
                    AnimationProperty::Rotation,
                    vec![
                        (0.0, vec![0.0, 0.0, 0.0, 1.0]),
                        (1.0, vec![0.0, 0.0, 1.0, 0.0]),
                    ],
                ),
                camera_channel(
                    AnimationProperty::Fov,
                    vec![(0.0, vec![30.0]), (1.0, vec![60.0])],
                ),
            ],
        );
        let clip_id = AssetId::new();
        let mut document = document;
        document.assets.insert(
            clip_id,
            Asset {
                id: clip_id,
                location: "Camera.animclip".into(),
                media_type: CLIP_MEDIA_TYPE.into(),
                sha256: "0".repeat(64),
                size: 0,
                origin: None,
                references: Vec::new(),
            },
        );
        let timeline = AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 1.0,
            tracks: vec![AnimationTrack {
                name: None,
                binding: "Camera".into(),
                placements: vec![AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            }],
        };
        let mut scene = document.scenes[&scene_id].as_ref().clone();
        scene.nodes.get_mut(&camera_id).unwrap().animator = Some(Animator {
            binding: "Camera".into(),
        });
        document.scenes.insert(scene_id, std::sync::Arc::new(scene));
        let view = document.scene_view(Some(scene_id)).unwrap();
        let clips = BTreeMap::from([(clip_id, clip)]);
        let prepared = PreparedAnimation::prepare(&view, &timeline, &clips);
        let frame = prepared.sample(0.5);
        assert_eq!(frame.fov_degrees.get(&camera_id), Some(&45.0));
        let expected =
            Mat4::translation(1.0, 0.0, 0.0).compose(Mat4::rotation(90.0, 0.0, 0.0, 1.0));
        assert!(
            transform_trs::approx_eq(&frame.camera_to_world[&camera_id], &expected),
            "{:?}",
            frame.camera_to_world[&camera_id]
        );
        // The static fov is untouched when the timeline has no fov channel.
        let (document, scene_id, camera_id) =
            camera_scene(Parameter::floats("fov", [30.0]), Mat4::identity().0);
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
        assert_eq!(
            prepared.sample(0.0).fov_degrees.get(&camera_id),
            Some(&30.0)
        );
    }

    #[test]
    fn halffov_is_the_static_fallback_and_non_perspective_fov_is_diagnosed() {
        let (document, scene_id, camera_id) =
            camera_scene(Parameter::floats("halffov", [20.0]), Mat4::identity().0);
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
        assert_eq!(
            prepared.sample(0.0).fov_degrees.get(&camera_id),
            Some(&40.0)
        );

        let mut document = document;
        let mut scene = document.scenes[&scene_id].as_ref().clone();
        let node = scene.nodes.get_mut(&camera_id).unwrap();
        let NodeKind::Entity { implementation, .. } = &mut node.data else {
            unreachable!()
        };
        *implementation = "orthographic".into();
        node.animator = Some(Animator {
            binding: "Camera".into(),
        });
        document.scenes.insert(scene_id, std::sync::Arc::new(scene));
        let clip_id = AssetId::new();
        let clip = camera_clip(
            1.0,
            vec![camera_channel(
                AnimationProperty::Fov,
                vec![(0.0, vec![50.0])],
            )],
        );
        let timeline = AnimationTimeline {
            format: 1,
            fps: 24,
            duration_seconds: 1.0,
            tracks: vec![AnimationTrack {
                name: None,
                binding: "Camera".into(),
                placements: vec![AnimationPlacement {
                    id: uuid::Uuid::new_v4(),
                    clip: clip_id,
                    start_seconds: 0.0,
                    source_start_seconds: 0.0,
                    duration_seconds: 1.0,
                    hold: false,
                }],
            }],
        };
        document.assets.insert(
            clip_id,
            Asset {
                id: clip_id,
                location: "Camera.animclip".into(),
                media_type: CLIP_MEDIA_TYPE.into(),
                sha256: "0".repeat(64),
                size: 0,
                origin: None,
                references: Vec::new(),
            },
        );
        let view = document.scene_view(Some(scene_id)).unwrap();
        let prepared =
            PreparedAnimation::prepare(&view, &timeline, &BTreeMap::from([(clip_id, clip)]));
        assert!(
            prepared
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "animation_fov_non_perspective")
        );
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
            expression: None,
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
