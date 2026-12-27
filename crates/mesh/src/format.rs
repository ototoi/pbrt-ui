//! `.mesh`: little endian; a header (`PUIMESH\0`, version `u32`, chunk count
//! `u32`) and chunks (kind `[u8; 4]`, flags `u32`, length `u64`, data).
//! Unknown chunks are skipped by length unless flag bit 0 (required) is set.
use crate::{Mesh, MeshError, MorphTarget, Positions};
use std::io::Write;

pub(crate) const MAGIC: &[u8; 8] = b"PUIMESH\0";
pub(crate) const VERSION: u32 = 3;
pub(crate) const REQUIRED: u32 = 1;
pub(crate) const KNOWN: [[u8; 4]; 11] = [
    *b"VERT", *b"TRIS", *b"QUAD", *b"NORM", *b"TANG", *b"UV00", *b"FIDX", *b"JOIN", *b"WGHT",
    *b"MRPH", *b"COL0",
];

/// Validates `mesh`, then writes it.
pub fn encode(mesh: &Mesh, out: impl Write) -> Result<(), MeshError> {
    mesh.validate()?;
    encode_unchecked(mesh, out)
}

/// `encode` without the consistency check, so tests can build the broken
/// files `decode` must refuse.
#[doc(hidden)]
pub fn encode_unchecked(mesh: &Mesh, mut out: impl Write) -> Result<(), MeshError> {
    let mut chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let count = (mesh.vertex_count() as u32).to_le_bytes();
    match &mesh.positions {
        Positions::F32(p) => chunks.push((
            *b"VERT",
            prefixed(count, p.iter().flatten(), f32::to_le_bytes),
        )),
        Positions::F64(p) => chunks.push((
            *b"VRTD",
            prefixed(count, p.iter().flatten(), f64::to_le_bytes),
        )),
    }
    if !mesh.triangles.is_empty() || mesh.quads.is_empty() {
        chunks.push((
            *b"TRIS",
            flat(mesh.triangles.iter().flatten(), u32::to_le_bytes),
        ));
    }
    if !mesh.quads.is_empty() {
        chunks.push((
            *b"QUAD",
            flat(mesh.quads.iter().flatten(), u32::to_le_bytes),
        ));
    }
    if let Some(n) = &mesh.normals {
        chunks.push((*b"NORM", flat(n.iter().flatten(), f32::to_le_bytes)));
    }
    if let Some(t) = &mesh.tangents {
        chunks.push((*b"TANG", flat(t.iter().flatten(), f32::to_le_bytes)));
    }
    if let Some(uv) = &mesh.uvs {
        chunks.push((*b"UV00", flat(uv.iter().flatten(), f32::to_le_bytes)));
    }
    if let Some(ids) = &mesh.face_indices {
        chunks.push((*b"FIDX", flat(ids.iter(), i32::to_le_bytes)));
    }
    if let Some(joints) = &mesh.joints {
        chunks.push((*b"JOIN", flat(joints.iter().flatten(), u16::to_le_bytes)));
    }
    if let Some(weights) = &mesh.weights {
        chunks.push((*b"WGHT", flat(weights.iter().flatten(), f32::to_le_bytes)));
    }
    if !mesh.morph_targets.is_empty() {
        let mut data = Vec::new();
        data.extend((mesh.morph_targets.len() as u32).to_le_bytes());
        for target in &mesh.morph_targets {
            data.extend((target.name.len() as u32).to_le_bytes());
            data.extend(target.name.as_bytes());
            data.push(u8::from(target.normals.is_some()));
            data.extend(flat(target.positions.iter().flatten(), f32::to_le_bytes));
            if let Some(normals) = &target.normals {
                data.extend(flat(normals.iter().flatten(), f32::to_le_bytes));
            }
        }
        chunks.push((*b"MRPH", data));
    }
    if let Some(colors) = &mesh.colors {
        chunks.push((*b"COL0", flat(colors.iter().flatten(), f32::to_le_bytes)));
    }
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    out.write_all(&(chunks.len() as u32).to_le_bytes())?;
    for (kind, data) in chunks {
        out.write_all(&kind)?;
        // COL0 came after version 3's first readers, which may skip it: nothing
        // draws the colours. Every version-3 reader knows the other chunks.
        let flags = if kind == *b"COL0" { 0 } else { REQUIRED };
        out.write_all(&flags.to_le_bytes())?;
        out.write_all(&(data.len() as u64).to_le_bytes())?;
        out.write_all(&data)?;
    }
    Ok(())
}

fn flat<'a, T: Copy + 'a, const N: usize>(
    values: impl Iterator<Item = &'a T>,
    bytes: fn(T) -> [u8; N],
) -> Vec<u8> {
    values.flat_map(|&v| bytes(v)).collect()
}

