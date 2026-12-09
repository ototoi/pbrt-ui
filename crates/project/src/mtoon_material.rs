use crate::{Parameter, Result, gltf_material};

pub const IMPLEMENTATION: &str = "mtoon";
pub use gltf_material::{
    ALPHA, ALPHA_CUTOFF, ALPHA_MODE, BASE_COLOR, BASE_COLOR_MAP, DOUBLE_SIDED, EMISSIVE,
    EMISSIVE_MAP, EMISSIVE_STRENGTH, NORMAL_MAP, NORMAL_SCALE,
};
pub const SHADE_COLOR: &str = "shade_color";
pub const SHADE_MULTIPLY_MAP: &str = "shade_multiply_map";
pub const SHADING_SHIFT: &str = "shading_shift";
pub const SHADING_SHIFT_MAP: &str = "shading_shift_map";
pub const SHADING_SHIFT_MAP_SCALE: &str = "shading_shift_map_scale";
pub const SHADING_TOONY: &str = "shading_toony";
pub const GI_EQUALIZATION: &str = "gi_equalization";
pub const MATCAP_COLOR: &str = "matcap_color";
pub const MATCAP_MAP: &str = "matcap_map";
pub const RIM_COLOR: &str = "rim_color";
pub const RIM_FRESNEL_POWER: &str = "rim_fresnel_power";
pub const RIM_LIFT: &str = "rim_lift";
pub const RIM_MULTIPLY_MAP: &str = "rim_multiply_map";
pub const RIM_LIGHTING_MIX: &str = "rim_lighting_mix";
pub const OUTLINE_WIDTH_MODE: &str = "outline_width_mode";
pub const OUTLINE_WIDTH: &str = "outline_width";
pub const OUTLINE_WIDTH_MULTIPLY_MAP: &str = "outline_width_multiply_map";
pub const OUTLINE_COLOR: &str = "outline_color";
pub const OUTLINE_LIGHTING_MIX: &str = "outline_lighting_mix";
pub const UV_ANIMATION_MASK_MAP: &str = "uv_animation_mask_map";
pub const UV_ANIMATION_SCROLL_X: &str = "uv_animation_scroll_x";
pub const UV_ANIMATION_SCROLL_Y: &str = "uv_animation_scroll_y";
pub const UV_ANIMATION_ROTATION: &str = "uv_animation_rotation";
pub const TRANSPARENT_WITH_Z_WRITE: &str = "transparent_with_z_write";
pub const RENDER_QUEUE_OFFSET: &str = "render_queue_offset";

pub fn validate(parameters: &[Parameter]) -> Result<()> {
    let common = parameters
        .iter()
        .filter(|p| {
            ![
                SHADE_COLOR,
                SHADE_MULTIPLY_MAP,
                SHADING_SHIFT,
                SHADING_SHIFT_MAP,
                SHADING_SHIFT_MAP_SCALE,
                SHADING_TOONY,
                GI_EQUALIZATION,
                MATCAP_COLOR,
                MATCAP_MAP,
                RIM_COLOR,
                RIM_FRESNEL_POWER,
                RIM_LIFT,
                RIM_MULTIPLY_MAP,
                RIM_LIGHTING_MIX,
                OUTLINE_WIDTH_MODE,
                OUTLINE_WIDTH,
                OUTLINE_WIDTH_MULTIPLY_MAP,
                OUTLINE_COLOR,
                OUTLINE_LIGHTING_MIX,
                UV_ANIMATION_MASK_MAP,
                UV_ANIMATION_SCROLL_X,
                UV_ANIMATION_SCROLL_Y,
                UV_ANIMATION_ROTATION,
                TRANSPARENT_WITH_Z_WRITE,
                RENDER_QUEUE_OFFSET,
            ]
            .contains(&p.name.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();
    gltf_material::validate(&common)?;
    let float_fields = [SHADE_COLOR, MATCAP_COLOR, RIM_COLOR, OUTLINE_COLOR];
    let scalar_fields = [
        SHADING_SHIFT,
        SHADING_SHIFT_MAP_SCALE,
        SHADING_TOONY,
        GI_EQUALIZATION,
        RIM_FRESNEL_POWER,
        RIM_LIFT,
        RIM_LIGHTING_MIX,
        OUTLINE_WIDTH,
        OUTLINE_LIGHTING_MIX,
        UV_ANIMATION_SCROLL_X,
        UV_ANIMATION_SCROLL_Y,
        UV_ANIMATION_ROTATION,
        RENDER_QUEUE_OFFSET,
    ];
    let string_fields = [OUTLINE_WIDTH_MODE];
    let asset_fields = [
        SHADE_MULTIPLY_MAP,
        SHADING_SHIFT_MAP,
        MATCAP_MAP,
        RIM_MULTIPLY_MAP,
        OUTLINE_WIDTH_MULTIPLY_MAP,
        UV_ANIMATION_MASK_MAP,
    ];
    for p in parameters
        .iter()
        .filter(|p| !common.iter().any(|c| c.name == p.name))
    {
        let valid = if float_fields.contains(&p.name.as_str()) {
            p.value_type == "rgb"
                && matches!(&p.values, crate::ParameterValues::Floats(v) if v.len() == 3)
        } else if scalar_fields.contains(&p.name.as_str()) {
            p.value_type == "float"
                && matches!(&p.values, crate::ParameterValues::Floats(v) if v.len() == 1)
        } else if string_fields.contains(&p.name.as_str()) {
            p.value_type == "string"
                && matches!(&p.values, crate::ParameterValues::Strings(v) if v.len() == 1)
        } else if asset_fields.contains(&p.name.as_str()) {
            p.value_type == "string"
                && matches!(&p.values, crate::ParameterValues::Assets(v) if v.len() == 1)
        } else if p.name == TRANSPARENT_WITH_Z_WRITE {
            p.value_type == "bool"
                && matches!(&p.values, crate::ParameterValues::Booleans(v) if v.len() == 1)
        } else {
            return Err(crate::ProjectError::Invalid(format!(
                "unknown MToon parameter `{}`",
                p.name
            )));
        };
        if !valid {
            return Err(crate::ProjectError::Invalid(format!(
                "invalid MToon parameter `{}`",
                p.name
            )));
        }
    }
    Ok(())
}
