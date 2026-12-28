// Adds one path per pixel to the accumulated image, in the order pbrt's
// volpath works: emission, light sampling, BSDF sampling, russian roulette.

struct Params {
    view: View,
    sample: u32,
    max_depth: u32,
    lights: u32,
    filter_kind: u32,
    filter_radius: vec2<f32>,
    // Intervals of each axis in `filter_cdf`.
    filter_steps: vec2<u32>,
    imaging_ratio: f32,
    max_component: f32,
    pad0: u32,
    pad1: u32,
}
struct LightTriangle {
    draw: u32,
    primitive: u32,
    threshold: f32,
    alias_index: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
// Three rows of world from object per draw, relative to the eye.
@group(0) @binding(5) var<storage, read> placements: array<array<vec4<f32>, 3>>;
@group(0) @binding(6) var<storage, read> light_triangles: array<LightTriangle>;
@group(0) @binding(7) var<storage, read> curves: array<array<f32, CURVE_SAMPLES>>;
@group(0) @binding(8) var<storage, read> filter_cdf: array<f32>;
// Sensor RGB, and the number of samples in w.
@group(0) @binding(9) var<storage, read_write> image: array<vec4<f32>>;

const CURVE_SAMPLES = 471;
const PI = 3.14159265358979;
const MASK_SURFACE = 1u;
// Surfaces, and interface shapes that shine.
const MASK_PATH = 5u;
const FLAG_EMISSIVE = 1u;
const FLAG_TWO_SIDED = 2u;
const FLAG_PER_TRIANGLE = 4u;
const FLAG_INTERFACE = 8u;
const FILTER_TRIANGLE = 1u;
const FILTER_GAUSSIAN = 2u;
const HALF_ULP = 5.9604645e-8;

var<private> counter: u32;
var<private> pixel: vec2<u32>;

// Jarzynski and Olano, "Hash Functions for GPU Rendering": four numbers in
// [0, 1) that differ for every pixel, sample and call.
fn random() -> vec4<f32> {
    var v = vec4(pixel, params.sample, counter) * 1664525u + 1013904223u;
    counter += 1u;
    v.x += v.y * v.w;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v.w += v.y * v.z;
    v ^= v >> vec4(16u);
    v.x += v.y * v.w;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v.w += v.y * v.z;
    return vec4<f32>(v >> vec4(8u)) / 16777216.0;
}

fn largest(v: vec3<f32>) -> f32 {
    return max(v.x, max(v.y, v.z));
}

fn curve(index: u32, wavelengths: vec4<f32>) -> vec4<f32> {
    let i = clamp(vec4<i32>(round(wavelengths)) - 360, vec4(0), vec4(CURVE_SAMPLES - 1));
    return vec4(curves[index][i.x], curves[index][i.y], curves[index][i.z], curves[index][i.w]);
}

fn evaluate(spectrum: Spectrum, wavelengths: vec4<f32>) -> vec4<f32> {
    let c = spectrum.coefficients;
    let x = (c.x * wavelengths + c.y) * wavelengths + c.z;
    let sigmoid = 0.5 + x / (2.0 * sqrt(1.0 + x * x));
    return spectrum.scale * sigmoid * curve(spectrum.curve, wavelengths);
}

struct Surface {
    // Relative to the eye.
    position: vec3<f32>,
    // How far off `position` can be along each axis.
    error: vec3<f32>,
    // On the side of the mesh's normals, like pbrt's.
    geometric: vec3<f32>,
    shading: vec3<f32>,
    area: f32,
}

fn surface(draw: u32, primitive: u32, weights: vec3<f32>) -> Surface {
    let v = corners(draw, primitive);
    let a = unpack(v[0].position);
    let b = unpack(v[1].position);
    let c = unpack(v[2].position);
    let rows = placements[draw];
    let linear = transpose(mat3x3(rows[0].xyz, rows[1].xyz, rows[2].xyz));
    let absolute = transpose(mat3x3(abs(rows[0].xyz), abs(rows[1].xyz), abs(rows[2].xyz)));
    let offset = vec3(rows[0].w, rows[1].w, rows[2].w);
    let object = weights.x * a + weights.y * b + weights.z * c;
    let extent = largest(max(abs(a), max(abs(b), abs(c))));
    var out: Surface;
    out.position = linear * object + offset;
    // The rounding of the point itself, and of the ray the GPU takes into
    // object space to find it: that ray misses by the largest coordinate's
    // rounding along every axis, also across a flat triangle.
    out.error = 6.0 * HALF_ULP * (absolute * abs(object) + abs(offset))
        + 8.0 * HALF_ULP * (absolute * vec3(extent));
    out.area = 0.5 * length(cross(linear * (b - a), linear * (c - a)));
    out.geometric = flat_normal(draw, v);
    out.shading = smooth_normal(draw, v, weights);
    if any(out.shading != vec3(0.0)) {
        if dot(out.geometric, out.shading) < 0.0 { out.geometric = -out.geometric; }
    } else {
        out.shading = out.geometric;
    }
    return out;
}

// A ray origin clear of the surface, on the side `direction` leaves to.
fn leave(s: Surface, direction: vec3<f32>) -> vec3<f32> {
    let offset = dot(abs(s.geometric), s.error) * s.geometric;
    return s.position + select(offset, -offset, dot(s.geometric, direction) < 0.0);
}

fn nearest(origin: vec3<f32>, direction: vec3<f32>) -> RayIntersection {
    var query: ray_query;
    rayQueryInitialize(&query, scene, RayDesc(RAY_FLAG_FORCE_OPAQUE, MASK_PATH, 0.0, 1e30, origin, direction));
    while rayQueryProceed(&query) {}
    return rayQueryGetCommittedIntersection(&query);
}

fn blocked(origin: vec3<f32>, target_point: vec3<f32>) -> bool {
    var query: ray_query;
    let flags = RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_TERMINATE_ON_FIRST_HIT;
    rayQueryInitialize(&query, scene, RayDesc(flags, MASK_SURFACE, 0.0, 0.9999, origin, target_point - origin));
    while rayQueryProceed(&query) {}
    return rayQueryGetCommittedIntersection(&query).kind != RAY_QUERY_INTERSECTION_NONE;
}

// What a point of a light sends towards `direction`, and the density over
// area with which light sampling picks it (in w of the second vector).
struct Emitted {
    radiance: vec4<f32>,
    area_pdf: f32,
}

fn emitted(draw: u32, s: Surface, direction: vec3<f32>, wavelengths: vec4<f32>) -> Emitted {
    let flags = draws[draw].flags;
    let front = dot(s.geometric, direction) * draws[draw].side > 0.0;
    if (flags & FLAG_EMISSIVE) == 0u || !(front || (flags & FLAG_TWO_SIDED) != 0u) {
        return Emitted(vec4(0.0), 0.0);
    }
    var share = 1.0;
    if (flags & FLAG_PER_TRIANGLE) != 0u {
        if s.area <= 0.0 { return Emitted(vec4(0.0), 0.0); }
        share = 1.0 / s.area;
    }
    return Emitted(share * evaluate(draws[draw].radiance, wavelengths), share * draws[draw].area_pdf);
}

// The power heuristic's weight for a sample of density `a`, given `b / a`.
fn power_heuristic(ratio: f32) -> f32 {
    return 1.0 / (1.0 + ratio * ratio);
}

// Light arriving at `s` from one sampled point, times f and the cosine.
fn sample_light(s: Surface, normal: vec3<f32>, reflectance: vec4<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    if params.lights == 0u { return vec4(0.0); }
    let u = random();
    let at = min(u32(u.x * f32(params.lights)), params.lights - 1u);
    var light = light_triangles[at];
    if u.y >= light.threshold { light = light_triangles[light.alias_index]; }
    let root = sqrt(u.z);
    let point = surface(light.draw, light.primitive, vec3(1.0 - root, root * (1.0 - u.w), root * u.w));
    let to_light = point.position - s.position;
    let distance2 = dot(to_light, to_light);
    if !(distance2 > 0.0) { return vec4(0.0); }
    let direction = to_light / sqrt(distance2);
    // `normal` is on the side the path came from.
    let cosine = dot(normal, direction);
    let light_cosine = abs(dot(point.geometric, direction));
    if !(cosine > 0.0) || !(light_cosine > 0.0) { return vec4(0.0); }
    let light_out = emitted(light.draw, point, -direction, wavelengths);
    let light_pdf = light_out.area_pdf * distance2 / light_cosine;
    if !(light_pdf > 0.0) || all(light_out.radiance == vec4(0.0)) { return vec4(0.0); }
    if blocked(leave(s, direction), leave(point, -direction)) { return vec4(0.0); }
    let bsdf_pdf = cosine / PI;
    return reflectance / PI * cosine * light_out.radiance / light_pdf
        * power_heuristic(bsdf_pdf / light_pdf);
}

fn cosine_direction(normal: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    // Duff et al., "Building an Orthonormal Basis, Revisited".
    let sign = select(-1.0, 1.0, normal.z >= 0.0);
    let a = -1.0 / (sign + normal.z);
    let b = normal.x * normal.y * a;
    let x = vec3(1.0 + sign * normal.x * normal.x * a, sign * b, -sign * normal.x);
    let y = vec3(b, sign + normal.y * normal.y * a, -normal.y);
    let radius = sqrt(u.x);
    let angle = 2.0 * PI * u.y;
    return normalize(radius * cos(angle) * x + radius * sin(angle) * y + sqrt(1.0 - u.x) * normal);
}

fn trace(first_direction: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    var light = vec4(0.0);
    var beta = vec4(1.0);
    var depth = 0u;
    var bsdf_pdf = 0.0;
    // The last point the path scattered at; the eye is the origin.
    var from_point = vec3(0.0);
    var origin = vec3(0.0);
    var direction = first_direction;
    // Only interface shapes that shine go around without adding to the depth.
    for (var passed = 0u; passed < 1024u;) {
        let hit = nearest(origin, direction);
        if hit.kind == RAY_QUERY_INTERSECTION_NONE { break; }
        let draw = hit.instance_custom_data;
        let s = surface(draw, hit.primitive_index, barycentric_weights(hit.barycentrics));
        let glow = emitted(draw, s, -direction, wavelengths);
        if any(glow.radiance != vec4(0.0)) {
            var weight = 1.0;
            if depth > 0u {
                let travelled = s.position - from_point;
                let light_pdf = glow.area_pdf * dot(travelled, travelled) / abs(dot(s.geometric, direction));
                weight = power_heuristic(light_pdf / bsdf_pdf);
            }
            light += beta * glow.radiance * weight;
        }
        if (draws[draw].flags & FLAG_INTERFACE) != 0u {
            origin = leave(s, direction);
            passed += 1u;
            continue;
        }
        if depth >= params.max_depth { break; }
        depth += 1u;
        let reflectance = evaluate(draws[draw].reflectance, wavelengths);
        // pbrt's diffuse reflects to the side of the shading normal it was
        // seen from.
        let normal = select(s.shading, -s.shading, dot(s.shading, direction) > 0.0);
        light += beta * sample_light(s, normal, reflectance, wavelengths);
        let u = random();
        direction = cosine_direction(normal, u.xy);
        bsdf_pdf = max(dot(normal, direction), 0.0) / PI;
        beta *= reflectance;
        from_point = s.position;
        origin = leave(s, direction);
        let most = max(max(beta.x, beta.y), max(beta.z, beta.w));
        if !(most > 0.0) || !(bsdf_pdf > 0.0) { break; }
        if depth > 1u && most < 1.0 {
            if u.z >= most { break; }
            beta /= most;
        }
    }
    return light;
}

fn tent(u: f32, radius: f32) -> f32 {
    if u < 0.5 { return radius * (sqrt(2.0 * u) - 1.0); }
    return radius * (1.0 - sqrt(2.0 * (1.0 - u)));
}

fn gaussian(u: f32, radius: f32, first: u32, steps: u32) -> f32 {
    // The last interval that starts at or below u.
    var low = 0u;
    var high = steps;
    while high - low > 1u {
        let middle = (low + high) / 2u;
        if filter_cdf[first + middle] <= u { low = middle; } else { high = middle; }
    }
    let start = filter_cdf[first + low];
    let width = filter_cdf[first + low + 1u] - start;
    let inside = select(0.5, clamp((u - start) / width, 0.0, 1.0), width > 0.0);
    return radius * (2.0 * (f32(low) + inside) / f32(steps) - 1.0);
}

fn filter_offset(u: vec2<f32>) -> vec2<f32> {
    let radius = params.filter_radius;
    let steps = params.filter_steps;
    if params.filter_kind == FILTER_TRIANGLE {
        return vec2(tent(u.x, radius.x), tent(u.y, radius.y));
    }
    if params.filter_kind == FILTER_GAUSSIAN {
        return vec2(
            gaussian(u.x, radius.x, 0u, steps.x),
            gaussian(u.y, radius.y, steps.x + 1u, steps.y),
        );
    }
    return radius * (2.0 * u - 1.0);
}

// Comparisons with NaN may be optimised away; its bits are not.
fn finite(v: vec3<f32>) -> bool {
    return all((bitcast<vec3<u32>>(v) & vec3(0x7f800000u)) != vec3(0x7f800000u));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = params.view.size;
    if any(id.xy >= size) { return; }
    pixel = id.xy;
    let u = random();
    let at = (vec2<f32>(id.xy) + 0.5 + filter_offset(u.xy)) / vec2<f32>(size) * 2.0 - 1.0;
    let direction = normalize(params.view.forward.xyz + at.x * params.view.right.xyz - at.y * params.view.up.xyz);

    // pbrt's SampledWavelengths::SampleVisible.
    let spread = fract(vec4(u.z) + vec4(0.0, 0.25, 0.5, 0.75));
    let wavelengths = 538.0 - 138.888889 * atanh(0.85691062 - 1.82750197 * spread);
    let falloff = cosh(0.0072 * (wavelengths - 538.0));
    let density = 0.0039398042 / (falloff * falloff);

    let light = trace(direction, wavelengths) / density;
    var color = 0.25 * params.imaging_ratio * vec3(
        dot(light, curve(2u, wavelengths)),
        dot(light, curve(3u, wavelengths)),
        dot(light, curve(4u, wavelengths)),
    );
    if !finite(color) { color = vec3(0.0); }
    let most = largest(color);
    if params.max_component > 0.0 && most > params.max_component {
        color *= params.max_component / most;
    }
    let index = id.y * size.x + id.x;
    let sum = vec4(color, 1.0);
    // The first sample also clears what an earlier view left.
    if params.sample == 0u { image[index] = sum; } else { image[index] += sum; }
}
