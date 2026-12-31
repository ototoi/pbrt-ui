use pbrt_io::{Dialect, export_project, export_project_as, export_warnings};
use project::*;

fn mr_png() -> Vec<u8> {
    let image = image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 255, 40, 50, 60, 255]).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn add_mr_map(document: &mut ProjectDocument, value: &mut Resource, bytes: &[u8]) -> AssetId {
    use sha2::Digest as _;
    let id = AssetId::new();
    document.assets.insert(
        id,
        Asset {
            id,
            location: "Textures/mr.png".into(),
            media_type: "image/png".into(),
            sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
            size: bytes.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    set(value, map("metallic_roughness_map", id));
    id
}

fn export_directory(temp: &tempfile::TempDir) -> std::path::PathBuf {
    temp.path().join("export")
}

fn material(label: &str, metallic: f64) -> Resource {
    Resource {
        id: ResourceId::new(),
        label: label.into(),
        location: format!("Materials/{label}.material"),
        edition: Revision::initial(),
        kind: ResourceKind::Material,
        texture_value_type: None,
        implementation: "gltf".into(),
        parameters: vec![
            Parameter {
                value_type: "rgb".into(),
                name: "base_color".into(),
                color_space: ColorSpaceBinding::Inherit,
                values: ParameterValues::Floats([0.8, 0.2, 0.1].map(FloatValue::Finite).into()),
            },
            Parameter::floats("metallic", [metallic]),
            Parameter::floats("roughness", [0.5]),
        ],
        definition_scope: None,
        declared_in: None,
        origin: None,
    }
}

fn output(document: ProjectDocument, temp: &tempfile::TempDir) -> (String, ProjectSnapshot) {
    let (text, snapshot, _) = output_with(document, temp, &[]);
    (text, snapshot)
}

/// The scene.pbrt `export_project_as` writes for `dialect`.
fn output_as(document: ProjectDocument, temp: &tempfile::TempDir, dialect: Dialect) -> String {
    let store = ProjectStore::Folder(
        FolderStore::create(
            &temp.path().join("project"),
            document.id,
            &document.title,
            Revision::initial(),
        )
        .unwrap(),
    );
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let path = export_project_as(
        &snapshot,
        &store,
        &temp.path().join("export"),
        None,
        dialect,
        || false,
    )
    .unwrap();
    std::fs::read_to_string(path).unwrap()
}

/// Export `document` with `files` (an asset's bytes) in its store; also
/// returns the program the render and preview path builds.
fn output_with(
    document: ProjectDocument,
    temp: &tempfile::TempDir,
    files: &[(AssetId, &[u8])],
) -> (String, ProjectSnapshot, scene_parse::PreviewProgram) {
    let mut folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    for (id, bytes) in files {
        folder
            .import_asset(&document.assets[id], *bytes, || false)
            .unwrap();
    }
    let store = ProjectStore::Folder(folder);
    let session = ProjectSession::new(document).unwrap();
    let snapshot = session.snapshot();
    let path = export_project(&snapshot, &store, &temp.path().join("export"), None, || {
        false
    })
    .unwrap();
    let bundle = temp.path().join("direct");
    std::fs::create_dir_all(&bundle).unwrap();
    let assets = pbrt_io::stage_assets(snapshot.document(), &store, &bundle, &|| false).unwrap();
    let program = pbrt_io::program_from_project(&snapshot, &store, &assets, || false).unwrap();
    (std::fs::read_to_string(path).unwrap(), snapshot, program)
}

const PNG: &[u8] = b"not decoded by the export";

fn image(document: &mut ProjectDocument, location: &str) -> AssetId {
    use sha2::Digest as _;
    let id = AssetId::new();
    document.assets.insert(
        id,
        Asset {
            id,
            location: location.into(),
            media_type: "image/png".into(),
            sha256: format!("{:x}", sha2::Sha256::digest(PNG)),
            size: PNG.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    id
}

fn set(resource: &mut Resource, parameter: Parameter) {
    resource.parameters.retain(|p| p.name != parameter.name);
    resource.parameters.push(parameter);
}

fn map(name: &str, asset: AssetId) -> Parameter {
    Parameter {
        value_type: "string".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Assets(vec![asset]),
    }
}

fn word(name: &str, value: &str) -> Parameter {
    Parameter {
        value_type: "string".into(),
        name: name.into(),
        color_space: ColorSpaceBinding::Inherit,
        values: ParameterValues::Strings(vec![value.into()]),
    }
}

fn program_directives(program: &scene_parse::PreviewProgram) -> Vec<(String, Vec<String>)> {
    program
        .directives
        .iter()
        .map(|directive| {
            (
                directive.name.clone(),
                directive
                    .positional_tokens
                    .iter()
                    .cloned()
                    .chain(
                        directive
                            .parameters
                            .iter()
                            .map(|parameter| format!("{} {:?}", parameter.name, parameter.values)),
                    )
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn preview_keeps_the_gltf_material_as_values() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF preview values");
    let mut value = material("Preview", 0.3);
    set(&mut value, Parameter::floats("roughness", [0.6]));
    set(
        &mut value,
        Parameter {
            value_type: "rgb".into(),
            name: "base_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([0.2, 0.4, 0.6].map(FloatValue::Finite).into()),
        },
    );
    document.resources.insert(value.id, value);
    let (_, _, program) = output_with(document, &temp, &[]);
    let directives = program_directives(&program);
    let material = directives.iter().find(|(name, tokens)| {
        name == "MakeNamedMaterial" && tokens.iter().any(|token| token.contains("gltf"))
    });
    assert!(material.is_some(), "{directives:?}");
    let debug = format!("{directives:?}");
    assert!(debug.contains("0.3"), "{debug}");
    assert!(debug.contains("0.6"), "{debug}");
    assert!(debug.contains("0.2") && debug.contains("0.4"), "{debug}");
    assert!(
        !debug.contains("conductor") && !debug.contains("mix"),
        "{debug}"
    );
}

#[test]
fn preview_carries_the_extension_values() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF preview extensions");
    let mut value = material("Extensions", 0.);
    value.parameters.extend([
        Parameter::floats("ior", [2.]),
        Parameter {
            value_type: "rgb".into(),
            name: "specular_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0.5, 0.5].map(FloatValue::Finite).into()),
        },
        Parameter::floats("transmission", [0.6]),
        Parameter::floats("clearcoat", [0.4]),
        Parameter::floats("clearcoat_roughness", [0.2]),
    ]);
    document.resources.insert(value.id, value);
    let (_, _, program) = output_with(document, &temp, &[]);
    let directives = program_directives(&program);
    let material = directives
        .iter()
        .find(|(name, tokens)| {
            name == "MakeNamedMaterial" && tokens.iter().any(|token| token.contains("gltf"))
        })
        .expect("glTF preview material");
    let debug = format!("{material:?}");
    for (parameter, expected) in [
        ("dielectric_f0", "0.1111111111111111"),
        ("dielectric_f0", "0.05555555555555555"),
        ("transmission", "0.6"),
        ("clearcoat", "0.4"),
        ("clearcoat_roughness", "0.2"),
    ] {
        assert!(
            debug.contains(parameter) && debug.contains(expected),
            "{debug}"
        );
    }
}

#[test]
fn preview_without_extensions_has_the_default_f0() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF preview defaults");
    let value = material("Defaults", 0.);
    document.resources.insert(value.id, value);
    let (_, _, program) = output_with(document, &temp, &[]);
    let directives = program_directives(&program);
    let material = directives
        .iter()
        .find(|(name, tokens)| {
            name == "MakeNamedMaterial" && tokens.iter().any(|token| token.contains("gltf"))
        })
        .expect("glTF preview material");
    let debug = format!("{material:?}");
    assert!(
        debug.contains("dielectric_f0") && debug.matches("0.04").count() >= 3,
        "{debug}"
    );
    assert!(
        debug.contains("transmission") && debug.contains("0.0"),
        "{debug}"
    );
    assert!(
        debug.contains("clearcoat") && debug.contains("0.0"),
        "{debug}"
    );
}

#[test]
fn preview_declares_each_gltf_map_with_its_encoding() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF preview maps");
    let maps = [
        "base_color_map",
        "metallic_roughness_map",
        "occlusion_map",
        "emissive_map",
        "normal_map",
    ];
    let real_png = mr_png();
    let mut files = Vec::new();
    let mut value = material("Maps", 0.4);
    for parameter in maps {
        let (asset, bytes) = if parameter == "metallic_roughness_map" {
            (
                add_mr_map(&mut document, &mut value, &real_png),
                real_png.as_slice(),
            )
        } else {
            let asset = image(&mut document, &format!("Textures/{parameter}.png"));
            (asset, PNG)
        };
        set(&mut value, map(parameter, asset));
        files.push((asset, bytes));
    }
    document.resources.insert(value.id, value);
    let (_, _, program) = output_with(document, &temp, &files);
    let directives = program_directives(&program);
    let debug = format!("{directives:?}");
    // (texture, value type, encoding, channel); metallic-roughness splits in two.
    for (texture, value_type, encoding, channel) in [
        ("Maps:base_color", "spectrum", "sRGB", None),
        ("Maps:roughness", "float", "linear", Some("g")),
        ("Maps:metallic", "float", "linear", Some("b")),
        ("Maps:occlusion", "float", "linear", Some("r")),
        ("Maps:emissive", "spectrum", "sRGB", None),
        ("Maps:normal", "spectrum", "linear", None),
    ] {
        let (_, tokens) = directives
            .iter()
            .find(|(name, tokens)| {
                name == "Texture"
                    && tokens
                        .first()
                        .is_some_and(|t| *t == format!("\"{texture}\""))
            })
            .unwrap_or_else(|| panic!("{texture} missing: {debug}"));
        assert_eq!(tokens[1], format!("\"{value_type}\""), "{tokens:?}");
        let text = tokens.join(" ");
        assert!(text.contains(encoding), "{text}");
        match channel {
            Some(channel) => assert!(
                text.contains(&format!("channel [Text(\"{channel}\")]")),
                "{text}"
            ),
            None => assert!(!text.contains("channel"), "{text}"),
        }
    }
    let (_, material) = directives
        .iter()
        .find(|(name, tokens)| {
            name == "MakeNamedMaterial" && tokens.iter().any(|t| t.contains("gltf"))
        })
        .expect("gltf material");
    let text = material.join(" ");
    for slot in [
        "base_color_map",
        "roughness_map",
        "metallic_map",
        "occlusion_map",
        "emissive_map",
        "normal_map",
    ] {
        assert!(text.contains(slot), "{slot}: {text}");
    }
}

#[test]
fn preview_mtoon_carries_the_uv_animation_speeds_and_the_mask_blue() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("MToon UV animation preview");
    let mut value = material("Toon", 0.);
    value.implementation = "mtoon".into();
    set(
        &mut value,
        Parameter::floats("uv_animation_scroll_x", [0.25]),
    );
    set(
        &mut value,
        Parameter::floats("uv_animation_scroll_y", [-0.5]),
    );
    set(
        &mut value,
        Parameter::floats("uv_animation_rotation", [0.75]),
    );
    let mask = image(&mut document, "Textures/mask.png");
    set(&mut value, map("uv_animation_mask_map", mask));
    document.resources.insert(value.id, value);
    let (_, _, program) = output_with(document, &temp, &[(mask, PNG)]);
    let directives = program_directives(&program);
    let debug = format!("{directives:?}");
    let (_, tokens) = directives
        .iter()
        .find(|(name, tokens)| {
            name == "Texture"
                && tokens
                    .first()
                    .is_some_and(|t| t == "\"Toon:uv_animation_mask\"")
        })
        .unwrap_or_else(|| panic!("mask texture missing: {debug}"));
    let text = tokens.join(" ");
    assert_eq!(tokens[1], "\"float\"", "{text}");
    assert!(
        text.contains("linear") && text.contains("channel [Text(\"b\")]"),
        "{text}"
    );
    let (_, material) = directives
        .iter()
        .find(|(name, tokens)| {
            name == "MakeNamedMaterial" && tokens.iter().any(|t| t.contains("mtoon"))
        })
        .expect("mtoon material");
    let text = material.join(" ");
    for expected in [
        "uv_animation_scroll_x",
        "0.25",
        "uv_animation_scroll_y",
        "-0.5",
        "uv_animation_rotation",
        "0.75",
        "uv_animation_mask_map",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn preview_alpha_textures_share_the_base_color_encoding() {
    for mode in ["blend", "mask"] {
        let temp = tempfile::tempdir().unwrap();
        let bytes = alpha_png(&[255]);
        let mut document = ProjectDocument::new("glTF alpha encoding");
        let asset = image(&mut document, "Textures/base.png");
        use sha2::Digest as _;
        let record = document.assets.get_mut(&asset).unwrap();
        record.sha256 = format!("{:x}", sha2::Sha256::digest(&bytes));
        record.size = bytes.len() as u64;
        let mut value = material("Alpha", 0.4);
        set(&mut value, map("base_color_map", asset));
        value.parameters.push(word("alpha_mode", mode));
        document.resources.insert(value.id, value);
        let (_, _, program) = output_with(document, &temp, &[(asset, &bytes)]);
        let directives = program_directives(&program);
        let suffix = if mode == "blend" { "coverage" } else { "mask" };
        let texture = format!("Alpha:{suffix}");
        let (_, tokens) = directives
            .iter()
            .find(|(name, tokens)| {
                name == "Texture"
                    && tokens
                        .first()
                        .is_some_and(|token| *token == format!("\"{texture}\""))
            })
            .unwrap_or_else(|| panic!("{texture} missing: {directives:?}"));
        assert!(tokens.join(" ").contains("sRGB"), "{tokens:?}");
    }
}

#[test]
fn preview_cuts_a_gltf_mask_through_the_shape_alpha_without_wrapping_emission() {
    let mut value = material("MaskedGlow", 0.);
    value.parameters.extend([
        word("alpha_mode", "mask"),
        Parameter::floats("alpha_cutoff", [0.25]),
        Parameter {
            value_type: "rgb".into(),
            name: "emissive".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0.5, 0.].map(FloatValue::Finite).into()),
        },
    ]);
    let (shape, debug) = preview_shape(value);
    assert!(!debug.contains("AreaLightSource"), "{debug}");
    // The cutout at 0.5 falls at the cutoff: alpha 1 × 0.5 / 0.25.
    let alpha = shape
        .iter()
        .find(|parameter| parameter.starts_with("alpha "))
        .expect("shape alpha");
    assert!(
        alpha.contains("2.0") || alpha.contains("Finite(2"),
        "{alpha}"
    );
}

#[test]
fn preview_mask_with_a_zero_cutoff_cuts_nothing() {
    // Only alpha below the cutoff is cut: at 0, even alpha 0 stays.
    let mut value = material("ZeroCutoff", 0.);
    value.parameters.extend([
        word("alpha_mode", "mask"),
        Parameter::floats("alpha_cutoff", [0.]),
        Parameter::floats("alpha", [0.]),
    ]);
    let (shape, debug) = preview_shape(value);
    assert!(
        !shape
            .iter()
            .any(|parameter| parameter.starts_with("alpha ")),
        "{debug}"
    );
}

/// The preview program's Shape directive for a sphere bound to `value`, and
/// the whole program's directives for context.
fn preview_shape(value: Resource) -> (Vec<String>, String) {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF preview shape");
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([binding.id, shape.id]);
    scene.nodes.insert(binding.id, binding);
    scene.nodes.insert(shape.id, shape);
    let (_, _, program) = output_with(document, &temp, &[]);
    let directives = program_directives(&program);
    let debug = format!("{directives:?}");
    let shape = directives
        .iter()
        .find(|(name, _)| name == "Shape")
        .expect("shape directive");
    (shape.1.clone(), debug)
}

#[test]
fn export_still_approximates_gltf_materials() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF export parity");
    let mut value = material("Export", 0.4);
    value.parameters.extend([
        word("alpha_mode", "blend"),
        Parameter::floats("alpha", [0.4]),
        Parameter {
            value_type: "rgb".into(),
            name: "emissive".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0.5, 0.].map(FloatValue::Finite).into()),
        },
    ]);
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([binding.id, shape.id]);
    scene.nodes.insert(binding.id, binding);
    scene.nodes.insert(shape.id, shape);
    let (text, _, _) = output_with(document, &temp, &[]);
    assert!(
        text.contains("\"coateddiffuse\"") || text.contains("\"mix\""),
        "{text}"
    );
    assert!(
        text.contains("\"conductor\"") || text.contains("\"mix\""),
        "{text}"
    );
    assert!(text.contains("\"emissive\""), "{text}");
    assert!(text.contains("\"float alpha\" [ 0.4 ]"), "{text}");
}

