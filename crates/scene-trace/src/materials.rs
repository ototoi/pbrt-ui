//! The scene's materials as the table the shader reads.
use crate::images::{Encoding, Use};
use crate::lights::is_true;
use crate::measured::Tables;
use crate::scene::TraceNote;
use crate::spectra::{Curves, Spectrum};
use crate::subsurface;
use crate::textures::{Color, Float, Textures};
use protocol::geometry::{MaterialRecord, PreviewParameter};
use std::collections::BTreeMap;

/// `KIND_*` in bsdf.wgsl and trace.wgsl.
pub(crate) const DIFFUSE: u32 = 0;
pub(crate) const CONDUCTOR: u32 = 1;
pub(crate) const DIELECTRIC: u32 = 2;
pub(crate) const THIN: u32 = 3;
pub(crate) const MIX: u32 = 4;
pub(crate) const COATED: u32 = 5;
pub(crate) const COATED_METAL: u32 = 6;
/// `diffusetransmission`.
pub(crate) const LEAF: u32 = 7;
pub(crate) const MEASURED: u32 = 8;
pub(crate) const HAIR: u32 = 9;
pub(crate) const SUBSURFACE: u32 = 10;
/// The index of refraction changes with the wavelength.
pub(crate) const DISPERSIVE: u32 = 1;
/// `a` is a reflectance: not a conductor's eta, nor what hair or a
/// `subsurface` absorbs.
pub(crate) const REFLECTANCE: u32 = 2;
/// Take the square root of what the `roughness` programs give.
pub(crate) const REMAP: u32 = 4;
/// The normal map's green goes along v also where the texture is mirrored.
pub(crate) const FOLLOWS_V: u32 = 8;
/// How many mixes a path may go through at one point; `MAX_MIXES` in
/// trace.wgsl.
const MAX_MIXES: u32 = 16;

/// `Material` in trace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Material {
    pub kind: u32,
    pub flags: u32,
    pub alpha: [f32; 2],
    /// A mix's materials, and how likely the second one is. Of a coat, the most
    /// steps of a walk inside it, the metal below, and its thickness. Of a
    /// leaf, `amount` scales both colors. Of a measured one, where its file
    /// starts. Of hair, `amount` is the tilt of its scales in degrees and
    /// `alpha` its roughness along and around. Of a subsurface one, where its
    /// table starts, and the scale.
    pub children: [u32; 2],
    pub amount: f32,
    pub pad: u32,
    /// The reflectance or eta, and a conductor's k, the eta of a coat or
    /// hair, or a leaf's transmittance. Of a subsurface one, what it absorbs
    /// and scatters, or its reflectance and mean free path.
    pub a: Spectrum,
    pub b: Spectrum,
    /// Programs that replace `a`, each `alpha` and `amount` (or `b` of a leaf
    /// or a subsurface one);
    /// 0 for none.
    pub reflectance: u32,
    pub roughness: [u32; 2],
    pub amount_program: u32,
    /// One more than the image's index; 0 for none.
    pub normal_map: u32,
    /// The program of what it emits; 0 for nothing.
    pub emission: u32,
    pub pad_end: [u32; 2],
}

impl Material {
    fn new(kind: u32) -> Self {
        let nothing = Spectrum::constant(0.);
        Self {
            kind,
            flags: 0,
            alpha: [0.; 2],
            children: [0; 2],
            amount: 0.,
            pad: 0,
            a: nothing,
            b: nothing,
            reflectance: 0,
            roughness: [0; 2],
            amount_program: 0,
            normal_map: 0,
            emission: 0,
            pad_end: [0; 2],
        }
    }

    pub(crate) fn is_textured(&self) -> bool {
        let programs = [
            self.reflectance,
            self.amount_program,
            self.normal_map,
            self.emission,
        ];
        programs.iter().chain(&self.roughness).any(|v| *v != 0)
    }
}

/// pbrt's default `diffuse` reflectance.
const DEFAULT_ALBEDO: f32 = 0.5;

pub(crate) struct Materials {
    /// The first one is grey, for shapes without a material and for those the
    /// shader does not know.
    pub table: Vec<Material>,
    /// Linear RGB, for `FrameKind::Albedo`.
    pub albedos: Vec<[f32; 3]>,
    /// The programs that replace them; 0 for none.
    pub albedo_programs: Vec<u32>,
    pub tables: Tables,
    /// Where in the table a material of the manifest is.
    known: BTreeMap<u64, u32>,
    /// What `fits` found before.
    fitting: BTreeMap<(u64, u32), bool>,
}

impl Materials {
    pub(crate) fn new() -> Self {
        let mut grey = Material::new(DIFFUSE);
        grey.a = Spectrum::constant(DEFAULT_ALBEDO.into());
        Self {
            table: vec![grey],
            albedos: vec![[DEFAULT_ALBEDO; 3]],
            albedo_programs: vec![0],
            tables: Tables::default(),
            known: BTreeMap::new(),
            fitting: BTreeMap::new(),
        }
    }

