//! The path tracer compiled for what a scene uses. The driver takes seconds
//! for each, so a window can have them made while it goes on drawing.

use crate::denoise::FEATURE_BYTES;
use crate::device::Gpu;
use crate::scene::{Alpha, Draw, MeshRange, Uses, Vertex};
use crate::spectra::Spectrum;
use crate::{GpuDraw, TraceParams, accel};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::JoinHandle;

/// Whether it takes over the light samples of the frame before is the second.
type Key = (Uses, bool);
type Made = Result<wgpu::ComputePipeline, String>;

pub(crate) struct TracePipelines {
    layout: wgpu::PipelineLayout,
    made: BTreeMap<Key, wgpu::ComputePipeline>,
    pub in_background: bool,
    due: BTreeMap<Key, JoinHandle<Made>>,
    failed: Vec<Key>,
}

impl TracePipelines {
    pub(crate) fn new(layout: wgpu::PipelineLayout) -> Self {
        Self {
            layout,
            made: BTreeMap::new(),
            in_background: false,
            due: BTreeMap::new(),
            failed: Vec::new(),
        }
    }

    /// One that can trace a scene with `uses`; waits if there is none.
    pub(crate) fn get(
        &mut self,
        gpu: &Arc<Gpu>,
        uses: Uses,
        reuses: bool,
    ) -> Result<wgpu::ComputePipeline, String> {
        let key = (uses, reuses);
        if self.in_background {
            self.start(gpu, key);
            if let Some(found) = self.ready(uses, reuses) {
                return Ok(found);
            }
        }
        if let Some(found) = self.made.get(&key) {
            return Ok(found.clone());
        }
        let made = match self.due.remove(&key) {
            Some(thread) => finish(thread)?,
            None => compile(gpu, &self.layout, key, crate::TRACE_WGSL)?,
        };
        Ok(self.made.entry(key).or_insert(made).clone())
    }

    /// The best one there is now: one with code for more than `uses` is only
    /// slower.
    pub(crate) fn ready(&mut self, uses: Uses, reuses: bool) -> Option<wgpu::ComputePipeline> {
        let done = |_: &Key, thread: &mut JoinHandle<Made>| thread.is_finished();
        for (key, thread) in self.due.extract_if(.., done) {
            match finish(thread) {
                Ok(pipeline) => {
                    self.made.insert(key, pipeline);
                }
                Err(_) => self.failed.push(key),
            }
        }
        let exact = self.made.get(&(uses, reuses));
        let more = || self.made.get(&(Uses::ALL, reuses));
        exact.or_else(more).cloned()
    }

    /// Have those made that this scene and an edit of it will want.
    pub(crate) fn prepare(&mut self, gpu: &Arc<Gpu>, uses: Uses) {
        for key in [(uses, true), (Uses::ALL, false), (Uses::ALL, true)] {
            self.start(gpu, key);
        }
    }

    fn start(&mut self, gpu: &Arc<Gpu>, key: Key) {
        if self.made.contains_key(&key) || self.due.contains_key(&key) || self.failed.contains(&key)
        {
            return;
        }
        let (gpu, layout) = (gpu.clone(), self.layout.clone());
        let thread = std::thread::spawn(move || compile(&gpu, &layout, key, crate::TRACE_WGSL));
        self.due.insert(key, thread);
    }
}

fn finish(thread: JoinHandle<Made>) -> Made {
    let failed = |_| Err("compiling the path tracer failed".into());
    thread.join().unwrap_or_else(failed)
}

/// The NVIDIA driver (620.85 on Linux) once stored a pipeline whose rays never
/// hit anything, and gave it back on every start. So none is used untested.
fn compile(gpu: &Gpu, layout: &wgpu::PipelineLayout, (uses, reuses): Key, source: &str) -> Made {
    for attempt in 0..2 {
        let constants = [
            ("USES_ALPHA", f64::from(uses.alpha)),
            ("USES_TEXTURES", f64::from(uses.textures)),
            ("USES_LIGHTS", f64::from(uses.lights)),
            ("USES_COATS", f64::from(uses.coats)),
            ("USES_METAL_COATS", f64::from(uses.metal_coats)),
            ("USES_GLTF", f64::from(uses.gltf)),
            ("USES_LEAVES", f64::from(uses.leaves)),
            ("USES_MEASURED", f64::from(uses.measured)),
            ("USES_HAIR", f64::from(uses.hair)),
            ("USES_SUBSURFACE", f64::from(uses.subsurface)),
            ("REUSES", f64::from(reuses)),
            ("ATTEMPT", f64::from(attempt)),
        ];
        let made = crate::pipeline(gpu, "scene-trace-paths", source, Some(layout), &constants)?;
        // shortcut: only seen on Vulkan; test on Metal when it happens there.
        if gpu.backend != wgpu::Backend::Vulkan || sees_a_triangle(gpu, &made)? {
            return Ok(made);
        }
    }
    Err("the GPU driver compiled a path tracer that sees no shapes".into())
}

