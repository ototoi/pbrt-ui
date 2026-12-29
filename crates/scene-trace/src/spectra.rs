//! Spectra for the GPU, from PBRT parameters, built as pbrt builds them.
use protocol::geometry::PreviewParameter;

/// 360 to 830 nm, 1 nm apart.
pub(crate) const SAMPLES: usize = 471;
pub(crate) const ONES: u32 = 0;
/// 2, 3 and 4 are the CIE x, y and z matching functions.
pub(crate) const D65: u32 = 1;
const Y: usize = 3;
/// The sum of the y matching function, as pbrt defines it.
pub(crate) const CIE_Y_INTEGRAL: f64 = 106.856895;

/// Both files are written by tools/trace-spectra.py.
pub(crate) const COEFFICIENTS: &[u8] = include_bytes!("../assets/srgb-coefficients.bin");
const CURVES: &[u8] = include_bytes!("../assets/curves.bin");
const RESOLUTION: usize = 64;

/// `scale * S((c0 λ + c1) λ + c2) * curve(λ)`, with
/// `S(x) = 0.5 + x / (2 sqrt(1 + x²))`. `Spectrum` in trace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Spectrum {
    pub coefficients: [f32; 3],
    pub scale: f32,
    pub curve: u32,
    pub pad: [u32; 3],
}

impl Spectrum {
    pub(crate) fn constant(value: f64) -> Self {
        Self::curve(ONES, value)
    }

    fn curve(curve: u32, scale: f64) -> Self {
        Self {
            coefficients: [0.; 3],
            // S(0) is a half.
            scale: (2. * scale) as f32,
            curve,
            pad: [0; 3],
        }
    }

    pub(crate) fn scaled(mut self, factor: f64) -> Self {
        self.scale = (f64::from(self.scale) * factor) as f32;
        self
    }

    /// Whether it is certainly the same at every wavelength.
    pub(crate) fn is_constant(&self) -> bool {
        self.curve == ONES && self.coefficients[..2] == [0.; 2]
    }
}

/// The curves the scene's spectra refer to, each stored once.
#[derive(Debug)]
pub(crate) struct Curves {
    pub samples: Vec<[f32; SAMPLES]>,
}

impl Default for Curves {
    fn default() -> Self {
        Self::new()
    }
}

impl Curves {
    pub(crate) fn new() -> Self {
        let mut samples = vec![[1.; SAMPLES]];
        let stored = CURVES.as_chunks::<{ 4 * SAMPLES }>().0;
        samples.extend(
            stored
                .iter()
                .map(|curve| std::array::from_fn(|i| float(curve, i))),
        );
        Self { samples }
    }

    /// An error says why the parameter cannot be shown.
    pub(crate) fn reflectance(&mut self, parameter: &PreviewParameter) -> Result<Spectrum, String> {
        check(parameter)?;
        if parameter.value_type == "rgb" {
            return Ok(Spectrum {
                coefficients: coefficients(rgb(parameter)?),
                scale: 1.,
                curve: ONES,
                pad: [0; 3],
            });
        }
        match tabulated(parameter)? {
            Tabulated::Constant(value) => Ok(Spectrum::constant(value.clamp(0., 1.))),
            Tabulated::Curve(curve) => Ok(Spectrum::curve(
                self.add(curve.map(|v| v.clamp(0., 1.))),
                1.,
            )),
        }
    }

    /// A metal's `eta` or `k`: not negative, and without an upper limit.
    pub(crate) fn unbounded(&mut self, parameter: &PreviewParameter) -> Result<Spectrum, String> {
        check(parameter)?;
        if parameter.value_type == "rgb" {
            let rgb = rgb(parameter)?.map(|v| v.max(0.));
            let scale = 2. * rgb.into_iter().fold(0., f64::max);
            if scale == 0. {
                return Ok(Spectrum::constant(0.));
            }
            return Ok(Spectrum {
                coefficients: coefficients(rgb.map(|v| v / scale)),
                scale: scale as f32,
                curve: ONES,
                pad: [0; 3],
            });
        }
        match tabulated(parameter)? {
            Tabulated::Constant(value) => Ok(Spectrum::constant(value.max(0.))),
            Tabulated::Curve(curve) => Ok(Spectrum::curve(self.add(curve.map(|v| v.max(0.))), 1.)),
        }
    }

