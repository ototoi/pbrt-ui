//! PBRT's texture graphs as programs in postfix order, which texture.wgsl runs.
use crate::images::{self, Images, Use};
use crate::lights::is_true;
use crate::materials::declared_color;
use crate::scene::Alpha;
use crate::spectra::{Curves, Spectrum};
use protocol::geometry::{PreviewParameter, TextureRecord};
use std::collections::BTreeMap;

/// `OP_*` in texture.wgsl.
pub(crate) const OP_END: u32 = 0;
pub(crate) const OP_SPECTRUM: u32 = 1;
pub(crate) const OP_FLOAT: u32 = 2;
pub(crate) const OP_COLOR_IMAGE: u32 = 3;
pub(crate) const OP_FLOAT_IMAGE: u32 = 4;
pub(crate) const OP_MULTIPLY: u32 = 5;
pub(crate) const OP_MIX: u32 = 6;
/// Of `Op::flags`. The wrap of s is in bits 0 and 1, that of t in 2 and 3.
const INVERT: u32 = 16;
/// The image's colors are not limited to 1.
const UNBOUNDED: u32 = 32;
/// Values a program may keep at a time; `STACK` in texture.wgsl.
const STACK: usize = 8;
const MAX_OPS: usize = 256;
/// Textures inside textures.
const MAX_NESTING: u32 = 64;

/// `TextureOp` in texture.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Op {
    pub kind: u32,
    pub image: u32,
    pub flags: u32,
    /// Of `OP_FLOAT`, or an image's "scale".
    pub value: f32,
    /// An image's scale and offset of the texture coordinates.
    pub uv: [f32; 4],
    /// Of `OP_SPECTRUM`, and the same in linear RGB for the albedo.
    pub spectrum: Spectrum,
    pub color: [f32; 4],
}

impl Op {
    fn new(kind: u32) -> Self {
        Self {
            kind,
            image: 0,
            flags: 0,
            value: 0.,
            uv: [0.; 4],
            spectrum: Spectrum::constant(0.),
            color: [0.; 4],
        }
    }

    fn float(value: f32) -> Self {
        Self {
            value,
            ..Self::new(OP_FLOAT)
        }
    }

    fn spectrum(spectrum: Spectrum, [r, g, b]: [f32; 3]) -> Self {
        Self {
            spectrum,
            color: [r, g, b, 0.],
            ..Self::new(OP_SPECTRUM)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Float {
    Constant(f32),
    /// Where in `Textures::ops` it starts; never 0.
    Program(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Color {
    /// The spectrum, and the same in linear RGB.
    Constant(Spectrum, [f32; 3]),
    Program(u32),
}

/// What a texture gives, and for a color how pbrt reads its RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Float,
    Albedo,
    Unbounded,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Float => "float",
            _ => "spectrum",
        }
    }
}

type Fragment = Result<Vec<Op>, String>;

pub(crate) struct Textures<'a> {
    /// All programs, each up to an `OP_END`. The one at 0 is empty, and as an
    /// index stands for no texture.
    pub ops: Vec<Op>,
    pub images: Images<'a>,
    records: &'a [TextureRecord],
    fragments: BTreeMap<(String, Kind), Fragment>,
    /// Where in `ops` each program starts.
    programs: Vec<u32>,
}

impl<'a> Textures<'a> {
    pub(crate) fn new(records: &'a [TextureRecord], images: Images<'a>) -> Self {
        Self {
            ops: vec![Op::new(OP_END)],
            images,
            records,
            fragments: BTreeMap::new(),
            programs: Vec::new(),
        }
    }

    pub(crate) fn float(
        &mut self,
        parameter: &PreviewParameter,
        curves: &mut Curves,
    ) -> Result<Float, String> {
        let ops = self.operand(Some(parameter), Kind::Float, 0., 0, curves)?;
        Ok(match ops[..] {
            [op] if op.kind == OP_FLOAT => Float::Constant(op.value),
            _ => Float::Program(self.program(ops)),
        })
    }

    /// How much of a shape is there.
    pub(crate) fn alpha(
        &mut self,
        parameter: &PreviewParameter,
        curves: &mut Curves,
    ) -> Result<Alpha, String> {
        Ok(match self.float(parameter, curves)? {
            Float::Constant(value) if value >= 1. => Alpha::Opaque,
            Float::Constant(value) if value > 0. => {
                Alpha::Program(self.program(vec![Op::float(value)]))
            }
            Float::Constant(_) => Alpha::Hidden,
            Float::Program(program) => Alpha::Program(program),
        })
    }

