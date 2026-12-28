//! Fixed built-in node presets shared by project clients.
use crate::math::{Mat4, inverse};
use crate::{
    CameraPose, CoordinateSystem, EntityKind, FloatValue, Node, NodeKind, Parameter,
    ParameterValues, ResourceId, StateOperation, TransformOperation,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinPreset {
    pub id: ResourceId,
    pub name: &'static str,
    pub category: &'static str,
    pub label: &'static str,
    pub implementation: &'static str,
}

/// The viewport view a caller wants a new Camera preset to take: where
/// its eye sits and what it looks at. `look_at` is a point, not a
/// direction; the scene's up axis decides the roll.: the same pair
/// places a shape, light or area body — shapes use the look-at point
/// (and scale to a tenth of the eye's distance), while finite and area
/// lights are raised above it by a third of that distance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetView {
    pub position: [f64; 3],
    pub look_at: [f64; 3],
}

/// whether a viewport view can place a preset body: finite eye and
/// look-at, with the eye off the look-at point — a zero distance would
/// scale a shape flat. The camera preset's own refusal
/// (`camera_pose`) instead checks the LookAt direction names an up.
pub(crate) fn placeable(view: PresetView) -> bool {
    let finite = view
        .position
        .iter()
        .chain(view.look_at.iter())
        .all(|value| value.is_finite());
    let delta = [
        view.position[0] - view.look_at[0],
        view.position[1] - view.look_at[1],
        view.position[2] - view.look_at[2],
    ];
    finite && (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]) > 0.
}

pub const GROUP_EMPTY: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("19500901-220e-4577-a08a-6fa4173fa347")),
    name: "group.empty",
    category: "group",
    label: "Group",
    implementation: "attribute",
};
pub const CAMERA_PERSPECTIVE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("266b209c-bbbf-4687-a697-483f7126d8ca")),
    name: "camera.perspective",
    category: "camera",
    label: "Camera",
    implementation: "perspective",
};
pub const SHAPE_SPHERE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("209d7c20-ca6d-4965-a471-405c97e13662")),
    name: "shape.sphere",
    category: "shape",
    label: "Sphere",
    implementation: "sphere",
};
pub const SHAPE_DISK: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("c5ea4a95-1821-4fd7-b569-acf6f0c75910")),
    name: "shape.disk",
    category: "shape",
    label: "Disk",
    implementation: "disk",
};
pub const SHAPE_CYLINDER: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("d90e15f3-5996-4368-ac2e-9945e6856e23")),
    name: "shape.cylinder",
    category: "shape",
    label: "Cylinder",
    implementation: "cylinder",
};
pub const SHAPE_PLANE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("767a280d-35eb-49bb-924a-b7dbb03f7568")),
    name: "shape.plane",
    category: "shape",
    label: "Plane",
    implementation: "bilinearmesh",
};
pub const SHAPE_FLOOR: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("f7e45351-5c8b-4756-a41b-4c1b9f782743")),
    name: "shape.floor",
    category: "shape",
    label: "Floor",
    implementation: "bilinearmesh",
};
pub const SHAPE_CUBE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("7ad28556-48d6-42d7-8bd9-2823cace6ad1")),
    name: "shape.cube",
    category: "shape",
    label: "Cube",
    implementation: "plymesh",
};
pub const LIGHT_POINT: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("80bf7ed4-21df-48f8-8715-bb1285ecd7b7")),
    name: "light.point",
    category: "light",
    label: "Point Light",
    implementation: "point",
};
pub const LIGHT_SPOT: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("023850b2-919c-4ea9-9119-1739c6955e55")),
    name: "light.spot",
    category: "light",
    label: "Spot Light",
    implementation: "spot",
};
pub const LIGHT_DISTANT: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("698b29cc-3eb4-493f-b922-0fe61c98d988")),
    name: "light.distant",
    category: "light",
    label: "Distant Light",
    implementation: "distant",
};
pub const LIGHT_INFINITE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("7b826e74-156d-4042-987d-4ec688620d13")),
    name: "light.infinite",
    category: "light",
    label: "Environment Light",
    implementation: "infinite",
};
pub const AREA_QUAD: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("ee016a71-134f-4eeb-8d71-ef1132f3125a")),
    name: "area.quad",
    category: "area",
    label: "Quad Area Light",
    implementation: "plane",
};
pub const AREA_SPHERE: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("53179d38-2337-474d-a861-fe1921021e47")),
    name: "area.sphere",
    category: "area",
    label: "Sphere Area Light",
    implementation: "sphere",
};
pub const INSTANCE_OBJECT: BuiltinPreset = BuiltinPreset {
    id: ResourceId(uuid::uuid!("a62d8a1c-f165-40f7-adef-c5d3bf027006")),
    name: "instance.object",
    category: "instance",
    label: "Object Instance",
    implementation: "object",
};

pub const BUILTIN_PRESETS: &[BuiltinPreset] = &[
    GROUP_EMPTY,
    CAMERA_PERSPECTIVE,
    SHAPE_SPHERE,
    SHAPE_DISK,
    SHAPE_CYLINDER,
    SHAPE_PLANE,
    SHAPE_FLOOR,
    SHAPE_CUBE,
    LIGHT_POINT,
    LIGHT_SPOT,
    LIGHT_DISTANT,
    LIGHT_INFINITE,
    AREA_QUAD,
    AREA_SPHERE,
    INSTANCE_OBJECT,
];

