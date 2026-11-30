use crate::source::Buffers;
use project::ImportDiagnostic;

pub fn primitive_mesh(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    warn: &mut Vec<ImportDiagnostic>,
) -> Option<mesh::Mesh> {
    let positions = read_vec3(primitive, buffers, "POSITION")?;
    let count = positions.len();
    if primitive.get(&gltf::Semantic::Colors(0)).is_some() {
        warn.push(warning(
            "gltf_vertex_color_skipped",
            "Vertex colors are not supported.",
        ));
    }
    if primitive.get(&gltf::Semantic::TexCoords(1)).is_some() {
        warn.push(warning(
            "gltf_texcoord_skipped",
            "Texture coordinates after TEXCOORD_0 are not supported.",
        ));
    }
    let triangles = match primitive.mode() {
        gltf::mesh::Mode::Triangles => {
            let indices =
                read_indices(primitive, buffers).unwrap_or_else(|| (0..count as u32).collect());
            if !indices.len().is_multiple_of(3) {
                return invalid(warn);
            }
            let tris = indices
                .chunks_exact(3)
                .map(|x| [x[0], x[1], x[2]])
                .collect::<Vec<_>>();
            if tris.iter().flatten().any(|&i| i as usize >= count) {
                return invalid(warn);
            }
            tris
        }
        gltf::mesh::Mode::TriangleStrip | gltf::mesh::Mode::TriangleFan => {
            let indices =
                read_indices(primitive, buffers).unwrap_or_else(|| (0..count as u32).collect());
            if indices.iter().any(|&i| i as usize >= count) {
                return invalid(warn);
            }
            let mut tris = Vec::new();
            for i in 0..indices.len().saturating_sub(2) {
                let t = if primitive.mode() == gltf::mesh::Mode::TriangleFan {
                    [indices[0], indices[i + 1], indices[i + 2]]
                } else if i % 2 == 0 {
                    [indices[i], indices[i + 1], indices[i + 2]]
                } else {
                    [indices[i + 1], indices[i], indices[i + 2]]
                };
                tris.push(t);
            }
            tris
        }
        _ => {
            warn.push(warning(
                "gltf_primitive_mode_skipped",
                "Only triangle primitives are supported.",
            ));
            return None;
        }
    };
    let normals = read_vec3(primitive, buffers, "NORMAL");
    let uvs = read_vec2(primitive, buffers, "TEXCOORD_0");
    if normals.as_ref().is_some_and(|n| n.len() != count)
        || uvs.as_ref().is_some_and(|n| n.len() != count)
    {
        return invalid(warn);
    }
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(positions),
        triangles,
        quads: Vec::new(),
        normals,
        tangents: None,
        uvs,
        face_indices: None,
    };
    if mesh.validate().is_err() {
        return invalid(warn);
    }
    Some(mesh)
}

fn read_vec3(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    name: &str,
) -> Option<Vec<[f32; 3]>> {
    let accessor = primitive
        .get(&gltf::Semantic::Positions)
        .filter(|_| name == "POSITION")
        .or_else(|| {
            (name == "NORMAL")
                .then(|| primitive.get(&gltf::Semantic::Normals))
                .flatten()
        })?;
    let values = read_accessor(buffers, &accessor)?;
    (accessor.dimensions() == gltf::accessor::Dimensions::Vec3)
        .then(|| values.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect())
}

fn read_indices(primitive: &gltf::Primitive<'_>, buffers: &Buffers) -> Option<Vec<u32>> {
    let accessor = primitive.indices()?;
    Some(
        read_accessor(buffers, &accessor)?
            .into_iter()
            .map(|v| v as u32)
            .collect(),
    )
}

fn read_vec2(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    name: &str,
) -> Option<Vec<[f32; 2]>> {
    let set = name.strip_prefix("TEXCOORD_")?.parse::<u32>().ok()?;
    let accessor = primitive.get(&gltf::Semantic::TexCoords(set))?;
    let values = read_accessor(buffers, &accessor)?;
    (accessor.dimensions() == gltf::accessor::Dimensions::Vec2)
        .then(|| values.chunks_exact(2).map(|v| [v[0], v[1]]).collect())
}

fn read_accessor(buffers: &Buffers, accessor: &gltf::Accessor<'_>) -> Option<Vec<f32>> {
    let view = accessor.view();
    let data = if let Some(view) = view.as_ref() {
        buffers.0.get(&view.buffer().index())?
    } else {
        return None;
    };
    let component_size: usize = match accessor.data_type() {
        gltf::accessor::DataType::I8 | gltf::accessor::DataType::U8 => 1,
        gltf::accessor::DataType::I16 | gltf::accessor::DataType::U16 => 2,
        gltf::accessor::DataType::U32 | gltf::accessor::DataType::F32 => 4,
    };
    let count = accessor.count();
    let dimensions = match accessor.dimensions() {
        gltf::accessor::Dimensions::Scalar => 1,
        gltf::accessor::Dimensions::Vec2 => 2,
        gltf::accessor::Dimensions::Vec3 => 3,
        gltf::accessor::Dimensions::Vec4 => 4,
        _ => return None,
    };
    let element_size = component_size.checked_mul(dimensions)?;
    let stride = view
        .as_ref()
        .and_then(|view| view.stride())
        .unwrap_or(element_size);
    let start = view
        .as_ref()
        .map(|view| view.offset())
        .unwrap_or(0)
        .checked_add(accessor.offset())?;
    let mut output = Vec::with_capacity(count.checked_mul(dimensions)?);
    for i in 0..count {
        for c in 0..dimensions {
            let offset = start
                .checked_add(i.checked_mul(stride)?)?
                .checked_add(c.checked_mul(component_size)?)?;
            let bytes = data.get(offset..offset.checked_add(component_size)?)?;
            let value = match accessor.data_type() {
                gltf::accessor::DataType::I8 => (bytes[0] as i8) as f32,
                gltf::accessor::DataType::U8 => bytes[0] as f32,
                gltf::accessor::DataType::I16 => i16::from_le_bytes(bytes.try_into().ok()?) as f32,
                gltf::accessor::DataType::U16 => u16::from_le_bytes(bytes.try_into().ok()?) as f32,
                gltf::accessor::DataType::U32 => u32::from_le_bytes(bytes.try_into().ok()?) as f32,
                gltf::accessor::DataType::F32 => f32::from_le_bytes(bytes.try_into().ok()?),
            };
            output.push(if accessor.normalized() {
                normalize(value, accessor.data_type())
            } else {
                value
            });
        }
    }
    Some(output)
}

fn normalize(value: f32, data_type: gltf::accessor::DataType) -> f32 {
    use gltf::accessor::DataType::*;
    match data_type {
        I8 => (value / i8::MAX as f32).max(-1.),
        U8 => value / u8::MAX as f32,
        I16 => (value / i16::MAX as f32).max(-1.),
        U16 => value / u16::MAX as f32,
        U32 => value / u32::MAX as f32,
        F32 => value,
    }
}

fn invalid(warn: &mut Vec<ImportDiagnostic>) -> Option<mesh::Mesh> {
    warn.push(warning(
        "gltf_primitive_invalid",
        "Primitive attributes or indices are invalid.",
    ));
    None
}
fn warning(code: &str, message: &str) -> ImportDiagnostic {
    ImportDiagnostic::warning(code, message, None)
}
