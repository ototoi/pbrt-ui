use project::{ColorSpaceBinding, Parameter, ParameterValues, Resource, gltf_material as gltf};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub(crate) struct Declaration {
    pub name: String,
    pub kind: DeclarationKind,
    pub implementation: String,
    pub parameters: Vec<Parameter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeclarationKind {
    Texture,
    Material,
}

pub(crate) fn preview_declarations(
    resource: &Resource,
    name: &str,
    occupied: &BTreeSet<String>,
) -> Vec<Declaration> {
    let mut used = occupied.clone();
    let mut declarations = Vec::new();
    let mut textures = BTreeMap::new();
    for (key, suffix, encoding) in [
        (gltf::BASE_COLOR_MAP, "base_color", "sRGB"),
        (gltf::METALLIC_ROUGHNESS_MAP, "metallic_roughness", "linear"),
        (gltf::OCCLUSION_MAP, "occlusion", "linear"),
        (gltf::EMISSIVE_MAP, "emissive", "sRGB"),
        (gltf::NORMAL_MAP, "normal", "linear"),
    ] {
        let Some(image) = asset(resource, key) else {
            continue;
        };
        let texture_name = unique(format!("{name}:{suffix}"), &mut used);
        let mut parameters = vec![
            param("filename", "string", ParameterValues::Assets(vec![image])),
            strings("encoding", [encoding.into()]),
        ];
        let transform = floats_for(resource, &format!("{key}.transform"))
            .unwrap_or_else(|| vec![0., 0., 0., 1., 1.]);
        for (parameter, value, default) in [
            ("uscale", transform[3], 1.),
            ("udelta", transform[0], 0.),
            ("vscale", transform[4], 1.),
            ("vdelta", 1. - transform[4] - transform[1], 0.),
        ] {
            if value != default {
                parameters.push(floats(parameter, [value]));
            }
        }
        declarations.push(Declaration {
            name: texture_name.clone(),
            kind: DeclarationKind::Texture,
            implementation: "imagemap".into(),
            parameters,
        });
        textures.insert(key, texture_name);
    }
    let mut parameters = vec![
        param(
            "base_color",
            "rgb",
            ParameterValues::Floats(color(resource).map(project::FloatValue::Finite).into()),
        ),
        floats("metallic", [scalar(resource, gltf::METALLIC, 1.)]),
        floats("roughness", [scalar(resource, gltf::ROUGHNESS, 1.)]),
        param(
            "emissive",
            "rgb",
            ParameterValues::Floats(
                floats_for(resource, gltf::EMISSIVE)
                    .unwrap_or_else(|| vec![0.; 3])
                    .into_iter()
                    .map(project::FloatValue::Finite)
                    .collect(),
            ),
        ),
        floats(
            "emissive_strength",
            [scalar(resource, gltf::EMISSIVE_STRENGTH, 1.)],
        ),
        floats("alpha", [scalar(resource, gltf::ALPHA, 1.)]),
        floats("alpha_cutoff", [scalar(resource, gltf::ALPHA_CUTOFF, 0.5)]),
    ];
    if let Some(mode) = words(resource, gltf::ALPHA_MODE).and_then(|values| values.first().cloned())
    {
        parameters.push(strings("alpha_mode", [mode]));
    }
    for (key, parameter) in [
        (gltf::BASE_COLOR_MAP, "base_color_map"),
        (gltf::METALLIC_ROUGHNESS_MAP, "metallic_roughness_map"),
        (gltf::OCCLUSION_MAP, "occlusion_map"),
        (gltf::EMISSIVE_MAP, "emissive_map"),
        (gltf::NORMAL_MAP, "normal_map"),
    ] {
        if let Some(texture) = textures.get(key) {
            parameters.push(strings(parameter, [texture.clone()]));
        }
    }
    declarations.push(Declaration {
        name: name.into(),
        kind: DeclarationKind::Material,
        implementation: "gltf".into(),
        parameters,
    });
    declarations
}

fn param(name: &str, value_type: &str, values: ParameterValues) -> Parameter {
    Parameter {
        value_type: value_type.into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values,
    }
}
fn floats(name: &str, values: impl IntoIterator<Item = f64>) -> Parameter {
    Parameter::floats(name, values)
}
fn strings(name: &str, values: impl IntoIterator<Item = String>) -> Parameter {
    param(
        name,
        "string",
        ParameterValues::Strings(values.into_iter().collect()),
    )
}
fn color(resource: &Resource) -> [f64; 3] {
    match resource
        .parameters
        .iter()
        .find(|p| p.name == gltf::BASE_COLOR)
        .map(|p| &p.values)
    {
        Some(ParameterValues::Floats(values)) => {
            [number(&values[0]), number(&values[1]), number(&values[2])]
        }
        _ => [1.; 3],
    }
}
fn number(value: &project::FloatValue) -> f64 {
    match value {
        project::FloatValue::Finite(value) => *value,
        _ => 0.,
    }
}
fn scalar(resource: &Resource, key: &str, default: f64) -> f64 {
    resource
        .parameters
        .iter()
        .find(|p| p.name == key)
        .and_then(|p| match &p.values {
            ParameterValues::Floats(values) => values.first().map(number),
            _ => None,
        })
        .unwrap_or(default)
}
fn asset(resource: &Resource, key: &str) -> Option<project::AssetId> {
    resource
        .parameters
        .iter()
        .find(|p| p.name == key)
        .and_then(|p| match &p.values {
            ParameterValues::Assets(values) => values.first().copied(),
            _ => None,
        })
}
fn floats_for(resource: &Resource, key: &str) -> Option<Vec<f64>> {
    resource
        .parameters
        .iter()
        .find(|p| p.name == key)
        .and_then(|p| match &p.values {
            ParameterValues::Floats(values) => Some(values.iter().map(number).collect()),
            _ => None,
        })
}
fn words(resource: &Resource, key: &str) -> Option<Vec<String>> {
    resource
        .parameters
        .iter()
        .find(|p| p.name == key)
        .and_then(|p| match &p.values {
            ParameterValues::Strings(values) => Some(values.clone()),
            _ => None,
        })
}

fn unique(base: String, used: &mut BTreeSet<String>) -> String {
    let mut candidate = base.clone();
    let mut suffix = 1;
    while !used.insert(candidate.to_lowercase()) {
        candidate = format!("{base}_{suffix}");
        suffix += 1;
    }
    candidate
}

pub(crate) fn declarations(
    resource: &Resource,
    name: &str,
    occupied: &BTreeSet<String>,
) -> (Vec<Declaration>, Vec<String>) {
    let mut used = occupied.clone();
    let base_color = color(resource);
    let roughness = scalar(resource, gltf::ROUGHNESS, 1.);
    let metallic = scalar(resource, gltf::METALLIC, 1.);
    let color_map = asset(resource, gltf::BASE_COLOR_MAP);
    let mut declarations = Vec::new();
    let mut lost = BTreeSet::new();
    for key in [
        gltf::METALLIC_ROUGHNESS_MAP,
        gltf::OCCLUSION_MAP,
        gltf::EMISSIVE_MAP,
    ] {
        if asset(resource, key).is_some() {
            lost.insert(key.to_owned());
        }
    }
    for map in [
        gltf::BASE_COLOR_MAP,
        gltf::METALLIC_ROUGHNESS_MAP,
        gltf::NORMAL_MAP,
        gltf::OCCLUSION_MAP,
        gltf::EMISSIVE_MAP,
    ] {
        if floats_for(resource, &format!("{map}.transform")).is_some_and(|value| value[2] != 0.) {
            lost.insert("rotation".into());
        }
        if words(resource, &format!("{map}.wrap"))
            .is_some_and(|value| value.len() == 2 && (value[0] != value[1] || value[0] == "mirror"))
        {
            lost.insert("mirror or differing wrap modes".into());
        }
    }
    if scalar(resource, gltf::NORMAL_SCALE, 1.) != 1. {
        lost.insert("normal_scale".into());
    }
    if resource
        .parameters
        .iter()
        .any(|p| p.name.starts_with("extension."))
    {
        lost.insert("extension.*".into());
    }
    if color_map.is_some() && (base_color[0] != base_color[1] || base_color[1] != base_color[2]) {
        lost.insert("base_color with base_color_map".into());
    }
    if asset(resource, gltf::BASE_COLOR_MAP).is_some()
        && words(resource, gltf::ALPHA_MODE)
            .is_some_and(|v| v.first().is_some_and(|s| s != "opaque"))
    {
        lost.insert("image alpha".into());
    }

    let reflectance = if let Some(image) = color_map {
        let texture_name = unique(format!("{name}:base_color"), &mut used);
        let mut params = vec![
            param("filename", "string", ParameterValues::Assets(vec![image])),
            strings("encoding", ["sRGB".into()]),
        ];
        let scale = if base_color[0] == base_color[1] && base_color[1] == base_color[2] {
            base_color[0]
        } else {
            (base_color[0] + base_color[1] + base_color[2]) / 3.
        };
        if scale != 1. {
            params.push(floats("scale", [scale]));
        }
        let transform = floats_for(resource, "base_color_map.transform")
            .unwrap_or_else(|| vec![0., 0., 0., 1., 1.]);
        let (offset_u, offset_v, _, scale_u, scale_v) = (
            transform[0],
            transform[1],
            transform[2],
            transform[3],
            transform[4],
        );
        for (key, value, default) in [
            ("uscale", scale_u, 1.),
            ("udelta", offset_u, 0.),
            ("vscale", scale_v, 1.),
            ("vdelta", 1. - scale_v - offset_v, 0.),
        ] {
            if value != default {
                params.push(floats(key, [value]));
            }
        }
        let wrap = words(resource, "base_color_map.wrap")
            .unwrap_or_else(|| vec!["repeat".into(), "repeat".into()]);
        if wrap.len() == 2 && wrap[0] == wrap[1] && wrap[0] == "clamp" {
            params.push(strings("wrap", ["clamp".into()]));
        }
        declarations.push(Declaration {
            name: texture_name.clone(),
            kind: DeclarationKind::Texture,
            implementation: "imagemap".into(),
            parameters: params,
        });
        param(
            "reflectance",
            "texture",
            ParameterValues::Strings(vec![texture_name]),
        )
    } else {
        param(
            "reflectance",
            "rgb",
            ParameterValues::Floats(
                base_color
                    .into_iter()
                    .map(project::FloatValue::Finite)
                    .collect(),
            ),
        )
    };

    let mut rough_params = vec![
        floats("roughness", [roughness * roughness]),
        param(
            "remaproughness",
            "bool",
            ParameterValues::Booleans(vec![false]),
        ),
    ];
    if let Some(normal) = asset(resource, gltf::NORMAL_MAP) {
        rough_params.push(param(
            "normalmap",
            "string",
            ParameterValues::Assets(vec![normal]),
        ));
    }
    let mut dielectric = rough_params.clone();
    dielectric.insert(0, reflectance.clone());
    let mut metal = vec![
        reflectance,
        floats("roughness", [roughness * roughness]),
        param(
            "remaproughness",
            "bool",
            ParameterValues::Booleans(vec![false]),
        ),
    ];
    if let Some(normal) = asset(resource, gltf::NORMAL_MAP) {
        metal.push(param(
            "normalmap",
            "string",
            ParameterValues::Assets(vec![normal]),
        ));
    }
    if metallic == 0. {
        declarations.push(Declaration {
            name: name.into(),
            kind: DeclarationKind::Material,
            implementation: "coateddiffuse".into(),
            parameters: dielectric,
        });
    } else if metallic < 1. {
        let dname = unique(format!("{name}:dielectric"), &mut used);
        let mname = unique(format!("{name}:metal"), &mut used);
        declarations.push(Declaration {
            name: dname.clone(),
            kind: DeclarationKind::Material,
            implementation: "coateddiffuse".into(),
            parameters: dielectric,
        });
        declarations.push(Declaration {
            name: mname.clone(),
            kind: DeclarationKind::Material,
            implementation: "conductor".into(),
            parameters: metal,
        });
        declarations.push(Declaration {
            name: name.into(),
            kind: DeclarationKind::Material,
            implementation: "mix".into(),
            parameters: vec![
                strings("materials", [dname, mname]),
                floats("amount", [metallic]),
            ],
        });
    } else {
        declarations.push(Declaration {
            name: name.into(),
            kind: DeclarationKind::Material,
            implementation: "conductor".into(),
            parameters: metal,
        });
    }
    (declarations, lost.into_iter().collect())
}

pub(crate) fn alpha(resource: &Resource) -> Option<f64> {
    let mode = words(resource, gltf::ALPHA_MODE)
        .and_then(|v| v.first().cloned())
        .unwrap_or_else(|| "opaque".into());
    let value = scalar(resource, gltf::ALPHA, 1.);
    match mode.as_str() {
        "mask" if value < scalar(resource, gltf::ALPHA_CUTOFF, 0.5) => Some(0.),
        "blend" if value < 1. => Some(value),
        _ => None,
    }
}

pub(crate) fn emissive(resource: &Resource) -> Option<[f64; 3]> {
    let values = floats_for(resource, gltf::EMISSIVE).unwrap_or_else(|| vec![0.; 3]);
    let strength = scalar(resource, gltf::EMISSIVE_STRENGTH, 1.);
    let value = [
        values[0] * strength,
        values[1] * strength,
        values[2] * strength,
    ];
    value.iter().any(|v| *v != 0.).then_some(value)
}