#[test]
fn gltf_glossy_dielectric_exports_as_coateddiffuse() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF material");
    let mut value = material("Dielectric", 0.);
    set(&mut value, Parameter::floats("roughness", [0.3]));
    document.resources.insert(value.id, value);
    let (text, _) = output(document, &temp);
    assert!(text.contains("\"coateddiffuse\""));
    assert!(!text.contains("\"string type\" [\"diffuse\"]"));
    assert!(text.contains("\"rgb reflectance\" [ 0.8 0.2 0.1 ]"));
    assert!(text.contains("\"float roughness\" [ 0.09 ]"));
    assert!(text.contains("\"bool remaproughness\" [ false ]"));
}

#[test]
fn gltf_rough_dielectric_exports_as_diffuse_with_reflectance_and_normalmap() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF rough dielectric");
    let normal = image(&mut document, "Textures/Normal.png");
    let mut value = material("Rough", 0.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    set(&mut value, map("normal_map", normal));
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(normal, PNG)]);
    let declaration = declaration_of(&text, "Rough");
    assert!(
        declaration.contains("\"string type\" [\"diffuse\"]"),
        "{declaration}"
    );
    assert!(
        declaration.contains("\"rgb reflectance\" [ 0.8 0.2 0.1 ]"),
        "{declaration}"
    );
    assert!(
        declaration.contains("\"string normalmap\""),
        "{declaration}"
    );
    assert!(!declaration.contains("roughness"), "{declaration}");
    assert!(!declaration.contains("remaproughness"), "{declaration}");
    assert!(!declaration.contains("eta"), "{declaration}");
}

#[test]
fn gltf_roughness_texture_keeps_coateddiffuse() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF roughness texture");
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);
    let declaration = declaration_of(&text, "N");
    assert!(
        declaration.contains("\"string type\" [\"coateddiffuse\"]"),
        "{declaration}"
    );
    assert!(
        declaration.contains("\"texture roughness\""),
        "{declaration}"
    );
}

#[test]
fn gltf_rough_clearcoat_and_transmission_keep_their_own_variants() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    set(&mut value, Parameter::floats("clearcoat", [0.5]));
    set(&mut value, Parameter::floats("clearcoat_roughness", [0.3]));
    set(&mut value, Parameter::floats("transmission", [0.5]));
    let (text, _) = export_gltf_value(value, &[]);
    // The opaque share follows the rough-dielectric rule...
    let opaque = declaration_of(&text, "N:opaque");
    assert!(opaque.contains("\"string type\" [\"diffuse\"]"), "{opaque}");
    // ...while the glass and the clearcoat keep their own materials.
    let base = declaration_of(&text, "N:base");
    assert!(
        base.contains("\"string materials\" [ \"N:opaque\" \"N:glass\" ]"),
        "{base}"
    );
    let glass = declaration_of(&text, "N:glass");
    assert!(glass.contains("thindielectric"), "{glass}");
    let coated = declaration_of(&text, "N:clearcoat");
    assert!(
        coated.contains("\"string type\" [\"coateddiffuse\"]"),
        "{coated}"
    );
    assert!(coated.contains("\"float roughness\" [ 0.09 ]"), "{coated}");
}

