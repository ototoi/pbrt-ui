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
    // Infinite lights.
    skies: u32,
    // Of the band of the image to trace now.
    first_row: u32,
    // Starts the random numbers of this pass.
    seed: u32,
    // For reuse.wgsl: how many samples the frame before may stand for at
    // most, or 0 when there is none; its view; and what to add to a position
    // to have it relative to its eye.
    history_cap: f32,
    pad0: u32,
    previous: View,
    eye_moved: vec4<f32>,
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
    // A mix's materials, and how likely the second one is, or a leaf's or
    // subsurface one's scale.
    children: vec2<u32>,
    amount: f32,
    pad0: u32,
    a: Spectrum,
    b: Spectrum,
    // Texture programs that replace `a`, each `alpha` and `amount` (or
    // `b` of a leaf or a subsurface one), or 0.
    reflectance: u32,
    roughness: array<u32, 2>,
    amount_program: u32,
    // One more than the image's index, or 0.
    normal_map: u32,
    // What it emits, or 0.
    emission: u32,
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
// For the denoiser, summed like `image`; both 0 where nothing is hit.
struct Features {
    albedo: vec4<f32>,
    normal: vec4<f32>,
}
@group(0) @binding(15) var<storage, read_write> features: array<Features>;

// `Uses` in scene.rs. Code for what a scene does not use slows it down even
// though it never runs.
override USES_ALPHA: bool;
override USES_TEXTURES: bool;
// Materials that shine, and normal maps that follow v.
override USES_GLTF: bool;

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
// It emits what its material does, which light sampling does not find.
const FLAG_GLOWS = 64u;
const FLAG_CURVE = 128u;
const INTERFACES_BLOCK = 1u;
const REGULARIZE = 2u;
const KEEPS_HIDDEN = 4u;
const KIND_MIX = 4u;
const DISPERSIVE = 1u;
const REFLECTANCE = 2u;
const REMAP = 4u;
const FOLLOWS_V = 8u;
const MAX_MIXES = 16u;
const FILTER_TRIANGLE = 1u;
const FILTER_GAUSSIAN = 2u;
const HALF_ULP = 5.9604645e-8;

var<private> counter: u32;
var<private> pixel: vec2<u32>;

