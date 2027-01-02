//! Acceleration structures: one BLAS per mesh, one TLAS instance per draw.
use crate::device::Gpu;
use crate::scene::{Alpha, Draw, MeshRange, Vertex};
use wgpu::{
    AccelerationStructureFlags as Flags, AccelerationStructureGeometryFlags as GeometryFlags,
    AccelerationStructureInstanceFlags as InstanceFlags, AccelerationStructureUpdateMode as Mode,
};

pub(crate) const MASK_SURFACE: u8 = 1;
/// Shapes without a visible surface: rays that shade pass them, picking does not.
pub(crate) const MASK_INTERFACE: u8 = 2;
/// Interface shapes that are also lights: paths see them and pass on.
pub(crate) const MASK_GLOWING_INTERFACE: u8 = 4;
/// Triangles per submit, so building a large scene does not hold the GPU in
/// one long command and compaction frees memory as it goes.
const BATCH_TRIANGLES: u32 = 1 << 20;

/// Build and compact one BLAS per mesh, in order. A mesh without triangles
/// gets one too, but no draw may use it.
pub(crate) fn build_blases(
    gpu: &Gpu,
    vertices: &wgpu::Buffer,
    indices: &wgpu::Buffer,
    meshes: &[MeshRange],
) -> Result<Vec<Option<wgpu::Blas>>, String> {
    let mut blases = Vec::with_capacity(meshes.len());
    let mut rest = meshes;
    while !rest.is_empty() {
        let mut triangles = 0;
        let count = rest
            .iter()
            .take_while(|mesh| {
                let first = triangles == 0;
                triangles += mesh.index_count / 3;
                first || triangles <= BATCH_TRIANGLES
            })
            .count();
        let (batch, after) = rest.split_at(count);
        rest = after;
        blases.extend(build_batch(gpu, vertices, indices, batch)?);
    }
    Ok(blases)
}

fn build_batch(
    gpu: &Gpu,
    vertices: &wgpu::Buffer,
    indices: &wgpu::Buffer,
    meshes: &[MeshRange],
) -> Result<Vec<Option<wgpu::Blas>>, String> {
    let compacted = {
        let built: Vec<_> = meshes
            .iter()
            .map(|mesh| {
                (mesh.index_count > 0).then(|| {
                    let size = wgpu::BlasTriangleGeometrySizeDescriptor {
                        vertex_format: wgpu::VertexFormat::Float32x3,
                        vertex_count: mesh.vertex_count,
                        index_format: Some(wgpu::IndexFormat::Uint32),
                        index_count: Some(mesh.index_count),
                        flags: GeometryFlags::NO_DUPLICATE_ANY_HIT_INVOCATION,
                    };
                    let blas = gpu.device.create_blas(
                        &wgpu::CreateBlasDescriptor {
                            label: Some("scene-trace-mesh"),
                            flags: Flags::PREFER_FAST_TRACE | Flags::ALLOW_COMPACTION,
                            update_mode: Mode::Build,
                        },
                        wgpu::BlasGeometrySizeDescriptors::Triangles {
                            descriptors: vec![size.clone()],
                        },
                    );
                    (mesh, size, blas)
                })
            })
            .collect();
        {
            let entries: Vec<_> = built
                .iter()
                .flatten()
                .map(|(mesh, size, blas)| wgpu::BlasBuildEntry {
                    blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                        wgpu::BlasTriangleGeometry {
                            size,
                            vertex_buffer: vertices,
                            first_vertex: mesh.first_vertex,
                            vertex_stride: std::mem::size_of::<Vertex>() as u64,
                            index_buffer: Some(indices),
                            first_index: Some(mesh.first_index),
                            transform_buffer: None,
                            transform_buffer_offset: None,
                        },
                    ]),
                })
                .collect();
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            encoder.build_acceleration_structures(entries.iter(), std::iter::empty());
            gpu.queue.submit([encoder.finish()]);
        }
        for (_, _, blas) in built.iter().flatten() {
            blas.prepare_compaction_async(|_| {});
        }
        gpu.wait()?;
        built
            .iter()
            .map(|built| {
                built.as_ref().map(|(_, _, blas)| {
                    if blas.ready_for_compaction() {
                        gpu.queue.compact_blas(blas)
                    } else {
                        blas.clone()
                    }
                })
            })
            .collect()
    };
    // Finish the copies, so the uncompacted originals can be freed.
    gpu.queue.submit([]);
    gpu.wait()?;
    Ok(compacted)
}

/// Three rows of world from object for every draw, relative to `eye`, which
/// keeps f32 precision near the camera however far from the origin the scene
/// is.
pub(crate) fn placements(draws: &[Draw], eye: [f64; 3]) -> Vec<[f32; 12]> {
    let place = |draw: &Draw| {
        std::array::from_fn(|at| {
            let value = draw.world_from_object[at];
            if at % 4 == 3 {
                (value - eye[at / 4]) as f32
            } else {
                value as f32
            }
        })
    };
    draws.iter().map(place).collect()
}

/// One instance per draw; `placements` has their transforms.
pub(crate) fn build_tlas(
    gpu: &Gpu,
    blases: &[Option<wgpu::Blas>],
    draws: &[Draw],
    placements: &[[f32; 12]],
) -> wgpu::Tlas {
    let mut tlas = gpu.device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("scene-trace-draws"),
        max_instances: draws.len().max(1) as u32,
        flags: Flags::PREFER_FAST_TRACE,
        update_mode: Mode::Build,
    });
    for (index, (draw, &transform)) in draws.iter().zip(placements).enumerate() {
        let flags = match draw.alpha {
            Alpha::Opaque => InstanceFlags::FORCE_OPAQUE,
            Alpha::Hidden => continue,
            Alpha::Program(_) => InstanceFlags::FORCE_NO_OPAQUE,
        };
        // Beyond f32 (3e38) the shape is beyond any ray as well; no scene
        // reaches this, so there is no note.
        if transform.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let mask = match (draw.interface, draw.emission) {
            (false, _) => MASK_SURFACE,
            (true, None) => MASK_INTERFACE,
            (true, Some(_)) => MASK_INTERFACE | MASK_GLOWING_INTERFACE,
        };
        tlas[index] = blases[draw.mesh]
            .as_ref()
            .map(|blas| wgpu::TlasInstance::new(blas, transform, index as u32, mask, 0, flags));
    }
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(std::iter::empty(), std::iter::once(&tlas));
    gpu.queue.submit([encoder.finish()]);
    tlas
}
