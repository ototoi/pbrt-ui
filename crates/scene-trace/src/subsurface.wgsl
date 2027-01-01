// pbrt's `subsurface`: light that goes in leaves again somewhere near, by the
// tables of subsurface.rs. Its surface is that of glass.

// Whether the scene has a KIND_SUBSURFACE.
override USES_SUBSURFACE: bool;

const SUBSURFACE_RHOS = 100u;
const SUBSURFACE_RADII = 64u;
// The parts of a table, from its start.
const AT_RHOS = 2u;
const AT_RADII = AT_RHOS + SUBSURFACE_RHOS;
const AT_WHOLE = AT_RADII + SUBSURFACE_RADII;
const AT_PROFILES = AT_WHOLE + SUBSURFACE_RHOS;
const AT_INTEGRALS = AT_PROFILES + SUBSURFACE_RHOS * SUBSURFACE_RADII;

// What `open_subsurface` in trace.wgsl finds out about a point: where its
// table starts, how much the inside takes away per length, and how much of
// that is scattered.
var<private> under_first: u32;
var<private> under_extinction: vec4<f32>;
var<private> under_rho: vec4<f32>;

fn under(at: u32) -> f32 {
    return bitcast<f32>(tables[under_first + at]);
}

// The last of `count` rising numbers at `first` that is not above `x`, but
// not the very last.
fn under_interval(first: u32, count: u32, x: f32) -> u32 {
    var low = 0u;
    var high = count - 1u;
    while high - low > 1u {
        let middle = (low + high) / 2u;
        if under(first + middle) <= x { low = middle; } else { high = middle; }
    }
    return low;
}

// How much the nodes `first - 1` to `first + 2` count in a Catmull-Rom spline.
struct Spline {
    first: u32,
    weights: vec4<f32>,
}

// All weights are 0 beyond the ends.
fn spline(nodes: u32, count: u32, x: f32) -> Spline {
    if !(x >= under(nodes) && x <= under(nodes + count - 1u)) { return Spline(1u, vec4(0.0)); }
    let i = under_interval(nodes, count, x);
    let x0 = under(nodes + i);
    let x1 = under(nodes + i + 1u);
    let t = (x - x0) / (x1 - x0);
    let t2 = t * t;
    let t3 = t2 * t;
    var w = vec4(0.0, 2.0 * t3 - 3.0 * t2 + 1.0, 3.0 * t2 - 2.0 * t3, 0.0);
    var slope = t3 - 2.0 * t2 + t;
    if i > 0u {
        slope *= (x1 - x0) / (x1 - under(nodes + i - 1u));
        w.x = -slope;
    } else { w.y -= slope; }
    w.z += slope;
    slope = t3 - t2;
    if i + 2u < count {
        slope *= (x1 - x0) / (under(nodes + i + 2u) - x0);
        w.w = slope;
    } else { w.z += slope; }
    w.y -= slope;
    return Spline(i, w);
}

// Entry `column` of the rows of `width` at `first`, between the rows.
fn between_rows(first: u32, width: u32, column: u32, rows: Spline) -> f32 {
    var sum = 0.0;
    for (var i = 0u; i < 4u; i += 1u) {
        if rows.weights[i] != 0.0 {
            sum += rows.weights[i] * under(first + (rows.first + i - 1u) * width + column);
        }
    }
    return sum;
}

// The radius within which the share `u` of the light of `rho` leaves, in mean
// free paths: pbrt's SampleCatmullRom2D.
fn radius_within(rho: f32, u: f32) -> f32 {
    let rows = spline(AT_RHOS, SUBSURFACE_RHOS, rho);
    let n = SUBSURFACE_RADII;
    let sought = u * between_rows(AT_INTEGRALS, n, n - 1u, rows);
    if !(sought > 0.0) { return 0.0; }
    var i = 0u;
    var high = n - 1u;
    while high - i > 1u {
        let middle = (i + high) / 2u;
        if between_rows(AT_INTEGRALS, n, middle, rows) <= sought { i = middle; } else { high = middle; }
    }
    let x0 = under(AT_RADII + i);
    let width = under(AT_RADII + i + 1u) - x0;
    let f0 = between_rows(AT_PROFILES, n, i, rows);
    let f1 = between_rows(AT_PROFILES, n, i + 1u, rows);
    var d0 = f1 - f0;
    var d1 = d0;
    if i > 0u {
        d0 = width * (f1 - between_rows(AT_PROFILES, n, i - 1u, rows)) / (x0 + width - under(AT_RADII + i - 1u));
    }
    if i + 2u < n {
        d1 = width * (between_rows(AT_PROFILES, n, i + 2u, rows) - f0) / (under(AT_RADII + i + 2u) - x0);
    }
    let rest = (sought - between_rows(AT_INTEGRALS, n, i, rows)) / width;
    // Newton's method for where the integral of the spline is `rest`, kept
    // inside by bisection.
    var low = 0.0;
    var top = 1.0;
    var t = 0.5;
    for (var step = 0u; step < 32u; step += 1u) {
        let area = t * (f0 + t * (0.5 * d0 + t * ((-2.0 * d0 - d1) / 3.0 + f1 - f0
            + t * (0.25 * (d0 + d1) + 0.5 * (f0 - f1)))));
        let density = f0 + t * (d0 + t * (-2.0 * d0 - d1 + 3.0 * (f1 - f0)
            + t * (d0 + d1 + 2.0 * (f0 - f1))));
        let off = area - rest;
        if off < 0.0 { low = t; } else { top = t; }
        if top - low < 1e-6 || abs(off) < 1e-7 { break; }
        t -= off / density;
        if !(t > low && t < top) { t = 0.5 * (low + top); }
    }
    return x0 + width * t;
}