pub fn builtin(id: ResourceId) -> Option<&'static BuiltinPreset> {
    BUILTIN_PRESETS.iter().find(|preset| preset.id == id)
}

/// What `CreatePreset` builds, for listings: the camera preset lands in
/// the Scene's Options as a bare Camera; every other body sits in its own
/// group — the group, then each body node as `<entity>:<implementation>`
/// (or `instance`).
pub fn creates(preset: &BuiltinPreset) -> Vec<String> {
    if preset.id == CAMERA_PERSPECTIVE.id {
        return vec!["camera:perspective".to_owned()];
    }
    let mut created = vec!["attribute".to_owned()];
    if preset.id == INSTANCE_OBJECT.id {
        created.push("instance".into());
        return created;
    }
    created.extend(
        make_body(preset, CoordinateSystem::default(), None)
            .iter()
            .filter_map(|node| match &node.data {
                NodeKind::Entity {
                    entity,
                    implementation,
                    ..
                } => {
                    let entity = match entity {
                        EntityKind::Shape => "shape",
                        EntityKind::Light => "light",
                        EntityKind::AreaLight => "area_light",
                        EntityKind::Camera => "camera",
                    };
                    Some(format!("{entity}:{implementation}"))
                }
                _ => None,
            }),
    );
    created
}

pub(crate) fn make_body(
    preset: &BuiltinPreset,
    coordinate_system: CoordinateSystem,
    view: Option<PresetView>,
) -> Vec<Node> {
    make_body_with_cube(preset, coordinate_system, view, None)
}

/// `make_body` with the mesh a view-sized cube uses. Without a view (or
/// without a generated mesh) the built-in unit cube is used.
pub(crate) fn make_body_with_cube(
    preset: &BuiltinPreset,
    coordinate_system: CoordinateSystem,
    view: Option<PresetView>,
    cube_mesh: Option<crate::AssetId>,
) -> Vec<Node> {
    make_body_with_cube_at(preset, coordinate_system, view, cube_mesh, Mat4::identity())
}

