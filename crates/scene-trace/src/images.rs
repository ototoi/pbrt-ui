//! Texture images, decoded the way pbrt reads them and sized to fit the GPU.
use crate::device::Gpu;
use crate::lights::is_true;
use crate::scene::{Blobs, TraceNote};
use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, codecs};
use protocol::geometry::TextureRecord;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use wgpu::TextureFormat;

/// What an image is read for, which decides the channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Use {
    Color,
    Float,
    /// One of the four, as a number.
    Channel(u8),
    /// 1 where the alpha is at least this many ten-thousandths, else 0.
    Mask(u16),
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Encoding {
    Linear,
    Srgb,
    Gamma(f32),
}

impl Encoding {
    pub(crate) fn linear(self, encoded: f32) -> f32 {
        match self {
            Self::Linear => encoded,
            Self::Srgb if encoded <= 0.04045 => encoded / 12.92,
            Self::Srgb => ((encoded + 0.055) / 1.055).powf(2.4),
            Self::Gamma(gamma) => encoded.powf(gamma),
        }
    }
}

/// pbrt's rules: `encoding`, else `gamma`, else sRGB for a `.png` and linear
/// for the rest.
pub(crate) fn encoding(record: &TextureRecord) -> Result<Encoding, String> {
    let find = |name: &str| record.parameters.iter().find(|p| p.matches(name));
    let text = |name: &str| find(name).and_then(|p| p.texts.first());
    let gamma = |value: f64| {
        let gamma = value as f32;
        (gamma > 0. && gamma.is_finite()).then_some(Encoding::Gamma(gamma))
    };
    if let Some(name) = text("encoding").filter(|name| !name.is_empty()) {
        let known = match name.split_whitespace().collect::<Vec<_>>()[..] {
            ["linear"] => Some(Encoding::Linear),
            ["sRGB" | "srgb"] => Some(Encoding::Srgb),
            ["gamma", value] => value.parse().ok().and_then(gamma),
            _ => None,
        };
        return known.ok_or_else(|| format!("encoding \"{name}\" is not known"));
    }
    Ok(match find("gamma") {
        Some(parameter) if parameter.value_type == "bool" => {
            if is_true(parameter) {
                Encoding::Srgb
            } else {
                Encoding::Linear
            }
        }
        Some(parameter) => {
            let value = parameter.floats.first().copied();
            let known = value.and_then(gamma);
            known.ok_or("\"gamma\" is not a number above 0")?
        }
        None => {
            let extension = text("filename").and_then(|name| Path::new(name).extension());
            if extension.is_some_and(|extension| extension == "png") {
                Encoding::Srgb
            } else {
                Encoding::Linear
            }
        }
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageLimits {
    pub count: u32,
    /// The longest side to start from; halved until all images fit in `bytes`.
    pub edge: u32,
    pub bytes: u64,
}

/// Images on the GPU, by `Image::key`.
pub(crate) type Kept = BTreeMap<String, wgpu::TextureView>;

/// One texture's level 0, tightly packed.
#[derive(Debug, PartialEq)]
pub(crate) struct Image {
    pub size: [u32; 2],
    pub format: TextureFormat,
    /// Empty when `Kept` has it.
    pub texels: Vec<u8>,
    /// Names the content; without one it is not kept for the next scene.
    pub key: Option<String>,
}

impl Image {
    fn plain(texel: [u8; 4]) -> Self {
        Self {
            size: [1, 1],
            format: TextureFormat::Rgba8Unorm,
            texels: texel.to_vec(),
            key: None,
        }
    }
}

struct Source<'a> {
    name: String,
    bytes: &'a [u8],
    encoding: Encoding,
    usage: Use,
    size: [u32; 2],
    /// What the whole file takes once decoded.
    decoded_bytes: u64,
    format: TextureFormat,
}

/// The images asked for so far, decoded only by `finish`.
pub(crate) struct Images<'a> {
    blobs: &'a Blobs<'a>,
    limits: ImageLimits,
    sources: Vec<Source<'a>>,
    /// Those that need no decoding.
    pub kept: Option<&'a Kept>,
}

impl<'a> Images<'a> {
    /// The bytes of a file of the package.
    pub(crate) fn file(&self, blob: &str) -> Option<&'a [u8]> {
        self.blobs.get(blob).copied()
    }

    pub(crate) fn new(blobs: &'a Blobs<'a>, limits: ImageLimits) -> Self {
        Self {
            blobs,
            limits,
            sources: Vec::new(),
            kept: None,
        }
    }

    /// The image's index in the binding array; the same bytes, use and encoding
    /// share one, since textures often name the same file. Reads the header
    /// only.
    pub(crate) fn add(
        &mut self,
        blob: &str,
        encoding: Encoding,
        usage: Use,
    ) -> Result<u32, String> {
        let bytes = self.file(blob).ok_or("its image could not be read")?;
        let known = self.sources.iter().position(|s| {
            s.encoding == encoding
                && s.usage == usage
                && (std::ptr::eq(s.bytes, bytes) || s.bytes == bytes)
        });
        if let Some(index) = known {
            return Ok(index as u32);
        }
        if self.sources.len() as u64 >= self.limits.count.into() {
            return Err("the scene has too many images for the GPU".into());
        }
        let (size, color) = header(bytes)?;
        if usage == Use::Normal && color.channel_count() < 3 {
            return Err("its image has fewer than three channels".into());
        }
        self.sources.push(Source {
            name: blob.into(),
            bytes,
            encoding,
            usage,
            size,
            decoded_bytes: size.map(u64::from).iter().product::<u64>()
                * u64::from(color.bytes_per_pixel()),
            format: format(color, encoding, usage),
        });
        Ok(self.sources.len() as u32 - 1)
    }

    /// Decode, shrink to fit and note what was changed.
    pub(crate) fn finish(self, notes: &mut Vec<TraceNote>) -> Vec<Image> {
        let edge = self.fitting_edge();
        let mut note = |message: String| {
            notes.push(TraceNote {
                pick_id: None,
                message,
            })
        };
        if self.sources.iter().any(|s| capped(s.size, edge) != s.size) {
            note(format!("textures are shown at up to {edge} pixels"));
        }
        let largest = self.sources.iter().map(|s| s.decoded_bytes).max();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = decoders(threads, largest.unwrap_or(0));
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(source) = self.sources.get(index) else {
                    return done;
                };
                done.push((index, self.image(source, edge)));
            }
        };
        let mut decoded: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            let done = workers.into_iter().map(|w| w.join().expect("decoding"));
            done.flatten().collect()
        });
        decoded.sort_by_key(|(index, _)| *index);
        let sources = self.sources.iter();
        sources
            .zip(decoded)
            .map(|(source, (_, image))| {
                image.unwrap_or_else(|reason| {
                    note(format!("{} is shown plain: {reason}", source.title()));
                    Image::plain(match source.usage {
                        Use::Normal => [128, 128, 255, 255],
                        // As alpha, it keeps the shape.
                        Use::Float | Use::Channel(_) | Use::Mask(_) => [255; 4],
                        Use::Color => [128; 4],
                    })
                })
            })
            .collect()
    }

    /// Decoded, unless the GPU still has it.
    fn image(&self, source: &Source, edge: u32) -> Result<Image, String> {
        let size = capped(source.size, edge);
        // Of the bytes: the hash a manifest records may be out of date.
        let mut hasher = DefaultHasher::new();
        source.bytes.hash(&mut hasher);
        let (hash, length) = (hasher.finish(), source.bytes.len());
        let (encoding, usage) = (source.encoding, source.usage);
        let key = format!("{hash:x} {length} {encoding:?} {usage:?} {size:?}");
        let mut image = if self.kept.is_some_and(|kept| kept.contains_key(&key)) {
            Image {
                size,
                format: source.format,
                texels: Vec::new(),
                key: None,
            }
        } else {
            source.decode(edge)?
        };
        image.key = Some(key);
        Ok(image)
    }

    fn fitting_edge(&self) -> u32 {
        let mut edge = self.limits.edge;
        let bytes = |edge| -> u64 {
            let sources = self.sources.iter();
            sources
                .map(|s| {
                    let [width, height] = capped(s.size, edge).map(u64::from);
                    width * height * texel_bytes(s.format)
                })
                .sum()
        };
        while edge > 1 && bytes(edge) > self.limits.bytes {
            edge /= 2;
        }
        edge
    }
}

