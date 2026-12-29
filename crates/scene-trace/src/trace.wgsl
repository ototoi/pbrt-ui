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
    flags: u32,
    pad0: u32,
}
struct LightTriangle {
    draw: u32,
    primitive: u32,
    threshold: f32,
    alias_index: u32,
}
struct Material {
    kind: u32,
    flags: u32,
    alpha: vec2<f32>,
    // A mix's materials, and how likely the second one is.
    children: vec2<u32>,
    amount: f32,
    pad0: u32,
    a: Spectrum,
    b: Spectrum,
    // Texture programs that replace `a`, each `alpha` and `amount`, or 0.
    reflectance: u32,
    roughness: array<u32, 2>,
    amount_program: u32,
    // One more than the image's index, or 0.
    normal_map: u32,
    pad1: u32,
    pad2: u32,
    pad3: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
// Three rows of world from object per draw, relative to the eye.
@group(0) @binding(5) var<storage, read> placements: array<array<vec4<f32>, 3>>;
@group(0) @binding(6) var<storage, read> light_triangles: array<LightTriangle>;
@group(0) @binding(7) var<storage, read> curves: array<array<f32, CURVE_SAMPLES>>;
@group(0) @binding(8) var<storage, read> filter_cdf: array<f32>;
// Sensor RGB, and the number of samples in w.
@group(0) @binding(9) var<storage, read_write> image: array<vec4<f32>>;
@group(0) @binding(10) var<storage, read> materials: array<Material>;

// `Uses` in scene.rs. Code for what a scene does not use slows it down even
// though it never runs.
override USES_ALPHA: bool;
override USES_TEXTURES: bool;

const CURVE_SAMPLES = 471;
const MASK_SURFACE = 1u;
// Surfaces, and interface shapes that shine.
const MASK_PATH = 5u;
const MASK_ALL = 7u;
const MASK_BLOCKING = 3u;
const FLAG_EMISSIVE = 1u;
const FLAG_TWO_SIDED = 2u;
const FLAG_PER_TRIANGLE = 4u;
const FLAG_INTERFACE = 8u;
const FLAG_HIDDEN = 32u;
const INTERFACES_BLOCK = 1u;
const REGULARIZE = 2u;
const KIND_MIX = 4u;
const DISPERSIVE = 1u;
const REFLECTANCE = 2u;
const REMAP = 4u;
const MAX_MIXES = 16u;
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
    return spectrum.scale * sigmoid(spectrum.coefficients, wavelengths) * curve(spectrum.curve, wavelengths);
}

// Of the path, for the texture programs.
var<private> path_wavelengths: vec4<f32>;

fn constant_color(op: u32) -> vec4<f32> {
    return evaluate(texture_ops[op].spectrum, path_wavelengths);
}

fn image_color(rgb: vec3<f32>, flags: u32) -> vec4<f32> {
    if (flags & UNBOUNDED) == 0u {
        return rgb_reflectance(min(rgb, vec3(1.0)), path_wavelengths);
    }
    let scale = 2.0 * largest(rgb);
    if scale == 0.0 { return vec4(0.0); }
    return scale * rgb_reflectance(rgb / scale, path_wavelengths);
}

struct Surface {
    // Relative to the eye.
    position: vec3<f32>,
    // How far off `position` can be along each axis.
    error: vec3<f32>,
    // On the front of the surface, like pbrt's.
    geometric: vec3<f32>,
    shading: vec3<f32>,
    uv: vec2<f32>,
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
    out.uv = texture_point(draw, v, weights);
    out.geometric = flat_normal(draw, v);
    out.shading = smooth_normal(draw, v, weights);
    if any(out.shading != vec3(0.0)) {
        if dot(out.geometric, out.shading) < 0.0 { out.geometric = -out.geometric; }
    } else {
        out.shading = out.geometric;
    }
    out.geometric *= draws[draw].side;
    out.shading *= draws[draw].side;
    return out;
}

