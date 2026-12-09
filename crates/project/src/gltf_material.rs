use crate::{Parameter, ParameterValues, Result};

pub const IMPLEMENTATION: &str = "gltf";
pub fn is_gltf_like(implementation: &str) -> bool {
    implementation == IMPLEMENTATION || implementation == super::mtoon_material::IMPLEMENTATION
}
pub const BASE_COLOR: &str = "base_color";
pub const ALPHA: &str = "alpha";
pub const BASE_COLOR_MAP: &str = "base_color_map";
pub const METALLIC: &str = "metallic";
pub const ROUGHNESS: &str = "roughness";
pub const METALLIC_ROUGHNESS_MAP: &str = "metallic_roughness_map";
pub const NORMAL_MAP: &str = "normal_map";
pub const NORMAL_SCALE: &str = "normal_scale";
pub const OCCLUSION_MAP: &str = "occlusion_map";
pub const OCCLUSION_STRENGTH: &str = "occlusion_strength";
pub const EMISSIVE: &str = "emissive";
pub const EMISSIVE_MAP: &str = "emissive_map";
pub const EMISSIVE_STRENGTH: &str = "emissive_strength";
pub const ALPHA_MODE: &str = "alpha_mode";
pub const ALPHA_CUTOFF: &str = "alpha_cutoff";
pub const DOUBLE_SIDED: &str = "double_sided";
pub const TRANSMISSION: &str = "transmission";
pub const IOR: &str = "ior";
pub const THICKNESS: &str = "thickness";
pub const ATTENUATION_DISTANCE: &str = "attenuation_distance";
pub const ATTENUATION_COLOR: &str = "attenuation_color";
pub const CLEARCOAT: &str = "clearcoat";
pub const CLEARCOAT_ROUGHNESS: &str = "clearcoat_roughness";
pub const SPECULAR: &str = "specular";
pub const SPECULAR_COLOR: &str = "specular_color";

#[derive(Clone, Copy)]
enum Shape {
    Float(usize),
    Rgb,
    Bool,
    Asset,
    AlphaMode,
    Extension,
    Transform,
    Wrap,
}

const MAPS: &[&str] = &[
    BASE_COLOR_MAP,
    METALLIC_ROUGHNESS_MAP,
    NORMAL_MAP,
    OCCLUSION_MAP,
    EMISSIVE_MAP,
];
const FIELDS: &[(&str, &str, Shape)] = &[
    (BASE_COLOR, "rgb", Shape::Rgb),
    (ALPHA, "float", Shape::Float(1)),
    (METALLIC, "float", Shape::Float(1)),
    (ROUGHNESS, "float", Shape::Float(1)),
    (NORMAL_SCALE, "float", Shape::Float(1)),
    (OCCLUSION_STRENGTH, "float", Shape::Float(1)),
    (EMISSIVE, "rgb", Shape::Rgb),
    (EMISSIVE_STRENGTH, "float", Shape::Float(1)),
    (ALPHA_MODE, "string", Shape::AlphaMode),
    (ALPHA_CUTOFF, "float", Shape::Float(1)),
    (DOUBLE_SIDED, "bool", Shape::Bool),
    (TRANSMISSION, "float", Shape::Float(1)),
    (IOR, "float", Shape::Float(1)),
    (THICKNESS, "float", Shape::Float(1)),
    (ATTENUATION_DISTANCE, "float", Shape::Float(1)),
    (ATTENUATION_COLOR, "rgb", Shape::Rgb),
    (CLEARCOAT, "float", Shape::Float(1)),
    (CLEARCOAT_ROUGHNESS, "float", Shape::Float(1)),
    (SPECULAR, "float", Shape::Float(1)),
    (SPECULAR_COLOR, "rgb", Shape::Rgb),
];

pub fn validate(parameters: &[Parameter]) -> Result<()> {
    let mut names = std::collections::BTreeSet::new();
    for parameter in parameters {
        if !names.insert(parameter.name.as_str()) {
            return Err(crate::ProjectError::Invalid(format!(
                "duplicate glTF material parameter `{}`",
                parameter.name
            )));
        }
        let shape = FIELDS
            .iter()
            .find(|(name, _, _)| *name == parameter.name)
            .map(|(_, _, shape)| *shape)
            .or_else(|| {
                MAPS.iter()
                    .find(|map| parameter.name == format!("{map}.transform"))
                    .map(|_| Shape::Transform)
            })
            .or_else(|| {
                MAPS.iter()
                    .find(|map| parameter.name == format!("{map}.wrap"))
                    .map(|_| Shape::Wrap)
            })
            .or_else(|| {
                parameter
                    .name
                    .strip_prefix("extension.")
                    .filter(|name| !name.is_empty())
                    .map(|_| Shape::Extension)
            })
            .or_else(|| {
                MAPS.contains(&parameter.name.as_str())
                    .then_some(Shape::Asset)
            });
        let Some(shape) = shape else {
            return Err(crate::ProjectError::Invalid(format!(
                "unknown glTF material parameter `{}`",
                parameter.name
            )));
        };
        let valid_type = match shape {
            Shape::Rgb => parameter.value_type == "rgb",
            Shape::Bool => parameter.value_type == "bool",
            Shape::Float(_) | Shape::Transform => parameter.value_type == "float",
            Shape::Asset | Shape::AlphaMode | Shape::Extension | Shape::Wrap => {
                parameter.value_type == "string"
            }
        };
        if !valid_type {
            return Err(crate::ProjectError::Invalid(format!(
                "invalid type for glTF material parameter `{}`",
                parameter.name
            )));
        }
        let valid = match (&shape, &parameter.values) {
            (Shape::Float(n), ParameterValues::Floats(v)) => v.len() == *n,
            (Shape::Rgb, ParameterValues::Floats(v)) => v.len() == 3,
            (Shape::Bool, ParameterValues::Booleans(v)) => v.len() == 1,
            (Shape::Asset, ParameterValues::Assets(v)) => v.len() == 1,
            (Shape::AlphaMode, ParameterValues::Strings(v)) => {
                v.len() == 1 && ["opaque", "mask", "blend"].contains(&v[0].as_str())
            }
            (Shape::Extension, ParameterValues::Strings(v)) => v.len() == 1,
            (Shape::Transform, ParameterValues::Floats(v)) => v.len() == 5,
            (Shape::Wrap, ParameterValues::Strings(v)) => {
                v.len() == 2
                    && v.iter()
                        .all(|x| ["repeat", "clamp", "mirror"].contains(&x.as_str()))
            }
            _ => false,
        };
        if !valid {
            return Err(crate::ProjectError::Invalid(format!(
                "invalid values for glTF material parameter `{}`",
                parameter.name
            )));
        }
    }
    Ok(())
}
