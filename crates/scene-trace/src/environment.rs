//! The image of an `infinite` light, and a table to pick directions from.
use crate::images::{self, Image, add, capped, shares};
use crate::lights::alias_table;
use wgpu::TextureFormat;

/// The longest side of the table; it needs less detail than the image.
const TABLE_EDGE: u32 = 1024;
/// The largest half float.
const HALF_MAX: f32 = 65504.;

/// `SkyCell` in light.wgsl: an alias table's entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct SkyCell {
    pub threshold: f32,
    pub alias: u32,
    /// The cell's probability times the number of cells.
    pub share: f32,
}

#[derive(Debug)]
pub(crate) struct Sky {
    pub image: Image,
    pub cells: Vec<SkyCell>,
    /// Columns and rows of `cells`.
    pub size: [u32; 2],
    /// What to multiply the texels by.
    pub factor: f64,
}

/// Read an image as pbrt does for a light: floats are linear, the rest is
/// sRGB. `edge` is the longest side to keep.
pub(crate) fn read(bytes: &[u8], edge: u32) -> Result<Sky, String> {
    let (source, _) = images::header(bytes)?;
    let picture = images::decode(bytes)?;
    if [picture.width(), picture.height()] != source {
        return Err("it is not the size its header says".into());
    }
    let encoding = match picture.color() {
        image::ColorType::Rgb32F | image::ColorType::Rgba32F => images::Encoding::Linear,
        _ => images::Encoding::Srgb,
    };
    let size = capped(source, edge);
    let mut texels = shrink(source, size, |y| {
        let row = picture.crop_imm(0, y, source[0], 1).into_rgba32f();
        let light = |v: f32| {
            let v = encoding.linear(v);
            if v.is_finite() { v.max(0.) } else { 0. }
        };
        row.pixels()
            .map(|p| [light(p[0]), light(p[1]), light(p[2]), 1.])
            .collect()
    });
    drop_brightness_to_half(&mut texels).map(|factor| {
        let table = capped(size, TABLE_EDGE);
        let columns = size[0] as usize;
        let means = shrink(size, table, |y| {
            let row = &texels[y as usize * columns..][..columns];
            row.iter()
                .map(|[r, g, b, _]| [(r + g + b) / 3., 0., 0., 0.])
                .collect()
        });
        let half = |v: &f32| half::f16::from_f32(*v).to_le_bytes();
        Sky {
            image: Image {
                size,
                format: TextureFormat::Rgba16Float,
                texels: texels.as_flattened().iter().flat_map(half).collect(),
                key: None,
            },
            cells: cells(means.into_iter().map(|v| f64::from(v[0])).collect()),
            size: table,
            factor,
        }
    })
}

/// Fit the colors into half floats; returns what they were divided by.
fn drop_brightness_to_half(texels: &mut [[f32; 4]]) -> Result<f64, String> {
    let colors = || texels.iter().flat_map(|v| &v[..3]);
    let brightest = colors().copied().fold(0., f32::max);
    if brightest == 0. {
        return Err("its image is black".into());
    }
    let factor = (brightest / HALF_MAX).max(1.);
    if factor > 1. {
        for texel in texels {
            *texel = texel.map(|v| v / factor);
        }
    }
    Ok(factor.into())
}

fn shrink(source: [u32; 2], target: [u32; 2], row: impl Fn(u32) -> Vec<[f32; 4]>) -> Vec<[f32; 4]> {
    let columns = target[0] as usize;
    let mut out = vec![[0.; 4]; columns * target[1] as usize];
    for y in 0..source[1] {
        let mut shrunk = vec![[0.; 4]; columns];
        for (x, value) in (0..).zip(row(y)) {
            for (column, share) in shares(x, source[0], target[0]) {
                add(&mut shrunk[column], share, value);
            }
        }
        for (line, share) in shares(y, source[1], target[1]) {
            for (sum, value) in out[line * columns..].iter_mut().zip(&shrunk) {
                add(sum, share, *value);
            }
        }
    }
    out
}

/// As pbrt, prefer only what is brighter than average: rays that scatter find
/// the rest.
fn cells(means: Vec<f64>) -> Vec<SkyCell> {
    let average = means.iter().sum::<f64>() / means.len() as f64;
    let mut weights: Vec<_> = means.iter().map(|v| (v - average).max(0.)).collect();
    let mut total: f64 = weights.iter().sum();
    // Even, but for rounding.
    if total <= 1e-6 * average * means.len() as f64 {
        weights.fill(1.);
        total = means.len() as f64;
    }
    let count = weights.len() as f64;
    let shares = weights.iter().map(|w| (w * count / total) as f32);
    let table = alias_table(&weights);
    let entries = table.into_iter().zip(shares);
    entries
        .map(|((threshold, alias), share)| SkyCell {
            threshold,
            alias,
            share,
        })
        .collect()
}

