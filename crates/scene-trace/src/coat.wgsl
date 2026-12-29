// pbrt's LayeredBxDF for `coateddiffuse`: a layer of glass over a diffuse
// base. What comes back out has no closed form, so both its value and its
// density are estimates from one random walk between the two surfaces.

// Code for coats costs scenes without them time.
override USES_COATS: bool;

fn is_coated(b: Bsdf) -> bool {
    return USES_COATS && b.kind == KIND_COATED;
}

fn coat_surface(b: Bsdf) -> Bsdf {
    return Bsdf(KIND_DIELECTRIC, b.eta, b.alpha, vec4(0.0), vec4(0.0));
}

// The share of light that crosses the layer once.
fn coat_crossing(b: Bsdf, w: vec3<f32>) -> f32 {
    return exp(-b.b.x / abs(w.z));
}

fn cosine_direction(u: vec2<f32>) -> vec3<f32> {
    let radius = sqrt(u.x);
    let angle = 2.0 * PI * u.y;
    return vec3(radius * cos(angle), radius * sin(angle), sqrt(1.0 - u.x));
}

// Of two ways to sample, the weight of the one with density `a`.
fn coat_weight(a: f32, b: f32) -> f32 {
    return power_heuristic(b / a);
}

// Reflection or transmission alone: its density is not that of choosing it.
fn sample_one_side(surface: Bsdf, wo: vec3<f32>, reflect: bool, u: vec2<f32>) -> BsdfSample {
    var out = bsdf_sample(surface, wo, vec3(select(2.0, -1.0, reflect), u));
    if out.pdf > 0.0 { out.pdf /= out.share; }
    return out;
}

// Whether the walk goes on, for its `beta`, which grows by what it stands for.
fn walk_goes_on(depth: u32, beta: ptr<function, vec4<f32>>, u: f32) -> bool {
    let most = max(max((*beta).x, (*beta).y), max((*beta).z, (*beta).w));
    if !(most > 0.0) { return false; }
    if depth > 3u && most < 0.25 {
        if u >= most { return false; }
        *beta /= most;
    }
    return true;
}

fn coat_value(b: Bsdf, wo_given: vec3<f32>, wi_given: vec3<f32>) -> vec4<f32> {
    if !(wo_given.z * wi_given.z > 0.0) { return vec4(0.0); }
    let wo = wo_given * sign(wo_given.z);
    let wi = wi_given * sign(wo_given.z);
    let surface = coat_surface(b);
    let smooth_top = bsdf_is_specular(surface);
    var f = bsdf_evaluate(surface, wo, wi).f;
    let u = random();
    let enter = sample_one_side(surface, wo, false, u.xy);
    let leaving = sample_one_side(surface, wi, false, u.zw);
    if !(enter.pdf > 0.0 && leaving.pdf > 0.0) { return f; }
    // Importance, unlike radiance, does not shrink when it spreads out.
    let out = leaving.f * leaving.eta * leaving.eta / leaving.pdf
        * abs(leaving.wi.z) * coat_crossing(b, leaving.wi);
    var beta = enter.f * abs(enter.wi.z) / enter.pdf;
    var w = enter.wi;
    for (var depth = 0u; depth < u32(b.b.y); depth += 1u) {
        let v = random();
        if !walk_goes_on(depth, &beta, v.x) { break; }
        beta *= coat_crossing(b, w);
        if depth % 2u == 1u {
            let bounce = sample_one_side(surface, -w, true, v.yz);
            if !(bounce.pdf > 0.0) { break; }
            beta *= bounce.f * abs(bounce.wi.z) / bounce.pdf;
            w = bounce.wi;
            continue;
        }
        // Off the base and out along `wi`: backwards from there, and forwards
        // from the base, which a smooth top cannot do.
        var weight = 1.0;
        if !smooth_top { weight = coat_weight(leaving.pdf, abs(leaving.wi.z) / PI); }
        f += beta * b.a / PI * weight * out;
        w = cosine_direction(v.yz);
        if w.z == 0.0 { break; }
        beta *= b.a;
        if !smooth_top {
            let leave_here = bsdf_evaluate(surface, -w, wi);
            if leave_here.pdf > 0.0 {
                let pdf = leave_here.pdf / leave_here.share;
                f += beta * coat_crossing(b, w) * leave_here.f * coat_weight(w.z / PI, pdf);
            }
        }
    }
    return f;
}

