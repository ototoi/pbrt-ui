use project::*;
use std::fs;

#[test]
fn new_projects_are_format_four() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("project");
    let document = ProjectDocument::new_empty("Format four");
    ProjectStore::create_folder(&path, document.id, &document.title, Revision::initial()).unwrap();

    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(path.join("project.pbrtui.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "pbrt-ui.project/4");
    assert!(ProjectStore::open(&path).is_ok());
}

#[test]
fn old_projects_are_refused_with_a_reopen_hint() {
    for (format, version) in [
        ("pbrt-ui.project/3", 3),
        ("pbrt-ui.project/2", 2),
        ("pbrt-ui-project", 1),
    ] {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("project");
        let document = ProjectDocument::new_empty("Old format");
        ProjectStore::create_folder(&path, document.id, &document.title, Revision::initial())
            .unwrap();
        let manifest_path = path.join("project.pbrtui.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["format"] = format.into();
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        let error = match ProjectStore::open(&path) {
            Ok(_) => panic!("old format {version} unexpectedly opened"),
            Err(error) => error,
        };
        assert!(matches!(&error, ProjectError::OutdatedFormat(found) if *found == version));
        assert!(
            error
                .to_string()
                .contains("open the original .pbrt file again")
        );
    }
}

#[test]
fn newer_projects_are_still_unsupported() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("project");
    let document = ProjectDocument::new_empty("Newer format");
    ProjectStore::create_folder(&path, document.id, &document.title, Revision::initial()).unwrap();
    let manifest_path = path.join("project.pbrtui.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["format"] = "pbrt-ui.project/5".into();
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    assert!(matches!(
        ProjectStore::open(&path),
        Err(ProjectError::UnsupportedVersion(5))
    ));
}
