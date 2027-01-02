use project::{ColorSpaceBinding, Parameter, ParameterValues, Resource, gltf_material as gltf};
use std::collections::BTreeSet;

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
    /// A float texture: the preview's single-channel reads.
    FloatTexture,
    Material,
}

/// The preview's glTF material for Lit: values and maps as they are, not the
/// pbrt-v4 approximation. Each map becomes an imagemap; a map Lit reads one
/// channel of gets a float imagemap with the preview-only `channel`. Returns
/// the shape `alpha` a mask cuts with, which the shape emits itself.
pub(crate) fn preview_declarations(
    resource: &Resource,
    name: &str,
    occupied: &BTreeSet<String>,
) -> (Vec<Declaration>, Option<Parameter>) {
    let mut used = occupied.clone();
    let mut declarations = Vec::new();
    let mut maps = Vec::new();
    let base_alpha = scalar(resource, gltf::ALPHA, 1.);
    let cutoff = scalar(resource, gltf::ALPHA_CUTOFF, 0.5);
    // Only alpha below the cutoff is cut: a cutoff of 0 keeps everything, so
    // the mask is opaque.
    let mode = words(resource, gltf::ALPHA_MODE)
        .and_then(|values| values.first().cloned())
        .filter(|mode| !(mode == "mask" && cutoff <= 0.))
        .unwrap_or_else(|| "opaque".into());
    // The shape's cutout is at 0.5: scale so that it falls at the cutoff.
    let mask_scale = base_alpha * 0.5 / cutoff;
    // (glTF map, texture suffix, material slot, type, encoding, channel, scale)
    let mut reads = vec![
        (
            gltf::BASE_COLOR_MAP,
            "base_color",
            "base_color_map",
            "spectrum",
            "sRGB",
            None,
            1.,
        ),
        (
            gltf::METALLIC_ROUGHNESS_MAP,
            "roughness",
            "roughness_map",
            "float",
            "linear",
            Some("g"),
            1.,
        ),
        (
            gltf::METALLIC_ROUGHNESS_MAP,
            "metallic",
            "metallic_map",
            "float",
            "linear",
            Some("b"),
            1.,
        ),
        (
            gltf::OCCLUSION_MAP,
            "occlusion",
            "occlusion_map",
            "float",
            "linear",
            Some("r"),
            1.,
        ),
        (
            gltf::EMISSIVE_MAP,
            "emissive",
            "emissive_map",
            "spectrum",
            "sRGB",
            None,
            1.,
        ),
        (
            gltf::NORMAL_MAP,
            "normal",
            "normal_map",
            "spectrum",
            "linear",
            None,
            1.,
        ),
    ];
    let mtoon = resource.implementation == project::mtoon_material::IMPLEMENTATION;
    if mtoon {
        use project::mtoon_material as mt;
        // MToon 1.0 reads the shading shift from R and the outline width from G.
        reads.extend([
            (
                mt::SHADE_MULTIPLY_MAP,
                "shade_multiply",
                "shade_multiply_map",
                "spectrum",
                "sRGB",
                None,
                1.,
            ),
            (
                mt::SHADING_SHIFT_MAP,
                "shading_shift",
                "shading_shift_map",
                "float",
                "linear",
                Some("r"),
                1.,
            ),
            (
                mt::MATCAP_MAP,
                "matcap",
                "matcap_map",
                "spectrum",
                "sRGB",
                None,
                1.,
            ),
            (
                mt::RIM_MULTIPLY_MAP,
                "rim_multiply",
                "rim_multiply_map",
                "spectrum",
                "sRGB",
                None,
                1.,
            ),
            (
                mt::OUTLINE_WIDTH_MULTIPLY_MAP,
                "outline_width",
                "outline_width_multiply_map",
                "float",
                "linear",
                Some("g"),
                1.,
            ),
            (
                mt::UV_ANIMATION_MASK_MAP,
                "uv_animation_mask",
                "uv_animation_mask_map",
                "float",
                "linear",
                Some("b"),
                1.,
            ),
        ]);
    }
    match mode.as_str() {
        "blend" => reads.push((
            gltf::BASE_COLOR_MAP,
            "coverage",
            "coverage_map",
            "float",
            "sRGB",
            Some("a"),
            1.,
        )),
        "mask" => reads.push((
            gltf::BASE_COLOR_MAP,
            "mask",
            "",
            "float",
            "sRGB",
            Some("a"),
            mask_scale,
        )),
        _ => {}
    }
    let mut mask = None;
    for (key, suffix, slot, value_type, encoding, channel, scale) in reads {
        let Some(image) = asset(resource, key) else {
            continue;
        };
        let texture_name = unique(format!("{name}:{suffix}"), &mut used);
        let mut parameters = vec![
            param("filename", "string", ParameterValues::Assets(vec![image])),
            strings("encoding", [encoding.into()]),
        ];
        parameters.extend(map_placement(resource, key));
        if let Some(channel) = channel {
            parameters.push(strings("channel", [channel.into()]));
        }
        if scale != 1. {
            parameters.push(floats("scale", [scale]));
        }
        declarations.push(Declaration {
            name: texture_name.clone(),
            kind: if value_type == "float" {
                DeclarationKind::FloatTexture
            } else {
                DeclarationKind::Texture
            },
            implementation: "imagemap".into(),
            parameters,
        });
        if slot.is_empty() {
            mask = Some(param(
                "alpha",
                "texture",
                ParameterValues::Strings(vec![texture_name]),
            ));
        } else {
            maps.push(param(
                slot,
                "texture",
                ParameterValues::Strings(vec![texture_name]),
            ));
        }
    }
    if mode == "mask" && mask.is_none() {
        mask = Some(floats("alpha", [mask_scale]));
    }
    let emissive = floats_for(resource, gltf::EMISSIVE).unwrap_or_else(|| vec![0.; 3]);
    let strength = scalar(resource, gltf::EMISSIVE_STRENGTH, 1.);
    let specular_color = floats_for(resource, gltf::SPECULAR_COLOR).unwrap_or_else(|| vec![1.; 3]);
    let dielectric_f0 = dielectric_f0(
        scalar(resource, gltf::IOR, 1.5),
        scalar(resource, gltf::SPECULAR, 1.),
        &specular_color,
    );
    let mut parameters = vec![
        param(
            "base_color",
            "rgb",
            ParameterValues::Floats(color(resource).map(project::FloatValue::Finite).into()),
        ),
        floats("base_alpha", [base_alpha]),
        floats(
            "metallic",
            [
                if resource.implementation == project::mtoon_material::IMPLEMENTATION {
                    0.
                } else {
                    scalar(resource, gltf::METALLIC, 1.)
                },
            ],
        ),
        floats("roughness", [scalar(resource, gltf::ROUGHNESS, 1.)]),
        floats(
            "occlusion_strength",
            [scalar(resource, gltf::OCCLUSION_STRENGTH, 1.)],
        ),
        floats("normal_scale", [scalar(resource, gltf::NORMAL_SCALE, 1.)]),
        param(
            "emissive",
            "rgb",
            ParameterValues::Floats(
                emissive
                    .iter()
                    .map(|value| project::FloatValue::Finite(value * strength))
                    .collect(),
            ),
        ),
        param(
            "dielectric_f0",
            "rgb",
            ParameterValues::Floats(
                dielectric_f0
                    .into_iter()
                    .map(project::FloatValue::Finite)
                    .collect(),
            ),
        ),
        floats("transmission", [scalar(resource, gltf::TRANSMISSION, 0.)]),
        floats("clearcoat", [scalar(resource, gltf::CLEARCOAT, 0.)]),
        floats(
            "clearcoat_roughness",
            [scalar(resource, gltf::CLEARCOAT_ROUGHNESS, 0.)],
        ),
        strings("alpha_mode", [mode]),
    ];
    if mtoon {
        use project::mtoon_material as mt;
        // MToon 1.0 defaults for the values a file leaves out.
        for (key, default) in [
            (mt::SHADE_COLOR, [1.; 3]),
            (mt::MATCAP_COLOR, [1.; 3]),
            (mt::RIM_COLOR, [0.; 3]),
            (mt::OUTLINE_COLOR, [0.; 3]),
        ] {
            let value = floats_for(resource, key).unwrap_or_else(|| default.to_vec());
            parameters.push(param(
                key,
                "rgb",
                ParameterValues::Floats(
                    value.into_iter().map(project::FloatValue::Finite).collect(),
                ),
            ));
        }
        for (key, default) in [
            (mt::SHADING_SHIFT, 0.),
            (mt::SHADING_SHIFT_MAP_SCALE, 1.),
            (mt::SHADING_TOONY, 0.9),
            (mt::GI_EQUALIZATION, 0.9),
            (mt::RIM_FRESNEL_POWER, 5.),
            (mt::RIM_LIFT, 0.),
            (mt::RIM_LIGHTING_MIX, 1.),
            (mt::OUTLINE_WIDTH, 0.),
            (mt::OUTLINE_LIGHTING_MIX, 1.),
            (mt::UV_ANIMATION_SCROLL_X, 0.),
            (mt::UV_ANIMATION_SCROLL_Y, 0.),
            (mt::UV_ANIMATION_ROTATION, 0.),
        ] {
            parameters.push(floats(key, [scalar(resource, key, default)]));
        }
        let outline = words(resource, mt::OUTLINE_WIDTH_MODE)
            .and_then(|values| values.first().cloned())
            .unwrap_or_else(|| "none".into());
        parameters.push(strings(mt::OUTLINE_WIDTH_MODE, [outline]));
    }
    parameters.extend(maps);
    declarations.push(Declaration {
        name: name.into(),
        kind: DeclarationKind::Material,
        implementation: if mtoon { "mtoon" } else { "gltf" }.into(),
        parameters,
    });
    (declarations, mask)
}