impl Source<'_> {
    /// The file, as notes name it.
    fn title(&self) -> String {
        format!("image \"{}\"", self.name)
    }

    fn decode(&self, edge: u32) -> Result<Image, String> {
        let picture = decode(self.bytes)?;
        if [picture.width(), picture.height()] != self.size {
            return Err("it is not the size its header says".into());
        }
        let size = capped(self.size, edge);
        let is_byte = matches!(
            self.format,
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
        );
        if is_byte && size == self.size {
            return Ok(Image {
                size,
                format: self.format,
                texels: picture.into_rgba8().into_raw(),
                key: None,
            });
        }
        let encoding = match picture.color() {
            // Light, not a picture of it.
            ColorType::Rgb32F | ColorType::Rgba32F => Encoding::Linear,
            _ if self.usage == Use::Normal => Encoding::Linear,
            _ => self.encoding,
        };
        let [width, height] = self.size;
        // By rows: a whole image as f32 may take gigabytes.
        let row = |y| picture.crop_imm(0, y, width, 1).into_rgba32f();
        let transparent = self.usage == Use::Float
            && picture.color().channel_count() == 4
            && (0..height).any(|y| row(y).pixels().any(|p| p[3] != 1.));
        let columns = size[0] as usize;
        let mut linear = vec![[0f32; 4]; columns * size[1] as usize];
        for y in 0..height {
            let mut shrunk = vec![[0f32; 4]; columns];
            for (x, pixel) in (0..).zip(row(y).pixels()) {
                let [r, g, b, a] = pixel.0.map(|v| encoding.linear(v));
                let value = match self.usage {
                    Use::Float if transparent => [a; 4],
                    Use::Float => [(r + g + b) / 3.; 4],
                    Use::Channel(channel) => [[r, g, b, a][usize::from(channel)]; 4],
                    Use::Mask(least) => {
                        [f32::from(u8::from(pixel.0[3] >= f32::from(least) / 10_000.)); 4]
                    }
                    _ => [r, g, b, 1.],
                };
                // What a half float holds.
                let value = value.map(|v| v.min(65504.));
                for (column, share) in shares(x, width, size[0]) {
                    add(&mut shrunk[column], share, value);
                }
            }
            for (line, share) in shares(y, height, size[1]) {
                for (sum, value) in linear[line * columns..].iter_mut().zip(&shrunk) {
                    add(sum, share, *value);
                }
            }
        }
        let byte = |v: f32| (v * 255.).round() as u8;
        let half = |v: f32| half::f16::from_f32(v).to_le_bytes();
        let values = linear.into_flattened();
        let texels = match self.format {
            TextureFormat::R8Unorm => values.iter().step_by(4).map(|v| byte(*v)).collect(),
            TextureFormat::R16Float => values.iter().step_by(4).flat_map(|v| half(*v)).collect(),
            TextureFormat::Rgba8Unorm => values.into_iter().map(byte).collect(),
            // Alpha is 1 in either encoding.
            TextureFormat::Rgba8UnormSrgb => values.into_iter().map(srgb_byte).collect(),
            _ => values.into_iter().flat_map(half).collect(),
        };
        Ok(Image {
            size,
            format: self.format,
            texels,
            key: None,
        })
    }
}

