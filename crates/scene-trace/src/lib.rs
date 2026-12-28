//! A path tracer on GPU ray queries, matching pbrt's own materials. It shares
//! only the `protocol` scene package with `scene-view`.
mod accel;
mod camera;
mod device;
mod scene;

use device::Gpu;
use protocol::geometry::GeometryManifest;
pub use scene::TraceNote;
use scene::{Capacity, Draw, Vertex};
use std::collections::BTreeMap;
use wgpu::util::DeviceExt;

const PRIMARY_WGSL: &str = include_str!("primary.wgsl");

/// What a frame shows of the first surface behind each pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// `normal * 0.5 + 0.5`, like the viewport's Normal mode.
    Normal,
    Albedo,
}

/// An sRGB image from the top left, with the shape to pick at each pixel
/// (0 = none).
#[derive(Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pick_ids: Vec<u32>,
}

/// `Draw` in primary.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuDraw {
    normal: [[f32; 4]; 3],
    albedo: [f32; 4],
    first_index: u32,
    first_vertex: u32,
    pick_id: u32,
    pad: u32,
}

struct Scene {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    gpu_draws: wgpu::Buffer,
    blases: Vec<Option<wgpu::Blas>>,
    draws: Vec<Draw>,
    notes: Vec<TraceNote>,
    /// The placements, and the eye they are relative to.
    tlas: Option<([f64; 3], wgpu::Tlas)>,
}

pub struct TraceRenderer {
    gpu: Gpu,
    primary: wgpu::ComputePipeline,
    scene: Option<Scene>,
    /// The eye, and the rays from it.
    view: Option<([f64; 3], camera::Params)>,
}

impl TraceRenderer {
    /// Whether this machine can trace, or the reason it cannot.
    pub fn support() -> Result<(), String> {
        device::find_adapter().map(|_| ())
    }

