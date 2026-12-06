//! Counts from a `.mesh` without reading its data: only the chunk headers
//! and the vertex count are read, the rest is skipped by seeking.
use crate::MeshError;
use crate::format::{KNOWN, MAGIC, REQUIRED, VERSION};
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshInfo {
    pub vertices: usize,
    pub triangles: usize,
    pub quads: usize,
    pub normals: bool,
    pub tangents: bool,
    pub uvs: bool,
    pub face_indices: bool,
    pub double_positions: bool,
    pub joints: bool,
    pub weights: bool,
}

fn array<const N: usize>(reader: &mut impl Read) -> Result<[u8; N], MeshError> {
    let mut buf = [0; N];
    reader
        .read_exact(&mut buf)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::UnexpectedEof => MeshError::Truncated,
            _ => MeshError::Io(error),
        })?;
    Ok(buf)
}

/// Header checks match `decode`; data checks (index ranges, attribute
/// counts) are left to `decode`, which reads the data.
pub fn info(mut reader: impl Read + Seek) -> Result<MeshInfo, MeshError> {
    let end = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    if array::<8>(&mut reader).ok().as_ref() != Some(MAGIC) {
        return Err(MeshError::NotAMesh);
    }
    let version = u32::from_le_bytes(array(&mut reader)?);
    // A version-1 file is a version-2 file without the skin chunks.
    if !(1..=VERSION).contains(&version) {
        return Err(MeshError::UnsupportedVersion(version));
    }
    let count = u32::from_le_bytes(array(&mut reader)?);
    let mut info = MeshInfo {
        vertices: 0,
        triangles: 0,
        quads: 0,
        normals: false,
        tangents: false,
        uvs: false,
        face_indices: false,
        double_positions: false,
        joints: false,
        weights: false,
    };
    let mut seen: Vec<[u8; 4]> = Vec::new();
    for _ in 0..count {
        let kind: [u8; 4] = array(&mut reader)?;
        let flags = u32::from_le_bytes(array(&mut reader)?);
        let len = u64::from_le_bytes(array(&mut reader)?);
        let start = reader.stream_position()?;
        if len > end - start {
            return Err(MeshError::Truncated);
        }
        let slot = if kind == *b"VRTD" { *b"VERT" } else { kind };
        if KNOWN.contains(&slot) {
            if seen.contains(&slot) {
                return Err(MeshError::DuplicateChunk(kind));
            }
            seen.push(slot);
        }
        let per = |size: u64| -> Result<usize, MeshError> {
            if len % size != 0 {
                return Err(MeshError::BadChunkLength(kind));
            }
            Ok((len / size) as usize)
        };
        match &kind {
            b"VERT" | b"VRTD" => {
                let double = kind == *b"VRTD";
                if len < 4 || (len - 4) % if double { 24 } else { 12 } != 0 {
                    return Err(MeshError::BadChunkLength(kind));
                }
                info.vertices = u32::from_le_bytes(array(&mut reader)?) as usize;
                info.double_positions = double;
            }
            b"TRIS" => info.triangles = per(12)?,
            b"QUAD" => info.quads = per(16)?,
            b"NORM" => info.normals = true,
            b"TANG" => info.tangents = true,
            b"UV00" => info.uvs = true,
            b"FIDX" => info.face_indices = true,
            b"JOIN" => info.joints = true,
            b"WGHT" => info.weights = true,
            _ if flags & REQUIRED != 0 => return Err(MeshError::UnknownRequiredChunk(kind)),
            _ => {}
        }
        reader.seek(SeekFrom::Start(start + len))?;
    }
    if !seen.contains(b"VERT") {
        return Err(MeshError::MissingChunk("VERT/VRTD"));
    }
    if !seen.contains(b"TRIS") && !seen.contains(b"QUAD") {
        return Err(MeshError::MissingChunk("TRIS/QUAD"));
    }
    Ok(info)
}