pub(crate) fn is_larger(bytes: &[u8], edge: u32) -> bool {
    images::header(bytes).is_ok_and(|(size, _)| size.iter().any(|v| *v > edge))
}

/// Whether an OpenEXR file names other primaries than sRGB's.
pub(crate) fn has_foreign_colors(bytes: &[u8]) -> bool {
    const SRGB: [f32; 8] = [0.64, 0.33, 0.3, 0.6, 0.15, 0.06, 0.3127, 0.329];
    let name = b"chromaticities\0chromaticities\0";
    let header = &bytes[..bytes.len().min(1 << 16)];
    let found = header.windows(name.len()).position(|part| part == name);
    // After the name, the size of the value: 32 bytes.
    let value = found.and_then(|at| header.get(at + name.len() + 4..)?.get(..32));
    bytes.starts_with(b"\x76\x2f\x31\x01")
        && value.is_some_and(|value| {
            let values = value
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| f32::from_le_bytes(*v));
            values.zip(SRGB).any(|(v, srgb)| (v - srgb).abs() >= 2e-3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat};

    fn exr(size: [u32; 2], texel: impl Fn(u32, u32) -> [f32; 3]) -> Vec<u8> {
        let picture = image::Rgb32FImage::from_fn(size[0], size[1], |x, y| image::Rgb(texel(x, y)));
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb32F(picture)
            .write_to(&mut bytes, ImageFormat::OpenExr)
            .unwrap();
        bytes.into_inner()
    }

    fn texels(sky: &Sky) -> Vec<f64> {
        let values = sky.image.texels.as_chunks::<2>().0;
        let values = values.iter().map(|v| half::f16::from_le_bytes(*v).to_f64());
        values.map(|v| v * sky.factor).collect()
    }

    #[test]
    fn the_table_prefers_what_is_brighter_than_average() {
        let lamp = |x, y| [if (x, y) == (2, 1) { 5. } else { 0.5 }; 3];
        let sky = read(&exr([4, 4], lamp), 4096).unwrap();
        for (index, cell) in sky.cells.iter().enumerate() {
            let expected = if index == 6 { 16. } else { 0. };
            assert!((cell.share - expected).abs() < 1e-4, "{index}: {cell:?}");
        }
        let sky = read(&exr([4, 4], |_, _| [0.3; 3]), 4096).unwrap();
        assert!(sky.cells.iter().all(|cell| cell.share == 1.));
        assert_eq!(sky.size, [4, 4]);
    }

    #[test]
    fn a_sun_beyond_half_floats_is_kept() {
        let sun = |x, _| [if x == 0 { 1e6 } else { 1e3 }; 3];
        let texels = texels(&read(&exr([2, 1], sun), 4096).unwrap());
        assert!((texels[0] / 1e6 - 1.).abs() < 1e-3, "{texels:?}");
        assert!((texels[4] / 1e3 - 1.).abs() < 1e-3, "{texels:?}");
    }

    #[test]
    fn a_big_sky_shrinks_and_keeps_its_light() {
        let sky = read(&exr([5, 5], |x, y| [(x * y) as f32; 3]), 2).unwrap();
        assert_eq!(sky.image.size, [2, 2]);
        let texels = texels(&sky);
        let mean = texels.iter().step_by(4).sum::<f64>() / 4.;
        assert!((mean - 4.).abs() < 0.01, "{mean}");
    }

    #[test]
    fn broken_and_black_skies_are_refused() {
        let mut cut = exr([64, 64], |_, _| [1.; 3]);
        cut.truncate(400);
        assert!(read(&cut, 4096).is_err());
        assert!(read(&exr([2, 2], |_, _| [0.; 3]), 4096).is_err());
    }

    #[test]
    fn a_foreign_color_space_is_noticed() {
        let file = |red: f32| {
            let mut bytes = b"\x76\x2f\x31\x01....chromaticities\0chromaticities\0".to_vec();
            bytes.extend(32u32.to_le_bytes());
            for v in [red, 0.33, 0.3, 0.6, 0.15, 0.06, 0.3127, 0.329] {
                bytes.extend(v.to_le_bytes());
            }
            bytes
        };
        assert!(!has_foreign_colors(&file(0.64)));
        assert!(has_foreign_colors(&file(0.708)));
        assert!(!has_foreign_colors(&exr([1, 1], |_, _| [1.; 3])));
        assert!(!has_foreign_colors(b"\x89PNG"));
    }
}