    /// The table's index for material `id` of `records`, which must exist.
    pub(crate) fn add(
        &mut self,
        records: &[MaterialRecord],
        id: u64,
        textures: &mut Textures,
        curves: &mut Curves,
        notes: &mut Vec<TraceNote>,
    ) -> u32 {
        if let Some(index) = self.known.get(&id) {
            return *index;
        }
        let record = &records[id as usize];
        let name = &record.implementation;
        let note = |notes: &mut Vec<TraceNote>, message: String| {
            notes.push(TraceNote {
                pick_id: None,
                message,
            })
        };
        let named = |name: &str| {
            let parameter = find(record, name);
            parameter.and_then(|p| p.texts.iter().find(|name| !name.is_empty()))
        };
        // As in pbrt, a normal map goes before a displacement.
        let normal_map = named("normalmap");
        if normal_map.is_none() && named("displacement").is_some() {
            let bumps = format!("the bumps of material \"{name}\" are not traced yet");
            note(notes, bumps);
        }
        let mut albedo_program = 0;
        let read = match name.as_str() {
            "diffuse" => diffuse(record, textures, curves),
            "diffusetransmission" => leaf(record, textures, curves),
            "hair" => hair(record, textures, curves),
            "measured" => {
                let file = named("filename").map_or("", |file| file);
                let bytes = textures.images.file(&format!("measured/{file}"));
                self.tables.add(file, bytes).map(|first| {
                    let mut material = Material::new(MEASURED);
                    material.children[0] = first;
                    // The parser adds the mean color of the file.
                    let mean = find(record, "reflectance").and_then(|p| p.floats.first_chunk());
                    let albedo =
                        mean.map_or([DEFAULT_ALBEDO; 3], |c: &[f64; 3]| c.map(|v| v as f32));
                    (material, albedo)
                })
            }
            "subsurface" => self.subsurface(record, textures, curves),
            "conductor" => conductor(record, "", textures, curves),
            "dielectric" => glass(record, DIELECTRIC, textures, curves),
            "thindielectric" => glass(record, THIN, textures, curves),
            "coateddiffuse" | "coatedconductor" => {
                if scatters_inside(record) {
                    note(
                        notes,
                        format!("the haze inside material \"{name}\" is not traced yet"),
                    );
                }
                if name == "coateddiffuse" {
                    diffuse(record, textures, curves).and_then(|(mut coat, albedo)| {
                        coat.kind = COATED;
                        coat.read_coat(record, "", textures, curves)?;
                        Ok((coat, albedo))
                    })
                } else {
                    conductor(record, "conductor.", textures, curves).and_then(|(base, albedo)| {
                        let mut coat = Material::new(COATED_METAL);
                        coat.read_coat(record, "interface.", textures, curves)?;
                        albedo_program = base.reflectance;
                        coat.children[1] = self.push(base, albedo, albedo_program);
                        Ok((coat, albedo))
                    })
                }
            }
            // Inside a mix, pbrt makes this glass that bends nothing.
            "interface" => {
                let mut air = Material::new(DIELECTRIC);
                air.a = Spectrum::constant(1.);
                Ok((air, [1.; 3]))
            }
            // The preview's own form of a glTF material names what render gets.
            "gltf" | "mtoon" => {
                if name == "mtoon" {
                    let message = "toon shading is not traced: its materials look as they render";
                    if !notes.iter().any(|note| note.message == message) {
                        note(notes, message.into());
                    }
                }
                match children(records, id) {
                    Ok(ids) if self.fits(records, id, MAX_MIXES) => {
                        let index = self.add(records, ids[0], textures, curves, notes);
                        self.known.insert(id, index);
                        return index;
                    }
                    Ok(_) => Err("its materials are mixes too many times over".into()),
                    Err(reason) => Err(reason),
                }
            }
            "add" | "emissive" => self.glowing(records, id, textures, curves, notes).map(
                |(glowing, albedo, program)| {
                    albedo_program = program;
                    (glowing, albedo)
                },
            ),
            "mix" => self
                .mix(records, id, textures, curves)
                .map(|(children, amount)| {
                    let mut mix = Material::new(MIX);
                    mix.children =
                        children.map(|child| self.add(records, child, textures, curves, notes));
                    let share = match amount {
                        Float::Constant(value) => {
                            mix.amount = value;
                            value.clamp(0., 1.)
                        }
                        Float::Program(program) => {
                            mix.amount_program = program;
                            0.5
                        }
                    };
                    if mix
                        .children
                        .iter()
                        .any(|i| self.table[*i as usize].emission != 0)
                    {
                        let message = "materials that shine do not shine inside a mix yet";
                        note(notes, message.into());
                    }
                    let children = mix.children.map(|child| child as usize);
                    let [first, second] = children.map(|child| self.albedos[child]);
                    let albedo =
                        std::array::from_fn(|i| first[i] * (1. - share) + second[i] * share);
                    let programs = children.map(|child| self.albedo_programs[child]);
                    if programs != [0; 2] || mix.amount_program != 0 {
                        let colors = [(first, programs[0]), (second, programs[1])];
                        albedo_program = textures.mixed(colors, amount);
                    }
                    (mix, albedo)
                }),
            _ => Err(String::new()),
        };
        let index = match read {
            Ok((mut material, albedo)) => {
                if let Some(file) = normal_map.filter(|_| {
                    !matches!(
                        name.as_str(),
                        "mix" | "interface" | "add" | "emissive" | "hair"
                    )
                }) {
                    let blob = format!("normalmap/{file}");
                    match textures.images.add(&blob, Encoding::Linear, Use::Normal) {
                        Ok(image) => {
                            material.normal_map = image + 1;
                            if find(record, "normalmap_follows_v").is_some_and(is_true) {
                                material.flags |= FOLLOWS_V;
                            }
                        }
                        Err(reason) => {
                            let message =
                                format!("the normal map \"{file}\" could not be read: {reason}");
                            // Many materials may share it.
                            if !notes.iter().any(|note| note.message == message) {
                                note(notes, message);
                            }
                        }
                    }
                }
                // What these absorb is not their color.
                let is_color = !matches!(material.kind, HAIR | SUBSURFACE)
                    || material.flags & REFLECTANCE != 0;
                if material.reflectance != 0 && is_color {
                    albedo_program = material.reflectance;
                }
                self.push(material, albedo, albedo_program)
            }
            Err(reason) => {
                let colon = if reason.is_empty() { "" } else { ": " };
                note(
                    notes,
                    format!("material \"{name}\" is shown as grey diffuse{colon}{reason}"),
                );
                0
            }
        };
        self.known.insert(id, index);
        index
    }

    fn push(&mut self, material: Material, albedo: [f32; 3], albedo_program: u32) -> u32 {
        self.table.push(material);
        self.albedos.push(albedo);
        self.albedo_programs.push(albedo_program);
        self.table.len() as u32 - 1
    }
}

fn find<'a>(record: &'a MaterialRecord, name: &str) -> Option<&'a PreviewParameter> {
    record.parameters.iter().find(|p| p.matches(name))
}

fn float(
    record: &MaterialRecord,
    name: &str,
    textures: &mut Textures,
    curves: &mut Curves,
) -> Result<Option<Float>, String> {
    let parameter = find(record, name);
    let read = parameter.map(|parameter| textures.float(parameter, curves));
    read.transpose()
        .map_err(|reason| format!("\"{name}\": {reason}"))
}

impl Material {
    /// `prefix` goes before the names, except "remaproughness".
    fn read_roughness(
        &mut self,
        record: &MaterialRecord,
        prefix: &str,
        textures: &mut Textures,
        curves: &mut Curves,
    ) -> Result<(), String> {
        let mut read = |name| float(record, &format!("{prefix}{name}"), textures, curves);
        let both = read("roughness")?.unwrap_or(Float::Constant(0.));
        let remap = find(record, "remaproughness").is_none_or(is_true);
        for (axis, name) in ["uroughness", "vroughness"].into_iter().enumerate() {
            match read(name)?.unwrap_or(both) {
                Float::Constant(value) => {
                    let value = value.max(0.);
                    self.alpha[axis] = if remap { value.sqrt() } else { value };
                }
                Float::Program(program) => {
                    self.roughness[axis] = program;
                    self.flags |= if remap { REMAP } else { 0 };
                }
            }
        }
        Ok(())
    }

    /// Returns the albedo.
    fn read_reflectance(
        &mut self,
        parameter: &PreviewParameter,
        textures: &mut Textures,
        curves: &mut Curves,
    ) -> Result<[f32; 3], String> {
        let read = textures.color(parameter, curves);
        match read.map_err(|reason| format!("\"{}\": {reason}", parameter.name))? {
            Color::Constant(spectrum, color) => {
                self.a = spectrum;
                Ok(color)
            }
            Color::Program(program) => {
                self.reflectance = program;
                Ok([DEFAULT_ALBEDO; 3])
            }
        }
    }
}

type Read = Result<(Material, [f32; 3]), String>;

fn diffuse(record: &MaterialRecord, textures: &mut Textures, curves: &mut Curves) -> Read {
    let mut material = Material::new(DIFFUSE);
    let Some(parameter) = find(record, "reflectance") else {
        material.a = Spectrum::constant(DEFAULT_ALBEDO.into());
        return Ok((material, [DEFAULT_ALBEDO; 3]));
    };
    let albedo = material.read_reflectance(parameter, textures, curves)?;
    Ok((material, albedo))
}

