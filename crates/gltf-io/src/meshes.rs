use crate::axis::BasisChange;
use crate::source::Buffers;
use project::ImportDiagnostic;

type SkinAttributes = (Option<Vec<[u16; 4]>>, Option<Vec<[f32; 4]>>);

pub fn primitive_mesh(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    warn: &mut Vec<ImportDiagnostic>,
) -> Option<mesh::Mesh> {
    primitive_mesh_with_basis(primitive, buffers, warn, &BasisChange::identity())
}

/// `primitive_mesh` with the import's change of basis baked into the
/// vertices: positions and normals by `C`, triangle winding reversed when
/// `C` is a reflection.
pub(crate) fn primitive_mesh_with_basis(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    warn: &mut Vec<ImportDiagnostic>,
    basis: &BasisChange,
) -> Option<mesh::Mesh> {
    primitive_mesh_with_basis_and_names(primitive, buffers, warn, basis, &[])
}

pub(crate) fn primitive_mesh_with_basis_and_names(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    warn: &mut Vec<ImportDiagnostic>,
    basis: &BasisChange,
    target_names: &[String],
) -> Option<mesh::Mesh> {
    let Some(positions) = read_vec3(primitive, buffers, "POSITION") else {
        return invalid(warn);
    };
    let count = positions.len();
    let positions = positions
        .into_iter()
        .map(|p| {
            let p = basis.point([p[0] as f64, p[1] as f64, p[2] as f64]);
            [p[0] as f32, p[1] as f32, p[2] as f32]
        })
        .collect::<Vec<_>>();
    // An index accessor that is present but unreadable must not become 0..n.
    let indices = match primitive.indices() {
        Some(_) => match read_indices(primitive, buffers) {
            Some(indices) => indices,
            None => return invalid(warn),
        },
        None => (0..count as u32).collect(),
    };
    if primitive.get(&gltf::Semantic::Colors(0)).is_some() {
        warn.push(warning(
            "gltf_vertex_color_unused",
            "Vertex colors are kept with the mesh but not drawn or rendered.",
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
    let normals = read_vec3(primitive, buffers, "NORMAL").map(|normals| {
        normals
            .into_iter()
            .map(|n| {
                let n = basis.vector([n[0] as f64, n[1] as f64, n[2] as f64]);
                [n[0] as f32, n[1] as f32, n[2] as f32]
            })
            .collect::<Vec<_>>()
    });
    let uvs = read_vec2(primitive, buffers, "TEXCOORD_0").map(|uvs| {
        uvs.into_iter()
            .map(|[u, v]| [u, 1.0 - v])
            .collect::<Vec<[f32; 2]>>()
    });
    if normals.is_none() && primitive.get(&gltf::Semantic::Normals).is_some()
        || uvs.is_none() && primitive.get(&gltf::Semantic::TexCoords(0)).is_some()
    {
        return invalid(warn);
    }
    if normals.as_ref().is_some_and(|n| n.len() != count)
        || uvs.as_ref().is_some_and(|n| n.len() != count)
    {
        return invalid(warn);
    }
    // Unreadable colors are dropped: nothing draws them.
    let colors = primitive
        .get(&gltf::Semantic::Colors(0))
        .and_then(|accessor| {
            let values = read_accessor(buffers, &accessor)?;
            match accessor.dimensions() {
                gltf::accessor::Dimensions::Vec3 => Some(
                    values
                        .chunks_exact(3)
                        .map(|c| [c[0], c[1], c[2], 1.])
                        .collect(),
                ),
                gltf::accessor::Dimensions::Vec4 => Some(
                    values
                        .chunks_exact(4)
                        .map(|c| [c[0], c[1], c[2], c[3]])
                        .collect(),
                ),
                _ => None,
            }
        })
        .filter(|colors: &Vec<[f32; 4]>| colors.len() == count);
    let (joints, weights) = read_skin_attributes(primitive, buffers, count, warn);
    let mut morph_targets = Vec::new();
    for (index, target) in primitive.morph_targets().enumerate() {
        let read_delta = |accessor: Option<gltf::Accessor<'_>>| -> Option<Vec<[f32; 3]>> {
            let accessor = accessor?;
            let values = read_vec3_accessor(buffers, &accessor)?;
            Some(
                values
                    .into_iter()
                    .map(|v| {
                        let point = basis.vector([v[0] as f64, v[1] as f64, v[2] as f64]);
                        [point[0] as f32, point[1] as f32, point[2] as f32]
                    })
                    .collect(),
            )
        };
        let positions = match target.positions() {
            Some(accessor) => read_delta(Some(accessor))?,
            None => vec![[0.0; 3]; count],
        };
        let normals = match target.normals() {
            Some(accessor) => Some(read_delta(Some(accessor))?),
            None => None,
        };
        if positions.len() != count || normals.as_ref().is_some_and(|values| values.len() != count)
        {
            return invalid(warn);
        }
        morph_targets.push(mesh::MorphTarget {
            name: target_names
                .get(index)
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Target_{index}")),
            positions,
            normals,
        });
    }
    let triangles = if basis.flips_winding() {
        triangles
            .into_iter()
            .map(|[a, b, c]| [a, c, b])
            .collect::<Vec<_>>()
    } else {
        triangles
    };
    let mesh = mesh::Mesh {
        positions: mesh::Positions::F32(positions),
        triangles,
        quads: Vec::new(),
        normals,
        tangents: None,
        uvs,
        colors,
        face_indices: None,
        joints,
        weights,
        morph_targets,
    };
    if mesh.validate().is_err() {
        return invalid(warn);
    }
    Some(mesh)
}

fn read_vec3_accessor(buffers: &Buffers, accessor: &gltf::Accessor<'_>) -> Option<Vec<[f32; 3]>> {
    if accessor.dimensions() != gltf::accessor::Dimensions::Vec3
        || accessor.data_type() != gltf::accessor::DataType::F32
    {
        return None;
    }
    gltf::accessor::Iter::<[f32; 3]>::new(accessor.clone(), |buffer| {
        buffers.0.get(&buffer.index()).map(Vec::as_slice)
    })
    .map(Iterator::collect)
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

/// Reads every JOINTS_n / WEIGHTS_n set. More than four influences are
/// reduced to the four largest weights and renormalized.
fn read_skin_attributes(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    count: usize,
    warn: &mut Vec<ImportDiagnostic>,
) -> SkinAttributes {
    let mut sets = Vec::new();
    for set in 0.. {
        let joints = primitive.get(&gltf::Semantic::Joints(set));
        let weights = primitive.get(&gltf::Semantic::Weights(set));
        if joints.is_none() && weights.is_none() {
            break;
        }
        if joints.is_none() || weights.is_none() {
            warn.push(warning(
                "gltf_skin_invalid",
                "JOINTS_n and WEIGHTS_n must appear together; skin attributes were skipped.",
            ));
            return (None, None);
        }
        let (Some(joints), Some(weights)) = (
            read_joint_set(primitive, buffers, set),
            read_weight_set(primitive, buffers, set),
        ) else {
            warn.push(warning(
                "gltf_skin_invalid",
                "Skin joint or weight accessors are invalid; skin attributes were skipped.",
            ));
            return (None, None);
        };
        if joints.len() != count || weights.len() != count {
            warn.push(warning(
                "gltf_skin_invalid",
                "Skin joint or weight count does not match the vertex count; skin attributes were skipped.",
            ));
            return (None, None);
        }
        sets.push((joints, weights));
    }
    if sets.is_empty() {
        return (None, None);
    }
    if sets.len() > 1 {
        warn.push(warning(
            "gltf_skin_influences_truncated",
            "More than 4 joint influences per vertex; kept the 4 largest weights and renormalized.",
        ));
    }
    let mut joints = vec![[0u16; 4]; count];
    let mut weights = vec![[0f32; 4]; count];
    for vertex in 0..count {
        let mut influences = Vec::with_capacity(sets.len() * 4);
        for (set_joints, set_weights) in &sets {
            for i in 0..4 {
                influences.push((set_joints[vertex][i], set_weights[vertex][i]));
            }
        }
        if sets.len() > 1 {
            // Stable, so equal weights keep their original order.
            influences.sort_by(|a, b| b.1.total_cmp(&a.1));
            influences.truncate(4);
            let sum = influences.iter().map(|(_, weight)| *weight).sum::<f32>();
            if sum > 0. && sum.is_finite() {
                for (_, weight) in &mut influences {
                    *weight /= sum;
                }
            }
        }
        for (slot, (joint, weight)) in influences.into_iter().enumerate() {
            joints[vertex][slot] = joint;
            weights[vertex][slot] = weight;
        }
    }
    (Some(joints), Some(weights))
}

fn read_joint_set(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    set: u32,
) -> Option<Vec<[u16; 4]>> {
    let accessor = primitive.get(&gltf::Semantic::Joints(set))?;
    if accessor.dimensions() != gltf::accessor::Dimensions::Vec4 {
        return None;
    }
    let values = read_components(buffers, &accessor, |bytes| match accessor.data_type() {
        gltf::accessor::DataType::U8 => Some(bytes[0] as u16),
        gltf::accessor::DataType::U16 => Some(u16::from_le_bytes(bytes.try_into().ok()?)),
        _ => None,
    })?;
    Some(
        values
            .chunks_exact(4)
            .map(|v| [v[0], v[1], v[2], v[3]])
            .collect(),
    )
}

fn read_weight_set(
    primitive: &gltf::Primitive<'_>,
    buffers: &Buffers,
    set: u32,
) -> Option<Vec<[f32; 4]>> {
    let accessor = primitive.get(&gltf::Semantic::Weights(set))?;
    if accessor.dimensions() != gltf::accessor::Dimensions::Vec4 {
        return None;
    }
    let data_type = accessor.data_type();
    let normalized = accessor.normalized();
    let values = read_components(buffers, &accessor, |bytes| {
        let value = match data_type {
            gltf::accessor::DataType::U8 => bytes[0] as f32,
            gltf::accessor::DataType::U16 => u16::from_le_bytes(bytes.try_into().ok()?) as f32,
            gltf::accessor::DataType::F32 => f32::from_le_bytes(bytes.try_into().ok()?),
            _ => return None,
        };
        Some(if normalized {
            normalize(value, data_type)
        } else {
            value
        })
    })?;
    Some(
        values
            .chunks_exact(4)
            .map(|v| [v[0], v[1], v[2], v[3]])
            .collect(),
    )
}

fn read_indices(primitive: &gltf::Primitive<'_>, buffers: &Buffers) -> Option<Vec<u32>> {
    let accessor = primitive.indices()?;
    if accessor.dimensions() != gltf::accessor::Dimensions::Scalar {
        return None;
    }
    read_components(buffers, &accessor, |bytes| match accessor.data_type() {
        gltf::accessor::DataType::U8 => Some(bytes[0] as u32),
        gltf::accessor::DataType::U16 => Some(u16::from_le_bytes(bytes.try_into().ok()?) as u32),
        gltf::accessor::DataType::U32 => Some(u32::from_le_bytes(bytes.try_into().ok()?)),
        _ => None,
    })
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
    read_components(buffers, accessor, |bytes| {
        let value = match accessor.data_type() {
            gltf::accessor::DataType::I8 => (bytes[0] as i8) as f32,
            gltf::accessor::DataType::U8 => bytes[0] as f32,
            gltf::accessor::DataType::I16 => i16::from_le_bytes(bytes.try_into().ok()?) as f32,
            gltf::accessor::DataType::U16 => u16::from_le_bytes(bytes.try_into().ok()?) as f32,
            gltf::accessor::DataType::U32 => u32::from_le_bytes(bytes.try_into().ok()?) as f32,
            gltf::accessor::DataType::F32 => f32::from_le_bytes(bytes.try_into().ok()?),
        };
        Some(if accessor.normalized() {
            normalize(value, accessor.data_type())
        } else {
            value
        })
    })
}

/// Every component of `accessor`, decoded by `decode` from its little-endian
/// bytes. `None` when any byte is out of range or the accessor is sparse.
pub(crate) fn read_components<T>(
    buffers: &Buffers,
    accessor: &gltf::Accessor<'_>,
    decode: impl Fn(&[u8]) -> Option<T>,
) -> Option<Vec<T>> {
    // shortcut: sparse accessors (mostly morph targets) are refused, not applied.
    if accessor.sparse().is_some() {
        return None;
    }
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
        gltf::accessor::Dimensions::Mat4 => 16,
        _ => return None,
    };
    let element_size = component_size.checked_mul(dimensions)?;
    let stride = view
        .as_ref()
        .and_then(|view| view.stride())
        .unwrap_or(element_size);
    let view = view.as_ref()?;
    let view_end = view.offset().checked_add(view.length())?;
    if view_end > data.len() {
        return None;
    }
    let start = view.offset().checked_add(accessor.offset())?;
    // The whole strided range must lie in the view before anything is
    // allocated for the declared count.
    if count > 0 {
        let end = start
            .checked_add((count - 1).checked_mul(stride)?)?
            .checked_add(element_size)?;
        if end > view_end {
            return None;
        }
    }
    let mut output = Vec::with_capacity(count.checked_mul(dimensions)?);
    for i in 0..count {
        for c in 0..dimensions {
            let offset = start
                .checked_add(i.checked_mul(stride)?)?
                .checked_add(c.checked_mul(component_size)?)?;
            let bytes = data.get(offset..offset.checked_add(component_size)?)?;
            output.push(decode(bytes)?);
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

#[cfg(test)]
mod tests {
    use super::*;

    const TRIANGLE: [f32; 9] = [0., 0., 0., 1., 0., 0., 0., 1., 0.];

    /// One primitive whose POSITION is accessor 0 over view 0 (the triangle);
    /// `accessors` and `views` are appended after it as JSON objects.
    fn document(
        attributes: &str,
        indices: Option<usize>,
        accessors: &[&str],
        views: &[&str],
        bytes: Vec<u8>,
    ) -> (gltf::Document, Buffers) {
        let mut all_views = vec![r#"{"buffer":0,"byteLength":36}"#.to_owned()];
        all_views.extend(views.iter().map(|v| (*v).to_owned()));
        let mut all_accessors = vec![
            r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}"#
                .to_owned(),
        ];
        all_accessors.extend(accessors.iter().map(|a| (*a).to_owned()));
        let indices = indices
            .map(|i| format!(r#","indices":{i}"#))
            .unwrap_or_default();
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{}}}],"bufferViews":[{}],"accessors":[{}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0{attributes}}}{indices}}}]}}]}}"#,
            bytes.len(),
            all_views.join(","),
            all_accessors.join(",")
        );
        let gltf = gltf::Gltf::from_slice_without_validation(json.as_bytes()).unwrap();
        (gltf.document, Buffers([(0, bytes)].into_iter().collect()))
    }

    fn triangle_bytes() -> Vec<u8> {
        TRIANGLE.into_iter().flat_map(f32::to_le_bytes).collect()
    }

    fn mesh_of(document: &gltf::Document, buffers: &Buffers) -> (Option<mesh::Mesh>, Vec<String>) {
        let mut warn = Vec::new();
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let mesh = primitive_mesh(&primitive, buffers, &mut warn);
        (mesh, warn.into_iter().map(|w| w.code).collect())
    }

    #[test]
    fn u32_indices_above_f32_precision_stay_exact() {
        let mut bytes = triangle_bytes();
        bytes.extend(16_777_217u32.to_le_bytes());
        let (document, buffers) = document(
            "",
            Some(1),
            &[r#"{"bufferView":1,"componentType":5125,"count":1,"type":"SCALAR"}"#],
            &[r#"{"buffer":0,"byteOffset":36,"byteLength":4}"#],
            bytes,
        );
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        assert_eq!(read_indices(&primitive, &buffers), Some(vec![16_777_217]));
    }

    #[test]
    fn unreadable_normals_drop_the_primitive_with_a_warning() {
        let (document, buffers) = document(
            r#","NORMAL":1"#,
            None,
            &[r#"{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}"#],
            &[r#"{"buffer":0,"byteOffset":36,"byteLength":36}"#],
            triangle_bytes(),
        );
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }

    #[test]
    fn unreadable_indices_drop_the_primitive_instead_of_inventing_them() {
        let (document, buffers) = document(
            "",
            Some(1),
            &[r#"{"bufferView":1,"componentType":5125,"count":3,"type":"SCALAR"}"#],
            &[r#"{"buffer":0,"byteOffset":36,"byteLength":12}"#],
            triangle_bytes(),
        );
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }

    /// A declared count far beyond the data is refused before anything is
    /// allocated for it, instead of aborting the import.
    #[test]
    fn a_count_beyond_the_data_is_refused_before_allocating() {
        let (document, buffers) = document(
            r#","NORMAL":1"#,
            None,
            &[r#"{"bufferView":0,"componentType":5126,"count":2305843009213693952,"type":"VEC3"}"#],
            &[],
            triangle_bytes(),
        );
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }

    /// Reads stay inside the accessor's buffer view, not just the buffer.
    #[test]
    fn an_accessor_reaching_past_its_view_is_refused() {
        let mut bytes = triangle_bytes();
        bytes.extend(triangle_bytes());
        let (document, buffers) = document(
            r#","NORMAL":1"#,
            None,
            &[r#"{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}"#],
            &[r#"{"buffer":0,"byteOffset":36,"byteLength":24}"#],
            bytes,
        );
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }

    #[test]
    fn unreadable_positions_warn() {
        let (document, buffers) = document("", None, &[], &[], vec![0; 12]);
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }

    #[test]
    fn a_basis_change_bakes_positions_normals_and_winding() {
        let mut bytes = triangle_bytes();
        for _ in 0..3 {
            for value in [0f32, 1., 0.] {
                bytes.extend(value.to_le_bytes());
            }
        }
        let (document, buffers) = document(
            r#","NORMAL":1"#,
            None,
            &[r#"{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}"#],
            &[r#"{"buffer":0,"byteOffset":36,"byteLength":36}"#],
            bytes,
        );
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let mut warn = Vec::new();
        let z_up = BasisChange::new(project::CoordinateSystem::new(
            project::Axis::PosZ,
            project::Handedness::Right,
        ));
        let mesh = primitive_mesh_with_basis(&primitive, &buffers, &mut warn, &z_up).unwrap();
        assert_eq!(
            mesh.positions,
            mesh::Positions::F32(vec![[0., 0., 0.], [1., 0., 0.], [0., 0., 1.]])
        );
        assert_eq!(mesh.normals, Some(vec![[0., 0., 1.]; 3]));
        assert_eq!(mesh.triangles, vec![[0, 1, 2]]);

        let left = BasisChange::new(project::CoordinateSystem::new(
            project::Axis::PosY,
            project::Handedness::Left,
        ));
        let mesh = primitive_mesh_with_basis(&primitive, &buffers, &mut warn, &left).unwrap();
        assert_eq!(
            mesh.positions,
            mesh::Positions::F32(vec![[0., 0., 0.], [-1., 0., 0.], [0., 1., 0.]])
        );
        assert_eq!(mesh.normals, Some(vec![[0., 1., 0.]; 3]));
        assert_eq!(mesh.triangles, vec![[0, 2, 1]]);
    }

    #[test]
    fn sparse_accessors_drop_the_primitive() {
        let mut bytes = triangle_bytes();
        bytes.extend(0u32.to_le_bytes());
        bytes.extend([0u8; 12]);
        let (document, buffers) = document(
            r#","NORMAL":1"#,
            None,
            &[
                r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","sparse":{"count":1,"indices":{"bufferView":1,"componentType":5125},"values":{"bufferView":2}}}"#,
            ],
            &[
                r#"{"buffer":0,"byteOffset":36,"byteLength":4}"#,
                r#"{"buffer":0,"byteOffset":40,"byteLength":12}"#,
            ],
            bytes,
        );
        let (mesh, codes) = mesh_of(&document, &buffers);
        assert!(mesh.is_none());
        assert_eq!(codes, ["gltf_primitive_invalid"]);
    }
}