    pub fn new() -> Result<Self, String> {
        let gpu = Gpu::new()?;
        let primary = gpu.checked(|| {
            let module = gpu
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("scene-trace-primary"),
                    source: wgpu::ShaderSource::Wgsl(PRIMARY_WGSL.into()),
                });
            Ok(gpu
                .device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("scene-trace-primary"),
                    layout: None,
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                }))
        })?;
        Ok(Self {
            gpu,
            primary,
            scene: None,
            view: None,
        })
    }

    /// Replace the scene. On an error the previous one stays.
    pub fn set_scene(
        &mut self,
        manifest: &GeometryManifest,
        blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(), String> {
        let gpu = &self.gpu;
        let prepared = scene::prepare(manifest, blobs, &capacity(&gpu.device.limits()))?;
        let gpu_draws: Vec<_> = prepared
            .draws
            .iter()
            .map(|draw| {
                let mesh = prepared.meshes[draw.mesh];
                let [r, g, b] = draw.albedo;
                GpuDraw {
                    normal: draw.normal,
                    albedo: [r, g, b, 1.],
                    first_index: mesh.first_index,
                    first_vertex: mesh.first_vertex,
                    pick_id: draw.pick_id,
                    pad: 0,
                }
            })
            .collect();
        let scene = gpu.checked(|| {
            let geometry = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::BLAS_INPUT;
            let vertices = storage(gpu, "vertices", &prepared.vertices, geometry);
            let indices = storage(gpu, "indices", &prepared.indices, geometry);
            let blases = accel::build_blases(gpu, &vertices, &indices, &prepared.meshes)?;
            Ok(Scene {
                vertices,
                indices,
                gpu_draws: storage(gpu, "draws", &gpu_draws, wgpu::BufferUsages::STORAGE),
                blases,
                draws: prepared.draws,
                notes: prepared.notes,
                tlas: None,
            })
        })?;
        self.scene = Some(scene);
        Ok(())
    }

    /// Look from `camera`; its near and far are not used. On an error the
    /// previous view stays.
    pub fn set_view(
        &mut self,
        camera: &protocol::view::Camera,
        size: [u32; 2],
    ) -> Result<(), String> {
        self.view = Some((camera.eye, camera::params(camera, size)?));
        Ok(())
    }

    /// Shapes and materials the image leaves out or approximates.
    pub fn notes(&self) -> &[TraceNote] {
        self.scene.as_ref().map_or(&[], |scene| &scene.notes)
    }

    pub fn frame(&mut self, kind: FrameKind) -> Result<Frame, String> {
        let gpu = &self.gpu;
        let scene = self.scene.as_mut().ok_or("no scene uploaded")?;
        let (eye, mut params) = self.view.ok_or("no view set")?;
        params.kind = match kind {
            FrameKind::Normal => 0,
            FrameKind::Albedo => 1,
        };
        params.interfaces = scene.draws.iter().any(|draw| draw.interface).into();
        let tlas = match scene.tlas.take() {
            Some((from, tlas)) if from == eye => tlas,
            _ => gpu.checked(|| Ok(accel::build_tlas(gpu, &scene.blases, &scene.draws, eye)))?,
        };
        let (_, tlas) = scene.tlas.insert((eye, tlas));
        let [width, height] = params.size;
        let bytes = gpu.checked(|| {
            let uniform = gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("scene-trace-params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let pixels = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene-trace-pixels"),
                size: u64::from(width) * u64::from(height) * 8,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let resources = [
                uniform.as_entire_binding(),
                tlas.as_binding(),
                scene.vertices.as_entire_binding(),
                scene.indices.as_entire_binding(),
                scene.gpu_draws.as_entire_binding(),
                pixels.as_entire_binding(),
            ];
            let entries: Vec<_> = (0..)
                .zip(resources)
                .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
                .collect();
            let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("scene-trace-primary"),
                layout: &self.primary.get_bind_group_layout(0),
                entries: &entries,
            });
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.primary);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            gpu.read(encoder, &pixels)
        })?;
        let mut frame = Frame {
            width,
            height,
            rgba: Vec::with_capacity(bytes.len() / 2),
            pick_ids: Vec::with_capacity(bytes.len() / 8),
        };
        for [r, g, b, a, pick @ ..] in bytes.as_chunks::<8>().0 {
            frame.rgba.extend([r, g, b, a]);
            frame.pick_ids.push(u32::from_le_bytes(*pick));
        }
        Ok(frame)
    }
}

/// A storage buffer; one zeroed element when there is nothing to hold, since
/// a binding cannot be empty.
fn storage<T: bytemuck::Pod>(
    gpu: &Gpu,
    label: &str,
    data: &[T],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let nothing = [T::zeroed()];
    let data = if data.is_empty() { &nothing } else { data };
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(data),
            usage,
        })
}

fn capacity(limits: &wgpu::Limits) -> Capacity {
    let bytes = limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size);
    let elements = |size: usize| (bytes / size as u64).min(u32::MAX.into());
    Capacity {
        vertices: elements(std::mem::size_of::<Vertex>()),
        indices: elements(4),
        triangles_per_mesh: limits.max_blas_primitive_count.into(),
        draws: elements(std::mem::size_of::<GpuDraw>()).min(limits.max_tlas_instance_count.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_wgsl_validates_and_matches_the_rust_layout() {
        let module = naga::front::wgsl::Frontend::new()
            .parse(PRIMARY_WGSL)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(PRIMARY_WGSL)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let size = |name: &str| {
            let (_, ty) = module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some(name))
                .unwrap();
            match ty.inner {
                naga::TypeInner::Struct { span, .. } => span as usize,
                _ => panic!("{name} is not a struct"),
            }
        };
        assert_eq!(size("Params"), std::mem::size_of::<camera::Params>());
        assert_eq!(size("Draw"), std::mem::size_of::<GpuDraw>());
        assert_eq!(size("Vertex"), std::mem::size_of::<scene::Vertex>());
    }
}
