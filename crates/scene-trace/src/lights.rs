//! Area lights: what each shape emits, and one table to choose a triangle
//! from all of them.
use crate::camera::cross;
use crate::environment::{self, SkyCell};
use crate::images::{Image, ImageLimits};
use crate::scene::{PreparedScene, TraceNote, columns, dot};
use crate::spectra::{Curves, Spectrum};
use protocol::geometry::{AreaLightRecord, DrawRecord, LightRecord, PreviewParameter};
use std::collections::BTreeMap;
use std::f64::consts::PI;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// Vertices scene-parse makes of one `bilinearmesh` patch: flat, or bent.
const PATCH_VERTICES: [u32; 2] = [4, 81];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Emission {
    pub radiance: Spectrum,
    pub two_sided: bool,
    /// The density per area with which light sampling picks a point here.
    pub area_pdf: f32,
    /// Divide `radiance` and `area_pdf` by the world area of the triangle.
    pub per_triangle: bool,
}

/// `LightTriangle` in trace.wgsl. Entry `i` is used when a uniform number is
/// under `threshold`, entry `alias` otherwise.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LightTriangle {
    pub draw: u32,
    pub primitive: u32,
    pub threshold: f32,
    pub alias: u32,
}

/// Make the last draw of `scene` a light. `weights` grows along with
/// `scene.light_triangles`.
pub(crate) fn add(
    scene: &mut PreparedScene,
    weights: &mut Vec<f64>,
    record: &DrawRecord,
    light: &AreaLightRecord,
    limit: u64,
) {
    let index = scene.draws.len() - 1;
    let draw = scene.draws[index].clone();
    let triangles = scene.meshes[draw.mesh].index_count / 3;
    let mut note = |message: String| {
        scene.notes.push(TraceNote {
            pick_id: Some(record.pick_id),
            message,
        })
    };
    if weights.len() as u64 + u64::from(triangles) > limit {
        note("the area light exceeds the GPU limit and is left out".into());
        return;
    }
    let find = |name: &str| light.parameters.iter().find(|p| p.matches(name));
    let number = |name: &str| find(name).and_then(|p| p.floats.first().copied());
    if find("filename").is_some_and(|p| p.texts.iter().any(|name| !name.is_empty())) {
        note("the area light's image is not traced yet; it shines evenly".into());
    }
    let mut radiance = scene.curves.illuminant(find("L")).unwrap_or_else(|reason| {
        note(format!("the area light is shown as white: {reason}"));
        Curves::white()
    });
    let kind = record.shape_type.as_str();
    let is_curve = matches!(kind, "curve" | "curves");
    if is_curve {
        note("the area light on a curve is approximate".into());
    }
    let quadric = is_quadric(kind);
    let two_sided = find("twosided").is_some_and(is_true);
    let faces = if two_sided { 2. } else { 1. };
    let power = number("power").filter(|power| *power > 0.);
    // pbrt makes a light of every triangle, and gives each one the power.
    let per_triangle = power.is_some() && !quadric && !is_curve && kind != "bilinearmesh";
    if power.is_some()
        && (kind == "plymesh"
            || (kind == "bilinearmesh"
                && !PATCH_VERTICES.contains(&scene.meshes[draw.mesh].vertex_count)))
    {
        note("the area light's power assumes a mesh of triangles or a single patch".into());
    }
    let areas: Vec<_> = (0..triangles)
        .map(|primitive| triangle_area(scene, draw.mesh, &draw.world_from_object, primitive))
        .collect();
    let mut factor = number("scale").unwrap_or(1.).max(0.);
    if let Some(power) = power {
        factor *= power / (PI * faces);
        if !per_triangle {
            // pbrt takes the area of a quadric before the transform.
            let area: f64 = if quadric {
                (0..triangles)
                    .map(|primitive| triangle_area(scene, draw.mesh, &IDENTITY, primitive))
                    .sum()
            } else {
                areas.iter().sum()
            };
            factor /= area.max(f64::MIN_POSITIVE);
        }
    }
    radiance = radiance.scaled(factor);
    // A curve shines all around, as pbrt's do.
    let two_sided = two_sided || is_curve;
    let brightness = scene.curves.luminance(&radiance) * if two_sided { 2. } else { 1. };
    if !(brightness > 0. && brightness.is_finite()) {
        return;
    }
    scene.draws[index].emission = Some(Emission {
        radiance,
        two_sided,
        // `finish` divides by the sum of the weights.
        area_pdf: brightness as f32,
        per_triangle,
    });
    for (primitive, area) in (0..).zip(areas) {
        // Divided by the area, the power leaves every triangle the same.
        let size = if per_triangle {
            f64::from(area > 0.)
        } else {
            area
        };
        weights.push(brightness * size);
        scene.light_triangles.push(LightTriangle {
            draw: index as u32,
            primitive,
            threshold: 0.,
            alias: 0,
        });
    }
}

