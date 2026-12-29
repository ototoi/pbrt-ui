// A 3x3 convolution with ReLU as one matrix product ("implicit GEMM"): rows
// are pixels, columns output channels, and k runs over the 9 neighbors times
// the input channels. A workgroup copies a tile of each matrix to its own
// memory and multiplies those. After the generated kernels of oidn-webgpu
// (src/kernels/gemm.ts, see NOTICE).
//
// denoise.rs puts these in front:
//   real       f16 or f32
//   DECODES    `from` is half as large and enlarged first; `skip` comes after
//              it in the channels
//   FROM, SKIP, OUT   vectors of 4 channels per pixel of each buffer
//   X, Y, ROWS        invocations along the output channels and the pixels,
//                     and how many pixels each invocation computes

struct Size {
    width: u32,
    height: u32,
}
@group(0) @binding(0) var<uniform> size: Size;
@group(0) @binding(1) var<storage, read> weights: array<vec4<real>>;
@group(0) @binding(2) var<storage, read> bias: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> source: array<vec4<real>>;
@group(0) @binding(4) var<storage, read> skip: array<vec4<real>>;
@group(0) @binding(5) var<storage, read_write> result: array<vec4<real>>;

const IN = FROM + SKIP;
// Vectors along k per tile.
const K = 8u;
const PIXELS = Y * ROWS;
const THREADS = X * Y;
const SOURCE_LOADS = PIXELS * K / THREADS;
const WEIGHT_LOADS = K * X * 4u / THREADS;

var<workgroup> source_tile: array<vec4<real>, PIXELS * K>;
var<workgroup> weight_tile: array<vec4<real>, K * X * 4u>;

fn load(x: u32, y: u32, channel: u32) -> vec4<real> {
    if !DECODES { return source[(y * size.width + x) * FROM + channel]; }
    if channel < FROM { return source[(y / 2u * (size.width / 2u) + x / 2u) * FROM + channel]; }
    return skip[(y * size.width + x) * SKIP + channel - FROM];
}

@compute @workgroup_size(X, Y)
fn main(
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let count = size.width * size.height;
    let first = (group.z * groups.x + group.x) * PIXELS;
    let block = group.y * X + local.x;
    var sum: array<vec4<f32>, ROWS>;
    if block < OUT {
        for (var row = 0u; row < ROWS; row += 1u) { sum[row] = bias[block]; }
    }

    // Which neighbors of the pixels this invocation copies are in the image.
    let linear = local.y * X + local.x;
    var xs: array<u32, SOURCE_LOADS>;
    var ys: array<u32, SOURCE_LOADS>;
    var masks: array<u32, SOURCE_LOADS>;
    for (var i = 0u; i < SOURCE_LOADS; i += 1u) {
        let pixel = first + (linear + i * THREADS) / K;
        let x = pixel % size.width;
        let y = pixel / size.width;
        let columns = select(0u, 0x049u, x > 0u) | 0x092u | select(0u, 0x124u, x + 1u < size.width);
        let rows = select(0u, 0x007u, y > 0u) | 0x038u | select(0u, 0x1c0u, y + 1u < size.height);
        xs[i] = x;
        ys[i] = y;
        masks[i] = select(0u, columns & rows, pixel < count);
    }

    var channel = linear % K % IN;
    var neighbor = linear % K / IN;
    for (var k = 0u; k < 9u * IN; k += K) {
        for (var i = 0u; i < SOURCE_LOADS; i += 1u) {
            var value = vec4<real>();
            if neighbor < 9u && (masks[i] & (1u << neighbor)) != 0u {
                value = load(xs[i] + neighbor % 3u - 1u, ys[i] + neighbor / 3u - 1u, channel);
            }
            source_tile[linear + i * THREADS] = value;
        }
        for (var i = 0u; i < WEIGHT_LOADS; i += 1u) {
            let index = linear + i * THREADS;
            let from_k = k + index / (4u * X);
            let to = group.y * X + index % (4u * X) / 4u;
            var value = vec4<real>();
            if from_k < 9u * IN && to < OUT {
                value = weights[(from_k * OUT + to) * 4u + index % 4u];
            }
            weight_tile[index] = value;
        }
        workgroupBarrier();
        // Sums of 32 products are exact enough in f16.
        var part: array<vec4<real>, ROWS>;
        for (var i = 0u; i < K; i += 1u) {
            let at = (i * X + local.x) * 4u;
            let w0 = weight_tile[at];
            let w1 = weight_tile[at + 1u];
            let w2 = weight_tile[at + 2u];
            let w3 = weight_tile[at + 3u];
            for (var row = 0u; row < ROWS; row += 1u) {
                let value = source_tile[(local.y * ROWS + row) * K + i];
                part[row] = fma(w0, vec4(value.x), part[row]);
                part[row] = fma(w1, vec4(value.y), part[row]);
                part[row] = fma(w2, vec4(value.z), part[row]);
                part[row] = fma(w3, vec4(value.w), part[row]);
            }
        }
        for (var row = 0u; row < ROWS; row += 1u) { sum[row] += vec4<f32>(part[row]); }
        workgroupBarrier();
        // The same as `linear % K + k` divided by IN, without the division.
        channel += K % IN;
        neighbor += K / IN;
        if channel >= IN {
            channel -= IN;
            neighbor += 1u;
        }
    }

    if block >= OUT { return; }
    for (var row = 0u; row < ROWS; row += 1u) {
        let pixel = first + local.y * ROWS + row;
        if pixel < count {
            result[pixel * OUT + block] = vec4<real>(max(sum[row], vec4(0.0)));
        }
    }
}