#[test]
fn gltf_rough_metallic_mix_uses_a_diffuse_dielectric() {
    let mut value = material("N", 0.5);
    set(&mut value, Parameter::floats("roughness", [1.]));
    let (text, _) = export_gltf_value(value, &[]);
    let dielectric = declaration_of(&text, "N:dielectric");
    assert!(
        dielectric.contains("\"string type\" [\"diffuse\"]"),
        "{dielectric}"
    );
    assert!(
        dielectric.contains("\"rgb reflectance\" [ 0.8 0.2 0.1 ]"),
        "{dielectric}"
    );
    assert!(!dielectric.contains("roughness"), "{dielectric}");
    let metal = declaration_of(&text, "N:metal");
    assert!(metal.contains("\"string type\" [\"conductor\"]"), "{metal}");
    assert!(
        text.contains("\"string materials\" [ \"N:dielectric\" \"N:metal\" ]"),
        "{text}"
    );
}

#[test]
fn a_mirrored_shape_uses_a_normal_map_with_green_flipped() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("mirrored normal map");
    let mut value = material("Mirror", 0.);
    let image = mr_png();
    let normal = add_mr_map(&mut document, &mut value, &image);
    set(&mut value, map("normal_map", normal));
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let nodes = vec![
        Node::new(
            "Mirror",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Scale([-1., 1., 1.])),
            },
        ),
        Node::new(
            "Material",
            NodeKind::State {
                operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
            },
        ),
        Node::new(
            "Shape",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: vec![Parameter::floats("radius", [1.])],
                pose: None,
            },
        ),
    ];
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend(nodes.iter().map(|node| node.id));
    for node in nodes {
        scene.nodes.insert(node.id, node);
    }
    let (text, _, _) = output_with(document, &temp, &[(normal, &image)]);
    assert!(text.contains("Mirror:mirrored"), "{text}");
    assert!(text.contains("normalmap"), "{text}");
    assert!(
        text.contains("AttributeBegin") && text.contains("AttributeEnd"),
        "{text}"
    );
    let image_path = std::fs::read_dir(temp.path().join("export/assets"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("normal-flip-g"))
        .expect("staged flipped map");
    let decoded = image::open(image_path).unwrap().to_rgba8();
    assert_eq!(decoded.get_pixel(0, 0).0, [10, 235, 30, 255]);
}

/// The variant's name is allocated like every other declaration: a
/// resource already named `<material>:mirrored` keeps its own name.
#[test]
fn a_mirrored_variant_avoids_an_existing_material_name() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("mirrored normal map");
    let mut value = material("Mirror", 0.);
    let image = mr_png();
    let normal = add_mr_map(&mut document, &mut value, &image);
    set(&mut value, map("normal_map", normal));
    let material_id = value.id;
    document.resources.insert(material_id, value);
    // Another resource already holds the plain variant name.
    let mut taken = material("Mirror:mirrored", 1.);
    taken.location = "Materials/taken.material".into();
    document.resources.insert(taken.id, taken);
    let nodes = vec![
        Node::new(
            "Mirror",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Scale([-1., 1., 1.])),
            },
        ),
        Node::new(
            "Material",
            NodeKind::State {
                operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
            },
        ),
        Node::new(
            "Shape",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: vec![Parameter::floats("radius", [1.])],
                pose: None,
            },
        ),
    ];
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend(nodes.iter().map(|node| node.id));
    for node in nodes {
        scene.nodes.insert(node.id, node);
    }
    let (text, _, _) = output_with(document, &temp, &[(normal, &image)]);
    let lines: Vec<&str> = text.lines().collect();
    let shape = lines
        .iter()
        .position(|line| line.starts_with("Shape \"sphere\""))
        .expect("the shape");
    let bound = lines[..shape]
        .iter()
        .rev()
        .find_map(|line| line.strip_prefix("NamedMaterial \""))
        .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
        .expect("a binding before the shape");
    assert_ne!(bound, "Mirror:mirrored", "{text}");
    let declared = lines
        .iter()
        .find(|line| line.starts_with(&format!("MakeNamedMaterial \"{bound}\"")))
        .unwrap_or_else(|| panic!("{bound} is not declared: {text}"));
    // The variant was renamed past the taken name, and the flipped map is
    // what it reads.
    assert!(bound.starts_with("Mirror:mirrored_"), "{bound}: {declared}");
    assert!(text.contains("normal-flip-g"), "{text}");
    assert_eq!(
        text.matches(&format!("MakeNamedMaterial \"{bound}\""))
            .count(),
        1,
        "{text}"
    );
}

#[test]
fn a_material_on_mirrored_and_unmirrored_shapes_splits() {
    let (text, _) = mirrored_export(true, true, true, 0.);
    assert_eq!(
        text.matches("NamedMaterial \"Mirror:mirrored\"").count(),
        2,
        "{text}"
    );
    assert!(text.contains("NamedMaterial \"Mirror\""), "{text}");
}

#[test]
fn an_unmirrored_shape_exports_as_before() {
    let (text, temp) = mirrored_export(false, false, true, 0.);
    assert!(!text.contains(":mirrored"), "{text}");
    assert!(
        !std::fs::read_dir(temp.path().join("export/assets"))
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("normal-flip-g")
            })
    );
}

#[test]
fn a_mirrored_material_without_a_normal_map_has_no_variant() {
    let (text, _) = mirrored_export(true, false, false, 0.);
    assert!(!text.contains(":mirrored"), "{text}");
}

#[test]
fn the_metallic_mix_children_all_get_the_flipped_map() {
    let (text, _) = mirrored_export(true, false, true, 0.4);
    let variants = text
        .lines()
        .filter(|line| line.contains(":mirrored\" ") && line.contains("normalmap"))
        .collect::<Vec<_>>();
    assert!(variants.len() >= 2, "{text}");
    assert!(
        variants.iter().all(|line| line.contains("normal-flip-g")),
        "{variants:?}"
    );
}

#[test]
fn a_mirrored_shape_inside_an_object_definition_uses_the_variant() {
    let (text, _) = mirrored_definition_export();
    assert!(text.contains("Mirror:mirrored"), "{text}");
}

#[test]
fn render_paths_point_at_the_derived_flipped_maps() {
    let (text, _) = mirrored_export(true, false, true, 0.);
    assert!(
        text.contains("assets/") && text.contains("normal-flip-g"),
        "{text}"
    );
}

fn export_normal_mapped_mesh(mesh: &mesh::Mesh, mirrored: bool) -> String {
    use sha2::Digest as _;

    let mut mesh_bytes = Vec::new();
    mesh::encode(mesh, &mut mesh_bytes).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let image = mr_png();
    let mut document = ProjectDocument::new("mixed UV mesh");
    let mut value = material("Surface", 0.);
    let normal = add_mr_map(&mut document, &mut value, &image);
    set(&mut value, map("normal_map", normal));
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let mesh_id = AssetId::new();
    document.assets.insert(
        mesh_id,
        Asset {
            id: mesh_id,
            location: "Meshes/mixed.mesh".into(),
            media_type: mesh::MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&mesh_bytes)),
            size: mesh_bytes.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    let nodes = [
        Node::new(
            "Transform",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Scale([
                    if mirrored { -1. } else { 1. },
                    1.,
                    1.,
                ])),
            },
        ),
        Node::new(
            "Material",
            NodeKind::State {
                operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
            },
        ),
        Node::new(
            "Mesh",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "plymesh".into(),
                parameters: vec![map("filename", mesh_id), Parameter::floats("alpha", [0.5])],
                pose: None,
            },
        ),
    ];
    let scene = std::sync::Arc::make_mut(
        document
            .scenes
            .get_mut(&document.default_scene.unwrap())
            .unwrap(),
    );
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend(nodes.iter().map(|node| node.id));
    for node in nodes {
        scene.nodes.insert(node.id, node);
    }
    let (text, _, _) = output_with(document, &temp, &[(normal, &image), (mesh_id, &mesh_bytes)]);
    text
}

#[test]
fn mixed_uv_orientation_splits_faces_and_combines_with_transform_mirroring() {
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [2., 0., 0.],
            [3., 0., 0.],
            [2., 1., 0.],
        ]),
        triangles: vec![[0, 1, 2], [3, 4, 5]],
        normals: Some(vec![[0., 0., 1.]; 6]),
        uvs: Some(vec![
            [0., 0.],
            [1., 0.],
            [0., 1.],
            [0., 1.],
            [1., 1.],
            [0., 0.],
        ]),
        face_indices: Some(vec![17, 29]),
        ..Default::default()
    };
    for mirrored in [false, true] {
        let text = export_normal_mapped_mesh(&mesh, mirrored);
        let lines = text.lines().collect::<Vec<_>>();
        let shapes = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with("Shape \"trianglemesh\""))
            .collect::<Vec<_>>();
        assert_eq!(shapes.len(), 2, "{text}");
        for (index, line) in shapes {
            assert!(line.contains("\"float alpha\" [ 0.5 ]"), "{line}");
            assert!(line.contains("\"integer indices\" [ 0 1 2 ]"), "{line}");
            let mirrored_uv = line.contains("\"integer faceIndices\" [ 29 ]");
            assert!(
                mirrored_uv || line.contains("\"integer faceIndices\" [ 17 ]"),
                "{line}"
            );
            assert_eq!(
                lines[index - 1] == "NamedMaterial \"Surface:mirrored\"",
                mirrored ^ mirrored_uv,
                "{text}"
            );
        }
    }
}