// Must not share random numbers with what it is the density of.
fn coat_pdf(b: Bsdf, wo_given: vec3<f32>, wi_given: vec3<f32>) -> f32 {
    if !(wo_given.z * wi_given.z > 0.0) { return 0.0; }
    let wo = wo_given * sign(wo_given.z);
    let wi = wi_given * sign(wo_given.z);
    let surface = coat_surface(b);
    var pdf = bsdf_evaluate(surface, wo, wi).pdf;
    let u = random();
    let enter = sample_one_side(surface, wo, false, u.xy);
    let leaving = sample_one_side(surface, wi, false, u.zw);
    if enter.pdf > 0.0 && leaving.pdf > 0.0 {
        let base_pdf = abs(leaving.wi.z) / PI;
        if bsdf_is_specular(surface) {
            pdf += base_pdf;
        } else {
            pdf += coat_weight(leaving.pdf, base_pdf) * base_pdf;
            let w = cosine_direction(random().xy);
            let leave_here = bsdf_evaluate(surface, -w, wi);
            if w.z > 0.0 && leave_here.pdf > 0.0 {
                let out_pdf = leave_here.pdf / leave_here.share;
                pdf += coat_weight(w.z / PI, out_pdf) * out_pdf;
            }
        }
    }
    return mix(0.25 / PI, pdf, 0.9);
}

// Something close to both, without a walk. Not 0 where they are not.
fn coat_guess(b: Bsdf, wo: vec3<f32>, wi: vec3<f32>) -> BsdfValue {
    if !(wo.z * wi.z > 0.0) { return BsdfValue(vec4(0.0), 0.0, 1.0); }
    let up = sign(wo.z);
    let top = bsdf_evaluate(coat_surface(b), wo * up, wi * up);
    let pdf = mix(0.25 / PI, top.pdf + abs(wi.z) / PI, 0.9);
    return BsdfValue(top.f + b.a / PI, pdf, 1.0);
}

// `f` is over a density that is only known from `coat_pdf`; `pdf` is 1.
fn coat_sample(b: Bsdf, wo_given: vec3<f32>, u: vec3<f32>) -> BsdfSample {
    let nothing = BsdfSample(vec4(0.0), vec3(0.0), 0.0, 1.0, false, 1.0);
    if wo_given.z == 0.0 { return nothing; }
    let up = sign(wo_given.z);
    let wo = wo_given * up;
    let surface = coat_surface(b);
    let first = bsdf_sample(surface, wo, u);
    if !(first.pdf > 0.0) { return nothing; }
    if first.wi.z > 0.0 {
        return BsdfSample(first.f / first.pdf, first.wi * up, 1.0, 1.0, first.specular, 1.0);
    }
    var beta = first.f * abs(first.wi.z) / first.pdf;
    var w = first.wi;
    for (var depth = 0u; depth < u32(b.b.y); depth += 1u) {
        let v = random();
        if !walk_goes_on(depth, &beta, v.x) { return nothing; }
        beta *= coat_crossing(b, w);
        if depth % 2u == 0u {
            w = cosine_direction(v.yz);
            if w.z == 0.0 { return nothing; }
            beta *= b.a;
            continue;
        }
        let bounce = bsdf_sample(surface, -w, v.yzw);
        if !(bounce.pdf > 0.0) { return nothing; }
        w = bounce.wi;
        if w.z > 0.0 {
            return BsdfSample(beta * bounce.f / bounce.pdf, w * up, 1.0, 1.0, false, 1.0);
        }
        beta *= bounce.f * abs(w.z) / bounce.pdf;
    }
    return nothing;
}