fn leaf(record: &MaterialRecord, textures: &mut Textures, curves: &mut Curves) -> Read {
    let mut material = Material::new(LEAF);
    // What pbrt has where a color is missing.
    [material.a, material.b] = [Spectrum::constant(0.25); 2];
    let scale = find(record, "scale").and_then(|p| p.floats.first());
    material.amount = scale.map_or(1., |scale| *scale as f32);
    let mut albedo = [0.25; 3];
    // pbrt-r4 also takes the names of pbrt-v3.
    if let Some(parameter) = find(record, "reflectance").or(find(record, "Kd")) {
        albedo = material.read_reflectance(parameter, textures, curves)?;
    }
    if let Some(parameter) = find(record, "transmittance").or(find(record, "Kt")) {
        let read = textures.color(parameter, curves);
        match read.map_err(|reason| format!("\"{}\": {reason}", parameter.name))? {
            Color::Constant(spectrum, _) => material.b = spectrum,
            Color::Program(program) => material.amount_program = program,
        }
    }
    let albedo = albedo.map(|v| (v * material.amount).clamp(0., 1.));
    Ok((material, albedo))
}

fn hair(record: &MaterialRecord, textures: &mut Textures, curves: &mut Curves) -> Read {
    let mut material = Material::new(HAIR);
    for (axis, name) in ["beta_m", "beta_n"].into_iter().enumerate() {
        match float(record, name, textures, curves)?.unwrap_or(Float::Constant(0.3)) {
            Float::Constant(value) => material.alpha[axis] = value.clamp(0.01, 1.),
            Float::Program(program) => material.roughness[axis] = program,
        }
    }
    let mut number = |name: &str| match float(record, name, textures, curves)? {
        Some(Float::Program(_)) => Err(format!("a texture for \"{name}\" is not traced yet")),
        Some(Float::Constant(value)) => Ok(Some(value)),
        None => Ok(None),
    };
    material.amount = number("alpha")?.unwrap_or(2.);
    material.b = Spectrum::constant(number("eta")?.unwrap_or(1.55).into());
    let absorbed = find(record, "sigma_a");
    let color = find(record, "reflectance").or(find(record, "color"));
    if let (None, Some(color)) = (absorbed, color) {
        material.flags |= REFLECTANCE;
        let albedo = material.read_reflectance(color, textures, curves)?;
        return Ok((material, albedo));
    }
    if let Some(absorbed) = absorbed {
        let read = textures.unbounded(absorbed, curves);
        match read.map_err(|reason| format!("\"sigma_a\": {reason}"))? {
            Color::Constant(spectrum, _) => material.a = spectrum,
            Color::Program(program) => {
                material.reflectance = program;
                return Ok((material, [DEFAULT_ALBEDO; 3]));
            }
        }
    } else {
        let pigments = [number("eumelanin")?, number("pheomelanin")?];
        // Brown without any.
        let [dark, red] = match pigments {
            [None, None] => [1.3, 0.],
            _ => pigments.map(|v| f64::from(v.unwrap_or(0.).max(0.))),
        };
        let rgb = [[0.419, 0.187], [0.697, 0.4], [1.37, 1.05]];
        material.a = curves.unbounded(&PreviewParameter {
            name: "sigma_a".into(),
            value_type: "rgb".into(),
            floats: rgb.map(|[d, r]| dark * d + red * r).to_vec(),
            texts: Vec::new(),
            truncated: false,
        })?;
    }
    // The color of many hairs; the shader has the same fit the other way.
    let n = f64::from(material.alpha[1]);
    let fit = 5.969 + n * (-0.215 + n * (2.532 + n * (-10.73 + n * (5.574 + n * 0.245))));
    let albedo = curves.color_of(|i| (-fit * curves.value(&material.a, i).sqrt()).exp());
    Ok((material, albedo))
}

impl Materials {
    fn subsurface(
        &mut self,
        record: &MaterialRecord,
        textures: &mut Textures,
        curves: &mut Curves,
    ) -> Read {
        let mut material = Material::new(SUBSURFACE);
        material.read_roughness(record, "", textures, curves)?;
        // Unlike for glass, pbrt stops at 1 here.
        material.alpha = material.alpha.map(|v| v.min(1.));
        let number = |name: &str, missing: f32| {
            let first = find(record, name).and_then(|p| p.floats.first());
            first.map_or(missing, |v| *v as f32)
        };
        material.amount = number("scale", 1.);
        let eta = Some(number("eta", 1.33)).filter(|eta| *eta > 0.);
        let eta = eta.unwrap_or(1.33);
        let mut g = number("g", 0.);
        let mut albedo = None;
        let name = find(record, "name").and_then(|p| p.texts.iter().find(|name| !name.is_empty()));
        let [absorbs, scatters] = ["sigma_a", "sigma_s"].map(|name| find(record, name));
        let reflectance = find(record, "reflectance");
        let mut constant = |[absorbs, scatters]: [[f64; 3]; 2]| {
            let mut read = |rgb: [f64; 3]| {
                curves.unbounded(&PreviewParameter {
                    name: "sigma".into(),
                    value_type: "rgb".into(),
                    floats: rgb.into(),
                    texts: Vec::new(),
                    truncated: false,
                })
            };
            Ok::<_, String>([read(absorbs)?, read(scatters)?])
        };
        if let Some(name) = name {
            g = 0.;
            let found = subsurface::preset(name);
            let found = found.ok_or_else(|| format!("there is no \"{name}\""))?;
            [material.a, material.b] = constant(found)?;
        } else if let (None, None, None) = (absorbs, scatters, reflectance) {
            [material.a, material.b] = constant([[0.0011, 0.0024, 0.014], [2.55, 3.21, 3.77]])?;
        } else {
            let mut unbounded = |parameter: &PreviewParameter| {
                let read = textures.unbounded(parameter, curves);
                read.map_err(|reason| format!("\"{}\": {reason}", parameter.name))
            };
            let second = match (absorbs, scatters) {
                (Some(absorbs), Some(scatters)) => {
                    match unbounded(absorbs)? {
                        Color::Constant(spectrum, _) => material.a = spectrum,
                        Color::Program(program) => material.reflectance = program,
                    }
                    unbounded(scatters)?
                }
                (None, None) => {
                    let free = find(record, "mfp").map(&mut unbounded).transpose()?;
                    material.flags |= REFLECTANCE;
                    let reflectance = reflectance.expect("one of the three is there");
                    albedo = Some(material.read_reflectance(reflectance, textures, curves)?);
                    free.unwrap_or(Color::Constant(Spectrum::constant(1.), [1.; 3]))
                }
                _ => return Err("\"sigma_a\" and \"sigma_s\" only go together".into()),
            };
            match second {
                Color::Constant(spectrum, _) => material.b = spectrum,
                Color::Program(program) => material.amount_program = program,
            }
        }
        let table = subsurface::table(g, eta)?;
        material.children[0] = self.tables.add_subsurface(g, eta, &table)?;
        let albedo = albedo.unwrap_or_else(|| {
            if material.reflectance != 0 || material.amount_program != 0 {
                return [DEFAULT_ALBEDO; 3];
            }
            curves.color_of(|i| {
                let [absorbs, scatters] = [&material.a, &material.b].map(|s| curves.value(s, i));
                subsurface::reflectance(&table, scatters / (absorbs + scatters).max(1e-30))
            })
        });
        Ok((material, albedo))
    }
}