#[test]
fn mixed_uv_mesh_with_a_nonplanar_quad_keeps_its_ply_geometry() {
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 1.],
            [0., 1., 0.],
            [2., 0., 0.],
            [3., 0., 0.],
            [2., 1., 0.],
        ]),
        triangles: vec![[4, 5, 6]],
        quads: vec![[0, 1, 2, 3]],
        uvs: Some(vec![
            [0., 0.],
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [0., 1.],
            [1., 1.],
            [0., 0.],
        ]),
        ..Default::default()
    };
    for mirrored in [false, true] {
        let text = export_normal_mapped_mesh(&mesh, mirrored);
        assert_eq!(text.matches("Shape \"plymesh\"").count(), 1, "{text}");
        assert!(!text.contains("Shape \"trianglemesh\""), "{text}");
        assert_eq!(
            text.contains("NamedMaterial \"Surface:mirrored\""),
            mirrored,
            "{text}"
        );
    }
}

#[test]
fn a_tangent_mesh_shape_uses_the_mirrored_binding() {
    let temp = tempfile::tempdir().unwrap();
    let image_bytes = mr_png();
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        tangents: Some(vec![[1., 0., 0.]; 3]),
        ..mesh::Mesh::default()
    };
    use sha2::Digest as _;
    let mut mesh_bytes = Vec::new();
    mesh::encode(&mesh, &mut mesh_bytes).unwrap();
    let mut document = ProjectDocument::new("mirrored tangent mesh");
    let mut value = material("Mirror", 0.);
    let image_id = add_mr_map(&mut document, &mut value, &image_bytes);
    set(&mut value, map("normal_map", image_id));
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let mesh_id = AssetId::new();
    document.assets.insert(
        mesh_id,
        Asset {
            id: mesh_id,
            location: "Meshes/tangent.mesh".into(),
            media_type: mesh::MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&mesh_bytes)),
            size: mesh_bytes.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    let mirror = Node::new(
        "Mirror",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Scale([-1., 1., 1.])),
        },
    );
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "plymesh".into(),
            parameters: vec![map("filename", mesh_id)],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([mirror.id, binding.id, shape.id]);
    for node in [mirror, binding, shape] {
        scene.nodes.insert(node.id, node);
    }
    let (text, _, _) = output_with(
        document,
        &temp,
        &[(image_id, &image_bytes), (mesh_id, &mesh_bytes)],
    );
    assert!(text.contains("Shape \"trianglemesh\""), "{text}");
    let line = text
        .lines()
        .position(|line| line.starts_with("Shape \"trianglemesh\""))
        .unwrap();
    assert_eq!(
        text.lines().nth(line - 1),
        Some("NamedMaterial \"Mirror:mirrored\"")
    );
}

fn mirrored_export(
    mirrored: bool,
    second_shape: bool,
    with_normal: bool,
    metallic: f64,
) -> (String, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("mirrored fixture");
    let mut value = material("Mirror", metallic);
    let bytes = mr_png();
    let normal = add_mr_map(&mut document, &mut value, &bytes);
    if with_normal {
        set(&mut value, map("normal_map", normal));
    }
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let mut nodes = Vec::new();
    if mirrored {
        nodes.push(Node::new(
            "Mirror",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Scale([-1., 1., 1.])),
            },
        ));
    }
    nodes.push(Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    ));
    nodes.push(Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    ));
    if second_shape {
        nodes.push(Node::new(
            "Reset",
            NodeKind::State {
                operation: StateOperation::Transform(TransformOperation::Identity),
            },
        ));
        nodes.push(Node::new(
            "Second shape",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: vec![Parameter::floats("radius", [2.])],
                pose: None,
            },
        ));
    }
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend(nodes.iter().map(|node| node.id));
    for node in nodes {
        scene.nodes.insert(node.id, node);
    }
    let (text, _, _) = output_with(document, &temp, &[(normal, &bytes)]);
    (text, temp)
}

fn mirrored_definition_export() -> (String, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("mirrored object definition");
    let mut value = material("Mirror", 0.);
    let bytes = mr_png();
    let normal = add_mr_map(&mut document, &mut value, &bytes);
    set(&mut value, map("normal_map", normal));
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let transform = Node::new(
        "Mirror",
        NodeKind::State {
            operation: StateOperation::Transform(TransformOperation::Concat(
                project::math::Mat4::scale(-1., 1., 1.).0,
            )),
        },
    );
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    );
    let root = Node::new(
        "Definition",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: vec![transform.id, binding.id, shape.id],
            owned_object: None,
            parent_camera: None,
        },
    );
    let definition = Resource {
        id: ResourceId::new(),
        label: "Object".into(),
        location: "Objects/object.object".into(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: Vec::new(),
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    let instance = Node::new(
        "Instance",
        NodeKind::Instance {
            definition: definition.id,
        },
    );
    document.definition_nodes.extend([
        (transform.id, transform),
        (binding.id, binding),
        (shape.id, shape),
        (root.id, root),
    ]);
    document.resources.insert(definition.id, definition);
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.push(instance.id);
    scene.nodes.insert(instance.id, instance);
    let (text, _, _) = output_with(document, &temp, &[(normal, &bytes)]);
    (text, temp)
}

#[test]
fn gltf_partial_metal_exports_as_ordered_mix() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF mix");
    let value = material("Partial", 0.3);
    document.resources.insert(value.id, value);
    let (text, _) = output(document, &temp);
    let dielectric = text.find("\"Partial:dielectric\"").unwrap();
    let metal = text.find("\"Partial:metal\"").unwrap();
    let mix = text.find("\"mix\"").unwrap();
    assert!(dielectric < mix && metal < mix);
    assert!(text.contains("\"string materials\" [ \"Partial:dielectric\" \"Partial:metal\" ]"));
    assert!(text.contains("\"float amount\" [ 0.3 ]"));
}

#[test]
fn gltf_materials_report_approximation_warnings() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF warning");
    let mut value = material("Approx", 0.4);
    set(&mut value, Parameter::floats("normal_scale", [0.5]));
    let id = value.id;
    document.resources.insert(id, value);
    let (_, snapshot) = output(document, &temp);
    let warnings = export_warnings(&snapshot).unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.code == "gltf_material_approximated" && warning.resource == id)
    );
}

#[test]
fn gltf_blend_alpha_and_emission_are_applied_to_the_shape() {
    let temp = tempfile::tempdir().unwrap();
    let document = glow_document();
    let (text, _) = output(document.clone(), &temp);
    // r4 lights a one-color emission in the world like pbrt-v4, so it is
    // sampled as a light; the shape keeps the material's surface.
    assert!(
        text.contains("AreaLightSource \"diffuse\" \"rgb L\" [ 2 1 0 ]"),
        "{text}"
    );
    assert!(text.contains("NamedMaterial \"Glow:surface\""), "{text}");
    assert!(text.contains("\"float alpha\" [ 0.4 ]"));
    let v4 = output_as(document, &tempfile::tempdir().unwrap(), Dialect::PbrtV4);
    assert!(
        v4.contains("AreaLightSource \"diffuse\" \"rgb L\" [ 2 1 0 ]"),
        "{v4}"
    );
    assert!(!v4.contains("emissive\""), "{v4}");
    assert!(v4.contains("\"float alpha\" [ 0.4 ]"));
}

#[test]
fn r4_emissive_map_scales_by_the_emissive_color() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = glow_document();
    let asset = image(&mut document, "Textures/Glow.png");
    let glow = document
        .resources
        .values_mut()
        .find(|r| r.label == "Glow")
        .unwrap();
    set(glow, map("emissive_map", asset));
    let (text, _, _) = output_with(document.clone(), &temp, &[(asset, PNG)]);
    assert!(
        text.contains("Texture \"Glow:emission_map\" \"spectrum\" \"imagemap\""),
        "{text}"
    );
    assert!(text.contains("\"string encoding\" [ \"sRGB\" ]"), "{text}");
    // A mapped emission stays in the material: only one color can be a light.
    assert!(!text.contains("AreaLightSource"), "{text}");
    assert!(
        text.contains("\"texture tex\" [ \"Glow:emission_map\" ] \"rgb scale\" [ 2 1 0 ]"),
        "{text}"
    );
    assert!(
        text.contains("[\"emissive\"] \"texture L\" [ \"Glow:emission_l\" ]"),
        "{text}"
    );
    // r4 carries the map, so it is no longer reported lost.
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    assert!(
        export_warnings(&snapshot)
            .unwrap()
            .iter()
            .all(|w| !w.message.contains("emissive_map")),
    );
}

#[test]
fn r4_emission_reimports_as_add_of_surface_and_emissive() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = glow_document();
    let asset = image(&mut document, "Textures/Glow.png");
    let glow = document
        .resources
        .values_mut()
        .find(|r| r.label == "Glow")
        .unwrap();
    set(glow, map("emissive_map", asset));
    let mut folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    folder
        .import_asset(&document.assets[&asset], PNG, || false)
        .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let scene = export_project(&snapshot, &store, &temp.path().join("export"), None, || {
        false
    })
    .unwrap();
    let (_, reopened) = pbrt_io::import_project(
        &scene,
        &temp.path().join("reproject"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let document = reopened.snapshot().document().clone();
    let by_label = |label: &str| {
        document
            .resources
            .values()
            .find(|r| r.label == label)
            .unwrap_or_else(|| panic!("{label} missing"))
            .clone()
    };
    let add = by_label("Glow");
    assert_eq!(add.implementation, "add");
    let ParameterValues::Resources { ids, .. } = &add
        .parameters
        .iter()
        .find(|p| p.name == "materials")
        .unwrap()
        .values
    else {
        panic!("materials are not resource references")
    };
    let children = ids
        .iter()
        .map(|id| document.resources[id].implementation.clone())
        .collect::<Vec<_>>();
    assert_eq!(children, ["diffuse", "emissive"]);
    let emission = by_label("Glow:emission");
    let l = emission.parameters.iter().find(|p| p.name == "L").unwrap();
    assert_eq!(l.value_type, "texture");
    let scaled = by_label("Glow:emission_l");
    let scale = scaled
        .parameters
        .iter()
        .find(|p| p.name == "scale")
        .unwrap();
    assert_eq!(scale.value_type, "rgb");
    // The shape keeps the add: the material binding resolved.
    let scene = document.scenes.values().next().unwrap();
    assert!(scene.nodes.values().any(|node| matches!(
        &node.data,
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(id))
        } if *id == add.id
    )));
}

