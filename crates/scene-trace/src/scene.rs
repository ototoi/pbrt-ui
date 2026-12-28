//! The geometry manifest and its blobs, checked and packed for the GPU.
use crate::camera::cross;
use crate::lights::{self, Emission, LightTriangle};
use crate::spectra::{Curves, Spectrum};
use protocol::geometry::{
    DrawRecord, GeometryManifest, MaterialRecord, MeshRecord, PreviewParameter, check_blob_header,
    read_f32x2_array, read_f32x3_array, read_indices,
};
use std::collections::{BTreeMap, BTreeSet};

/// Why part of the scene is missing or stands in for something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceNote {
    /// The shape it is about; `None` for a material several shapes may share.
    pub pick_id: Option<u32>,
    pub message: String,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Vertex {
    pub position: [f32; 3],
    /// Zero when the mesh has no normals; the shader then shades it flat.
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

/// Where one mesh lives in the shared arrays. Indices are relative to
/// `first_vertex`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MeshRange {
    pub first_vertex: u32,
    pub vertex_count: u32,
    pub first_index: u32,
    pub index_count: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Draw {
    /// Index into `PreparedScene::meshes`.
    pub mesh: usize,
    pub world_from_object: [f64; 16],
    /// Rows of the normal transform; w is 0.
    pub normal: [[f32; 4]; 3],
    /// Linear RGB, for `FrameKind::Albedo`.
    pub albedo: [f32; 3],
    pub reflectance: Spectrum,
    pub emission: Option<Emission>,
    pub pick_id: u32,
    pub interface: bool,
}

#[derive(Debug, Default)]
pub(crate) struct PreparedScene {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub meshes: Vec<MeshRange>,
    pub draws: Vec<Draw>,
    pub notes: Vec<TraceNote>,
    pub curves: Curves,
    pub light_triangles: Vec<LightTriangle>,
}

/// What the device can hold.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Capacity {
    pub vertices: u64,
    pub indices: u64,
    pub triangles_per_mesh: u64,
    pub draws: u64,
    pub light_triangles: u64,
}

pub(crate) fn prepare(
    manifest: &GeometryManifest,
    blobs: &BTreeMap<String, Vec<u8>>,
    capacity: &Capacity,
) -> Result<PreparedScene, String> {
    let mut scene = PreparedScene::default();
    // `None`: the mesh does not fit the GPU.
    let mut mesh_of = BTreeMap::new();
    for record in &manifest.meshes {
        let packed = pack_mesh(&mut scene, record, blobs, capacity)?;
        mesh_of.insert(record.mesh_id, packed);
    }
    // Meshes whose own normals the parser replaces with an estimate.
    let declared: BTreeSet<_> = manifest
        .meshes
        .iter()
        .filter(|mesh| mesh.declares_normals)
        .map(|mesh| mesh.mesh_id)
        .collect();
    let mut picks = BTreeSet::new();
    // What each material looks like; it is noted once.
    let mut materials = BTreeMap::new();
    let mut light_weights = Vec::new();
    for record in &manifest.draws {
        let mesh = *mesh_of
            .get(&record.mesh_id)
            .ok_or_else(|| format!("draw references unknown mesh {}", record.mesh_id))?;
        if record.pick_id == 0 || !picks.insert(record.pick_id) {
            return Err("pick ids must be unique and nonzero".into());
        }
        // A manifest carries a single time sample.
        let matrix = record.matrix_at(0).ok_or("draw has no transform")?;
        if matrix.iter().any(|v| !v.is_finite()) || matrix[12..] != [0., 0., 0., 1.] {
            return Err("transform must be finite and affine".into());
        }
        let mut leave_out = |reason: &str| {
            scene.notes.push(TraceNote {
                pick_id: Some(record.pick_id),
                message: format!("{reason}; the shape is not drawn"),
            })
        };
        let Some(mesh) = mesh else {
            leave_out("mesh exceeds the GPU limit");
            continue;
        };
        if scene.meshes[mesh].index_count == 0 {
            continue;
        }
        if scene.draws.len() as u64 >= capacity.draws {
            leave_out("scene exceeds the GPU limit");
            continue;
        }
        let Some(normal) = normal_rows(&matrix, record.reverse_orientation) else {
            leave_out("placement has no volume");
            continue;
        };
        let (albedo, reflectance) = match material(manifest, record)? {
            Some((id, material)) if !record.interface => {
                *materials.entry(id).or_insert_with(|| {
                    let bumpy = material.parameters.iter().any(|p| {
                        (p.matches("normalmap") || p.matches("displacement"))
                            && p.texts.iter().any(|name| !name.is_empty())
                    });
                    if bumpy {
                        scene.notes.push(TraceNote {
                            pick_id: None,
                            message: format!(
                                "the bumps of material \"{}\" are not traced yet",
                                material.implementation
                            ),
                        });
                    }
                    diffuse(material, &mut scene.curves).unwrap_or_else(|reason| {
                        scene.notes.push(TraceNote {
                            pick_id: None,
                            message: format!(
                                "material \"{}\" is shown as grey diffuse{reason}",
                                material.implementation
                            ),
                        });
                        grey()
                    })
                })
            }
            _ => grey(),
        };
        scene.draws.push(Draw {
            mesh,
            world_from_object: matrix,
            normal,
            albedo,
            reflectance,
            emission: None,
            pick_id: record.pick_id,
            interface: record.interface,
        });
        if let Some(light) = &record.area_light {
            let limit = capacity.light_triangles;
            lights::add(&mut scene, &mut light_weights, record, light, limit);
            let emission = scene.draws.last().and_then(|draw| draw.emission);
            if declared.contains(&record.mesh_id) && emission.is_some_and(|e| !e.two_sided) {
                scene.notes.push(TraceNote {
                    pick_id: Some(record.pick_id),
                    message: "the area light may shine to the wrong side: \
                              its declared normals are not used"
                        .into(),
                });
            }
        }
    }
    lights::finish(&mut scene, &light_weights);
    let mut kinds = BTreeSet::new();
    for light in &manifest.lights {
        if kinds.insert(&light.implementation) {
            scene.notes.push(TraceNote {
                pick_id: None,
                message: format!("\"{}\" lights are not traced yet", light.implementation),
            });
        }
    }
    if !declared.is_empty() {
        scene.notes.push(TraceNote {
            pick_id: None,
            message: "declared vertex normals are estimated from the shape".into(),
        });
    }
    let opaque = |alpha: &PreviewParameter| alpha.texts.is_empty() && alpha.floats == [1.];
    if manifest
        .draws
        .iter()
        .any(|d| d.alpha.as_ref().is_some_and(|a| !opaque(a)))
    {
        scene.notes.push(TraceNote {
            pick_id: None,
            message: "alpha is not traced yet; shapes are opaque".into(),
        });
    }
    Ok(scene)
}

