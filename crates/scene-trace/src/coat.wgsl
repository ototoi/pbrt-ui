// pbrt's LayeredBxDF for `coateddiffuse` and `coatedconductor`: a layer of
// glass over a diffuse base or a metal. What comes back out has no closed form,
// so both its value and its density are estimates from one random walk between
// the two surfaces.

// Code for coats costs scenes without them time.
override USES_COATS: bool;
override USES_METAL_COATS: bool;

fn is_coated(b: Bsdf) -> bool {
    return (USES_COATS && b.kind == KIND_COATED) || (USES_METAL_COATS && b.kind == KIND_COATED_METAL);
}

fn coat_surface(b: Bsdf) -> Bsdf {
    return Bsdf(KIND_DIELECTRIC, b.eta, b.alpha, vec4(0.0), vec4(0.0));
}

// What is under the layer. It only reflects.
fn coat_base(b: Bsdf) -> Bsdf {
    if USES_METAL_COATS && b.kind == KIND_COATED_METAL { return metal_below; }
    return Bsdf(KIND_DIFFUSE, 1.0, vec2(0.0), b.a, vec4(0.0));
}

// The share of light that crosses the layer once.
fn coat_crossing(b: Bsdf, w: vec3<f32>) -> f32 {
    return exp(-b.b.x / abs(w.z));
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
    let base = coat_base(b);
    let smooth_top = bsdf_is_specular(surface);
    let smooth_base = bsdf_is_specular(base);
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
        // from the base. A smooth side can only do it the other way.
        let straight = bsdf_evaluate(base, -w, -leaving.wi);
        if straight.pdf > 0.0 {
            var weight = 1.0;
            if !smooth_top { weight = coat_weight(leaving.pdf, straight.pdf); }
            f += beta * straight.f * weight * out;
        }
        let bounce = bsdf_sample(base, -w, v.xyz);
        if !(bounce.pdf > 0.0 && bounce.wi.z > 0.0) { break; }
        w = bounce.wi;
        beta *= bounce.f * w.z / bounce.pdf;
        if !smooth_top {
            let leave_here = bsdf_evaluate(surface, -w, wi);
            if leave_here.pdf > 0.0 {
                var weight = 1.0;
                if !smooth_base { weight = coat_weight(bounce.pdf, leave_here.pdf / leave_here.share); }
                f += beta * coat_crossing(b, w) * leave_here.f * weight;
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
        let base = coat_base(b);
        let base_pdf = bsdf_evaluate(base, -enter.wi, -leaving.wi).pdf;
        if bsdf_is_specular(surface) {
            pdf += base_pdf;
        } else {
            if base_pdf > 0.0 { pdf += coat_weight(leaving.pdf, base_pdf) * base_pdf; }
            let bounce = bsdf_sample(base, -enter.wi, random().xyz);
            if bounce.pdf > 0.0 && bounce.wi.z > 0.0 {
                let leave_here = bsdf_evaluate(surface, -bounce.wi, wi);
                if leave_here.pdf > 0.0 {
                    let out_pdf = leave_here.pdf / leave_here.share;
                    var weight = 1.0;
                    if !bounce.specular { weight = coat_weight(bounce.pdf, out_pdf); }
                    pdf += weight * out_pdf;
                }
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
    var below = BsdfValue(b.a / PI, abs(wi.z) / PI, 1.0);
    if USES_METAL_COATS && b.kind == KIND_COATED_METAL {
        // About as wide as both sides together, and a little everywhere.
        var metal = metal_below;
        metal.alpha = clamp(sqrt(metal.alpha * metal.alpha + b.alpha * b.alpha), vec2(0.05), vec2(1.0));
        let lobe = bsdf_evaluate(metal, wo * up, wi * up);
        let wide = 0.05 * fresnel_conductor(1.0, metal.a, metal.b);
        below = BsdfValue(lobe.f + wide / PI, lobe.pdf + 0.05 * below.pdf, 1.0);
    }
    let pdf = mix(0.25 / PI, top.pdf + below.pdf, 0.9);
    return BsdfValue(top.f + below.f, pdf, 1.0);
}

// `f` is over a density that is only known from `coat_pdf`; `pdf` is 1.
fn coat_sample(b: Bsdf, wo_given: vec3<f32>, u: vec3<f32>) -> BsdfSample {
    let nothing = BsdfSample(vec4(0.0), vec3(0.0), 0.0, 1.0, false, 1.0);
    if wo_given.z == 0.0 { return nothing; }
    let up = sign(wo_given.z);
    let wo = wo_given * up;
    let surface = coat_surface(b);
    let base = coat_base(b);
    let first = bsdf_sample(surface, wo, u);
    if !(first.pdf > 0.0) { return nothing; }
    if first.wi.z > 0.0 {
        return BsdfSample(first.f / first.pdf, first.wi * up, 1.0, 1.0, first.specular, 1.0);
    }
    var beta = first.f * abs(first.wi.z) / first.pdf;
    var w = first.wi;
    var specular = first.specular;
    for (var depth = 0u; depth < u32(b.b.y); depth += 1u) {
        let v = random();
        if !walk_goes_on(depth, &beta, v.x) { return nothing; }
        beta *= coat_crossing(b, w);
        if depth % 2u == 0u {
            let bounce = bsdf_sample(base, -w, v.yzw);
            if !(bounce.pdf > 0.0 && bounce.wi.z > 0.0) { return nothing; }
            w = bounce.wi;
            specular &= bounce.specular;
            beta *= bounce.f * w.z / bounce.pdf;
            continue;
        }
        let bounce = bsdf_sample(surface, -w, v.yzw);
        if !(bounce.pdf > 0.0) { return nothing; }
        w = bounce.wi;
        specular &= bounce.specular;
        if w.z > 0.0 {
            return BsdfSample(beta * bounce.f / bounce.pdf, w * up, 1.0, 1.0, specular, 1.0);
        }
        beta *= bounce.f * abs(w.z) / bounce.pdf;
    }
    return nothing;
}