    /// One of pbrt's curves, by a name known to exist.
    pub(crate) fn named(&mut self, name: &str) -> Spectrum {
        let samples = named_samples(name).and_then(curve);
        Spectrum::curve(self.add(samples.expect("a built-in curve")), 1.)
    }

    /// A glass's `eta`; 1.5 without a usable one, as in pbrt.
    pub(crate) fn index_of_refraction(
        &mut self,
        parameter: Option<&PreviewParameter>,
    ) -> Result<Spectrum, String> {
        let default = Spectrum::constant(1.5);
        let Some(parameter) = parameter else {
            return Ok(default);
        };
        let eta = self.unbounded(parameter)?;
        let values: [f64; SAMPLES] = std::array::from_fn(|i| self.value(&eta, i));
        if values.iter().all(|v| *v <= 0.) {
            return Ok(default);
        }
        // Air where a curve says nothing, as pbrt's dielectric has it.
        Ok(if values.iter().any(|v| *v <= 0.) {
            let filled = values.map(|v| if v > 0. { v } else { 1. });
            Spectrum::curve(self.add(filled), 1.)
        } else {
            eta
        })
    }

    /// D65 with a luminance of 1: pbrt's light without an `L`.
    pub(crate) fn white() -> Spectrum {
        Spectrum::curve(D65, 1. / CIE_Y_INTEGRAL)
    }

    /// A light's `L`, or pbrt's default without one. As in pbrt, its luminance
    /// is 1 unless an RGB says otherwise.
    pub(crate) fn illuminant(
        &mut self,
        parameter: Option<&PreviewParameter>,
    ) -> Result<Spectrum, String> {
        let Some(parameter) = parameter else {
            return Ok(Self::white());
        };
        check(parameter)?;
        if parameter.value_type == "rgb" {
            let rgb = rgb(parameter)?;
            let scale = 2. * rgb.into_iter().fold(0., f64::max);
            if scale == 0. {
                return Ok(Spectrum::constant(0.));
            }
            return Ok(Spectrum {
                coefficients: coefficients(rgb.map(|v| v / scale)),
                scale: (scale / CIE_Y_INTEGRAL) as f32,
                curve: D65,
                pad: [0; 3],
            });
        }
        let spectrum = if parameter.value_type == "blackbody" {
            let kelvin = first(parameter)?;
            if kelvin <= 0. {
                return Err(format!("\"{}\" has no valid temperature", parameter.name));
            }
            Spectrum::curve(self.add(blackbody(kelvin)), 1.)
        } else {
            match tabulated(parameter)? {
                Tabulated::Constant(value) => Spectrum::constant(value.max(0.)),
                Tabulated::Curve(curve) => Spectrum::curve(self.add(curve.map(|v| v.max(0.))), 1.),
            }
        };
        let luminance = self.luminance(&spectrum);
        Ok(if luminance > 0. {
            spectrum.scaled(1. / luminance)
        } else {
            spectrum
        })
    }

    pub(crate) fn luminance(&self, spectrum: &Spectrum) -> f64 {
        (0..SAMPLES)
            .map(|i| self.value(spectrum, i) * f64::from(self.samples[Y][i]))
            .sum()
    }

    /// The linear sRGB of a reflectance under D65.
    pub(crate) fn color(&self, reflectance: &Spectrum) -> [f32; 3] {
        self.color_of(|i| self.value(reflectance, i))
    }

    /// The same, from the reflectance at 360 + i nm.
    pub(crate) fn color_of(&self, reflectance: impl Fn(usize) -> f64) -> [f32; 3] {
        let light = &self.samples[D65 as usize];
        srgb_from_xyz(std::array::from_fn(|axis| {
            let matching = &self.samples[2 + axis];
            (0..SAMPLES)
                .map(|i| reflectance(i) * f64::from(light[i] * matching[i]))
                .sum::<f64>()
                / CIE_Y_INTEGRAL
        }))
        .map(|v| v as f32)
    }

