//! GPU: the BxDFs of bsdf.wgsl on their own, sampled against evaluated.
use crate::device::Gpu;

const SIDE: u32 = 256;
const PER_INVOCATION: u32 = 1024;
const DIFFUSE: u32 = 0;
const CONDUCTOR: u32 = 1;
const DIELECTRIC: u32 = 2;
const THIN: u32 = 3;
const COATED: u32 = 5;
const COATED_METAL: u32 = 6;
const LEAF: u32 = 7;
const MEASURED: u32 = 8;
const HAIR: u32 = 9;
const EXIT: u32 = 11;
/// How long brushed.bsdf is.
const BRUSHED_BLOCKS: f32 = 158.;

const MAIN: &str = r#"
struct Case { kind: u32, eta: f32, alpha: vec2<f32>, a: f32, b: f32, cosine: f32, base: f32 }
struct Sums {
    // Samples, reflected ones, and those unlike their own evaluation.
    samples: f32, reflected: f32, wrong: f32,
    // The mean of f |cos| / pdf, and of each side of it.
    albedo: f32,
    // Integrals over uniform directions.
    density: f32, integral: f32,
    // From the last samples: eta after transmission, and how far wi is from -wo.
    eta: f32, bend: f32,
}
@group(0) @binding(0) var<uniform> test_case: Case;
@group(0) @binding(1) var<storage, read_write> sums: array<Sums>;

var<private> state: vec4<u32>;
fn next() -> vec3<f32> {
    state.w += 1u;
    var v = state * 1664525u + 1013904223u;
    v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
    v ^= v >> vec4(16u);
    v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
    return vec3<f32>(v.xyz >> vec3(8u)) / 16777216.0;
}
fn random() -> vec4<f32> { return vec4(next(), next().x); }