/// `make_body_with_cube` with the world-from-local transform the body
/// inherits at its insertion point.
pub(crate) fn make_body_with_cube_at(
    preset: &BuiltinPreset,
    coordinate_system: CoordinateSystem,
    view: Option<PresetView>,
    cube_mesh: Option<crate::AssetId>,
    inherited: Mat4,
) -> Vec<Node> {
    if preset.name == "instance.object" || preset.name == "group.empty" {
        return Vec::new();
    }
    // The view-sized body keeps the old world size: the shape's own
    // parameters carry it instead of a Scale node.
    let size = view.map(view_scale).unwrap_or(1.);
    // Lights rise and aim along world up, expressed in the local space
    // under a rotated or scaled parent.
    let light_up = local_up(inherited, coordinate_system.up_vector());
    let (entity, implementation, mut parameters) = match preset.name {
        "camera.perspective" => (
            EntityKind::Camera,
            "perspective",
            vec![Parameter::floats("fov", [40.])],
        ),
        "shape.sphere" | "area.sphere" => (
            EntityKind::Shape,
            "sphere",
            vec![Parameter::floats("radius", [size])],
        ),
        "shape.disk" => (
            EntityKind::Shape,
            "disk",
            vec![Parameter::floats("radius", [size])],
        ),
        "shape.cylinder" => (
            EntityKind::Shape,
            "cylinder",
            vec![
                Parameter::floats("radius", [size]),
                Parameter::floats("zmin", [-size]),
                Parameter::floats("zmax", [size]),
            ],
        ),
        // Bilinear patch corners p00, p10, p01, p11 with dp/du × dp/dv
        // up: the object-space normal is +Y and a rotation aligns it with
        // the scene's up axis.
        "shape.floor" => (EntityKind::Shape, "bilinearmesh", plane_points(5. * size)),
        "shape.plane" | "area.quad" => {
            (EntityKind::Shape, "bilinearmesh", plane_points(0.5 * size))
        }
        // The session adds the built-in record the filename refers to, or
        // the generated mesh whose vertices carry the view size.
        "shape.cube" => (
            EntityKind::Shape,
            "plymesh",
            vec![Parameter {
                value_type: "string".into(),
                name: "filename".into(),
                color_space: Default::default(),
                values: ParameterValues::Assets(vec![
                    cube_mesh.unwrap_or(crate::builtin_assets::CUBE_MESH.id),
                ]),
            }],
        ),
        // A point/spot light's default is a 100 W lamp: `power` scales
        // the white `I` (the colour stays white) to a useful room-scale
        // intensity; the Lit preview and pbrt-r4 both read it.
        "light.point" => (
            EntityKind::Light,
            "point",
            vec![rgb("I", [1., 1., 1.]), Parameter::floats("power", [100.])],
        ),
        "light.spot" => (
            EntityKind::Light,
            "spot",
            vec![
                rgb("I", [1., 1., 1.]),
                Parameter::floats("power", [100.]),
                floats("from", "point3", [0., 0., 0.]),
                // down, along −up.
                floats("to", "point3", light_up.map(|value| -value)),
                Parameter::floats("coneangle", [30.]),
                Parameter::floats("conedelta", [5.]),
            ],
        ),
        // A distant light has no power normalization: L is its radiance,
        // so match the default Environment Light's irradiance (π·0.5)
        // with L = 1.5 rather than an `illuminance`.
        "light.distant" => (
            EntityKind::Light,
            "distant",
            vec![
                rgb("L", [1.5, 1.5, 1.5]),
                floats("from", "point3", [0., 0., 0.]),
                floats("to", "point3", light_up.map(|value| -value)),
            ],
        ),
        "light.infinite" => (
            EntityKind::Light,
            "infinite",
            vec![rgb("L", [0.5, 0.5, 0.5])],
        ),
        _ => return Vec::new(),
    };
    if let Some(view) = view
        && matches!(preset.name, "light.spot" | "light.distant")
    {
        let position = raised_light_position(view, light_up);
        if let Some(to) = parameters
            .iter_mut()
            .find(|parameter| parameter.name == "to")
        {
            to.values = ParameterValues::Floats(
                view.look_at
                    .iter()
                    .zip(position)
                    .map(|(target, origin)| FloatValue::Finite(target - origin))
                    .collect(),
            );
        }
    }
    // A placed point/spot light sits d/3 above the target; give it the
    // default Environment Light's irradiance there, as area lights do.
    if let Some(view) = view
        && let Some(power) = parameters
            .iter_mut()
            .find(|parameter| parameter.name == "power")
    {
        let position = raised_light_position(view, light_up);
        // The irradiance falls off with the world-space height.
        let rise = transform_direction(
            inherited,
            std::array::from_fn(|axis| position[axis] - view.look_at[axis]),
        );
        let height_squared = dot(rise, rise);
        power.values = ParameterValues::Floats(vec![FloatValue::Finite(placed_light_power(
            preset.name,
            height_squared,
        ))]);
    }
    // the oriented parts turn by a rotation in the preset group; the
    // camera carries its pose directly and spot/distant aim by from/to.
    let orientation = match preset.name {
        "shape.floor" | "shape.plane" => {
            align_rotation([0., 1., 0.], coordinate_system.up_vector())
        }
        "area.quad" => {
            // Face along the same local up the light is raised by.
            let up = light_up;
            let direction = if view.is_some() {
                up.map(|axis| -axis)
            } else {
                up
            };
            align_rotation([0., 1., 0.], direction)
        }
        // pbrt maps the environment image's pole to +Z.
        "shape.disk" | "shape.cylinder" | "light.infinite" => {
            align_rotation([0., 0., 1.], coordinate_system.up_vector())
        }
        _ => None,
    };
    let mut nodes = Vec::new();
    // with a viewport view the body opens with its placement, at
    // the start of the preset's own scope. `placeable` — called by the
    // session — guarantees the eye is finite and off the look-at point.
    // The camera preset uses the view for its pose instead.
    if preset.name != "camera.perspective"
        && let Some(view) = view
    {
        let placement = if matches!(
            preset.name,
            "light.point" | "light.spot" | "light.distant" | "area.quad" | "area.sphere"
        ) {
            raised_light_position(view, light_up)
        } else if preset.category == "shape" {
            // The caller (core) has moved the view so its look-at point
            // sits on the scene floor. The view is in the parent's local
            // space: find the shape's world-space lowest point through
            // the inherited transform, then bring the world-up lift
            // back into local space.
            let offset = grounding_offset(
                preset.name,
                size,
                orientation.as_ref(),
                inherited,
                coordinate_system.up_vector(),
            );
            std::array::from_fn(|axis| view.look_at[axis] + offset[axis])
        } else {
            view.look_at
        };
        nodes.push(Node::new(
            "Translate",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Translate(placement)),
            },
        ));
    }
    if let Some(rotation) = orientation {
        nodes.push(Node::new(
            "Rotation",
            NodeKind::State {
                operation: StateOperation::Transform(rotation),
            },
        ));
    }
    if preset.category == "area" {
        // Without a view the body keeps its unit size and no distance is known.
        let scale = if view.is_some() {
            area_light_scale(preset.name)
        } else {
            1.
        };
        nodes.push(Node::new(
            "Diffuse Area Light",
            NodeKind::Entity {
                entity: EntityKind::AreaLight,
                implementation: "diffuse".into(),
                parameters: vec![rgb("L", [1., 1., 1.]), Parameter::floats("scale", [scale])],
                pose: None,
            },
        ));
    }
    let pose = if preset.name == "camera.perspective" {
        Some(camera_pose(coordinate_system, view).expect("the session validated the placement"))
    } else {
        None
    };
    nodes.push(Node::new(
        preset.label,
        NodeKind::Entity {
            entity,
            implementation: implementation.into(),
            parameters,
            pose,
        },
    ));
    nodes
}

/// The built-in cube with its vertices scaled to `size`. Create uses this
/// so a view-sized cube keeps a scale-1 node transform.
pub(crate) fn scaled_cube_bytes(size: f64) -> Vec<u8> {
    let mut cube = mesh::decode(crate::builtin_assets::CUBE_MESH.bytes)
        .expect("the built-in cube is a valid mesh");
    match &mut cube.positions {
        mesh::Positions::F32(points) => {
            for point in points {
                for component in point {
                    *component *= size as f32;
                }
            }
        }
        mesh::Positions::F64(points) => {
            for point in points {
                for component in point {
                    *component *= size;
                }
            }
        }
    }
    let mut bytes = Vec::new();
    mesh::encode(&cube, &mut bytes).expect("the scaled built-in cube stays valid");
    bytes
}