/// `LightTriangle::draw` of the lights in `PreparedScene::lights`.
const OTHER: u32 = u32::MAX;
const POINT: u32 = 0;
const SPOT: u32 = 1;
const DISTANT: u32 = 2;
const EVEN_SKY: u32 = 3;
const SKY_IMAGE: u32 = 4;
/// The longest side of a sky's image.
const SKY_EDGE: u32 = 4096;

/// `Light` in light.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuLight {
    light_from_world: [[f32; 4]; 3],
    /// Relative to the eye; the direction towards a distant light.
    position: [f32; 3],
    kind: u32,
    radiance: Spectrum,
    cosines: [f32; 2],
    pub image: u32,
    choice: f32,
    cells: [u32; 2],
    first_cell: u32,
    pad: u32,
}

/// A light that is not a shape.
#[derive(Clone, Debug)]
pub(crate) struct Light {
    pub gpu: GpuLight,
    /// In the world, of a point or spot light.
    position: Option<[f64; 3]>,
    pick: Pick,
}

/// How often light sampling picks a light.
#[derive(Clone, Copy, Debug)]
enum Pick {
    /// Rays that scatter find it as well as any sampling.
    Never,
    /// In the unit of the area lights' weights.
    Weight(f64),
    /// As often as all lights with a weight together, like pbrt's `bvh`.
    LikeAllOthers,
}

impl Light {
    pub(crate) fn seen_from(&self, eye: [f64; 3]) -> GpuLight {
        let mut gpu = self.gpu;
        if let Some(position) = self.position {
            gpu.position = std::array::from_fn(|i| (position[i] - eye[i]) as f32);
        }
        gpu
    }
}

/// Read the lights that are not shapes. Returns their images, and takes the
/// room for those from `limits`.
pub(crate) fn add_others(
    scene: &mut PreparedScene,
    records: &[LightRecord],
    blobs: &BTreeMap<String, Vec<u8>>,
    limits: &mut ImageLimits,
) -> Vec<Image> {
    let mut images = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let mut notes = Vec::new();
        let sky = |notes: &mut Vec<String>| {
            let cells = &mut scene.sky_cells;
            read_sky(
                record,
                blobs.get(&format!("light/{index}")),
                limits,
                cells,
                notes,
            )
        };
        let light = other(record, &mut scene.curves, sky, &mut notes);
        if let Some((mut light, image)) = light {
            if let Some(image) = image {
                light.gpu.image = images.len() as u32;
                images.push(image);
            }
            scene.lights.push(light);
        }
        for message in notes {
            let note = TraceNote {
                pick_id: None,
                message,
            };
            if !scene.notes.contains(&note) {
                scene.notes.push(note);
            }
        }
    }
    let is_sky = |light: &Light| matches!(light.gpu.kind, EVEN_SKY | SKY_IMAGE);
    scene.lights.sort_by_key(|light| !is_sky(light));
    scene.skies = scene.lights.iter().filter(|light| is_sky(light)).count() as u32;
    images
}

/// What the image of a sky adds to its light.
struct SkyImage {
    image: Image,
    factor: f64,
    cells: [u32; 2],
    first_cell: u32,
}

/// `None` with a note for an image that cannot be read.
fn read_sky(
    record: &LightRecord,
    bytes: Option<&Vec<u8>>,
    limits: &mut ImageLimits,
    cells: &mut Vec<SkyCell>,
    notes: &mut Vec<String>,
) -> Option<SkyImage> {
    let name = image_name(record).unwrap_or_default();
    let mut refuse = |reason: &str| {
        notes.push(format!(
            "the \"infinite\" light of \"{name}\" is left out: {reason}"
        ));
        None
    };
    let Some(bytes) = bytes else {
        return refuse("its image could not be read");
    };
    if limits.count <= 1 {
        return refuse("the scene has too many images for the GPU");
    }
    let sky = match environment::read(bytes, SKY_EDGE) {
        Ok(sky) => sky,
        Err(reason) => return refuse(&reason),
    };
    limits.count -= 1;
    limits.bytes = limits.bytes.saturating_sub(sky.image.texels.len() as u64);
    if sky.image.size.contains(&SKY_EDGE) && environment::is_larger(bytes, SKY_EDGE) {
        notes.push(format!("skies are shown at up to {SKY_EDGE} pixels"));
    }
    if environment::has_foreign_colors(bytes) {
        notes.push("a sky image with its own color space is read as sRGB".into());
    }
    let first_cell = cells.len() as u32;
    cells.extend(sky.cells);
    Some(SkyImage {
        image: sky.image,
        factor: sky.factor,
        cells: sky.size,
        first_cell,
    })
}

