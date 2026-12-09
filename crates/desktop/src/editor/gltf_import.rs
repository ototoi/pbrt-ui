//! Source validation shared by the file picker and external file drops.
use std::path::{Path, PathBuf};

pub(super) fn is_gltf_import_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "gltf" | "glb" | "vrm" | "vrma"
            )
        })
}

pub(super) fn is_vrma_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vrma"))
}

pub(super) fn dropped_source(paths: &[PathBuf]) -> Result<&Path, &'static str> {
    let [path] = paths else {
        return Err("Drop one .gltf, .glb, .vrm or .vrma file at a time");
    };
    if !is_gltf_import_path(path) || path.is_dir() {
        return Err("Choose a .gltf, .glb, .vrm or .vrma file");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_accept_gltf_and_glb_case_insensitively() {
        for name in ["model.gltf", "model.GLB", "avatar.VRM", "walk.vrma"] {
            let paths = [PathBuf::from(name)];
            assert_eq!(dropped_source(&paths), Ok(Path::new(name)));
        }
    }

    #[test]
    fn drops_reject_unsupported_files_and_multiple_sources() {
        assert!(dropped_source(&[PathBuf::from("model.bin")]).is_err());
        assert!(dropped_source(&[]).is_err());
        assert!(dropped_source(&["one.glb".into(), "two.gltf".into()]).is_err());
    }

    #[test]
    fn drops_reject_a_directory_with_a_model_extension() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder.glb");
        std::fs::create_dir(&folder).unwrap();
        assert!(dropped_source(&[folder]).is_err());
    }
}