pub(crate) fn declared_color(
    parameter: &PreviewParameter,
    read: &Spectrum,
    curves: &Curves,
) -> [f32; 3] {
    match parameter.floats[..] {
        // As declared, like the viewport shows it.
        [r, g, b] if parameter.value_type == "rgb" => [r, g, b].map(|v| v as f32),
        _ => curves.color(read),
    }
}

/// `prefix` goes before the names, except "reflectance".
fn conductor(
    record: &MaterialRecord,
    prefix: &str,
    textures: &mut Textures,
    curves: &mut Curves,
) -> Read {
    let mut material = Material::new(CONDUCTOR);
    material.read_roughness(record, prefix, textures, curves)?;
    let [eta, k] = ["eta", "k"].map(|name| find(record, &format!("{prefix}{name}")));
    if let Some(reflectance) = find(record, "reflectance") {
        if eta.is_some() || k.is_some() {
            return Err("\"reflectance\" does not go with \"eta\" and \"k\"".into());
        }
        material.flags |= REFLECTANCE;
        let albedo = material.read_reflectance(reflectance, textures, curves)?;
        return Ok((material, albedo));
    }
    let mut read = |parameter: Option<&PreviewParameter>, copper: &str| match parameter {
        Some(parameter) => curves.unbounded(parameter),
        None => Ok(curves.named(copper)),
    };
    material.a = read(eta, "metal-Cu-eta")?;
    material.b = read(k, "metal-Cu-k")?;
    // Seen straight on.
    let albedo = curves.color_of(|i| {
        let [eta, k] = [&material.a, &material.b].map(|s| curves.value(s, i));
        let parts = [eta - 1., eta + 1.].map(|v| v * v + k * k);
        parts[0] / parts[1]
    });
    Ok((material, albedo))
}

fn glass(record: &MaterialRecord, kind: u32, textures: &mut Textures, curves: &mut Curves) -> Read {
    let mut material = Material::new(kind);
    if kind == DIELECTRIC {
        material.read_roughness(record, "", textures, curves)?;
    }
    // pbrt-r4 also takes a pane's "index".
    let index = find(record, "index").filter(|_| kind == THIN);
    material.a = curves.index_of_refraction(find(record, "eta").or(index))?;
    if !material.a.is_constant() {
        material.flags |= DISPERSIVE;
    }
    Ok((material, [1.; 3]))
}

/// Whether a coat has an `albedo` other than black.
fn scatters_inside(record: &MaterialRecord) -> bool {
    let albedo = find(record, "albedo");
    albedo.is_some_and(|p| p.floats.is_empty() || p.floats.iter().any(|v| *v != 0.))
}

impl Material {
    /// All of a coat but what is below it.
    fn read_coat(
        &mut self,
        record: &MaterialRecord,
        prefix: &str,
        textures: &mut Textures,
        curves: &mut Curves,
    ) -> Result<(), String> {
        self.read_roughness(record, prefix, textures, curves)?;
        let eta = find(record, &format!("{prefix}eta"));
        // Unlike glass, for which pbrt falls back to 1.5.
        self.b = if eta.is_some_and(|p| p.floats == [0.]) {
            Spectrum::constant(1.)
        } else {
            curves.index_of_refraction(eta)?
        };
        if !self.b.is_constant() {
            self.flags |= DISPERSIVE;
        }
        match float(record, "thickness", textures, curves)?.unwrap_or(Float::Constant(0.01)) {
            Float::Constant(value) => self.amount = value,
            Float::Program(program) => self.amount_program = program,
        }
        // `nsamples` only changes the noise.
        let steps = find(record, "maxdepth").and_then(|p| p.floats.first());
        self.children[0] = steps.map_or(10, |v| (*v as u32).max(1));
        Ok(())
    }
}

/// The materials a material names, as ids of `records`; at least one.
fn children(records: &[MaterialRecord], id: u64) -> Result<Vec<u64>, String> {
    let names = find(&records[id as usize], "materials").map(|p| &p.texts[..]);
    let names = names.filter(|names| !names.is_empty());
    let find = |name: &String| {
        let at = records.iter().position(|r| r.name.as_ref() == Some(name));
        at.map(|at| at as u64)
            .ok_or_else(|| format!("there is no material \"{name}\""))
    };
    let names = names.ok_or("\"materials\" names none")?;
    names.iter().map(find).collect()
}

fn mix_children(records: &[MaterialRecord], id: u64) -> Result<[u64; 2], String> {
    let ids = children(records, id)?;
    let two = ids.first_chunk::<2>().copied();
    two.ok_or_else(|| "\"materials\" does not name two".into())
}

pub(crate) fn is_gltf(record: &MaterialRecord) -> bool {
    matches!(record.implementation.as_str(), "gltf" | "mtoon")
}

/// The "emissive" that material `id` shines with.
pub(crate) fn emitter(records: &[MaterialRecord], id: u64) -> Option<&MaterialRecord> {
    let mut id = id;
    // A glTF material names an "add", which names the "emissive".
    for _ in 0..3 {
        let record = records.get(id as usize)?;
        let ids = match record.implementation.as_str() {
            "emissive" => return Some(record),
            "gltf" | "mtoon" | "add" => children(records, id).ok()?,
            _ => return None,
        };
        let emissive = |id: &&u64| records[**id as usize].implementation == "emissive";
        id = *ids.iter().find(emissive).or(ids.first())?;
    }
    None
}

/// How much of a glTF material's shapes is there: its `export_alpha`, times
/// their own alpha where both are numbers, as export has it.
pub(crate) fn coverage(
    record: &MaterialRecord,
    own: Option<&PreviewParameter>,
) -> Option<PreviewParameter> {
    let mut alpha = find(record, "export_alpha")?.clone();
    // A mask is already in the preview's alpha of the shape.
    let masked = find(record, "alpha_mode").is_some_and(|p| p.texts == ["mask"]);
    if let (Some(own), false, [value]) = (own, masked, &mut alpha.floats[..]) {
        match own.floats[..] {
            [own] => *value *= own,
            _ if *value == 1. => return None,
            _ => {}
        }
    }
    Some(alpha)
}

impl Materials {
    fn mix(
        &mut self,
        records: &[MaterialRecord],
        id: u64,
        textures: &mut Textures,
        curves: &mut Curves,
    ) -> Result<([u64; 2], Float), String> {
        let children = mix_children(records, id)?;
        if !self.fits(records, id, MAX_MIXES) {
            return Err("its materials are mixes too many times over".into());
        }
        let amount = float(&records[id as usize], "amount", textures, curves)?;
        Ok((children, amount.unwrap_or(Float::Constant(0.5))))
    }

