// FXAA 3.11 (Timothy Lottes), quality variant: finds the luma edge through
// each pixel, walks along it to both ends, and moves the sample across the
// edge by how far the pixel sits from the nearer end. Long, shallow
// stair-steps become a gradient instead of a 2-pixel blur. Reads the sRGB
// scene target as linear and writes the sRGB colour target.

@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

const EDGE_THRESHOLD_MIN: f32 = 0.0312;
const EDGE_THRESHOLD_MAX: f32 = 0.125;
const SUBPIXEL_QUALITY: f32 = 0.75;
const ITERATIONS: i32 = 12;

fn step_quality(i: i32) -> f32 {
    if i < 5 {
        return 1.0;
    }
    if i == 5 {
        return 1.5;
    }
    if i < 10 {
        return 2.0;
    }
    if i == 10 {
        return 4.0;
    }
    return 8.0;
}

@vertex
fn vs_fxaa(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Luma on gamma-ish values, so dark edges weigh like the eye sees them.
fn luma_of(c: vec3<f32>) -> f32 {
    return dot(sqrt(max(c, vec3<f32>(0.0))), vec3<f32>(0.299, 0.587, 0.114));
}

fn luma(uv: vec2<f32>) -> f32 {
    return luma_of(textureSampleLevel(scene, linear_clamp, uv, 0.0).rgb);
}

@fragment
fn fs_fxaa(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(scene));
    let uv = position.xy * texel;
    let centre = textureSampleLevel(scene, linear_clamp, uv, 0.0);
    let l_c = luma_of(centre.rgb);
    // "Down" is -y in uv, as in the reference; the edge walk steps that way.
    let l_d = luma(uv + vec2<f32>(0.0, -1.0) * texel);
    let l_u = luma(uv + vec2<f32>(0.0, 1.0) * texel);
    let l_l = luma(uv + vec2<f32>(-1.0, 0.0) * texel);
    let l_r = luma(uv + vec2<f32>(1.0, 0.0) * texel);
    let l_min = min(l_c, min(min(l_d, l_u), min(l_l, l_r)));
    let l_max = max(l_c, max(max(l_d, l_u), max(l_l, l_r)));
    let range = l_max - l_min;
    if range < max(EDGE_THRESHOLD_MIN, l_max * EDGE_THRESHOLD_MAX) {
        return vec4<f32>(centre.rgb, 1.0);
    }

    let l_dl = luma(uv + vec2<f32>(-1.0, -1.0) * texel);
    let l_ur = luma(uv + vec2<f32>(1.0, 1.0) * texel);
    let l_ul = luma(uv + vec2<f32>(-1.0, 1.0) * texel);
    let l_dr = luma(uv + vec2<f32>(1.0, -1.0) * texel);
    let down_up = l_d + l_u;
    let left_right = l_l + l_r;
    let left_corners = l_dl + l_ul;
    let down_corners = l_dl + l_dr;
    let right_corners = l_dr + l_ur;
    let up_corners = l_ur + l_ul;
    let edge_h = abs(-2.0 * l_l + left_corners) + abs(-2.0 * l_c + down_up) * 2.0
        + abs(-2.0 * l_r + right_corners);
    let edge_v = abs(-2.0 * l_u + up_corners) + abs(-2.0 * l_c + left_right) * 2.0
        + abs(-2.0 * l_d + down_corners);
    let horizontal = edge_h >= edge_v;

    // Which side of the pixel the edge lies on.
    let luma1 = select(l_l, l_d, horizontal);
    let luma2 = select(l_r, l_u, horizontal);
    let gradient1 = luma1 - l_c;
    let gradient2 = luma2 - l_c;
    let steepest1 = abs(gradient1) >= abs(gradient2);
    let gradient_scaled = 0.25 * max(abs(gradient1), abs(gradient2));
    var step_length = select(texel.x, texel.y, horizontal);
    var local_average: f32;
    if steepest1 {
        step_length = -step_length;
        local_average = 0.5 * (luma1 + l_c);
    } else {
        local_average = 0.5 * (luma2 + l_c);
    }
    var current = uv;
    if horizontal {
        current.y += step_length * 0.5;
    } else {
        current.x += step_length * 0.5;
    }

    // Walk along the edge both ways until the luma leaves it.
    let offset = select(vec2<f32>(0.0, texel.y), vec2<f32>(texel.x, 0.0), horizontal);
    var uv1 = current - offset;
    var uv2 = current + offset;
    var end1 = luma(uv1) - local_average;
    var end2 = luma(uv2) - local_average;
    var reached1 = abs(end1) >= gradient_scaled;
    var reached2 = abs(end2) >= gradient_scaled;
    if !reached1 {
        uv1 -= offset;
    }
    if !reached2 {
        uv2 += offset;
    }
    for (var i = 2; i < ITERATIONS && !(reached1 && reached2); i++) {
        if !reached1 {
            end1 = luma(uv1) - local_average;
        }
        if !reached2 {
            end2 = luma(uv2) - local_average;
        }
        reached1 = abs(end1) >= gradient_scaled;
        reached2 = abs(end2) >= gradient_scaled;
        if !reached1 {
            uv1 -= offset * step_quality(i);
        }
        if !reached2 {
            uv2 += offset * step_quality(i);
        }
    }

    let distance1 = select(uv.y - uv1.y, uv.x - uv1.x, horizontal);
    let distance2 = select(uv2.y - uv.y, uv2.x - uv.x, horizontal);
    let towards1 = distance1 < distance2;
    let pixel_offset = 0.5 - min(distance1, distance2) / (distance1 + distance2);
    // Only blend when the nearer end turns the way the centre does.
    let centre_smaller = l_c < local_average;
    let correct = (select(end2, end1, towards1) < 0.0) != centre_smaller;
    var final_offset = select(0.0, pixel_offset, correct);

    // Sub-pixel aliasing (thin lines, single bright pixels).
    let average = (2.0 * (down_up + left_right) + left_corners + right_corners) / 12.0;
    let sub1 = clamp(abs(average - l_c) / range, 0.0, 1.0);
    let sub2 = (-2.0 * sub1 + 3.0) * sub1 * sub1;
    final_offset = max(final_offset, sub2 * sub2 * SUBPIXEL_QUALITY);

    var final_uv = uv;
    if horizontal {
        final_uv.y += final_offset * step_length;
    } else {
        final_uv.x += final_offset * step_length;
    }
    return vec4<f32>(textureSampleLevel(scene, linear_clamp, final_uv, 0.0).rgb, 1.0);
}