fn prefixed<'a, T: Copy + 'a, const N: usize>(
    count: [u8; 4],
    values: impl Iterator<Item = &'a T>,
    bytes: fn(T) -> [u8; N],
) -> Vec<u8> {
    let mut data = count.to_vec();
    data.extend(values.flat_map(|&v| bytes(v)));
    data
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Result<&'a [u8], MeshError> {
        let n = usize::try_from(n).map_err(|_| MeshError::Truncated)?;
        if n > self.bytes.len() {
            return Err(MeshError::Truncated);
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], MeshError> {
        Ok(self.take(N as u64)?.try_into().unwrap())
    }

    fn morph_targets(
        &mut self,
        data: &[u8],
        vertices: usize,
    ) -> Result<Vec<MorphTarget>, MeshError> {
        let mut input = Reader { bytes: data };
        let count = u32::from_le_bytes(input.array()?) as usize;
        // Each target needs at least a name length, a flag and its positions.
        let smallest = 5 + vertices.saturating_mul(12);
        if count.saturating_mul(smallest) > input.bytes.len() {
            return Err(MeshError::Truncated);
        }
        let mut targets = Vec::with_capacity(count);
        for _ in 0..count {
            let name_len = u32::from_le_bytes(input.array()?) as usize;
            let name = std::str::from_utf8(input.take(name_len as u64)?)
                .map_err(|_| MeshError::BadChunkLength(*b"MRPH"))?
                .to_owned();
            let has_normals = input.array::<1>()?[0];
            if has_normals > 1 {
                return Err(MeshError::BadChunkLength(*b"MRPH"));
            }
            let positions = values::<f32, 4, 3>(
                *b"MRPH",
                input.take((vertices * 12) as u64)?,
                f32::from_le_bytes,
            )?;
            let normals = if has_normals == 1 {
                Some(values::<f32, 4, 3>(
                    *b"MRPH",
                    input.take((vertices * 12) as u64)?,
                    f32::from_le_bytes,
                )?)
            } else {
                None
            };
            targets.push(MorphTarget {
                name,
                positions,
                normals,
            });
        }
        if !input.bytes.is_empty() {
            return Err(MeshError::BadChunkLength(*b"MRPH"));
        }
        Ok(targets)
    }
}

/// Splits `data` into `N`-byte values, then groups them `K` at a time.
fn values<T, const N: usize, const K: usize>(
    kind: [u8; 4],
    data: &[u8],
    parse: fn([u8; N]) -> T,
) -> Result<Vec<[T; K]>, MeshError> {
    if !data.len().is_multiple_of(N * K) {
        return Err(MeshError::BadChunkLength(kind));
    }
    Ok(data
        .chunks_exact(N * K)
        .map(|group| std::array::from_fn(|i| parse(group[i * N..][..N].try_into().unwrap())))
        .collect())
}

fn positions<T, const N: usize>(
    kind: [u8; 4],
    data: &[u8],
    parse: fn([u8; N]) -> T,
) -> Result<Vec<[T; 3]>, MeshError> {
    let (count, rest) = data
        .split_first_chunk::<4>()
        .ok_or(MeshError::BadChunkLength(kind))?;
    let points = values::<T, N, 3>(kind, rest, parse)?;
    if points.len() != u32::from_le_bytes(*count) as usize {
        return Err(MeshError::BadChunkLength(kind));
    }
    Ok(points)
}

/// Reads a `.mesh` file and checks it is consistent.
pub fn decode(bytes: &[u8]) -> Result<Mesh, MeshError> {
    let mut reader = Reader { bytes };
    if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
        return Err(MeshError::NotAMesh);
    }
    reader.take(MAGIC.len() as u64)?;
    let version = u32::from_le_bytes(reader.array()?);
    if version != VERSION {
        return Err(MeshError::UnsupportedVersion(version));
    }
    let count = u32::from_le_bytes(reader.array()?);
    let mut seen: Vec<[u8; 4]> = Vec::new();
    let mut mesh = Mesh::default();
    let mut morph_data = None;
    let (mut has_positions, mut has_faces) = (false, false);
    for _ in 0..count {
        let kind: [u8; 4] = reader.array()?;
        let flags = u32::from_le_bytes(reader.array()?);
        let len = u64::from_le_bytes(reader.array()?);
        let data = reader.take(len)?;
        // VERT and VRTD are one slot: a file with both is as broken as one
        // with VERT twice.
        // Only known kinds are tracked, so skipping unknown chunks stays
        // linear.
        let slot = if kind == *b"VRTD" { *b"VERT" } else { kind };
        let known = KNOWN.contains(&slot);
        if known && seen.contains(&slot) {
            return Err(MeshError::DuplicateChunk(kind));
        }
        if known {
            seen.push(slot);
        }
        match &kind {
            b"VERT" => {
                mesh.positions = Positions::F32(positions(kind, data, f32::from_le_bytes)?);
                has_positions = true;
            }
            b"VRTD" => {
                mesh.positions = Positions::F64(positions(kind, data, f64::from_le_bytes)?);
                has_positions = true;
            }
            b"TRIS" => {
                mesh.triangles = values(kind, data, u32::from_le_bytes)?;
                has_faces = true;
            }
            b"QUAD" => {
                mesh.quads = values(kind, data, u32::from_le_bytes)?;
                has_faces = true;
            }
            b"NORM" => mesh.normals = Some(values(kind, data, f32::from_le_bytes)?),
            b"TANG" => mesh.tangents = Some(values(kind, data, f32::from_le_bytes)?),
            b"UV00" => mesh.uvs = Some(values(kind, data, f32::from_le_bytes)?),
            b"FIDX" => {
                let ids: Vec<[i32; 1]> = values(kind, data, i32::from_le_bytes)?;
                mesh.face_indices = Some(ids.into_iter().map(|[id]| id).collect());
            }
            b"JOIN" => mesh.joints = Some(values(kind, data, u16::from_le_bytes)?),
            b"WGHT" => mesh.weights = Some(values(kind, data, f32::from_le_bytes)?),
            b"COL0" => mesh.colors = Some(values(kind, data, f32::from_le_bytes)?),
            b"MRPH" => morph_data = Some(data),
            _ if flags & REQUIRED != 0 => return Err(MeshError::UnknownRequiredChunk(kind)),
            _ => {}
        }
    }
    if !has_positions {
        return Err(MeshError::MissingChunk("VERT/VRTD"));
    }
    if !has_faces {
        return Err(MeshError::MissingChunk("TRIS/QUAD"));
    }
    if let Some(data) = morph_data {
        mesh.morph_targets = reader.morph_targets(data, mesh.vertex_count())?;
    }
    mesh.validate()?;
    Ok(mesh)
}
