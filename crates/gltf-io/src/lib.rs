mod axis;
mod meshes;
mod source;

use std::path::Path;

#[derive(Clone, Copy, Debug, Default)]
pub struct ImportOptions {
    pub target: Option<project::CoordinateSystem>,
}

pub struct GltfImport {
    pub prepared: project::PreparedImport,
    pub diagnostics: Vec<project::ImportDiagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum GltfError {
    #[error("glTF parse error: {0}")]
    Parse(String),
    #[error("unsupported required glTF extensions: {0:?}")]
    UnsupportedRequired(Vec<String>),
    #[error("glTF source error: {0}")]
    Source(String),
    #[error(transparent)]
    Project(#[from] project::ProjectError),
    #[error(transparent)]
    Mesh(#[from] mesh::MeshError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("glTF import cancelled")]
    Cancelled,
}

pub fn axis_conversion(target: project::CoordinateSystem) -> [f64; 16] {
    axis::axis_conversion(target)
}

#[doc(hidden)]
pub mod test_meshes {
    pub use crate::meshes::primitive_mesh;
}

pub fn prepare(
    source: &Path,
    _options: &ImportOptions,
    _staging_base: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<GltfImport, GltfError> {
    if cancelled() {
        return Err(GltfError::Cancelled);
    }
    let gltf = gltf::Gltf::open(source).map_err(|e| GltfError::Parse(e.to_string()))?;
    let mut diagnostics = Vec::new();
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let _ = source::load(&gltf.document, gltf.blob, base, &mut diagnostics)?;
    Err(GltfError::Parse("no meshes".into()))
}

#[doc(hidden)]
pub mod test_source {
    pub use crate::source::{Buffers, Images, load};
}
