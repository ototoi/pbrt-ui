// pbrt's `hair`: Chiang et al. (2016), "A Practical and Controllable Hair and
// Fur Model for Production Path Tracing", as pbrt-v4 computes it. x goes along
// the hair. Light leaves it after 0, 1, 2 or more passes through the inside.

// Whether the scene has a KIND_HAIR.
override USES_HAIR: bool;

// Those with a direction of their own; what is left goes evenly all around.
const HAIR_PASSES = 3u;
const TURN = 6.28318530718;

// What `hair_open` finds out once for all that is asked about a point. The
// index is the number of passes, the last one for all the rest.
var<private> hair_colors: array<vec4<f32>, 4>;
var<private> hair_shares: array<f32, 4>;
var<private> hair_variances: array<f32, 4>;
// Sine and cosine of wo's angle to the hair, tilted by its scales.
var<private> hair_tilted: array<vec2<f32>, 4>;
// How far around the hair light turns, and the spread of that.
var<private> hair_turns: array<f32, 3>;
var<private> hair_spread: f32;
var<private> hair_phi: f32;

fn hair_cosine(sine: f32) -> f32 {
    return sqrt(max(0.0, 1.0 - sine * sine));
}

// The logarithm of the modified Bessel function I0.
fn log_bessel(x: f32) -> f32 {
    if x > 12.0 { return x + 0.5 * (log(1.0 / (TURN * x)) + 1.0 / (8.0 * x)); }
    let y = 0.25 * x * x;
    var term = 1.0;
    var sum = 1.0;
    for (var i = 1.0; i < 10.0; i += 1.0) {
        term *= y / (i * i);
        sum += term;
    }
    return log(sum);
}

// How light spreads along the hair.
fn hair_along(passes: u32, sine: f32, cosine: f32) -> f32 {
    let v = hair_variances[passes];
    let a = cosine * hair_tilted[passes].y / v;
    let b = sine * hair_tilted[passes].x / v;
    if v <= 0.1 { return exp(log_bessel(a) - b - 1.0 / v + 0.6931 + log(0.5 / v)); }
    return exp(log_bessel(a) - b) / (2.0 * v * sinh(1.0 / v));
}

// The logistic distribution's share below `x`.
fn logistic_below(x: f32) -> f32 {
    return 1.0 / (1.0 + exp(min(-x / hair_spread, 80.0)));
}

// How it spreads around the hair, when it turns by `turn`.
fn hair_around(passes: u32, turn: f32) -> f32 {
    let off = turn - hair_turns[passes];
    let x = abs(off - TURN * round(off / TURN));
    let e = exp(-x / hair_spread);
    let density = e / (hair_spread * (1.0 + e) * (1.0 + e));
    return density / (logistic_below(PI) - logistic_below(-PI));
}

// `b.a` absorbs, `b.alpha` is the roughness along and around the hair, `b.b.x`
// where across the hair the light arrives, from -1 to 1, and `b.b.y` the tilt
// of its scales in degrees.
fn hair_open(b: Bsdf, wo: vec3<f32>) {
    let h = clamp(b.b.x, -1.0, 1.0);
    let rough = clamp(b.alpha, vec2(0.01), vec2(1.0));
    let sine = clamp(wo.x, -1.0, 1.0);
    let cosine = max(hair_cosine(sine), 1e-4);
    hair_phi = atan2(wo.z, wo.y);

    let m = rough.x;
    let root = 0.726 * m + 0.812 * m * m + 3.7 * pow(m, 20.0);
    let v = root * root;
    hair_variances = array(v, 0.25 * v, 4.0 * v, 4.0 * v);
    let n = rough.y;
    hair_spread = 0.626657069 * (0.265 * n + 1.194 * n * n + 5.372 * pow(n, 22.0));

    // By twice the angle of the scales one way, or by once and four times the
    // other.
    let tilt = radians(b.b.y);
    var angles = array(-2.0 * tilt, tilt, 4.0 * tilt);
    for (var p = 0u; p < HAIR_PASSES; p += 1u) {
        let s = sin(angles[p]);
        let c = cos(angles[p]);
        hair_tilted[p] = vec2(sine * c + cosine * s, abs(cosine * c - sine * s));
    }
    hair_tilted[3] = vec2(sine, cosine);

    let bent = sqrt(max(b.eta * b.eta - sine * sine, 1e-6)) / cosine;
    let sine_inside = clamp(h / bent, -1.0, 1.0);
    let gamma = asin(h);
    let gamma_inside = asin(sine_inside);
    for (var p = 0u; p < HAIR_PASSES; p += 1u) {
        hair_turns[p] = f32(p) * (2.0 * gamma_inside + PI) - 2.0 * gamma;
    }
    let length = 2.0 * hair_cosine(sine_inside) / max(hair_cosine(sine / b.eta), 1e-4);
    let through = exp(-b.a * length);
    let mirrored = fresnel_dielectric(cosine * hair_cosine(h), b.eta);
    hair_colors[0] = vec4(mirrored);
    hair_colors[1] = (1.0 - mirrored) * (1.0 - mirrored) * through;
    hair_colors[2] = hair_colors[1] * through * mirrored;
    hair_colors[3] = hair_colors[2] * through * mirrored / max(1.0 - through * mirrored, vec4(1e-6));
    var sum = 0.0;
    for (var p = 0u; p < 4u; p += 1u) {
        hair_shares[p] = 0.25 * dot(hair_colors[p], vec4(1.0));
        sum += hair_shares[p];
    }
    for (var p = 0u; p < 4u; p += 1u) { hair_shares[p] /= sum; }
}

fn hair_value(wi: vec3<f32>) -> BsdfValue {
    let sine = clamp(wi.x, -1.0, 1.0);
    let cosine = hair_cosine(sine);
    let turn = atan2(wi.z, wi.y) - hair_phi;
    var f = vec4(0.0);
    var pdf = 0.0;
    for (var p = 0u; p < 4u; p += 1u) {
        var density = hair_along(p, sine, cosine);
        if p < HAIR_PASSES { density *= hair_around(p, turn); } else { density /= TURN; }
        f += density * hair_colors[p];
        pdf += density * hair_shares[p];
    }
    // The hair has no side to lean from: this undoes the cosine.
    return BsdfValue(f / max(abs(wi.z), 1e-10), pdf, 1.0);
}

fn hair_direction(u: vec3<f32>) -> vec3<f32> {
    var rest = u.x;
    var p = 0u;
    while p < HAIR_PASSES && rest >= hair_shares[p] {
        rest -= hair_shares[p];
        p += 1u;
    }
    rest = min(rest / max(hair_shares[p], 1e-7), 1.0);
    let v = hair_variances[p];
    let along = 1.0 + v * log(max(u.y, 1e-5) + (1.0 - u.y) * exp(-2.0 / v));
    let across = hair_cosine(along) * cos(TURN * u.z);
    let sine = clamp(-along * hair_tilted[p].x + across * hair_tilted[p].y, -1.0, 1.0);
    var turn = TURN * rest;
    if p < HAIR_PASSES {
        let below = clamp(mix(logistic_below(-PI), logistic_below(PI), rest), 1e-7, 0.9999999);
        turn = hair_turns[p] + clamp(-hair_spread * log(1.0 / below - 1.0), -PI, PI);
    }
    let phi = hair_phi + turn;
    return vec3(sine, hair_cosine(sine) * vec2(cos(phi), sin(phi)));
}
