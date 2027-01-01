//! How light spreads under a surface, as tables for subsurface.wgsl: photon
//! beam diffusion (Habel et al. 2013), as pbrt computes it.
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

/// `SUBSURFACE_RHOS` and `SUBSURFACE_RADII` in subsurface.wgsl.
const RHOS: usize = 100;
const RADII: usize = 64;
/// eta, and what the light that leaves adds up to.
const HEADER: usize = 2;
const STEPS: usize = 100;

/// The header, the albedos, the radii, how much light each albedo gives back
/// in all, and for each albedo the light at each radius and its integral.
/// Radii are in mean free paths.
pub(crate) fn table(g: f32, eta: f32) -> Result<Arc<Vec<f32>>, String> {
    // It takes milliseconds, and every edit of a scene asks again.
    static KNOWN: Mutex<BTreeMap<[u32; 2], Arc<Vec<f32>>>> = Mutex::new(BTreeMap::new());
    const MOST: usize = 16;
    let key = [g, eta].map(f32::to_bits);
    let known = KNOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    if let Some(known) = known {
        return Ok(known);
    }
    let table = compute(g.into(), eta.into());
    if !table.iter().all(|v| v.is_finite()) {
        return Err(format!("\"g\" {g} and \"eta\" {eta} do not work"));
    }
    let table = Arc::new(table);
    let mut all = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if all.len() >= MOST {
        all.clear();
    }
    all.insert(key, table.clone());
    Ok(table)
}

fn compute(g: f64, eta: f64) -> Vec<f32> {
    let mut radii = vec![0., 2.5e-3];
    while radii.len() < RADII {
        radii.push(1.2 * radii[radii.len() - 1]);
    }
    let rhos: Vec<_> = (0..RHOS)
        .map(|i| (1. - (-8. * i as f64 / (RHOS - 1) as f64).exp()) / (1. - (-8f64).exp()))
        .collect();
    let (mut whole, mut profiles, mut integrals) = (Vec::new(), Vec::new(), Vec::new());
    for rho in &rhos {
        let light = |r: &f64| 2. * PI * r * (once(*rho, g, eta, *r) + often(*rho, g, eta, *r));
        let profile: Vec<_> = radii.iter().map(light).collect();
        let integral = integral(&radii, &profile);
        whole.push(integral[RADII - 1]);
        profiles.extend(profile);
        integrals.extend(integral);
    }
    let header = [eta, 1. - 2. * fresnel_moment1(1. / eta)];
    let parts = [&header[..], &rhos, &radii, &whole, &profiles, &integrals];
    parts.concat().iter().map(|v| *v as f32).collect()
}

/// How much light comes back where `rho` of what is met is scattered. pbrt's
/// fits can give more than all.
pub(crate) fn reflectance(table: &[f32], rho: f64) -> f64 {
    let rhos = &table[HEADER..][..RHOS];
    let whole = &table[HEADER + RHOS + RADII..][..RHOS];
    let above = rhos
        .partition_point(|v| f64::from(*v) < rho)
        .clamp(1, RHOS - 1);
    let [x0, x1, y0, y1] =
        [rhos[above - 1], rhos[above], whole[above - 1], whole[above]].map(f64::from);
    (y0 + (y1 - y0) * ((rho - x0) / (x1 - x0)).clamp(0., 1.)).min(1.)
}

/// Light that is scattered once.
fn once(rho: f64, g: f64, eta: f64, r: f64) -> f64 {
    let nearest = r * (eta * eta - 1.).max(0.).sqrt();
    let steps = (0..STEPS).map(|i| {
        let t = nearest - (1. - (i as f64 + 0.5) / STEPS as f64).ln();
        let d = (r * r + t * t).sqrt();
        let cosine = t / d;
        // Henyey and Greenstein's.
        let base = (1. + g * g + 2. * g * cosine).max(0.);
        let phase = (1. - g * g) / (4. * PI * base * base.sqrt());
        rho * (-(d + nearest)).exp() / (d * d) * phase * (1. - fresnel(cosine, eta)) * cosine
    });
    steps.sum::<f64>() / STEPS as f64
}

