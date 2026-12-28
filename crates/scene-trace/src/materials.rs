//! The scene's materials as the table the shader reads.
use crate::lights::is_true;
use crate::scene::TraceNote;
use crate::spectra::{Curves, Spectrum};
use protocol::geometry::{MaterialRecord, PreviewParameter};
use std::collections::BTreeMap;

/// `KIND_*` in bsdf.wgsl and trace.wgsl.
pub(crate) const DIFFUSE: u32 = 0;
pub(crate) const CONDUCTOR: u32 = 1;
pub(crate) const DIELECTRIC: u32 = 2;
pub(crate) const THIN: u32 = 3;
pub(crate) const MIX: u32 = 4;
/// The index of refraction changes with the wavelength.
pub(crate) const DISPERSIVE: u32 = 1;
/// `a` is a conductor's reflectance, not its eta.
pub(crate) const REFLECTANCE: u32 = 2;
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
    /// A mix's materials, and how likely the second one is.
    pub children: [u32; 2],
    pub amount: f32,
    pub pad: u32,
    /// The reflectance or eta, and a conductor's k.
    pub a: Spectrum,
    pub b: Spectrum,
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
        }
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
    /// Where in the table a material of the manifest is.
    known: BTreeMap<u64, u32>,
}

impl Materials {
    pub(crate) fn new() -> Self {
        let mut grey = Material::new(DIFFUSE);
        grey.a = Spectrum::constant(DEFAULT_ALBEDO.into());
        Self {
            table: vec![grey],
            albedos: vec![[DEFAULT_ALBEDO; 3]],
            known: BTreeMap::new(),
        }
    }

    /// The table's index for material `id` of `records`, which must exist.
    pub(crate) fn add(
        &mut self,
        records: &[MaterialRecord],
        id: u64,
        curves: &mut Curves,
        notes: &mut Vec<TraceNote>,
    ) -> u32 {
        if let Some(index) = self.known.get(&id) {
            return *index;
        }
        let record = &records[id as usize];
        let name = &record.implementation;
        let mut note = |message: String| {
            notes.push(TraceNote {
                pick_id: None,
                message,
            })
        };
        let bumpy = record.parameters.iter().any(|p| {
            (p.matches("normalmap") || p.matches("displacement"))
                && p.texts.iter().any(|name| !name.is_empty())
        });
        if bumpy {
            note(format!(
                "the bumps of material \"{name}\" are not traced yet"
            ));
        }
        let read = match name.as_str() {
            "diffuse" => diffuse(record, curves),
            "conductor" => conductor(record, curves),
            "dielectric" => glass(record, DIELECTRIC, curves),
            "thindielectric" => glass(record, THIN, curves),
            // Inside a mix, pbrt makes this glass that bends nothing.
            "interface" => {
                let mut air = Material::new(DIELECTRIC);
                air.a = Spectrum::constant(1.);
                Ok((air, [1.; 3]))
            }
            "mix" => mix(records, id).map(|(children, amount)| {
                let mut mix = Material::new(MIX);
                mix.children = children.map(|child| self.add(records, child, curves, notes));
                mix.amount = amount;
                let [first, second] = mix.children.map(|child| self.albedos[child as usize]);
                let share = amount.clamp(0., 1.);
                let albedo = std::array::from_fn(|i| first[i] * (1. - share) + second[i] * share);
                (mix, albedo)
            }),
            _ => Err(String::new()),
        };
        let index = match read {
            Ok((material, albedo)) => {
                self.table.push(material);
                self.albedos.push(albedo);
                self.table.len() as u32 - 1
            }
            Err(reason) => {
                let colon = if reason.is_empty() { "" } else { ": " };
                notes.push(TraceNote {
                    pick_id: None,
                    message: format!("material \"{name}\" is shown as grey diffuse{colon}{reason}"),
                });
                0
            }
        };
        self.known.insert(id, index);
        index
    }
}

fn find<'a>(record: &'a MaterialRecord, name: &str) -> Option<&'a PreviewParameter> {
    record.parameters.iter().find(|p| p.matches(name))
}

/// A constant float, or `None` when it is not given.
fn number(record: &MaterialRecord, name: &str) -> Result<Option<f32>, String> {
    let Some(parameter) = find(record, name) else {
        return Ok(None);
    };
    match parameter.floats[..] {
        [value, ..] if parameter.texts.is_empty() => Ok(Some(value as f32)),
        _ => Err(format!(
            "\"{} {name}\" is not supported yet",
            parameter.value_type
        )),
    }
}

