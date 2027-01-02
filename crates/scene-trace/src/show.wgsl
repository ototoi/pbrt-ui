// Writes linear sRGB over the colors primary.wgsl made, and keeps the shapes
// to pick.

struct Params {
    size: vec2<u32>,
    film_scale: f32,
    pad0: u32,
}
struct Pixel {
    color: u32,
    pick: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> linear: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> pixels: array<Pixel>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size) { return; }
    let index = id.y * params.size.x + id.x;
    let c = clamp(linear[index].rgb, vec3(0.0), vec3(1.0));
    let srgb = select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, 12.92 * c, c <= vec3(0.0031308));
    pixels[index].color = pack4x8unorm(vec4(srgb, 1.0));
}
