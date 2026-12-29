// The mean of the samples so far, in linear sRGB.

struct Params {
    size: vec2<u32>,
    film_scale: f32,
    pad0: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
// `image` in trace.wgsl.
@group(0) @binding(1) var<storage, read> image: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> linear: array<vec4<f32>>;

// As `srgb_from_xyz` in spectra.rs.
const SRGB_FROM_XYZ = mat3x3(
    3.240479, -0.969256, 0.055648,
    -1.537150, 1.875991, -0.204043,
    -0.498535, 0.041556, 1.057311,
);

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let index = id.y * params.size.x + id.x;
    let sum = image[index];
    linear[index] = vec4(SRGB_FROM_XYZ * (sum.xyz / sum.w * params.film_scale), 1.0);
}