/// How many images to decode at once, the largest taking `bytes`: together at
/// most 2 GiB, unless one alone takes more.
fn decoders(threads: usize, bytes: u64) -> usize {
    let fitting = (2 << 30) / bytes.max(1);
    threads.min(fitting.clamp(1, 8) as usize)
}

/// The pixels, out of `target`, that pixel `at` of `source` falls on, and how
/// much of each it covers. `target` is at most `source`.
pub(crate) fn shares(at: u32, source: u32, target: u32) -> impl Iterator<Item = (usize, f32)> {
    let [at, source, target] = [at, source, target].map(u64::from);
    // In units of 1 / (source * target) of the whole side.
    let start = at * target;
    let end = start + target;
    let first = start / source;
    let middle = end.min((first + 1) * source);
    [(first, middle - start), (first + 1, end - middle)]
        .into_iter()
        .filter(|(_, covered)| *covered > 0)
        .map(move |(index, covered)| (index as usize, covered as f32 / source as f32))
}

pub(crate) fn add(sum: &mut [f32; 4], share: f32, value: [f32; 4]) {
    for (sum, value) in sum.iter_mut().zip(value) {
        *sum += share * value;
    }
}

/// `size` with its longer side at most `edge`.
pub(crate) fn capped(size: [u32; 2], edge: u32) -> [u32; 2] {
    let longest = size[0].max(size[1]);
    if longest <= edge {
        return size;
    }
    size.map(|v| ((u64::from(v) * u64::from(edge) / u64::from(longest)) as u32).max(1))
}

/// Put `images` on the GPU, in order, but for those in `kept`; one stands in
/// when there are none.
pub(crate) fn upload(
    gpu: &Gpu,
    images: &[Image],
    kept: &Kept,
) -> Result<Vec<wgpu::TextureView>, String> {
    let nothing = [Image::plain([0; 4])];
    let images = if images.is_empty() { &nothing } else { images };
    let mut waiting = 0;
    let mut views = Vec::with_capacity(images.len());
    for image in images {
        if image.texels.is_empty() {
            let view = image.key.as_ref().and_then(|key| kept.get(key));
            views.push(view.ok_or("an image was not kept")?.clone());
            continue;
        }
        let [width, height] = image.size;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene-trace-image"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: image.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * texel_bytes(image.format) as u32),
            rows_per_image: None,
        };
        let size = texture.size();
        gpu.queue
            .write_texture(texture.as_image_copy(), &image.texels, layout, size);
        views.push(texture.create_view(&Default::default()));
        waiting += image.texels.len();
        // Each write holds a copy until it has run.
        if waiting > 128 << 20 {
            gpu.queue.submit([]);
            gpu.wait()?;
            waiting = 0;
        }
    }
    Ok(views)
}

