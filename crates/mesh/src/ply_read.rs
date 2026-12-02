//! PLY → `Mesh`, keeping what pbrt keeps: quads as quads, positions at the
//! file's precision, normals, UVs and `face_indices`. Follows the property
//! names pbrt-v4 (`util/mesh.cpp`) and pbrt-r4 (`tri_quad_mesh.rs`) read.
use crate::{Mesh, MeshError, Positions};
use std::io::Read;

pub struct PlyRead {
    pub mesh: Mesh,
    /// Faces with fewer than 3 or more than 4 vertices, which pbrt ignores.
    pub skipped_faces: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    I64,
    U64,
}

impl Scalar {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "char" | "int8" => Scalar::I8,
            "uchar" | "uint8" => Scalar::U8,
            "short" | "int16" => Scalar::I16,
            "ushort" | "uint16" => Scalar::U16,
            "int" | "int32" => Scalar::I32,
            "uint" | "uint32" => Scalar::U32,
            "float" | "float32" => Scalar::F32,
            "double" | "float64" => Scalar::F64,
            "int64" => Scalar::I64,
            "uint64" => Scalar::U64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Scalar::I8 | Scalar::U8 => 1,
            Scalar::I16 | Scalar::U16 => 2,
            Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::F64 | Scalar::I64 | Scalar::U64 => 8,
        }
    }
}

enum Property {
    Scalar(Scalar, String),
    List(Scalar, Scalar, String),
}

struct Element {
    name: String,
    count: usize,
    properties: Vec<Property>,
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Ascii,
    Little,
    Big,
}

/// Reads values from the body, as text or binary.
enum Body<'a> {
    Ascii(std::str::SplitAsciiWhitespace<'a>),
    Binary { bytes: &'a [u8], little: bool },
}

impl Body<'_> {
    fn next(&mut self, ty: Scalar) -> Result<f64, String> {
        match self {
            Body::Ascii(tokens) => tokens
                .next()
                .ok_or("truncated PLY data")?
                .parse::<f64>()
                .map_err(|e| e.to_string()),
            Body::Binary { bytes, little } => {
                let n = ty.size();
                if bytes.len() < n {
                    return Err("truncated PLY data".into());
                }
                let (head, rest) = bytes.split_at(n);
                *bytes = rest;
                let mut b = [0u8; 8];
                b[..n].copy_from_slice(head);
                if !*little {
                    b[..n].reverse();
                }
                Ok(match ty {
                    Scalar::I8 => b[0] as i8 as f64,
                    Scalar::U8 => b[0] as f64,
                    Scalar::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
                    Scalar::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
                    Scalar::I32 => i32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
                    Scalar::U32 => u32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
                    Scalar::F32 => f32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
                    Scalar::F64 => f64::from_le_bytes(b),
                    Scalar::I64 => i64::from_le_bytes(b) as f64,
                    Scalar::U64 => u64::from_le_bytes(b) as f64,
                })
            }
        }
    }
}

/// pbrt's PLY readers take these UV spellings, first match wins.
const UV_NAMES: [(&str, &str); 4] = [
    ("u", "v"),
    ("s", "t"),
    ("texture_u", "texture_v"),
    ("texture_s", "texture_t"),
];

/// Reads a PLY file (`.ply`, or gzip-compressed `.ply.gz`). `path` is only
/// used in error messages.
pub fn from_ply(path: &str, bytes: &[u8]) -> Result<PlyRead, MeshError> {
    let error = |message: String| MeshError::Ply {
        path: path.into(),
        message,
    };
    let inflated;
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(bytes)
            .read_to_end(&mut out)
            .map_err(|e| error(e.to_string()))?;
        inflated = out;
        &inflated[..]
    } else {
        bytes
    };
    read(bytes).map_err(error)
}

fn header(bytes: &[u8]) -> Result<(Format, Vec<Element>, usize), String> {
    // The header ends at a line that is exactly `end_header` (LF or CRLF);
    // a comment may contain the word.
    let mut end = None;
    let mut start = 0;
    while let Some(len) = bytes[start..].iter().position(|&b| b == b'\n') {
        let line = &bytes[start..start + len];
        start += len + 1;
        if line.strip_suffix(b"\r").unwrap_or(line) == b"end_header" {
            end = Some(start);
            break;
        }
    }
    let end = end.ok_or("missing end_header")?;
    let text = std::str::from_utf8(&bytes[..end]).map_err(|e| e.to_string())?;
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("ply") {
        return Err("not a PLY file".into());
    }
    let mut format = None;
    let mut elements: Vec<Element> = Vec::new();
    let scalar = |name: &str| Scalar::parse(name).ok_or(format!("unsupported PLY type {name}"));
    for line in lines {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["format", f, _] => {
                format = Some(match *f {
                    "ascii" => Format::Ascii,
                    "binary_little_endian" => Format::Little,
                    "binary_big_endian" => Format::Big,
                    other => return Err(format!("unsupported PLY format {other}")),
                })
            }
            ["element", name, count] => elements.push(Element {
                name: (*name).into(),
                count: count.parse().map_err(|_| "invalid element count")?,
                properties: Vec::new(),
            }),
            ["property", "list", count, item, name] => elements
                .last_mut()
                .ok_or("property before any element")?
                .properties
                .push(Property::List(
                    scalar(count)?,
                    scalar(item)?,
                    (*name).into(),
                )),
            ["property", ty, name] => elements
                .last_mut()
                .ok_or("property before any element")?
                .properties
                .push(Property::Scalar(scalar(ty)?, (*name).into())),
            _ => {}
        }
    }
    Ok((format.ok_or("missing PLY format")?, elements, end))
}

