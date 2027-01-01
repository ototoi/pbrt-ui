// pbrt's `measured`: a reflection tabulated by Dupuy and Jakob (2018), "An
// Adaptive Parameterization for Efficient Material Acquisition and Rendering".

// Whether the scene has a KIND_MEASURED.
override USES_MEASURED: bool;

// Where one starts is counted in blocks. See measured.rs.
const MEASURED_BLOCK = 256u;
// Also those of subsurface.wgsl.
@group(0) @binding(16) var<storage, read> tables: array<u32>;

// pbrt's `PiecewiseLinear2D`: densities over the unit square, for each value of
// the parameters. All are in words from the start of the file.
struct Table {
    data: u32,
    marginal: u32,
    conditional: u32,
    size: vec2<u32>,
}
struct Warped {
    p: vec2<f32>,
    pdf: f32,
}

// What `measured_open` finds out once for all that is asked about a point.
var<private> measured_first: u32;
var<private> isotropic: bool;
// The angle of `wo` around the normal, and the area seen from there.
var<private> wo_phi: f32;
var<private> seen_area: f32;
var<private> normals: Table;
var<private> visible_normals: Table;
var<private> spectra: Table;
// The squares for the directions around `wo`, and how much each counts.
var<private> near_count: u32;
var<private> near: array<u32, 4>;
var<private> near_shares: array<f32, 4>;
// The same for the colors: the first of two, and how much the second counts.
var<private> colors: u32;
var<private> color_first: vec4<u32>;
var<private> color_shares: vec4<f32>;

fn measured_word(at: u32) -> u32 {
    return tables[measured_first + at];
}

fn measured_number(at: u32) -> f32 {
    return bitcast<f32>(measured_word(at));
}

fn measured_table(index: u32) -> Table {
    let at = 7u + index * 5u;
    return Table(
        measured_word(at),
        measured_word(at + 1u),
        measured_word(at + 2u),
        vec2(measured_word(at + 3u), measured_word(at + 4u)),
    );
}

struct OnAxis {
    first: u32,
    // How much the one after it counts.
    share: f32,
}

fn on_axis(axis: u32, value: f32) -> OnAxis {
    let count = measured_word(1u + 2u * axis);
    let values = measured_word(2u + 2u * axis);
    if count < 2u { return OnAxis(0u, 0.0); }
    // The last value that is not above, but for the very last one.
    var low = 0u;
    var high = count - 1u;
    while high - low > 1u {
        let middle = (low + high) / 2u;
        if measured_number(values + middle) <= value { low = middle; } else { high = middle; }
    }
    let start = measured_number(values + low);
    let end = measured_number(values + low + 1u);
    return OnAxis(low, clamp((value - start) / (end - start), 0.0, 1.0));
}

// The number at `index` of a square of `size` numbers.
fn between_squares(data: u32, size: u32, index: u32) -> f32 {
    var sum = 0.0;
    for (var i = 0u; i < near_count; i += 1u) {
        sum += near_shares[i] * measured_number(data + near[i] * size + index);
    }
    return sum;
}

fn table_cell(t: Table, p: vec2<f32>) -> vec2<u32> {
    return min(vec2<u32>(max(p, vec2(0.0))), t.size - 2u);
}

// The densities at the corners of a cell, the left ones first.
fn cell_corners(t: Table, cell: vec2<u32>) -> vec4<f32> {
    let square = t.size.x * t.size.y;
    let at = cell.y * t.size.x + cell.x;
    return vec4(
        between_squares(t.data, square, at),
        between_squares(t.data, square, at + t.size.x),
        between_squares(t.data, square, at + 1u),
        between_squares(t.data, square, at + t.size.x + 1u),
    );
}

// How much each corner counts, in the order of `cell_corners`, and the cell.
struct Inside {
    cell: vec2<u32>,
    shares: vec4<f32>,
}

fn inside_cell(t: Table, place: vec2<f32>) -> Inside {
    let p = place * vec2<f32>(t.size - 1u);
    let cell = table_cell(t, p);
    let high = p - vec2<f32>(cell);
    let low = 1.0 - high;
    return Inside(cell, vec4(low.x * low.y, low.x * high.y, high.x * low.y, high.x * high.y));
}

// Of a table that has one square only, and whose numbers are not densities.
fn plain_value(t: Table, place: vec2<f32>) -> f32 {
    let at = inside_cell(t, place);
    let first = t.data + at.cell.y * t.size.x + at.cell.x;
    let v = vec4(
        measured_number(first),
        measured_number(first + t.size.x),
        measured_number(first + 1u),
        measured_number(first + t.size.x + 1u),
    );
    return dot(v, at.shares);
}

