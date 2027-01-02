// The surface scattering of pbrt's materials, as pbrt-r4 computes it. Every
// direction points away from the surface, in a frame whose z is the shading
// normal.

const PI = 3.14159265358979;
// `Material::kind` in materials.rs.
const KIND_DIFFUSE = 0u;
const KIND_CONDUCTOR = 1u;
const KIND_DIELECTRIC = 2u;
const KIND_THIN = 3u;
const KIND_COATED = 5u;
const KIND_COATED_METAL = 6u;
const KIND_LEAF = 7u;
const KIND_MEASURED = 8u;
const KIND_HAIR = 9u;
const KIND_SUBSURFACE = 10u;
// Where light leaves a subsurface one; no material is.
const KIND_EXIT = 11u;

// Whether the scene has a KIND_LEAF.
override USES_LEAVES: bool;

struct Bsdf {
    kind: u32,
    // Of glass, relative to the side z leaves to.
    eta: f32,
    alpha: vec2<f32>,
    // The reflectance, or a metal's eta and k. Of a coat, b is its thickness
    // and the most steps of a walk inside it; of a leaf, what goes through.
    // See measured.wgsl for a measured one, hair.wgsl for hair and
    // subsurface.wgsl for an exit.
    a: vec4<f32>,
    b: vec4<f32>,
}
// Under the coat of the surface at hand. Not in `Bsdf`, whose size costs every
// path time.
var<private> metal_below: Bsdf;
struct BsdfValue {
    f: vec4<f32>,
    pdf: f32,
    // Of `pdf`, what choosing reflection or transmission of glass is.
    share: f32,
}
struct BsdfSample {
    f: vec4<f32>,
    wi: vec3<f32>,
    // 0 when nothing was sampled.
    pdf: f32,
    // Across the surface, or 1 when reflected.
    eta: f32,
    specular: bool,
    // As in BsdfValue.
    share: f32,
}

fn bsdf_is_specular(b: Bsdf) -> bool {
    switch b.kind {
        case KIND_DIFFUSE, KIND_COATED, KIND_LEAF, KIND_MEASURED, KIND_HAIR, KIND_EXIT: { return false; }
        case KIND_THIN: { return true; }
        // Light only leaves by mirroring.
        case KIND_COATED_METAL: {
            return (b.eta == 1.0 || max(b.alpha.x, b.alpha.y) < 1e-3)
                && max(metal_below.alpha.x, metal_below.alpha.y) < 1e-3;
        }
        case KIND_DIELECTRIC, KIND_SUBSURFACE: { return b.eta == 1.0 || max(b.alpha.x, b.alpha.y) < 1e-3; }
        default: { return max(b.alpha.x, b.alpha.y) < 1e-3; }
    }
}

// pbrt's `diffusetransmission`: how likely a sample stays on the side of `wo`.
fn leaf_reflects(b: Bsdf) -> f32 {
    let r = max(max(b.a.x, b.a.y), max(b.a.z, b.a.w));
    let t = max(max(b.b.x, b.b.y), max(b.b.z, b.b.w));
    return select(0.0, r / (r + t), r > 0.0);
}

fn leaf_value(b: Bsdf, cosine: f32, reflects: bool) -> BsdfValue {
    let stays = leaf_reflects(b);
    return BsdfValue(select(b.b, b.a, reflects) / PI, abs(cosine) / PI * select(1.0 - stays, stays, reflects), 1.0);
}

// Trowbridge and Reitz's distribution of microfacet normals.
fn facet_density(alpha: vec2<f32>, wm: vec3<f32>) -> f32 {
    let slope = wm.xy / alpha;
    let spread = wm.z * wm.z + dot(slope, slope);
    return 1.0 / (PI * alpha.x * alpha.y * spread * spread);
}

fn facet_lambda(alpha: vec2<f32>, w: vec3<f32>) -> f32 {
    let across = alpha * w.xy / w.z;
    return 0.5 * (sqrt(1.0 + dot(across, across)) - 1.0);
}

// A facet that `wo` sees, on the z side.
fn sample_facet(alpha: vec2<f32>, wo: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    var wh = normalize(vec3(alpha * wo.xy, wo.z));
    if wh.z < 0.0 { wh = -wh; }
    var t1 = vec3(1.0, 0.0, 0.0);
    if wh.z < 0.99999 { t1 = normalize(cross(vec3(0.0, 0.0, 1.0), wh)); }
    let t2 = cross(wh, t1);
    let radius = sqrt(u.x);
    let angle = 2.0 * PI * u.y;
    let x = radius * cos(angle);
    let h = sqrt(max(0.0, 1.0 - x * x));
    let y = mix(h, radius * sin(angle), 0.5 * (1.0 + wh.z));
    let z = sqrt(max(0.0, 1.0 - x * x - y * y));
    let nh = x * t1 + y * t2 + z * wh;
    return normalize(vec3(alpha * nh.xy, max(1e-6, nh.z)));
}

