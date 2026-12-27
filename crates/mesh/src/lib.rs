//! The project's mesh asset: one triangle/quad mesh type for every shape
//! that holds its own vertices, stored as `.mesh` and handed to pbrt as a
//! derived PLY. See `docs/pbrt-ui-mesh-asset-implementation_ja.md` in the
//! devkit for the decisions behind the format.

pub mod format;
mod info;
mod ply_read;
mod ply_write;

pub use format::{decode, encode};
pub use info::{MeshInfo, info};
pub use ply_read::{PlyRead, from_ply};
pub use ply_write::to_ply;

pub const MEDIA_TYPE: &str = "application/x-pbrt-ui-mesh";
pub const EXTENSION: &str = "mesh";

/// Vertex positions at the precision the source had: a `double` PLY or a
/// `trianglemesh` (parsed as f64) keeps f64 so a round trip changes nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Positions {
    F32(Vec<[f32; 3]>),
    F64(Vec<[f64; 3]>),
}

impl Default for Positions {
    fn default() -> Self {
        Positions::F32(Vec::new())
    }
}

/// Quads stay quads, in the file's around-the-perimeter order: pbrt-v4
/// draws a PLY quad as a bilinear patch, so splitting it could change the
/// image.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Positions,
    pub triangles: Vec<[u32; 3]>,
    pub quads: Vec<[u32; 4]>,
    pub normals: Option<Vec<[f32; 3]>>,
    /// pbrt's `S`.
    pub tangents: Option<Vec<[f32; 3]>>,
    pub uvs: Option<Vec<[f32; 2]>>,
    /// Linear RGBA (glTF's `COLOR_0`), kept as data: pbrt has no vertex
    /// colours, so the derived PLY and the preview leave them out.
    pub colors: Option<Vec<[f32; 4]>>,
    /// One per face: the triangles, then the quads.
    pub face_indices: Option<Vec<i32>>,
    /// Skin joint indices, four per vertex, into the Skin component's
    /// `joints` array.
    pub joints: Option<Vec<[u16; 4]>>,
    /// Skin blend weights, four per vertex, matching `joints`.
    pub weights: Option<Vec<[f32; 4]>>,
    /// Named glTF morph target deltas.
    pub morph_targets: Vec<MorphTarget>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MorphTarget {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Option<Vec<[f32; 3]>>,
}

impl Mesh {
    pub fn vertex_count(&self) -> usize {
        match &self.positions {
            Positions::F32(p) => p.len(),
            Positions::F64(p) => p.len(),
        }
    }

    pub fn face_count(&self) -> usize {
        self.triangles.len() + self.quads.len()
    }

    /// Every attribute has one value per vertex (or per face) and every
    /// index names a vertex.
    pub fn validate(&self) -> Result<(), MeshError> {
        let vertices = self.vertex_count();
        let per_vertex = [
            ("normals", self.normals.as_ref().map(Vec::len)),
            ("tangents", self.tangents.as_ref().map(Vec::len)),
            ("uvs", self.uvs.as_ref().map(Vec::len)),
            ("colors", self.colors.as_ref().map(Vec::len)),
            ("joints", self.joints.as_ref().map(Vec::len)),
            ("weights", self.weights.as_ref().map(Vec::len)),
        ];
        for (name, len) in per_vertex {
            if let Some(len) = len
                && len != vertices
            {
                return Err(MeshError::Inconsistent(format!(
                    "{len} {name} for {vertices} vertices"
                )));
            }
        }
        for target in &self.morph_targets {
            if target.positions.len() != vertices {
                return Err(MeshError::Inconsistent(format!(
                    "{} morph position deltas for {vertices} vertices",
                    target.positions.len()
                )));
            }
            if target
                .normals
                .as_ref()
                .is_some_and(|normals| normals.len() != vertices)
            {
                return Err(MeshError::Inconsistent(format!(
                    "morph normal delta count does not match {vertices} vertices"
                )));
            }
        }
        if let Some(weights) = &self.weights
            && weights.iter().flatten().any(|weight| !weight.is_finite())
        {
            return Err(MeshError::Inconsistent(
                "skin weights must be finite".into(),
            ));
        }
        if let Some(ids) = &self.face_indices
            && ids.len() != self.face_count()
        {
            return Err(MeshError::Inconsistent(format!(
                "{} face indices for {} faces",
                ids.len(),
                self.face_count()
            )));
        }
        let indices = self
            .triangles
            .iter()
            .flatten()
            .chain(self.quads.iter().flatten());
        if let Some(index) = indices.copied().find(|&i| i as usize >= vertices) {
            return Err(MeshError::Inconsistent(format!(
                "vertex index {index} out of range for {vertices} vertices"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("not a .mesh file")]
    NotAMesh,
    #[error(".mesh format version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("the .mesh file is truncated")]
    Truncated,
    #[error("the .mesh file needs chunk {} that this version does not know", chunk_name(.0))]
    UnknownRequiredChunk([u8; 4]),
    #[error("the .mesh file has chunk {} twice", chunk_name(.0))]
    DuplicateChunk([u8; 4]),
    #[error("the .mesh file has no {0} chunk")]
    MissingChunk(&'static str),
    #[error("the .mesh chunk {} has a length that does not fit its contents", chunk_name(.0))]
    BadChunkLength([u8; 4]),
    #[error("inconsistent mesh: {0}")]
    Inconsistent(String),
    #[error("{path}: {message}")]
    Ply { path: String, message: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn chunk_name(kind: &[u8; 4]) -> String {
    String::from_utf8_lossy(kind).into_owned()
}