/// The linear part of `matrix` applied to a direction, without the
/// translation.
fn transform_direction(matrix: Mat4, direction: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|row| {
        (0..3)
            .map(|column| matrix.0[row * 4 + column] * direction[column])
            .sum()
    })
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|axis| a[axis] * b[axis]).sum()
}

/// The shape's lowest point along `direction`, in its own geometry
/// coordinates. `direction` is the local up and need not be unit length.
fn shape_lowest_point(preset: &str, size: f64, direction: [f64; 3]) -> [f64; 3] {
    // The coordinate minimizing `direction · p` on a ±extent axis.
    let lowest = |component: f64, extent: f64| {
        if component > 0. { -extent } else { extent }
    };
    match preset {
        "shape.sphere" => {
            let length = dot(direction, direction).sqrt();
            if length > 0. {
                direction.map(|value| -size * value / length)
            } else {
                [0.; 3]
            }
        }
        "shape.cube" => std::array::from_fn(|axis| lowest(direction[axis], size / 2.)),
        "shape.cylinder" => {
            let radial = (direction[0] * direction[0] + direction[1] * direction[1]).sqrt();
            let mut point = if radial > 0. {
                [
                    -size * direction[0] / radial,
                    -size * direction[1] / radial,
                    0.,
                ]
            } else {
                [0.; 3]
            };
            point[2] = lowest(direction[2], size);
            point
        }
        "shape.disk" => {
            let radial = (direction[0] * direction[0] + direction[1] * direction[1]).sqrt();
            if radial > 0. {
                [
                    -size * direction[0] / radial,
                    -size * direction[1] / radial,
                    0.,
                ]
            } else {
                [0.; 3]
            }
        }
        "shape.floor" => [
            lowest(direction[0], 5. * size),
            0.,
            lowest(direction[2], 5. * size),
        ],
        "shape.plane" => [
            lowest(direction[0], 0.5 * size),
            0.,
            lowest(direction[2], 0.5 * size),
        ],
        _ => [0.; 3],
    }
}

/// World `up` as a unit direction in the local space `inherited` maps to
/// world; the world value when the transform is singular.
fn local_up(inherited: Mat4, up: [f64; 3]) -> [f64; 3] {
    let Some(world_to_local) = inverse(inherited) else {
        return up;
    };
    let local = transform_direction(world_to_local, up);
    let length = dot(local, local).sqrt();
    if length > 1e-12 {
        local.map(|value| value / length)
    } else {
        up
    }
}

/// The local-space lift that puts the shape's world-space lowest point
/// on the view's floor plane. `inherited` maps the preset's local space
/// to world space; `view` is already in that local space.
fn grounding_offset(
    preset: &str,
    size: f64,
    orientation: Option<&TransformOperation>,
    inherited: Mat4,
    world_up: [f64; 3],
) -> [f64; 3] {
    let Some(world_to_local) = inverse(inherited) else {
        return [0.; 3];
    };
    let orientation = match orientation {
        Some(TransformOperation::Rotate { degrees, axis }) => {
            Mat4::rotation(*degrees, axis[0], axis[1], axis[2])
        }
        _ => Mat4::identity(),
    };
    // World up in the shape's own geometry space: the inherited
    // transform and the preset's orientation both map it back.
    let local_up = transform_direction(world_to_local, world_up);
    let shape_up = inverse(orientation).map_or(local_up, |orientation_to_local| {
        transform_direction(orientation_to_local, local_up)
    });
    let bottom = shape_lowest_point(preset, size, shape_up);
    let bottom_world = transform_direction(inherited, transform_direction(orientation, bottom));
    let lift_world = world_up.map(|value| -dot(bottom_world, world_up) * value);
    transform_direction(world_to_local, lift_world)
}