    /// An "emissive", or an "add" of one and a material that scatters.
    fn glowing(
        &mut self,
        records: &[MaterialRecord],
        id: u64,
        textures: &mut Textures,
        curves: &mut Curves,
        notes: &mut Vec<TraceNote>,
    ) -> Result<(Material, [f32; 3], u32), String> {
        if !self.fits(records, id, MAX_MIXES) {
            return Err("its materials are mixes too many times over".into());
        }
        let mut out = (Material::new(DIFFUSE), [0.; 3], 0);
        let ids = match records[id as usize].implementation.as_str() {
            "add" => children(records, id)?,
            _ => vec![id],
        };
        let is_emissive = |id: &u64| records[*id as usize].implementation == "emissive";
        let (emitters, others): (Vec<_>, Vec<_>) = ids.into_iter().partition(is_emissive);
        if emitters.len() > 1 || others.len() > 1 {
            return Err("it adds up more than one light and one material".into());
        }
        if let Some(other) = others.first() {
            let index = self.add(records, *other, textures, curves, notes) as usize;
            out = (
                self.table[index],
                self.albedos[index],
                self.albedo_programs[index],
            );
        }
        if let Some(emitter) = emitters.first() {
            let record = &records[*emitter as usize];
            let scale = find(record, "scale").and_then(|p| p.floats.first());
            out.0.emission = textures
                .emission(find(record, "L"), *scale.unwrap_or(&1.), curves)
                .map_err(|reason| format!("\"L\": {reason}"))?;
        }
        Ok(out)
    }