fn format(color: ColorType, encoding: Encoding, usage: Use) -> TextureFormat {
    let bytes = matches!(
        color,
        ColorType::L8 | ColorType::La8 | ColorType::Rgb8 | ColorType::Rgba8
    );
    match (usage, encoding) {
        (Use::Color, Encoding::Srgb) if bytes => TextureFormat::Rgba8UnormSrgb,
        (Use::Color, Encoding::Linear) if bytes => TextureFormat::Rgba8Unorm,
        (Use::Normal, _) if bytes => TextureFormat::Rgba8Unorm,
        (Use::Mask(_), _) => TextureFormat::R8Unorm,
        (Use::Float | Use::Channel(_), Encoding::Linear) if bytes => TextureFormat::R8Unorm,
        (Use::Float | Use::Channel(_), _) => TextureFormat::R16Float,
        _ => TextureFormat::Rgba16Float,
    }
}

fn texel_bytes(format: TextureFormat) -> u64 {
    format.block_copy_size(None).expect("a color format").into()
}

/// `image` reads Radiance files as bytes, cut off at 1.
fn is_radiance(bytes: &[u8]) -> bool {
    bytes.starts_with(b"#?")
}

fn format_of(bytes: &[u8]) -> ImageFormat {
    // Only TGA has nothing to recognize it by.
    image::guess_format(bytes).unwrap_or(ImageFormat::Tga)
}

/// The size and channels, without decoding the pixels.
pub(crate) fn header(bytes: &[u8]) -> Result<([u32; 2], ColorType), String> {
    fn read<'a, D: ImageDecoder<'a>>(
        decoder: image::ImageResult<D>,
    ) -> Result<([u32; 2], ColorType), String> {
        let decoder = decoder.map_err(unreadable)?;
        let (width, height) = decoder.dimensions();
        // scene-view's limit.
        if ![width, height].iter().all(|v| (1..=16_384).contains(v)) {
            return Err(format!("its image is {width} x {height} pixels"));
        }
        Ok(([width, height], decoder.color_type()))
    }
    let file = Cursor::new(bytes);
    if is_radiance(bytes) {
        let (size, _) = read(codecs::hdr::HdrAdapter::new(file))?;
        return Ok((size, ColorType::Rgb32F));
    }
    match format_of(bytes) {
        ImageFormat::Png => read(codecs::png::PngDecoder::new(file)),
        ImageFormat::Jpeg => read(codecs::jpeg::JpegDecoder::new(file)),
        ImageFormat::OpenExr => read(codecs::openexr::OpenExrDecoder::new(file)),
        ImageFormat::Tga => read(codecs::tga::TgaDecoder::new(file)),
        ImageFormat::Bmp => read(codecs::bmp::BmpDecoder::new(file)),
        ImageFormat::Tiff => read(codecs::tiff::TiffDecoder::new(file)),
        ImageFormat::Gif => read(codecs::gif::GifDecoder::new(file)),
        ImageFormat::WebP => read(codecs::webp::WebPDecoder::new(file)),
        ImageFormat::Pnm => read(codecs::pnm::PnmDecoder::new(file)),
        ImageFormat::Qoi => read(codecs::qoi::QoiDecoder::new(file)),
        other => Err(format!("{other:?} images are not supported")),
    }
}

pub(crate) fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    if !is_radiance(bytes) {
        return image::load_from_memory_with_format(bytes, format_of(bytes)).map_err(unreadable);
    }
    let decoder = codecs::hdr::HdrDecoder::new(Cursor::new(bytes)).map_err(unreadable)?;
    let size = decoder.metadata();
    let pixels = decoder.read_image_hdr().map_err(unreadable)?;
    let values = pixels.into_iter().flat_map(|pixel| pixel.0).collect();
    image::Rgb32FImage::from_raw(size.width, size.height, values)
        .map(DynamicImage::ImageRgb32F)
        .ok_or_else(|| "its image is incomplete".into())
}

fn unreadable(error: image::ImageError) -> String {
    format!("its image could not be read ({error})")
}