#[test]
fn r4_node_area_light_replaces_the_material_emission() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = glow_document();
    let area = Node::new(
        "Area",
        NodeKind::Entity {
            entity: EntityKind::AreaLight,
            implementation: "diffuse".into(),
            parameters: Vec::new(),
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.insert(1, area.id);
    scene.nodes.insert(area.id, area);
    let (text, _) = output(document, &temp);
    let shape = text.find("Shape \"sphere\"").unwrap();
    let before = &text[..shape];
    assert!(
        before.ends_with("NamedMaterial \"Glow:surface\"\n"),
        "{text}"
    );
    assert!(text[shape..].contains("AttributeEnd"), "{text}");
}

/// A sphere under the emitting, half-transparent glTF material "Glow".
fn glow_document() -> ProjectDocument {
    let mut document = ProjectDocument::new("glTF shape");
    let mut value = material("Glow", 0.);
    value.parameters.extend([
        Parameter {
            value_type: "string".into(),
            name: "alpha_mode".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Strings(vec!["blend".into()]),
        },
        Parameter::floats("alpha", [0.4]),
        Parameter {
            value_type: "rgb".into(),
            name: "emissive".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0.5, 0.].map(FloatValue::Finite).into()),
        },
        Parameter::floats("emissive_strength", [2.]),
    ]);
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([binding.id, shape.id]);
    scene.nodes.insert(binding.id, binding);
    scene.nodes.insert(shape.id, shape);
    document
}

#[test]
fn r4_one_color_emission_in_an_object_definition_stays_emissive() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = glow_document();
    // Move the glowing shape into a definition placed by one instance.
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    let moved = std::mem::take(children);
    let nodes: Vec<Node> = moved
        .iter()
        .map(|id| scene.nodes.remove(id).unwrap())
        .collect();
    let root = Node::new(
        "Definition",
        NodeKind::Scope {
            scope: ScopeKind::ObjectDefinition,
            children: moved,
            owned_object: None,
            parent_camera: None,
        },
    );
    let definition = Resource {
        id: ResourceId::new(),
        label: "Object".into(),
        location: "Objects/object.object".into(),
        edition: Revision::initial(),
        kind: ResourceKind::ObjectDefinition,
        texture_value_type: None,
        implementation: String::new(),
        parameters: Vec::new(),
        definition_scope: Some(root.id),
        declared_in: None,
        origin: None,
    };
    let instance = Node::new(
        "Instance",
        NodeKind::Instance {
            definition: definition.id,
        },
    );
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.push(instance.id);
    scene.nodes.insert(instance.id, instance);
    document
        .definition_nodes
        .extend(nodes.into_iter().map(|node| (node.id, node)));
    document.definition_nodes.insert(root.id, root);
    document.resources.insert(definition.id, definition);
    let (text, _) = output(document, &temp);
    // An instanced shape cannot hold an area light, so the material emits.
    assert!(!text.contains("AreaLightSource"), "{text}");
    assert!(
        text.contains("[\"emissive\"] \"rgb L\" [ 2 1 0 ]"),
        "{text}"
    );
    assert!(text.contains("ObjectInstance"), "{text}");
}

#[test]
fn gltf_base_color_map_becomes_an_srgb_imagemap() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF map");
    let asset = image(&mut document, "Textures/Wood.png");
    let mut value = material("Tex", 0.);
    set(
        &mut value,
        Parameter {
            value_type: "rgb".into(),
            name: "base_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([0.5; 3].map(FloatValue::Finite).into()),
        },
    );
    set(&mut value, map("base_color_map", asset));
    set(
        &mut value,
        Parameter::floats("base_color_map.transform", [0.1, 0.2, 0., 2., 3.]),
    );
    document.resources.insert(value.id, value);
    let (text, _, program) = output_with(document, &temp, &[(asset, PNG)]);
    assert!(text.contains("Texture \"Tex:base_color\" \"spectrum\" \"imagemap\""));
    assert!(text.contains("\"string encoding\" [ \"sRGB\" ]"), "{text}");
    assert!(text.contains("\"float scale\" [ 0.5 ]"));
    assert!(text.contains("\"float uscale\" [ 2 ]"));
    assert!(text.contains("\"float udelta\" [ 0.1 ]"));
    assert!(text.contains("\"float vscale\" [ 3 ]"));
    assert!(text.contains("\"float vdelta\" [ -2.2 ]"));
    assert!(text.contains("\"texture reflectance\" [ \"Tex:base_color\" ]"));
    let staged = format!("assets/{asset}-Wood.png");
    assert!(text.contains(&staged), "{text}");
    assert!(temp.path().join("export").join(&staged).is_file());
    assert!(
        program
            .directives
            .iter()
            .any(|directive| directive.name == "Texture")
    );
}

#[test]
fn gltf_normal_map_is_written_on_every_exported_material() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF normal");
    let asset = image(&mut document, "Textures/Normal.png");
    let mut value = material("Bumpy", 0.5);
    set(&mut value, map("normal_map", asset));
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, PNG)]);
    assert_eq!(text.matches("\"string normalmap\"").count(), 2, "{text}");
}

#[test]
fn gltf_metal_exports_as_conductor_with_reflectance() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF metal");
    let value = material("Metal", 1.);
    document.resources.insert(value.id, value);
    let (text, _) = output(document, &temp);
    assert!(text.contains("MakeNamedMaterial \"Metal\""));
    assert!(text.contains("\"conductor\""));
    assert!(text.contains("\"rgb reflectance\" [ 0.8 0.2 0.1 ]"));
    assert!(!text.contains("\"mix\""));
}

#[test]
fn gltf_helper_names_do_not_collide_with_other_materials() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF names");
    let asset = image(&mut document, "Textures/Wood.png");
    let mut value = material("Tex", 0.);
    set(&mut value, map("base_color_map", asset));
    document.resources.insert(value.id, value);
    let mut other = material("Tex:base_color", 0.);
    other.location = "Materials/Other.material".into();
    document.resources.insert(other.id, other);
    let (text, _, _) = output_with(document, &temp, &[(asset, PNG)]);
    assert!(text.contains("Texture \"Tex:base_color_1\""), "{text}");
    assert!(text.contains("\"texture reflectance\" [ \"Tex:base_color_1\" ]"));
}

#[test]
fn gltf_unapproximated_parts_are_warned_once_per_material() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF lost");
    let occlusion = image(&mut document, "Textures/Occlusion.png");
    let color = image(&mut document, "Textures/Color.png");
    let mut value = material("Lost", 0.);
    set(&mut value, map("occlusion_map", occlusion));
    set(&mut value, map("base_color_map", color));
    set(
        &mut value,
        Parameter::floats("base_color_map.transform", [0., 0., 0.5, 1., 1.]),
    );
    set(
        &mut value,
        Parameter {
            value_type: "string".into(),
            name: "base_color_map.wrap".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Strings(vec!["mirror".into(), "mirror".into()]),
        },
    );
    let id = value.id;
    document.resources.insert(id, value);
    let (_, snapshot, _) = output_with(document, &temp, &[(occlusion, PNG), (color, PNG)]);
    let warnings = export_warnings(&snapshot).unwrap();
    let lost = warnings
        .iter()
        .filter(|warning| warning.code == "gltf_material_approximated" && warning.resource == id)
        .collect::<Vec<_>>();
    assert_eq!(lost.len(), 1);
    for part in ["occlusion_map", "rotation", "mirror"] {
        assert!(lost[0].message.contains(part), "{}", lost[0].message);
    }
}

#[test]
fn gltf_alpha_mask_below_cutoff_hides_the_shape() {
    for (mode, alpha, shape_alpha, expected) in [
        ("mask", 0.3, None, Some("\"float alpha\" [ 0 ]")),
        ("mask", 0.7, None, None),
        ("opaque", 0.3, None, None),
        // The shape's own alpha and the material's coverage multiply into one parameter.
        ("mask", 0.3, Some(1.), Some("\"float alpha\" [ 0 ]")),
        ("blend", 0.5, Some(0.5), Some("\"float alpha\" [ 0.25 ]")),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut document = ProjectDocument::new("glTF mask");
        let mut value = material("Cut", 0.);
        set(&mut value, word("alpha_mode", mode));
        set(&mut value, Parameter::floats("alpha", [alpha]));
        let material_id = value.id;
        document.resources.insert(material_id, value);
        let binding = Node::new(
            "Material",
            NodeKind::State {
                operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
            },
        );
        let shape = Node::new(
            "Shape",
            NodeKind::Entity {
                entity: EntityKind::Shape,
                implementation: "sphere".into(),
                parameters: std::iter::once(Parameter::floats("radius", [1.]))
                    .chain(shape_alpha.map(|a| Parameter::floats("alpha", [a])))
                    .collect(),
                pose: None,
            },
        );
        let scene_id = document.default_scene.unwrap();
        let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
        let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
        else {
            unreachable!()
        };
        children.extend([binding.id, shape.id]);
        scene.nodes.insert(binding.id, binding);
        scene.nodes.insert(shape.id, shape);
        let (text, _) = output(document, &temp);
        match expected {
            Some(line) => {
                assert!(text.contains(line), "{mode} {alpha}: {text}");
                assert_eq!(text.matches("\"float alpha\"").count(), 1, "{text}");
            }
            None => assert!(!text.contains("\"float alpha\""), "{mode} {alpha}: {text}"),
        }
    }
}

#[test]
fn gltf_material_pbrt_expresses_fully_raises_no_warning() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF plain");
    let value = material("Plain", 0.4);
    document.resources.insert(value.id, value);
    let (_, snapshot) = output(document, &temp);
    assert!(export_warnings(&snapshot).unwrap().is_empty());
}