/// Trace one pixel in front of a glowing triangle.
fn sees_a_triangle(gpu: &Gpu, pipeline: &wgpu::ComputePipeline) -> Result<bool, String> {
    let corner = |x, y| Vertex {
        position: [x, y, 1.],
        normal: [0.; 3],
        uv: [0.; 2],
    };
    let identity: [f32; 12] = std::array::from_fn(|at| f32::from(at % 5 == 0));
    let view = crate::camera::Params {
        forward: [0., 0., 1., 0.],
        right: [0.1, 0., 0., 0.],
        up: [0., 0.1, 0., 0.],
        size: [1; 2],
        ..bytemuck::Zeroable::zeroed()
    };
    // It glows on both sides, and no path goes on from it.
    let params = TraceParams {
        view,
        imaging_ratio: 1.,
        previous: view,
        ..bytemuck::Zeroable::zeroed()
    };
    let draw = GpuDraw {
        normal: [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]],
        flags: 1 | 2,
        radiance: Spectrum {
            scale: 1.,
            ..bytemuck::Zeroable::zeroed()
        },
        side: 1.,
        ..bytemuck::Zeroable::zeroed()
    };
    let shape = Draw {
        mesh: 0,
        world_from_object: [0.; 16],
        normal: draw.normal,
        albedo: [0.; 3],
        albedo_program: 0,
        material: 0,
        side: 1.,
        emission: None,
        pick_id: 0,
        interface: false,
        alpha: Alpha::Opaque,
        glows: false,
        curve: false,
    };
    let bytes = gpu.checked(|| {
        let geometry = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::BLAS_INPUT;
        let storage = wgpu::BufferUsages::STORAGE;
        let corners = [corner(-9., -9.), corner(9., -9.), corner(0., 9.)];
        let vertices = gpu.buffer("probe", bytemuck::cast_slice(&corners), geometry)?;
        let indices = gpu.buffer("probe", bytemuck::cast_slice(&[0u32, 1, 2]), geometry)?;
        let mesh = MeshRange {
            first_vertex: 0,
            vertex_count: 3,
            first_index: 0,
            index_count: 3,
            has_uv: false,
        };
        let blases = accel::build_blases(gpu, &vertices, &indices, &[mesh])?;
        let tlas = accel::build_tlas(gpu, &blases, &[shape], &[identity])?;
        let uniform = wgpu::BufferUsages::UNIFORM;
        let params = gpu.buffer("probe", bytemuck::bytes_of(&params), uniform)?;
        let draws = gpu.buffer("probe", bytemuck::bytes_of(&draw), storage)?;
        let placements = gpu.buffer("probe", bytemuck::bytes_of(&identity), storage)?;
        let nothing = gpu.buffer("probe", &[0; 4096], storage)?;
        // The color matching functions.
        let ones = gpu.buffer("probe", bytemuck::cast_slice(&[1f32; 4096]), storage)?;
        let [image, reservoirs, features] = [16, crate::RESERVOIR_BYTES, FEATURE_BYTES]
            .map(|size| crate::output(gpu, "probe", size));
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("probe"),
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let views = [texture.create_view(&Default::default())];
        let layout = pipeline.get_bind_group_layout(1);
        let textures = crate::texture_group(gpu, &layout, &views, &nothing, &nothing);
        let none = nothing.as_entire_binding();
        let encoder = crate::dispatch(
            gpu,
            pipeline,
            [1; 2],
            &[
                params.as_entire_binding(),
                tlas.as_binding(),
                vertices.as_entire_binding(),
                indices.as_entire_binding(),
                draws.as_entire_binding(),
                placements.as_entire_binding(),
                none.clone(),
                ones.as_entire_binding(),
                none.clone(),
                image.as_entire_binding(),
                none.clone(),
                none.clone(),
                none.clone(),
                none.clone(),
                reservoirs.as_entire_binding(),
                features.as_entire_binding(),
                none,
            ],
            Some(&textures),
        );
        gpu.read(encoder, &image)
    })?;
    // The sum of the light, then the number of samples.
    let [x, _, _, samples]: [f32; 4] = bytemuck::pod_read_unaligned(&bytes);
    Ok(samples == 1. && x > 0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GPU with ray queries"]
    fn an_edit_does_not_wait_for_the_compiler() {
        let mut renderer = crate::TraceRenderer::new().unwrap();
        renderer.compile_in_background();
        let (gpu, pipelines) = (&renderer.gpu, &mut renderer.trace);
        let plain = Uses::default();
        let first = pipelines.get(gpu, plain, false).unwrap();
        pipelines.prepare(gpu, plain);
        while !pipelines.due.is_empty() {
            assert_eq!(pipelines.ready(plain, false).as_ref(), Some(&first));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let all = pipelines.ready(Uses::ALL, false).unwrap();
        assert!(all != first && pipelines.ready(plain, true).is_some());
        let textured = Uses {
            textures: true,
            ..plain
        };
        assert_eq!(pipelines.get(gpu, textured, false).unwrap(), all);
        while !pipelines.due.is_empty() {
            pipelines.ready(textured, false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(pipelines.get(gpu, textured, false).unwrap() != all);
    }

    #[test]
    #[ignore = "requires a Vulkan GPU with ray queries"]
    fn a_pipeline_that_sees_nothing_is_made_again() {
        let renderer = crate::TraceRenderer::new().unwrap();
        let (gpu, layout) = (&renderer.gpu, &renderer.trace.layout);
        let mask = "RayDesc(opaque_flag(), mask,";
        assert_eq!(crate::TRACE_WGSL.matches(mask).count(), 1);
        let blind = |when: &str| {
            let none = format!("RayDesc(opaque_flag(), select(mask, 0u, {when}),");
            crate::TRACE_WGSL.replace(mask, &none)
        };
        for key in [(Uses::default(), false), (Uses::default(), true)] {
            let made = compile(gpu, layout, key, &blind("ATTEMPT == 0u")).unwrap();
            assert!(sees_a_triangle(gpu, &made).unwrap());
            assert!(compile(gpu, layout, key, &blind("true")).is_err());
        }
    }
}