// A ray origin clear of the surface, on the side `direction` leaves to.
fn leave(s: Surface, direction: vec3<f32>) -> vec3<f32> {
    let offset = dot(abs(s.geometric), s.error) * s.geometric;
    return s.position + select(offset, -offset, dot(s.geometric, direction) < 0.0);
}

fn opaque_flag() -> u32 {
    return select(RAY_FLAG_FORCE_OPAQUE, RAY_FLAG_NONE, USES_ALPHA);
}

fn nearest(origin: vec3<f32>, direction: vec3<f32>) -> RayIntersection {
    let mask = select(MASK_PATH, MASK_ALL, (params.flags & INTERFACES_BLOCK) != 0u);
    var query: ray_query;
    rayQueryInitialize(&query, scene, RayDesc(opaque_flag(), mask, 0.0, 1e30, origin, direction));
    while rayQueryProceed(&query) {
        if USES_ALPHA && random().x < candidate_alpha(rayQueryGetCandidateIntersection(&query)) {
            rayQueryConfirmIntersection(&query);
        }
    }
    return rayQueryGetCommittedIntersection(&query);
}

fn blocked(origin: vec3<f32>, target_point: vec3<f32>) -> bool {
    var query: ray_query;
    let mask = select(MASK_SURFACE, MASK_BLOCKING, (params.flags & INTERFACES_BLOCK) != 0u);
    let flags = opaque_flag() | RAY_FLAG_TERMINATE_ON_FIRST_HIT;
    rayQueryInitialize(&query, scene, RayDesc(flags, mask, 0.0, 0.9999, origin, target_point - origin));
    while rayQueryProceed(&query) {
        if USES_ALPHA && random().x < candidate_alpha(rayQueryGetCandidateIntersection(&query)) {
            rayQueryConfirmIntersection(&query);
        }
    }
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
    let front = dot(s.geometric, direction) > 0.0;
    if (flags & FLAG_EMISSIVE) == 0u || !(front || (flags & FLAG_TWO_SIDED) != 0u) {
        return Emitted(vec4(0.0), 0.0);
    }
    var share = 1.0;
    if (flags & FLAG_PER_TRIANGLE) != 0u {
        if s.area <= 0.0 { return Emitted(vec4(0.0), 0.0); }
        share = 1.0 / s.area;
    }
    var radiance = share * evaluate(draws[draw].radiance, wavelengths);
    // pbrt dims the light, but not the density.
    if USES_ALPHA { radiance *= alpha_at(draw, s.uv); }
    return Emitted(radiance, share * draws[draw].area_pdf);
}

// The power heuristic's weight for a sample of density `a`, given `b / a`.
fn power_heuristic(ratio: f32) -> f32 {
    return 1.0 / (1.0 + ratio * ratio);
}

// Light arriving at `s` from one sampled point, times f and the cosine.
fn sample_light(s: Surface, frame: mat3x3<f32>, bsdf: Bsdf, wo: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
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
    let light_cosine = abs(dot(point.geometric, direction));
    if !(light_cosine > 0.0) { return vec4(0.0); }
    let wi = direction * frame;
    let scattered = bsdf_evaluate(bsdf, wo, wi);
    if !(scattered.pdf > 0.0) { return vec4(0.0); }
    let light_out = emitted(light.draw, point, -direction, wavelengths);
    let light_pdf = light_out.area_pdf * distance2 / light_cosine;
    if !(light_pdf > 0.0) || all(light_out.radiance == vec4(0.0)) { return vec4(0.0); }
    if blocked(leave(s, direction), leave(point, -direction)) { return vec4(0.0); }
    let unweighted = scattered.f * abs(wi.z) * light_out.radiance / light_pdf;
    // No other ray can find a hidden light.
    if (draws[light.draw].flags & FLAG_HIDDEN) != 0u { return unweighted; }
    return unweighted * power_heuristic(scattered.pdf / light_pdf);
}