fn fresnel_dielectric(cosine: f32, eta: f32) -> f32 {
    let c = min(abs(cosine), 1.0);
    let n = select(eta, 1.0 / eta, cosine < 0.0);
    let sine2 = (1.0 - c * c) / (n * n);
    if sine2 >= 1.0 { return 1.0; }
    let t = sqrt(max(0.0, 1.0 - sine2));
    let parallel = (n * c - t) / (n * c + t);
    let perpendicular = (c - n * t) / (c + n * t);
    return 0.5 * (parallel * parallel + perpendicular * perpendicular);
}

// |a / b|² of complex numbers.
fn ratio2(a_re: vec4<f32>, a_im: vec4<f32>, b_re: vec4<f32>, b_im: vec4<f32>) -> vec4<f32> {
    return (a_re * a_re + a_im * a_im) / (b_re * b_re + b_im * b_im);
}

fn fresnel_conductor(cosine: f32, eta: vec4<f32>, k: vec4<f32>) -> vec4<f32> {
    let c = min(cosine, 1.0);
    let sine2 = 1.0 - c * c;
    let n2_re = eta * eta - k * k;
    let n2_im = 2.0 * eta * k;
    let size = n2_re * n2_re + n2_im * n2_im;
    // The square root of 1 - sin²/n².
    let re = 1.0 - sine2 * n2_re / size;
    let im = sine2 * n2_im / size;
    let r = sqrt(re * re + im * im);
    let t_re = sqrt(max(vec4(0.0), 0.5 * (r + re)));
    let t_im = sqrt(max(vec4(0.0), 0.5 * (r - re)));
    let parallel = ratio2(eta * c - t_re, k * c - t_im, eta * c + t_re, k * c + t_im);
    let nt_re = eta * t_re - k * t_im;
    let nt_im = eta * t_im + k * t_re;
    let perpendicular = ratio2(c - nt_re, -nt_im, c + nt_re, nt_im);
    // Where a curve leaves out a wavelength both are 0, and pbrt-r4 has a half.
    return select(0.5 * (parallel + perpendicular), vec4(0.5), size == vec4(0.0));
}

// A rough conductor or dielectric seen through the facet `wm`. `eta` is 1 for
// a reflection.
fn facet_value(b: Bsdf, wo: vec3<f32>, wi: vec3<f32>, wm: vec3<f32>, eta: f32) -> BsdfValue {
    let alpha = max(b.alpha, vec2(1e-4));
    let lambda_o = facet_lambda(alpha, wo);
    let dg = facet_density(alpha, wm) / (1.0 + lambda_o + facet_lambda(alpha, wi));
    let visible = facet_density(alpha, wm) / (1.0 + lambda_o) * abs(dot(wo, wm) / wo.z);
    let o = dot(wo, wm);
    let i = dot(wi, wm);
    let cosines = abs(wo.z * wi.z);
    if b.kind == KIND_CONDUCTOR {
        let fresnel = fresnel_conductor(abs(o), b.a, b.b);
        return BsdfValue(fresnel * dg / (4.0 * cosines), visible / (4.0 * abs(o)), 1.0);
    }
    let fresnel = fresnel_dielectric(o, b.eta);
    if wo.z * wi.z > 0.0 {
        return BsdfValue(vec4(fresnel * dg / (4.0 * cosines)), fresnel * visible / (4.0 * abs(o)), fresnel);
    }
    let root = i + o / eta;
    let spread = abs(i) / (root * root);
    // Radiance shrinks with the square of eta when it spreads out.
    let f = (1.0 - fresnel) * dg * spread * abs(o) / (cosines * eta * eta);
    return BsdfValue(vec4(f), (1.0 - fresnel) * visible * spread, 1.0 - fresnel);
}

// 0 for the directions of a specular surface. Not for coats and measured
// materials, which have functions of their own.
fn bsdf_evaluate(b: Bsdf, wo: vec3<f32>, wi: vec3<f32>) -> BsdfValue {
    let nothing = BsdfValue(vec4(0.0), 0.0, 1.0);
    let reflects = wo.z * wi.z > 0.0;
    if wo.z == 0.0 || wi.z == 0.0 || bsdf_is_specular(b) { return nothing; }
    if USES_HAIR && b.kind == KIND_HAIR { return hair_value(wi); }
    if b.kind == KIND_DIFFUSE {
        if !reflects { return nothing; }
        return BsdfValue(b.a / PI, abs(wi.z) / PI, 1.0);
    }
    if USES_LEAVES && b.kind == KIND_LEAF {
        let value = leaf_value(b, wi.z, reflects);
        if any(value.f != vec4(0.0)) { return value; }
        return nothing;
    }
    if USES_SUBSURFACE && b.kind == KIND_EXIT {
        if wi.z > 0.0 { return exit_value(b, wi.z); }
        return nothing;
    }
    // What light does below a subsurface one is found by going in. pbrt also
    // counts some of the light behind it as if it were glass.
    if (b.kind == KIND_CONDUCTOR || b.kind == KIND_SUBSURFACE) && !reflects { return nothing; }
    var eta = 1.0;
    if !reflects { eta = select(1.0 / b.eta, b.eta, wo.z > 0.0); }
    var wm = wi * eta + wo;
    if dot(wm, wm) == 0.0 { return nothing; }
    wm = normalize(wm);
    if wm.z < 0.0 { wm = -wm; }
    // No light through the back of a facet.
    if dot(wm, wi) * wi.z < 0.0 || dot(wm, wo) * wo.z < 0.0 { return nothing; }
    return facet_value(b, wo, wi, wm, eta);
}

