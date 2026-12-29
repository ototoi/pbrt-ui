// The largest of each 2x2 pixels. `real` and OUT as in convolution.wgsl.

struct Size {
    width: u32,
    height: u32,
}
// Of the source.
@group(0) @binding(0) var<uniform> size: Size;
@group(0) @binding(1) var<storage, read> source: array<vec4<real>>;
@group(0) @binding(2) var<storage, read_write> result: array<vec4<real>>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let width = size.width / 2u;
    if id.x >= width || id.y >= size.height / 2u { return; }
    let a = 2u * (id.y * size.width + id.x) * OUT;
    let b = a + size.width * OUT;
    for (var i = 0u; i < OUT; i += 1u) {
        result[(id.y * width + id.x) * OUT + i] = max(
            max(source[a + i], source[a + OUT + i]),
            max(source[b + i], source[b + OUT + i]),
        );
    }
}
