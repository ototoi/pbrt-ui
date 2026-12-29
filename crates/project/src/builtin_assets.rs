use crate::{Asset, AssetId};
use std::path::{Path, PathBuf};

pub struct BuiltinAsset {
    pub id: AssetId,
    pub location: &'static str,
    pub label: &'static str,
    pub media_type: &'static str,
    pub sha256: &'static str,
    pub bytes: &'static [u8],
}
pub const BUILTIN_FOLDER: &str = "@builtin";
pub const CUBE_MESH: BuiltinAsset = BuiltinAsset {
    id: AssetId(uuid::uuid!("4bc5c408-ebbf-4cdd-8fbe-2a8dc6d6635f")),
    location: "@builtin/Cube.mesh",
    label: "Cube",
    media_type: mesh::MEDIA_TYPE,
    // Version 3 of the mesh format; the geometry is the original Cube.
    sha256: "ec7985f144b95b11fbfc3575e63b2cd5828c2ae2419ca61e84a987a87d9764bc",
    bytes: include_bytes!("builtin_assets/Cube.mesh"),
};
pub const BUILTIN_ASSETS: &[BuiltinAsset] = &[CUBE_MESH];
pub fn builtin_asset(id: AssetId) -> Option<&'static BuiltinAsset> {
    BUILTIN_ASSETS.iter().find(|asset| asset.id == id)
}
pub fn is_builtin_location(location: &str) -> bool {
    location == BUILTIN_FOLDER || location.starts_with("@builtin/")
}
impl BuiltinAsset {
    pub fn record(&self) -> Asset {
        Asset {
            id: self.id,
            location: self.location.into(),
            media_type: self.media_type.into(),
            sha256: self.sha256.into(),
            size: self.bytes.len() as u64,
            origin: None,
            references: Vec::new(),
        }
    }
    pub fn materialize(&self) -> crate::Result<PathBuf> {
        self.materialize_in(&crate::cache_directory()?.join("builtin"))
    }
    pub(crate) fn materialize_in(&self, root: &Path) -> crate::Result<PathBuf> {
        std::fs::create_dir_all(root)?;
        let path = root.join(format!("{}.mesh", self.sha256));
        // Built-in assets are small: compare the bytes, not only the size.
        let intact = || std::fs::read(&path).is_ok_and(|bytes| bytes == self.bytes);
        if intact() {
            return Ok(path);
        }
        // A unique temporary file per call: concurrent callers never write into
        // a file another one is renaming.
        let mut temp = tempfile::NamedTempFile::new_in(root)?;
        std::io::Write::write_all(&mut temp, self.bytes)?;
        match temp.persist(&path) {
            Ok(_) => Ok(path),
            // Windows refuses to replace a file a reader holds open; the
            // bytes another caller left there are as good.
            Err(_) if intact() => Ok(path),
            Err(error) => Err(error.error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectDocument, ProjectSnapshot, ProjectStore, Revision};
    use sha2::{Digest, Sha256};

    #[test]
    fn the_builtin_cube_bytes_never_change() {
        assert_eq!(
            format!("{:x}", Sha256::digest(CUBE_MESH.bytes)),
            CUBE_MESH.sha256
        );
        assert_eq!(
            CUBE_MESH.sha256,
            "ec7985f144b95b11fbfc3575e63b2cd5828c2ae2419ca61e84a987a87d9764bc"
        );
        let mesh = mesh::decode(CUBE_MESH.bytes).unwrap();
        assert_eq!(
            (mesh.vertex_count(), mesh.triangles.len(), mesh.quads.len()),
            (8, 12, 0)
        );
        assert!(mesh.normals.is_none() && mesh.uvs.is_none());
    }

    #[test]
    fn materialize_rewrites_a_missing_or_truncated_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = CUBE_MESH.materialize_in(temp.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), CUBE_MESH.bytes);
        std::fs::remove_file(&path).unwrap();
        CUBE_MESH.materialize_in(temp.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), CUBE_MESH.bytes);
        std::fs::write(&path, [0]).unwrap();
        CUBE_MESH.materialize_in(temp.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), CUBE_MESH.bytes);
        // Same size, different bytes.
        std::fs::write(&path, vec![0; CUBE_MESH.bytes.len()]).unwrap();
        CUBE_MESH.materialize_in(temp.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), CUBE_MESH.bytes);
    }

    #[test]
    fn builtin_locations_are_recognized() {
        assert!(is_builtin_location("@builtin") && is_builtin_location("@builtin/Cube.mesh"));
        assert!(
            !is_builtin_location("@builtinx/a.mesh") && !is_builtin_location("Meshes/Cube.mesh")
        );
    }

    #[test]
    fn a_snapshot_resolves_a_builtin_asset_to_its_cached_file() {
        let mut document = ProjectDocument::new_empty("test");
        document.assets.insert(CUBE_MESH.id, CUBE_MESH.record());
        let snapshot = ProjectSnapshot {
            document: std::sync::Arc::new(document),
            revision: Revision::initial(),
            scene: None,
            payloads: Vec::new(),
            references: Default::default(),
            evaluated: Default::default(),
        };
        let temp = tempfile::tempdir().unwrap();
        let store = ProjectStore::create_folder(
            &temp.path().join("p"),
            snapshot.document().id,
            "p",
            Revision::initial(),
        )
        .unwrap();
        let path = snapshot
            .folder_asset_path(temp.path(), CUBE_MESH.id)
            .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), CUBE_MESH.bytes);
        assert!(
            snapshot
                .folder_asset_path(temp.path(), AssetId::new())
                .is_err()
        );
        let _ = store;
    }
}