    /// A reflectance.
    pub(crate) fn color(
        &mut self,
        parameter: &PreviewParameter,
        curves: &mut Curves,
    ) -> Result<Color, String> {
        self.color_as(Kind::Albedo, parameter, curves)
    }

    /// A color without an upper limit.
    pub(crate) fn unbounded(
        &mut self,
        parameter: &PreviewParameter,
        curves: &mut Curves,
    ) -> Result<Color, String> {
        self.color_as(Kind::Unbounded, parameter, curves)
    }

    fn color_as(
        &mut self,
        kind: Kind,
        parameter: &PreviewParameter,
        curves: &mut Curves,
    ) -> Result<Color, String> {
        let ops = self.operand(Some(parameter), kind, 0., 0, curves)?;
        Ok(match ops[..] {
            [op] if op.kind == OP_SPECTRUM => {
                let [r, g, b, _] = op.color;
                Color::Constant(op.spectrum, [r, g, b])
            }
            _ => Color::Program(self.program(ops)),
        })
    }

    /// The program of an emission: the `L` and `scale` of an "emissive".
    pub(crate) fn emission(
        &mut self,
        parameter: Option<&PreviewParameter>,
        scale: f64,
        curves: &mut Curves,
    ) -> Result<u32, String> {
        let light = |spectrum: Spectrum| Op::spectrum(spectrum.scaled(scale), [0.; 3]);
        let ops = match parameter {
            Some(parameter) if parameter.value_type == "texture" => {
                let mut ops = self.operand(Some(parameter), Kind::Unbounded, 0., 0, curves)?;
                ops.extend([light(Curves::white()), Op::new(OP_MULTIPLY)]);
                checked(ops)?
            }
            _ => vec![light(curves.illuminant(parameter)?)],
        };
        Ok(self.program(ops))
    }

    /// The albedo of a mix of two, each a constant or a program; 0 when it is
    /// too deep for a program.
    pub(crate) fn mixed(&mut self, colors: [([f32; 3], u32); 2], amount: Float) -> u32 {
        let copy = |start: u32| {
            let ops = self.ops[start as usize..].iter();
            ops.take_while(|op| op.kind != OP_END).copied()
        };
        let mut ops = Vec::new();
        for (color, program) in colors {
            match program {
                0 => ops.push(Op::spectrum(Spectrum::constant(0.), color)),
                _ => ops.extend(copy(program)),
            }
        }
        match amount {
            Float::Constant(value) => ops.push(Op::float(value)),
            Float::Program(program) => ops.extend(copy(program)),
        }
        ops.push(Op::new(OP_MIX));
        checked(ops).map_or(0, |ops| self.program(ops))
    }

    /// Store `ops`, once, and return where.
    fn program(&mut self, ops: Vec<Op>) -> u32 {
        let known = self.programs.iter().copied().find(|start| {
            let stored = &self.ops[*start as usize..];
            stored.starts_with(&ops) && stored[ops.len()].kind == OP_END
        });
        known.unwrap_or_else(|| {
            let start = self.ops.len() as u32;
            self.ops.extend(ops);
            self.ops.push(Op::new(OP_END));
            self.programs.push(start);
            start
        })
    }

    /// The value of a parameter, which may name a texture.
    fn operand(
        &mut self,
        parameter: Option<&PreviewParameter>,
        kind: Kind,
        default: f32,
        nesting: u32,
        curves: &mut Curves,
    ) -> Fragment {
        let Some(parameter) = parameter else {
            return Ok(vec![match kind {
                Kind::Float => Op::float(default),
                _ => Op::spectrum(Spectrum::constant(default.into()), [default; 3]),
            }]);
        };
        let name = &parameter.name;
        if parameter.value_type == "texture" {
            let Some(texture) = parameter.texts.first() else {
                return Err(format!("\"{name}\" names no texture"));
            };
            let key = (texture.clone(), kind);
            if let Some(known) = self.fragments.get(&key) {
                return known.clone();
            }
            if nesting >= MAX_NESTING {
                return Err(format!("texture \"{texture}\" is nested too deeply"));
            }
            let itself = format!("texture \"{texture}\" refers to itself");
            self.fragments.insert(key.clone(), Err(itself));
            let fragment = self
                .texture(texture, kind, nesting + 1, curves)
                .and_then(checked);
            self.fragments.insert(key, fragment.clone());
            return fragment;
        }
        let spectrum = match kind {
            Kind::Float => {
                let unsupported = format!("\"{} {name}\" is not a number", parameter.value_type);
                let value = parameter
                    .floats
                    .first()
                    .filter(|_| parameter.texts.is_empty());
                return Ok(vec![Op::float(*value.ok_or(unsupported)? as f32)]);
            }
            Kind::Albedo => curves.reflectance(parameter)?,
            Kind::Unbounded => curves.unbounded(parameter)?,
        };
        let color = declared_color(parameter, &spectrum, curves);
        Ok(vec![Op::spectrum(spectrum, color)])
    }