// `u.x` chooses between reflection and transmission.
fn bsdf_sample(b: Bsdf, wo: vec3<f32>, u: vec3<f32>) -> BsdfSample {
    let nothing = BsdfSample(vec4(0.0), vec3(0.0), 0.0, 1.0, false, 1.0);
    if wo.z == 0.0 { return nothing; }
    if b.kind == KIND_DIFFUSE || (USES_LEAVES && b.kind == KIND_LEAF) {
        let radius = sqrt(u.y);
        let angle = 2.0 * PI * u.z;
        let z = sqrt(1.0 - u.y);
        var wi = vec3(radius * cos(angle), radius * sin(angle), select(z, -z, wo.z < 0.0));
        if USES_LEAVES && b.kind == KIND_LEAF {
            let reflects = u.x < leaf_reflects(b);
            if !reflects { wi.z = -wi.z; }
            let value = leaf_value(b, z, reflects);
            if all(value.f == vec4(0.0)) { return nothing; }
            return BsdfSample(value.f, wi, value.pdf, 1.0, false, 1.0);
        }
        return BsdfSample(b.a / PI, wi, z / PI, 1.0, false, 1.0);
    }
    if USES_MEASURED && b.kind == KIND_MEASURED {
        let wi = measured_direction(wo, u);
        let value = measured_value(wo, wi);
        return BsdfSample(value.f, wi, value.pdf, 1.0, false, 1.0);
    }
    if USES_HAIR && b.kind == KIND_HAIR {
        let wi = hair_direction(u);
        let value = hair_value(wi);
        return BsdfSample(value.f, wi, value.pdf, 1.0, false, 1.0);
    }
    if USES_SUBSURFACE && b.kind == KIND_EXIT {
        let radius = sqrt(u.y);
        let angle = 2.0 * PI * u.z;
        let wi = vec3(radius * cos(angle), radius * sin(angle), sqrt(1.0 - u.y));
        let value = exit_value(b, wi.z);
        return BsdfSample(value.f, wi, value.pdf, 1.0, false, 1.0);
    }
    let specular = bsdf_is_specular(b);
    var wm = vec3(0.0, 0.0, 1.0);
    if !specular { wm = sample_facet(max(b.alpha, vec2(1e-4)), wo, u.yz); }
    let o = dot(wo, wm);
    var reflected = 1.0;
    if b.kind == KIND_DIELECTRIC || b.kind == KIND_SUBSURFACE { reflected = fresnel_dielectric(o, b.eta); }
    if b.kind == KIND_THIN {
        reflected = fresnel_dielectric(abs(o), b.eta);
        // Light also bounces between the two sides.
        if reflected < 1.0 { reflected = 2.0 * reflected / (1.0 + reflected); }
    }
    if u.x < reflected {
        let wi = 2.0 * o * wm - wo;
        if specular {
            var f = vec4(reflected);
            if b.kind == KIND_CONDUCTOR { f = fresnel_conductor(abs(o), b.a, b.b); }
            return BsdfSample(f / abs(wi.z), wi, reflected, 1.0, true, reflected);
        }
        if !(wi.z * wo.z > 0.0) { return nothing; }
        let value = facet_value(b, wo, wi, wm, 1.0);
        return BsdfSample(value.f, wi, value.pdf, 1.0, false, value.share);
    }
    let transmitted = 1.0 - reflected;
    if b.kind == KIND_THIN {
        return BsdfSample(vec4(transmitted / abs(wo.z)), -wo, transmitted, 1.0, true, transmitted);
    }
    // Refract, on the side of the facet that `wo` is on.
    let eta = select(b.eta, 1.0 / b.eta, o < 0.0);
    let normal = select(wm, -wm, o < 0.0);
    let sine2 = (1.0 - min(o * o, 1.0)) / (eta * eta);
    if sine2 >= 1.0 { return nothing; }
    let wi = -wo / eta + (abs(o) / eta - sqrt(1.0 - sine2)) * normal;
    if !(wi.z * wo.z < 0.0) { return nothing; }
    if specular {
        return BsdfSample(vec4(transmitted / (abs(wi.z) * eta * eta)), wi, transmitted, eta, true, transmitted);
    }
    let value = facet_value(b, wo, wi, wm, eta);
    return BsdfSample(value.f, wi, value.pdf, eta, false, value.share);
}

// The power heuristic's weight for a sample of density `a`, given `b / a`.
fn power_heuristic(ratio: f32) -> f32 {
    return 1.0 / (1.0 + ratio * ratio);
}
