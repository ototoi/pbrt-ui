use crate::GltfError;
use project::*;
use std::collections::BTreeMap;

pub fn append_mtoon_parameters(
    value: &serde_json::Value,
    root: &serde_json::Value,
    image_assets: &BTreeMap<usize, AssetId>,
    out: &mut Vec<Parameter>,
) {
    use project::mtoon_material as mt;
    let scalar = [
        ("shadingShiftFactor", mt::SHADING_SHIFT),
        ("shadingShiftTexture.scale", mt::SHADING_SHIFT_MAP_SCALE),
        ("shadingToonyFactor", mt::SHADING_TOONY),
        ("giEqualizationFactor", mt::GI_EQUALIZATION),
        ("parametricRimFresnelPowerFactor", mt::RIM_FRESNEL_POWER),
        ("parametricRimLiftFactor", mt::RIM_LIFT),
        ("rimLightingMixFactor", mt::RIM_LIGHTING_MIX),
        ("outlineWidthFactor", mt::OUTLINE_WIDTH),
        ("outlineLightingMixFactor", mt::OUTLINE_LIGHTING_MIX),
        ("uvAnimationScrollXSpeedFactor", mt::UV_ANIMATION_SCROLL_X),
        ("uvAnimationScrollYSpeedFactor", mt::UV_ANIMATION_SCROLL_Y),
        ("uvAnimationRotationSpeedFactor", mt::UV_ANIMATION_ROTATION),
        ("renderQueueOffsetNumber", mt::RENDER_QUEUE_OFFSET),
    ];
    for (key, name) in scalar {
        let pointer = format!("/{}", key.replace('.', "/"));
        if let Some(number) = value.pointer(&pointer).and_then(serde_json::Value::as_f64) {
            out.push(Parameter::floats(name, [number]));
        }
    }
    for (key, name) in [
        ("shadeColorFactor", mt::SHADE_COLOR),
        ("matcapFactor", mt::MATCAP_COLOR),
        ("parametricRimColorFactor", mt::RIM_COLOR),
        ("outlineColorFactor", mt::OUTLINE_COLOR),
    ] {
        if let Some(rgb) = value
            .get(key)
            .and_then(|v| serde_json::from_value::<[f32; 3]>(v.clone()).ok())
        {
            out.push(rgb_parameter(name, rgb));
        }
    }
    if let Some(mode) = value
        .get("outlineWidthMode")
        .and_then(serde_json::Value::as_str)
    {
        out.push(string(mt::OUTLINE_WIDTH_MODE, &[mode]));
    }
    if let Some(flag) = value
        .get("transparentWithZWrite")
        .and_then(serde_json::Value::as_bool)
    {
        out.push(bool_param(mt::TRANSPARENT_WITH_Z_WRITE, flag));
    }
    for (key, name) in [
        ("shadeMultiplyTexture", mt::SHADE_MULTIPLY_MAP),
        ("shadingShiftTexture", mt::SHADING_SHIFT_MAP),
        ("matcapTexture", mt::MATCAP_MAP),
        ("rimMultiplyTexture", mt::RIM_MULTIPLY_MAP),
        (
            "outlineWidthMultiplyTexture",
            mt::OUTLINE_WIDTH_MULTIPLY_MAP,
        ),
        ("uvAnimationMaskTexture", mt::UV_ANIMATION_MASK_MAP),
    ] {
        if let Some(asset) = value
            .get(key)
            .and_then(|info| info.get("index"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| {
                root.pointer(&format!("/textures/{index}/source"))
                    .and_then(serde_json::Value::as_u64)
            })
            .map(|index| index as usize)
            .and_then(|index| image_assets.get(&index))
            .copied()
        {
            out.push(Parameter {
                value_type: "string".into(),
                name: name.into(),
                color_space: project::ColorSpaceBinding::Inherit,
                values: project::ParameterValues::Assets(vec![asset]),
            });
        }
    }
}

fn rgb_parameter(name: &str, value: [f32; 3]) -> Parameter {
    rgb(name, value)
}

pub fn material_parameters(
    material: &gltf::Material<'_>,
    image_assets: &BTreeMap<usize, AssetId>,
    warn: &mut Vec<ImportDiagnostic>,
) -> std::result::Result<Vec<Parameter>, GltfError> {
    use gltf_material as gm;
    let mut out = Vec::new();
    let pbr = material.pbr_metallic_roughness();
    out.push(rgb(
        gm::BASE_COLOR,
        pbr.base_color_factor()[..3].try_into().unwrap(),
    ));
    out.push(Parameter::floats(
        gm::ALPHA,
        [pbr.base_color_factor()[3] as f64],
    ));
    out.push(Parameter::floats(
        gm::METALLIC,
        [pbr.metallic_factor() as f64],
    ));
    out.push(Parameter::floats(
        gm::ROUGHNESS,
        [pbr.roughness_factor() as f64],
    ));
    out.push(rgb(gm::EMISSIVE, material.emissive_factor()));
    out.push(Parameter::floats(
        gm::EMISSIVE_STRENGTH,
        [material.emissive_strength().unwrap_or(1.) as f64],
    ));
    out.push(string(
        gm::ALPHA_MODE,
        &[match material.alpha_mode() {
            gltf::material::AlphaMode::Opaque => "opaque",
            gltf::material::AlphaMode::Mask => "mask",
            gltf::material::AlphaMode::Blend => "blend",
        }],
    ));
    if let Some(cutoff) = material.alpha_cutoff() {
        out.push(Parameter::floats(gm::ALPHA_CUTOFF, [cutoff as f64]));
    }
    out.push(bool_param(gm::DOUBLE_SIDED, material.double_sided()));
    if let Some(extensions) = material.extensions() {
        for (name, value) in extensions {
            let parameter = match name.as_str() {
                "KHR_materials_transmission" => Some((gm::TRANSMISSION, "transmissionFactor")),
                "KHR_materials_ior" => Some((gm::IOR, "ior")),
                "KHR_materials_volume" => None,
                "KHR_materials_clearcoat" => Some((gm::CLEARCOAT, "clearcoatFactor")),
                "KHR_materials_specular" => Some((gm::SPECULAR, "specularFactor")),
                _ => None,
            };
            if let Some((parameter, field)) = parameter
                && let Some(value) = value.get(field).and_then(serde_json::Value::as_f64)
            {
                out.push(Parameter::floats(parameter, [value]));
            }
            match name.as_str() {
                "KHR_materials_volume" => {
                    for (field, parameter) in [
                        ("thicknessFactor", gm::THICKNESS),
                        ("attenuationDistance", gm::ATTENUATION_DISTANCE),
                    ] {
                        if let Some(value) = value.get(field).and_then(serde_json::Value::as_f64) {
                            out.push(Parameter::floats(parameter, [value]));
                        }
                    }
                    if let Some(values) = value
                        .get("attenuationColor")
                        .and_then(serde_json::Value::as_array)
                        && let Ok(rgb_value) = <[f64; 3]>::try_from(
                            values
                                .iter()
                                .filter_map(serde_json::Value::as_f64)
                                .collect::<Vec<_>>(),
                        )
                    {
                        out.push(rgb(
                            gm::ATTENUATION_COLOR,
                            rgb_value.map(|component| component as f32),
                        ));
                    }
                }
                "KHR_materials_clearcoat" => {
                    if let Some(value) = value
                        .get("clearcoatRoughnessFactor")
                        .and_then(serde_json::Value::as_f64)
                    {
                        out.push(Parameter::floats(gm::CLEARCOAT_ROUGHNESS, [value]));
                    }
                }
                "KHR_materials_specular" => {
                    if let Some(values) = value
                        .get("specularColorFactor")
                        .and_then(serde_json::Value::as_array)
                        && let Ok(rgb_value) = <[f64; 3]>::try_from(
                            values
                                .iter()
                                .filter_map(serde_json::Value::as_f64)
                                .collect::<Vec<_>>(),
                        )
                    {
                        // The factor scales a texture that is not imported:
                        // alone it would apply everywhere (often ×10), so
                        // the color stays white.
                        let rgb_value = if value.get("specularColorTexture").is_some() {
                            [1.; 3]
                        } else {
                            rgb_value
                        };
                        out.push(rgb(
                            gm::SPECULAR_COLOR,
                            rgb_value.map(|component| component as f32),
                        ));
                    }
                }
                _ => {}
            }
            let supported = matches!(
                name.as_str(),
                "KHR_materials_transmission"
                    | "KHR_materials_ior"
                    | "KHR_materials_volume"
                    | "KHR_materials_clearcoat"
                    | "KHR_materials_specular"
            );
            if supported {
                if extension_texture_fields(value, name) {
                    warn.push(ImportDiagnostic::warning(
                        "gltf_extension_texture_dropped",
                        format!("Texture references in {name} are not imported."),
                        None,
                    ));
                }
                continue;
            }
            if name.starts_with("KHR_materials_") && name != "KHR_materials_emissive_strength" {
                if contains_texture_reference(value) {
                    warn.push(ImportDiagnostic::warning(
                        "gltf_extension_texture_dropped",
                        "Texture references in material extensions are preserved without remapping.",
                        None,
                    ));
                }
                out.push(string(
                    &format!("extension.{name}"),
                    &[value.to_string().as_str()],
                ));
            }
        }
    }
    if let Some(info) = pbr.base_color_texture() {
        add_texture(
            &mut out,
            gm::BASE_COLOR_MAP,
            info.texture(),
            info.tex_coord(),
            image_assets,
            warn,
        );
    }
    if let Some(info) = pbr.metallic_roughness_texture() {
        add_texture(
            &mut out,
            gm::METALLIC_ROUGHNESS_MAP,
            info.texture(),
            info.tex_coord(),
            image_assets,
            warn,
        );
    }
    if let Some(info) = material.normal_texture() {
        out.push(Parameter::floats(gm::NORMAL_SCALE, [info.scale() as f64]));
        add_texture(
            &mut out,
            gm::NORMAL_MAP,
            info.texture(),
            info.tex_coord(),
            image_assets,
            warn,
        );
    }
    if let Some(info) = material.occlusion_texture() {
        out.push(Parameter::floats(
            gm::OCCLUSION_STRENGTH,
            [info.strength() as f64],
        ));
        add_texture(
            &mut out,
            gm::OCCLUSION_MAP,
            info.texture(),
            info.tex_coord(),
            image_assets,
            warn,
        );
    }
    if let Some(info) = material.emissive_texture() {
        add_texture(
            &mut out,
            gm::EMISSIVE_MAP,
            info.texture(),
            info.tex_coord(),
            image_assets,
            warn,
        );
    }
    for name in [
        gm::BASE_COLOR_MAP,
        gm::METALLIC_ROUGHNESS_MAP,
        gm::NORMAL_MAP,
        gm::OCCLUSION_MAP,
        gm::EMISSIVE_MAP,
    ] {
        // Texture transform is attached to each individual texture-info.
        let info = match name {
            gm::BASE_COLOR_MAP => pbr.base_color_texture().map(|info| {
                (
                    info.tex_coord(),
                    info.texture_transform()
                        .map(|x| (x.offset(), x.rotation(), x.scale())),
                    info.extensions()
                        .map(|x| x.values().any(contains_texture_reference)),
                )
            }),
            gm::METALLIC_ROUGHNESS_MAP => pbr.metallic_roughness_texture().map(|info| {
                (
                    info.tex_coord(),
                    info.texture_transform()
                        .map(|x| (x.offset(), x.rotation(), x.scale())),
                    info.extensions()
                        .map(|x| x.values().any(contains_texture_reference)),
                )
            }),
            gm::NORMAL_MAP => material.normal_texture().map(|info| {
                (
                    info.tex_coord(),
                    // The gltf crate types this extension only on base texture infos.
                    json_transform(info.extensions()),
                    info.extensions()
                        .map(|x| x.values().any(contains_texture_reference)),
                )
            }),
            gm::OCCLUSION_MAP => material.occlusion_texture().map(|info| {
                (
                    info.tex_coord(),
                    // The gltf crate types this extension only on base texture infos.
                    json_transform(info.extensions()),
                    info.extensions()
                        .map(|x| x.values().any(contains_texture_reference)),
                )
            }),
            _ => material.emissive_texture().map(|info| {
                (
                    info.tex_coord(),
                    info.texture_transform()
                        .map(|x| (x.offset(), x.rotation(), x.scale())),
                    info.extensions()
                        .map(|x| x.values().any(contains_texture_reference)),
                )
            }),
        };
        if let Some((_tex_coord, transform, has_extension_texture)) = info {
            if let Some(transform) = transform {
                out.push(Parameter::floats(
                    format!("{name}.transform"),
                    [
                        transform.0[0] as f64,
                        transform.0[1] as f64,
                        transform.1 as f64,
                        transform.2[0] as f64,
                        transform.2[1] as f64,
                    ],
                ));
            }
            if has_extension_texture.unwrap_or(false) {
                warn.push(ImportDiagnostic::warning(
                    "gltf_extension_texture_dropped",
                    "Texture references in material extensions are preserved without remapping.",
                    None,
                ));
            }
        }
    }
    Ok(out)
}

fn extension_texture_fields(value: &serde_json::Value, extension: &str) -> bool {
    let fields: &[&str] = match extension {
        "KHR_materials_transmission" => &["transmissionTexture"],
        "KHR_materials_volume" => &["thicknessTexture"],
        "KHR_materials_clearcoat" => &[
            "clearcoatTexture",
            "clearcoatRoughnessTexture",
            "clearcoatNormalTexture",
        ],
        "KHR_materials_specular" => &["specularTexture", "specularColorTexture"],
        _ => &[],
    };
    fields.iter().any(|field| value.get(*field).is_some())
}

fn contains_texture_reference(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(object) => object.iter().any(|(key, value)| {
            (key.to_ascii_lowercase().contains("texture") && value.get("index").is_some())
                || contains_texture_reference(value)
        }),
        serde_json::Value::Array(values) => values.iter().any(contains_texture_reference),
        _ => false,
    }
}