    fn texture(&mut self, name: &str, kind: Kind, nesting: u32, curves: &mut Curves) -> Fragment {
        let records = self.records;
        let named = |kind: Kind, name: &str| {
            let mut records = records.iter();
            records.find(|r| r.name == name && r.value_type == kind.name())
        };
        let record = named(kind, name)
            .ok_or_else(|| format!("there is no {} texture \"{name}\"", kind.name()))?;
        let find = |name: &str| record.parameters.iter().find(|p| p.matches(name));
        match record.implementation.as_str() {
            "constant" => self.operand(find("value"), kind, 1., nesting, curves),
            "scale" => {
                let mut ops =
                    self.operand(find("tex").or(find("tex1")), kind, 1., nesting, curves)?;
                let scale = find("scale");
                // As pbrt-r4 has it: a color may scale a color.
                let colored = scale.is_some_and(|p| match p.value_type.as_str() {
                    "texture" => p.texts.first().is_some_and(|name| {
                        named(Kind::Float, name).is_none() && named(kind, name).is_some()
                    }),
                    value_type => value_type != "float",
                });
                let scale_kind = if colored && kind != Kind::Float {
                    Kind::Unbounded
                } else {
                    Kind::Float
                };
                let scale = scale.or(find("tex2"));
                let scale = self.operand(scale, scale_kind, 1., nesting, curves)?;
                if let (
                    [a],
                    [
                        Op {
                            kind: OP_FLOAT,
                            value,
                            ..
                        },
                    ],
                ) = (&mut ops[..], &scale[..])
                    && matches!(a.kind, OP_FLOAT | OP_SPECTRUM)
                {
                    a.value *= value;
                    a.spectrum = a.spectrum.scaled((*value).into());
                    a.color = a.color.map(|v| v * value);
                    return Ok(ops);
                }
                ops.extend(scale);
                ops.push(Op::new(OP_MULTIPLY));
                Ok(ops)
            }
            "mix" => {
                let mut ops = self.operand(find("tex1"), kind, 0., nesting, curves)?;
                ops.extend(self.operand(find("tex2"), kind, 1., nesting, curves)?);
                ops.extend(self.operand(find("amount"), Kind::Float, 0.5, nesting, curves)?);
                if let [a, b, amount] = &ops[..]
                    && ops.iter().all(|op| op.kind == OP_FLOAT)
                {
                    let value = a.value * (1. - amount.value) + b.value * amount.value;
                    return Ok(vec![Op::float(value)]);
                }
                ops.push(Op::new(OP_MIX));
                Ok(ops)
            }
            "imagemap" => Ok(vec![self.image(record, kind)?]),
            other => Err(format!("\"{other}\" textures are not supported yet")),
        }
    }