// The albedo whose light in all is `reflectance`: pbrt's InvertCatmullRom.
fn rho_for(reflectance: f32) -> f32 {
    let n = SUBSURFACE_RHOS;
    if !(reflectance > under(AT_WHOLE)) { return under(AT_RHOS); }
    if !(reflectance < under(AT_WHOLE + n - 1u)) { return under(AT_RHOS + n - 1u); }
    let i = under_interval(AT_WHOLE, n, reflectance);
    let x0 = under(AT_RHOS + i);
    let width = under(AT_RHOS + i + 1u) - x0;
    let f0 = under(AT_WHOLE + i);
    let f1 = under(AT_WHOLE + i + 1u);
    var d0 = f1 - f0;
    var d1 = d0;
    if i > 0u { d0 = width * (f1 - under(AT_WHOLE + i - 1u)) / (x0 + width - under(AT_RHOS + i - 1u)); }
    if i + 2u < n { d1 = width * (under(AT_WHOLE + i + 2u) - f0) / (under(AT_RHOS + i + 2u) - x0); }
    var low = 0.0;
    var top = 1.0;
    var t = (reflectance - f0) / (f1 - f0);
    for (var step = 0u; step < 32u; step += 1u) {
        if !(t > low && t < top) { t = 0.5 * (low + top); }
        let value = f0 + t * (d0 + t * (3.0 * (f1 - f0) - 2.0 * d0 - d1 + t * (2.0 * (f0 - f1) + d0 + d1)));
        let slope = d0 + t * (2.0 * (3.0 * (f1 - f0) - 2.0 * d0 - d1) + 3.0 * t * (2.0 * (f0 - f1) + d0 + d1));
        let off = value - reflectance;
        if off < 0.0 { low = t; } else { top = t; }
        if top - low < 1e-6 || abs(off) < 1e-7 { break; }
        t -= off / slope;
    }
    return x0 + width * t;
}

// How much light leaves per area at each of these distances, and the same as
// densities that add up to 1, for each wavelength.
struct Spread {
    light: array<vec4<f32>, 4>,
    density: array<vec4<f32>, 4>,
}

fn spread_at(distances: vec4<f32>) -> Spread {
    var out: Spread;
    for (var color = 0u; color < 4u; color += 1u) {
        let rows = spline(AT_RHOS, SUBSURFACE_RHOS, under_rho[color]);
        let whole = between_rows(AT_WHOLE, 1u, 0u, rows);
        for (var i = 0u; i < 4u; i += 1u) {
            let r = distances[i] * under_extinction[color];
            let columns = spline(AT_RADII, SUBSURFACE_RADII, r);
            var sum = 0.0;
            for (var k = 0u; k < 4u; k += 1u) {
                if columns.weights[k] != 0.0 {
                    sum += columns.weights[k] * between_rows(AT_PROFILES, SUBSURFACE_RADII, columns.first + k - 1u, rows);
                }
            }
            // As in pbrt: the profile of radius 0 is 0.
            if r > 0.0 { sum /= 2.0 * PI * r; }
            let light = max(sum, 0.0) * under_extinction[color] * under_extinction[color];
            out.light[i][color] = light;
            out.density[i][color] = select(0.0, light / whole, whole > 0.0);
        }
    }
    return out;
}

// pbrt's NormalizedFresnelBxDF: `b.b.x` is what it adds up to otherwise. Light
// going the other way would not have the eta.
fn exit_value(b: Bsdf, cosine: f32) -> BsdfValue {
    let f = (1.0 - fresnel_dielectric(cosine, b.eta)) * b.eta * b.eta / (b.b.x * PI);
    return BsdfValue(vec4(f), cosine / PI, 1.0);
}