fn alpha(record: &MaterialRecord) -> Result<[f32; 2], String> {
    let both = number(record, "roughness")?.unwrap_or(0.);
    let remap = find(record, "remaproughness").is_none_or(is_true);
    let mut alpha = [both; 2];
    for (alpha, name) in alpha.iter_mut().zip(["uroughness", "vroughness"]) {
        let roughness = number(record, name)?.unwrap_or(*alpha).max(0.);
        *alpha = if remap { roughness.sqrt() } else { roughness };
    }
    Ok(alpha)
}

type Read = Result<(Material, [f32; 3]), String>;

fn diffuse(record: &MaterialRecord, curves: &mut Curves) -> Read {
    let mut material = Material::new(DIFFUSE);
    let Some(parameter) = find(record, "reflectance") else {
        material.a = Spectrum::constant(DEFAULT_ALBEDO.into());
        return Ok((material, [DEFAULT_ALBEDO; 3]));
    };
    material.a = curves.reflectance(parameter)?;
    Ok((material, declared_color(parameter, &material.a, curves)))
}

fn declared_color(parameter: &PreviewParameter, read: &Spectrum, curves: &Curves) -> [f32; 3] {
    match parameter.floats[..] {
        // As declared, like the viewport shows it.
        [r, g, b] if parameter.value_type == "rgb" => [r, g, b].map(|v| v as f32),
        _ => curves.color(read),
    }
}

fn conductor(record: &MaterialRecord, curves: &mut Curves) -> Read {
    let mut material = Material::new(CONDUCTOR);
    material.alpha = alpha(record)?;
    let [eta, k] = ["eta", "k"].map(|name| find(record, name));
    if let Some(reflectance) = find(record, "reflectance") {
        if eta.is_some() || k.is_some() {
            return Err("\"reflectance\" does not go with \"eta\" and \"k\"".into());
        }
        material.flags = REFLECTANCE;
        material.a = curves.reflectance(reflectance)?;
        let albedo = declared_color(reflectance, &material.a, curves);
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

fn glass(record: &MaterialRecord, kind: u32, curves: &mut Curves) -> Read {
    let mut material = Material::new(kind);
    if kind == DIELECTRIC {
        material.alpha = alpha(record)?;
    }
    // pbrt-r4 also takes a pane's "index".
    let index = find(record, "index").filter(|_| kind == THIN);
    material.a = curves.index_of_refraction(find(record, "eta").or(index))?;
    if !material.a.is_constant() {
        material.flags = DISPERSIVE;
    }
    Ok((material, [1.; 3]))
}

/// The materials a mix names, as ids of `records`.
fn mix_children(records: &[MaterialRecord], id: u64) -> Result<[u64; 2], String> {
    let names = find(&records[id as usize], "materials").map(|p| &p.texts[..]);
    let Some([first, second, ..]) = names else {
        return Err("\"materials\" does not name two".into());
    };
    let find = |name: &String| {
        let at = records.iter().position(|r| r.name.as_ref() == Some(name));
        at.map(|at| at as u64)
            .ok_or_else(|| format!("there is no material \"{name}\""))
    };
    Ok([find(first)?, find(second)?])
}

fn mix(records: &[MaterialRecord], id: u64) -> Result<([u64; 2], f32), String> {
    fn fits(records: &[MaterialRecord], id: u64, mixes: u32) -> bool {
        if records[id as usize].implementation != "mix" {
            return true;
        }
        match mix_children(records, id) {
            Ok(ids) => mixes > 0 && ids.iter().all(|id| fits(records, *id, mixes - 1)),
            // It becomes grey on its own.
            Err(_) => true,
        }
    }
    let children = mix_children(records, id)?;
    if !fits(records, id, MAX_MIXES) {
        return Err("its materials are mixes too many times over".into());
    }
    Ok((
        children,
        number(&records[id as usize], "amount")?.unwrap_or(0.5),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let index = materials.add(&manifest.materials, id, &mut curves, &mut notes);
        let again = materials.add(&manifest.materials, id, &mut curves, &mut Vec::new());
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
                "Material \"conductor\" \"texture roughness\" \"t\"",
                "roughness",
            ),
            (
                "Material \"dielectric\" \"texture vroughness\" \"t\"",
                "vroughness",
            ),
            ("Material \"conductor\" \"texture eta\" \"t\"", "eta"),
            (
                "Material \"conductor\" \"rgb reflectance\" [.5 .5 .5] \"rgb k\" [1 2 3]",
                "reflectance",
            ),
            (
                "Material \"mix\" \"string materials\" [\"a\" \"b\"] \"texture amount\" \"t\"",
                "amount",
            ),
            (long.as_str(), "eta"),
            ("Material \"coateddiffuse\"", "coateddiffuse"),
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
        let world = "MakeNamedMaterial \"a\" \"string type\" \"coateddiffuse\"\n\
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