fn value_of(b: Bsdf, wo: vec3<f32>, wi: vec3<f32>) -> BsdfValue {
    if b.kind == KIND_MEASURED { return measured_value(wo, wi); }
    return bsdf_evaluate(b, wo, wi);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    state = vec4(id.xy, 7u, 0u);
    let c = test_case;
    var b = Bsdf(c.kind, c.eta, c.alpha, vec4(c.a), vec4(c.b));
    // The metal below has the eta and k of `a` and 2, and its alpha is `base`.
    if USES_COATS {
        b.b.y = 10.0;
        metal_below = Bsdf(KIND_CONDUCTOR, 1.0, vec2(c.base), vec4(c.a), vec4(2.0));
    }
    let sine = sqrt(1.0 - c.cosine * c.cosine);
    let wo = vec3(sine * 0.8, sine * 0.6, c.cosine);
    if b.kind == KIND_MEASURED { measured_open(b, wo); }
    // `base` is where across the hair, and `b` the tilt.
    if b.kind == KIND_HAIR {
        b.b = vec4(c.base, c.b, 0.0, 0.0);
        hair_open(b, wo);
    }
    var out: Sums;
    for (var i = 0u; i < 1024u; i += 1u) {
        var s: BsdfSample;
        if USES_COATS { s = coat_sample(b, wo, next()); } else { s = bsdf_sample(b, wo, next()); }
        if s.pdf > 0.0 {
            out.samples += 1.0;
            let weight = s.f.x * abs(s.wi.z) / s.pdf;
            out.albedo += weight;
            if s.wi.z * wo.z > 0.0 { out.reflected += 1.0; }
            else { out.eta = s.eta; out.bend = length(s.wi + wo); }
            if USES_COATS {
                continue;
            }
            let again = value_of(b, wo, s.wi);
            if s.specular != bsdf_is_specular(b)
                || (!s.specular && (abs(again.pdf - s.pdf) > 0.01 * s.pdf || abs(again.f.x - s.f.x) > 0.01 * s.f.x))
                || (s.specular && (again.pdf != 0.0 || again.f.x != 0.0)) {
                out.wrong += 1.0;
            }
        }
    }
    for (var i = 0u; i < 1024u; i += 1u) {
        let u = next();
        let z = 2.0 * u.x - 1.0;
        let angle = 6.2831853 * u.y;
        let wi = vec3(sqrt(1.0 - z * z) * vec2(cos(angle), sin(angle)), z);
        var value: BsdfValue;
        if USES_COATS { value = BsdfValue(coat_value(b, wo, wi), coat_pdf(b, wo, wi), 1.0); }
        else { value = value_of(b, wo, wi); }
        out.density += value.pdf * 12.566371;
        out.integral += value.f.x * abs(z) * 12.566371;
    }
    sums[id.y * 256u + id.x] = out;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Case {
    kind: u32,
    eta: f32,
    alpha: [f32; 2],
    a: f32,
    b: f32,
    cosine: f32,
    base: f32,
}

/// Means over all samples, except `eta` and `bend`.
#[derive(Debug)]
struct Means {
    samples: f64,
    reflected: f64,
    wrong: f64,
    albedo: f64,
    density: f64,
    integral: f64,
    eta: f64,
    bend: f64,
}

fn case(kind: u32, eta: f32, alpha: [f32; 2], cosine: f32) -> Case {
    let (a, b) = match kind {
        CONDUCTOR => (0.2, 3.),
        LEAF => (0.5, 0.2),
        _ => (0.5, 0.),
    };
    Case {
        kind,
        eta,
        alpha,
        a,
        b,
        cosine,
        base: 0.,
    }
}

/// The material whose file starts at block `first`, for 540 nm.
fn measured(first: f32, cosine: f32) -> Case {
    Case {
        a: first,
        b: 540.,
        ..case(MEASURED, 0., [0.; 2], cosine)
    }
}

/// Hair that absorbs `sigma_a`, met at `h` across it.
fn hair(sigma_a: f32, alpha: [f32; 2], h: f32, cosine: f32) -> Case {
    Case {
        a: sigma_a,
        b: 2.,
        base: h,
        ..case(HAIR, 1.55, alpha, cosine)
    }
}

fn measure(gpu: &Gpu, pipeline: &wgpu::ComputePipeline, case: Case) -> Means {
    let bytes = gpu
        .checked(|| {
            let bytes = bytemuck::bytes_of(&case);
            let uniform = gpu.buffer("case", bytes, wgpu::BufferUsages::UNIFORM)?;
            let sums = crate::output(gpu, "sums", u64::from(SIDE * SIDE) * 32);
            let mut measured = crate::measured::Tables::default();
            for name in ["brushed", "satin"] {
                let file = format!("{}/tests/reference/{name}.bsdf", env!("CARGO_MANIFEST_DIR"));
                measured.add(name, Some(&std::fs::read(file).unwrap()))?;
            }
            let usage = wgpu::BufferUsages::STORAGE;
            let measured = crate::storage(gpu, "measured", &measured.words, usage)?;
            let resources = [&uniform, &sums, &measured].map(|b| b.as_entire_binding());
            let encoder = crate::dispatch(gpu, pipeline, [SIDE; 2], &resources, None);
            gpu.read(encoder, &sums)
        })
        .unwrap();
    let mut total = [0f64; 8];
    let mut last = [0f64; 2];
    for sums in bytes.as_chunks::<32>().0 {
        let sums: [f32; 8] = bytemuck::pod_read_unaligned(sums);
        assert!(sums.iter().all(|v| v.is_finite()), "{case:?}: {sums:?}");
        for (total, v) in total.iter_mut().zip(sums) {
            *total += f64::from(v) / f64::from(SIDE * SIDE * PER_INVOCATION);
        }
        if sums[6] != 0. {
            last = [sums[6], sums[7]].map(f64::from);
        }
    }
    let [samples, reflected, wrong, albedo, density, integral, ..] = total;
    Means {
        samples,
        reflected,
        wrong,
        albedo,
        density,
        integral,
        eta: last[0],
        bend: last[1],
    }
}

fn setup(coats: bool) -> (Gpu, wgpu::ComputePipeline) {
    let gpu = Gpu::new().unwrap();
    let source = format!("{}{MAIN}", crate::BSDF_WGSL).replace("@binding(16)", "@binding(2)");
    let pipeline = crate::pipeline(
        &gpu,
        "bsdf-test",
        &source,
        None,
        &[
            ("USES_COATS", f64::from(coats)),
            ("USES_METAL_COATS", f64::from(coats)),
            ("USES_LEAVES", 1.),
            ("USES_MEASURED", 1.),
            ("USES_HAIR", 1.),
            ("USES_SUBSURFACE", 1.),
        ],
    )
    .unwrap();
    (gpu, pipeline)
}

fn rough() -> Vec<Case> {
    let mut cases = Vec::new();
    // From above, along the surface, and from below.
    for cosine in [0.8, 0.05, -0.6] {
        cases.extend([
            case(DIFFUSE, 0., [0.; 2], cosine),
            case(LEAF, 0., [0.; 2], cosine),
            // brushed.bsdf and satin.bsdf.
            measured(0., cosine),
            measured(BRUSHED_BLOCKS, cosine),
            hair(0.3, [0.3; 2], 0.5, cosine),
            hair(0.1, [0.6, 0.9], -0.8, cosine),
            case(CONDUCTOR, 0., [0.3; 2], cosine),
            case(CONDUCTOR, 0., [0.2, 0.5], cosine),
            case(DIELECTRIC, 1.5, [0.3; 2], cosine),
            case(DIELECTRIC, 1. / 1.5, [0.3; 2], cosine),
            case(DIELECTRIC, 1.33, [0.2, 0.5], cosine),
        ]);
    }
    cases
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn rough_samples_agree_with_the_evaluation() {
    let (gpu, pipeline) = setup(false);
    for case in rough() {
        let means = measure(&gpu, &pipeline, case);
        println!("{case:?}: {means:?}");
        assert!(means.samples > 0.3, "{case:?}: {means:?}");
        assert!(means.wrong < 1e-3, "{case:?}: {means:?}");
        assert!(
            (means.density - means.samples).abs() < 0.01,
            "{case:?}: {means:?}"
        );
        assert!(
            (means.integral / means.albedo - 1.).abs() < 0.02,
            "{case:?}: {means:?}"
        );
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_leaf_splits_the_light_by_its_colors() {
    let (gpu, pipeline) = setup(false);
    for (a, b) in [(0.5, 0.2), (0., 0.4), (0.4, 0.)] {
        for cosine in [0.8, -0.6] {
            let mut case = case(LEAF, 0., [0.; 2], cosine);
            (case.a, case.b) = (a, b);
            let means = measure(&gpu, &pipeline, case);
            let (total, a) = (f64::from(a + b), f64::from(a));
            assert!((means.samples - 1.).abs() < 1e-3, "{case:?}: {means:?}");
            assert!((means.albedo - total).abs() < 0.002, "{case:?}: {means:?}");
            let reflected = a / total;
            assert!(
                (means.reflected - reflected).abs() < 0.002,
                "{case:?}: {means:?}"
            );
        }
    }
    let mut black = case(LEAF, 0., [0.; 2], 0.8);
    (black.a, black.b) = (0., 0.);
    assert_eq!(measure(&gpu, &pipeline, black).samples, 0.);
}

/// The scales tilt what leaves the hair, which loses a little light.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn hair_that_absorbs_nothing_gives_all_light_back() {
    let (gpu, pipeline) = setup(false);
    for alpha in [[0.1, 0.3], [0.3; 2], [0.9; 2]] {
        for h in [-0.9, 0., 0.4] {
            let mut case = hair(0., alpha, h, 0.7);
            case.b = 0.;
            let means = measure(&gpu, &pipeline, case);
            println!("{case:?}: {means:?}");
            assert!((means.albedo - 1.).abs() < 0.02, "{case:?}: {means:?}");
        }
    }
}

/// It adds up to eta squared, which the way in took.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn light_leaves_a_subsurface_by_the_cosine_and_fresnel() {
    let (gpu, pipeline) = setup(false);
    for eta in [1.33f32, 1.5] {
        let mut case = case(EXIT, eta, [0.; 2], 1.);
        case.b = crate::subsurface::table(0., eta).unwrap()[1];
        let means = measure(&gpu, &pipeline, case);
        println!("{case:?}: {means:?}");
        assert!(means.samples > 0.999 && means.wrong < 1e-3, "{means:?}");
        assert_eq!(means.reflected, means.samples);
        assert!((means.density - 1.).abs() < 0.01, "{means:?}");
        assert!(
            (means.integral / means.albedo - 1.).abs() < 0.01,
            "{means:?}"
        );
        let whole = f64::from(eta * eta);
        assert!((means.albedo / whole - 1.).abs() < 0.01, "{means:?}");
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn smooth_surfaces_split_the_light() {
    let (gpu, pipeline) = setup(false);
    let smooth = |kind, eta, cosine| {
        let means = measure(&gpu, &pipeline, case(kind, eta, [0.; 2], cosine));
        assert_eq!(means.wrong, 0., "{means:?}");
        assert!((means.samples - 1.).abs() < 1e-6, "{means:?}");
        means
    };
    let close = |a: f64, b: f64| assert!((a - b).abs() < 0.002, "{a} is not {b}");
    for (cosine, eta) in [(1., 1.5), (-1., 1. / 1.5)] {
        let glass = smooth(DIELECTRIC, 1.5, cosine);
        close(glass.reflected, 0.04);
        close(glass.eta, eta);
        close(glass.albedo, 0.04 + 0.96 / (eta * eta));
    }
    let pane = smooth(THIN, 1.5, 1.);
    close(pane.reflected, 0.0769);
    close(pane.albedo, 1.);
    close(pane.bend, 0.);
    // No surface at all.
    let air = smooth(DIELECTRIC, 1., 0.3);
    assert!(air.reflected < 1e-6, "{air:?}");
    close(air.bend, 0.);
    // Normal incidence on a metal: ((η - 1)² + k²) / ((η + 1)² + k²).
    let metal = smooth(CONDUCTOR, 0., 1.);
    close(metal.albedo, 9.64 / 10.44);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn total_reflection_never_transmits() {
    let (gpu, pipeline) = setup(false);
    let inside = measure(&gpu, &pipeline, case(DIELECTRIC, 1.5, [0.; 2], -0.5));
    assert_eq!(inside.reflected, inside.samples, "{inside:?}");
    assert!((inside.albedo - 1.).abs() < 1e-4, "{inside:?}");
}

/// pbrt walks through the layer once to sample and once to evaluate. Its
/// density is a rough estimate whose integral is not 1.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_coat_samples_what_it_evaluates() {
    let (gpu, pipeline) = setup(true);
    for (eta, alpha, thickness) in [
        (1.5, [0.; 2], 0.01),
        (1.5, [0.3; 2], 0.01),
        (1.33, [0.2, 0.6], 0.5),
        (1., [0.3; 2], 0.1),
    ] {
        for cosine in [0.9, 0.3, -0.6] {
            let mut case = case(COATED, eta, alpha, cosine);
            case.b = thickness;
            case.a = 0.8;
            let means = measure(&gpu, &pipeline, case);
            // The evaluation leaves mirror reflections out.
            let specular = if alpha == [0.; 2] {
                f64::from(fresnel(cosine.abs(), eta))
            } else {
                0.
            };
            println!("{case:?}: specular {specular}, {means:?}");
            let scattered = means.albedo - specular;
            // Under a rough coat pbrt weighs the two ways out by densities of
            // different directions, so its evaluation is up to a tenth off.
            let tolerance = if alpha == [0.; 2] || eta == 1. {
                0.01
            } else {
                0.12
            };
            assert!(
                (means.integral / scattered - 1.).abs() < tolerance,
                "{case:?}: {means:?}"
            );
            assert!((0.1..1.).contains(&means.albedo), "{case:?}: {means:?}");
            assert!((0.2..1.8).contains(&means.density), "{case:?}: {means:?}");
        }
    }
}

/// Both sides smooth is a mirror, which the evaluation leaves out.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn a_coated_metal_samples_what_it_evaluates() {
    let (gpu, pipeline) = setup(true);
    for (alpha, base) in [(0., 0.), (0., 0.3), (0.3, 0.), (0.3, 0.3), (0.1, 0.6)] {
        for cosine in [0.9, 0.3, -0.6] {
            let mut case = case(COATED_METAL, 1.5, [alpha; 2], cosine);
            (case.a, case.b, case.base) = (0.2, 0.01, base);
            let means = measure(&gpu, &pipeline, case);
            println!("{case:?}: {means:?}");
            assert!((0.3..1.).contains(&means.albedo), "{case:?}: {means:?}");
            if (alpha, base) == (0., 0.) {
                assert_eq!(means.integral, 0., "{means:?}");
                continue;
            }
            let specular = if alpha == 0. {
                f64::from(fresnel(cosine.abs(), 1.5))
            } else {
                0.
            };
            let scattered = means.albedo - specular;
            let tolerance = if alpha == 0. { 0.02 } else { 0.12 };
            assert!(
                (means.integral / scattered - 1.).abs() < tolerance,
                "{case:?}: {means:?}"
            );
        }
    }
}

fn fresnel(cosine: f32, eta: f32) -> f32 {
    let t = (1. - (1. - cosine * cosine) / (eta * eta)).sqrt();
    let parts = [
        (eta * cosine - t) / (eta * cosine + t),
        (cosine - eta * t) / (cosine + eta * t),
    ];
    parts.iter().map(|v| v * v / 2.).sum()
}