    /// At 360 + `index` nm.
    pub(crate) fn value(&self, spectrum: &Spectrum, index: usize) -> f64 {
        let wavelength = 360. + index as f64;
        let [c0, c1, c2] = spectrum.coefficients.map(f64::from);
        let x = (c0 * wavelength + c1) * wavelength + c2;
        let sigmoid = 0.5 + x / (2. * (1. + x * x).sqrt());
        let curve = f64::from(self.samples[spectrum.curve as usize][index]);
        f64::from(spectrum.scale) * sigmoid * curve
    }

    fn add(&mut self, curve: [f64; SAMPLES]) -> u32 {
        let curve = curve.map(|v| v as f32);
        let known = self.samples.iter().position(|known| *known == curve);
        known.unwrap_or_else(|| {
            self.samples.push(curve);
            self.samples.len() - 1
        }) as u32
    }
}

/// Linear sRGB with pbrt-r4's D65 matrix.
pub(crate) fn srgb_from_xyz([x, y, z]: [f64; 3]) -> [f64; 3] {
    [
        3.240479 * x - 1.537150 * y - 0.498535 * z,
        -0.969256 * x + 1.875991 * y + 0.041556 * z,
        0.055648 * x - 0.204043 * y + 1.057311 * z,
    ]
}

fn float(bytes: &[u8], index: usize) -> f32 {
    f32::from_le_bytes(std::array::from_fn(|i| bytes[4 * index + i]))
}

fn check(parameter: &PreviewParameter) -> Result<(), String> {
    if parameter.truncated {
        return Err(format!("\"{}\" has too many values", parameter.name));
    }
    Ok(())
}

fn first(parameter: &PreviewParameter) -> Result<f64, String> {
    parameter
        .floats
        .first()
        .copied()
        .ok_or_else(|| format!("\"{}\" has no value", parameter.name))
}

fn rgb(parameter: &PreviewParameter) -> Result<[f64; 3], String> {
    <[f64; 3]>::try_from(&parameter.floats[..])
        .map_err(|_| format!("\"{}\" is not three numbers", parameter.name))
}

enum Tabulated {
    Constant(f64),
    Curve(Box<[f64; SAMPLES]>),
}

fn named_samples(name: &str) -> Option<&'static [f64]> {
    spectrum::named_curve(name).or_else(|| spectrum::named_glass_curve(name))
}

fn tabulated(parameter: &PreviewParameter) -> Result<Tabulated, String> {
    let name = &parameter.name;
    match (parameter.value_type.as_str(), &parameter.texts[..]) {
        ("float", []) => Ok(Tabulated::Constant(first(parameter)?)),
        ("spectrum", []) => match parameter.floats[..] {
            [value] => Ok(Tabulated::Constant(value)),
            ref pairs => curve(pairs)
                .map(|curve| Tabulated::Curve(Box::new(curve)))
                .ok_or_else(|| format!("\"{name}\" is not pairs of rising wavelengths and values")),
        },
        ("spectrum", [known]) => named_samples(known)
            .and_then(curve)
            .map(|curve| Tabulated::Curve(Box::new(curve)))
            .ok_or_else(|| format!("spectrum \"{known}\" is not supported yet")),
        (kind, _) => Err(format!("\"{kind} {name}\" is not supported yet")),
    }
}

/// Linear between wavelength and value pairs, and 0 outside them.
fn curve(pairs: &[f64]) -> Option<[f64; SAMPLES]> {
    let points = pairs.as_chunks::<2>();
    if points.0.is_empty()
        || !points.1.is_empty()
        || points.0.windows(2).any(|pair| pair[0][0] >= pair[1][0])
    {
        return None;
    }
    let points = points.0;
    Some(std::array::from_fn(|i| {
        let wavelength = 360. + i as f64;
        let after = points.partition_point(|point| point[0] < wavelength);
        match (after.checked_sub(1).map(|i| points[i]), points.get(after)) {
            (_, Some(next)) if next[0] == wavelength => next[1],
            (Some([x0, y0]), Some([x1, y1])) => y0 + (y1 - y0) * (wavelength - x0) / (x1 - x0),
            _ => 0.,
        }
    }))
}

