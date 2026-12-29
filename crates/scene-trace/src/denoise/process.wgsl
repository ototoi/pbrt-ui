// What goes into the network and comes out of it, as Open Image Denoise does
// it for HDR pictures (core/color.h, devices/gpu/gpu_autoexposure.h,
// gpu_input_process.h and gpu_output_process.h; see NOTICE). `real` as in
// convolution.wgsl.

struct Sizes {
    size: vec2<u32>,
    // The network's: multiples of 16.
    padded: vec2<u32>,
    bins: vec2<u32>,
}
// As in trace.wgsl; w of the albedo has the number of samples.
struct Features {
    albedo: vec4<f32>,
    normal: vec4<f32>,
}
@group(0) @binding(0) var<uniform> sizes: Sizes;
// Linear sRGB, replaced by the result.
@group(0) @binding(1) var<storage, read_write> color: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> features: array<Features>;
// The exposure, then the luminance of each bin.
@group(0) @binding(3) var<storage, read_write> exposure: array<f32>;
@group(0) @binding(4) var<storage, read_write> inputs: array<vec4<real>>;
@group(0) @binding(5) var<storage, read> outputs: array<vec4<real>>;

// One invocation per bin.
@compute @workgroup_size(8, 8)
fn bin(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= sizes.bins) { return; }
    let begin = id.xy * sizes.size / sizes.bins;
    let end = (id.xy + 1u) * sizes.size / sizes.bins;
    var sum = 0.0;
    for (var y = begin.y; y < end.y; y += 1u) {
        for (var x = begin.x; x < end.x; x += 1u) {
            let rgb = clean(color[y * sizes.size.x + x].rgb);
            sum += dot(rgb, vec3(0.212671, 0.715160, 0.072169));
        }
    }
    let pixels = (end - begin).x * (end - begin).y;
    exposure[1u + id.y * sizes.bins.x + id.x] = sum / f32(pixels);
}

var<workgroup> sums: array<vec2<f32>, 64>;

@compute @workgroup_size(64)
fn expose(@builtin(local_invocation_index) local: u32) {
    var sum = vec2(0.0);
    for (var i = local; i < sizes.bins.x * sizes.bins.y; i += 64u) {
        let luminance = exposure[1u + i];
        if luminance > 1e-8 { sum += vec2(log2(luminance), 1.0); }
    }
    sums[local] = sum;
    workgroupBarrier();
    if local > 0u { return; }
    for (var i = 1u; i < 64u; i += 1u) { sum += sums[i]; }
    exposure[0] = select(1.0, 0.18 / exp2(sum.x / sum.y), sum.y > 0.0);
}

// NaN and negative values to 0. The bits, because a comparison with NaN may
// be optimised away.
fn clean(v: vec3<f32>) -> vec3<f32> {
    let bits = bitcast<vec3<u32>>(v);
    return select(vec3(0.0), min(v, vec3(3.4e38)), bits <= vec3(0x7f800000u));
}

// The perceptually uniform transfer function, and what makes 65504 one.
const A = 1.41283765e+03;
const B = 1.64593172e+00;
const C = 4.31384981e-01;
const D = -2.94139609e-03;
const E = 1.92653254e-01;
const F = 6.26026094e-03;
const G = 9.98620152e-01;
const NORM = 0.318967155;

fn forward(y: vec3<f32>) -> vec3<f32> {
    let low = B * pow(max(y, vec3(1e-30)), vec3(C)) + D;
    let high = E * log(y + F) + G;
    return select(select(high, low, y <= vec3(3.22087631e-02)), A * y, y <= vec3(1.57945760e-06));
}

fn inverse(x: vec3<f32>) -> vec3<f32> {
    let low = pow(max((x - D) / B, vec3(0.0)), vec3(1.0 / C));
    let high = exp((x - G) / E) - F;
    return select(select(high, low, x <= vec3(3.70974749e-01)), x / A, x <= vec3(2.23151711e-03));
}

@compute @workgroup_size(8, 8)
fn before(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= sizes.padded) { return; }
    var rgb = vec3(0.0);
    var albedo = vec3(0.0);
    var normal = vec3(0.0);
    if all(id.xy < sizes.size) {
        let at = id.y * sizes.size.x + id.x;
        rgb = forward(clean(color[at].rgb * exposure[0])) * NORM;
        let samples = features[at].albedo.w;
        albedo = clamp(features[at].albedo.rgb / samples, vec3(0.0), vec3(1.0));
        normal = clamp(features[at].normal.xyz / samples, vec3(-1.0), vec3(1.0)) * 0.5 + 0.5;
    }
    let to = 3u * (id.y * sizes.padded.x + id.x);
    inputs[to] = vec4<real>(vec4(rgb, albedo.r));
    inputs[to + 1u] = vec4<real>(vec4(albedo.gb, normal.xy));
    inputs[to + 2u] = vec4<real>(vec4(normal.z, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn after(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= sizes.size) { return; }
    let made = vec3<f32>(outputs[id.y * sizes.padded.x + id.x].rgb);
    let rgb = inverse(clean(made) / NORM) / exposure[0];
    color[id.y * sizes.size.x + id.x] = vec4(rgb, 1.0);
}