/// A placeable shape or area-light body is one tenth of its view distance.
pub(crate) fn view_scale(view: PresetView) -> f64 {
    let delta = [
        view.position[0] - view.look_at[0],
        view.position[1] - view.look_at[1],
        view.position[2] - view.look_at[2],
    ];
    round_two_digits((delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt() / 10.)
}

/// Two significant digits, so a created shape gets `radius 0.74`, not
/// `0.7449214804032933`.
fn round_two_digits(value: f64) -> f64 {
    if !value.is_finite() || value <= 0. {
        return value;
    }
    let step = 10f64.powf(value.log10().floor() - 1.);
    (value / step).round() * step
}

/// `scale` that gives irradiance π (the default Environment Light's) at the
/// look-at point. The body is unit sized (quad side 1, sphere radius 1),
/// scaled to d/10 by `view_scale` and raised d/3 above the target by
/// `raised_light_position`, so h²/size² = 100/9: quad E ≈ L·s²/h², sphere
/// E ≈ π·L·r²/h².
fn area_light_scale(preset: &str) -> f64 {
    match preset {
        "area.quad" => 100. / 9. * std::f64::consts::PI,
        "area.sphere" => 100. / 9.,
        _ => 1.,
    }
}

/// `power` giving irradiance π·0.5 (the default Environment Light's) at
/// `height²` below the light, by pbrt-v4's normalization: a point light's
/// intensity is power/4π; a spot's (cone 30°, delta 5°) is power/k with
/// k = 2π((1 − cos 25°) + (cos 25° − cos 30°)/2). Two significant digits.
fn placed_light_power(preset: &str, height_squared: f64) -> f64 {
    let irradiance = std::f64::consts::PI * 0.5;
    let solid_angle = match preset {
        "light.spot" => {
            let (start, end) = (25f64.to_radians().cos(), 30f64.to_radians().cos());
            2. * std::f64::consts::PI * ((1. - start) + (start - end) / 2.)
        }
        _ => 4. * std::f64::consts::PI,
    };
    let power = irradiance * height_squared * solid_angle;
    let step = 10f64.powf(power.log10().floor() - 1.);
    (power / step).round() * step
}

/// The document a `project.create` starts from: one scene
/// with the chosen coordinate system, its render Camera, a Floor, an
/// Environment Light and the render trio — Film, Sampler, Integrator with
/// quality values — built through the same edits the Create
/// menu uses.
pub fn initial_document(
    title: &str,
    coordinate_system: CoordinateSystem,
) -> Result<crate::ProjectDocument, crate::ProjectError> {
    let mut document = crate::ProjectDocument::new_project(title);
    // The scene file is named after the title, which may hold `:` or `/`.
    for scene in document.scenes.values_mut() {
        let stem = file_stem(title).unwrap_or_else(|| "Scene".to_owned());
        std::sync::Arc::make_mut(scene).location = format!("Scenes/{stem}.scene");
    }
    let mut session = crate::ProjectSession::new(document)?;
    let document = session.document();
    let scene = document
        .default_scene
        .ok_or_else(|| crate::invalid("a fresh project's scene is missing"))?;
    let world = document
        .scene(scene)
        .ok_or_else(|| crate::invalid("missing scene"))?
        .world;
    let revision = session.revision();
    session.apply(
        &revision,
        &[
            crate::Edit::SetSceneCoordinateSystem {
                scene,
                up: coordinate_system.up,
                handedness: coordinate_system.handedness,
            },
            crate::Edit::CreatePreset {
                preset: SHAPE_FLOOR.id,
                parent: world,
                after: None,
                definition: None,
                node_id: None,
                view: None,
            },
            crate::Edit::CreatePreset {
                preset: LIGHT_INFINITE.id,
                parent: world,
                after: None,
                definition: None,
                node_id: None,
                view: None,
            },
            crate::Edit::CreatePreset {
                preset: CAMERA_PERSPECTIVE.id,
                parent: world,
                after: None,
                definition: None,
                node_id: None,
                view: Some(initial_camera_view(coordinate_system)),
            },
            // the render trio in PBRT file order, with quality values ahead of pbrt-r4's defaults.
            crate::Edit::CreateConfiguration {
                scene,
                configuration: crate::ConfigurationKind::Film,
                implementation: None,
                parameters: vec![
                    text("filename", &[exr_name(title).as_str()]),
                    integers("xresolution", &[640]),
                    integers("yresolution", &[360]),
                ],
            },
            crate::Edit::CreateConfiguration {
                scene,
                configuration: crate::ConfigurationKind::Sampler,
                implementation: None,
                parameters: vec![integers("pixelsamples", &[64])],
            },
            crate::Edit::CreateConfiguration {
                scene,
                configuration: crate::ConfigurationKind::Integrator,
                implementation: None,
                parameters: vec![integers("maxdepth", &[5])],
            },
        ],
    )?;
    Ok(session.document().clone())
}

/// What a `CreateConfiguration` edit lands on when its caller picks no
/// implementation: the kind's first-edition default.
pub fn default_implementation(configuration: crate::ConfigurationKind) -> &'static str {
    match configuration {
        crate::ConfigurationKind::Film => "rgb",
        crate::ConfigurationKind::Sampler => "zsobol",
        crate::ConfigurationKind::Integrator => "volpath",
        crate::ConfigurationKind::PixelFilter => "gaussian",
        crate::ConfigurationKind::Accelerator => "bvh",
    }
}

/// The initial film's output file: the project title made nameable as a
/// file name, or the export's own `render.exr` when nothing of the title
/// can ride one.
pub fn exr_name(title: &str) -> String {
    file_stem(title).map_or_else(|| "render.exr".to_owned(), |name| format!("{name}.exr"))
}