fn color_value(place: vec2<f32>) -> vec4<f32> {
    let t = spectra;
    let at = inside_cell(t, place);
    let square = t.size.x * t.size.y;
    let first = at.cell.y * t.size.x + at.cell.x;
    var cells = vec4(first, first + t.size.x, first + 1u, first + t.size.x + 1u);
    var sum = vec4(0.0);
    for (var i = 0u; i < near_count; i += 1u) {
        for (var corner = 0; corner < 4; corner += 1) {
            let start = t.data + (near[i] * square + cells[corner]) * colors;
            let low = vec4(
                measured_number(start + color_first.x),
                measured_number(start + color_first.y),
                measured_number(start + color_first.z),
                measured_number(start + color_first.w),
            );
            let high = vec4(
                measured_number(start + color_first.x + 1u),
                measured_number(start + color_first.y + 1u),
                measured_number(start + color_first.z + 1u),
                measured_number(start + color_first.w + 1u),
            );
            sum += near_shares[i] * at.shares[corner] * mix(low, high, color_shares);
        }
    }
    return max(sum, vec4(0.0));
}

// The integral of a row up to column `x`, `share` of the way to the next row.
fn row_integral(t: Table, row: u32, x: u32, share: f32) -> f32 {
    let square = t.size.x * t.size.y;
    let at = row * t.size.x + x;
    let low = between_squares(t.conditional, square, at);
    return mix(low, between_squares(t.conditional, square, at + t.size.x), share);
}

// How far along a line from `a` to `b` its integral is `sum`.
fn along_line(a: f32, b: f32, sum: f32) -> f32 {
    if abs(a - b) < 1e-4 * (a + b) { return 2.0 * sum / (a + b); }
    return (a - sqrt(max(0.0, a * a - 2.0 * sum * (a - b)))) / (a - b);
}

// A place as likely as the densities say. They are the mean of a few squares,
// so this takes one of those by `u.z`.
fn table_sample(t: Table, u: vec3<f32>) -> vec2<f32> {
    var square = near[0];
    var sum = near_shares[0];
    for (var i = 1u; i < near_count && u.z >= sum; i += 1u) {
        square = near[i];
        sum += near_shares[i];
    }
    let marginal = t.marginal + square * t.size.y;
    let first = square * t.size.x * t.size.y;
    var rest = clamp(u.xy, vec2(5.9604645e-8), vec2(0.99999994));
    var low = 0u;
    var high = t.size.y - 1u;
    while high - low > 1u {
        let middle = (low + high) / 2u;
        if measured_number(marginal + middle) < rest.y { low = middle; } else { high = middle; }
    }
    let row = low;
    let near_row = t.conditional + first + row * t.size.x;
    let far_row = near_row + t.size.x;
    let end = t.size.x - 1u;
    let r0 = measured_number(near_row + end);
    let r1 = measured_number(far_row + end);
    let y = along_line(r0, r1, rest.y - measured_number(marginal + row));

    rest.x *= mix(r0, r1, y);
    low = 0u;
    high = end;
    var before = 0.0;
    while high - low > 1u {
        let middle = (low + high) / 2u;
        let sum = mix(measured_number(near_row + middle), measured_number(far_row + middle), y);
        if sum < rest.x { low = middle; before = sum; } else { high = middle; }
    }
    let at = t.data + first + row * t.size.x + low;
    let c0 = mix(measured_number(at), measured_number(at + t.size.x), y);
    let c1 = mix(measured_number(at + 1u), measured_number(at + t.size.x + 1u), y);
    let x = along_line(c0, c1, rest.x - before);
    return (vec2<f32>(vec2(low, row)) + vec2(x, y)) / vec2<f32>(t.size - 1u);
}

// The integrals of the densities up to `place`: where `spectra` has its light.
fn table_invert(t: Table, place: vec2<f32>) -> Warped {
    let scale = vec2<f32>(t.size - 1u);
    let p = place * scale;
    let cell = table_cell(t, p);
    let inside = p - vec2<f32>(cell);
    let v = cell_corners(t, cell);
    let c0 = mix(v.x, v.y, inside.y);
    let c1 = mix(v.z, v.w, inside.y);
    let end = t.size.x - 1u;
    let r0 = row_integral(t, cell.y, end, 0.0);
    let r1 = row_integral(t, cell.y, end, 1.0);
    let x = row_integral(t, cell.y, cell.x, inside.y) + inside.x * (c0 + 0.5 * inside.x * (c1 - c0));
    let y = between_squares(t.marginal, t.size.y, cell.y) + inside.y * (r0 + 0.5 * inside.y * (r1 - r0));
    let row = mix(r0, r1, inside.y);
    return Warped(vec2(select(0.0, x / row, row > 0.0), y), mix(c0, c1, inside.x) * scale.x * scale.y);
}