    fn image(&mut self, record: &TextureRecord, kind: Kind) -> Result<Op, String> {
        let find = |name: &str| record.parameters.iter().find(|p| p.matches(name));
        let text = |name: &str| find(name).and_then(|p| p.texts.first());
        let number = |name: &str, default: f32| {
            let value = find(name).and_then(|p| p.floats.first());
            value.map_or(default, |v| *v as f32)
        };
        let title = format!("texture \"{}\"", record.name);
        if let Some(mapping) = text("mapping").filter(|mapping| *mapping != "uv") {
            return Err(format!(
                "{title} has the \"{mapping}\" mapping, which is not supported yet"
            ));
        }
        if text("filename").is_none_or(|name| name.is_empty()) {
            return Err(format!("{title} has no filename"));
        }
        let wrap = |axis: &str| match text(axis).or(text("wrap")).map(String::as_str) {
            None | Some("repeat") => Ok(0),
            Some("clamp") => Ok(1),
            Some("black") => Ok(2),
            Some(other) => Err(format!(
                "{title} has the wrap \"{other}\", which is not supported yet"
            )),
        };
        let flags = wrap("swrap")?
            | wrap("twrap")? << 2
            | if find("invert").is_some_and(is_true) {
                INVERT
            } else {
                0
            }
            | if kind == Kind::Unbounded {
                UNBOUNDED
            } else {
                0
            };
        let (op, usage) = match kind {
            Kind::Float => (OP_FLOAT_IMAGE, channel(text("channel"))?),
            _ => (OP_COLOR_IMAGE, Use::Color),
        };
        let blob = format!("texture/{}/{}", record.value_type, record.name);
        let image = images::encoding(record)
            .and_then(|encoding| self.images.add(&blob, encoding, usage))
            .map_err(|reason| format!("{title}: {reason}"))?;
        Ok(Op {
            image,
            flags,
            value: number("scale", 1.),
            uv: [
                number("uscale", 1.),
                number("vscale", 1.),
                number("udelta", 0.),
                number("vdelta", 0.),
            ],
            ..Op::new(op)
        })
    }
}

/// What the preview's `channel` asks of an image.
fn channel(name: Option<&String>) -> Result<Use, String> {
    let Some(name) = name else {
        return Ok(Use::Float);
    };
    let known = match name.strip_prefix("mask-") {
        Some(least) => least.parse().ok().map(Use::Mask),
        None => ["r", "g", "b", "a"]
            .iter()
            .position(|channel| channel == name)
            .map(|channel| Use::Channel(channel as u8)),
    };
    known.ok_or_else(|| format!("channel \"{name}\" is not known"))
}

/// `ops`, if the shader's stack holds it.
fn checked(ops: Vec<Op>) -> Fragment {
    let (mut depth, mut most) = (0, 0);
    for op in &ops {
        depth = match op.kind {
            OP_MULTIPLY => depth - 1,
            OP_MIX => depth - 2,
            _ => depth + 1,
        };
        most = most.max(depth);
    }
    debug_assert_eq!(depth, 1);
    if most > STACK || ops.len() > MAX_OPS {
        return Err("the texture is too deep or too long".into());
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materials::{Material, REMAP};
    use crate::scene::tests::ROOM;
    use crate::scene::{PreparedScene, prepare};
    use std::time::{Duration, Instant};

    /// `world` on a disk, with the pictures `c.png`, `f.png` and `n.png`.
    fn prepared(world: &str) -> PreparedScene {
        let directory = tempfile::tempdir().unwrap();
        for name in ["c.png", "f.png", "n.png"] {
            let picture = image::RgbImage::from_pixel(1, 1, image::Rgb([51, 102, 204]));
            picture.save(directory.path().join(name)).unwrap();
        }
        let grey = image::GrayImage::from_pixel(1, 1, image::Luma([9]));
        grey.save(directory.path().join("grey.png")).unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, format!("WorldBegin\n{world}\nShape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 2]\n")).unwrap();
        let options = scene_parse::ParseOptions {
            normal_maps: true,
            ..Default::default()
        };
        let scene = scene_parse::parse_scene(path, options).unwrap();
        prepare(&scene.manifest, &scene.blobs, &ROOM).unwrap()
    }

    fn material(scene: &PreparedScene) -> Material {
        assert!(scene.notes.is_empty(), "{:?}", scene.notes);
        scene.materials[scene.draws[0].material as usize]
    }

    fn program(scene: &PreparedScene, start: u32) -> &[Op] {
        assert_ne!(start, 0);
        let ops = &scene.ops[start as usize..];
        &ops[..ops.iter().position(|op| op.kind == OP_END).unwrap()]
    }

    /// The program of the diffuse reflectance `t`.
    fn reflectance(textures: &str) -> Vec<Op> {
        let world = format!("{textures}\nMaterial \"diffuse\" \"texture reflectance\" \"t\"");
        let scene = prepared(&world);
        program(&scene, material(&scene).reflectance).to_vec()
    }

    fn kinds(ops: &[Op]) -> Vec<u32> {
        ops.iter().map(|op| op.kind).collect()
    }

    const IMAGE: &str = "Texture \"c\" \"spectrum\" \"imagemap\" \"string filename\" \"c.png\"\n\
         Texture \"f\" \"float\" \"imagemap\" \"string filename\" \"f.png\"\n";

    #[test]
    fn textures_become_programs() {
        let ops = reflectance(&format!(
            "{IMAGE}Texture \"m\" \"spectrum\" \"mix\" \"rgb tex1\" [.1 .2 .3] \"texture tex2\" \"c\" \"float amount\" .25\n\
             Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"m\" \"float scale\" .5"
        ));
        let expected = [
            OP_SPECTRUM,
            OP_COLOR_IMAGE,
            OP_FLOAT,
            OP_MIX,
            OP_FLOAT,
            OP_MULTIPLY,
        ];
        assert_eq!(kinds(&ops), expected);
        assert_eq!(ops[0].color, [0.1, 0.2, 0.3, 0.]);
        assert_eq!((ops[1].value, ops[1].flags), (1., 0));
        assert_eq!(ops[1].uv, [1., 1., 0., 0.]);
        assert_eq!((ops[2].value, ops[4].value), (0.25, 0.5));
        assert_eq!(std::mem::size_of::<Op>(), 80);
    }

    #[test]
    fn mix_defaults_to_black_white_and_a_half() {
        let ops = reflectance("Texture \"t\" \"spectrum\" \"mix\"");
        assert_eq!(kinds(&ops), [OP_SPECTRUM, OP_SPECTRUM, OP_FLOAT, OP_MIX]);
        assert_eq!((ops[0].color[0], ops[1].color[0]), (0., 1.));
        assert_eq!(ops[2].value, 0.5);
    }

    #[test]
    fn scale_reads_both_spellings() {
        let one = reflectance(&format!(
            "{IMAGE}Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"c\" \"float scale\" .5"
        ));
        for spelling in [
            "\"texture tex1\" \"c\" \"float tex2\" .5",
            "\"texture tex1\" \"c\" \"float scale\" .5",
            "\"texture tex\" \"c\" \"float scale\" .5 \"float tex2\" .7",
        ] {
            let other = reflectance(&format!(
                "{IMAGE}Texture \"t\" \"spectrum\" \"scale\" {spelling}"
            ));
            assert_eq!(one, other, "{spelling}");
        }
        // The scale may be a color, also one above 1.
        for scale in ["\"rgb scale\" [1 2 4]", "\"spectrum scale\" [300 2 900 2]"] {
            let ops = reflectance(&format!(
                "{IMAGE}Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"c\" {scale}"
            ));
            assert_eq!(kinds(&ops), [OP_COLOR_IMAGE, OP_SPECTRUM, OP_MULTIPLY]);
        }
        let twice = reflectance(&format!(
            "{IMAGE}Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"c\" \"texture scale\" \"c\""
        ));
        assert_eq!([twice[0].flags, twice[1].flags], [0, UNBOUNDED]);
        // A float texture of that name goes first.
        let both = reflectance(&format!(
            "{IMAGE}Texture \"c\" \"float\" \"imagemap\" \"string filename\" \"f.png\"\n\
             Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"c\" \"texture scale\" \"c\""
        ));
        assert_eq!(kinds(&both), [OP_COLOR_IMAGE, OP_FLOAT_IMAGE, OP_MULTIPLY]);
    }

    #[test]
    fn image_options_are_read() {
        let image = |options: &str| {
            let ops = reflectance(&format!(
                "Texture \"t\" \"spectrum\" \"imagemap\" \"string filename\" \"c.png\" {options}"
            ));
            assert_eq!(ops.len(), 1);
            ops[0]
        };
        let placed = image(
            "\"float uscale\" 2 \"float vscale\" 3 \"float udelta\" .25 \"float vdelta\" -.5 \"float scale\" .7",
        );
        assert_eq!((placed.uv, placed.value), ([2., 3., 0.25, -0.5], 0.7));
        for (options, flags) in [
            ("", 0),
            ("\"string wrap\" \"clamp\"", 1 | 1 << 2),
            ("\"string wrap\" \"black\"", 2 | 2 << 2),
            ("\"string wrap\" \"clamp\" \"string twrap\" \"repeat\"", 1),
            (
                "\"string swrap\" \"black\" \"string twrap\" \"clamp\"",
                2 | 1 << 2,
            ),
            ("\"bool invert\" true", INVERT),
            (
                "\"string filter\" \"point\" \"float maxanisotropy\" 3 \"string mapping\" \"uv\"",
                0,
            ),
        ] {
            assert_eq!(image(options).flags, flags, "{options}");
        }
    }

    #[test]
    fn a_constant_texture_is_a_constant() {
        for (texture, value) in [
            ("\"constant\" \"rgb value\" [.25 .25 .25]", 0.25),
            ("\"constant\"", 1.),
            ("\"scale\"", 1.),
            ("\"scale\" \"rgb tex\" [.5 .5 .5] \"float scale\" .5", 0.25),
        ] {
            let scene = prepared(&format!(
                "Texture \"t\" \"spectrum\" {texture}\nMaterial \"diffuse\" \"texture reflectance\" \"t\""
            ));
            let material = material(&scene);
            assert_eq!(material.reflectance, 0, "{texture}");
            let seen = scene.curves.value(&material.a, 200);
            assert!((seen - value).abs() < 1e-3, "{texture}: {seen}");
            assert_eq!(scene.draws[0].albedo, [value as f32; 3]);
        }
        for (texture, value) in [
            ("\"constant\" \"float value\" .25", 0.25),
            ("\"scale\" \"float tex\" .5 \"float scale\" .5", 0.25),
            (
                "\"mix\" \"float tex1\" .1 \"float tex2\" .3 \"float amount\" .75",
                0.25,
            ),
        ] {
            let scene = prepared(&format!(
                "Texture \"t\" \"float\" {texture}\nMaterial \"conductor\" \"texture roughness\" \"t\""
            ));
            let material = material(&scene);
            assert_eq!((material.roughness, material.flags), ([0; 2], 0));
            assert!((material.alpha[0] - f32::sqrt(value)).abs() < 1e-6);
        }
    }

    #[test]
    fn textured_materials_point_at_programs() {
        let read = |world: &str| {
            let scene = prepared(&format!("{IMAGE}{world}"));
            (material(&scene), scene)
        };
        let (metal, scene) = read(
            "Material \"conductor\" \"texture reflectance\" \"c\" \"texture roughness\" \"f\"",
        );
        assert_eq!(kinds(program(&scene, metal.reflectance)), [OP_COLOR_IMAGE]);
        assert_eq!(kinds(program(&scene, metal.roughness[0])), [OP_FLOAT_IMAGE]);
        assert_eq!(metal.roughness[0], metal.roughness[1]);
        assert_eq!(metal.flags, crate::materials::REFLECTANCE | REMAP);
        assert_eq!(scene.images.len(), 2);

        let (metal, _) = read(
            "Material \"conductor\" \"float roughness\" .25 \"texture uroughness\" \"f\" \"bool remaproughness\" false",
        );
        assert_ne!(metal.roughness[0], 0);
        assert_eq!((metal.roughness[1], metal.alpha[1]), (0, 0.25));
        assert_eq!(metal.flags, 0);
        let (glass, _) = read("Material \"dielectric\" \"texture roughness\" \"f\"");
        assert_ne!(glass.roughness[0], 0);

        let (mix, scene) = read(
            "MakeNamedMaterial \"a\" \"string type\" \"diffuse\"\n\
             MakeNamedMaterial \"b\" \"string type\" \"diffuse\" \"texture reflectance\" \"c\"\n\
             Material \"mix\" \"string materials\" [\"a\" \"b\"] \"texture amount\" \"f\"",
        );
        assert_eq!(kinds(program(&scene, mix.amount_program)), [OP_FLOAT_IMAGE]);
        // The albedo follows both the child's image and the amount's.
        let albedo = program(&scene, scene.draws[0].albedo_program);
        let expected = [OP_SPECTRUM, OP_COLOR_IMAGE, OP_FLOAT_IMAGE, OP_MIX];
        assert_eq!(kinds(albedo), expected);
        assert_eq!(albedo[0].color, [0.5, 0.5, 0.5, 0.]);

        // The same texture is one program.
        let scene = prepared(&format!(
            "{IMAGE}Material \"diffuse\" \"texture reflectance\" \"c\"\n\
             Shape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 2]\n\
             Material \"conductor\" \"texture reflectance\" \"c\""
        ));
        let [first, second] = [0, 1].map(|i| scene.materials[scene.draws[i].material as usize]);
        assert_eq!(first.reflectance, second.reflectance);

        let scene = prepared(&format!(
            "{IMAGE}Material \"conductor\" \"texture eta\" \"c\""
        ));
        assert_eq!((scene.draws[0].material, scene.notes.len()), (0, 1));
        assert!(scene.notes[0].message.contains("eta"));
    }

    #[test]
    fn a_broken_graph_is_grey_with_one_note() {
        let image = "\"spectrum\" \"imagemap\" \"string filename\" \"c.png\"";
        // Each keeps one more value waiting while the next is computed.
        let mut deep = IMAGE.to_owned();
        let mut inner = "c".to_owned();
        for i in 0..8 {
            deep += &format!(
                "Texture \"d{i}\" \"spectrum\" \"mix\" \"texture tex1\" \"c\" \"texture tex2\" \"{inner}\" \"float amount\" .5\n"
            );
            inner = format!("d{i}");
        }
        let deepest = |i: usize| {
            format!(
                "{deep}Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"d{i}\" \"float scale\" .5"
            )
        };
        reflectance(&deepest(5));
        for (textures, reason) in [
            (String::new(), "no spectrum texture \"t\""),
            (
                "Texture \"t\" \"float\" \"constant\"".into(),
                "no spectrum texture \"t\"",
            ),
            (
                "Texture \"t\" \"spectrum\" \"scale\" \"texture tex\" \"t\"".into(),
                "itself",
            ),
            (deepest(6), "deep"),
            (
                format!("Texture \"t\" {image} \"string mapping\" \"planar\""),
                "planar",
            ),
            (
                format!("Texture \"t\" {image} \"string wrap\" \"octahedralsphere\""),
                "octahedralsphere",
            ),
            (
                format!("Texture \"t\" {image} \"string encoding\" \"foo\""),
                "foo",
            ),
            (
                "Texture \"t\" \"spectrum\" \"checkerboard\"".into(),
                "checkerboard",
            ),
            (
                "Texture \"t\" \"spectrum\" \"imagemap\" \"string filename\" \"gone.png\"".into(),
                "image",
            ),
            ("Texture \"t\" \"spectrum\" \"imagemap\"".into(), "filename"),
        ] {
            let scene = prepared(&format!(
                "{textures}\nMaterial \"diffuse\" \"texture reflectance\" \"t\"\n\
                 Shape \"trianglemesh\" \"point3 P\" [0 0 0 1 0 0 0 1 0] \"integer indices\" [0 1 2]"
            ));
            assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
            let message = &scene.notes[0].message;
            assert!(
                message.contains("grey") && message.contains(reason),
                "{message}"
            );
            assert_eq!(scene.draws[1].material, 0);
        }
    }

    #[test]
    fn shared_textures_do_not_explode() {
        let started = Instant::now();
        for base in ["\"float tex\" .5", "\"texture tex\" \"c\""] {
            let mut world = format!("{IMAGE}Texture \"s0\" \"spectrum\" \"scale\" {base}\n");
            for i in 1..=20 {
                let before = i - 1;
                world += &format!(
                    "Texture \"s{i}\" \"spectrum\" \"mix\" \"texture tex1\" \"s{before}\" \"texture tex2\" \"s{before}\"\n"
                );
            }
            world += "Material \"diffuse\" \"texture reflectance\" \"s20\"";
            let scene = prepared(&world);
            assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
        }
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_normal_map_needs_its_image() {
        let of = |parameters: &str| prepared(&format!("Material \"conductor\" {parameters}"));
        let map = of("\"string normalmap\" \"n.png\"");
        assert_eq!(material(&map).normal_map, 1);
        assert_eq!(map.images[0].format, wgpu::TextureFormat::Rgba8Unorm);
        let bumps = "\"texture displacement\" \"f\"";
        // As in pbrt, the normal map goes first.
        let both = prepared(&format!(
            "{IMAGE}Material \"conductor\" \"string normalmap\" \"n.png\" {bumps}"
        ));
        assert_eq!(material(&both).normal_map, 1);
        for (parameters, message) in [
            (
                "\"string normalmap\" \"gone.png\"",
                "the normal map \"gone.png\" could not be read",
            ),
            (
                "\"string normalmap\" \"grey.png\"",
                "the normal map \"grey.png\" could not be read",
            ),
            (bumps, "the bumps of material \"conductor\""),
        ] {
            let scene = of(parameters);
            assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
            assert!(
                scene.notes[0].message.starts_with(message),
                "{:?}",
                scene.notes
            );
            // Flat, but still metal.
            let metal = scene.materials[scene.draws[0].material as usize];
            assert_eq!(
                (metal.kind, metal.normal_map),
                (crate::materials::CONDUCTOR, 0)
            );
        }
    }

    #[test]
    fn a_missing_normal_map_is_noted_once() {
        let material = |roughness| {
            format!(
                "Material \"conductor\" \"float roughness\" {roughness} \"string normalmap\" \"gone.png\""
            )
        };
        let shape =
            "Shape \"trianglemesh\" \"point3 P\" [0 0 1 1 0 1 0 1 1] \"integer indices\" [0 1 2]";
        let scene = prepared(&format!("{}\n{shape}\n{}", material(0.1), material(0.2)));
        assert_eq!(scene.materials.len(), 3);
        assert_eq!(scene.notes.len(), 1, "{:?}", scene.notes);
    }

    const TABLE_MAIN: &str = r#"
@group(0) @binding(0) var<storage, read> colors: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> reflectances: array<vec4<f32>>;
fn constant_color(op: u32) -> vec4<f32> { return vec4(0.0); }
fn image_color(rgb: vec3<f32>, flags: u32) -> vec4<f32> { return vec4(0.0); }
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = id.y * 32u + id.x;
    reflectances[at] = rgb_reflectance(colors[at].rgb, vec4(400.0, 500.0, 600.0, 700.0));
}
"#;

    /// The shader reads pbrt's table as spectra.rs does.
    #[test]
    #[ignore = "requires a Vulkan or Metal adapter with ray query"]
    fn the_gpu_turns_rgb_into_the_same_spectra() {
        let mut state = 1u32;
        let mut random = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.
        };
        let mut colors: Vec<[f32; 4]> = (0..1024).map(|_| [0; 4].map(|_| random())).collect();
        colors[..8].copy_from_slice(&[
            [0., 0., 0., 0.],
            [1., 1., 1., 0.],
            [1., 0., 0., 0.],
            [0., 1., 1., 0.],
            [1., 1., 0., 0.],
            [0.5, 0.2, 0.5, 0.],
            [1e-4, 0., 0., 0.],
            [0.3, 0.3, 0.3, 0.],
        ]);
        let gpu = crate::Gpu::new().unwrap();
        let source = format!("{}{TABLE_MAIN}", crate::TEXTURE_WGSL);
        let pipeline = crate::pipeline(&gpu, "table-test", &source, None, &[]).unwrap();
        let bytes = gpu.checked(|| {
            let usage = wgpu::BufferUsages::STORAGE;
            let input = gpu.buffer("colors", bytemuck::cast_slice(&colors), usage)?;
            let table = gpu.buffer("table", crate::spectra::COEFFICIENTS, usage)?;
            let output = crate::output(&gpu, "reflectances", 1024 * 16);
            let group = |index, buffers: &[(u32, &wgpu::Buffer)]| {
                let entries = buffers
                    .iter()
                    .map(|(binding, buffer)| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: buffer.as_entire_binding(),
                    });
                gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipeline.get_bind_group_layout(index),
                    entries: &entries.collect::<Vec<_>>(),
                })
            };
            let own = group(0, &[(0, &input), (5, &output)]);
            let shared = group(1, &[(2, &table)]);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &own, &[]);
                pass.set_bind_group(1, &shared, &[]);
                pass.dispatch_workgroups(4, 4, 1);
            }
            gpu.read(encoder, &output)
        });
        let curves = Curves::new();
        for (color, seen) in colors.iter().zip(bytes.unwrap().as_chunks::<16>().0) {
            let seen: [f32; 4] = bytemuck::pod_read_unaligned(seen);
            let rgb = [color[0], color[1], color[2]].map(f64::from);
            let mut expected = Spectrum::constant(0.5);
            expected.coefficients = crate::spectra::coefficients(rgb);
            for (seen, nm) in seen.iter().zip([400, 500, 600, 700]) {
                let value = curves.value(&expected, nm - 360);
                let near = (f64::from(*seen) - value).abs() < 1e-3;
                assert!(near, "{color:?} at {nm}: {seen} is not {value}");
            }
        }
    }
}
