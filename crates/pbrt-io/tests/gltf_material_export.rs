use pbrt_io::{export_project, export_warnings};
use project::*;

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
    let session = ProjectSession::new(document).unwrap();
    let snapshot = session.snapshot();
    let store = ProjectStore::Folder(
        FolderStore::create(
            &temp.path().join("project"),
            snapshot.document().id,
            &snapshot.document().title,
            snapshot.revision().clone(),
        )
        .unwrap(),
    );
    let path = export_project(&snapshot, &store, &temp.path().join("export"), || false).unwrap();
    (std::fs::read_to_string(path).unwrap(), snapshot)
}

#[test]
fn gltf_dielectric_exports_as_coateddiffuse() {
    let temp = tempfile::tempdir().unwrap();
    let mut document = ProjectDocument::new("glTF material");
    let value = material("Dielectric", 0.);
    document.resources.insert(value.id, value);
    let (text, _) = output(document, &temp);
    assert!(text.contains("\"coateddiffuse\""));
    assert!(text.contains("\"rgb reflectance\" [ 0.8 0.2 0.1 ]"));
    assert!(text.contains("\"float roughness\" [ 0.25 ]"));
    assert!(text.contains("\"bool remaproughness\" [ false ]"));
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
    let value = material("Approx", 0.4);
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
    let (text, _) = output(document, &temp);
    assert!(text.contains("AreaLightSource \"diffuse\" \"rgb L\" [ 2 1 0 ]"));
    assert!(text.contains("\"float alpha\" [ 0.4 ]"));
}