/// A map's `KHR_texture_transform` scale and offset and its wrap, as the
/// imagemap's uv placement (rotation is not expressible and is left out).
fn map_placement(resource: &Resource, key: &str) -> Vec<Parameter> {
    let mut out = Vec::new();
    let transform = floats_for(resource, &format!("{key}.transform"))
        .unwrap_or_else(|| vec![0., 0., 0., 1., 1.]);
    for (parameter, value, default) in [
        ("uscale", transform[3], 1.),
        ("udelta", transform[0], 0.),
        ("vscale", transform[4], 1.),
        ("vdelta", 1. - transform[4] - transform[1], 0.),
    ] {
        if value != default {
            out.push(floats(parameter, [value]));
        }
    }
    let wrap = words(resource, &format!("{key}.wrap"))
        .unwrap_or_else(|| vec!["repeat".into(), "repeat".into()]);
    if wrap.len() == 2 && wrap[0] == wrap[1] && wrap[0] == "clamp" {
        out.push(strings("wrap", ["clamp".into()]));
    }
    out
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
fn texture(name: &str, value: &str) -> Parameter {
    param(
        name,
        "texture",
        ParameterValues::Strings(vec![value.into()]),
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

fn dielectric_f0(ior: f64, specular: f64, color: &[f64]) -> [f64; 3] {
    let base = ((ior - 1.) / (ior + 1.)).powi(2) * specular;
    [0, 1, 2].map(|index| (base * color[index]).min(1.))
}

// At or above this constant roughness the F0 0.04 GGX highlight is negligible next to coateddiffuse's coat loss.
const ROUGH_DIELECTRIC_AS_DIFFUSE: f64 = 0.5;
// Up to this F0 (the glTF default is 0.04); a higher IOR or specular keeps its reflection.
const DIFFUSE_DIELECTRIC_MAX_F0: f64 = 0.05;

/// One channel (or a mask's cut) of `image`, as an imagemap reads it: the
/// derived image in `channels`, or without those the image itself with the
/// preview-only `channel`. `None` when `channels` lacks it.
fn channel_image(
    channels: Option<&std::collections::BTreeMap<(project::AssetId, String), String>>,
    image: project::AssetId,
    key: &str,
) -> Option<Vec<Parameter>> {
    let encoding = strings("encoding", ["linear".into()]);
    Some(match channels {
        Some(channels) => {
            let filename = channels.get(&(image, key.into()))?.clone();
            vec![strings("filename", [filename]), encoding]
        }
        None => vec![
            param("filename", "string", ParameterValues::Assets(vec![image])),
            encoding,
            strings("channel", [key.into()]),
        ],
    })
}

/// What Path Trace adds to `preview_declarations`: the material as render
/// writes it, which the preview's own one then names in `materials`, and how
/// much of its shapes is there in `export_alpha`.
pub(crate) fn add_traced(
    resource: &Resource,
    occupied: &BTreeSet<String>,
    out: &mut Vec<Declaration>,
) {
    let mut used = occupied.clone();
    used.extend(
        out.iter()
            .map(|declaration| declaration.name.to_lowercase()),
    );
    let preview = out.last_mut().expect("the preview's material is the last");
    let name = unique(format!("{}:pbrt", preview.name), &mut used);
    let (mut traced, _, alpha, _) =
        declarations(resource, &name, &used, None, crate::Dialect::PbrtR4);
    for declaration in &mut traced {
        if declaration.parameters.iter().any(|p| p.name == "normalmap") {
            // Export flips the image instead where the texture is mirrored.
            let follows = ParameterValues::Booleans(vec![true]);
            declaration
                .parameters
                .push(param("normalmap_follows_v", "bool", follows));
        }
    }
    preview.parameters.push(strings("materials", [name]));
    let mut alpha = alpha.unwrap_or_else(|| floats("alpha", [1.]));
    alpha.name = "export_alpha".into();
    preview.parameters.push(alpha);
    let last = out.pop();
    out.extend(traced);
    out.extend(last);
}

pub(crate) fn declarations(
    resource: &Resource,
    name: &str,
    occupied: &BTreeSet<String>,
    channels: Option<&std::collections::BTreeMap<(project::AssetId, String), String>>,
    dialect: crate::Dialect,
) -> (
    Vec<Declaration>,
    Vec<String>,
    Option<Parameter>,
    Option<String>,
) {
    let mut used = occupied.clone();
    // r4 emits through the material: the scattering part is renamed and an
    // `add` with an `emissive` takes the material's own name. pbrt-v4 wraps
    // the shape in an AreaLightSource instead (emit.rs).
    let emission = (dialect == crate::Dialect::PbrtR4)
        .then(|| emissive(resource))
        .flatten();
    let base_color = color(resource);
    let roughness = if resource.implementation == project::mtoon_material::IMPLEMENTATION {
        1.
    } else {
        scalar(resource, gltf::ROUGHNESS, 1.)
    };
    let metallic = if resource.implementation == project::mtoon_material::IMPLEMENTATION {
        0.
    } else {
        scalar(resource, gltf::METALLIC, 1.)
    };
    let transmission = scalar(resource, gltf::TRANSMISSION, 0.);
    let ior = scalar(resource, gltf::IOR, 1.5);
    let thickness = scalar(resource, gltf::THICKNESS, 0.);
    let attenuation_distance = scalar(resource, gltf::ATTENUATION_DISTANCE, 0.);
    let attenuation_color =
        floats_for(resource, gltf::ATTENUATION_COLOR).unwrap_or_else(|| vec![1.; 3]);
    let clearcoat = scalar(resource, gltf::CLEARCOAT, 0.);
    let clearcoat_roughness = scalar(resource, gltf::CLEARCOAT_ROUGHNESS, 0.);
    let specular = scalar(resource, gltf::SPECULAR, 1.);
    let specular_color = floats_for(resource, gltf::SPECULAR_COLOR).unwrap_or_else(|| vec![1.; 3]);
    let color_map = asset(resource, gltf::BASE_COLOR_MAP);
    let mut declarations = Vec::new();
    let mut lost = BTreeSet::new();
    for key in [gltf::OCCLUSION_MAP, gltf::EMISSIVE_MAP] {
        if asset(resource, key).is_some() && !(key == gltf::EMISSIVE_MAP && emission.is_some()) {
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
    if attenuation_distance > 0.
        && attenuation_color
            .iter()
            .any(|value| (*value - 1.).abs() > 1e-6)
    {
        lost.insert("attenuation".into());
    }
    if (specular_color[0] - specular_color[1]).abs() > 1e-6
        || (specular_color[1] - specular_color[2]).abs() > 1e-6
    {
        lost.insert("specular_color".into());
    }
    for texture in [
        "transmission",
        "clearcoat",
        "clearcoat_roughness",
        "specular",
        "specular_color",
    ] {
        if asset(resource, &format!("{texture}_map")).is_some() {
            lost.insert(format!("{texture}_texture"));
        }
    }
    if color_map.is_some() && (base_color[0] != base_color[1] || base_color[1] != base_color[2]) {
        lost.insert("base_color with base_color_map".into());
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

    let mr_map = asset(resource, gltf::METALLIC_ROUGHNESS_MAP);
    let mut roughness_texture = None;
    let mut metallic_texture = None;
    if let Some(image) = mr_map {
        if roughness != 0. {
            let image_name = unique(format!("{name}:rough_g"), &mut used);
            let mut parameters = channel_image(channels, image, "g").unwrap_or_else(|| {
                vec![
                    strings("filename", [String::new()]),
                    strings("encoding", ["linear".into()]),
                ]
            });
            parameters.extend(map_placement(resource, gltf::METALLIC_ROUGHNESS_MAP));
            declarations.push(Declaration {
                name: image_name.clone(),
                kind: DeclarationKind::FloatTexture,
                implementation: "imagemap".into(),
                parameters,
            });
            let squared_name = unique(format!("{name}:roughness"), &mut used);
            declarations.push(Declaration {
                name: squared_name.clone(),
                kind: DeclarationKind::FloatTexture,
                implementation: "scale".into(),
                parameters: vec![texture("tex", &image_name), texture("scale", &image_name)],
            });
            if roughness == 1. {
                roughness_texture = Some(squared_name);
            } else {
                let alpha_suffix = if asset(resource, gltf::BASE_COLOR_MAP).is_some()
                    && words(resource, gltf::ALPHA_MODE).is_some_and(|v| {
                        v.first()
                            .is_some_and(|mode| mode == "mask" || mode == "blend")
                    }) {
                    "roughness_alpha"
                } else {
                    "alpha"
                };
                let alpha_name = unique(format!("{name}:{alpha_suffix}"), &mut used);
                declarations.push(Declaration {
                    name: alpha_name.clone(),
                    kind: DeclarationKind::FloatTexture,
                    implementation: "scale".into(),
                    parameters: vec![
                        texture("tex", &squared_name),
                        floats("scale", [roughness * roughness]),
                    ],
                });
                roughness_texture = Some(alpha_name);
            }
        }
        if metallic > 0. {
            let image_name = unique(format!("{name}:metal_b"), &mut used);
            let mut parameters = channel_image(channels, image, "b").unwrap_or_else(|| {
                vec![
                    strings("filename", [String::new()]),
                    strings("encoding", ["linear".into()]),
                ]
            });
            parameters.extend(map_placement(resource, gltf::METALLIC_ROUGHNESS_MAP));
            declarations.push(Declaration {
                name: image_name.clone(),
                kind: DeclarationKind::FloatTexture,
                implementation: "imagemap".into(),
                parameters,
            });
            if metallic == 1. {
                metallic_texture = Some(image_name);
            } else {
                let scaled_name = unique(format!("{name}:metallic"), &mut used);
                declarations.push(Declaration {
                    name: scaled_name.clone(),
                    kind: DeclarationKind::FloatTexture,
                    implementation: "scale".into(),
                    parameters: vec![texture("tex", &image_name), floats("scale", [metallic])],
                });
                metallic_texture = Some(scaled_name);
            }
        }
    }

    // The shape's coverage, naming the texture this material declares.
    let shape_alpha = match (coverage(resource), color_map) {
        (Coverage::Image { key, scale }, Some(image)) => {
            match channel_image(channels, image, &key) {
                Some(mut parameters) => {
                    let texture_name = unique(format!("{name}:alpha"), &mut used);
                    if let Some(scale) = scale {
                        parameters.push(floats("scale", [scale]));
                    }
                    parameters.extend(map_placement(resource, gltf::BASE_COLOR_MAP));
                    declarations.push(Declaration {
                        name: texture_name.clone(),
                        kind: DeclarationKind::FloatTexture,
                        implementation: "imagemap".into(),
                        parameters,
                    });
                    Some(param(
                        "alpha",
                        "texture",
                        ParameterValues::Strings(vec![texture_name]),
                    ))
                }
                // Without the derived image (the lost-report pass), fall
                // back to the material's own scalar alpha.
                None => alpha(resource).map(|value| floats("alpha", [value])),
            }
        }
        (Coverage::Scalar(value), _) => Some(floats("alpha", [value])),
        _ => None,
    };

    let mut rough_params = vec![
        roughness_texture.as_ref().map_or_else(
            || floats("roughness", [roughness * roughness]),
            |texture_name| texture("roughness", texture_name),
        ),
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
    let f0 = dielectric_f0(ior, specular, &specular_color);
    let f0_luminance = (0.2126 * f0[0] + 0.7152 * f0[1] + 0.0722 * f0[2]).min(0.99);
    // eta from the F0's luminance; 0 (no dielectric reflection) is eta 1,
    // not coateddiffuse's default 1.5.
    if (f0_luminance.sqrt() - 0.2).abs() > 1e-6 {
        let root = f0_luminance.sqrt();
        dielectric.push(floats("eta", [(1. + root) / (1. - root)]));
    }
    // A constant rough dielectric keeps more light as plain diffuse than
    // through coateddiffuse's coat; glossy or textured roughness keeps it.
    let (dielectric_implementation, dielectric_parameters) = if roughness_texture.is_none()
        && roughness >= ROUGH_DIELECTRIC_AS_DIFFUSE
        && f0_luminance <= DIFFUSE_DIELECTRIC_MAX_F0
    {
        let mut parameters = vec![reflectance.clone()];
        if let Some(normal) = asset(resource, gltf::NORMAL_MAP) {
            parameters.push(param(
                "normalmap",
                "string",
                ParameterValues::Assets(vec![normal]),
            ));
        }
        ("diffuse", parameters)
    } else {
        ("coateddiffuse", dielectric.clone())
    };
    let mut metal = vec![
        reflectance.clone(),
        roughness_texture.as_ref().map_or_else(
            || floats("roughness", [roughness * roughness]),
            |texture_name| texture("roughness", texture_name),
        ),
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
    let clearcoat_enabled = clearcoat > 0.;
    let transmission_enabled = transmission > 0. && metallic < 1.;
    let surface_name = if emission.is_some() {
        unique(format!("{name}:surface"), &mut used)
    } else {
        name.to_owned()
    };
    let final_name = surface_name.clone();
    let body_name = if clearcoat_enabled {
        unique(format!("{name}:base"), &mut used)
    } else {
        surface_name.clone()
    };
    let opaque_name = if transmission_enabled {
        unique(format!("{name}:opaque"), &mut used)
    } else {
        body_name.clone()
    };
    if metallic == 0. {
        declarations.push(Declaration {
            name: opaque_name.clone(),
            kind: DeclarationKind::Material,
            implementation: dielectric_implementation.into(),
            parameters: dielectric_parameters.clone(),
        });
    } else if metallic < 1. || metallic_texture.is_some() {
        let dname = unique(format!("{name}:dielectric"), &mut used);
        let mname = unique(format!("{name}:metal"), &mut used);
        declarations.push(Declaration {
            name: dname.clone(),
            kind: DeclarationKind::Material,
            implementation: dielectric_implementation.into(),
            parameters: dielectric_parameters.clone(),
        });
        declarations.push(Declaration {
            name: mname.clone(),
            kind: DeclarationKind::Material,
            implementation: "conductor".into(),
            parameters: metal,
        });
        declarations.push(Declaration {
            name: opaque_name.clone(),
            kind: DeclarationKind::Material,
            implementation: "mix".into(),
            parameters: vec![
                strings("materials", [dname, mname]),
                metallic_texture.as_ref().map_or_else(
                    || floats("amount", [metallic]),
                    |texture_name| texture("amount", texture_name),
                ),
            ],
        });
    } else {
        declarations.push(Declaration {
            name: opaque_name.clone(),
            kind: DeclarationKind::Material,
            implementation: "conductor".into(),
            parameters: metal,
        });
    }
    if transmission_enabled {
        let glass_name = unique(format!("{name}:glass"), &mut used);
        let eta = floats("eta", [ior]);
        declarations.push(Declaration {
            name: glass_name.clone(),
            kind: DeclarationKind::Material,
            implementation: if thickness == 0. {
                "thindielectric"
            } else {
                "dielectric"
            }
            .into(),
            parameters: vec![
                eta,
                roughness_texture.as_ref().map_or_else(
                    || floats("roughness", [roughness * roughness]),
                    |texture_name| texture("roughness", texture_name),
                ),
                param(
                    "remaproughness",
                    "bool",
                    ParameterValues::Booleans(vec![false]),
                ),
            ]
            .into_iter()
            .chain(
                (thickness > 0.)
                    .then(|| {
                        asset(resource, gltf::NORMAL_MAP).map(|normal| {
                            param("normalmap", "string", ParameterValues::Assets(vec![normal]))
                        })
                    })
                    .flatten(),
            )
            .collect(),
        });
        declarations.push(Declaration {
            name: body_name.clone(),
            kind: DeclarationKind::Material,
            implementation: "mix".into(),
            parameters: vec![
                strings("materials", [opaque_name, glass_name]),
                floats("amount", [transmission * (1. - metallic)]),
            ],
        });
    }
    if clearcoat_enabled {
        let coated_name = unique(format!("{name}:clearcoat"), &mut used);
        // With a metallic map the coated variant is a mix too, like the body.
        let pure_metal = metallic == 1. && metallic_texture.is_none();
        let mut coated = if pure_metal {
            let mut params = vec![
                reflectance.clone(),
                floats("interface.roughness", [clearcoat_roughness.powi(2)]),
                roughness_texture.as_ref().map_or_else(
                    || floats("conductor.roughness", [roughness.powi(2)]),
                    |texture_name| texture("conductor.roughness", texture_name),
                ),
                param(
                    "remaproughness",
                    "bool",
                    ParameterValues::Booleans(vec![false]),
                ),
            ];
            if let Some(normal) = asset(resource, gltf::NORMAL_MAP) {
                params.push(param(
                    "normalmap",
                    "string",
                    ParameterValues::Assets(vec![normal]),
                ));
            }
            params
        } else {
            // The dielectric share, with the coat's roughness (also for a
            // partial metal, whose coated dielectric this becomes).
            let mut params = dielectric.clone();
            if let Some(roughness_parameter) = params
                .iter_mut()
                .find(|parameter| parameter.name == "roughness")
            {
                // The coat's own roughness, even when the base has a map.
                *roughness_parameter = floats("roughness", [clearcoat_roughness.powi(2)]);
            }
            params
        };
        if pure_metal {
            declarations.push(Declaration {
                name: coated_name.clone(),
                kind: DeclarationKind::Material,
                implementation: "coatedconductor".into(),
                parameters: std::mem::take(&mut coated),
            });
        } else if metallic == 0. {
            declarations.push(Declaration {
                name: coated_name.clone(),
                kind: DeclarationKind::Material,
                implementation: "coateddiffuse".into(),
                parameters: std::mem::take(&mut coated),
            });
        } else {
            let coated_dielectric = unique(format!("{name}:clearcoat:dielectric"), &mut used);
            let coated_metal = unique(format!("{name}:clearcoat:metal"), &mut used);
            declarations.push(Declaration {
                name: coated_dielectric.clone(),
                kind: DeclarationKind::Material,
                implementation: "coateddiffuse".into(),
                parameters: coated,
            });
            let mut coated_metal_parameters = vec![
                reflectance.clone(),
                floats("interface.roughness", [clearcoat_roughness.powi(2)]),
                roughness_texture.as_ref().map_or_else(
                    || floats("conductor.roughness", [roughness.powi(2)]),
                    |texture_name| texture("conductor.roughness", texture_name),
                ),
                param(
                    "remaproughness",
                    "bool",
                    ParameterValues::Booleans(vec![false]),
                ),
            ];
            if let Some(normal) = asset(resource, gltf::NORMAL_MAP) {
                coated_metal_parameters.push(param(
                    "normalmap",
                    "string",
                    ParameterValues::Assets(vec![normal]),
                ));
            }
            declarations.push(Declaration {
                name: coated_metal.clone(),
                kind: DeclarationKind::Material,
                implementation: "coatedconductor".into(),
                parameters: coated_metal_parameters,
            });
            declarations.push(Declaration {
                name: coated_name.clone(),
                kind: DeclarationKind::Material,
                implementation: "mix".into(),
                parameters: vec![
                    strings("materials", [coated_dielectric, coated_metal]),
                    metallic_texture.as_ref().map_or_else(
                        || floats("amount", [metallic]),
                        |texture_name| texture("amount", texture_name),
                    ),
                ],
            });
        }
        declarations.push(Declaration {
            name: final_name.clone(),
            kind: DeclarationKind::Material,
            implementation: "mix".into(),
            parameters: vec![
                strings("materials", [body_name, coated_name]),
                floats("amount", [clearcoat]),
            ],
        });
    }
    let surface = if let Some(strength) = emission {
        let light = match asset(resource, gltf::EMISSIVE_MAP) {
            Some(image) => {
                let map_name = unique(format!("{name}:emission_map"), &mut used);
                let mut parameters = vec![
                    param("filename", "string", ParameterValues::Assets(vec![image])),
                    strings("encoding", ["sRGB".into()]),
                ];
                parameters.extend(map_placement(resource, gltf::EMISSIVE_MAP));
                declarations.push(Declaration {
                    name: map_name.clone(),
                    kind: DeclarationKind::Texture,
                    implementation: "imagemap".into(),
                    parameters,
                });
                let scaled_name = unique(format!("{name}:emission_l"), &mut used);
                declarations.push(Declaration {
                    name: scaled_name.clone(),
                    kind: DeclarationKind::Texture,
                    implementation: "scale".into(),
                    // r4's spectrum scale takes an rgb factor per channel.
                    parameters: vec![
                        texture("tex", &map_name),
                        param(
                            "scale",
                            "rgb",
                            ParameterValues::Floats(
                                strength.map(project::FloatValue::Finite).to_vec(),
                            ),
                        ),
                    ],
                });
                texture("L", &scaled_name)
            }
            None => param(
                "L",
                "rgb",
                ParameterValues::Floats(strength.map(project::FloatValue::Finite).to_vec()),
            ),
        };
        let emissive_name = unique(format!("{name}:emission"), &mut used);
        declarations.push(Declaration {
            name: emissive_name.clone(),
            kind: DeclarationKind::Material,
            implementation: "emissive".into(),
            parameters: vec![light],
        });
        declarations.push(Declaration {
            name: name.to_owned(),
            kind: DeclarationKind::Material,
            implementation: "add".into(),
            parameters: vec![strings("materials", [surface_name.clone(), emissive_name])],
        });
        Some(surface_name)
    } else {
        None
    };
    (
        declarations,
        lost.into_iter().collect(),
        shape_alpha,
        surface,
    )
}

/// The material's declarations again with every normal map flipped in
/// green, for shapes under a mirroring transform; names are allocated like
/// any other declaration. Returns them with each original name's variant.
pub(crate) fn mirrored_declarations(
    resource: &Resource,
    name: &str,
    occupied: &BTreeSet<String>,
    channels: &std::collections::BTreeMap<(project::AssetId, String), String>,
    dialect: crate::Dialect,
) -> (Vec<Declaration>, std::collections::BTreeMap<String, String>) {
    let mut declarations = declarations(resource, name, occupied, Some(channels), dialect).0;
    // The originals are declared too: their names are taken as well.
    let mut used = occupied.clone();
    used.extend(declarations.iter().map(|d| d.name.to_lowercase()));
    let names = declarations
        .iter()
        .map(|declaration| {
            (
                declaration.name.clone(),
                unique(format!("{}:mirrored", declaration.name), &mut used),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    for declaration in &mut declarations {
        declaration.name = names[&declaration.name].clone();
        for parameter in &mut declaration.parameters {
            if parameter.name == "normalmap"
                && let ParameterValues::Assets(ids) = &parameter.values
                && let Some(path) = ids
                    .first()
                    .and_then(|id| channels.get(&(*id, "normal-flip-g".into())))
            {
                parameter.value_type = "string".into();
                parameter.values = ParameterValues::Strings(vec![path.clone()]);
            } else if (matches!(parameter.value_type.as_str(), "texture")
                || parameter.name == "materials")
                && let ParameterValues::Strings(values) = &mut parameter.values
            {
                for value in values {
                    if let Some(renamed) = names.get(value) {
                        *value = renamed.clone();
                    }
                }
            }
        }
    }
    (declarations, names)
}

/// How a glTF material covers its shape in render and Export.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Coverage {
    Opaque,
    /// A constant shape `alpha`.
    Scalar(f64),
    /// A derived image of the base color map: its channel-table key and the
    /// `scale` the texture applies (blend's factor).
    Image {
        key: String,
        scale: Option<f64>,
    },
}

/// The one place render, Export and the derived images decide coverage.
pub(crate) fn coverage(resource: &Resource) -> Coverage {
    let mode = words(resource, gltf::ALPHA_MODE)
        .and_then(|v| v.first().cloned())
        .unwrap_or_else(|| "opaque".into());
    let factor = scalar(resource, gltf::ALPHA, 1.);
    let cutoff = scalar(resource, gltf::ALPHA_CUTOFF, 0.5);
    if asset(resource, gltf::BASE_COLOR_MAP).is_some() {
        match mode.as_str() {
            "blend" => {
                return Coverage::Image {
                    key: "a".into(),
                    scale: (factor != 1.).then_some(factor),
                };
            }
            // A zero cutoff keeps every texel, as in Lit.
            "mask" if cutoff <= 0. => return Coverage::Opaque,
            // No texel can reach the cutoff: `texel.a × factor < cutoff`.
            "mask" if factor <= 0. || cutoff / factor > 1. => return Coverage::Scalar(0.),
            "mask" => {
                return Coverage::Image {
                    key: format!("mask-{}", project::mask_key(cutoff / factor)),
                    scale: None,
                };
            }
            _ => {}
        }
    }
    alpha(resource).map_or(Coverage::Opaque, Coverage::Scalar)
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

/// The emission when it is one color with no emissive map: r4 writes such a
/// world shape as an AreaLightSource so the integrator samples it as a light.
pub(crate) fn constant_emissive(resource: &Resource) -> Option<[f64; 3]> {
    asset(resource, gltf::EMISSIVE_MAP)
        .is_none()
        .then(|| emissive(resource))
        .flatten()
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
