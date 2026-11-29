//! `Library/Derived/<asset sha256>.ply`: the PLY pbrt reads for a mesh
//! asset, beside `<asset sha256>.ply.sha256` holding the PLY's own sha256
//! (the preview geometry cache verifies files by it). Regenerable, never
//! copied by Save As; a save prunes the ones no saved asset uses.
use super::ProjectStore;
use crate::{Asset, ProjectDocument, ProjectError, Result};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedPly {
    pub path: PathBuf,
    pub sha256: String,
}

pub(crate) fn derived_root(project: &Path) -> PathBuf {
    project.join("Library/Derived")
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Temp file in the same folder, then rename: a preview and a render making
/// the same PLY at once both publish whole files.
fn publish(directory: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".derived-")
        .tempfile_in(directory)?;
    file.write_all(bytes)?;
    file.persist(directory.join(name))
        .map_err(|error| ProjectError::from(error.error))?;
    Ok(())
}

impl ProjectStore {
    pub fn derived_root(&self) -> PathBuf {
        derived_root(self.directory())
    }

    /// The derived PLY when it and its sidecar are already there, without
    /// resolving or reading the asset.
    pub fn existing_derived_ply(&self, asset: &Asset) -> Option<DerivedPly> {
        if !is_sha256(&asset.sha256) {
            return None;
        }
        let name = format!("{}.ply", asset.sha256);
        let path = self.derived_root().join(&name);
        let sha256 = std::fs::read_to_string(self.derived_root().join(format!("{name}.sha256")))
            .ok()
            .filter(|sha256| is_sha256(sha256))?;
        path.is_file().then_some(DerivedPly { path, sha256 })
    }

    /// `source` holds the asset's current bytes (`ProjectSnapshot::asset_path`,
    /// so an Undo payload works too).
    pub fn derived_ply(&self, asset: &Asset, source: &Path) -> Result<DerivedPly> {
        if asset.media_type != mesh::MEDIA_TYPE {
            return Err(ProjectError::Invalid(format!(
                "{} is not a mesh asset",
                asset.location
            )));
        }
        if !is_sha256(&asset.sha256) {
            return Err(ProjectError::Invalid(format!(
                "{} has no valid sha256",
                asset.location
            )));
        }
        if let Some(derived) = self.existing_derived_ply(asset) {
            return Ok(derived);
        }
        let root = self.derived_root();
        let name = format!("{}.ply", asset.sha256);
        let path = root.join(&name);
        let bytes = std::fs::read(source)?;
        if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
            return Err(ProjectError::Invalid(format!(
                "asset changed outside the application: {}",
                asset.location
            )));
        }
        let mesh =
            mesh::decode(&bytes).map_err(|error| ProjectError::Invalid(error.to_string()))?;
        let mut ply = Vec::new();
        mesh::to_ply(&mesh, &mut ply).map_err(|error| ProjectError::Invalid(error.to_string()))?;
        let sha256 = format!("{:x}", Sha256::digest(&ply));
        std::fs::create_dir_all(&root)?;
        publish(&root, &name, &ply)?;
        publish(&root, &format!("{name}.sha256"), sha256.as_bytes())?;
        Ok(DerivedPly { path, sha256 })
    }
}

/// Removes derived PLYs (and sidecars) no mesh asset of `document` uses.
/// Best effort: a file that cannot be removed waits for the next save.
pub(crate) fn prune(project: &Path, document: &ProjectDocument) {
    let Ok(entries) = std::fs::read_dir(derived_root(project)) else {
        return;
    };
    let used: std::collections::BTreeSet<&str> = document
        .assets
        .values()
        .filter(|asset| asset.media_type == mesh::MEDIA_TYPE)
        .map(|asset| asset.sha256.as_str())
        .collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let stem = name
            .strip_suffix(".ply.sha256")
            .or_else(|| name.strip_suffix(".ply"));
        // Only our own names: a temp file being written is left alone.
        if let Some(stem) = stem
            && is_sha256(stem)
            && !used.contains(stem)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