/// Light that is scattered more than once.
fn often(rho: f64, g: f64, eta: f64, r: f64) -> f64 {
    let absorbs = 1. - rho;
    let scatters = rho * (1. - g);
    let all = absorbs + scatters;
    let diffusion = (2. * absorbs + scatters) / (3. * all * all);
    let falloff = (absorbs / diffusion).sqrt();
    let [one, two] = [fresnel_moment1(eta), fresnel_moment2(eta)];
    let depth = -2. * diffusion * (1. + 3. * two) / (1. - 2. * one);
    let steps = (0..STEPS).map(|i| {
        let real = -(1. - (i as f64 + 0.5) / STEPS as f64).ln() / all;
        let mirrored = 2. * depth - real;
        let [dr, dv] = [real, mirrored].map(|z| (r * r + z * z).sqrt());
        let [er, ev] = [dr, dv].map(|d| (-falloff * d).exp());
        let fluence = (er / dr - ev / dv) / (4. * PI * diffusion);
        let flux = (real * (1. + falloff * dr) * er / dr.powi(3)
            - mirrored * (1. + falloff * dv) * ev / dv.powi(3))
            / (4. * PI);
        let leaves = fluence * 0.25 * (1. - 2. * one) + flux * 0.5 * (1. - 3. * two);
        let kappa = 1. - (-2. * all * (dr + real)).exp();
        kappa * (scatters / all).powi(2) * leaves
    });
    steps.sum::<f64>() / STEPS as f64
}

/// Of light inside that meets the surface at `cosine`.
fn fresnel(cosine: f64, eta: f64) -> f64 {
    let sine2 = eta * eta * (1. - cosine * cosine);
    if sine2 >= 1. {
        return 1.;
    }
    let out = (1. - sine2).sqrt();
    let parallel = (cosine - eta * out) / (cosine + eta * out);
    let perpendicular = (eta * cosine - out) / (eta * cosine + out);
    0.5 * (parallel * parallel + perpendicular * perpendicular)
}

fn polynomial(x: f64, coefficients: &[f64]) -> f64 {
    coefficients.iter().rev().fold(0., |sum, c| sum * x + c)
}

fn fresnel_moment1(eta: f64) -> f64 {
    let coefficients = if eta < 1. {
        [0.45966, -1.73965, 3.37668, -3.904945, 2.49277, -0.68441]
    } else {
        [-4.61686, 11.1136, -10.4646, 5.11455, -1.27198, 0.12746]
    };
    polynomial(eta, &coefficients)
}

fn fresnel_moment2(eta: f64) -> f64 {
    if eta < 1. {
        return polynomial(
            eta,
            &[0.27614, -0.87350, 1.12077, -0.65095, 0.07883, 0.04860],
        );
    }
    polynomial(1. / eta, &[-547.033, 458.843, -218.725, 45.3087])
        + polynomial(eta, &[0., 404.557, -189.519, 54.9327, -9.00603, 0.63942])
}

/// Of the Catmull-Rom spline through `values` at `nodes`, up to each node.
fn integral(nodes: &[f64], values: &[f64]) -> Vec<f64> {
    let mut sums = vec![0.];
    for i in 0..nodes.len() - 1 {
        let width = nodes[i + 1] - nodes[i];
        let slope = |from: usize, to: usize| {
            width * (values[to] - values[from]) / (nodes[to] - nodes[from])
        };
        let first = slope(i.saturating_sub(1), i + 1);
        let last = slope(i, (i + 2).min(nodes.len() - 1));
        let area = (first - last) / 12. + (values[i] + values[i + 1]) / 2.;
        sums.push(sums[i] + area * width);
    }
    sums
}

/// What the named one absorbs and scatters, per millimeter.
pub(crate) fn preset(name: &str) -> Option<[[f64; 3]; 2]> {
    let found = PRESETS.iter().find(|preset| preset.0 == name);
    found.map(|(_, absorbs, scatters)| [*absorbs, *scatters])
}