/// pbrt reads `filename`, or else `mapname`.
fn image_name(record: &LightRecord) -> Option<&str> {
    let text = |name: &str| {
        let parameter = record.parameters.iter().find(|p| p.matches(name))?;
        let text = parameter.texts.first().map(String::as_str);
        text.filter(|text| !text.is_empty())
    };
    text("filename").or_else(|| text("mapname"))
}

/// One light, as pbrt creates it. `None` when it gives no light.
fn other(
    record: &LightRecord,
    curves: &mut Curves,
    sky: impl FnOnce(&mut Vec<String>) -> Option<SkyImage>,
    notes: &mut Vec<String>,
) -> Option<(Light, Option<Image>)> {
    let kind = match record.implementation.as_str() {
        "point" => POINT,
        "spot" => SPOT,
        "distant" => DISTANT,
        "infinite" if image_name(record).is_some() => SKY_IMAGE,
        "infinite" => EVEN_SKY,
        other => {
            notes.push(format!("\"{other}\" lights are not traced yet"));
            return None;
        }
    };
    let find = |name: &str| record.parameters.iter().find(|p| p.matches(name));
    let number = |name: &str| find(name).and_then(|p| p.floats.first().copied());
    let positive = |name: &str| number(name).filter(|v| *v > 0.);
    let place = |name: &str, default: [f64; 3]| {
        let given = find(name).and_then(|p| p.floats.first_chunk::<3>());
        given.copied().unwrap_or(default)
    };
    let matrix = &record.world_from_light;
    // A light that is keyed off.
    if matrix[..12].iter().all(|v| *v == 0.) {
        return None;
    }
    let axes = columns(matrix);
    let Some(mut rows) = inverse(axes) else {
        notes.push(format!(
            "a \"{}\" light is left out: its transform has no inverse",
            record.implementation
        ));
        return None;
    };
    let to_world = |v: [f64; 3]| -> [f64; 3] {
        std::array::from_fn(|i| (0..3).map(|axis| axes[axis][i] * v[axis]).sum())
    };
    let (from, to) = (place("from", [0.; 3]), place("to", [0., 0., 1.]));
    let mut factor = number("scale").unwrap_or(1.);
    let mut cosines = [0.; 2];
    let mut position = None;
    let mut direction = [0.; 3];
    let mut image = None;
    // Over the luminance and pi, as for area lights.
    let mut power = 0.;
    match kind {
        POINT | SPOT => {
            let origin = to_world(from);
            position = Some(std::array::from_fn(|i| origin[i] + matrix[4 * i + 3]));
            power = 4.;
            if kind == SPOT {
                let angle = number("coneangle").unwrap_or(30.);
                let delta = number("conedeltaangle").or_else(|| number("conedelta"));
                cosines = [angle, angle - delta.unwrap_or(5.)].map(|v| v.to_radians().cos());
                power = 2. * ((1. - cosines[1]) + (cosines[1] - cosines[0]) / 2.);
                let Some(frame) = frame(std::array::from_fn(|i| to[i] - from[i])) else {
                    notes.push("a \"spot\" light is left out: it points nowhere".into());
                    return None;
                };
                rows = frame.map(|axis| {
                    std::array::from_fn(|i| (0..3).map(|row| axis[row] * rows[row][i]).sum())
                });
            }
            if let Some(watts) = positive("power") {
                factor *= watts / (PI * power);
            }
        }
        DISTANT => {
            let towards = to_world(std::array::from_fn(|i| from[i] - to[i]));
            let Some(unit) = unit(towards) else {
                notes.push("a \"distant\" light is left out: it points nowhere".into());
                return None;
            };
            direction = unit;
            factor *= positive("illuminance").unwrap_or(1.);
        }
        _ => {
            if find("portal").is_some() {
                notes.push("the portal of an \"infinite\" light is not traced yet".into());
            }
            factor *= positive("illuminance").map_or(1., |v| v / PI);
            if kind == SKY_IMAGE {
                let read = sky(notes)?;
                factor *= read.factor;
                image = Some(read);
            }
        }
    }
    let name = if matches!(kind, POINT | SPOT) {
        "I"
    } else {
        "L"
    };
    // An image replaces it.
    let spectrum = find(name).filter(|_| kind != SKY_IMAGE);
    let radiance = curves.illuminant(spectrum).unwrap_or_else(|reason| {
        let kind = &record.implementation;
        notes.push(format!("the \"{kind}\" light is shown as white: {reason}"));
        Curves::white()
    });
    let radiance = radiance.scaled(factor);
    let brightness = curves.luminance(&radiance);
    if !(brightness > 0. && brightness.is_finite()) {
        return None;
    }
    let pick = match kind {
        POINT | SPOT => Pick::Weight(power * brightness),
        // A stretched sky has another density than its table says.
        SKY_IMAGE if !keeps_angles(axes) => Pick::Never,
        EVEN_SKY => Pick::Never,
        _ => Pick::LikeAllOthers,
    };
    // Only the direction matters, so keep the rows within f32.
    let largest = rows.as_flattened().iter().fold(0f64, |m, v| m.max(v.abs()));
    let gpu = GpuLight {
        light_from_world: rows.map(|[x, y, z]| [x, y, z, 0.].map(|v: f64| (v / largest) as f32)),
        position: direction.map(|v| v as f32),
        kind,
        radiance,
        cosines: cosines.map(|v| v as f32),
        image: 0,
        choice: 0.,
        cells: image.as_ref().map_or([0; 2], |sky| sky.cells),
        first_cell: image.as_ref().map_or(0, |sky| sky.first_cell),
        pad: 0,
    };
    let light = Light {
        gpu,
        position,
        pick,
    };
    Some((light, image.map(|sky| sky.image)))
}

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = dot(v, v).sqrt();
    (length > 0. && length.is_finite()).then(|| v.map(|v| v / length))
}