    /// Whether material `id` leads through at most `mixes` mixes.
    fn fits(&mut self, records: &[MaterialRecord], id: u64, mixes: u32) -> bool {
        match records[id as usize].implementation.as_str() {
            "mix" => {}
            "gltf" | "mtoon" | "add" => {
                // An "add" may name itself. One that names nothing becomes
                // grey on its own.
                return children(records, id).map_or(true, |ids| {
                    mixes > 0 && ids.iter().all(|id| self.fits(records, *id, mixes - 1))
                });
            }
            _ => return true,
        }
        if let Some(known) = self.fitting.get(&(id, mixes)) {
            return *known;
        }
        let fits = match mix_children(records, id) {
            Ok(ids) => mixes > 0 && ids.iter().all(|id| self.fits(records, *id, mixes - 1)),
            // It becomes grey on its own.
            Err(_) => true,
        };
        self.fitting.insert((id, mixes), fits);
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::Images;
    use crate::scene::tests::ROOM;

    /// The material of the scene's only shape.
    fn read(world: &str) -> (Materials, u32, Vec<TraceNote>, Curves) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, format!("WorldBegin\n{world}\nShape \"disk\"\n")).unwrap();
        let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
        let manifest = scene.manifest;
        let id = manifest.draws[0].material_id.unwrap();
        let (mut materials, mut curves) = (Materials::new(), Curves::new());
        let mut notes = Vec::new();
        let blobs = crate::scene::borrowed(&scene.blobs);
        let images = Images::new(&blobs, ROOM.images);
        let mut textures = Textures::new(&manifest.textures, images);
        let mut add = |notes: &mut Vec<TraceNote>| {
            materials.add(&manifest.materials, id, &mut textures, &mut curves, notes)
        };
        let index = add(&mut notes);
        let again = add(&mut Vec::new());
        assert_eq!(index, again);
        assert_eq!(materials.table.len(), materials.albedos.len());
        (materials, index, notes, curves)
    }

    /// The same, when nothing is to be noted.
    fn plain(world: &str) -> (Materials, Material, Curves) {
        let (materials, index, notes, curves) = read(world);
        assert!(notes.is_empty(), "{world}: {notes:?}");
        let material = materials.table[index as usize];
        (materials, material, curves)
    }

    #[test]
    fn every_program_and_normal_map_counts_as_textured() {
        let plain = Material::new(DIFFUSE);
        assert!(!plain.is_textured());
        for textured in [
            Material {
                reflectance: 1,
                ..plain
            },
            Material {
                roughness: [1, 0],
                ..plain
            },
            Material {
                roughness: [0, 1],
                ..plain
            },
            Material {
                amount_program: 1,
                ..plain
            },
            Material {
                normal_map: 1,
                ..plain
            },
        ] {
            assert!(textured.is_textured(), "{textured:?}");
        }
    }

    #[test]
    fn roughness_is_remapped_like_pbrt() {
        for kind in ["conductor", "dielectric"] {
            for (parameters, alpha) in [
                ("", [0., 0.]),
                ("\"float roughness\" .25", [0.5, 0.5]),
                (
                    "\"float roughness\" .25 \"bool remaproughness\" false",
                    [0.25, 0.25],
                ),
                (
                    "\"float roughness\" .25 \"float uroughness\" .04",
                    [0.2, 0.5],
                ),
                ("\"float vroughness\" -1", [0., 0.]),
            ] {
                let (_, material, _) = plain(&format!("Material \"{kind}\" {parameters}"));
                assert_eq!(material.alpha, alpha, "{kind} {parameters}");
            }
        }
    }

    #[test]
    fn a_conductor_defaults_to_copper() {
        let (_, copper, mut curves) = plain("Material \"conductor\"");
        assert_eq!((copper.kind, copper.flags), (CONDUCTOR, 0));
        assert_eq!(copper.a, curves.named("metal-Cu-eta"));
        assert_eq!(copper.b, curves.named("metal-Cu-k"));
        let (_, partly, mut curves) = plain("Material \"conductor\" \"float eta\" 2");
        assert_eq!(partly.a, Spectrum::constant(2.));
        assert_eq!(partly.b, curves.named("metal-Cu-k"));
        let (_, colored, _) = plain("Material \"conductor\" \"rgb reflectance\" [.8 .6 .3]");
        assert_eq!((colored.kind, colored.flags), (CONDUCTOR, REFLECTANCE));
    }

    #[test]
    fn hair_takes_the_first_of_its_colors() {
        let (_, brown, mut curves) = plain("Material \"hair\"");
        assert_eq!((brown.kind, brown.flags, brown.amount), (HAIR, 0, 2.));
        assert_eq!(
            (brown.alpha, brown.b),
            ([0.3; 2], Spectrum::constant(1.55f32.into()))
        );
        let rgb = |floats: [f64; 3]| PreviewParameter {
            name: "sigma_a".into(),
            value_type: "rgb".into(),
            floats: floats.into(),
            texts: Vec::new(),
            truncated: false,
        };
        let pigment = [0.419, 0.697, 1.37].map(|v| 1.3 * v);
        assert_eq!(brown.a, curves.unbounded(&rgb(pigment)).unwrap());
        let (_, red, mut curves) = plain("Material \"hair\" \"float pheomelanin\" 1");
        assert_eq!(red.a, curves.unbounded(&rgb([0.187, 0.4, 1.05])).unwrap());
        let color = "\"rgb color\" [.8 .5 .2] \"float eumelanin\" 3";
        let (materials, dyed, _) = plain(&format!("Material \"hair\" {color}"));
        assert_eq!(dyed.flags, REFLECTANCE);
        assert_eq!(materials.albedos.last(), Some(&[0.8, 0.5, 0.2]));
        let all = format!("Material \"hair\" {color} \"rgb sigma_a\" [3 2 1] \"float beta_n\" 0");
        let (_, absorbs, mut curves) = plain(&all);
        assert_eq!((absorbs.flags, absorbs.alpha), (0, [0.3, 0.01]));
        assert_eq!(absorbs.a, curves.unbounded(&rgb([3., 2., 1.])).unwrap());
    }

    #[test]
    fn a_subsurface_takes_the_first_of_its_forms() {
        let rgb = |floats: [f64; 3]| PreviewParameter {
            name: "sigma".into(),
            value_type: "rgb".into(),
            floats: floats.into(),
            texts: Vec::new(),
            truncated: false,
        };
        let header = |materials: &Materials, material: Material| {
            let first = material.children[0] as usize * 256;
            f32::from_bits(materials.tables.words[first])
        };
        let (materials, milk, mut curves) = plain("Material \"subsurface\"");
        assert_eq!((milk.kind, milk.flags, milk.amount), (SUBSURFACE, 0, 1.));
        assert_eq!(header(&materials, milk), 1.33);
        let whole = [[0.0011, 0.0024, 0.014], [2.55, 3.21, 3.77]];
        let whole = whole.map(|v| curves.unbounded(&rgb(v)).unwrap());
        assert_eq!([milk.a, milk.b], whole);
        let [r, g, b] = *materials.albedos.last().unwrap();
        assert!(r > g && g > b && r < 1. && b > 0.5, "{r} {g} {b}");

        let color = "\"rgb reflectance\" [.8 .5 .2]";
        let (materials, colored, _) = plain(&format!("Material \"subsurface\" {color}"));
        assert_eq!(colored.flags, REFLECTANCE);
        assert_eq!(colored.b, Spectrum::constant(1.));
        assert_eq!(materials.albedos.last(), Some(&[0.8, 0.5, 0.2]));

        let sigmas = format!("{color} \"rgb sigma_a\" [3 2 1] \"rgb sigma_s\" [1 2 3]");
        let (materials, sigma, mut curves) = plain(&format!(
            "Material \"subsurface\" {sigmas} \"float eta\" -1 \"float roughness\" 4 \"float scale\" 7"
        ));
        assert_eq!((sigma.flags, sigma.alpha, sigma.amount), (0, [1.; 2], 7.));
        assert_eq!(header(&materials, sigma), 1.33);
        let both = [[3., 2., 1.], [1., 2., 3.]].map(|v| curves.unbounded(&rgb(v)).unwrap());
        assert_eq!([sigma.a, sigma.b], both);

        // A name goes before all, and leaves g out.
        let (materials, skin, mut curves) = plain(&format!(
            "Material \"subsurface\" \"string name\" \"Skin1\" {sigmas} \"float g\" .9"
        ));
        let known = [[0.032, 0.17, 0.48], [0.74, 0.88, 1.01]];
        assert_eq!(
            [skin.a, skin.b],
            known.map(|v| curves.unbounded(&rgb(v)).unwrap())
        );
        let first = skin.children[0] as usize * 256;
        let table = crate::subsurface::table(0., 1.33).unwrap();
        assert_eq!(
            materials.tables.words[first..][..table.len()],
            *bytemuck::cast_slice::<f32, u32>(&table)
        );
    }

    #[test]
    fn subsurface_textures_replace_each_coefficient() {
        let half = "\"float amount\" .5";
        let textures = format!(
            "Texture \"t\" \"spectrum\" \"mix\" \"rgb tex1\" [1 2 3] \"rgb tex2\" [3 2 1] {half}\n\
             Texture \"u\" \"spectrum\" \"mix\" \"rgb tex1\" [.1 .2 .3] \"rgb tex2\" [.3 .2 .1] {half}\n"
        );
        for (names, flags) in [
            (["sigma_a", "sigma_s"], 0),
            (["reflectance", "mfp"], REFLECTANCE),
        ] {
            let parameters = format!(
                "\"texture {}\" \"t\" \"texture {}\" \"u\"",
                names[0], names[1]
            );
            let world = format!("{textures}Material \"subsurface\" {parameters}");
            let (materials, both, _) = plain(&world);
            assert_eq!((both.kind, both.flags), (SUBSURFACE, flags));
            let programs = [both.reflectance, both.amount_program];
            assert!(programs[0] != 0 && programs[1] != 0 && programs[0] != programs[1]);
            let albedo = if flags == 0 { 0 } else { both.reflectance };
            assert_eq!(materials.albedo_programs.last(), Some(&albedo));
        }
    }

    #[test]
    fn a_leaf_has_a_color_for_each_side() {
        let (materials, leaf, _) = plain("Material \"diffusetransmission\"");
        assert_eq!((leaf.kind, leaf.amount), (LEAF, 1.));
        assert_eq!([leaf.a, leaf.b], [Spectrum::constant(0.25); 2]);
        assert_eq!(materials.albedos.last(), Some(&[0.25; 3]));
        let (materials, leaf, _) = plain(
            "Material \"diffusetransmission\" \"float scale\" 2 \
             \"rgb reflectance\" [.1 .2 .9] \"spectrum transmittance\" [400 .3 700 .3]",
        );
        assert_eq!(leaf.amount, 2.);
        assert_ne!(leaf.a, leaf.b);
        assert_eq!(materials.albedos.last(), Some(&[0.2, 0.4, 1.]));
    }

    #[test]
    fn a_dispersive_glass_is_flagged() {
        for (name, kind) in [("dielectric", DIELECTRIC), ("thindielectric", THIN)] {
            for (parameters, flags, eta) in [
                ("", 0, Some(1.5)),
                ("\"float eta\" 1.33", 0, Some(1.33)),
                ("\"spectrum eta\" \"glass-BK7\"", DISPERSIVE, None),
            ] {
                let (_, glass, _) = plain(&format!("Material \"{name}\" {parameters}"));
                assert_eq!((glass.kind, glass.flags), (kind, flags), "{parameters}");
                if let Some(eta) = eta {
                    assert_eq!(glass.a, Spectrum::constant(eta));
                }
            }
        }
    }

    #[test]
    fn a_coat_reads_its_parameters_like_pbrt() {
        let (_, coat, _) = plain("Material \"coateddiffuse\"");
        assert_eq!((coat.kind, coat.flags), (COATED, 0));
        assert_eq!(
            (coat.a, coat.b),
            (Spectrum::constant(0.5), Spectrum::constant(1.5))
        );
        assert_eq!(
            (coat.alpha, coat.amount, coat.children[0]),
            ([0.; 2], 0.01, 10)
        );
        let (_, coat, _) = plain(
            "Material \"coateddiffuse\" \"float roughness\" .25 \"float eta\" 1.3 \"float thickness\" .2 \
             \"integer maxdepth\" 3 \"integer nsamples\" 4 \"rgb albedo\" [0 0 0]",
        );
        assert_eq!(coat.b, Spectrum::constant(1.3));
        assert_eq!(
            (coat.alpha, coat.amount, coat.children[0]),
            ([0.5; 2], 0.2, 3)
        );
        let (_, coat, _) = plain("Material \"coateddiffuse\" \"float eta\" 0");
        assert_eq!(coat.b, Spectrum::constant(1.));
        let (_, coat, _) = plain("Material \"coateddiffuse\" \"spectrum eta\" \"glass-BK7\"");
        assert_eq!(coat.flags, DISPERSIVE);
        let texture = "Texture \"t\" \"float\" \"constant\" \"float value\" .3\n";
        let (_, coat, _) = plain(&format!(
            "{texture}Material \"coateddiffuse\" \"texture thickness\" \"t\""
        ));
        assert!(coat.amount == 0.3 || coat.amount_program != 0);
        let hazy = "Material \"coateddiffuse\" \"rgb albedo\" [.1 0 0]";
        let (materials, index, notes, _) = read(hazy);
        assert_eq!(materials.table[index as usize].kind, COATED);
        assert!(
            notes.len() == 1 && notes[0].message.contains("haze"),
            "{notes:?}"
        );
    }

    #[test]
    fn a_coated_metal_reads_both_sides_like_pbrt() {
        let read = |parameters: &str| {
            let (materials, coat, curves) =
                plain(&format!("Material \"coatedconductor\" {parameters}"));
            assert_eq!(coat.kind, COATED_METAL);
            let base = materials.table[coat.children[1] as usize];
            assert_eq!(base.kind, CONDUCTOR);
            (coat, base, curves)
        };
        let (coat, base, mut curves) = read("");
        assert_eq!((coat.alpha, base.alpha), ([0.; 2], [0.; 2]));
        assert_eq!((coat.amount, coat.children[0]), (0.01, 10));
        assert_eq!(coat.b, Spectrum::constant(1.5));
        assert_eq!(base.a, curves.named("metal-Cu-eta"));
        assert_eq!(base.b, curves.named("metal-Cu-k"));
        let (coat, base, _) = read(
            "\"float interface.roughness\" .25 \"float interface.eta\" 1.3 \"float conductor.uroughness\" .04 \
             \"float conductor.vroughness\" .09 \"rgb reflectance\" [.5 .5 .5]",
        );
        assert_eq!((coat.alpha, base.alpha), ([0.5; 2], [0.2, 0.3]));
        assert_eq!(coat.b, Spectrum::constant(1.3));
        assert_eq!(base.flags, REFLECTANCE);
        let (coat, base, _) = read(
            "\"float interface.roughness\" .25 \"float conductor.roughness\" .5 \"bool remaproughness\" false",
        );
        assert_eq!((coat.alpha, base.alpha), ([0.25; 2], [0.5; 2]));
    }

    const GLOW: &str = "MakeNamedMaterial \"d\" \"string type\" \"conductor\"\n\
MakeNamedMaterial \"e\" \"string type\" \"emissive\" \"rgb L\" [1 2 3]\n\
MakeNamedMaterial \"de\" \"string type\" \"add\" \"string materials\" [\"d\" \"e\"]\n";

    #[test]
    fn an_add_shines_and_scatters() {
        let (_, metal, _) = plain(&format!("{GLOW}NamedMaterial \"de\""));
        assert_eq!(metal.kind, CONDUCTOR);
        assert_ne!(metal.emission, 0);
        let (_, alone, _) = plain(&format!("{GLOW}NamedMaterial \"e\""));
        assert_eq!((alone.kind, alone.a), (DIFFUSE, Spectrum::constant(0.)));
        assert_ne!(alone.emission, 0);
        // What it adds to stays as it is.
        let (_, metal, _) = plain(&format!("{GLOW}NamedMaterial \"d\""));
        assert_eq!(metal.emission, 0);
        for (world, reason) in [
            ("Material \"add\"", "names none"),
            (
                "Material \"add\" \"string materials\" [\"d\" \"d\"]",
                "more than one",
            ),
            (
                "MakeNamedMaterial \"x\" \"string type\" \"add\" \"string materials\" [\"x\"]\nNamedMaterial \"x\"",
                "too many",
            ),
        ] {
            let (_, index, notes, _) = read(&format!("{GLOW}{world}"));
            assert_eq!((index, notes.len()), (0, 1), "{world}: {notes:?}");
            assert!(notes[0].message.contains(reason), "{notes:?}");
        }
        let mix = "Material \"mix\" \"string materials\" [\"de\" \"d\"]";
        let (_, _, notes, _) = read(&format!("{GLOW}{mix}"));
        assert!(notes.len() == 1 && notes[0].message.contains("inside a mix"));
    }

    #[test]
    fn a_gltf_material_is_what_it_names() {
        for (name, notes) in [("gltf", 0), ("mtoon", 1)] {
            let world = format!("{GLOW}Material \"{name}\" \"string materials\" [\"d\"]");
            let (materials, index, found, _) = read(&world);
            assert_eq!(materials.table[index as usize].kind, CONDUCTOR);
            assert_eq!(found.len(), notes, "{found:?}");
        }
        // One that was made for Lit only.
        let (_, index, notes, _) = read("Material \"gltf\"");
        assert_eq!((index, notes.len()), (0, 1), "{notes:?}");
    }

    #[test]
    fn export_alpha_covers_a_shape_like_export() {
        let number = |v: &[f64]| PreviewParameter {
            value_type: if v.is_empty() { "texture" } else { "float" }.into(),
            name: "alpha".into(),
            floats: v.to_vec(),
            texts: Vec::new(),
            truncated: false,
        };
        let covered = |alpha: &[f64], mode: &str, own: Option<&[f64]>| {
            let mut export = number(alpha);
            export.name = "export_alpha".into();
            let mut mode_of = number(&[]);
            (mode_of.name, mode_of.texts) = ("alpha_mode".into(), vec![mode.into()]);
            let record = MaterialRecord {
                implementation: "gltf".into(),
                resource_id: None,
                name: None,
                source: None,
                parameters: vec![export, mode_of],
            };
            coverage(&record, own.map(number).as_ref()).map(|p| p.floats)
        };
        assert_eq!(covered(&[0.5], "blend", None), Some(vec![0.5]));
        assert_eq!(covered(&[0.5], "blend", Some(&[0.5])), Some(vec![0.25]));
        // The shape's own texture stays unless the material has a say.
        assert_eq!(covered(&[1.], "opaque", Some(&[])), None);
        assert_eq!(covered(&[0.5], "blend", Some(&[])), Some(vec![0.5]));
        assert_eq!(covered(&[], "blend", Some(&[0.5])), Some(vec![]));
        // The preview scales a mask's alpha for its own cut.
        assert_eq!(covered(&[1.], "mask", Some(&[0.7])), Some(vec![1.]));
    }

    #[test]
    fn only_a_pane_reads_index() {
        for (name, eta) in [("thindielectric", 1.33), ("dielectric", 1.5)] {
            let (_, glass, _) = plain(&format!("Material \"{name}\" \"float index\" 1.33"));
            assert_eq!(glass.a, Spectrum::constant(eta), "{name}");
        }
    }

    const NAMED: &str = "MakeNamedMaterial \"a\" \"string type\" \"diffuse\"\n\
MakeNamedMaterial \"b\" \"string type\" \"conductor\"\n\
MakeNamedMaterial \"c\" \"string type\" \"interface\"\n\
MakeNamedMaterial \"ab\" \"string type\" \"mix\" \"string materials\" [\"a\" \"b\"] \"float amount\" .25\n";

    #[test]
    fn a_mix_points_at_its_children() {
        let mix = format!("{NAMED}Material \"mix\" \"string materials\" [\"ab\" \"b\"]");
        let (materials, outer, _) = plain(&mix);
        assert_eq!((outer.kind, outer.amount), (MIX, 0.5));
        let child = |mix: Material, i: usize| materials.table[mix.children[i] as usize];
        let inner = child(outer, 0);
        assert_eq!((inner.kind, inner.amount), (MIX, 0.25));
        assert_eq!(child(inner, 0).kind, DIFFUSE);
        assert_eq!(child(inner, 1).kind, CONDUCTOR);
        // The metal they share is stored once.
        assert_eq!(outer.children[1], inner.children[1]);
    }

    #[test]
    fn an_interface_child_is_a_pane_of_air() {
        let mix = format!("{NAMED}Material \"mix\" \"string materials\" [\"a\" \"c\"]");
        let (materials, mix, _) = plain(&mix);
        let air = materials.table[mix.children[1] as usize];
        assert_eq!((air.kind, air.alpha), (DIELECTRIC, [0.; 2]));
        assert_eq!(air.a, Spectrum::constant(1.));
    }

    /// `count` mixes, each inside the next.
    fn nested(count: usize) -> String {
        let mut world = NAMED.to_owned();
        let mut inner = "a".to_owned();
        for i in 1..count {
            world += &format!(
                "MakeNamedMaterial \"m{i}\" \"string type\" \"mix\" \"string materials\" [\"{inner}\" \"b\"]\n"
            );
            inner = format!("m{i}");
        }
        world + &format!("Material \"mix\" \"string materials\" [\"{inner}\" \"b\"]")
    }

    #[test]
    fn a_broken_mix_is_grey_with_one_note() {
        plain(&nested(16));
        for world in [
            nested(17),
            nested(5000),
            format!("{NAMED}Material \"mix\" \"string materials\" [\"a\"]"),
            format!("{NAMED}Material \"mix\" \"string materials\" [\"a\" \"zzz\"]"),
            format!("{NAMED}Material \"mix\""),
            "MakeNamedMaterial \"x\" \"string type\" \"mix\" \"string materials\" [\"x\" \"x\"]\n\
             NamedMaterial \"x\""
                .into(),
        ] {
            let (materials, index, notes, _) = read(&world);
            assert_eq!((index, notes.len()), (0, 1), "{notes:?}");
            assert_eq!(materials.table.len(), 1);
            assert!(notes[0].message.contains("\"mix\" is shown as grey"));
        }
    }

    #[test]
    fn mixes_that_share_mixes_do_not_explode() {
        let mut world = NAMED.to_owned();
        let mut inner = "ab".to_owned();
        for i in 0..14 {
            world += &format!(
                "MakeNamedMaterial \"m{i}\" \"string type\" \"mix\" \"string materials\" [\"{inner}\" \"{inner}\"]\n"
            );
            inner = format!("m{i}");
        }
        for i in 0..300 {
            world += &format!(
                "Material \"mix\" \"string materials\" [\"{inner}\" \"{inner}\"] \"float amount\" .{i:03}\nShape \"disk\"\n"
            );
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, format!("WorldBegin\n{world}")).unwrap();
        let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
        let started = std::time::Instant::now();
        let room = crate::scene::Capacity {
            vertices: 1 << 20,
            indices: 1 << 20,
            ..ROOM
        };
        let prepared = crate::scene::prepare(&scene.manifest, &scene.blobs, &room).unwrap();
        assert!(prepared.notes.is_empty(), "{:?}", prepared.notes);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn unsupported_inputs_are_grey_with_a_note() {
        let long: Vec<_> = (0..70).map(|i| format!("{} 1.5", 300 + i)).collect();
        let long = format!(
            "Material \"conductor\" \"spectrum eta\" [{}]",
            long.join(" ")
        );
        let texture = "Texture \"t\" \"float\" \"constant\" \"float value\" .3\n\
Texture \"t\" \"spectrum\" \"constant\" \"rgb value\" [.3 .3 .3]\n";
        for (material, reason) in [
            (
                "Material \"conductor\" \"texture roughness\" \"u\"",
                "roughness",
            ),
            (
                "Material \"dielectric\" \"texture vroughness\" \"u\"",
                "vroughness",
            ),
            ("Material \"conductor\" \"texture eta\" \"t\"", "eta"),
            (
                "Material \"conductor\" \"rgb reflectance\" [.5 .5 .5] \"rgb k\" [1 2 3]",
                "reflectance",
            ),
            (
                "Material \"mix\" \"string materials\" [\"a\" \"b\"] \"texture amount\" \"u\"",
                "amount",
            ),
            (long.as_str(), "eta"),
            ("Material \"velvet\"", "velvet"),
            ("Material \"subsurface\" \"string name\" \"Glue\"", "Glue"),
            ("Material \"subsurface\" \"rgb sigma_s\" [1 1 1]", "sigma_a"),
            ("Material \"subsurface\" \"float g\" 1", "do not work"),
            (
                "Material \"coatedconductor\" \"rgb reflectance\" [.5 .5 .5] \"rgb conductor.k\" [1 2 3]",
                "reflectance",
            ),
        ] {
            let (materials, index, notes, _) = read(&format!("{NAMED}{texture}{material}"));
            assert_eq!((index, notes.len()), (0, 1), "{material}: {notes:?}");
            assert_eq!(materials.albedos[0], [0.5; 3]);
            let message = &notes[0].message;
            assert!(message.contains("is shown as grey diffuse"), "{message}");
            assert!(message.contains(reason), "{message}");
        }
    }

    #[test]
    fn an_unsupported_child_keeps_the_mix() {
        let world = "MakeNamedMaterial \"a\" \"string type\" \"velvet\"\n\
MakeNamedMaterial \"b\" \"string type\" \"conductor\"\n\
Material \"mix\" \"string materials\" [\"a\" \"b\"]";
        let (materials, index, notes, _) = read(world);
        assert_eq!(notes.len(), 1);
        let mix = materials.table[index as usize];
        assert_eq!((mix.kind, mix.children[0]), (MIX, 0));
    }

    #[test]
    fn albedos_feed_the_denoiser() {
        let albedo = |world: &str| {
            let (materials, index, notes, _) = read(world);
            assert!(notes.is_empty(), "{notes:?}");
            materials.albedos[index as usize].map(f64::from)
        };
        let grey = |actual: [f64; 3], expected: f64| {
            let near = actual.iter().all(|v| (v - expected).abs() < 1e-3);
            assert!(near, "{actual:?} is not {expected}");
        };
        let mirror = "\"conductor\" \"rgb reflectance\" [.5 .5 .5]";
        grey(albedo(&format!("Material {mirror}")), 0.5);
        grey(albedo("Material \"dielectric\""), 1.);
        grey(albedo("Material \"thindielectric\""), 1.);
        let mixed = "MakeNamedMaterial \"m\" \"string type\" \"conductor\" \"rgb reflectance\" [.5 .5 .5]\n\
MakeNamedMaterial \"g\" \"string type\" \"dielectric\"\n\
Material \"mix\" \"string materials\" [\"m\" \"g\"] \"float amount\" .25";
        grey(albedo(mixed), 0.625);
        let [r, g, b] = albedo(
            "Material \"conductor\" \"spectrum eta\" \"metal-Au-eta\" \"spectrum k\" \"metal-Au-k\"",
        );
        assert!(
            r > 0.9 && g < 0.9 && b < 0.5 && r > g && g > b,
            "{r} {g} {b}"
        );
    }
}
