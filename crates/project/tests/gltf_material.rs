use project::{gltf_material, *};

fn string_parameter(name: &str, value: &str) -> Parameter {
    Parameter {
        value_type: "string".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Strings(vec![value.into()]),
    }
}

#[test]
fn accepts_every_listed_parameter() {
    let mut params = vec![
        Parameter {
            value_type: "rgb".into(),
            name: "base_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats(
                vec![0.1, 0.2, 0.3]
                    .into_iter()
                    .map(FloatValue::Finite)
                    .collect(),
            ),
        },
        Parameter::floats("alpha", [1.0]),
        Parameter::floats("metallic", [0.5]),
        Parameter::floats("roughness", [0.5]),
        Parameter::floats("normal_scale", [1.0]),
        Parameter::floats("occlusion_strength", [1.0]),
        Parameter {
            value_type: "rgb".into(),
            name: "emissive".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats(
                vec![0.0, 0.0, 0.0]
                    .into_iter()
                    .map(FloatValue::Finite)
                    .collect(),
            ),
        },
        Parameter::floats("emissive_strength", [1.0]),
        string_parameter("alpha_mode", "opaque"),
        Parameter::floats("alpha_cutoff", [0.5]),
        Parameter {
            value_type: "bool".into(),
            name: "double_sided".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Booleans(vec![true]),
        },
    ];
    for name in [
        "base_color_map",
        "metallic_roughness_map",
        "normal_map",
        "occlusion_map",
        "emissive_map",
    ] {
        params.push(Parameter {
            value_type: "string".into(),
            name: name.into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Assets(vec![AssetId::new()]),
        });
        params.push(Parameter::floats(
            format!("{name}.transform"),
            [0.0, 0.0, 0.0, 1.0, 1.0],
        ));
        params.push(Parameter {
            value_type: "string".into(),
            name: format!("{name}.wrap"),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Strings(vec!["repeat".into(), "clamp".into()]),
        });
    }
    params.push(string_parameter("extension.KHR_materials_clearcoat", "{}"));
    assert!(gltf_material::validate(&params).is_ok());
}

#[test]
fn rejects_unknown_names_and_bad_shapes() {
    let bad = [
        Parameter::floats("base_colour", [1.0]),
        Parameter::floats("base_color", [1.0, 0.0]),
        string_parameter("alpha_mode", "cutout"),
        Parameter::floats("base_color_map.transform", [0.0; 4]),
    ];
    for parameter in bad {
        assert!(gltf_material::validate(&[parameter]).is_err());
    }
}

#[test]
fn float_shapes_require_float_type_and_parameter_names_are_unique() {
    let mut wrong_float = Parameter::floats("alpha", [1.0]);
    wrong_float.value_type = "string".into();
    assert!(gltf_material::validate(&[wrong_float]).is_err());
    let mut wrong_transform = Parameter::floats("base_color_map.transform", [0.0; 5]);
    wrong_transform.value_type = "string".into();
    assert!(gltf_material::validate(&[wrong_transform]).is_err());
    assert!(
        gltf_material::validate(&[
            Parameter::floats("alpha", [1.0]),
            Parameter::floats("alpha", [0.5]),
        ])
        .is_err()
    );
}

#[test]
fn gltf_material_validates_the_extension_parameters() {
    let mut wrong_ior = Parameter::floats("ior", [1.5, 1.0, 1.0]);
    wrong_ior.value_type = "rgb".into();
    assert!(gltf_material::validate(&[wrong_ior]).is_err());
    let specular_color = Parameter {
        value_type: "rgb".into(),
        name: "specular_color".into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Floats(
            vec![0.8, 0.7, 0.6]
                .into_iter()
                .map(FloatValue::Finite)
                .collect(),
        ),
    };
    assert!(gltf_material::validate(&[specular_color]).is_ok());
}

#[test]
fn a_gltf_material_resource_passes_document_validation() {
    let mut document = ProjectDocument::new("Test");
    let asset = Asset {
        id: AssetId::new(),
        location: "Textures/a.png".into(),
        media_type: "image/png".into(),
        sha256: "0".repeat(64),
        size: 0,
        origin: None,

        references: Vec::new(),
    };
    let material = Resource {
        id: ResourceId::new(),
        label: "M".into(),
        location: "Materials/M.material".into(),
        edition: Revision::initial(),
        kind: ResourceKind::Material,
        texture_value_type: None,
        implementation: "gltf".into(),
        parameters: vec![Parameter {
            value_type: "string".into(),
            name: "base_color_map".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Assets(vec![asset.id]),
        }],
        definition_scope: None,
        declared_in: None,
        origin: None,
    };
    document.assets.insert(asset.id, asset);
    document.resources.insert(material.id, material);
    assert!(document.validate().is_ok());
}