fn export_gltf_value(
    value: Resource,
    other_names: &[&str],
) -> (String, Vec<pbrt_io::ExportWarning>) {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF extensions");
    let id = value.id;
    document.resources.insert(id, value);
    for (index, name) in other_names.iter().enumerate() {
        let mut other = material(name, 0.);
        other.location = format!("Materials/Other{index}.material");
        document.resources.insert(other.id, other);
    }
    let (text, snapshot) = output(document, &temp);
    (text, export_warnings(&snapshot).unwrap())
}

#[test]
fn gltf_without_extensions_exports_as_before() {
    for metallic in [0., 0.4, 1.] {
        let (text, _) = export_gltf_value(material("N", metallic), &[]);
        assert!(!text.contains("thindielectric"), "{text}");
        assert!(!text.contains("\"dielectric\""), "{text}");
        assert!(!text.contains("coatedconductor"), "{text}");
        assert!(!text.contains(" eta "), "{text}");
    }
}

#[test]
fn gltf_metallic_roughness_map_exports_channel_textures() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF metallic roughness map");
    let mut value = material("N", 1.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);

    for expected in [
        "Texture \"N:rough_g\" \"float\" \"imagemap\"",
        "Texture \"N:metal_b\" \"float\" \"imagemap\"",
        "Texture \"N:roughness\" \"float\" \"scale\"",
        "\"texture amount\" [ \"N:metal_b\" ]",
        "\"texture roughness\"",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    let files = std::fs::read_dir(export_directory(&temp).join("assets"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry.path().file_name().is_some_and(|name| {
                name.to_string_lossy().ends_with(".g.png")
                    || name.to_string_lossy().ends_with(".b.png")
            })
        })
        .map(|entry| image::open(entry.path()).unwrap().to_luma8().into_raw())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 2);
    assert!(files.contains(&vec![20, 50]), "{files:?}");
    assert!(files.contains(&vec![30, 60]), "{files:?}");
}

#[test]
fn gltf_mr_factors_scale_the_channel_textures() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF metallic roughness factors");
    let mut value = material("N", 0.5);
    set(&mut value, Parameter::floats("roughness", [0.8]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);
    assert!(
        text.contains("Texture \"N:metallic\" \"float\" \"scale\""),
        "{text}"
    );
    assert!(text.contains("\"float scale\" [ 0.5 ]"), "{text}");
    assert!(
        text.contains("Texture \"N:alpha\" \"float\" \"scale\""),
        "{text}"
    );
    assert!(
        text.contains("\"float scale\" [ 0.6400000000000001 ]")
            || text.contains("\"float scale\" [ 0.64 ]"),
        "{text}"
    );
}

#[test]
fn gltf_mr_map_shared_by_two_materials_derives_once() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("shared glTF metallic roughness map");
    let mut first = material("First", 1.);
    let asset = add_mr_map(&mut document, &mut first, &bytes);
    let mut second = material("Second", 1.);
    set(&mut second, map("metallic_roughness_map", asset));
    document
        .resources
        .extend([(first.id, first), (second.id, second)]);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);
    assert!(
        text.contains("First:rough_g") && text.contains("Second:rough_g"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_dir(temp.path().join("project/Library/Derived/1"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
            .count(),
        2
    );
}

#[test]
fn gltf_without_a_mr_map_exports_as_before() {
    for (metallic, declaration) in [
        (
            0.,
            "MakeNamedMaterial \"N\" \"string type\" [\"diffuse\"] \"rgb reflectance\" [ 0.8 0.2 0.1 ]",
        ),
        (
            0.4,
            "MakeNamedMaterial \"N\" \"string type\" [\"mix\"] \"string materials\" [ \"N:dielectric\" \"N:metal\" ] \"float amount\" [ 0.4 ]",
        ),
        (
            1.,
            "MakeNamedMaterial \"N\" \"string type\" [\"conductor\"] \"rgb reflectance\" [ 0.8 0.2 0.1 ] \"float roughness\" [ 0.25 ] \"bool remaproughness\" [ false ]",
        ),
    ] {
        let (text, _) = export_gltf_value(material("N", metallic), &[]);
        assert!(text.contains(declaration), "{text}");
        assert!(
            !text.contains("rough_g") && !text.contains("metal_b"),
            "{text}"
        );
    }
}

#[test]
fn gltf_mr_map_is_no_longer_reported_as_dropped() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF metallic roughness warning");
    let mut value = material("N", 1.);
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    let id = value.id;
    document.resources.insert(id, value);
    let (_, snapshot, _) = output_with(document, &temp, &[(asset, &bytes)]);
    assert!(
        export_warnings(&snapshot)
            .unwrap()
            .iter()
            .all(|warning| warning.resource != id
                || warning.code != "gltf_material_approximated"
                || !warning.message.contains("metallic_roughness_map"))
    );
}

#[test]
fn render_program_points_at_the_derived_channels() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("render glTF channels");
    let mut value = material("N", 1.);
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let mut folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    folder
        .import_asset(&document.assets[&asset], bytes.as_slice(), || false)
        .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let paths = pbrt_io::asset_store_channel_paths(&snapshot, &store).unwrap();
    for (channel, expected) in [(Channel::G, vec![20, 50]), (Channel::B, vec![30, 60])] {
        let source = paths
            .get(&(asset, channel.as_str().to_owned()))
            .expect("render channel path");
        assert!(source.contains("Library/Derived"), "{source}");
        assert_eq!(image::open(source).unwrap().to_luma8().into_raw(), expected);
    }
}

#[test]
fn gltf_mr_map_with_an_unreadable_image_fails_export() {
    use sha2::Digest as _;
    let temp = tempfile::tempdir().unwrap();
    let bytes = b"not a decodable image";
    let mut document = ProjectDocument::new("unreadable glTF map");
    let mut value = material("N", 1.);
    let asset = AssetId::new();
    document.assets.insert(
        asset,
        Asset {
            id: asset,
            location: "Textures/broken.png".into(),
            media_type: "image/png".into(),
            sha256: format!("{:x}", sha2::Sha256::digest(bytes)),
            size: bytes.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    set(&mut value, map("metallic_roughness_map", asset));
    document.resources.insert(value.id, value);
    let mut folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    folder
        .import_asset(&document.assets[&asset], bytes.as_slice(), || false)
        .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let error = export_project(&snapshot, &store, &temp.path().join("export"), None, || {
        false
    })
    .unwrap_err()
    .to_string();
    assert!(error.contains("Textures/broken.png"), "{error}");
}

#[test]
fn gltf_transmission_mixes_in_thin_glass() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("transmission", [0.8]));
    set(&mut value, Parameter::floats("thickness", [0.]));
    let (text, _) = export_gltf_value(value.clone(), &[]);
    assert!(
        text.contains("MakeNamedMaterial \"N:glass\" \"string type\" [\"thindielectric\"]"),
        "{text}"
    );
    assert!(
        text.contains("MakeNamedMaterial \"N\" \"string type\" [\"mix\"]"),
        "{text}"
    );
    assert!(
        text.contains("\"string materials\" [ \"N:opaque\" \"N:glass\" ]"),
        "{text}"
    );
    assert!(text.contains("\"float amount\" [ 0.8 ]"), "{text}");
}

#[test]
fn gltf_volume_thickness_makes_solid_glass() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("transmission", [0.8]));
    set(&mut value, Parameter::floats("thickness", [0.5]));
    set(&mut value, Parameter::floats("ior", [1.33]));
    set(&mut value, Parameter::floats("attenuation_distance", [2.]));
    set(
        &mut value,
        Parameter {
            value_type: "rgb".into(),
            name: "attenuation_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([0.5, 0.8, 1.].map(FloatValue::Finite).into()),
        },
    );
    let (text, warnings) = export_gltf_value(value, &[]);
    assert!(
        text.contains("MakeNamedMaterial \"N:glass\" \"string type\" [\"dielectric\"]"),
        "{text}"
    );
    assert!(text.contains("\"float eta\" [ 1.33 ]"), "{text}");
    assert!(
        warnings
            .iter()
            .any(|w| w.code == "gltf_material_approximated" && w.message.contains("attenuation")),
        "{warnings:?}"
    );
}

#[test]
fn gltf_metal_does_not_transmit() {
    let mut value = material("N", 1.);
    set(&mut value, Parameter::floats("transmission", [1.]));
    let (text, _) = export_gltf_value(value.clone(), &[]);
    assert!(!text.contains("glass"), "{text}");
}

#[test]
fn rough_gltf_with_a_high_ior_keeps_its_coat() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    set(&mut value, Parameter::floats("ior", [2.5]));
    let (text, _) = export_gltf_value(value, &[]);
    assert!(text.contains("[\"coateddiffuse\"]"), "{text}");
    assert!(!text.contains("[\"diffuse\"]"), "{text}");
}

#[test]
fn gltf_ior_and_specular_set_the_coat_eta() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("roughness", [0.3]));
    set(&mut value, Parameter::floats("ior", [2.]));
    let (text, _) = export_gltf_value(value.clone(), &[]);
    let eta = text
        .lines()
        .find(|line| line.contains("float eta") && line.contains("coateddiffuse"))
        .unwrap_or(&text);
    assert!(eta.contains("[ 1.999") || eta.contains("[ 2 ]"), "{eta}");

    set(
        &mut value,
        Parameter {
            value_type: "rgb".into(),
            name: "specular_color".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0.5, 1.].map(FloatValue::Finite).into()),
        },
    );
    let (_, warnings) = export_gltf_value(value, &[]);
    assert!(warnings.iter().any(|w| w.code == "gltf_material_approximated" && w.message.contains("specular_color")), "{warnings:?}");
}