// Jarzynski and Olano, "Hash Functions for GPU Rendering": four numbers in
// [0, 1) that differ for every pixel, sample and call.
fn random() -> vec4<f32> {
    var v = vec4(pixel, params.seed, counter) * 1664525u + 1013904223u;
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
// They give linear sRGB instead of a spectrum.
var<private> as_rgb = false;

fn constant_color(op: u32) -> vec4<f32> {
    if as_rgb { return texture_ops[op].color; }
    return evaluate(texture_ops[op].spectrum, path_wavelengths);
}

fn image_color(rgb: vec3<f32>, flags: u32) -> vec4<f32> {
    if as_rgb { return vec4(rgb, 0.0); }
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

fn blocked(origin: vec3<f32>, direction: vec3<f32>, reach: f32) -> bool {
    var query: ray_query;
    let mask = select(MASK_SURFACE, MASK_BLOCKING, (params.flags & INTERFACES_BLOCK) != 0u);
    let flags = opaque_flag() | RAY_FLAG_TERMINATE_ON_FIRST_HIT;
    rayQueryInitialize(&query, scene, RayDesc(flags, mask, 0.0, reach, origin, direction));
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

// Whether v grows towards `bitangent`. It does not where a texture is mirrored:
// pbrt still builds a right-handed frame there, glTF does not.
fn follows_v(draw: u32, primitive: u32, bitangent: vec3<f32>) -> bool {
    let v = corners(draw, primitive);
    let uv = texture_coordinates(draw, v);
    let d02 = uv[0] - uv[2];
    let d12 = uv[1] - uv[2];
    let p2 = unpack(v[2].position);
    let along = (d02.x * (unpack(v[1].position) - p2) - d12.x * (unpack(v[0].position) - p2))
        * sign(d02.x * d12.y - d02.y * d12.x);
    let rows = placements[draw];
    return dot(vec3(dot(rows[0].xyz, along), dot(rows[1].xyz, along), dot(rows[2].xyz, along)), bitangent) >= 0.0;
}

// Where across a hair the ray along `-wo` passes it, from -1 to 1, growing
// towards cross(wo, the hair's direction). pbrt-v4 does not look at which way v
// grows; pbrt-r4 does. The preview's round hairs become a cylinder again.
fn open_hair(draw: u32, primitive: u32, wo: vec3<f32>, s: ptr<function, Surface>) -> f32 {
    let v = corners(draw, primitive);
    let uv = texture_coordinates(draw, v);
    let d02 = uv[0] - uv[2];
    let d12 = uv[1] - uv[2];
    let p2 = unpack(v[2].position);
    let e02 = unpack(v[0].position) - p2;
    let e12 = unpack(v[1].position) - p2;
    let determinant = d02.x * d12.y - d02.y * d12.x;
    let rows = placements[draw];
    let linear = transpose(mat3x3(rows[0].xyz, rows[1].xyz, rows[2].xyz));
    let along = linear * ((d12.y * e02 - d02.y * e12) * sign(determinant));
    let around = linear * ((d02.x * e12 - d12.x * e02) * sign(determinant));
    let sideways = cross(wo, along);
    if !(dot(sideways, sideways) > 0.0) || !(dot(around, around) > 0.0) { return 0.0; }
    let lowest = min(uv[0].y, min(uv[1].y, uv[2].y));
    let share = max(uv[0].y, max(uv[1].y, uv[2].y)) - lowest;
    let per_v = length(around) / abs(determinant);
    let is_curve = (draws[draw].flags & FLAG_CURVE) != 0u;
    if !is_curve || share > 0.9 {
        // Rays start one width away from a curve, as in pbrt.
        if is_curve { (*s).error = vec3(per_v * share); }
        let h = 2.0 * (*s).uv.y - 1.0;
        return select(h, -h, dot(around, sideways) < 0.0);
    }
    // One of the flat sides around the hair: v goes all around it.
    let outside = (*s).geometric * select(1.0, -1.0, dot((*s).geometric, wo) < 0.0);
    let axis = normalize(along);
    let facet = normalize(outside - dot(outside, axis) * axis);
    let towards_v = normalize(around - dot(around, axis) * axis - dot(around, facet) * facet);
    let radius = 0.5 * per_v * share / sin(0.5 * TURN * share);
    // From the middle of the hair to the point.
    let offset = radius * cos(0.5 * TURN * share) * facet
        + per_v * ((*s).uv.y - lowest - 0.5 * share) * towards_v;
    let across = normalize(sideways);
    let h = clamp(dot(offset, across) / radius, -1.0, 1.0);
    // As pbrt has it: in the plane through the middle of the hair that faces
    // the ray; one width away from there is past the other side.
    let towards_eye = cross(axis, across);
    let n = h * across + hair_cosine(h) * towards_eye;
    (*s).position -= dot(offset, towards_eye) * towards_eye;
    (*s).error = vec3(2.0 * radius);
    (*s).geometric = n;
    (*s).shading = n;
    return h;
}

// `frame` turned to the normal map's normal at `uv`.
fn apply_normal_map(image: u32, uv: vec2<f32>, frame: mat3x3<f32>, geometric: vec3<f32>, flipped: bool) -> mat3x3<f32> {
    var mapped = 2.0 * image_texel(image, vec2(uv.x, 1.0 - uv.y), 0u).xyz - 1.0;
    if flipped { mapped.y = -mapped.y; }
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

fn regularized(alpha: vec2<f32>) -> vec2<f32> {
    return select(alpha, clamp(2.0 * alpha, vec2(0.1), vec2(0.3)), alpha < vec2(0.3));
}

fn alpha_of(index: u32, uv: vec2<f32>) -> vec2<f32> {
    var alpha = materials[index].alpha;
    for (var axis = 0; axis < 2; axis += 1) {
        let program = materials[index].roughness[axis];
        if USES_TEXTURES && program != 0u {
            let roughness = max(texture_float(program, uv), 0.0);
            alpha[axis] = select(roughness, sqrt(roughness), (materials[index].flags & REMAP) != 0u);
        }
    }
    return alpha;
}

// Its `a`, or the texture in its place.
fn color_of(index: u32, uv: vec2<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    let program = materials[index].reflectance;
    if !USES_TEXTURES || program == 0u { return evaluate(materials[index].a, wavelengths); }
    path_wavelengths = wavelengths;
    return texture_value(program, uv);
}

fn metal(index: u32, uv: vec2<f32>, wavelengths: vec4<f32>) -> Bsdf {
    var out = Bsdf(KIND_CONDUCTOR, 1.0, alpha_of(index, uv), color_of(index, uv, wavelengths), vec4(0.0));
    if (materials[index].flags & REFLECTANCE) != 0u {
        let r = clamp(out.a, vec4(0.0), vec4(0.9999));
        out.a = vec4(1.0);
        out.b = 2.0 * sqrt(r / (1.0 - r));
    } else {
        out.b = evaluate(materials[index].b, wavelengths);
    }
    return out;
}

// Finds out, for `scattering`, what is under a surface with these colors.
fn open_subsurface(index: u32, a: vec4<f32>, b: vec4<f32>) {
    under_first = MEASURED_BLOCK * materials[index].children.x;
    let scale = materials[index].amount;
    if (materials[index].flags & REFLECTANCE) != 0u {
        for (var i = 0u; i < 4u; i += 1u) { under_rho[i] = rho_for(a[i]); }
        under_extinction = 1.0 / max(b * scale, vec4(1e-6));
        return;
    }
    let scatters = max(b * scale, vec4(0.0));
    under_extinction = max(a * scale, vec4(0.0)) + scatters;
    under_rho = select(vec4(0.0), scatters / under_extinction, under_extinction > vec4(0.0));
}

// Where light that goes in at a point leaves again.
struct Exit {
    found: bool,
    surface: Surface,
    frame: mat3x3<f32>,
    // The light over the chance of it, still to be divided by the density,
    // which differs for each wavelength.
    light: vec4<f32>,
    density: vec4<f32>,
}

// pbrt looks along a line near the entry `s` for surfaces of the same
// material. `frame` is that of the entry.
fn find_exit(entry_draw: u32, s: Surface, frame: mat3x3<f32>) -> Exit {
    var out: Exit;
    if !(under_extinction.x > 0.0) { return out; }
    let u = random();
    var radii = vec2(u.y, 0.999);
    for (var i = 0u; i < 2u; i += 1u) { radii[i] = radius_within(under_rho.x, radii[i]) / under_extinction.x; }
    let radius = radii.x;
    let most = radii.y;
    if !(radius < most) { return out; }
    var axis = 2u;
    if u.x < 0.25 { axis = 0u; } else if u.x < 0.5 { axis = 1u; }
    let angle = TURN * u.z;
    let along = frame[axis];
    let half_length = sqrt(most * most - radius * radius);
    let middle = s.position
        + radius * (cos(angle) * frame[(axis + 1u) % 3u] + sin(angle) * frame[(axis + 2u) % 3u]);
    let origin = middle - half_length * along;
    // Every triangle on the line is a candidate once, in any order.
    var query: ray_query;
    rayQueryInitialize(&query, scene, RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, MASK_SURFACE, 0.0, 2.0 * half_length, origin, along));
    var found = 0u;
    var draw = 0u;
    var primitive = 0u;
    var barycentrics = vec2(0.0);
    while rayQueryProceed(&query) {
        let hit = rayQueryGetCandidateIntersection(&query);
        if draws[hit.instance_custom_data].material != draws[entry_draw].material { continue; }
        if USES_ALPHA && random().x >= candidate_alpha(hit) { continue; }
        found += 1u;
        if random().x * f32(found) < 1.0 {
            draw = hit.instance_custom_data;
            primitive = hit.primitive_index;
            barycentrics = hit.barycentrics;
        }
    }
    if found == 0u { return out; }
    out.surface = surface(draw, primitive, barycentric_weights(barycentrics));
    out.frame = shading_frame(draw, primitive, out.surface, false);
    let offset = (out.surface.position - s.position) * frame;
    let cosines = abs(out.surface.geometric * frame);
    let spread = spread_at(vec4(length(offset.yz), length(offset.zx), length(offset.xy), length(offset)));
    out.light = spread.light[3] * f32(found);
    out.density = 0.25 * (cosines.x * spread.density[0] + cosines.y * spread.density[1])
        + 0.5 * cosines.z * spread.density[2];
    out.found = out.density.x > 0.0;
    return out;
}

fn scattering(index: u32, uv: vec2<f32>, wavelengths: vec4<f32>) -> Bsdf {
    let kind = materials[index].kind;
    if kind == KIND_CONDUCTOR { return metal(index, uv, wavelengths); }
    if USES_MEASURED && kind == KIND_MEASURED {
        return Bsdf(kind, 1.0, vec2(0.0), vec4(f32(materials[index].children.x)), wavelengths);
    }
    var out = Bsdf(kind, 1.0, alpha_of(index, uv), vec4(0.0), vec4(0.0));
    if is_coated(out) {
        out.eta = evaluate(materials[index].b, wavelengths).x;
        var thickness = materials[index].amount;
        let program = materials[index].amount_program;
        if USES_TEXTURES && program != 0u { thickness = texture_float(program, uv); }
        out.b = vec4(max(thickness, 0.0), f32(materials[index].children.x), 0.0, 0.0);
        if USES_METAL_COATS && kind == KIND_COATED_METAL {
            metal_below = metal(materials[index].children.y, uv, wavelengths);
            metal_below.a /= out.eta;
            metal_below.b /= out.eta;
            return out;
        }
    }
    out.a = color_of(index, uv, wavelengths);
    if USES_HAIR && kind == KIND_HAIR {
        out.eta = evaluate(materials[index].b, wavelengths).x;
        out.b = vec4(0.0, materials[index].amount, 0.0, 0.0);
        if (materials[index].flags & REFLECTANCE) != 0u {
            // What absorbs so much that many hairs together have this color.
            let n = clamp(out.alpha.y, 0.01, 1.0);
            let fit = 5.969 + n * (-0.215 + n * (2.532 + n * (-10.73 + n * (5.574 + n * 0.245))));
            let root = log(clamp(out.a, vec4(1e-6), vec4(1.0))) / fit;
            out.a = root * root;
        }
        return out;
    }
    if (USES_LEAVES && kind == KIND_LEAF) || (USES_SUBSURFACE && kind == KIND_SUBSURFACE) {
        let second = materials[index].amount_program;
        if USES_TEXTURES && second != 0u {
            path_wavelengths = wavelengths;
            out.b = texture_value(second, uv);
        } else { out.b = evaluate(materials[index].b, wavelengths); }
    }
    if USES_SUBSURFACE && kind == KIND_SUBSURFACE {
        open_subsurface(index, out.a, out.b);
        // With nothing inside, it is glass.
        if all(under_extinction == vec4(0.0)) { out.kind = KIND_DIELECTRIC; }
        out.eta = under(0u);
        // pbrt stops at 1 here, before or after the root.
        out.alpha = min(out.alpha, vec2(1.0));
        return out;
    }
    if USES_LEAVES && kind == KIND_LEAF {
        let scale = materials[index].amount;
        out.a *= scale;
        out.b = clamp(out.b * scale, vec4(0.0), vec4(1.0));
    }
    if kind == KIND_DIELECTRIC || kind == KIND_THIN { out.eta = out.a.x; }
    else { out.a = clamp(out.a, vec4(0.0), vec4(1.0)); }
    return out;
}

// As `albedo` in primary.wgsl.
fn seen_albedo(draw: u32, uv: vec2<f32>) -> vec3<f32> {
    let program = draws[draw].albedo_program;
    if !USES_TEXTURES || program == 0u { return draws[draw].albedo; }
    as_rgb = true;
    let color = texture_value(program, uv).rgb;
    as_rgb = false;
    return color;
}

var<private> seen: Features;

fn trace(first_direction: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    var light = vec4(0.0);
    var beta = vec4(1.0);
    var depth = 0u;
    var bsdf_pdf = 0.0;
    // Light sampling cannot find what the last bounce did: no weights.
    var specular = true;
    var met_rough = false;
    var featured = false;
    // Dispersion: only the first wavelength still follows this path.
    var one_wavelength = false;
    // What crossing into glass took from beta, for russian roulette.
    var eta_scale = 1.0;
    // Places under a surface are found by the first wavelength, though the
    // others spread differently. pbrt divides by the mean of the densities of
    // the path; these are they, over their mean, which `beta` has in it.
    var densities = vec4(1.0);
    // The last point the path scattered at; the eye is the origin.
    var from_point = vec3(0.0);
    var origin = vec3(0.0);
    var direction = first_direction;
    // Only interface shapes go around without adding to the depth.
    for (var passed = 0u; passed < 1024u;) {
        let hit = nearest(origin, direction);
        if hit.kind == RAY_QUERY_INTERSECTION_NONE {
            if USES_LIGHTS {
                light += beta * sky(direction, select(bsdf_pdf, 0.0, specular), wavelengths);
            }
            break;
        }
        let draw = hit.instance_custom_data;
        var s = surface(draw, hit.primitive_index, barycentric_weights(hit.barycentrics));
        let glow = emitted(draw, s, -direction, wavelengths);
        if any(glow.radiance != vec4(0.0)) {
            var weight = 1.0;
            if !specular {
                let travelled = s.position - from_point;
                let light_pdf = glow.area_pdf * dot(travelled, travelled) / abs(dot(s.geometric, direction));
                weight = power_heuristic(f32(CANDIDATES) * light_pdf / bsdf_pdf);
            }
            light += beta * glow.radiance * weight;
        }
        if USES_GLTF && USES_TEXTURES && (draws[draw].flags & FLAG_GLOWS) != 0u && dot(s.geometric, direction) < 0.0 {
            path_wavelengths = wavelengths;
            light += beta * texture_value(materials[draws[draw].material].emission, s.uv);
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
        // pbrt leaves coats as they are, but not the metal below one.
        if met_rough && (params.flags & REGULARIZE) != 0u {
            if USES_HAIR && bsdf.kind == KIND_HAIR {}
            else if !is_coated(bsdf) { bsdf.alpha = regularized(bsdf.alpha); }
            else if USES_METAL_COATS { metal_below.alpha = regularized(metal_below.alpha); }
        }
        let normal_map = materials[material].normal_map;
        let tangent_matters = (USES_TEXTURES && normal_map != 0u) || bsdf.alpha.x != bsdf.alpha.y
            || (USES_MEASURED && bsdf.kind == KIND_MEASURED) || (USES_HAIR && bsdf.kind == KIND_HAIR);
        if USES_HAIR && bsdf.kind == KIND_HAIR { bsdf.b.x = open_hair(draw, hit.primitive_index, -direction, &s); }
        var frame = shading_frame(draw, hit.primitive_index, s, tangent_matters);
        if USES_TEXTURES && normal_map != 0u {
            let flipped = USES_GLTF && (materials[material].flags & FOLLOWS_V) != 0u
                && !follows_v(draw, hit.primitive_index, frame[1]);
            frame = apply_normal_map(normal_map - 1u, s.uv, frame, s.geometric, flipped);
        }
        var wo = -direction * frame;
        if USES_MEASURED && bsdf.kind == KIND_MEASURED { measured_open(bsdf, wo); }
        if USES_HAIR && bsdf.kind == KIND_HAIR { hair_open(bsdf, wo); }
        var translucent = USES_SUBSURFACE && bsdf.kind == KIND_SUBSURFACE;
        var rough = !bsdf_is_specular(bsdf);
        // Behind smooth glass and in mirrors, what is seen there.
        if !featured && (rough || depth == 1u) {
            seen = Features(vec4(seen_albedo(draw, s.uv), 0.0), vec4(frame[2], 0.0));
            featured = rough || translucent;
        }
        var u: vec4<f32>;
        var bounce: BsdfSample;
        var ended = false;
        // Twice for light that goes in and leaves somewhere else, which does
        // not add to the depth. Compilers copy `sample_light` to where it is
        // called: once is enough.
        loop {
            if rough {
                // Which light rough glass could have kept also depends on
                // where it was seen from.
                let reuses = depth == 1u && bsdf.kind != KIND_DIELECTRIC && !translucent && bsdf.kind != KIND_EXIT;
                light += beta * sample_light(s, frame, bsdf, wo, wavelengths, reuses);
            }
            u = random();
            if is_coated(bsdf) { bounce = coat_sample(bsdf, wo, u.xyz); } else { bounce = bsdf_sample(bsdf, wo, u.xyz); }
            if !(bounce.pdf > 0.0) { ended = true; break; }
            beta *= bounce.f * abs(bounce.wi.z) / bounce.pdf;
            bsdf_pdf = bounce.pdf;
            if is_coated(bsdf) && !bounce.specular { bsdf_pdf = coat_pdf(bsdf, wo, bounce.wi); }
            specular = bounce.specular;
            met_rough |= !specular;
            // 1 for a reflection.
            eta_scale *= bounce.eta * bounce.eta;
            if !translucent || bounce.wi.z * wo.z > 0.0 { break; }
            let exit = find_exit(draw, s, frame);
            if !exit.found { ended = true; break; }
            densities *= exit.density;
            let mean = dot(densities, vec4(0.25));
            densities /= mean;
            beta *= exit.light / mean;
            s = exit.surface;
            frame = exit.frame;
            bsdf = Bsdf(KIND_EXIT, bsdf.eta, vec2(0.0), vec4(0.0), vec4(under(1u), 0.0, 0.0, 0.0));
            wo = vec3(0.0, 0.0, 1.0);
            translucent = false;
            rough = true;
        }
        if ended { break; }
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

// Another number makes another shader of this, to get past what a driver has
// stored for the last one.
override ATTEMPT: u32;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let id = invocation + vec3(0u, params.first_row, 0u);
    let size = params.view.size;
    // No image has as many samples.
    if any(id.xy >= size) || params.sample == 0xffffffffu - ATTEMPT { return; }
    pixel = id.xy;
    if REUSES { reservoirs[reservoir_index()].confidence = 0.0; }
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
    seen.albedo.w = 1.0;
    // The first sample also clears what an earlier view left.
    if params.sample == 0u {
        image[index] = sum;
        features[index] = seen;
    } else {
        image[index] += sum;
        features[index].albedo += seen.albedo;
        features[index].normal += seen.normal;
    }
}