// Columns: tangent, bitangent and the shading normal.
fn shading_frame(draw: u32, primitive: u32, s: Surface, tangent_matters: bool) -> mat3x3<f32> {
    let n = s.shading;
    if tangent_matters {
        let v = corners(draw, primitive);
        let uv = texture_coordinates(draw, v);
        let d02 = uv[0] - uv[2];
        let d12 = uv[1] - uv[2];
        let determinant = d02.x * d12.y - d02.y * d12.x;
        if abs(determinant) >= 1e-9 {
            let p2 = unpack(v[2].position);
            let along = (d12.y * (unpack(v[0].position) - p2) - d02.y * (unpack(v[1].position) - p2))
                * sign(determinant);
            let rows = placements[draw];
            let u = vec3(dot(rows[0].xyz, along), dot(rows[1].xyz, along), dot(rows[2].xyz, along));
            let size = largest(abs(u));
            if size > 0.0 {
                let y = cross(n, u / size);
                if dot(y, y) > 1e-12 { return mat3x3(normalize(cross(y, n)), normalize(y), n); }
            }
        }
    }
    // Duff et al., "Building an Orthonormal Basis, Revisited".
    let sign = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sign + n.z);
    let b = n.x * n.y * a;
    let x = vec3(1.0 + sign * n.x * n.x * a, sign * b, -sign * n.x);
    let y = vec3(b, sign + n.y * n.y * a, -n.y);
    return mat3x3(x, y, n);
}

// `frame` turned to the normal map's normal at `uv`.
fn apply_normal_map(image: u32, uv: vec2<f32>, frame: mat3x3<f32>, geometric: vec3<f32>) -> mat3x3<f32> {
    let mapped = 2.0 * image_texel(image, vec2(uv.x, 1.0 - uv.y), 0u).xyz - 1.0;
    if dot(mapped, mapped) == 0.0 { return frame; }
    let n = normalize(frame * mapped);
    let tangent = frame[0] - dot(frame[0], n) * n;
    if dot(tangent, tangent) <= 1e-12 { return frame; }
    let x = normalize(tangent);
    let z = select(n, -n, dot(n, geometric) < 0.0);
    return mat3x3(x, cross(z, x), z);
}

// The material of `draw`, after choosing between those a mix consists of.
fn choose_material(draw: u32, uv: vec2<f32>) -> u32 {
    var index = draws[draw].material;
    for (var i = 0u; i < MAX_MIXES && materials[index].kind == KIND_MIX; i += 1u) {
        var amount = materials[index].amount;
        let program = materials[index].amount_program;
        if USES_TEXTURES && program != 0u { amount = texture_float(program, uv); }
        let second = random().x < amount;
        index = select(materials[index].children.x, materials[index].children.y, second);
    }
    return index;
}

fn scattering(index: u32, uv: vec2<f32>, wavelengths: vec4<f32>) -> Bsdf {
    let kind = materials[index].kind;
    let flags = materials[index].flags;
    var out = Bsdf(kind, 1.0, materials[index].alpha, vec4(0.0), vec4(0.0));
    for (var axis = 0; axis < 2; axis += 1) {
        let program = materials[index].roughness[axis];
        if USES_TEXTURES && program != 0u {
            let roughness = max(texture_float(program, uv), 0.0);
            out.alpha[axis] = select(roughness, sqrt(roughness), (flags & REMAP) != 0u);
        }
    }
    let reflectance = materials[index].reflectance;
    if USES_TEXTURES && reflectance != 0u {
        path_wavelengths = wavelengths;
        out.a = texture_value(reflectance, uv);
    } else {
        out.a = evaluate(materials[index].a, wavelengths);
    }
    if kind == KIND_DIFFUSE {
        out.a = clamp(out.a, vec4(0.0), vec4(1.0));
    } else if kind == KIND_DIELECTRIC || kind == KIND_THIN {
        out.eta = out.a.x;
    } else if kind == KIND_CONDUCTOR {
        if (flags & REFLECTANCE) != 0u {
            let r = clamp(out.a, vec4(0.0), vec4(0.9999));
            out.a = vec4(1.0);
            out.b = 2.0 * sqrt(r / (1.0 - r));
        } else {
            out.b = evaluate(materials[index].b, wavelengths);
        }
    }
    return out;
}