/// The title as a file stem, or `None` when nothing nameable is left;
/// shared by the film's output, the scene file and the desktop's
/// project subfolder.
pub fn file_stem(title: &str) -> Option<String> {
    let mut name = String::with_capacity(title.len());
    for character in title.chars() {
        if filename_safe(character) {
            name.push(character);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    let name = name
        .trim()
        .trim_matches(|character| matches!(character, '_' | '.' | ' '));
    name.chars()
        .any(|character| character.is_alphanumeric())
        .then(|| name.to_owned())
}

/// The characters a file name can keep: letters, digits, spaces and the
/// connectors that need no escaping anywhere pbrt runs.
fn filename_safe(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '-' | '_' | '.' | ' ')
}

/// The front used by both camera presets and viewport framing.
fn camera_front(up: crate::Axis) -> crate::Axis {
    use crate::Axis;
    match up {
        Axis::PosY | Axis::PosX | Axis::NegX => Axis::PosZ,
        Axis::NegY => Axis::NegZ,
        Axis::PosZ => Axis::NegY,
        Axis::NegZ => Axis::PosY,
    }
}

fn initial_camera_view(coordinate_system: CoordinateSystem) -> PresetView {
    let up = coordinate_system.up_vector();
    let front = camera_front(coordinate_system.up).vector();
    let side = [
        up[1] * front[2] - up[2] * front[1],
        up[2] * front[0] - up[0] * front[2],
        up[0] * front[1] - up[1] * front[0],
    ];
    // Show the side and top of an object resting on the starter floor.
    // The target sits half a unit above the floor at the center.
    PresetView {
        position: std::array::from_fn(|i| 6. * front[i] + 3. * side[i] + 4. * up[i]),
        look_at: up.map(|value| 0.5 * value),
    }
}

/// A fresh perspective camera's pose: from the caller's viewport
/// view, or the default placement (on the scene's front side, a
/// little above the origin, looking at it), rolled with the scene's up axis and carrying
/// the camera-space mirror a right-handed scene expects — an added
/// camera looks like the scene's existing cameras. `None` when the
/// placement is degenerate.
pub fn camera_pose(
    coordinate_system: CoordinateSystem,
    view: Option<PresetView>,
) -> Option<CameraPose> {
    camera_pose_inner(coordinate_system, view, coordinate_system.up_vector())
}

/// A camera pose from an explicit view and up vector, so committing
/// viewport navigation to a followed camera keeps the roll the viewport
/// shows instead of re-rolling it around the scene's up axis.
pub fn camera_pose_with_up(
    coordinate_system: CoordinateSystem,
    view: PresetView,
    up: [f64; 3],
) -> Option<CameraPose> {
    camera_pose_inner(coordinate_system, Some(view), up)
}

fn camera_pose_inner(
    coordinate_system: CoordinateSystem,
    view: Option<PresetView>,
    up: [f64; 3],
) -> Option<CameraPose> {
    let (position, look_at) = match view {
        Some(view) => (view.position, view.look_at),
        None => {
            let front = camera_front(coordinate_system.up);
            let forward = front.vector().map(|value| -value);
            let look_at = up.map(|value| value * 0.5);
            let position = [
                look_at[0] + up[0] * 1.5 - forward[0] * 6.,
                look_at[1] + up[1] * 1.5 - forward[1] * 6.,
                look_at[2] + up[2] * 1.5 - forward[2] * 6.,
            ];
            (position, look_at)
        }
    };
    let args = [
        position[0],
        position[1],
        position[2],
        look_at[0],
        look_at[1],
        look_at[2],
        up[0],
        up[1],
        up[2],
    ];
    let world_to_camera = crate::math::look_at(&args)?;
    let mut camera_to_world = inverse(world_to_camera)?;
    if coordinate_system.handedness == crate::Handedness::Right {
        camera_to_world = camera_to_world.compose(Mat4::scale(-1., 1., 1.));
    }
    Some(CameraPose {
        start: camera_to_world.0,
        end: camera_to_world.0,
    })
}

/// A light is raised above the viewport target by one third of its viewing
/// distance. Its preset group remains the placement seam for the body.
pub fn raised_light_position(view: PresetView, up: [f64; 3]) -> [f64; 3] {
    let delta = [
        view.position[0] - view.look_at[0],
        view.position[1] - view.look_at[1],
        view.position[2] - view.look_at[2],
    ];
    let offset = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt() / 3.;
    std::array::from_fn(|axis| view.look_at[axis] + up[axis] * offset)
}

/// The rotation (a `Rotate` operation) mapping unit `from` onto unit `to`;
/// `None` when they already agree, and a 180° turn about a perpendicular
/// axis when they oppose.
pub(crate) fn align_rotation(from: [f64; 3], to: [f64; 3]) -> Option<TransformOperation> {
    let near = |a: [f64; 3], b: [f64; 3]| {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9 && (a[2] - b[2]).abs() < 1e-9
    };
    if near(from, to) {
        return None;
    }
    let axis = [
        from[1] * to[2] - from[2] * to[1],
        from[2] * to[0] - from[0] * to[2],
        from[0] * to[1] - from[1] * to[0],
    ];
    let length = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if length < 1e-9 {
        // Antiparallel: any axis perpendicular to `to` turns it 180°.
        // Pick the coordinate axis `to` leans on least.
        let pick = [(to[0].abs(), 0), (to[1].abs(), 1), (to[2].abs(), 2)]
            .into_iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap()
            .1;
        let mut axis = [0.; 3];
        axis[pick] = 1.;
        return Some(TransformOperation::Rotate {
            degrees: 180.,
            axis,
        });
    }
    let unit = axis.map(|value| value / length);
    let dot = from[0] * to[0] + from[1] * to[1] + from[2] * to[2];
    let angle = length.atan2(dot).to_degrees();
    // Mat4::rotation's handedness decides which of the two turns lands.
    for degrees in [angle, 360. - angle] {
        let rotated = Mat4::rotation(degrees, unit[0], unit[1], unit[2]);
        if near(rotated.transform_point(from), to) {
            return Some(TransformOperation::Rotate {
                degrees,
                axis: unit,
            });
        }
    }
    None
}

pub(crate) fn make_instance(
    definition: crate::ResourceId,
    label: &str,
    view: Option<PresetView>,
) -> Vec<Node> {
    let mut nodes = Vec::new();
    if let Some(view) = view {
        nodes.push(Node::new(
            "Placement",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Translate(view.look_at)),
            },
        ));
    }
    nodes.push(Node::new(label, NodeKind::Instance { definition }));
    nodes
}

