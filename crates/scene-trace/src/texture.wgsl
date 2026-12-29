// Runs the texture programs of textures.rs. A shader that includes this says
// what a color is, in `constant_color` and `image_color`.

// See `Op` in textures.rs.
struct TextureOp {
    kind: u32,
    image: u32,
    flags: u32,
    value: f32,
    uv: vec4<f32>,
    spectrum: Spectrum,
    color: vec4<f32>,
}
// The same for as long as the scene stays.
@group(1) @binding(0) var images: binding_array<texture_2d<f32>>;
@group(1) @binding(1) var<storage, read> texture_ops: array<TextureOp>;
// pbrt's table from RGB to the sigmoid's polynomial: the nodes along the
// largest component, then three numbers per cell.
@group(1) @binding(2) var<storage, read> rgb_table: array<f32>;

const OP_END = 0u;
const OP_SPECTRUM = 1u;
const OP_FLOAT = 2u;
const OP_COLOR_IMAGE = 3u;
const OP_FLOAT_IMAGE = 4u;
const OP_MULTIPLY = 5u;
const OP_MIX = 6u;
const WRAP_CLAMP = 1u;
const WRAP_BLACK = 2u;
const INVERT = 16u;
const UNBOUNDED = 32u;
const STACK = 8;
const TABLE_SIZE = 64u;

// -1 for what a black border hides.
fn wrap_texel(at: vec2<i32>, size: vec2<i32>, flags: u32) -> vec2<i32> {
    var out = at;
    for (var axis = 0; axis < 2; axis += 1) {
        let n = size[axis];
        let mode = flags >> (2u * u32(axis)) & 3u;
        if mode == WRAP_CLAMP {
            out[axis] = clamp(at[axis], 0, n - 1);
        } else if mode == WRAP_BLACK {
            out[axis] = select(-1, at[axis], at[axis] >= 0 && at[axis] < n);
        } else {
            out[axis] = (at[axis] % n + n) % n;
        }
    }
    return out;
}

// Bilinear between texel centers, with t downwards.
fn image_texel(image: u32, st: vec2<f32>, flags: u32) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(images[image]));
    let p = st * vec2<f32>(size) - 0.5;
    let first = floor(p);
    let after = p - first;
    var sum = vec4(0.0);
    for (var i = 0; i < 4; i += 1) {
        let corner = vec2(i & 1, i >> 1u);
        let at = wrap_texel(vec2<i32>(first) + corner, size, flags);
        if any(at < vec2(0)) { continue; }
        let weight = select(1.0 - after, after, corner == vec2(1));
        sum += weight.x * weight.y * textureLoad(images[image], at, 0);
    }
    return sum;
}

fn texture_value(program: u32, uv: vec2<f32>) -> vec4<f32> {
    var stack: array<vec4<f32>, STACK>;
    var top = -1;
    for (var at = program; ; at += 1u) {
        let kind = texture_ops[at].kind;
        switch kind {
            case OP_SPECTRUM: {
                top += 1;
                stack[top] = constant_color(at);
            }
            case OP_FLOAT: {
                top += 1;
                stack[top] = vec4(texture_ops[at].value);
            }
            case OP_COLOR_IMAGE, OP_FLOAT_IMAGE: {
                let place = texture_ops[at].uv;
                let flags = texture_ops[at].flags;
                var st = uv * place.xy + place.zw;
                st.y = 1.0 - st.y;
                var value = texture_ops[at].value * image_texel(texture_ops[at].image, st, flags);
                if (flags & INVERT) != 0u { value = max(1.0 - value, vec4(0.0)); }
                top += 1;
                if kind == OP_FLOAT_IMAGE {
                    stack[top] = value.xxxx;
                } else {
                    stack[top] = image_color(max(value.rgb, vec3(0.0)), flags);
                }
            }
            case OP_MULTIPLY: {
                top -= 1;
                stack[top] *= stack[top + 1];
            }
            case OP_MIX: {
                top -= 2;
                stack[top] = mix(stack[top], stack[top + 1], stack[top + 2]);
            }
            default: { return stack[0]; }
        }
    }
    return vec4(0.0);
}

fn texture_float(program: u32, uv: vec2<f32>) -> f32 {
    return texture_value(program, uv).x;
}

// How much of the shape is there, from 0 to 1.
fn alpha_at(draw: u32, uv: vec2<f32>) -> f32 {
    let program = draws[draw].alpha_program;
    if program == 0u { return 1.0; }
    return clamp(texture_float(program, uv), 0.0, 1.0);
}

fn candidate_alpha(hit: RayIntersection) -> f32 {
    let draw = hit.instance_custom_data;
    let v = corners(draw, hit.primitive_index);
    return alpha_at(draw, texture_point(draw, v, barycentric_weights(hit.barycentrics)));
}

// See `coefficients` in spectra.rs; the components must not all be equal.
fn rgb_coefficients(rgb: vec3<f32>) -> vec3<f32> {
    var largest = 2u;
    if rgb.r > rgb.g && rgb.r > rgb.b { largest = 0u; } else if rgb.g > rgb.b && !(rgb.r > rgb.g) { largest = 1u; }
    let z = rgb[largest];
    let x = rgb[(largest + 1u) % 3u] * f32(TABLE_SIZE - 1u) / z;
    let y = rgb[(largest + 2u) % 3u] * f32(TABLE_SIZE - 1u) / z;
    // The last node below z.
    var zi = 0u;
    var above = TABLE_SIZE - 1u;
    while above - zi > 1u {
        let middle = (zi + above) / 2u;
        if rgb_table[middle] < z { zi = middle; } else { above = middle; }
    }
    let xi = min(u32(x), TABLE_SIZE - 2u);
    let yi = min(u32(y), TABLE_SIZE - 2u);
    let low = rgb_table[zi];
    let after = vec3(x - f32(xi), y - f32(yi), (z - low) / (rgb_table[zi + 1u] - low));
    var out = vec3(0.0);
    for (var i = 0u; i < 8u; i += 1u) {
        let corner = vec3(i & 1u, i >> 1u & 1u, i >> 2u);
        let weight = select(1.0 - after, after, corner == vec3(1u));
        let cell = ((largest * TABLE_SIZE + zi + corner.z) * TABLE_SIZE + yi + corner.y) * TABLE_SIZE
            + xi + corner.x;
        let at = TABLE_SIZE + 3u * cell;
        out += weight.x * weight.y * weight.z
            * vec3(rgb_table[at], rgb_table[at + 1u], rgb_table[at + 2u]);
    }
    return out;
}

fn sigmoid(coefficients: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    let x = (coefficients.x * wavelengths + coefficients.y) * wavelengths + coefficients.z;
    return 0.5 + x / (2.0 * sqrt(1.0 + x * x));
}

// The reflectance of an RGB in 0 to 1.
fn rgb_reflectance(rgb: vec3<f32>, wavelengths: vec4<f32>) -> vec4<f32> {
    if rgb.r == rgb.g && rgb.g == rgb.b { return vec4(rgb.r); }
    return sigmoid(rgb_coefficients(rgb), wavelengths);
}