fn srgb_byte(linear: f32) -> u8 {
    let v = linear.clamp(0., 1.);
    let encoded = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (encoded * 255.).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::borrowed;
    use protocol::geometry::PreviewParameter;
    use std::collections::BTreeMap;

    const ROOM: ImageLimits = ImageLimits {
        count: 100,
        edge: 2048,
        bytes: 1 << 30,
    };

    fn png(image: impl Into<DynamicImage>) -> Vec<u8> {
        encoded(image, ImageFormat::Png)
    }

    fn encoded(image: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.into().write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    fn rgba(size: [u32; 2], pixels: &[[u8; 4]]) -> Vec<u8> {
        let pixels = pixels.concat();
        png(image::RgbaImage::from_raw(size[0], size[1], pixels).unwrap())
    }

    /// `picture` read alone, without notes.
    fn read(picture: Vec<u8>, encoding: Encoding, usage: Use) -> Result<Image, String> {
        let blobs = BTreeMap::from([("a".to_owned(), picture)]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ROOM);
        assert_eq!(images.add("a", encoding, usage)?, 0);
        let mut notes = Vec::new();
        let mut images = images.finish(&mut notes);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(images.len(), 1);
        Ok(images.remove(0))
    }

    /// What the shader gets from each texel: linear, one or three channels.
    fn texels(image: &Image) -> Vec<Vec<f32>> {
        let byte = |v: &u8| f32::from(*v) / 255.;
        let half = |v: &[u8]| half::f16::from_le_bytes([v[0], v[1]]).to_f32();
        let rgb = |mut v: Vec<f32>| {
            v.truncate(3);
            v
        };
        let texels = &image.texels;
        let out: Vec<Vec<f32>> = match image.format {
            TextureFormat::R8Unorm => texels.iter().map(|v| vec![byte(v)]).collect(),
            TextureFormat::R16Float => texels.chunks(2).map(|v| vec![half(v)]).collect(),
            TextureFormat::Rgba8Unorm => texels
                .chunks(4)
                .map(|t| rgb(t.iter().map(byte).collect()))
                .collect(),
            TextureFormat::Rgba8UnormSrgb => texels
                .chunks(4)
                .map(|t| rgb(t.iter().map(|v| Encoding::Srgb.linear(byte(v))).collect()))
                .collect(),
            TextureFormat::Rgba16Float => texels
                .chunks(8)
                .map(|t| rgb(t.chunks(2).map(half).collect()))
                .collect(),
            other => panic!("{other:?}"),
        };
        assert_eq!(out.len() as u32, image.size[0] * image.size[1]);
        out
    }

    fn assert_near(actual: &[f32], expected: &[f32], what: &str) {
        assert_eq!(actual.len(), expected.len(), "{what}");
        for (a, e) in actual.iter().zip(expected) {
            let near = (a - e).abs() < 1. / 255.;
            assert!(near, "{what}: {actual:?} is not {expected:?}");
        }
    }

    #[test]
    fn channels_and_masks_become_numbers() {
        let picture =
            image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 40, 50, 60, 70, 128]).unwrap();
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let blobs = Blobs::from([("p", &png[..])]);
        let mut images = Images::new(&blobs, crate::scene::tests::ROOM.images);
        for (usage, texels) in [
            (Use::Channel(1), [20, 60]),
            (Use::Channel(3), [40, 128]),
            // 128 is 0.50196.
            (Use::Mask(5019), [0, 255]),
            (Use::Mask(5020), [0, 0]),
            (Use::Mask(0), [255, 255]),
        ] {
            let index = images.add("p", Encoding::Linear, usage).unwrap() as usize;
            let image = images.sources[index].decode(4096).unwrap();
            assert_eq!(image.format, TextureFormat::R8Unorm, "{usage:?}");
            assert_eq!(image.texels, texels, "{usage:?}");
        }
    }

    #[test]
    fn channels_are_read_like_pbrt() {
        let one = |channels: &[u8]| {
            let data = channels.to_vec();
            match channels.len() {
                1 => png(image::GrayImage::from_raw(1, 1, data).unwrap()),
                2 => png(image::GrayAlphaImage::from_raw(1, 1, data).unwrap()),
                3 => png(image::RgbImage::from_raw(1, 1, data).unwrap()),
                _ => png(image::RgbaImage::from_raw(1, 1, data).unwrap()),
            }
        };
        let mean = |r: f32, g: f32, b: f32| (r + g + b) / 3.;
        for (channels, color, float, normal) in [
            (&[51][..], [51.; 3], 51., None),
            (&[51, 102], [51.; 3], 51., None),
            (
                &[255, 51, 0],
                [255., 51., 0.],
                mean(255., 51., 0.),
                Some([255., 51., 0.]),
            ),
            (
                &[255, 51, 0, 255],
                [255., 51., 0.],
                mean(255., 51., 0.),
                Some([255., 51., 0.]),
            ),
            (&[255, 0, 0, 64], [255., 0., 0.], 64., Some([255., 0., 0.])),
        ] {
            let what = format!("{channels:?}");
            let read = |usage| read(one(channels), Encoding::Linear, usage);
            let texel = |image: Result<Image, String>| texels(&image.unwrap()).remove(0);
            let scaled = |v: [f32; 3]| v.map(|v| v / 255.);
            assert_near(&texel(read(Use::Color)), &scaled(color), &what);
            assert_near(&texel(read(Use::Float)), &[float / 255.], &what);
            match normal {
                Some(normal) => assert_near(&texel(read(Use::Normal)), &scaled(normal), &what),
                None => assert!(read(Use::Normal).unwrap_err().contains("channel")),
            }
        }
    }

    fn record(filename: &str, parameters: &[(&str, &str, &[f64], &str)]) -> TextureRecord {
        let parameter = |name: &str, value_type: &str, floats: &[f64], text: &str| {
            let texts = (!text.is_empty()).then(|| text.to_owned());
            PreviewParameter {
                name: name.into(),
                value_type: value_type.into(),
                floats: floats.to_vec(),
                texts: texts.into_iter().collect(),
                truncated: false,
            }
        };
        let mut all = vec![parameter("filename", "string", &[], filename)];
        for (name, value_type, floats, text) in parameters {
            all.push(parameter(name, value_type, floats, text));
        }
        TextureRecord {
            name: "t".into(),
            value_type: "spectrum".into(),
            implementation: "imagemap".into(),
            world_from_texture: [0.; 16],
            source: None,
            parameters: all,
        }
    }

    #[test]
    fn encodings_follow_the_file() {
        let of = |filename: &str, parameters: &[(&str, &str, &[f64], &str)]| {
            encoding(&record(filename, parameters))
        };
        assert_eq!(of("a.png", &[]), Ok(Encoding::Srgb));
        // pbrt compares the extension as it is written.
        for linear in ["a.exr", "a.tga", "a.jpg", "a.PNG", "png"] {
            assert_eq!(of(linear, &[]), Ok(Encoding::Linear), "{linear}");
        }
        for (text, expected) in [
            ("linear", Encoding::Linear),
            ("sRGB", Encoding::Srgb),
            ("gamma 2.2", Encoding::Gamma(2.2)),
        ] {
            let parameters = [
                ("encoding", "string", &[][..], text),
                ("gamma", "float", &[3.], ""),
            ];
            assert_eq!(of("a.png", &parameters), Ok(expected));
        }
        let gamma = |kind, floats: &[f64], text| of("a.png", &[("gamma", kind, floats, text)]);
        assert_eq!(gamma("float", &[1.], ""), Ok(Encoding::Gamma(1.)));
        for (floats, text, expected) in [
            (&[1.][..], "", Encoding::Srgb),
            (&[0.], "", Encoding::Linear),
            (&[], "true", Encoding::Srgb),
            (&[], "false", Encoding::Linear),
        ] {
            assert_eq!(gamma("bool", floats, text), Ok(expected));
        }
        for wrong in ["foo", "gamma", "gamma x", "gamma 0", "gamma 2 2"] {
            let reason = of("a.png", &[("encoding", "string", &[], wrong)]).unwrap_err();
            assert!(reason.contains(wrong), "{reason}");
        }
    }

    #[test]
    fn one_pixel_reads_the_same_in_every_encoding() {
        for (encoding, expected) in [
            (Encoding::Linear, [0.4, 0.8, 0.2]),
            (Encoding::Gamma(1.), [0.4, 0.8, 0.2]),
            (Encoding::Srgb, [0.13287, 0.60383, 0.03310]),
            (Encoding::Gamma(2.2), [0.13321, 0.61207, 0.02899]),
        ] {
            let what = format!("{encoding:?}");
            let picture = || rgba([1, 1], &[[102, 204, 51, 255]]);
            let color = read(picture(), encoding, Use::Color).unwrap();
            assert_near(&texels(&color)[0], &expected, &what);
            let float = read(picture(), encoding, Use::Float).unwrap();
            let mean = expected.iter().sum::<f32>() / 3.;
            assert_near(&texels(&float)[0], &[mean], &what);
            // A normal map is linear whatever it says.
            let normal = read(picture(), encoding, Use::Normal).unwrap();
            assert_near(&texels(&normal)[0], &[0.4, 0.8, 0.2], &what);
        }
    }

    #[test]
    fn wide_images_keep_their_precision() {
        let wide = image::ImageBuffer::from_raw(1, 1, vec![32768u16, 32768, 65535]).unwrap();
        let wide = png(DynamicImage::ImageRgb16(wide));
        let normal = read(wide, Encoding::Linear, Use::Normal).unwrap();
        assert_eq!(texels(&normal), [[0.5, 0.5, 1.]]);
        // Light beyond 1 stays, and no encoding applies to it.
        let light = image::ImageBuffer::from_raw(1, 1, vec![4f32, 0.5, 0.]).unwrap();
        let light = encoded(DynamicImage::ImageRgb32F(light), ImageFormat::OpenExr);
        let light = read(light, Encoding::Srgb, Use::Color).unwrap();
        assert_eq!(texels(&light), [[4., 0.5, 0.]]);
        let mut hdr = Vec::new();
        codecs::hdr::HdrEncoder::new(&mut hdr)
            .encode(&[image::Rgb([4f32, 0.5, 0.])], 1, 1)
            .unwrap();
        let hdr = read(hdr, Encoding::Srgb, Use::Color).unwrap();
        assert_near(&texels(&hdr)[0], &[4., 0.5, 0.], "hdr");
    }

    #[test]
    fn bright_images_stay_bright_and_finite() {
        let picture = |size, value: f32| {
            let values = vec![value; 3 * size as usize];
            let picture = image::ImageBuffer::from_raw(size, 1, values).unwrap();
            encoded(DynamicImage::ImageRgb32F(picture), ImageFormat::OpenExr)
        };
        let blobs = BTreeMap::from([("a".to_owned(), picture(4, 4.))]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ImageLimits { edge: 2, ..ROOM });
        for usage in [Use::Color, Use::Float] {
            images.add("a", Encoding::Linear, usage).unwrap();
        }
        for image in images.finish(&mut Vec::new()) {
            assert_eq!(image.size, [2, 1]);
            for texel in texels(&image) {
                assert!(texel.iter().all(|v| (v - 4.).abs() < 0.01), "{texel:?}");
            }
        }
        let image = read(picture(1, 1e6), Encoding::Linear, Use::Color).unwrap();
        assert_eq!(texels(&image), [[65504.; 3]]);
    }

    #[test]
    fn shrinking_averages_what_each_pixel_covers() {
        let row = [0, 90, 240].map(|v| [v, v, v, 255]);
        let blobs = BTreeMap::from([
            ("wide".to_owned(), rgba([3, 1], &row)),
            ("high".to_owned(), rgba([1, 3], &row)),
        ]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ImageLimits { edge: 2, ..ROOM });
        for name in ["wide", "high"] {
            images.add(name, Encoding::Linear, Use::Float).unwrap();
        }
        for image in images.finish(&mut Vec::new()) {
            assert_eq!(image.size[0] * image.size[1], 2);
            let texels = texels(&image).concat();
            assert_near(&texels, &[30. / 255., 190. / 255.], "shrunk");
        }
    }

    #[test]
    fn huge_images_are_decoded_a_few_at_a_time() {
        for (bytes, expected) in [(0, 8), (256 << 20, 8), (512 << 20, 4), (8 << 30, 1)] {
            assert_eq!(decoders(8, bytes), expected, "{bytes}");
        }
        assert_eq!(decoders(2, 0), 2);
    }

    /// As alpha, it must not make a shape vanish.
    #[test]
    fn a_broken_float_image_is_white() {
        let mut cut = plain([64, 64]);
        cut.truncate(60);
        let blobs = BTreeMap::from([("cut".to_owned(), cut)]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ROOM);
        images.add("cut", Encoding::Linear, Use::Float).unwrap();
        let mut notes = Vec::new();
        assert_eq!(texels(&images.finish(&mut notes)[0])[0][0], 1.);
        assert_eq!(notes.len(), 1);
    }

    /// Nothing at the start of a TGA file says that it is one.
    #[test]
    fn a_tga_is_read() {
        let picture = image::RgbImage::from_raw(1, 1, vec![51, 102, 204]).unwrap();
        let picture = encoded(picture, ImageFormat::Tga);
        let image = read(picture, Encoding::Linear, Use::Color).unwrap();
        assert_near(&texels(&image)[0], &[0.2, 0.4, 0.8], "tga");
    }

    #[test]
    fn an_encoding_also_curves_transparency() {
        let image = read(rgba([1, 1], &[[9, 9, 9, 128]]), Encoding::Srgb, Use::Float);
        assert_near(&texels(&image.unwrap())[0], &[0.2159], "alpha 128");
    }

    #[test]
    fn transparency_is_judged_for_the_whole_image() {
        let picture = [[0, 0, 0, 255], [0, 0, 0, 128], [0, 0, 0, 255], [0; 4]];
        let image = read(rgba([2, 2], &picture), Encoding::Linear, Use::Float).unwrap();
        for (actual, alpha) in texels(&image).iter().zip([1., 0.502, 1., 0.]) {
            assert_near(actual, &[alpha], "alpha");
        }
    }

    #[test]
    fn a_shared_image_is_stored_once() {
        let blobs = BTreeMap::from([
            ("a".to_owned(), rgba([1, 1], &[[1; 4]])),
            ("b".to_owned(), rgba([1, 1], &[[2; 4]])),
            ("a again".to_owned(), rgba([1, 1], &[[1; 4]])),
        ]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ROOM);
        let mut add = |name, encoding, usage| images.add(name, encoding, usage).unwrap();
        assert_eq!(add("a", Encoding::Srgb, Use::Color), 0);
        assert_eq!(add("a", Encoding::Linear, Use::Color), 1);
        assert_eq!(add("a", Encoding::Srgb, Use::Float), 2);
        assert_eq!(add("b", Encoding::Srgb, Use::Color), 3);
        assert_eq!(add("a", Encoding::Srgb, Use::Color), 0);
        // Two textures often read the same file.
        assert_eq!(add("a again", Encoding::Srgb, Use::Color), 0);
        assert_eq!(images.finish(&mut Vec::new()).len(), 4);
    }

    fn plain(size: [u32; 2]) -> Vec<u8> {
        let pixels = vec![[10, 20, 30, 255]; (size[0] * size[1]) as usize];
        rgba(size, &pixels)
    }

    #[test]
    fn many_images_shrink_together() {
        let blobs = BTreeMap::from([
            ("a".to_owned(), plain([64, 64])),
            // The same picture, but another file.
            ("b".to_owned(), [plain([64, 64]), vec![0]].concat()),
            ("c".to_owned(), plain([33, 1])),
        ]);
        let blobs = borrowed(&blobs);
        let sizes = |bytes: u64| {
            let limits = ImageLimits {
                edge: 64,
                bytes,
                ..ROOM
            };
            let mut images = Images::new(&blobs, limits);
            for name in ["a", "b", "c"] {
                images.add(name, Encoding::Srgb, Use::Color).unwrap();
            }
            let mut notes = Vec::new();
            let images = images.finish(&mut notes);
            for image in &images {
                let color = [10. / 255., 20. / 255., 30. / 255.].map(|v| Encoding::Srgb.linear(v));
                for texel in texels(image) {
                    assert_near(&texel, &color, "shrunk");
                }
            }
            let notes: Vec<_> = notes.into_iter().map(|note| note.message).collect();
            (images.iter().map(|i| i.size).collect::<Vec<_>>(), notes)
        };
        let all = 4 * (2 * 64 * 64 + 33);
        assert_eq!(sizes(all), (vec![[64, 64], [64, 64], [33, 1]], vec![]));
        assert_eq!(
            sizes(all - 1),
            (
                vec![[32, 32], [32, 32], [32, 1]],
                vec!["textures are shown at up to 32 pixels".to_owned()]
            )
        );
        assert_eq!(sizes(4 * 600).0, [[16, 16], [16, 16], [16, 1]]);
        // Nothing fits, and nothing vanishes.
        assert_eq!(sizes(0).0, [[1, 1]; 3]);
    }

    #[test]
    fn more_images_than_the_device_holds_are_noted() {
        let blobs = BTreeMap::from([
            ("a".to_owned(), plain([1, 1])),
            ("b".to_owned(), plain([2, 1])),
        ]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ImageLimits { count: 1, ..ROOM });
        assert_eq!(images.add("a", Encoding::Srgb, Use::Color), Ok(0));
        let reason = images.add("b", Encoding::Srgb, Use::Color).unwrap_err();
        assert!(reason.contains("too many images"), "{reason}");
        assert_eq!(images.add("a", Encoding::Srgb, Use::Color), Ok(0));
    }

    #[test]
    fn a_broken_image_is_noted() {
        let mut cut = plain([64, 64]);
        cut.truncate(60);
        let blobs = BTreeMap::from([
            ("empty".to_owned(), Vec::new()),
            ("cut".to_owned(), cut),
            ("good".to_owned(), plain([2, 1])),
        ]);
        let blobs = borrowed(&blobs);
        let mut images = Images::new(&blobs, ROOM);
        for name in ["empty", "missing"] {
            assert!(images.add(name, Encoding::Srgb, Use::Color).is_err());
        }
        images.add("cut", Encoding::Srgb, Use::Color).unwrap();
        images.add("cut", Encoding::Linear, Use::Normal).unwrap();
        images.add("good", Encoding::Linear, Use::Color).unwrap();
        let mut notes = Vec::new();
        let images = images.finish(&mut notes);
        assert_eq!(notes.len(), 2);
        assert!(notes[0].message.contains("\"cut\""), "{notes:?}");
        assert_eq!((images[0].size, images[1].size), ([1, 1], [1, 1]));
        assert_near(&texels(&images[0])[0], &[0.5; 3], "grey");
        assert_near(&texels(&images[1])[0], &[0.5, 0.5, 1.], "flat");
        assert_eq!(images[2].size, [2, 1]);
    }
}