fn rgb(name: &str, values: [f64; 3]) -> Parameter {
    floats(name, "rgb", values)
}

/// A centered XZ-plane bilinear patch (normal +Y by pbrt's dp/du × dp/dv
/// rule) spanning `±extent` — 0.5 for Plane and Area Light, 5 for Floor.
fn plane_points(extent: f64) -> Vec<Parameter> {
    vec![Parameter {
        value_type: "point3".into(),
        name: "P".into(),
        color_space: Default::default(),
        values: ParameterValues::Floats(
            [
                -extent, 0., -extent, -extent, 0., extent, extent, 0., -extent, extent, 0., extent,
            ]
            .into_iter()
            .map(FloatValue::Finite)
            .collect(),
        ),
    }]
}

fn floats(name: &str, value_type: &str, values: impl IntoIterator<Item = f64>) -> Parameter {
    Parameter {
        value_type: value_type.into(),
        name: name.into(),
        color_space: Default::default(),
        values: ParameterValues::Floats(values.into_iter().map(FloatValue::Finite).collect()),
    }
}

/// An `integer` parameter with plain values ('s initial render trio).
fn integers(name: &str, values: &[i64]) -> Parameter {
    Parameter {
        value_type: "integer".into(),
        name: name.into(),
        color_space: Default::default(),
        values: ParameterValues::Integers(values.to_vec()),
    }
}