/// Unit axes, the last one along `z`.
fn frame(z: [f64; 3]) -> Option<[[f64; 3]; 3]> {
    let z = unit(z)?;
    let other = if z[0].abs() < 0.5 {
        [1., 0., 0.]
    } else {
        [0., 1., 0.]
    };
    let x = unit(cross(other, z))?;
    Some([x, cross(z, x), z])
}

/// The rows of the inverse of the matrix with these columns.
fn inverse([x, y, z]: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let determinant = dot(x, cross(y, z));
    let rows = [cross(y, z), cross(z, x), cross(x, y)].map(|row| row.map(|v| v / determinant));
    rows.as_flattened()
        .iter()
        .all(|v| v.is_finite())
        .then_some(rows)
}

fn keeps_angles([x, y, z]: [[f64; 3]; 3]) -> bool {
    let size = dot(x, x);
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-4 * size;
    near(dot(y, y), size)
        && near(dot(z, z), size)
        && [dot(x, y), dot(y, z), dot(z, x)]
            .iter()
            .all(|v| near(*v, 0.))
}

/// Fill in what depends on all lights together.
pub(crate) fn finish(scene: &mut PreparedScene, mut weights: Vec<f64>, limit: u64) {
    let mut others = Vec::new();
    for (index, light) in scene.lights.iter().enumerate() {
        if let Pick::Weight(weight) = light.pick {
            others.push((index, weight));
        }
    }
    let all: f64 = weights.iter().chain(others.iter().map(|(_, w)| w)).sum();
    for (index, light) in scene.lights.iter().enumerate() {
        if matches!(light.pick, Pick::LikeAllOthers) {
            others.push((index, if all > 0. { all } else { 1. }));
        }
    }
    let room = limit.saturating_sub(weights.len() as u64);
    if others.len() as u64 > room {
        others.truncate(room as usize);
        scene.notes.push(TraceNote {
            pick_id: None,
            message: "a light exceeds the GPU limit and is left out".into(),
        });
    }
    let total: f64 = weights.iter().chain(others.iter().map(|(_, w)| w)).sum();
    for (index, weight) in others {
        scene.lights[index].gpu.choice = (weight / total) as f32;
        weights.push(weight);
        scene.light_triangles.push(LightTriangle {
            draw: OTHER,
            primitive: index as u32,
            threshold: 0.,
            alias: 0,
        });
    }
    let table = alias_table(&weights);
    scene.light_triangles.truncate(table.len());
    for (triangle, (threshold, alias)) in scene.light_triangles.iter_mut().zip(table) {
        (triangle.threshold, triangle.alias) = (threshold, alias);
    }
    for emission in scene.draws.iter_mut().filter_map(|d| d.emission.as_mut()) {
        emission.area_pdf = if total > 0. {
            (f64::from(emission.area_pdf) / total) as f32
        } else {
            0.
        };
    }
}