/// Planck's law up to a factor; the caller sets the luminance.
fn blackbody(kelvin: f64) -> [f64; SAMPLES] {
    const HC_OVER_K: f64 = 6.62606957e-34 * 299792458. / 1.3806488e-23;
    let radiance = |nm: f64| {
        let wavelength = nm * 1e-9;
        (nm / 1000.).powi(-5) / (HC_OVER_K / (wavelength * kelvin)).exp_m1()
    };
    let curve: [f64; SAMPLES] = std::array::from_fn(|i| radiance(360. + i as f64));
    // Keep the values in the range of f32 at any temperature.
    let largest = curve.into_iter().fold(f64::MIN_POSITIVE, f64::max);
    curve.map(|v| v / largest)
}

/// pbrt's `RGBToSpectrumTable`: the sigmoid's polynomial for an RGB in 0..=1.
pub(crate) fn coefficients(rgb: [f64; 3]) -> [f32; 3] {
    let rgb = rgb.map(|v| v.clamp(0., 1.));
    let [r, g, b] = rgb;
    if r == g && g == b {
        // Infinite at 0 and 1; this far out S is 0 or 1 in f32.
        let c2 = (r - 0.5) / (r * (1. - r)).sqrt();
        return [0., 0., c2.clamp(-1e6, 1e6) as f32];
    }
    let largest = match (r > g, r > b, g > b) {
        (true, true, _) => 0,
        (false, _, true) => 1,
        _ => 2,
    };
    let z = rgb[largest];
    let last = (RESOLUTION - 1) as f64;
    let x = rgb[(largest + 1) % 3] * last / z;
    let y = rgb[(largest + 2) % 3] * last / z;
    let node = |i: usize| f64::from(float(COEFFICIENTS, i));
    let zi = (1..RESOLUTION - 1)
        .rev()
        .find(|i| node(*i) < z)
        .unwrap_or(0);
    let (xi, yi) = ((x as usize).min(62), (y as usize).min(62));
    let weight = |offset: usize, t: f64| if offset == 1 { t } else { 1. - t };
    let (dx, dy) = (x - xi as f64, y - yi as f64);
    let dz = (z - node(zi)) / (node(zi + 1) - node(zi));
    std::array::from_fn(|component| {
        let mut sum = 0.;
        for corner in 0..8 {
            let (cx, cy, cz) = (corner & 1, corner >> 1 & 1, corner >> 2);
            let cell = ((largest * RESOLUTION + zi + cz) * RESOLUTION + yi + cy) * RESOLUTION;
            let at = RESOLUTION + 3 * (cell + xi + cx) + component;
            sum += weight(cx, dx)
                * weight(cy, dy)
                * weight(cz, dz)
                * f64::from(float(COEFFICIENTS, at));
        }
        sum as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameter(value_type: &str, floats: &[f64]) -> PreviewParameter {
        PreviewParameter {
            name: "L".into(),
            value_type: value_type.into(),
            floats: floats.to_vec(),
            texts: Vec::new(),
            truncated: false,
        }
    }

    /// The linear sRGB of `spectrum` as a sensor sees it, optionally lit by D65.
    fn rgb(curves: &Curves, spectrum: &Spectrum, lit: bool) -> [f64; 3] {
        let light = &curves.samples[D65 as usize];
        let xyz = std::array::from_fn(|axis| {
            (0..SAMPLES)
                .map(|i| {
                    let light = if lit {
                        f64::from(light[i]) / CIE_Y_INTEGRAL
                    } else {
                        1.
                    };
                    curves.value(spectrum, i) * light * f64::from(curves.samples[2 + axis][i])
                })
                .sum()
        });
        srgb_from_xyz(xyz)
    }

    fn assert_close(actual: [f64; 3], expected: [f64; 3], tolerance: f64) {
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() <= tolerance, "{actual:?} is not {expected:?}");
        }
    }

    #[test]
    fn the_curves_are_normalized() {
        let curves = Curves::new();
        assert_eq!(curves.samples.len(), 5);
        assert!(curves.samples[ONES as usize].iter().all(|v| *v == 1.));
        let y = &curves.samples[3];
        let sum: f64 = (0..SAMPLES)
            .map(|i| f64::from(curves.samples[D65 as usize][i]) * f64::from(y[i]))
            .sum();
        assert!((sum / CIE_Y_INTEGRAL - 1.).abs() < 1e-5, "{sum}");
        let peak = (0..SAMPLES).max_by(|a, b| y[*a].total_cmp(&y[*b])).unwrap();
        assert!((553..=557).contains(&(360 + peak)), "{peak}");
    }

    #[test]
    fn an_rgb_reflectance_round_trips() {
        let mut curves = Curves::new();
        for color in [
            [0.63, 0.06, 0.05],
            [0.14, 0.45, 0.09],
            [0.2, 0.3, 0.8],
            [0.5; 3],
        ] {
            let spectrum = curves.reflectance(&parameter("rgb", &color)).unwrap();
            assert_close(rgb(&curves, &spectrum, true), color, 0.005);
        }
    }

    #[test]
    fn equal_largest_components_pick_one_table() {
        let mut curves = Curves::new();
        for color in [[0.5, 0.5, 0.2], [0.2, 0.5, 0.5], [0.5, 0.2, 0.5]] {
            let spectrum = curves.reflectance(&parameter("rgb", &color)).unwrap();
            assert_close(rgb(&curves, &spectrum, true), color, 0.005);
        }
    }

    #[test]
    fn black_and_white_stay_finite() {
        let mut curves = Curves::new();
        for (color, expected) in [([0.; 3], 0.), ([1.; 3], 1.), ([-1.; 3], 0.), ([7.; 3], 1.)] {
            let spectrum = curves.reflectance(&parameter("rgb", &color)).unwrap();
            assert!(spectrum.coefficients.iter().all(|c| c.is_finite()));
            for i in 0..SAMPLES {
                assert!(
                    (curves.value(&spectrum, i) - expected).abs() < 1e-3,
                    "{color:?}"
                );
            }
        }
    }

    #[test]
    fn an_unset_light_has_unit_luminance() {
        let mut curves = Curves::new();
        let light = curves.illuminant(None).unwrap();
        assert!((curves.luminance(&light) - 1.).abs() < 1e-5);
    }

    #[test]
    fn a_bright_rgb_light_keeps_its_scale() {
        let mut curves = Curves::new();
        let light = curves
            .illuminant(Some(&parameter("rgb", &[12., 10., 8.])))
            .unwrap();
        assert_close(rgb(&curves, &light, false), [12., 10., 8.], 0.04);
        // A black light is black, not NaN.
        let dark = curves
            .illuminant(Some(&parameter("rgb", &[0.; 3])))
            .unwrap();
        assert_eq!(curves.luminance(&dark), 0.);
    }

    #[test]
    fn a_blackbody_light_has_unit_luminance() {
        let mut curves = Curves::new();
        let light = curves
            .illuminant(Some(&parameter("blackbody", &[3000.])))
            .unwrap();
        assert!((curves.luminance(&light) - 1.).abs() < 1e-4);
        assert!(curves.value(&light, 700 - 360) > curves.value(&light, 450 - 360));
        assert!(
            curves
                .reflectance(&parameter("blackbody", &[3000.]))
                .is_err()
        );
    }

    #[test]
    fn pairs_and_constants_are_read() {
        let mut curves = Curves::new();
        let ramp = curves
            .reflectance(&parameter("spectrum", &[400., 0.2, 500., 0.6, 600., 2.]))
            .unwrap();
        // Zero outside, linear between, and no more than all light reflected.
        for (nm, expected) in [(399, 0.), (400, 0.2), (450, 0.4), (600, 1.), (601, 0.)] {
            assert!(
                (curves.value(&ramp, nm - 360) - expected).abs() < 1e-6,
                "{nm}"
            );
        }
        let grey = curves.reflectance(&parameter("spectrum", &[0.25])).unwrap();
        assert!((curves.value(&grey, 7) - 0.25).abs() < 1e-7);
        assert!(
            curves
                .reflectance(&parameter("spectrum", &[400., 1., 500.]))
                .is_err()
        );
        assert!(
            curves
                .reflectance(&parameter("spectrum", &[500., 1., 400., 1.]))
                .is_err()
        );
        assert!(curves.reflectance(&parameter("rgb", &[0.5])).is_err());
    }

    #[test]
    fn a_truncated_spectrum_is_refused() {
        let mut long = parameter("spectrum", &[400., 1., 500., 1.]);
        long.truncated = true;
        assert!(
            Curves::new()
                .reflectance(&long)
                .unwrap_err()
                .contains("\"L\"")
        );
    }

    #[test]
    fn named_spectra_are_looked_up() {
        let mut named = parameter("spectrum", &[]);
        named.texts = vec!["metal-Cu-k".into()];
        assert!(Curves::new().reflectance(&named).is_ok());
        named.texts = vec!["no-such-curve".into()];
        let reason = Curves::new().illuminant(Some(&named)).unwrap_err();
        assert!(reason.contains("no-such-curve"), "{reason}");
    }

    #[test]
    fn an_unbounded_rgb_keeps_its_scale() {
        let mut curves = Curves::new();
        let color = [1.65, 0.88, 0.52];
        let spectrum = curves.unbounded(&parameter("rgb", &color)).unwrap();
        assert!(spectrum.coefficients.iter().all(|c| c.is_finite()));
        assert_close(rgb(&curves, &spectrum, true), color, 0.01);
        let black = curves.unbounded(&parameter("rgb", &[0.; 3])).unwrap();
        assert_eq!(curves.value(&black, 200), 0.);
        // Not cut at 1, unlike a reflectance.
        let k = curves.unbounded(&parameter("spectrum", &[300., 3., 900., 3.]));
        assert!((curves.value(&k.unwrap(), 200) - 3.).abs() < 1e-6);
    }

    #[test]
    fn an_index_of_refraction_defaults_like_pbrt() {
        let mut curves = Curves::new();
        for unset in [
            None,
            Some(parameter("float", &[0.])),
            Some(parameter("spectrum", &[0.])),
        ] {
            let eta = curves.index_of_refraction(unset.as_ref()).unwrap();
            assert!(eta.is_constant());
            assert!((curves.value(&eta, 200) - 1.5).abs() < 1e-6, "{unset:?}");
        }
        let water = curves.index_of_refraction(Some(&parameter("float", &[1.33])));
        let water = water.unwrap();
        assert!(water.is_constant());
        assert!((curves.value(&water, 200) - 1.33).abs() < 1e-6);
        // Air at the wavelengths the curve leaves out.
        let some = parameter("spectrum", &[500., 1.5, 600., 1.6]);
        let some = curves.index_of_refraction(Some(&some)).unwrap();
        assert!(!some.is_constant());
        for (nm, expected) in [(499, 1.), (550, 1.55), (601, 1.)] {
            assert!(
                (curves.value(&some, nm - 360) - expected).abs() < 1e-6,
                "{nm}"
            );
        }
    }

    #[test]
    fn a_glass_name_disperses() {
        let mut named = parameter("spectrum", &[]);
        named.texts = vec!["glass-F11".into()];
        let mut curves = Curves::new();
        let eta = curves.index_of_refraction(Some(&named)).unwrap();
        assert!(!eta.is_constant());
        assert!(curves.value(&eta, 450 - 360) > curves.value(&eta, 650 - 360) + 0.01);
    }

    #[test]
    fn the_same_curve_is_stored_once() {
        let mut curves = Curves::new();
        for _ in 0..2 {
            curves
                .reflectance(&parameter("spectrum", &[400., 0.2, 700., 0.6]))
                .unwrap();
        }
        assert_eq!(curves.samples.len(), 6);
    }
}