#[test]
fn gltf_clearcoat_mixes_in_a_coated_variant() {
    let mut value = material("N", 1.);
    set(&mut value, Parameter::floats("clearcoat", [0.5]));
    set(&mut value, Parameter::floats("clearcoat_roughness", [0.3]));
    let (text, _) = export_gltf_value(value, &[]);
    assert!(
        text.contains("MakeNamedMaterial \"N:clearcoat\" \"string type\" [\"coatedconductor\"]"),
        "{text}"
    );
    assert!(
        text.contains("\"float interface.roughness\" [ 0.09 ]"),
        "{text}"
    );
    assert!(
        text.contains("\"string materials\" [ \"N:base\" \"N:clearcoat\" ]"),
        "{text}"
    );
    assert!(text.contains("\"float amount\" [ 0.5 ]"), "{text}");
}

#[test]
fn gltf_extension_helper_names_avoid_other_materials() {
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("transmission", [0.5]));
    let (text, _) = export_gltf_value(value, &["N:glass"]);
    assert!(text.contains("\"N:glass_1\""), "{text}");
    assert!(
        text.contains("\"string materials\" [ \"N:opaque\" \"N:glass_1\" ]"),
        "{text}"
    );
}

#[test]
fn gltf_clearcoat_on_a_partial_metal_keeps_the_dielectric_parameters() {
    let mut value = material("N", 0.5);
    set(&mut value, Parameter::floats("clearcoat", [1.]));
    set(&mut value, Parameter::floats("clearcoat_roughness", [0.3]));
    let (text, _) = export_gltf_value(value, &[]);
    let line = text
        .lines()
        .skip_while(|line| !line.contains("MakeNamedMaterial \"N:clearcoat:dielectric\""))
        .take_while(|line| {
            !line.is_empty() && !line.starts_with("MakeNamedMaterial \"N:clearcoat:metal\"")
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(line.contains("coateddiffuse"), "{text}");
    assert!(
        line.contains("reflectance"),
        "the base color is kept: {line}"
    );
    assert!(
        line.contains("\"float roughness\" [ 0.09 ]"),
        "the coat roughness: {line}"
    );
}

#[test]
fn gltf_zero_dielectric_f0_sets_eta_one() {
    // No dielectric reflection: eta 1, not coateddiffuse's default 1.5.
    let mut value = material("N", 0.);
    set(&mut value, Parameter::floats("roughness", [0.3]));
    set(&mut value, Parameter::floats("specular", [0.]));
    let (text, _) = export_gltf_value(value, &[]);
    assert!(text.contains("\"float eta\" [ 1 ]"), "{text}");
}

/// The declaration block of `name` in the export text (up to the next directive).
fn declaration_of<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text
        .find(&format!("MakeNamedMaterial \"{name}\""))
        .unwrap_or_else(|| panic!("no {name} in {text}"));
    let rest = &text[start + 1..];
    let end = [
        "\nMakeNamedMaterial",
        "\nTexture",
        "\nAttributeBegin",
        "\nWorldBegin",
    ]
    .iter()
    .filter_map(|marker| rest.find(marker))
    .min()
    .unwrap_or(rest.len());
    &text[start..start + 1 + end]
}

#[test]
fn gltf_clearcoat_keeps_its_own_roughness_with_a_mr_map() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF clearcoat over a map");
    let mut value = material("N", 0.5);
    set(&mut value, Parameter::floats("roughness", [1.]));
    set(&mut value, Parameter::floats("clearcoat", [1.]));
    set(&mut value, Parameter::floats("clearcoat_roughness", [0.3]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);
    let coated = declaration_of(&text, "N:clearcoat:dielectric");
    assert!(coated.contains("\"float roughness\" [ 0.09 ]"), "{coated}");
    assert!(!coated.contains("\"texture roughness\""), "{coated}");
}

#[test]
fn gltf_clearcoat_variant_follows_the_metallic_map() {
    // At metallic 1 the map still decides where the coated material is metal.
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF clearcoat metal map");
    let mut value = material("N", 1.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    set(&mut value, Parameter::floats("clearcoat", [1.]));
    set(&mut value, Parameter::floats("clearcoat_roughness", [0.3]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (text, _, _) = output_with(document, &temp, &[(asset, &bytes)]);
    let coated = declaration_of(&text, "N:clearcoat");
    assert!(coated.contains("\"mix\""), "{coated}");
    assert!(
        coated.contains("\"texture amount\" [ \"N:metal_b\" ]"),
        "{coated}"
    );
}

#[test]
fn gltf_a_corrupted_derived_channel_image_is_rebuilt_on_export() {
    // A damaged cache file with an intact sidecar must not make the project
    // unexportable: the export derives the image again from the asset.
    let temp = tempfile::tempdir().unwrap();
    let bytes = mr_png();
    let mut document = ProjectDocument::new("glTF damaged derived image");
    let mut value = material("N", 1.);
    set(&mut value, Parameter::floats("roughness", [1.]));
    let asset = add_mr_map(&mut document, &mut value, &bytes);
    document.resources.insert(value.id, value);
    let (_, snapshot, _) = output_with(document, &temp, &[(asset, &bytes)]);
    let derived = temp.path().join("project/Library/Derived/1");
    let pngs = std::fs::read_dir(&derived)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "png"))
        .collect::<Vec<_>>();
    assert_eq!(pngs.len(), 2, "{pngs:?}");
    for png in &pngs {
        std::fs::write(png, b"truncated").unwrap();
    }
    let store = ProjectStore::Folder(FolderStore::open(&temp.path().join("project")).unwrap());
    let again = temp.path().join("again");
    export_project(&snapshot, &store, &again, None, || false).unwrap();
    let exported = std::fs::read_dir(again.join("assets"))
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.to_string_lossy().ends_with(".g.png"))
        .map(|path| image::open(path).unwrap().to_luma8().into_raw())
        .collect::<Vec<_>>();
    assert_eq!(exported, vec![vec![20, 50]]);
}

fn alpha_png(values: &[u8]) -> Vec<u8> {
    let pixels = values
        .iter()
        .flat_map(|alpha| [255, 255, 255, *alpha])
        .collect();
    let image = image::RgbaImage::from_raw(values.len() as u32, 1, pixels).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn add_alpha_shape(
    document: &mut ProjectDocument,
    material_id: ResourceId,
    implementation: &str,
    parameters: Vec<Parameter>,
) {
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: implementation.into(),
            parameters,
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([binding.id, shape.id]);
    scene.nodes.insert(binding.id, binding);
    scene.nodes.insert(shape.id, shape);
}

#[test]
fn a_masked_glb_material_cuts_the_shape_with_a_thresholded_image() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[0, 255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Masked", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes); // replace map key with base color below
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    set(&mut m, Parameter::floats("alpha_cutoff", [0.5]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(
        text.contains("Texture \"Masked:alpha\" \"float\" \"imagemap\""),
        "{text}"
    );
    assert!(
        text.contains("\"texture alpha\" [ \"Masked:alpha\" ]"),
        "{text}"
    );
    let mask = std::fs::read_dir(export_directory(&temp).join("assets"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .find(|e| e.file_name().to_string_lossy().contains("mask-"))
        .expect("mask asset");
    assert_eq!(
        image::open(mask.path()).unwrap().to_luma8().into_raw(),
        vec![0, 255]
    );
}

#[test]
fn a_mask_folds_the_factor_alpha_into_the_threshold() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[127, 128, 255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Masked", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    set(&mut m, Parameter::floats("alpha", [0.5]));
    set(&mut m, Parameter::floats("alpha_cutoff", [0.5]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(text.contains("mask-10000"), "{text}");
    assert!(
        text.contains("\"texture alpha\" [ \"Masked:alpha\" ]"),
        "{text}"
    );
    let file = std::fs::read_dir(export_directory(&temp).join("assets"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .find(|e| e.file_name().to_string_lossy().contains("mask-"))
        .unwrap();
    assert_eq!(
        image::open(file.path()).unwrap().to_luma8().into_raw(),
        vec![0, 0, 255]
    );
}

#[test]
fn a_zero_factor_mask_is_cut_everywhere() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Masked", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    set(&mut m, Parameter::floats("alpha", [0.]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(text.contains("\"float alpha\" [ 0 ]"), "{text}");
    assert!(!text.contains("mask-"), "{text}");
}

#[test]
fn a_blended_material_uses_the_alpha_channel_scaled_by_its_factor() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[30, 180]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Blend", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "blend"));
    set(&mut m, Parameter::floats("alpha", [0.6]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(
        text.contains("Texture \"Blend:alpha\" \"float\" \"imagemap\""),
        "{text}"
    );
    assert!(text.contains("\"float scale\" [ 0.6 ]"), "{text}");
    assert!(
        text.contains("\"texture alpha\" [ \"Blend:alpha\" ]"),
        "{text}"
    );
}

/// glTF's usual blend keeps the factor at 1 and the transparency in the
/// image: the shape is still cut by the image's alpha, with no scale.
#[test]
fn a_blended_material_at_full_factor_still_uses_the_image_alpha() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[30, 180]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Blend", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "blend"));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(
        text.contains("Texture \"Blend:alpha\" \"float\" \"imagemap\""),
        "{text}"
    );
    assert!(!text.contains("\"float scale\" [ 1 ]"), "{text}");
    assert!(
        text.contains("\"texture alpha\" [ \"Blend:alpha\" ]"),
        "{text}"
    );
}

/// Exports one shape with a `mask` material over an image whose texels are
/// opaque and clear; returns the scene text.
fn masked_export(label: &str, factor: f64, cutoff: f64, other_labels: &[&str]) -> String {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[0, 255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material(label, 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    set(&mut m, Parameter::floats("alpha", [factor]));
    set(&mut m, Parameter::floats("alpha_cutoff", [cutoff]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    for (i, other) in other_labels.iter().enumerate() {
        // The label collides; the location only has to be a valid path.
        let mut o = material(other, 1.);
        o.location = format!("Materials/other{i}.material");
        doc.resources.insert(o.id, o);
    }
    add_alpha_shape(
        &mut doc,
        material_id,
        "sphere",
        vec![Parameter::floats("radius", [1.])],
    );
    let (text, _, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    text
}

/// No texel can reach a cutoff above the factor: the whole shape is cut.
#[test]
fn a_mask_whose_factor_is_below_its_cutoff_cuts_everything() {
    let text = masked_export("Faded", 0.25, 0.5, &[]);
    assert!(text.contains("\"float alpha\" [ 0 ]"), "{text}");
    assert!(!text.contains("\"texture alpha\""), "{text}");
}

/// A zero cutoff keeps every texel, as in Lit, even at a zero factor.
#[test]
fn a_zero_cutoff_mask_keeps_everything_even_at_a_zero_factor() {
    let text = masked_export("Kept", 0., 0., &[]);
    assert!(!text.contains("\"float alpha\""), "{text}");
    assert!(!text.contains("\"texture alpha\""), "{text}");
}

/// The shape names the alpha texture the material actually declared, even
/// when another resource already holds the plain name.
#[test]
fn the_shape_names_the_declared_alpha_texture_after_a_collision() {
    let text = masked_export("Leaf", 1., 0.5, &["Leaf:alpha"]);
    let declared = text
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("Texture \"")?;
            let name = &rest[..rest.find('"')?];
            (name.starts_with("Leaf:alpha") && line.contains("\"float\" \"imagemap\""))
                .then(|| name.to_owned())
        })
        .unwrap_or_else(|| panic!("no alpha texture: {text}"));
    assert_ne!(declared, "Leaf:alpha", "{text}");
    assert!(
        text.contains(&format!("\"texture alpha\" [ \"{declared}\" ]")),
        "{text}"
    );
}

#[test]
fn an_opaque_material_has_no_alpha_texture() {
    let (text, _) = export_gltf_value(material("Opaque", 1.), &[]);
    assert!(!text.contains(":alpha\" \"float\" \"imagemap"));
    assert!(!text.contains("\"texture alpha\""));
}

#[test]
fn image_alpha_is_no_longer_reported_lost() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Masked", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    doc.resources.insert(m.id, m);
    let (_, snapshot, _) = output_with(doc, &temp, &[(asset, &bytes)]);
    assert!(
        export_warnings(&snapshot)
            .unwrap()
            .iter()
            .all(|w| !w.message.contains("image alpha"))
    );
}

#[test]
fn render_paths_point_at_the_derived_masks() {
    let temp = tempfile::tempdir().unwrap();
    let bytes = alpha_png(&[0, 255]);
    let mut doc = ProjectDocument::new("alpha");
    let mut m = material("Masked", 0.);
    let asset = add_mr_map(&mut doc, &mut m, &bytes);
    set(&mut m, map("base_color_map", asset));
    set(&mut m, word("alpha_mode", "mask"));
    doc.resources.insert(m.id, m);
    let mut folder = FolderStore::create(
        &temp.path().join("project"),
        doc.id,
        &doc.title,
        Revision::initial(),
    )
    .unwrap();
    folder
        .import_asset(&doc.assets[&asset], bytes.as_slice(), || false)
        .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(doc).unwrap().snapshot();
    let paths = pbrt_io::asset_store_channel_paths(&snapshot, &store).unwrap();
    let path = paths
        .get(&(asset, "mask-5000".to_owned()))
        .expect("render mask path");
    assert!(path.contains("Library/Derived"));
    assert_eq!(
        image::open(path).unwrap().to_luma8().into_raw(),
        vec![0, 255]
    );
}

#[test]
fn a_tangent_mesh_inline_shape_receives_texture_alpha() {
    let temp = tempfile::tempdir().unwrap();
    let image_bytes = alpha_png(&[0, 255]);
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]),
        triangles: vec![[0, 1, 2]],
        tangents: Some(vec![[1., 0., 0.]; 3]),
        ..mesh::Mesh::default()
    };
    use sha2::Digest as _;
    let mut mesh_bytes = Vec::new();
    mesh::encode(&mesh, &mut mesh_bytes).unwrap();
    let mut doc = ProjectDocument::new("tangent alpha");
    let mut m = material("Masked", 0.);
    let image_id = add_mr_map(&mut doc, &mut m, &image_bytes);
    set(&mut m, map("base_color_map", image_id));
    set(&mut m, word("alpha_mode", "mask"));
    set(&mut m, Parameter::floats("alpha_cutoff", [0.5]));
    let material_id = m.id;
    doc.resources.insert(material_id, m);
    let mesh_id = AssetId::new();
    doc.assets.insert(
        mesh_id,
        Asset {
            id: mesh_id,
            location: "Meshes/tangent.mesh".into(),
            media_type: mesh::MEDIA_TYPE.into(),
            sha256: format!("{:x}", sha2::Sha256::digest(&mesh_bytes)),
            size: mesh_bytes.len() as u64,
            origin: None,

            references: Vec::new(),
        },
    );
    add_alpha_shape(
        &mut doc,
        material_id,
        "plymesh",
        vec![map("filename", mesh_id)],
    );
    let (text, _, _) = output_with(
        doc,
        &temp,
        &[(image_id, &image_bytes), (mesh_id, &mesh_bytes)],
    );
    assert!(text.contains("Shape \"trianglemesh\""), "{text}");
    assert!(
        text.contains("\"texture alpha\" [ \"Masked:alpha\" ]"),
        "{text}"
    );
}

#[test]
fn mtoon_exports_as_diffuse_with_base_color_reflectance() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("MToon export");
    let mut value = material("Toon", 0.);
    value.implementation = "mtoon".into();
    value
        .parameters
        .iter_mut()
        .find(|p| p.name == "roughness")
        .unwrap()
        .values = ParameterValues::Floats(vec![FloatValue::Finite(1.)]);
    let material_id = value.id;
    document.resources.insert(material_id, value);
    let binding = Node::new(
        "Material",
        NodeKind::State {
            operation: StateOperation::Material(MaterialBinding::Resource(material_id)),
        },
    );
    let shape = Node::new(
        "Shape",
        NodeKind::Entity {
            entity: EntityKind::Shape,
            implementation: "sphere".into(),
            parameters: vec![Parameter::floats("radius", [1.])],
            pose: None,
        },
    );
    let scene_id = document.default_scene.unwrap();
    let scene = std::sync::Arc::make_mut(document.scenes.get_mut(&scene_id).unwrap());
    let NodeKind::Scope { children, .. } = &mut scene.nodes.get_mut(&scene.world).unwrap().data
    else {
        unreachable!()
    };
    children.extend([binding.id, shape.id]);
    scene.nodes.insert(binding.id, binding);
    scene.nodes.insert(shape.id, shape);
    let (text, _) = output(document, &temp);
    assert!(text.contains("\"diffuse\""), "{text}");
    assert!(!text.contains("\"gltf\""), "{text}");
    assert!(text.contains("reflectance"), "{text}");
}

/// Path Trace follows `materials` to what render gets; Lit must not carry it.
#[test]
fn only_a_traced_program_names_the_materials_that_render_gets() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("traced");
    let mut value = material("Glow", 0.5);
    let image = image(&mut document, "Textures/mr.png");
    set(&mut value, map("metallic_roughness_map", image));
    set(
        &mut value,
        Parameter {
            value_type: "rgb".into(),
            name: "emissive".into(),
            color_space: ColorSpaceBinding::Inherit,
            values: ParameterValues::Floats([1., 0., 0.].map(FloatValue::Finite).into()),
        },
    );
    document.resources.insert(value.id, value);
    let folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let assets = [(image, "mr.png".to_owned())].into();
    let declared = |program: &scene_parse::PreviewProgram| -> Vec<String> {
        let directives = program.directives.iter();
        let made = directives.filter(|d| d.name == "MakeNamedMaterial");
        made.map(|d| d.positional_tokens[0].trim_matches('"').to_owned())
            .collect()
    };
    let lit = pbrt_io::program_from_project(&snapshot, &store, &assets, || false).unwrap();
    assert_eq!(declared(&lit), ["Glow"]);
    let traced =
        pbrt_io::traced_program_from_project(&snapshot, &store, &assets, || false).unwrap();
    assert_eq!(
        declared(&traced),
        [
            "Glow:pbrt:dielectric",
            "Glow:pbrt:metal",
            "Glow:pbrt:surface",
            "Glow:pbrt:emission",
            "Glow:pbrt",
            "Glow"
        ]
    );
    let text = format!("{:?}", program_directives(&traced));
    assert!(text.contains("channel") && text.contains("export_alpha"));
}

#[test]
fn a_full_mtoon_material_fits_the_preview_transfer() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("full mtoon");
    let mut value = material("Toon", 0.);
    value.implementation = "mtoon".into();
    let image = image(&mut document, "Textures/all.png");
    for key in [
        "base_color_map",
        "normal_map",
        "emissive_map",
        "shade_multiply_map",
        "shading_shift_map",
        "matcap_map",
        "rim_multiply_map",
        "outline_width_multiply_map",
        "uv_animation_mask_map",
    ] {
        set(&mut value, map(key, image));
    }
    document.resources.insert(value.id, value);
    let folder = FolderStore::create(
        &temp.path().join("project"),
        document.id,
        &document.title,
        Revision::initial(),
    )
    .unwrap();
    let store = ProjectStore::Folder(folder);
    let snapshot = ProjectSession::new(document).unwrap().snapshot();
    let assets = [(image, "all.png".to_owned())].into();
    let program =
        pbrt_io::traced_program_from_project(&snapshot, &store, &assets, || false).unwrap();
    let toon = program.directives.last().unwrap();
    assert_eq!(toon.positional_tokens[0], "\"Toon\"");
    let names: Vec<_> = toon.parameters.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"materials"), "{names:?}");
    assert!(
        names.len() <= protocol::MAX_PREVIEW_PARAMETERS,
        "{} parameters: {names:?}",
        names.len()
    );
}