fn add_texture(
    out: &mut Vec<Parameter>,
    name: &str,
    texture: gltf::Texture<'_>,
    _tex_coord: u32,
    image_assets: &BTreeMap<usize, AssetId>,
    warn: &mut Vec<ImportDiagnostic>,
) {
    // A texture whose only source is an extension (WebP, KTX2) has no image.
    let Some(image) = texture.source() else {
        warn.push(ImportDiagnostic::warning(
            "gltf_image_skipped",
            "A texture has no PNG or JPEG source.",
            None,
        ));
        return;
    };
    if let Some(id) = image_assets.get(&image.index()) {
        out.push(Parameter {
            value_type: "string".into(),
            name: name.into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Assets(vec![*id]),
        });
        let sampler = texture.sampler();
        let wrap = [sampler.wrap_s(), sampler.wrap_t()].map(|mode| match mode {
            gltf::texture::WrappingMode::ClampToEdge => "clamp",
            gltf::texture::WrappingMode::MirroredRepeat => "mirror",
            gltf::texture::WrappingMode::Repeat => "repeat",
        });
        if wrap != ["repeat", "repeat"] {
            out.push(string(&format!("{name}.wrap"), &wrap));
        }
    }
}

/// `KHR_texture_transform` read from raw extension JSON.
fn json_transform(
    extensions: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<([f32; 2], f32, [f32; 2])> {
    let value = extensions?.get("KHR_texture_transform")?;
    let pair = |key: &str, default: [f32; 2]| {
        value
            .get(key)
            .and_then(|v| serde_json::from_value::<[f32; 2]>(v.clone()).ok())
            .unwrap_or(default)
    };
    let rotation = value.get("rotation").and_then(|v| v.as_f64()).unwrap_or(0.) as f32;
    Some((pair("offset", [0., 0.]), rotation, pair("scale", [1., 1.])))
}
fn rgb(name: &str, value: [f32; 3]) -> Parameter {
    Parameter {
        value_type: "rgb".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Explicit("srgb".into()),
        values: ParameterValues::Floats(
            value
                .into_iter()
                .map(|x| FloatValue::Finite(x as f64))
                .collect(),
        ),
    }
}
fn string(name: &str, values: &[&str]) -> Parameter {
    Parameter {
        value_type: "string".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Strings(values.iter().map(|s| (*s).into()).collect()),
    }
}
fn bool_param(name: &str, value: bool) -> Parameter {
    Parameter {
        value_type: "bool".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Booleans(vec![value]),
    }
}
