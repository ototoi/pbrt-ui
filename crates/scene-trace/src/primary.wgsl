// One ray through each pixel center: the first surface's normal or albedo,
// and the shape to pick there.

struct Pixel {
    color: u32,
    pick: u32,
}
@group(0) @binding(0) var<uniform> params: View;
@group(0) @binding(5) var<storage, read_write> pixels: array<Pixel>;

const KIND_NORMAL = 0u;
const MASK_SURFACE = 1u;
const MASK_INTERFACE = 2u;

// The eye is the origin; every placement is relative to it.
fn nearest(direction: vec3<f32>, mask: u32) -> RayIntersection {
    var query: ray_query;
    rayQueryInitialize(&query, scene, RayDesc(RAY_FLAG_NONE, mask, 0.0, 1e30, vec3(0.0), direction));
    while rayQueryProceed(&query) {
        // As the Lit view cuts it.
        if candidate_alpha(rayQueryGetCandidateIntersection(&query)) >= 0.5 {
            rayQueryConfirmIntersection(&query);
        }
    }
    return rayQueryGetCommittedIntersection(&query);
}

// The mesh's own side, as scene-view shows it; not turned towards the eye.
fn shading_normal(hit: RayIntersection) -> vec3<f32> {
    let draw = hit.instance_custom_data;
    let v = corners(draw, hit.primitive_index);
    let smooth_one = smooth_normal(draw, v, barycentric_weights(hit.barycentrics));
    // Without normals pbrt shades the triangle flat.
    if any(smooth_one != vec3(0.0)) { return smooth_one; }
    return flat_normal(draw, v);
}

fn constant_color(op: u32) -> vec4<f32> {
    return texture_ops[op].color;
}

fn image_color(rgb: vec3<f32>, flags: u32) -> vec4<f32> {
    return vec4(rgb, 0.0);
}

fn albedo(hit: RayIntersection) -> vec3<f32> {
    let draw = hit.instance_custom_data;
    let program = draws[draw].albedo_program;
    if program == 0u { return draws[draw].albedo; }
    let v = corners(draw, hit.primitive_index);
    return texture_value(program, texture_point(draw, v, barycentric_weights(hit.barycentrics))).rgb;
}

fn srgb(linear: vec3<f32>) -> vec3<f32> {
    let c = clamp(linear, vec3(0.0), vec3(1.0));
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, 12.92 * c, c <= vec3(0.0031308));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let at = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(params.size) * 2.0 - 1.0;
    let direction = normalize(params.forward.xyz + at.x * params.right.xyz - at.y * params.up.xyz);

    let hit = nearest(direction, MASK_SURFACE);
    var color = vec3(0.0);
    var pick = 0u;
    if hit.kind != RAY_QUERY_INTERSECTION_NONE {
        pick = draws[hit.instance_custom_data].pick_id;
        if params.kind == KIND_NORMAL {
            color = shading_normal(hit) * 0.5 + 0.5;
        } else {
            color = albedo(hit);
        }
    }
    if params.interfaces != 0u {
        // Only in front of the surface: in the same place, the visible one
        // is picked.
        let front = nearest(direction, MASK_INTERFACE);
        if front.kind != RAY_QUERY_INTERSECTION_NONE
            && (hit.kind == RAY_QUERY_INTERSECTION_NONE || front.t < hit.t) {
            pick = draws[front.instance_custom_data].pick_id;
        }
    }
    pixels[id.y * params.size.x + id.x] = Pixel(pack4x8unorm(vec4(srgb(color), 1.0)), pick);
}