/// Append one mesh; `None` when it does not fit.
fn pack_mesh(
    scene: &mut PreparedScene,
    record: &MeshRecord,
    blobs: &BTreeMap<String, Vec<u8>>,
    capacity: &Capacity,
) -> Result<Option<usize>, String> {
    let fits = |used: usize, count: u64, limit: u64| {
        count
            .checked_add(used as u64)
            .is_some_and(|total| total <= limit)
    };
    if !fits(
        scene.vertices.len(),
        record.positions.count,
        capacity.vertices,
    ) || !fits(scene.indices.len(), record.indices.count, capacity.indices)
        || record.indices.count / 3 > capacity.triangles_per_mesh
    {
        return Ok(None);
    }
    let id = record.mesh_id;
    let blob = blobs
        .get(&record.blob)
        .ok_or_else(|| format!("missing geometry blob {}", record.blob))?;
    check_blob_header(blob)?;
    let positions = read_f32x3_array(blob, &record.positions)?;
    let indices = read_indices(blob, &record.indices)?;
    if indices.len() % 3 != 0 || indices.iter().any(|i| *i as usize >= positions.len()) {
        return Err(format!("mesh {id} has invalid triangle indices"));
    }
    let normals = match &record.normals {
        Some(normals) => read_f32x3_array(blob, normals)?,
        None => vec![[0.; 3]; positions.len()],
    };
    let uvs = match &record.uv {
        Some(uvs) => read_f32x2_array(blob, uvs)?,
        None => vec![[0.; 2]; positions.len()],
    };
    if normals.len() != positions.len() || uvs.len() != positions.len() {
        return Err(format!(
            "mesh {id} has a normal or uv count unlike its positions"
        ));
    }
    if positions
        .iter()
        .chain(&normals)
        .flatten()
        .any(|v| !v.is_finite())
    {
        return Err(format!("mesh {id} contains nonfinite values"));
    }
    scene.meshes.push(MeshRange {
        first_vertex: scene.vertices.len() as u32,
        vertex_count: positions.len() as u32,
        first_index: scene.indices.len() as u32,
        index_count: indices.len() as u32,
    });
    scene.indices.extend(indices);
    scene
        .vertices
        .extend(
            positions
                .into_iter()
                .zip(normals)
                .zip(uvs)
                .map(|((position, normal), uv)| Vertex {
                    position,
                    normal,
                    uv,
                }),
        );
    Ok(Some(scene.meshes.len() - 1))
}