fn read(bytes: &[u8]) -> Result<PlyRead, String> {
    let (format, elements, end) = header(bytes)?;
    let mut body = match format {
        Format::Ascii => Body::Ascii(
            std::str::from_utf8(&bytes[end..])
                .map_err(|e| e.to_string())?
                .split_ascii_whitespace(),
        ),
        _ => Body::Binary {
            bytes: &bytes[end..],
            little: format == Format::Little,
        },
    };
    let vertex = elements.iter().find(|e| e.name == "vertex");
    let declared = |name: &str| {
        vertex.is_some_and(|e| {
            e.properties
                .iter()
                .any(|p| matches!(p, Property::Scalar(_, n) if n == name))
        })
    };
    if !["x", "y", "z"].iter().all(|n| declared(n)) {
        return Err("vertex properties must contain x, y, z".into());
    }
    let doubles = vertex.is_some_and(|e| {
        e.properties.iter().any(|p| {
            matches!(p, Property::Scalar(Scalar::F64, n) if ["x", "y", "z"].contains(&n.as_str()))
        })
    });
    let normals = ["nx", "ny", "nz"].iter().all(|n| declared(n));
    let uv = UV_NAMES.iter().find(|(u, v)| declared(u) && declared(v));

    let mut points: Vec<[f64; 3]> = Vec::new();
    let mut normal_values: Vec<[f32; 3]> = Vec::new();
    let mut uv_values: Vec<[f32; 2]> = Vec::new();
    let mut mesh = Mesh::default();
    let mut ids: Vec<i32> = Vec::new();
    let mut quad_ids: Vec<i32> = Vec::new();
    let mut has_ids = false;
    let mut skipped_faces = 0;
    // Header counts are untrusted: nothing is reserved from them, and an
    // element whose instances read no data would loop `count` times.
    if let Some(empty) = elements
        .iter()
        .find(|e| e.count > 0 && e.properties.is_empty())
    {
        return Err(format!("element {} has no properties", empty.name));
    }
    for element in &elements {
        match element.name.as_str() {
            "vertex" => {
                for _ in 0..element.count {
                    let (mut p, mut n, mut t) = ([0.; 3], [0f32; 3], [0f32; 2]);
                    for property in &element.properties {
                        match property {
                            Property::Scalar(ty, name) => {
                                let value = body.next(*ty)?;
                                match name.as_str() {
                                    "x" => p[0] = value,
                                    "y" => p[1] = value,
                                    "z" => p[2] = value,
                                    "nx" => n[0] = value as f32,
                                    "ny" => n[1] = value as f32,
                                    "nz" => n[2] = value as f32,
                                    name if uv.is_some_and(|(u, _)| *u == name) => {
                                        t[0] = value as f32
                                    }
                                    name if uv.is_some_and(|(_, v)| *v == name) => {
                                        t[1] = value as f32
                                    }
                                    _ => {}
                                }
                            }
                            Property::List(count, item, _) => skip_list(&mut body, *count, *item)?,
                        }
                    }
                    points.push(p);
                    normal_values.push(n);
                    uv_values.push(t);
                }
            }
            "face" => {
                has_ids = element
                    .properties
                    .iter()
                    .any(|p| matches!(p, Property::Scalar(_, n) if n == "face_indices"));
                for _ in 0..element.count {
                    let (mut face, mut id) = (Vec::new(), 0);
                    for property in &element.properties {
                        match property {
                            Property::List(count, item, name)
                                if name == "vertex_indices" || name == "vertex_index" =>
                            {
                                let n = list_len(&mut body, *count)?;
                                face.clear();
                                for _ in 0..n {
                                    face.push(index(body.next(*item)?)?);
                                }
                            }
                            Property::List(count, item, _) => skip_list(&mut body, *count, *item)?,
                            Property::Scalar(ty, name) => {
                                let value = body.next(*ty)?;
                                if name == "face_indices" {
                                    id = value as i32;
                                }
                            }
                        }
                    }
                    match face.as_slice() {
                        [a, b, c] => {
                            mesh.triangles.push([*a, *b, *c]);
                            ids.push(id);
                        }
                        [a, b, c, d] => {
                            mesh.quads.push([*a, *b, *c, *d]);
                            quad_ids.push(id);
                        }
                        _ => skipped_faces += 1,
                    }
                }
            }
            _ => {
                for _ in 0..element.count {
                    for property in &element.properties {
                        match property {
                            Property::Scalar(ty, _) => {
                                body.next(*ty)?;
                            }
                            Property::List(count, item, _) => skip_list(&mut body, *count, *item)?,
                        }
                    }
                }
            }
        }
    }
    mesh.positions = if doubles {
        Positions::F64(points)
    } else {
        Positions::F32(points.into_iter().map(|p| p.map(|v| v as f32)).collect())
    };
    mesh.normals = normals.then_some(normal_values);
    mesh.uvs = uv.is_some().then_some(uv_values);
    if has_ids {
        ids.extend(quad_ids);
        mesh.face_indices = Some(ids);
    }
    mesh.validate().map_err(|e| e.to_string())?;
    Ok(PlyRead {
        mesh,
        skipped_faces,
    })
}

fn list_len(body: &mut Body, count: Scalar) -> Result<usize, String> {
    let n = body.next(count)?;
    if n < 0. || n.fract() != 0. {
        return Err(format!("invalid PLY list length {n}"));
    }
    Ok(n as usize)
}

fn skip_list(body: &mut Body, count: Scalar, item: Scalar) -> Result<(), String> {
    for _ in 0..list_len(body, count)? {
        body.next(item)?;
    }
    Ok(())
}

fn index(value: f64) -> Result<u32, String> {
    if value < 0. || value > u32::MAX as f64 || value.fract() != 0. {
        return Err(format!("invalid vertex index {value}"));
    }
    Ok(value as u32)
}
