enable wgpu_ray_query;
enable wgpu_binding_array;

// Put in front of primary.wgsl and trace.wgsl.

struct View {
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
// See `Spectrum` in spectra.rs.
struct Spectrum {
    coefficients: vec3<f32>,
    scale: f32,
    curve: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}
struct Draw {
    normal: array<vec4<f32>, 3>,
    albedo: vec3<f32>,
    // The texture program that replaces it, or 0.
    albedo_program: u32,
    first_index: u32,
    first_vertex: u32,
    pick_id: u32,
    flags: u32,
    radiance: Spectrum,
    // How light sampling picks a point here.
    area_pdf: f32,
    // 1 when the front is where `normal` points, else -1.
    side: f32,
    material: u32,
    // The texture program that says how much of the shape is there, or 0.
    alpha_program: u32,
}
@group(0) @binding(1) var scene: acceleration_structure;
@group(0) @binding(2) var<storage, read> vertices: array<Vertex>;
@group(0) @binding(3) var<storage, read> indices: array<u32>;
@group(0) @binding(4) var<storage, read> draws: array<Draw>;

// The mesh has texture coordinates.
const FLAG_UV = 16u;

fn unpack(v: array<f32, 3>) -> vec3<f32> {
    return vec3(v[0], v[1], v[2]);
}

fn corners(draw: u32, primitive: u32) -> array<Vertex, 3> {
    let first = draws[draw].first_index + 3u * primitive;
    let base = draws[draw].first_vertex;
    return array(
        vertices[base + indices[first]],
        vertices[base + indices[first + 1u]],
        vertices[base + indices[first + 2u]],
    );
}

fn to_world(draw: u32, normal: vec3<f32>) -> vec3<f32> {
    let n = draws[draw].normal;
    let world = vec3(dot(n[0].xyz, normal), dot(n[1].xyz, normal), dot(n[2].xyz, normal));
    // Zero stays zero: the mesh has no normal there.
    if dot(world, world) <= 1e-20 { return vec3(0.0); }
    return normalize(world);
}

// From the mesh's own normals, or zero when it has none. Like pbrt, this
// interpolates before it normalizes, which matters under uneven scales.
fn smooth_normal(draw: u32, v: array<Vertex, 3>, weights: vec3<f32>) -> vec3<f32> {
    let n = weights.x * unpack(v[0].normal)
        + weights.y * unpack(v[1].normal)
        + weights.z * unpack(v[2].normal);
    if dot(n, n) < 1e-6 { return vec3(0.0); }
    return to_world(draw, n);
}

fn flat_normal(draw: u32, v: array<Vertex, 3>) -> vec3<f32> {
    // Scale the edges first, so small triangles do not underflow.
    let p = unpack(v[0].position);
    let e1 = unpack(v[1].position) - p;
    let e2 = unpack(v[2].position) - p;
    let s1 = max(abs(e1.x), max(abs(e1.y), abs(e1.z)));
    let s2 = max(abs(e2.x), max(abs(e2.y), abs(e2.z)));
    if s1 == 0.0 || s2 == 0.0 { return vec3(0.0, 0.0, 1.0); }
    return to_world(draw, cross(e1 / s1, e2 / s2));
}

fn barycentric_weights(barycentrics: vec2<f32>) -> vec3<f32> {
    return vec3(1.0 - barycentrics.x - barycentrics.y, barycentrics);
}

fn texture_coordinates(draw: u32, v: array<Vertex, 3>) -> array<vec2<f32>, 3> {
    if (draws[draw].flags & FLAG_UV) == 0u {
        // pbrt's for a mesh without any.
        return array(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0));
    }
    return array(
        vec2(v[0].uv[0], v[0].uv[1]),
        vec2(v[1].uv[0], v[1].uv[1]),
        vec2(v[2].uv[0], v[2].uv[1]),
    );
}

fn texture_point(draw: u32, v: array<Vertex, 3>, weights: vec3<f32>) -> vec2<f32> {
    let uv = texture_coordinates(draw, v);
    return weights.x * uv[0] + weights.y * uv[1] + weights.z * uv[2];
}