/// pbrt's default `diffuse` reflectance.
const DEFAULT_ALBEDO: [f32; 3] = [0.5; 3];

fn material<'a>(
    manifest: &'a GeometryManifest,
    draw: &DrawRecord,
) -> Result<Option<(u64, &'a MaterialRecord)>, String> {
    draw.material_id
        .map(|id| {
            manifest
                .materials
                .get(id as usize)
                .map(|material| (id, material))
                .ok_or_else(|| format!("draw references unknown material {id}"))
        })
        .transpose()
}

fn grey() -> ([f32; 3], Spectrum) {
    let value = f64::from(DEFAULT_ALBEDO[0]);
    (DEFAULT_ALBEDO, Spectrum::constant(value))
}

/// The color and reflectance of a `diffuse`, or why they are not known.
fn diffuse(material: &MaterialRecord, curves: &mut Curves) -> Result<([f32; 3], Spectrum), String> {
    if material.implementation != "diffuse" {
        return Err(String::new());
    }
    let Some(parameter) = material
        .parameters
        .iter()
        .find(|p| p.matches("reflectance"))
    else {
        return Ok(grey());
    };
    let reflectance = curves
        .reflectance(parameter)
        .map_err(|reason| format!(": {reason}"))?;
    let color = match parameter.floats[..] {
        // As declared, like the viewport shows it.
        [r, g, b] if parameter.value_type == "rgb" => [r, g, b].map(|v| v as f32),
        _ => curves.color(&reflectance),
    };
    Ok((color, reflectance))
}

/// The linear part's columns.
pub(crate) fn columns(m: &[f64; 16]) -> [[f64; 3]; 3] {
    std::array::from_fn(|c| std::array::from_fn(|r| m[r * 4 + c]))
}