pub(crate) fn is_quadric(kind: &str) -> bool {
    matches!(
        kind,
        "sphere" | "cylinder" | "disk" | "cone" | "paraboloid" | "hyperboloid"
    )
}

pub(crate) fn is_true(parameter: &PreviewParameter) -> bool {
    parameter.floats.first().is_some_and(|v| *v != 0.)
        || parameter.texts.first().is_some_and(|v| v == "true")
}

fn triangle_area(scene: &PreparedScene, mesh: usize, transform: &[f64; 16], primitive: u32) -> f64 {
    let mesh = scene.meshes[mesh];
    let first = (mesh.first_index + 3 * primitive) as usize;
    let [a, b, c] = std::array::from_fn(|corner| {
        let vertex = mesh.first_vertex + scene.indices[first + corner];
        scene.vertices[vertex as usize].position.map(f64::from)
    });
    let [x, y, z] = columns(transform);
    let edge = |to: [f64; 3]| -> [f64; 3] {
        let d: [f64; 3] = std::array::from_fn(|i| to[i] - a[i]);
        std::array::from_fn(|i| x[i] * d[0] + y[i] * d[1] + z[i] * d[2])
    };
    let normal = cross(edge(b), edge(c));
    dot(normal, normal).sqrt() / 2.
}

/// Vose's alias table, choosing in proportion to `weights`; empty when they
/// sum to 0.
pub(crate) fn alias_table(weights: &[f64]) -> Vec<(f32, u32)> {
    let total: f64 = weights.iter().sum();
    if total <= 0. {
        return Vec::new();
    }
    let mut share: Vec<_> = weights
        .iter()
        .map(|w| w * weights.len() as f64 / total)
        .collect();
    let mut table: Vec<_> = (0..weights.len() as u32).map(|i| (1f32, i)).collect();
    let (mut small, mut large): (Vec<_>, Vec<_>) = (0..weights.len()).partition(|i| share[*i] < 1.);
    while let (Some(low), Some(&high)) = (small.pop(), large.last()) {
        table[low] = (share[low] as f32, high as u32);
        share[high] -= 1. - share[low];
        if share[high] < 1. {
            small.push(high);
            large.pop();
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::tests::ROOM;
    use crate::scene::{Alpha, Capacity, Uses, prepare};

    const QUAD: &str = "Shape \"trianglemesh\" \"point3 P\" [-2 -2 0 2 -2 0 2 2 0 -2 2 0] \"integer indices\" [0 1 2 0 2 3]\n";

    fn prepared_with(world: &str, capacity: &Capacity) -> PreparedScene {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, format!("WorldBegin\n{world}\n")).unwrap();
        let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
        prepare(&scene.manifest, &scene.blobs, capacity).unwrap()
    }

    fn prepared(world: &str) -> PreparedScene {
        prepared_with(
            world,
            &Capacity {
                vertices: 100_000,
                indices: 100_000,
                triangles_per_mesh: 100_000,
                light_triangles: 100_000,
                ..ROOM
            },
        )
    }

    fn light(parameters: &str, shape: &str) -> String {
        format!("AttributeBegin\nAreaLightSource \"diffuse\" {parameters}\n{shape}\nAttributeEnd\n")
    }

    fn only(scene: &PreparedScene) -> Emission {
        assert_eq!(scene.draws.len(), 1);
        scene.draws[0].emission.unwrap()
    }

    /// Where the light shines, for a shape whose own normal is +Z.
    fn facing(scene: &PreparedScene) -> f32 {
        scene.draws[0].side * scene.draws[0].normal[2][2]
    }

    /// The probability of each entry that `alias_table` gives.
    fn probabilities(table: &[(f32, u32)]) -> Vec<f64> {
        let mut out = vec![0.; table.len()];
        for (index, (threshold, alias)) in table.iter().enumerate() {
            out[index] += f64::from(*threshold) / table.len() as f64;
            out[*alias as usize] += (1. - f64::from(*threshold)) / table.len() as f64;
        }
        out
    }

    #[test]
    fn the_alias_table_reproduces_the_weights() {
        let table = alias_table(&[1., 0., 3., 6.]);
        for (actual, expected) in probabilities(&table).iter().zip([0.1, 0., 0.3, 0.6]) {
            assert!((actual - expected).abs() < 1e-6, "{table:?}");
        }
    }

    #[test]
    fn no_light_makes_an_empty_table() {
        assert!(alias_table(&[]).is_empty());
        assert!(alias_table(&[0., 0.]).is_empty());
        let scene = prepared(&light("\"float scale\" 0", QUAD));
        assert!(scene.light_triangles.is_empty() && scene.draws[0].emission.is_none());
    }

    #[test]
    fn the_light_density_integrates_to_one() {
        for power in ["", "\"float power\" 3"] {
            let scene = prepared(&format!(
                "{}Scale 2 3 1\n{}",
                light("\"bool twosided\" true", QUAD),
                light(
                    &format!("\"rgb L\" [4 5 6] {power}"),
                    &format!("{QUAD}Shape \"sphere\"")
                ),
            ));
            let table: Vec<_> = scene
                .light_triangles
                .iter()
                .map(|t| (t.threshold, t.alias))
                .collect();
            let mut total = 0.;
            for (chosen, triangle) in probabilities(&table).iter().zip(&scene.light_triangles) {
                let draw = &scene.draws[triangle.draw as usize];
                let emission = draw.emission.unwrap();
                let area = triangle_area(
                    &scene,
                    draw.mesh,
                    &draw.world_from_object,
                    triangle.primitive,
                );
                let density = f64::from(emission.area_pdf);
                let density = if emission.per_triangle {
                    density / area
                } else {
                    density
                };
                assert!((chosen - density * area).abs() < 1e-6);
                total += density * area;
            }
            assert!((total - 1.).abs() < 1e-5, "{total}");
        }
    }

    #[test]
    fn power_divides_by_the_area_pbrt_uses_and_both_sides() {
        let patch = "Shape \"bilinearmesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0 1 1 0]";
        // pbrt takes a quadric's area before the transform, a patch's after.
        for (shape, area) in [("Shape \"disk\"", PI), (patch, 4.)] {
            let power = 2. * PI * area;
            let scene = prepared(&format!(
                "Scale 2 2 1\n{}",
                light(
                    &format!("\"float power\" {power} \"bool twosided\" true"),
                    shape
                )
            ));
            let emission = only(&scene);
            let luminance = scene.curves.luminance(&emission.radiance);
            assert!((luminance - 1.).abs() < 5e-3, "{shape}: {luminance}");
            assert!(emission.two_sided && !emission.per_triangle);
            assert!(scene.notes.is_empty(), "{:?}", scene.notes);
        }
    }

    #[test]
    fn a_triangle_mesh_gives_each_triangle_the_power() {
        let scene = prepared(&light(&format!("\"float power\" {}", 4. * PI), QUAD));
        let emission = only(&scene);
        let luminance = scene.curves.luminance(&emission.radiance) / 8.;
        assert!((luminance - 0.5).abs() < 1e-4, "{luminance}");
        assert!(emission.per_triangle && scene.notes.is_empty());
    }

    #[test]
    fn power_shared_in_an_unknown_way_is_noted() {
        let patch = "\"point3 P\" [0 0 0 1 0 0 0 1 0 1 1 0";
        let one = format!("Shape \"bilinearmesh\" {patch}]");
        let bent = one.replace("1 1 0]", "1 1 1]");
        let two = format!(
            "Shape \"bilinearmesh\" {patch} 2 0 0 2 1 0] \"integer indices\" [0 1 2 3 1 4 3 5]"
        );
        for single in [&one, &bent] {
            let scene = prepared(&light("\"float power\" 1", single));
            assert!(scene.notes.is_empty(), "{:?}", scene.notes);
        }
        assert_eq!(prepared(&light("\"float power\" 1", &two)).notes.len(), 1);
        assert!(prepared(&light("", &two)).notes.is_empty());
    }

    #[test]
    fn a_mirrored_light_shines_where_pbrt_says() {
        let disk = "Shape \"disk\"";
        let subdivided = QUAD.replace("trianglemesh", "loopsubdiv");
        let subdivided = subdivided.as_str();
        // pbrt keeps a mesh's side under a mirror, but swaps a quadric's. The
        // normals it gives a subdivided surface point to the back.
        for (transform, shape, expected) in [
            ("", QUAD, 1.),
            ("Scale -1 1 1", QUAD, 1.),
            ("Scale 1 1 -1", QUAD, -1.),
            ("ReverseOrientation", QUAD, -1.),
            ("Scale -1 1 1\nReverseOrientation", QUAD, -1.),
            ("", disk, 1.),
            ("Scale -1 1 1", disk, -1.),
            ("Scale 1 1 -1", disk, 1.),
            ("ReverseOrientation", disk, -1.),
            ("", subdivided, -1.),
            ("Scale -1 1 1", subdivided, -1.),
            ("ReverseOrientation", subdivided, 1.),
        ] {
            let scene = prepared(&format!("{transform}\n{}", light("", shape)));
            assert_eq!(facing(&scene), expected, "{transform} {shape}");
            // Glass needs it too.
            let unlit = prepared(&format!("{transform}\n{shape}"));
            assert_eq!(facing(&unlit), expected, "{transform} {shape}");
        }
    }

    #[test]
    fn an_interface_emitter_still_lights() {
        let scene = prepared(&format!("Material \"interface\"\n{}", light("", QUAD)));
        assert!(scene.draws[0].interface);
        only(&scene);
        assert_eq!(scene.light_triangles.len(), 2);
    }

    #[test]
    fn other_lights_are_noted_once() {
        let scene = prepared(
            "LightSource \"projection\"\nLightSource \"projection\"\nLightSource \"goniometric\"\n",
        );
        let messages: Vec<_> = scene
            .notes
            .iter()
            .map(|note| note.message.as_str())
            .collect();
        assert_eq!(
            messages,
            [
                "\"projection\" lights are not traced yet",
                "\"goniometric\" lights are not traced yet"
            ]
        );
    }

    #[test]
    fn unsupported_emission_is_noted_and_uniform() {
        let plain = only(&prepared(&light("", QUAD))).radiance;
        for parameters in [
            "\"string filename\" \"a.png\"",
            "\"spectrum L\" \"no-such-curve\"",
        ] {
            let scene = prepared(&light(parameters, QUAD));
            assert_eq!(scene.notes.len(), 1, "{parameters}");
            assert_eq!(only(&scene).radiance, plain, "{parameters}");
        }
    }

    #[test]
    fn declared_normals_are_noted_once_and_on_every_one_sided_light() {
        const N: &str = "\"normal N\" [0 0 1 0 0 1 0 0 1 0 0 1]";
        let patch = "Shape \"bilinearmesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0 1 1 0]";
        for plain in [QUAD.trim_end(), patch] {
            let normals = format!("{plain} {N}\n");
            let scene = prepared(&format!("{normals}{normals}{plain}\nShape \"sphere\""));
            assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
            assert!(prepared(plain).notes.is_empty());

            let scene = prepared(&light("", &normals));
            assert_eq!(scene.notes.len(), 2, "{:?}", scene.notes);
            assert_eq!(scene.notes[0].pick_id, Some(scene.draws[0].pick_id));
            assert!(scene.notes[0].message.contains("side"));
            let scene = prepared(&light("\"bool twosided\" true", &normals));
            assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
            assert!(prepared(&light("", plain)).notes.is_empty());
        }
    }

    #[test]
    fn a_materials_bumps_are_noted_once() {
        for (bumps, what) in [
            ("\"string normalmap\" \"n.png\"", "normal map"),
            ("\"texture displacement\" \"bumps\"", "bumps"),
        ] {
            let texture = "Texture \"bumps\" \"float\" \"constant\" \"float value\" 1\n";
            let scene = prepared(&format!(
                "{texture}Material \"diffuse\" {bumps}\n{QUAD}{QUAD}"
            ));
            assert_eq!(scene.notes.len(), 1, "{bumps}: {:?}", scene.notes);
            assert!(scene.notes[0].message.contains(what));
        }
        let plain = format!("Material \"diffuse\" \"string normalmap\" \"\"\n{QUAD}");
        assert!(prepared(&plain).notes.is_empty());
    }

    #[test]
    fn lights_left_out_do_not_change_the_odds_of_the_others() {
        let capacity = Capacity {
            light_triangles: 1,
            ..ROOM
        };
        let scene = prepared_with(&"LightSource \"point\"\n".repeat(2), &capacity);
        assert_eq!(scene.light_triangles.len(), 1);
        assert_eq!(scene.lights[0].gpu.choice, 1.);
        assert_eq!(scene.lights[1].gpu.choice, 0.);
        assert_eq!(scene.notes.len(), 1);
    }

    #[test]
    fn lights_over_the_gpu_limit_are_left_out_with_a_note() {
        let two = format!("{}{}", light("", QUAD), light("", QUAD));
        let scene = prepared_with(
            &two,
            &Capacity {
                light_triangles: 3,
                ..ROOM
            },
        );
        assert_eq!((scene.draws.len(), scene.light_triangles.len()), (2, 2));
        assert!(scene.draws[1].emission.is_none());
        assert_eq!(scene.notes[0].pick_id, Some(scene.draws[1].pick_id));
    }

    #[test]
    fn a_hidden_light_is_kept() {
        let texture = "Texture \"z\" \"float\" \"scale\" \"float tex\" 0 \"float scale\" 3\n";
        let quad = QUAD.trim_end();
        for (alpha, expected) in [
            ("\"float alpha\" 0", Alpha::Hidden),
            ("\"float alpha\" -1", Alpha::Hidden),
            ("\"texture alpha\" \"z\"", Alpha::Hidden),
            ("\"float alpha\" 1", Alpha::Opaque),
            ("\"float alpha\" 2", Alpha::Opaque),
        ] {
            let scene = prepared(&format!(
                "{texture}{}",
                light("", &format!("{quad} {alpha}\n"))
            ));
            assert_eq!(scene.draws[0].alpha, expected, "{alpha}");
            assert_eq!(scene.uses(), Uses::default(), "{alpha}");
            assert_eq!(scene.light_triangles.len(), 2, "{alpha}");
            assert!(scene.notes.is_empty(), "{:?}", scene.notes);
        }
    }

    #[test]
    fn light_parameters_are_read_like_pbrt() {
        let white = f64::from(Curves::white().scale);
        for (light, strength) in [
            ("\"point\"", 1.),
            ("\"point\" \"float scale\" 3", 3.),
            (
                "\"point\" \"float scale\" 3 \"float power\" 5",
                15. / (4. * PI),
            ),
            // Cones of 60 and 90 degrees.
            (
                "\"spot\" \"float coneangle\" 90 \"float conedelta\" 1 \
                 \"float conedeltaangle\" 30 \"float power\" 6",
                6. / (2. * PI * 0.75),
            ),
            ("\"distant\" \"float illuminance\" 7", 7.),
            ("\"infinite\" \"float illuminance\" 7", 7. / PI),
        ] {
            let scene = prepared(&format!("LightSource {light}\n"));
            assert!(scene.notes.is_empty(), "{:?}", scene.notes);
            let actual = f64::from(scene.lights[0].gpu.radiance.scale) / white;
            assert!((actual / strength - 1.).abs() < 1e-5, "{light}: {actual}");
        }
    }

    #[test]
    fn picks_follow_the_brightness() {
        let distant = "LightSource \"distant\"\n";
        let point = "LightSource \"point\" \"float scale\" 2\n";
        let area = light("", QUAD);
        let scene = prepared(&format!(
            "{distant}{point}{distant}LightSource \"infinite\"\n{area}"
        ));
        let choices: Vec<_> = scene.lights.iter().map(|l| l.gpu.choice).collect();
        // 16 for the quad and 8 for the point share the last third; the even
        // sky is first and never picked.
        for (actual, expected) in choices.iter().zip([0., 1. / 3., 1. / 9., 1. / 3.]) {
            assert!((actual - expected).abs() < 1e-5, "{choices:?}");
        }
        assert_eq!((scene.skies, scene.light_triangles.len()), (1, 5));
        assert!((only(&scene).area_pdf - 1. / 72.).abs() < 1e-6);
        assert!(scene.uses().lights);
        assert_eq!(prepared(distant).lights[0].gpu.choice, 1.);
    }

    #[test]
    fn lights_without_strength_are_left_out() {
        for (world, notes) in [
            ("LightSource \"point\" \"float scale\" 0\n", 0),
            ("LightSource \"point\" \"float scale\" -1\n", 0),
            ("LightSource \"infinite\" \"rgb L\" [0 0 0]\n", 0),
            ("Scale 0 0 0\nLightSource \"point\"\n", 0),
            ("Scale 1 0 1\nLightSource \"point\"\n", 1),
            ("LightSource \"spot\" \"point3 to\" [0 0 0]\n", 1),
            ("LightSource \"projection\"\n", 1),
            (
                "LightSource \"infinite\" \"string filename\" \"gone.exr\"\n",
                1,
            ),
        ] {
            let scene = prepared(world);
            assert!(scene.lights.is_empty(), "{world}");
            assert_eq!(scene.notes.len(), notes, "{world}: {:?}", scene.notes);
        }
    }

    #[test]
    fn a_faint_shape_uses_alpha() {
        let scene = prepared(&format!("{} \"float alpha\" .5\n", QUAD.trim_end()));
        let expected = Uses {
            alpha: true,
            ..Uses::default()
        };
        assert_eq!(scene.uses(), expected);
    }

    #[test]
    fn an_unreadable_alpha_is_opaque_and_noted_once() {
        let shape = format!("{} \"texture alpha\" \"missing\"\n", QUAD.trim_end());
        let scene = prepared(&shape.repeat(2));
        assert!(scene.draws.iter().all(|d| d.alpha == Alpha::Opaque));
        let [note] = &scene.notes[..] else {
            panic!("{:?}", scene.notes)
        };
        assert!(note.message.contains("alpha") && note.message.contains("missing"));
    }
}