/// A `string` parameter with plain values (the film's output name).
fn text(name: &str, values: &[&str]) -> Parameter {
    Parameter {
        value_type: "string".into(),
        name: name.into(),
        color_space: Default::default(),
        values: ParameterValues::Strings(values.iter().map(|value| (*value).into()).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maybe_param_floats(body: &[Node], entity: EntityKind, name: &str) -> Option<Vec<f64>> {
        body.iter().find_map(|node| match &node.data {
            NodeKind::Entity {
                entity: kind,
                parameters,
                ..
            } if *kind == entity => parameters
                .iter()
                .find(|parameter| parameter.name == name)
                .and_then(|parameter| match &parameter.values {
                    ParameterValues::Floats(values) => Some(
                        values
                            .iter()
                            .map(|value| match value {
                                FloatValue::Finite(value) => *value,
                                _ => panic!("finite parameter"),
                            })
                            .collect(),
                    ),
                    _ => None,
                }),
            _ => None,
        })
    }

    fn param_floats(body: &[Node], entity: EntityKind, name: &str) -> Vec<f64> {
        maybe_param_floats(body, entity, name).unwrap()
    }

    fn assert_no_scale_node(body: &[Node]) {
        assert!(!body.iter().any(|node| matches!(
            node.data,
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Scale(_))
            }
        )));
    }

    fn entity_parameters<'a>(body: &'a [Node], implementation: &str) -> &'a [Parameter] {
        body.iter()
            .find_map(|node| match &node.data {
                NodeKind::Entity {
                    implementation: candidate,
                    parameters,
                    ..
                } if candidate == implementation => Some(parameters.as_slice()),
                _ => None,
            })
            .unwrap()
    }

    fn floats(parameters: &[Parameter], name: &str) -> Option<Vec<f64>> {
        let parameter = parameters.iter().find(|parameter| parameter.name == name)?;
        match &parameter.values {
            ParameterValues::Floats(values) => values
                .iter()
                .map(|value| match value {
                    FloatValue::Finite(value) => Some(*value),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    #[test]
    fn placed_point_and_spot_lights_match_the_environment_at_the_target() {
        // Viewed from 3 away, the light sits 1 above the target.
        let view = PresetView {
            position: [0., 0., 3.],
            look_at: [0., 0., 0.],
        };
        let power = |preset: &BuiltinPreset| {
            let body = make_body(preset, CoordinateSystem::default(), Some(view));
            floats(entity_parameters(&body, preset.implementation), "power").unwrap()[0]
        };
        // E = π/2 at h = 1: point power/4π = E → 19.7; spot k ≈ 0.715 → 1.12.
        assert_eq!(power(&LIGHT_POINT), 20.);
        assert!((power(&LIGHT_SPOT) - 1.1).abs() < 1e-12);
    }

    #[test]
    fn point_and_spot_default_to_100_watts_with_white_intensity() {
        for preset in [&LIGHT_POINT, &LIGHT_SPOT] {
            let body = make_body(preset, CoordinateSystem::default(), None);
            let parameters = entity_parameters(&body, preset.implementation);
            assert_eq!(floats(parameters, "power"), Some(vec![100.]));
            assert_eq!(floats(parameters, "I"), Some(vec![1., 1., 1.]));
        }
    }

    #[test]
    fn distant_defaults_to_white_l_at_environment_strength() {
        let body = make_body(&LIGHT_DISTANT, CoordinateSystem::default(), None);
        let parameters = entity_parameters(&body, "distant");
        assert_eq!(floats(parameters, "L"), Some(vec![1.5, 1.5, 1.5]));
        assert_eq!(floats(parameters, "illuminance"), None);
        // The default Environment Light's L = 0.5 gives irradiance π·0.5.
        let environment_irradiance = 0.5 * std::f64::consts::PI;
        assert!((1.5 - environment_irradiance).abs() < 0.1);
    }

    #[test]
    fn view_sizes_round_to_two_significant_digits() {
        let size = |distance: f64| {
            view_scale(PresetView {
                position: [0., 0., distance],
                look_at: [0., 0., 0.],
            })
        };
        assert!((size(7.449214804032933) - 0.74).abs() < 1e-12);
        assert!((size(123.4) - 12.).abs() < 1e-12);
        assert_eq!(size(10.), 1.);
    }

    #[test]
    fn create_bodies_take_their_size_from_shape_parameters() {
        let view = PresetView {
            position: [0., 0., 10.],
            look_at: [0., 0., 0.],
        };
        let quad = make_body(&AREA_QUAD, CoordinateSystem::default(), Some(view));
        assert_eq!(param_floats(&quad, EntityKind::Shape, "P")[0], -0.5);
        assert_no_scale_node(&quad);
        let sphere = make_body(&AREA_SPHERE, CoordinateSystem::default(), Some(view));
        assert_eq!(param_floats(&sphere, EntityKind::Shape, "radius"), [1.]);
        assert_no_scale_node(&sphere);
        let shape = make_body(&SHAPE_SPHERE, CoordinateSystem::default(), Some(view));
        assert_eq!(param_floats(&shape, EntityKind::Shape, "radius"), [1.]);
        assert_no_scale_node(&shape);
        assert_no_scale_node(&make_body(
            &LIGHT_POINT,
            CoordinateSystem::default(),
            Some(view),
        ));

        // Twice the distance doubles the parameter, not a transform.
        let far = PresetView {
            position: [0., 0., 20.],
            look_at: [0., 0., 0.],
        };
        let sphere = make_body(&SHAPE_SPHERE, CoordinateSystem::default(), Some(far));
        assert_eq!(param_floats(&sphere, EntityKind::Shape, "radius"), [2.]);
        let quad = make_body(&AREA_QUAD, CoordinateSystem::default(), Some(far));
        assert_eq!(param_floats(&quad, EntityKind::Shape, "P")[0], -1.);
    }

    #[test]
    fn area_light_strength_scales_quad_and_sphere_to_pi_irradiance() {
        let view = PresetView {
            position: [0., 0., 10.],
            look_at: [0., 0., 0.],
        };
        let quad = make_body(&AREA_QUAD, CoordinateSystem::default(), Some(view));
        let sphere = make_body(&AREA_SPHERE, CoordinateSystem::default(), Some(view));
        let scale = |body: &[Node]| {
            body.iter()
                .find_map(|node| match &node.data {
                    NodeKind::Entity {
                        entity: EntityKind::AreaLight,
                        parameters,
                        ..
                    } => parameters
                        .iter()
                        .find(|parameter| parameter.name == "scale")
                        .and_then(|parameter| match &parameter.values {
                            ParameterValues::Floats(values) => match values.as_slice() {
                                [FloatValue::Finite(value)] => Some(*value),
                                _ => None,
                            },
                            _ => None,
                        }),
                    _ => None,
                })
                .unwrap()
        };
        // The body's own size now comes from its shape parameters: the
        // quad's side and the sphere's radius are both d/10.
        let shape_size = |body: &[Node]| {
            if let Some(p) = maybe_param_floats(body, EntityKind::Shape, "P") {
                return p[6] - p[0];
            }
            param_floats(body, EntityKind::Shape, "radius")[0]
        };
        let height = |body: &[Node]| {
            body.iter()
                .find_map(|node| match &node.data {
                    NodeKind::State {
                        operation: StateOperation::Transform(TransformOperation::Translate(p)),
                    } => Some((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()),
                    _ => None,
                })
                .unwrap()
        };
        let (h, s) = (height(&quad), shape_size(&quad));
        let quad_irradiance = scale(&quad) * s * s / (h * h);
        let (h, r) = (height(&sphere), shape_size(&sphere));
        let sphere_irradiance = std::f64::consts::PI * scale(&sphere) * r * r / (h * h);
        assert!((quad_irradiance - std::f64::consts::PI).abs() < 1e-10);
        assert!((sphere_irradiance - std::f64::consts::PI).abs() < 1e-10);
    }

    #[test]
    fn a_view_sized_cube_carries_its_size_in_its_vertices() {
        let mesh = mesh::decode(&scaled_cube_bytes(2.5)).unwrap();
        let positions = match mesh.positions {
            mesh::Positions::F32(points) => points,
            _ => panic!("the built-in cube is f32"),
        };
        for axis in 0..3 {
            let min = positions
                .iter()
                .map(|point| point[axis])
                .fold(f32::INFINITY, f32::min);
            let max = positions
                .iter()
                .map(|point| point[axis])
                .fold(f32::NEG_INFINITY, f32::max);
            assert!((max - min - 2.5).abs() < 1e-6, "axis {axis}");
        }
    }

    #[test]
    fn quad_area_light_turns_its_normal_toward_the_view_target() {
        let view = PresetView {
            position: [0., 0., 10.],
            look_at: [0., 0., 0.],
        };
        let body = make_body(&AREA_QUAD, CoordinateSystem::default(), Some(view));
        assert!(body.iter().any(|node| matches!(
            node.data,
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Rotate { .. })
            }
        )));
    }
}