/// The normal transform's rows, or `None` for a placement the GPU cannot
/// invert. Cofactors are proportional to the inverse transpose, including the
/// determinant sign that geometric normals need under negative scale.
fn normal_rows(m: &[f64; 16], reverse_orientation: bool) -> Option<[[f32; 4]; 3]> {
    let largest = |values: &[[f64; 3]; 3]| {
        values
            .iter()
            .flatten()
            .fold(0f64, |largest, v| largest.max(v.abs()))
            .max(f64::MIN_POSITIVE)
    };
    let columns = columns(m);
    // Each column on its own scale, so a thin shape is not taken for a flat one.
    let unit = columns.map(|column| {
        let size = column.iter().fold(0f64, |size, v| size.max(v.abs()));
        column.map(|v| if size > 0. { v / size } else { 0. })
    });
    // Vulkan inverts the f32 matrix, so its determinant must survive there too.
    if dot(unit[0], cross(unit[1], unit[2])).abs() < 1e-12
        || !(dot(columns[0], cross(columns[1], columns[2])) as f32).is_normal()
    {
        return None;
    }
    let scale = largest(&columns);
    let columns = columns.map(|column| column.map(|v| v / scale));
    let cofactors = [
        cross(columns[1], columns[2]),
        cross(columns[2], columns[0]),
        cross(columns[0], columns[1]),
    ];
    let sign = if reverse_orientation { -1. } else { 1. };
    let factor = sign / largest(&cofactors);
    Some(std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            if c == 3 {
                0.
            } else {
                (cofactors[c][r] * factor) as f32
            }
        })
    }))
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use protocol::geometry::{
        ArrayRef, Bounds, DrawRecord, INDEX_STRIDE, MaterialRecord, MeshRecord, POSITION_STRIDE,
        PreviewParameter, append_aligned_array, blob_header, indices_bytes, positions_bytes,
    };

    pub(crate) const ROOM: Capacity = Capacity {
        vertices: 1000,
        indices: 1000,
        triangles_per_mesh: 1000,
        draws: 1000,
        light_triangles: 1000,
    };
    const IDENTITY: [f64; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    fn triangle() -> (GeometryManifest, BTreeMap<String, Vec<u8>>) {
        let mut blob = blob_header().to_vec();
        let positions = ArrayRef {
            offset: append_aligned_array(
                &mut blob,
                &positions_bytes(&[[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]),
            ),
            count: 3,
            stride: POSITION_STRIDE,
        };
        let indices = ArrayRef {
            offset: append_aligned_array(&mut blob, &indices_bytes(&[0, 1, 2])),
            count: 3,
            stride: INDEX_STRIDE,
        };
        let bounds = Bounds {
            min: [-1., -1., 0.],
            max: [1., 1., 0.],
        };
        let mut manifest = GeometryManifest::new();
        manifest.meshes.push(MeshRecord {
            mesh_id: 40,
            blob: "triangle.bin".into(),
            positions,
            indices,
            normals: None,
            uv: None,
            origin_f64: [0.; 3],
            bounds: bounds.clone(),
            declares_normals: false,
        });
        manifest.draws.push(DrawRecord {
            mesh_id: 40,
            shape_index: 0,
            source: None,
            shape_type: "trianglemesh".into(),
            pick_id: 7,
            entity_id: None,
            instance_use_id: None,
            instance_source: None,
            bounds: Some(bounds),
            world_from_object: vec![IDENTITY],
            reverse_orientation: false,
            material_id: None,
            interface: false,
            area_light: None,
            emitter_shape: None,
            alpha: None,
        });
        (manifest, BTreeMap::from([("triangle.bin".into(), blob)]))
    }

    fn with_matrix(matrix: [f64; 16]) -> PreparedScene {
        let (mut manifest, blobs) = triangle();
        manifest.draws[0].world_from_object = vec![matrix];
        prepare(&manifest, &blobs, &ROOM).unwrap()
    }

    fn scaled(x: f64, y: f64, z: f64) -> PreparedScene {
        let mut matrix = IDENTITY;
        (matrix[0], matrix[5], matrix[10]) = (x, y, z);
        with_matrix(matrix)
    }

    #[test]
    fn meshes_are_packed_and_shared_by_their_draws() {
        let (mut manifest, blobs) = triangle();
        let mut second = manifest.draws[0].clone();
        second.pick_id = 8;
        manifest.draws.push(second);
        let mut other = manifest.meshes[0].clone();
        other.mesh_id = 41;
        manifest.meshes.push(other);
        let mut third = manifest.draws[0].clone();
        (third.pick_id, third.mesh_id) = (9, 41);
        manifest.draws.push(third);
        let scene = prepare(&manifest, &blobs, &ROOM).unwrap();
        assert_eq!((scene.vertices.len(), scene.indices.len()), (6, 6));
        assert_eq!((scene.meshes.len(), scene.draws.len()), (2, 3));
        assert_eq!(
            scene.draws.iter().map(|d| d.mesh).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        let second = scene.meshes[1];
        assert_eq!((second.first_vertex, second.first_index), (3, 3));
        // Indices stay relative to the mesh's first vertex.
        assert_eq!(scene.indices[3..], [0, 1, 2]);
        assert_eq!(scene.vertices[4].position, [1., -1., 0.]);
        assert_eq!(std::mem::size_of::<Vertex>(), 32);
    }

    #[test]
    fn malformed_input_is_refused() {
        type Damage = fn(&mut GeometryManifest, &mut BTreeMap<String, Vec<u8>>);
        let broken: [Damage; 11] = [
            |_, blobs| blobs.clear(),
            |_, blobs| blobs.values_mut().for_each(|blob| blob[0] = b'X'),
            |manifest, _| manifest.meshes[0].indices.count = 2,
            |manifest, _| manifest.meshes[0].positions.count = 2,
            |manifest, _| {
                let mut normals = manifest.meshes[0].positions.clone();
                normals.count = 2;
                manifest.meshes[0].normals = Some(normals);
            },
            |manifest, blobs| {
                let at = manifest.meshes[0].positions.offset as usize;
                blobs.values_mut().for_each(|blob| {
                    blob[at..at + 4].copy_from_slice(&f32::INFINITY.to_le_bytes())
                });
            },
            |manifest, _| manifest.draws[0].mesh_id = 99,
            |manifest, _| manifest.draws[0].pick_id = 0,
            |manifest, _| manifest.draws.push(manifest.draws[0].clone()),
            |manifest, _| manifest.draws[0].world_from_object[0][0] = f64::NAN,
            |manifest, _| manifest.draws[0].world_from_object[0][12] = 1.,
        ];
        for (case, damage) in broken.iter().enumerate() {
            let (mut manifest, mut blobs) = triangle();
            damage(&mut manifest, &mut blobs);
            assert!(prepare(&manifest, &blobs, &ROOM).is_err(), "case {case}");
        }
    }

    #[test]
    fn a_flattened_placement_is_left_out_with_a_note() {
        for flat in [scaled(1., 1., 0.), scaled(0., 0., 0.)] {
            assert!(flat.draws.is_empty());
            assert_eq!(flat.notes.len(), 1);
            assert_eq!(flat.notes[0].pick_id, Some(7));
        }
        // Tiny but invertible placements stay.
        let tiny = scaled(1e-9, 1e-9, 1e-9);
        assert_eq!((tiny.draws.len(), tiny.notes.len()), (1, 0));
    }

    #[test]
    fn normals_follow_scale_and_reverse_orientation() {
        let diagonal = |scene: &PreparedScene| {
            let n = scene.draws[0].normal;
            [n[0][0], n[1][1], n[2][2]]
        };
        // Stretched along Z, a slanted normal leans towards the XY plane.
        assert_eq!(diagonal(&scaled(1., 1., 2.)), [1., 1., 0.5]);
        // Cofactors keep the determinant's sign.
        assert_eq!(diagonal(&scaled(1., 1., -1.)), [-1., -1., 1.]);
        let (mut manifest, blobs) = triangle();
        manifest.draws[0].reverse_orientation = true;
        let reversed = prepare(&manifest, &blobs, &ROOM).unwrap();
        assert_eq!(diagonal(&reversed), [-1., -1., -1.]);
    }

    #[test]
    fn a_mesh_over_the_gpu_limit_is_left_out_with_a_note() {
        let (manifest, blobs) = triangle();
        for small in [
            Capacity {
                vertices: 2,
                ..ROOM
            },
            Capacity { indices: 2, ..ROOM },
            Capacity {
                triangles_per_mesh: 0,
                ..ROOM
            },
        ] {
            let scene = prepare(&manifest, &blobs, &small).unwrap();
            assert!(scene.draws.is_empty() && scene.vertices.is_empty());
            assert_eq!(scene.notes.len(), 1);
        }
    }

    #[test]
    fn draws_over_the_gpu_limit_are_left_out_with_a_note() {
        let (mut manifest, blobs) = triangle();
        let mut second = manifest.draws[0].clone();
        second.pick_id = 8;
        manifest.draws.push(second);
        let scene = prepare(&manifest, &blobs, &Capacity { draws: 1, ..ROOM }).unwrap();
        assert_eq!((scene.draws.len(), scene.draws[0].pick_id), (1, 7));
        assert_eq!(scene.notes[0].pick_id, Some(8));
    }

    #[test]
    fn an_empty_scene_and_an_empty_mesh_prepare_to_nothing() {
        let (mut manifest, blobs) = triangle();
        manifest.meshes[0].indices.count = 0;
        for manifest in [GeometryManifest::new(), manifest] {
            let scene = prepare(&manifest, &blobs, &ROOM).unwrap();
            assert_eq!((scene.draws.len(), scene.notes.len()), (0, 0));
        }
    }

    #[test]
    fn albedo_uses_constant_diffuse_and_notes_the_rest() {
        let parameter = |value_type: &str, floats: &[f64]| PreviewParameter {
            name: "reflectance".into(),
            value_type: value_type.into(),
            floats: floats.to_vec(),
            texts: Vec::new(),
            truncated: false,
        };
        let cases = [
            (
                "diffuse",
                vec![parameter("rgb", &[0.2, 0.4, 0.6])],
                [0.2, 0.4, 0.6],
                0,
            ),
            ("diffuse", vec![], [0.5; 3], 0),
            ("diffuse", vec![parameter("texture", &[])], [0.5; 3], 1),
            ("conductor", vec![], [0.5; 3], 1),
        ];
        for (implementation, parameters, albedo, notes) in cases {
            let (mut manifest, blobs) = triangle();
            manifest.materials.push(MaterialRecord {
                implementation: implementation.into(),
                resource_id: None,
                name: None,
                source: None,
                parameters,
            });
            manifest.draws[0].material_id = Some(0);
            let mut second = manifest.draws[0].clone();
            second.pick_id = 8;
            manifest.draws.push(second);
            let scene = prepare(&manifest, &blobs, &ROOM).unwrap();
            assert_eq!(scene.draws[1].albedo, albedo, "{implementation}");
            // Two draws share the material; it is reported once.
            assert_eq!(scene.notes.len(), notes, "{implementation}");
        }
        // No material at all is pbrt's default diffuse.
        let (manifest, blobs) = triangle();
        let scene = prepare(&manifest, &blobs, &ROOM).unwrap();
        assert_eq!((scene.draws[0].albedo, scene.notes.len()), ([0.5; 3], 0));
    }
}
