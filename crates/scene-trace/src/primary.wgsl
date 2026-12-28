enable wgpu_ray_query;

// One ray through each pixel center: the first surface's normal or albedo,
// and the shape to pick there.

struct Params {
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    size: vec2<u32>,
    kind: u32,
    interfaces: u32,
}
struct Vertex {
    position: array<f32, 3>,
    normal: array<f32, 3>,
    uv: array<f32, 2>,
}
struct Draw {
    normal: array<vec4<f32>, 3>,
    albedo: vec4<f32>,
    first_index: u32,
    first_vertex: u32,
    pick_id: u32,
    pad: u32,
}
struct Pixel {
    color: u32,
    pick: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var scene: acceleration_structure;
@group(0) @binding(2) var<storage, read> vertices: array<Vertex>;
@group(0) @binding(3) var<storage, read> indices: array<u32>;
@group(0) @binding(4) var<storage, read> draws: array<Draw>;
@group(0) @binding(5) var<storage, read_write> pixels: array<Pixel>;

const KIND_NORMAL = 0u;
const MASK_SURFACE = 1u;
const MASK_INTERFACE = 2u;

// The eye is the origin; every placement is relative to it.
fn nearest(direction: vec3<f32>, mask: u32) -> RayIntersection {
    var query: ray_query;
    rayQueryInitialize(&query, scene, RayDesc(RAY_FLAG_FORCE_OPAQUE, mask, 0.0, 1e30, vec3(0.0), direction));
    while rayQueryProceed(&query) {}
    return rayQueryGetCommittedIntersection(&query);
}

fn unpack(v: array<f32, 3>) -> vec3<f32> {
    return vec3(v[0], v[1], v[2]);
}

fn to_world(draw: u32, normal: vec3<f32>) -> vec3<f32> {
    let n = draws[draw].normal;
    let world = vec3(dot(n[0].xyz, normal), dot(n[1].xyz, normal), dot(n[2].xyz, normal));
    // Zero stays zero: the mesh has no normal there.
    if dot(world, world) <= 1e-20 { return vec3(0.0); }
    return normalize(world);
}

// The mesh's own side, as scene-view shows it; not turned towards the eye.
fn shading_normal(hit: RayIntersection) -> vec3<f32> {
    let draw = hit.instance_custom_data;
    let first = draws[draw].first_index + 3u * hit.primitive_index;
    let base = draws[draw].first_vertex;
    let a = vertices[base + indices[first]];
    let b = vertices[base + indices[first + 1u]];
    let c = vertices[base + indices[first + 2u]];
    let w = vec3(1.0 - hit.barycentrics.x - hit.barycentrics.y, hit.barycentrics);
    let smooth_normal = w.x * to_world(draw, unpack(a.normal))
        + w.y * to_world(draw, unpack(b.normal))
        + w.z * to_world(draw, unpack(c.normal));
    if dot(smooth_normal, smooth_normal) >= 1e-6 { return normalize(smooth_normal); }
    // Without normals pbrt shades the triangle flat. Scale the edges first, so
    // small triangles do not underflow.
    let p = unpack(a.position);
    let e1 = unpack(b.position) - p;
    let e2 = unpack(c.position) - p;
    let s1 = max(abs(e1.x), max(abs(e1.y), abs(e1.z)));
    let s2 = max(abs(e2.x), max(abs(e2.y), abs(e2.z)));
    if s1 == 0.0 || s2 == 0.0 { return vec3(0.0, 0.0, 1.0); }
    return to_world(draw, cross(e1 / s1, e2 / s2));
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
            color = draws[hit.instance_custom_data].albedo.rgb;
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
