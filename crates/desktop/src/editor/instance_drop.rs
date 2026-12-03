use scene_view::{ViewerCamera, preview::gizmo::Projector};
use serde_json::Value;

pub fn drop_point(
    camera: &ViewerCamera,
    size: [u32; 2],
    normalized_xy: [f64; 2],
    up: [f64; 3],
) -> Option<[f64; 3]> {
    let projector = Projector::new(camera, size[0], size[1])?;
    let (origin, direction) = projector.ray([
        normalized_xy[0] * f64::from(size[0]),
        normalized_xy[1] * f64::from(size[1]),
    ]);
    let denominator = dot(direction, up);
    let t = if denominator.abs() < 1e-9 {
        f64::INFINITY
    } else {
        -dot(origin, up) / denominator
    };
    if t <= 0. || t > camera.far || !t.is_finite() {
        return Some(camera.target);
    }
    Some([
        origin[0] + direction[0] * t,
        origin[1] + direction[1] * t,
        origin[2] + direction[2] * t,
    ])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn definition_of(entry: &Value) -> Option<String> {
    (entry.get("kind")?.as_str()? == "resource"
        && entry.get("resource_kind")?.as_str()? == "object_definition")
        .then(|| entry.get("id")?.as_str().map(str::to_owned))?
}

/// Place an ObjectDefinition as editable nodes in one project transaction.
/// The explicit temporary identity lets the following unpack edit address
/// the instance before the transaction is committed.
pub fn unpack_edits(definition: &str, parent: &str, view: Option<Value>) -> Vec<Value> {
    let instance = uuid::Uuid::new_v4();
    vec![
        serde_json::json!({
            "kind": "create_preset",
            "preset": crate::editor::create_menu::OBJECT_INSTANCE_PRESET,
            "parent": parent,
            "after": null,
            "definition": definition,
            "view": view,
            "node_id": instance,
        }),
        serde_json::json!({ "kind": "unpack_object_instance", "node_id": instance }),
    ]
}

pub fn drop_view(camera: &ViewerCamera, point: [f64; 3]) -> Option<Value> {
    if dot(
        [
            point[0] - camera.eye[0],
            point[1] - camera.eye[1],
            point[2] - camera.eye[2],
        ],
        [
            point[0] - camera.eye[0],
            point[1] - camera.eye[1],
            point[2] - camera.eye[2],
        ],
    )
    .sqrt()
        <= 1e-9
    {
        return None;
    }
    Some(serde_json::json!({ "position": camera.eye, "look_at": point }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::project::ProjectEdit;
    use serde_json::json;

    fn camera(eye: [f64; 3], target: [f64; 3], up: [f64; 3]) -> ViewerCamera {
        ViewerCamera {
            eye,
            target,
            up,
            fov_y_degrees: 45.,
            near: 0.1,
            far: 100.,
            mirror: false,
        }
    }
    fn close(a: [f64; 3], b: [f64; 3]) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 1e-9, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn drop_point_hits_the_floor_under_the_cursor() {
        close(
            drop_point(
                &camera([0., 5., 5.], [0., 0., 0.], [0., 1., 0.]),
                [800, 600],
                [0.5, 0.5],
                [0., 1., 0.],
            )
            .unwrap(),
            [0., 0., 0.],
        );
    }
    #[test]
    fn drop_point_uses_the_z_up_floor() {
        let c = camera([0., -5., 5.], [0., 0., 0.], [0., 0., 1.]);
        let center = drop_point(&c, [800, 600], [0.5, 0.5], [0., 0., 1.]).unwrap();
        let below = drop_point(&c, [800, 600], [0.5, 0.9], [0., 0., 1.]).unwrap();
        close(center, [0., 0., 0.]);
        assert_eq!(below[2], 0.);
        assert!(below[1] < center[1]);
    }
    #[test]
    fn drop_point_falls_back_to_the_target_when_looking_above_the_floor() {
        let c = camera([0., 1., 0.], [0., 2., -5.], [0., 1., 0.]);
        assert_eq!(
            drop_point(&c, [800, 600], [0.5, 0.5], [0., 1., 0.]),
            Some(c.target)
        );
    }
    #[test]
    fn drop_point_falls_back_beyond_the_far_plane() {
        let c = camera([0., 1., 0.], [0., 0.99, -5.], [0., 1., 0.]);
        assert_eq!(
            drop_point(&c, [800, 600], [0.5, 0.5], [0., 1., 0.]),
            Some(c.target)
        );
    }
    #[test]
    fn definition_of_takes_only_object_definitions() {
        assert_eq!(
            definition_of(&json!({"kind":"resource","resource_kind":"object_definition","id":"X"})),
            Some("X".into())
        );
        for value in [
            json!({"kind":"resource","resource_kind":"material","id":"X"}),
            json!({"kind":"asset","id":"X"}),
            json!({"kind":"folder","id":"X"}),
        ] {
            assert_eq!(definition_of(&value), None);
        }
    }
    #[test]
    fn unpack_drop_emits_one_addressable_transaction() {
        for view in [None, Some(json!({"position":[0,1,2],"look_at":[0,0,0]}))] {
            let edits = unpack_edits(
                "a62d8a1c-f165-40f7-adef-c5d3bf027006",
                "19500901-220e-4577-a08a-6fa4173fa347",
                view,
            );
            assert_eq!(edits.len(), 2);
            let create: ProjectEdit = serde_json::from_value(edits[0].clone()).unwrap();
            let unpack: ProjectEdit = serde_json::from_value(edits[1].clone()).unwrap();
            let (created, unpacked) = match (create, unpack) {
                (
                    ProjectEdit::CreatePreset {
                        node_id: Some(created),
                        ..
                    },
                    ProjectEdit::UnpackObjectInstance { node_id: unpacked },
                ) => (created, unpacked),
                other => panic!("unexpected edits: {other:?}"),
            };
            assert_eq!(created, unpacked);
        }
    }
}