/// From Jensen et al. (2001) and, after "Wholemilk", Narasimhan et al. (2006).
const PRESETS: &[(&str, [f64; 3], [f64; 3])] = &[
    ("Apple", [0.0030, 0.0034, 0.046], [2.29, 2.39, 1.97]),
    ("Chicken1", [0.015, 0.077, 0.19], [0.15, 0.21, 0.38]),
    ("Chicken2", [0.018, 0.088, 0.20], [0.19, 0.25, 0.32]),
    ("Cream", [0.0002, 0.0028, 0.0163], [7.38, 5.47, 3.15]),
    ("Ketchup", [0.061, 0.97, 1.45], [0.18, 0.07, 0.03]),
    ("Marble", [0.0021, 0.0041, 0.0071], [2.19, 2.62, 3.0]),
    ("Potato", [0.0024, 0.0090, 0.12], [0.68, 0.70, 0.55]),
    ("Skimmilk", [0.0014, 0.0025, 0.0142], [0.70, 1.22, 1.90]),
    ("Skin1", [0.032, 0.17, 0.48], [0.74, 0.88, 1.01]),
    ("Skin2", [0.013, 0.070, 0.145], [1.09, 1.59, 1.79]),
    ("Spectralon", [0.0, 0.0, 0.0], [11.6, 20.4, 14.9]),
    ("Wholemilk", [0.0011, 0.0024, 0.014], [2.55, 3.21, 3.77]),
    (
        "Lowfat Milk",
        [0.002875, 0.00575, 0.0115],
        [0.89187, 1.5136, 2.532],
    ),
    (
        "Reduced Milk",
        [0.0025556, 0.0051111, 0.012778],
        [2.4858, 3.1669, 4.5214],
    ),
    (
        "Regular Milk",
        [0.0015333, 0.0046, 0.019933],
        [4.5513, 5.8294, 7.136],
    ),
    (
        "Espresso",
        [4.7984, 6.5751, 8.8493],
        [0.72378, 0.84557, 1.0247],
    ),
    (
        "Mint Mocha Coffee",
        [3.772, 5.8228, 7.82],
        [0.31602, 0.38538, 0.48131],
    ),
    (
        "Lowfat Soy Milk",
        [0.0014375, 0.0071875, 0.035937],
        [0.30576, 0.34233, 0.61664],
    ),
    (
        "Regular Soy Milk",
        [0.0019167, 0.0095833, 0.065167],
        [0.59223, 0.73866, 1.4693],
    ),
    (
        "Lowfat Chocolate Milk",
        [0.0115, 0.0368, 0.1564],
        [0.64925, 0.83916, 1.1057],
    ),
    (
        "Regular Chocolate Milk",
        [0.010063, 0.043125, 0.14375],
        [1.4585, 2.1289, 2.9527],
    ),
    (
        "Coke",
        [0.10014, 0.16503, 0.2468],
        [8.9053e-05, 8.372e-05, 0.0],
    ),
    (
        "Pepsi",
        [0.091641, 0.14158, 0.20729],
        [6.1697e-05, 4.2564e-05, 0.0],
    ),
    (
        "Sprite",
        [0.001886, 0.0018308, 0.0020025],
        [6.0306e-06, 6.4139e-06, 6.5504e-06],
    ),
    (
        "Gatorade",
        [0.024794, 0.019289, 0.008878],
        [0.0024574, 0.003007, 0.0037325],
    ),
    (
        "Chardonnay",
        [0.010782, 0.011855, 0.023997],
        [1.7982e-05, 1.3758e-05, 1.2023e-05],
    ),
    (
        "White Zinfandel",
        [0.012072, 0.016184, 0.019843],
        [1.7501e-05, 1.9069e-05, 1.288e-05],
    ),
    (
        "Merlot",
        [0.11632, 0.25191, 0.29434],
        [2.1129e-05, 0.0, 0.0],
    ),
    (
        "Budweiser Beer",
        [0.011492, 0.024911, 0.057786],
        [2.4356e-05, 2.4079e-05, 1.0564e-05],
    ),
    (
        "Coors Light Beer",
        [0.006164, 0.013984, 0.034983],
        [5.0922e-05, 4.301e-05, 0.0],
    ),
    (
        "Clorox",
        [0.0033542, 0.014892, 0.026297],
        [0.0024035, 0.0031373, 0.003991],
    ),
    (
        "Apple Juice",
        [0.012957, 0.023741, 0.052184],
        [0.00013612, 0.00015836, 0.000227],
    ),
    (
        "Cranberry Juice",
        [0.039437, 0.094223, 0.12426],
        [0.00010402, 0.00011646, 7.8139e-05],
    ),
    (
        "Grape Juice",
        [0.10404, 0.23958, 0.29325],
        [5.382e-05, 0.0, 0.0],
    ),
    (
        "Ruby Grapefruit Juice",
        [0.085867, 0.18314, 0.25262],
        [0.011002, 0.010927, 0.011036],
    ),
    (
        "White Grapefruit Juice",
        [0.0138, 0.018831, 0.056781],
        [0.22826, 0.23998, 0.32748],
    ),
    (
        "Shampoo",
        [0.014107, 0.045693, 0.061717],
        [0.0007176, 0.0008303, 0.0009016],
    ),
    (
        "Strawberry Shampoo",
        [0.01449, 0.05796, 0.075823],
        [0.00015671, 0.00015947, 1.518e-05],
    ),
    (
        "Head & Shoulders Shampoo",
        [0.084621, 0.15688, 0.20365],
        [0.023805, 0.028804, 0.034306],
    ),
    (
        "Lemon Tea Powder",
        [2.4288, 4.5757, 7.2127],
        [0.040224, 0.045264, 0.051081],
    ),
    (
        "Orange Powder",
        [0.001449, 0.003441, 0.007863],
        [0.00015617, 0.00017482, 0.0001762],
    ),
    (
        "Pink Lemonade Powder",
        [0.001165, 0.002366, 0.003195],
        [0.00012103, 0.00013073, 0.00012528],
    ),
    (
        "Cappuccino Powder",
        [35.844, 49.547, 61.084],
        [1.8436, 2.5851, 2.1662],
    ),
    (
        "Salt Powder",
        [0.28415, 0.3257, 0.34148],
        [0.027333, 0.032451, 0.031979],
    ),
    (
        "Sugar Powder",
        [0.012638, 0.031051, 0.050124],
        [0.00022272, 0.00025513, 0.000271],
    ),
    (
        "Suisse Mocha Powder",
        [17.502, 27.004, 35.433],
        [2.7979, 3.5452, 4.3365],
    ),
    (
        "Pacific Ocean Surface Water",
        [0.031845, 0.031324, 0.030147],
        [0.0001764, 0.00032095, 0.00019617],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_match_r4() {
        // rho, radius, rho_eff, the profile and its integral there. r4
        // computes with f32.
        for (g, eta, i, j, expected) in [
            (
                0.,
                1.33,
                20,
                10,
                [0.8016091, 0.012899455, 0.18691218, 0.26985657, 0.0030835746],
            ),
            (
                0.,
                1.33,
                50,
                30,
                [0.9827393, 0.4945345, 0.59250236, 0.16839963, 0.10977253],
            ),
            (
                0.,
                1.33,
                99,
                45,
                [1., 7.619308, 1.0193435, 0.033788797, 0.71770966],
            ),
            (
                0.5,
                1.5,
                20,
                10,
                [0.8016091, 0.012899455, 0.0636205, 0.05455307, 0.0006189644],
            ),
            (
                0.5,
                1.5,
                50,
                30,
                [0.9827393, 0.4945345, 0.36316264, 0.05000936, 0.026778959],
            ),
            (
                0.5,
                1.5,
                99,
                45,
                [1., 7.619308, 0.9484253, 0.03793891, 0.3938476],
            ),
        ] {
            let table: &[f32] = &table(g, eta).unwrap();
            assert_eq!(table.len(), HEADER + 2 * RHOS + RADII + 2 * RHOS * RADII);
            assert_eq!(table[0], eta);
            let whole = HEADER + RHOS + RADII;
            let profile = whole + RHOS + i * RADII + j;
            let places = [
                HEADER + i,
                HEADER + RHOS + j,
                whole + i,
                profile,
                profile + RHOS * RADII,
            ];
            for (at, expected) in places.into_iter().zip(expected) {
                let off: f32 = table[at] / expected - 1.;
                assert!(
                    off.abs() < 1e-4,
                    "{g} {eta} {i} {j}: {} {expected}",
                    table[at]
                );
            }
        }
    }

    #[test]
    fn more_scattering_gives_more_light_back() {
        for (g, eta) in [(0., 1.33), (0.8, 1.5), (-0.5, 1.)] {
            let table = table(g, eta).unwrap();
            let steps = (0..=50).map(|i| reflectance(&table, f64::from(i) / 50.));
            let steps: Vec<_> = steps.collect();
            assert!(steps.is_sorted(), "{steps:?}");
            assert!(steps[0] >= 0. && steps[50] > 0.8, "{steps:?}");
        }
    }

    #[test]
    fn every_preset_the_inspector_offers_is_known() {
        let media = pbrt_io::parameter_schema::schema("MakeNamedMedium").unwrap();
        let mut rows = media.iter().filter_map(|m| m.parameters(None)).flatten();
        let names = rows.find(|row| row.name == "preset").unwrap().choices;
        assert_eq!(names.len(), PRESETS.len() + 1);
        for name in &names[1..] {
            assert!(preset(name).is_some(), "{name}");
        }
    }
}