fn trace(first_direction: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    var light = vec4(0.0);
    var beta = vec4(1.0);
    var depth = 0u;
    var bsdf_pdf = 0.0;
    // Light sampling cannot find what the last bounce did: no weights.
    var specular = true;
    var met_rough = false;
    // Dispersion: only the first wavelength still follows this path.
    var one_wavelength = false;
    // What crossing into glass took from beta, for russian roulette.
    var eta_scale = 1.0;
    // The last point the path scattered at; the eye is the origin.
    var from_point = vec3(0.0);
    var origin = vec3(0.0);
    var direction = first_direction;
    // Only interface shapes go around without adding to the depth.
    for (var passed = 0u; passed < 1024u;) {
        let hit = nearest(origin, direction);
        if hit.kind == RAY_QUERY_INTERSECTION_NONE { break; }
        let draw = hit.instance_custom_data;
        let s = surface(draw, hit.primitive_index, barycentric_weights(hit.barycentrics));
        let glow = emitted(draw, s, -direction, wavelengths);
        if any(glow.radiance != vec4(0.0)) {
            var weight = 1.0;
            if !specular {
                let travelled = s.position - from_point;
                let light_pdf = glow.area_pdf * dot(travelled, travelled) / abs(dot(s.geometric, direction));
                weight = power_heuristic(light_pdf / bsdf_pdf);
            }
            light += beta * glow.radiance * weight;
        }
        if (draws[draw].flags & FLAG_INTERFACE) != 0u {
            // It hid what is behind from light sampling.
            if (params.flags & INTERFACES_BLOCK) != 0u { specular = true; }
            origin = leave(s, direction);
            passed += 1u;
            continue;
        }
        if depth >= params.max_depth { break; }
        depth += 1u;
        let material = choose_material(draw, s.uv);
        if (materials[material].flags & DISPERSIVE) != 0u { one_wavelength = true; }
        var bsdf = scattering(material, s.uv, wavelengths);
        if met_rough && (params.flags & REGULARIZE) != 0u {
            bsdf.alpha = select(bsdf.alpha, clamp(2.0 * bsdf.alpha, vec2(0.1), vec2(0.3)), bsdf.alpha < vec2(0.3));
        }
        let normal_map = materials[material].normal_map;
        let tangent_matters = (USES_TEXTURES && normal_map != 0u) || bsdf.alpha.x != bsdf.alpha.y;
        var frame = shading_frame(draw, hit.primitive_index, s, tangent_matters);
        if USES_TEXTURES && normal_map != 0u {
            frame = apply_normal_map(normal_map - 1u, s.uv, frame, s.geometric);
        }
        let wo = -direction * frame;
        if !bsdf_is_specular(bsdf) {
            light += beta * sample_light(s, frame, bsdf, wo, wavelengths);
        }
        let u = random();
        let bounce = bsdf_sample(bsdf, wo, u.xyz);
        if !(bounce.pdf > 0.0) { break; }
        beta *= bounce.f * abs(bounce.wi.z) / bounce.pdf;
        bsdf_pdf = bounce.pdf;
        specular = bounce.specular;
        met_rough |= !specular;
        // 1 for a reflection.
        eta_scale *= bounce.eta * bounce.eta;
        direction = normalize(frame * bounce.wi);
        from_point = s.position;
        origin = leave(s, direction);
        let most = max(max(beta.x, beta.y), max(beta.z, beta.w));
        if !(most > 0.0) { break; }
        let keep = most * eta_scale;
        if depth > 1u && keep < 1.0 {
            if u.w >= keep { break; }
            beta /= keep;
        }
    }
    if one_wavelength { return vec4(4.0 * light.x, 0.0, 0.0, 0.0); }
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