// Where the tables have a direction, by its angles from the normal and around it.
fn table_place(theta: f32, phi: f32) -> vec2<f32> {
    return vec2(sqrt(theta * 2.0 / PI), phi / (2.0 * PI) + 0.5);
}

fn direction_angles(d: vec3<f32>) -> vec2<f32> {
    return vec2(acos(clamp(d.z, -1.0, 1.0)), atan2(d.y, d.x));
}

// Look up what depends on `wo` only. `b.a.x` is the first block of the file,
// `b.b` the wavelengths. Has to come before the functions below.
fn measured_open(b: Bsdf, wo_either: vec3<f32>) {
    measured_first = u32(b.a.x) * MEASURED_BLOCK;
    isotropic = measured_word(0u) != 0u;
    normals = measured_table(0u);
    visible_normals = measured_table(2u);
    spectra = measured_table(3u);
    // Both sides look the same.
    let o = direction_angles(wo_either * select(1.0, -1.0, wo_either.z < 0.0));
    wo_phi = o.y;
    seen_area = max(plain_value(measured_table(1u), table_place(o.x, o.y)), 1e-6);
    let around = on_axis(0u, o.y);
    let down = on_axis(1u, o.x);
    let row = measured_word(3u);
    near_count = 0u;
    for (var corner = 0u; corner < 4u; corner += 1u) {
        let next = vec2(corner >> 1u, corner & 1u);
        let shares = select(1.0 - vec2(around.share, down.share), vec2(around.share, down.share), next == vec2(1u));
        if shares.x * shares.y > 0.0 {
            near[near_count] = (around.first + next.x) * row + down.first + next.y;
            near_shares[near_count] = shares.x * shares.y;
            near_count += 1u;
        }
    }
    colors = measured_word(5u);
    for (var i = 0; i < 4; i += 1) {
        let color = on_axis(2u, b.b[i]);
        color_first[i] = color.first;
        color_shares[i] = color.share;
    }
}

// Where the tables have the facets that mirror `wi` into `wo`.
fn facet_place(wm: vec3<f32>) -> vec2<f32> {
    let m = direction_angles(wm);
    var place = table_place(m.x, select(m.y, m.y - wo_phi, isotropic));
    place.y -= floor(place.y);
    return place;
}

// `measured_value` as if the facets were white mirrors: 0 only where that is.
fn measured_guess(wo: vec3<f32>, wi: vec3<f32>) -> BsdfValue {
    if wo.z * wi.z <= 0.0 { return BsdfValue(vec4(0.0), 0.0, 1.0); }
    let pdf = plain_value(normals, facet_place(normalize(wo + wi) * sign(wo.z))) / (4.0 * seen_area);
    return BsdfValue(vec4(pdf / abs(wi.z)), pdf, 1.0);
}

fn measured_value(wo_either: vec3<f32>, wi_either: vec3<f32>) -> BsdfValue {
    let nothing = BsdfValue(vec4(0.0), 0.0, 1.0);
    if wo_either.z * wi_either.z <= 0.0 { return nothing; }
    let wo = wo_either * sign(wo_either.z);
    let wi = wi_either * sign(wo_either.z);
    let wm = normalize(wo + wi);
    let place = facet_place(wm);
    let visible = table_invert(visible_normals, place);
    let pdf = visible.pdf / (4.0 * max(dot(wo, wm), 1e-6) * max(2.0 * PI * PI * place.x * length(wm.xy), 1e-6));
    if !(pdf > 0.0) { return nothing; }
    let f = color_value(visible.p) * plain_value(normals, place) / (4.0 * seen_area * wi.z);
    return BsdfValue(f, pdf, 1.0);
}

// pbrt also makes bright directions more likely, with one more table. That
// took far more time than the noise it saves.
fn measured_direction(wo_either: vec3<f32>, u: vec3<f32>) -> vec3<f32> {
    let wo = wo_either * sign(wo_either.z);
    let place = table_sample(visible_normals, u);
    let theta = place.x * place.x * PI / 2.0;
    var phi = (2.0 * place.y - 1.0) * PI;
    if isotropic { phi += wo_phi; }
    let wm = vec3(sin(theta) * vec2(cos(phi), sin(phi)), cos(theta));
    return (2.0 * dot(wo, wm) * wm - wo) * sign(wo_either.z);
}
