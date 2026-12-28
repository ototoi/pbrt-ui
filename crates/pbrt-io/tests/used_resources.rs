use pbrt_io::{Error, SequenceExport, export_project, import_project};
use project::*;
use std::fs;

/// Unfinished resources nothing in the scene reaches must not stop a render;
/// everything the scene does reach must still be written.
#[test]
fn a_render_snapshot_leaves_out_only_what_the_scene_does_not_reach() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("scene.pbrt");
    fs::write(
        &source,
        "WorldBegin\n\
         Texture \"checks\" \"spectrum\" \"checkerboard\"\n\
         MakeNamedMaterial \"inner\" \"string type\" \"diffuse\" \"texture reflectance\" \"checks\"\n\
         MakeNamedMaterial \"other\" \"string type\" \"diffuse\"\n\
         MakeNamedMaterial \"blend\" \"string type\" \"mix\" \"string materials\" [\"inner\" \"other\"]\n\
         MakeNamedMaterial \"instanced\" \"string type\" \"diffuse\"\n\
         MakeNamedMaterial \"idle\" \"string type\" \"diffuse\"\n\
         MakeNamedMedium \"fog\" \"string type\" \"homogeneous\"\n\
         ObjectBegin \"part\"\nNamedMaterial \"instanced\"\nShape \"sphere\"\nObjectEnd\n\
         ObjectInstance \"part\"\n\
         AttributeBegin\nMediumInterface \"fog\" \"\"\nNamedMaterial \"blend\"\nShape \"sphere\"\nAttributeEnd\n",
    )
    .unwrap();
    let (store, mut session) = import_project(
        &source,
        &home.path().join("project"),
        &Default::default(),
        || false,
    )
    .unwrap();
    let create = |kind, implementation: &str, label: &str, value_type| Edit::CreateResource {
        id: None,
        resource_kind: kind,
        implementation: implementation.into(),
        label: label.into(),
        folder: None,
        texture_value_type: value_type,
        parameters: vec![],
    };
    session
        .apply(
            &session.revision(),
            &[
                create(ResourceKind::Material, "mix", "bad-mix", None),
                create(ResourceKind::Material, "measured", "bad-measured", None),
                create(
                    ResourceKind::Texture,
                    "scale",
                    "bad-scale",
                    Some(TextureValueType::Spectrum),
                ),
            ],
        )
        .unwrap();
    let snapshot = session.snapshot();

    // Export to PBRT keeps the whole project, so it still names the mix.
    let error = export_project(&snapshot, &store, &home.path().join("all"), None, || false);
    assert!(matches!(error, Err(Error::MissingRequired { .. })));

    let used = snapshot.with_used_resources().unwrap();
    assert_eq!(used.revision(), snapshot.revision());
    let scene = export_project(&used, &store, &home.path().join("render"), None, || false).unwrap();
    let text = fs::read_to_string(scene).unwrap();
    for name in ["checks", "inner", "other", "blend", "instanced", "fog"] {
        assert!(text.contains(&format!("\"{name}\"")), "{name}: {text}");
    }
    for name in ["idle", "bad-mix", "bad-measured", "bad-scale"] {
        assert!(!text.contains(name), "{name}: {text}");
    }
    SequenceExport::prepare(&used, &store, &home.path().join("sequence"), || false).unwrap();

    // One the scene uses is still reported.
    let blend = snapshot
        .document()
        .resources
        .values()
        .find(|resource| resource.label == "blend")
        .unwrap()
        .id;
    session
        .apply(
            &session.revision(),
            &[Edit::SetParameter {
                target: ParameterTarget::Resource(blend),
                name: "materials".into(),
                value_type: "string".into(),
                value: None,
            }],
        )
        .unwrap();
    let used = session.snapshot().with_used_resources().unwrap();
    let error = export_project(&used, &store, &home.path().join("broken"), None, || false);
    assert!(matches!(error, Err(Error::MissingRequired { missing, .. })
        if missing.len() == 1 && missing[0].id == blend));
}
