//! A path tracer on GPU ray queries, matching pbrt's own materials. It shares
//! only the `protocol` scene package with `scene-view`.
mod accel;
#[cfg(test)]
mod bsdf_tests;
mod camera;
mod denoise;
mod device;
mod environment;
mod images;
mod lights;
mod materials;
mod measured;
mod scene;
mod settings;
mod spectra;
mod subsurface;
mod textures;
mod trace_pipelines;

pub use denoise::Model;
use denoise::{Denoiser, FEATURE_BYTES};
use device::Gpu;
use images::ImageLimits;
use lights::Light;
use protocol::geometry::{DrawRecord, GeometryManifest, LightRecord};
use protocol::preview_update::DeformedMesh;
pub use scene::TraceNote;
use scene::{Alpha, Capacity, Draw, MeshRange, Uses, Vertex};
use settings::{Filter, Settings};
use spectra::Spectrum;
use std::collections::BTreeMap;
use std::sync::Arc;
use trace_pipelines::TracePipelines;

const PRIMARY_WGSL: &str = concat!(
    include_str!("common.wgsl"),
    include_str!("texture.wgsl"),
    include_str!("primary.wgsl")
);
#[cfg(test)]
const TEXTURE_WGSL: &str = concat!(include_str!("common.wgsl"), include_str!("texture.wgsl"));
#[cfg(test)]
const BSDF_WGSL: &str = concat!(
    include_str!("bsdf.wgsl"),
    include_str!("measured.wgsl"),
    include_str!("hair.wgsl"),
    include_str!("subsurface.wgsl"),
    include_str!("coat.wgsl")
);
const TRACE_WGSL: &str = concat!(
    include_str!("common.wgsl"),
    include_str!("texture.wgsl"),
    include_str!("bsdf.wgsl"),
    include_str!("measured.wgsl"),
    include_str!("hair.wgsl"),
    include_str!("subsurface.wgsl"),
    include_str!("coat.wgsl"),
    include_str!("light.wgsl"),
    include_str!("reuse.wgsl"),
    include_str!("trace.wgsl")
);

const RESOLVE_WGSL: &str = include_str!("resolve.wgsl");
const SHOW_WGSL: &str = include_str!("show.wgsl");

/// The most textures a scene may have; any GPU with ray queries takes more.
const MAX_IMAGES: u32 = 4096;

/// What a frame shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// `normal * 0.5 + 0.5` of the first surface, like the viewport's Normal
    /// mode.
    Normal,
    /// The first surface's reflectance.
    Albedo,
    /// The paths accumulated so far, without a denoiser.
    Raw,
    /// The same without its noise, and with what was hidden in it guessed.
    Denoised(Model),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Samples per pixel accumulated so far.
    pub samples: u32,
}

/// Linear sRGB from the top left, as the film records it: exposed, but not
/// clipped.
#[derive(Debug)]
pub struct Radiance {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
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

/// `Draw` in common.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuDraw {
    normal: [[f32; 4]; 3],
    albedo: [f32; 3],
    albedo_program: u32,
    first_index: u32,
    first_vertex: u32,
    pick_id: u32,
    flags: u32,
    radiance: Spectrum,
    area_pdf: f32,
    side: f32,
    material: u32,
    alpha_program: u32,
}

/// `Params` in trace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TraceParams {
    view: camera::Params,
    sample: u32,
    max_depth: u32,
    lights: u32,
    filter_kind: u32,
    filter_radius: [f32; 2],
    filter_steps: [u32; 2],
    imaging_ratio: f32,
    max_component: f32,
    flags: u32,
    skies: u32,
    first_row: u32,
    seed: u32,
    history_cap: f32,
    pad: u32,
    previous: camera::Params,
    eye_moved: [f32; 4],
}

/// `Params` in resolve.wgsl and show.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ShowParams {
    size: [u32; 2],
    film_scale: f32,
    pad: u32,
}

/// `Reservoir` in reuse.wgsl.
const RESERVOIR_BYTES: u64 = 48;

/// The light samples `step_moving` kept, one per pixel.
struct History {
    reservoirs: wgpu::Buffer,
    /// They count where their light turned out to be hidden, too.
    keeps_hidden: bool,
    eye: [f64; 3],
    view: camera::Params,
}

/// The draws as seen from one eye.
struct Placed {
    eye: [f64; 3],
    tlas: wgpu::Tlas,
    placements: wgpu::Buffer,
    lights: wgpu::Buffer,
}

/// The image being accumulated.
struct Accumulation {
    pixels: wgpu::Buffer,
    /// What the denoiser wants to know about the surfaces.
    features: wgpu::Buffer,
    /// The picture to show, in linear sRGB.
    shown: wgpu::Buffer,
    /// 0 means `pixels` holds nothing of this view yet.
    samples: u32,
}

struct Scene {
    /// What it was made from, to tell what a later update changes.
    records: Vec<DrawRecord>,
    light_records: Vec<LightRecord>,
    meshes: Vec<MeshRange>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    gpu_draws: wgpu::Buffer,
    materials: wgpu::Buffer,
    tables: wgpu::Buffer,
    blases: Vec<Option<wgpu::Blas>>,
    draws: Vec<Draw>,
    notes: Vec<TraceNote>,
    settings: Settings,
    uses: Uses,
    light_triangles: wgpu::Buffer,
    lights: u32,
    /// Those that are not shapes, the infinite ones first.
    other_lights: Vec<Light>,
    skies: u32,
    sky_cells: wgpu::Buffer,
    curves: wgpu::Buffer,
    filter_cdf: wgpu::Buffer,
    /// The images and the programs that read them; group 1 of the shaders.
    textures: wgpu::BindGroup,
    /// Those the next scene can take over.
    images: images::Kept,
    placed: Option<Placed>,
}

pub struct TraceRenderer {
    gpu: Arc<Gpu>,
    primary: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
    show: wgpu::ComputePipeline,
    denoiser: Denoiser,
    trace: TracePipelines,
    /// Bound where a step has no reservoirs to read or write.
    no_reservoirs: [wgpu::Buffer; 2],
    history: Option<History>,
    /// Shapes have moved since the last step.
    shapes_moved: bool,
    /// A buffer to write the next history to.
    spare: Option<wgpu::Buffer>,
    /// Steps while moving so far, for their random numbers.
    moves: u32,
    texture_layout: wgpu::BindGroupLayout,
    rgb_table: wgpu::Buffer,
    scene: Option<Scene>,
    /// The eye, and the rays from it.
    view: Option<([f64; 3], camera::Params)>,
    accumulation: Option<Accumulation>,
    /// Milliseconds the last step took per pixel; 0 before the first.
    pixel_cost: f64,
}

impl TraceRenderer {
    /// Whether this machine can trace, or the reason it cannot.
    pub fn support() -> Result<(), String> {
        device::find_adapter().map(|_| ())
    }

    pub fn new() -> Result<Self, String> {
        let gpu = Arc::new(Gpu::new()?);
        let texture_layout = gpu.checked(|| Ok(texture_layout(&gpu)))?;
        let read = |read_only| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let first = [
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            wgpu::BindingType::AccelerationStructure {
                vertex_return: false,
            },
        ];
        let pipeline_layout = |label, buffers: &[wgpu::BindingType]| {
            gpu.checked(|| {
                let own = layout(&gpu, &[&first, buffers].concat());
                let descriptor = wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: &[Some(&own), Some(&texture_layout)],
                    ..Default::default()
                };
                Ok(gpu.device.create_pipeline_layout(&descriptor))
            })
        };
        let (input, output) = (read(true), read(false));
        let label = "scene-trace-primary";
        let primary_layout = pipeline_layout(label, &[input, input, input, output])?;
        let primary = pipeline(&gpu, label, PRIMARY_WGSL, Some(&primary_layout), &[])?;
        let resolve = pipeline(&gpu, "scene-trace-resolve", RESOLVE_WGSL, None, &[])?;
        let show = pipeline(&gpu, "scene-trace-show", SHOW_WGSL, None, &[])?;
        let mut buffers = [input; 15];
        // The image, the new reservoirs and the features.
        buffers[7] = output;
        buffers[12] = output;
        buffers[13] = output;
        let trace_layout = pipeline_layout("scene-trace-paths", &buffers)?;
        let rgb_table = gpu.checked(|| {
            let usage = wgpu::BufferUsages::STORAGE;
            gpu.buffer("rgb-table", spectra::COEFFICIENTS, usage)
        })?;
        let none = || {
            Ok(self::output(
                &gpu,
                "scene-trace-no-reservoirs",
                RESERVOIR_BYTES,
            ))
        };
        let no_reservoirs = [gpu.checked(none)?, gpu.checked(none)?];
        Ok(Self {
            gpu,
            primary,
            resolve,
            show,
            denoiser: Denoiser::default(),
            trace: TracePipelines::new(trace_layout),
            no_reservoirs,
            history: None,
            shapes_moved: false,
            spare: None,
            moves: 0,
            texture_layout,
            rgb_table,
            scene: None,
            view: None,
            accumulation: None,
            pixel_cost: 0.,
        })
    }

    /// Compile on other threads what a scene does not need at once, and trace
    /// with slower code until it is there. For a window.
    pub fn compile_in_background(&mut self) {
        self.trace.in_background = true;
    }

    /// The graphics API it traces with, such as "vulkan" or "metal".
    pub fn backend(&self) -> &'static str {
        self.gpu.backend.to_str()
    }

    /// Replace the scene. On an error the previous one stays.
    pub fn set_scene<B: AsRef<[u8]>>(
        &mut self,
        manifest: &GeometryManifest,
        blobs: &BTreeMap<String, B>,
    ) -> Result<(), String> {
        self.set_posed_scene(manifest, blobs, &BTreeMap::new())
    }

    /// `set_scene` with other vertices for the meshes in `deformed`.
    pub fn set_posed_scene<B: AsRef<[u8]>>(
        &mut self,
        manifest: &GeometryManifest,
        blobs: &BTreeMap<String, B>,
        deformed: &BTreeMap<u64, DeformedMesh>,
    ) -> Result<(), String> {
        let gpu = &self.gpu;
        let capacity = capacity(&gpu.device.limits());
        let blobs = scene::borrowed(blobs);
        let none = images::Kept::new();
        let kept = self.scene.as_ref().map_or(&none, |scene| &scene.images);
        let mut prepared = scene::prepare_posed(manifest, &blobs, deformed, &capacity, kept)?;
        let settings = settings::settings(manifest, &mut prepared.notes);
        let uses = prepared.uses();
        self.trace.get(gpu, uses, false)?;
        if self.trace.in_background {
            self.trace.prepare(gpu, uses);
        }
        let filter_cdf = match &settings.filter {
            Filter::Gaussian { cdf, .. } => cdf.concat(),
            _ => Vec::new(),
        };
        let gpu_draws = gpu_draws(&prepared.draws, &prepared.meshes);
        let scene = gpu.checked(|| {
            let geometry = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::BLAS_INPUT;
            let vertices = storage(gpu, "vertices", &prepared.vertices, geometry)?;
            let indices = storage(gpu, "indices", &prepared.indices, geometry)?;
            let ops = storage(
                gpu,
                "texture-ops",
                &prepared.ops,
                wgpu::BufferUsages::STORAGE,
            )?;
            let views = images::upload(gpu, &prepared.images, kept)?;
            let keys = prepared.images.iter().map(|image| image.key.clone());
            let images = keys.zip(&views);
            let images = images.filter_map(|(key, view)| Some((key?, view.clone())));
            let textures = texture_group(gpu, &self.texture_layout, &views, &ops, &self.rgb_table);
            let blases = accel::build_blases(gpu, &vertices, &indices, &prepared.meshes)?;
            Ok(Scene {
                vertices,
                indices,
                gpu_draws: storage(gpu, "draws", &gpu_draws, wgpu::BufferUsages::STORAGE)?,
                materials: storage(
                    gpu,
                    "materials",
                    &prepared.materials,
                    wgpu::BufferUsages::STORAGE,
                )?,
                tables: storage(
                    gpu,
                    "material-tables",
                    &prepared.tables,
                    wgpu::BufferUsages::STORAGE,
                )?,
                light_triangles: storage(
                    gpu,
                    "lights",
                    &prepared.light_triangles,
                    wgpu::BufferUsages::STORAGE,
                )?,
                lights: prepared.light_triangles.len() as u32,
                other_lights: prepared.lights,
                skies: prepared.skies,
                sky_cells: storage(
                    gpu,
                    "sky-cells",
                    &prepared.sky_cells,
                    wgpu::BufferUsages::STORAGE,
                )?,
                curves: storage(
                    gpu,
                    "curves",
                    prepared.curves.samples.as_flattened(),
                    wgpu::BufferUsages::STORAGE,
                )?,
                filter_cdf: storage(gpu, "filter", &filter_cdf, wgpu::BufferUsages::STORAGE)?,
                textures,
                images: images.collect(),
                blases,
                uses,
                records: manifest.draws.clone(),
                light_records: manifest.lights.clone(),
                meshes: prepared.meshes,
                draws: prepared.draws,
                notes: prepared.notes,
                settings,
                placed: None,
            })
        })?;
        self.scene = Some(scene);
        // It names lights by their place in the old scene's table.
        self.history = None;
        self.restart();
        Ok(())
    }

    /// Move the shapes of the scene to where `draws` has them. False when more
    /// than that changed and `set_scene` has to be called instead; the scene
    /// then stays as it was.
    pub fn update_placements(
        &mut self,
        draws: &[DrawRecord],
        lights: &[LightRecord],
    ) -> Result<bool, String> {
        let gpu = &self.gpu;
        let Some(scene) = &mut self.scene else {
            return Ok(false);
        };
        if scene.light_records != lights {
            return Ok(false);
        }
        let Some(moved) = scene::moved(&scene.draws, &scene.records, draws) else {
            return Ok(false);
        };
        let gpu_draws = gpu_draws(&moved, &scene.meshes);
        let usage = wgpu::BufferUsages::STORAGE;
        scene.gpu_draws = gpu.checked(|| storage(gpu, "draws", &gpu_draws, usage))?;
        scene.draws = moved;
        scene.records = draws.to_vec();
        scene.placed = None;
        // Old shadows would stay for a while where it does not know what hid.
        self.history = self.history.take().filter(|old| old.keeps_hidden);
        self.shapes_moved = true;
        self.restart();
        Ok(true)
    }

    /// Milliseconds a step takes per pixel, from the last one.
    pub fn pixel_cost(&self) -> f64 {
        self.pixel_cost
    }

    /// Look from `camera`; its near and far are not used. A different view
    /// restarts the accumulation. On an error the previous view stays.
    pub fn set_view(
        &mut self,
        camera: &protocol::view::Camera,
        size: [u32; 2],
    ) -> Result<(), String> {
        let view = Some((camera.eye, camera::params(camera, size)?));
        if self.view != view {
            self.view = view;
            self.restart();
        }
        Ok(())
    }

    /// Forget the samples so far.
    pub fn restart(&mut self) {
        if let Some(accumulation) = &mut self.accumulation {
            accumulation.samples = 0;
        }
    }

    /// Add one sample to every pixel.
    pub fn step(&mut self) -> Result<Progress, String> {
        self.sample(false)
    }

    /// `step` for a view that changes with every frame: direct light has less
    /// noise, since each pixel also chooses from the light samples of the
    /// frame before. Not for a still view or the denoiser: such samples depend
    /// on each other, and share lights with the pixels around them, which the
    /// denoiser takes for detail.
    pub fn step_moving(&mut self) -> Result<Progress, String> {
        self.sample(true)
    }

    fn sample(&mut self, moving: bool) -> Result<Progress, String> {
        let gpu = &self.gpu;
        let scene = self.scene.as_mut().ok_or("no scene uploaded")?;
        let (eye, view) = self.view.ok_or("no view set")?;
        place(gpu, scene, eye)?;
        let placed = scene.placed.as_ref().expect("placed above");
        let size = u64::from(view.size[0]) * u64::from(view.size[1]) * 16;
        // Free the old one before making the new.
        let old = self.accumulation.take();
        let accumulation = match old.filter(|old| old.pixels.size() == size) {
            Some(old) => old,
            None => {
                self.denoiser.forget_size();
                gpu.checked(|| {
                    Ok(Accumulation {
                        pixels: output(gpu, "scene-trace-accumulation", size),
                        features: output(gpu, "scene-trace-features", size / 16 * FEATURE_BYTES),
                        shown: output(gpu, "scene-trace-shown", size),
                        samples: 0,
                    })
                })?
            }
        };
        let accumulation = self.accumulation.insert(accumulation);
        // A first move does not wait for its own pipeline.
        let moving =
            moving && (!self.trace.in_background || self.trace.ready(scene.uses, true).is_some());
        let pipeline = &self.trace.get(gpu, scene.uses, moving)?;
        let kept = u64::from(view.size[0]) * u64::from(view.size[1]) * RESERVOIR_BYTES;
        let reservoirs = match self.spare.take() {
            _ if !moving => None,
            Some(spare) if spare.size() == kept => Some(spare),
            _ => Some(gpu.checked(|| Ok(output(gpu, "scene-trace-reservoirs", kept)))?),
        };
        let history = self.history.as_ref().filter(|_| moving);
        let settings = &scene.settings;
        let (filter_kind, filter_radius, filter_steps) = match &settings.filter {
            Filter::Box { radius } => (0, *radius, [0; 2]),
            Filter::Triangle { radius } => (1, *radius, [0; 2]),
            Filter::Gaussian { radius, cdf } => {
                (2, *radius, [0, 1].map(|axis| cdf[axis].len() as u32 - 1))
            }
        };
        let params = TraceParams {
            view,
            sample: accumulation.samples,
            max_depth: settings.max_depth,
            lights: scene.lights,
            filter_kind,
            filter_radius,
            filter_steps,
            imaging_ratio: settings.imaging_ratio,
            max_component: settings.max_component,
            // `INTERFACES_BLOCK`, `REGULARIZE` and `KEEPS_HIDDEN` in trace.wgsl.
            flags: u32::from(settings.interfaces_block)
                | u32::from(settings.regularize) << 1
                | u32::from(self.shapes_moved) << 2,
            skies: scene.skies,
            first_row: 0,
            // Never those of `step`.
            seed: if moving {
                1 << 31 | self.moves
            } else {
                accumulation.samples
            },
            history_cap: if history.is_some() { 20. } else { 0. },
            pad: 0,
            previous: history.map_or(view, |history| history.view),
            eye_moved: history.map_or([0.; 4], |history| {
                let [x, y, z] = std::array::from_fn(|i| (eye[i] - history.eye[i]) as f32);
                [x, y, z, 0.]
            }),
        };
        let [none, nowhere] = &self.no_reservoirs;
        let old = history.map_or(none, |history| &history.reservoirs);
        let new = reservoirs.as_ref().unwrap_or(nowhere);
        let started = std::time::Instant::now();
        let [width, height] = view.size;
        let rows = band_rows(self.pixel_cost, view.size);
        gpu.checked(|| {
            for first_row in (0..height).step_by(rows as usize) {
                let params = TraceParams {
                    first_row,
                    ..params
                };
                let uniform = gpu.buffer(
                    "scene-trace-params",
                    bytemuck::bytes_of(&params),
                    wgpu::BufferUsages::UNIFORM,
                )?;
                let encoder = dispatch(
                    gpu,
                    pipeline,
                    [width, rows.min(height - first_row)],
                    &[
                        uniform.as_entire_binding(),
                        placed.tlas.as_binding(),
                        scene.vertices.as_entire_binding(),
                        scene.indices.as_entire_binding(),
                        scene.gpu_draws.as_entire_binding(),
                        placed.placements.as_entire_binding(),
                        scene.light_triangles.as_entire_binding(),
                        scene.curves.as_entire_binding(),
                        scene.filter_cdf.as_entire_binding(),
                        accumulation.pixels.as_entire_binding(),
                        scene.materials.as_entire_binding(),
                        placed.lights.as_entire_binding(),
                        scene.sky_cells.as_entire_binding(),
                        old.as_entire_binding(),
                        new.as_entire_binding(),
                        accumulation.features.as_entire_binding(),
                        scene.tables.as_entire_binding(),
                    ],
                    Some(&scene.textures),
                );
                gpu.queue.submit([encoder.finish()]);
            }
            gpu.wait()
        })?;
        let pixels = f64::from(width) * f64::from(height);
        self.pixel_cost = started.elapsed().as_secs_f64() * 1000. / pixels;
        accumulation.samples += 1;
        if let Some(reservoirs) = reservoirs {
            let new = History {
                reservoirs,
                keeps_hidden: self.shapes_moved,
                eye,
                view,
            };
            self.spare = self.history.replace(new).map(|old| old.reservoirs);
            self.moves = (self.moves + 1) & 0x7fff_ffff;
        }
        self.shapes_moved = false;
        Ok(Progress {
            samples: accumulation.samples,
        })
    }

    /// The mean of the samples so far.
    pub fn radiance(&mut self) -> Result<Radiance, String> {
        let nothing = "nothing has been accumulated";
        let accumulation = self.accumulation.as_ref().filter(|a| a.samples > 0);
        let accumulation = accumulation.ok_or(nothing)?;
        let scene = self.scene.as_ref().ok_or(nothing)?;
        let (_, view) = self.view.ok_or(nothing)?;
        let gpu = &self.gpu;
        let bytes = gpu.checked(|| {
            let encoder = gpu.device.create_command_encoder(&Default::default());
            gpu.read(encoder, &accumulation.pixels)
        })?;
        let scale = f64::from(scene.settings.film_scale);
        let mut rgb = Vec::with_capacity(bytes.len() / 16 * 3);
        for pixel in bytes.as_chunks::<16>().0 {
            let value = |i: usize| {
                f64::from(f32::from_le_bytes(std::array::from_fn(|b| {
                    pixel[4 * i + b]
                })))
            };
            let mean = std::array::from_fn(|i| value(i) / value(3) * scale);
            rgb.extend(spectra::srgb_from_xyz(mean).map(|v| v as f32));
        }
        let [width, height] = view.size;
        Ok(Radiance { width, height, rgb })
    }

    /// Shapes and materials the image leaves out or approximates.
    pub fn notes(&self) -> &[TraceNote] {
        self.scene.as_ref().map_or(&[], |scene| &scene.notes)
    }

    pub fn frame(&mut self, kind: FrameKind) -> Result<Frame, String> {
        let gpu = &self.gpu;
        let scene = self.scene.as_mut().ok_or("no scene uploaded")?;
        let (eye, mut params) = self.view.ok_or("no view set")?;
        let accumulation = match kind {
            FrameKind::Normal | FrameKind::Albedo => None,
            FrameKind::Raw | FrameKind::Denoised(_) => {
                let accumulation = self.accumulation.as_ref().filter(|a| a.samples > 0);
                Some(accumulation.ok_or("nothing has been accumulated")?)
            }
        };
        params.kind = (kind == FrameKind::Albedo).into();
        params.interfaces = scene.draws.iter().any(|draw| draw.interface).into();
        place(gpu, scene, eye)?;
        let placed = scene.placed.as_ref().expect("placed above");
        let [width, height] = params.size;
        let uniform =
            |bytes: &[u8]| gpu.buffer("scene-trace-params", bytes, wgpu::BufferUsages::UNIFORM);
        let pixels = gpu.checked(|| {
            let uniform = uniform(bytemuck::bytes_of(&params))?;
            let size = u64::from(width) * u64::from(height) * 8;
            let pixels = output(gpu, "scene-trace-pixels", size);
            let encoder = dispatch(
                gpu,
                &self.primary,
                params.size,
                &[
                    uniform.as_entire_binding(),
                    placed.tlas.as_binding(),
                    scene.vertices.as_entire_binding(),
                    scene.indices.as_entire_binding(),
                    scene.gpu_draws.as_entire_binding(),
                    pixels.as_entire_binding(),
                ],
                Some(&scene.textures),
            );
            gpu.queue.submit([encoder.finish()]);
            Ok(pixels)
        })?;
        if let Some(Accumulation {
            pixels: image,
            features,
            shown,
            ..
        }) = accumulation
        {
            let show = ShowParams {
                size: params.size,
                film_scale: scene.settings.film_scale,
                pad: 0,
            };
            let run = |pipeline, from: &wgpu::Buffer, to: &wgpu::Buffer| {
                gpu.checked(|| {
                    let uniform = uniform(bytemuck::bytes_of(&show))?;
                    let resources = [&uniform, from, to].map(|b| b.as_entire_binding());
                    let encoder = dispatch(gpu, pipeline, params.size, &resources, None);
                    gpu.queue.submit([encoder.finish()]);
                    Ok(())
                })
            };
            run(&self.resolve, image, shown)?;
            if let FrameKind::Denoised(model) = kind {
                self.denoiser
                    .run(gpu, model, params.size, shown, features)?;
            }
            run(&self.show, shown, &pixels)?;
        }
        let bytes = gpu.checked(|| {
            let encoder = gpu.device.create_command_encoder(&Default::default());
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

/// A layout with `types` bound in order.
fn layout(gpu: &Gpu, types: &[wgpu::BindingType]) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = (0..)
        .zip(types)
        .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: *ty,
            count: None,
        })
        .collect();
    let descriptor = wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-trace"),
        entries: &entries,
    };
    gpu.device.create_bind_group_layout(&descriptor)
}

/// Group 1 in texture.wgsl. Written out because wgpu cannot tell the length of
/// the array from the shader.
fn texture_layout(gpu: &Gpu) -> wgpu::BindGroupLayout {
    let entry = |binding, ty, count| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count,
    };
    let buffer = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: true },
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let images = wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: false },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    };
    let slots = std::num::NonZeroU32::new(image_slots(&gpu.device.limits()));
    let descriptor = wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-trace-textures"),
        entries: &[
            entry(0, images, slots),
            entry(1, buffer, None),
            entry(2, buffer, None),
        ],
    };
    gpu.device.create_bind_group_layout(&descriptor)
}

fn texture_group(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    views: &[wgpu::TextureView],
    ops: &wgpu::Buffer,
    rgb_table: &wgpu::Buffer,
) -> wgpu::BindGroup {
    // Every slot needs a texture, so the first one fills the rest.
    let slots = image_slots(&gpu.device.limits()) as usize;
    let filler = views.iter().chain(std::iter::repeat(&views[0]));
    let slots: Vec<_> = filler.take(slots).collect();
    let resources = [
        wgpu::BindingResource::TextureViewArray(&slots),
        ops.as_entire_binding(),
        rgb_table.as_entire_binding(),
    ];
    bind_group(gpu, layout, &resources)
}

fn pipeline(
    gpu: &Gpu,
    label: &str,
    source: &str,
    layout: Option<&wgpu::PipelineLayout>,
    constants: &[(&str, f64)],
) -> Result<wgpu::ComputePipeline, String> {
    gpu.checked(|| {
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        Ok(gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout,
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants,
                    ..Default::default()
                },
                cache: None,
            }))
    })
}

fn gpu_draws(draws: &[Draw], meshes: &[MeshRange]) -> Vec<GpuDraw> {
    draws
        .iter()
        .map(|draw| {
            let mesh = meshes[draw.mesh];
            let emission = draw.emission.as_ref();
            let flag = |bit: u32, set: bool| if set { bit } else { 0 };
            GpuDraw {
                normal: draw.normal,
                albedo: draw.albedo,
                albedo_program: draw.albedo_program,
                first_index: mesh.first_index,
                first_vertex: mesh.first_vertex,
                pick_id: draw.pick_id,
                // `FLAG_*` in the shaders.
                flags: flag(1, emission.is_some())
                    | flag(2, emission.is_some_and(|e| e.two_sided))
                    | flag(4, emission.is_some_and(|e| e.per_triangle))
                    | flag(64, draw.glows)
                    | flag(8, draw.interface)
                    | flag(16, mesh.has_uv)
                    | flag(32, draw.alpha == Alpha::Hidden)
                    | flag(128, draw.curve),
                radiance: emission.map_or(Spectrum::constant(0.), |e| e.radiance),
                area_pdf: emission.map_or(0., |e| e.area_pdf),
                side: draw.side,
                material: draw.material,
                alpha_program: match draw.alpha {
                    Alpha::Program(program) => program,
                    _ => 0,
                },
            }
        })
        .collect()
}

/// How many rows to trace per submit. The window is drawn between submits, so
/// each should be over within a few milliseconds.
fn band_rows(pixel_cost: f64, [width, height]: [u32; 2]) -> u32 {
    const MILLISECONDS: f64 = 12.;
    let bands = (pixel_cost * f64::from(width) * f64::from(height) / MILLISECONDS).ceil();
    // Whole workgroups.
    height
        .div_ceil((bands as u32).clamp(1, 64))
        .next_multiple_of(8)
}

/// Make sure `scene.placed` is for `eye`.
fn place(gpu: &Gpu, scene: &mut Scene, eye: [f64; 3]) -> Result<(), String> {
    if scene
        .placed
        .as_ref()
        .is_some_and(|placed| placed.eye == eye)
    {
        return Ok(());
    }
    // Free the old one before making the new.
    scene.placed = None;
    let placements = accel::placements(&scene.draws, eye);
    let lights: Vec<_> = scene
        .other_lights
        .iter()
        .map(|l| l.seen_from(eye))
        .collect();
    scene.placed = Some(gpu.checked(|| {
        Ok(Placed {
            eye,
            tlas: accel::build_tlas(gpu, &scene.blases, &scene.draws, &placements)?,
            placements: storage(gpu, "placements", &placements, wgpu::BufferUsages::STORAGE)?,
            lights: storage(gpu, "other-lights", &lights, wgpu::BufferUsages::STORAGE)?,
        })
    })?);
    Ok(())
}

fn bind_group(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-trace"),
        layout,
        entries: &entries,
    })
}

/// Run `pipeline` once per pixel, with `resources` bound in order, and
/// `textures` as group 1.
fn dispatch(
    gpu: &Gpu,
    pipeline: &wgpu::ComputePipeline,
    [width, height]: [u32; 2],
    resources: &[wgpu::BindingResource],
    textures: Option<&wgpu::BindGroup>,
) -> wgpu::CommandEncoder {
    let bind_group = bind_group(gpu, &pipeline.get_bind_group_layout(0), resources);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        if textures.is_some() {
            pass.set_bind_group(1, textures, &[]);
        }
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
    encoder
}

/// A buffer for a shader to fill and `Gpu::read` to read.
fn output(gpu: &Gpu, label: &str, size: u64) -> wgpu::Buffer {
    gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

/// A storage buffer; one zeroed element when there is nothing to hold, since
/// a binding cannot be empty.
fn storage<T: bytemuck::Pod>(
    gpu: &Gpu,
    label: &str,
    data: &[T],
    usage: wgpu::BufferUsages,
) -> Result<wgpu::Buffer, String> {
    let nothing = [T::zeroed()];
    let data = if data.is_empty() { &nothing } else { data };
    gpu.buffer(label, bytemuck::cast_slice(data), usage)
}

/// The length of the shaders' array of textures.
/// `max_sampled_textures_per_shader_stage` is only for textures bound one by
/// one: 96 on an Apple M3, whose arrays hold a million.
fn image_slots(limits: &wgpu::Limits) -> u32 {
    MAX_IMAGES.min(limits.max_binding_array_elements_per_shader_stage)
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
        light_triangles: elements(std::mem::size_of::<lights::LightTriangle>()),
        images: ImageLimits {
            count: image_slots(limits),
            edge: limits.max_texture_dimension_2d.min(2048),
            // As much as the Lit view takes.
            bytes: 1 << 30,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GPU with ray queries"]
    fn a_new_scene_takes_over_the_images_it_shares_with_the_old_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        let square = |name: &str, x: i32| {
            format!(
                "Texture \"{name}\" \"spectrum\" \"imagemap\" \"string filename\" \"{name}.png\"\n\
                 Material \"diffuse\" \"texture reflectance\" \"{name}\"\n\
                 Shape \"trianglemesh\" \"point3 P\" [{} -1 0 {} -1 0 {} 1 0 {} 1 0] \
                 \"integer indices\" [0 1 2 0 2 3]\n",
                x - 1,
                x,
                x,
                x - 1
            )
        };
        let world = format!(
            "WorldBegin\nLightSource \"infinite\"\n{}{}",
            square("a", 0),
            square("b", 1)
        );
        std::fs::write(&path, world).unwrap();
        // A new color under the same name, each file as long as the others.
        let scene = |a: [u8; 3], b: [u8; 3]| {
            for (name, color) in [("a.png", a), ("b.png", b)] {
                let picture = image::RgbImage::from_pixel(1, 1, image::Rgb(color));
                picture.save(directory.path().join(name)).unwrap();
            }
            scene_parse::parse_scene(path.clone(), Default::default()).unwrap()
        };
        let show = |renderer: &mut TraceRenderer, scene: &scene_parse::PreviewGeometry| {
            renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
            let camera = protocol::view::Camera {
                eye: [0., 0., 3.],
                target: [0.; 3],
                up: [0., 1., 0.],
                projection: protocol::view::Projection::Perspective,
                fov_y_degrees: 30.,
                near: 0.1,
                far: 10.,
                mirror: false,
            };
            renderer.set_view(&camera, [16, 16]).unwrap();
            renderer.frame(FrameKind::Albedo).unwrap().rgba
        };
        let views = |renderer: &TraceRenderer| -> Vec<_> {
            let images = &renderer.scene.as_ref().unwrap().images;
            images.values().cloned().collect()
        };
        let [red, green, blue] = [[200, 9, 9], [9, 200, 9], [9, 9, 200]];
        let mut kept = TraceRenderer::new().unwrap();
        show(&mut kept, &scene(red, green));
        let before = views(&kept);
        assert_eq!(before.len(), 2);
        // The green one moves to the other name; the blue one is new.
        let changed = scene(green, blue);
        let picture = show(&mut kept, &changed);
        let after = views(&kept);
        assert_eq!(after.len(), 2);
        assert_eq!(after.iter().filter(|view| before.contains(view)).count(), 1);
        assert_eq!(picture, show(&mut TraceRenderer::new().unwrap(), &changed));
        // Once more, now with nothing to decode.
        assert_eq!(picture, show(&mut kept, &changed));
        assert_eq!(views(&kept), after);
    }

    #[test]
    fn only_the_limit_on_arrays_bounds_the_images() {
        let slots = |array| {
            image_slots(&wgpu::Limits {
                max_sampled_textures_per_shader_stage: 96,
                max_binding_array_elements_per_shader_stage: array,
                ..Default::default()
            })
        };
        assert_eq!(slots(1_000_000), MAX_IMAGES);
        assert_eq!(slots(500), 500);
    }

    /// The mean albedo and normal of the pixel in the middle.
    fn features(world: &str) -> ([f32; 3], [f32; 3]) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene.pbrt");
        std::fs::write(&path, format!("WorldBegin\n{world}")).unwrap();
        let red = image::RgbImage::from_pixel(1, 1, image::Rgb([230, 124, 89]));
        red.save(directory.path().join("red.png")).unwrap();
        let scene = scene_parse::parse_scene(path, Default::default()).unwrap();
        let mut renderer = TraceRenderer::new().unwrap();
        renderer.set_scene(&scene.manifest, &scene.blobs).unwrap();
        let camera = protocol::view::Camera {
            eye: [0., 0., 5.],
            target: [0.; 3],
            up: [0., 1., 0.],
            projection: protocol::view::Projection::Perspective,
            fov_y_degrees: 5.,
            near: 0.01,
            far: 100.,
            mirror: false,
        };
        renderer.set_view(&camera, [8, 8]).unwrap();
        renderer.step().unwrap();
        renderer.step_moving().unwrap();
        let accumulation = renderer.accumulation.as_ref().unwrap();
        let encoder = renderer
            .gpu
            .device
            .create_command_encoder(&Default::default());
        let bytes = renderer.gpu.read(encoder, &accumulation.features).unwrap();
        let pixel: [f32; 8] = bytemuck::pod_read_unaligned(&bytes[36 * 32..][..32]);
        assert_eq!(pixel[3], 2.);
        let mean = |from: usize| std::array::from_fn(|i| pixel[from + i] / 2.);
        (mean(0), mean(4))
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter with ray query"]
    fn features_are_those_of_the_first_rough_surface() {
        let quad = |z: f32| {
            format!(
                "Shape \"trianglemesh\" \"point3 P\" [-9 -9 {z} 9 -9 {z} 9 9 {z} -9 9 {z}] \
                 \"integer indices\" [0 1 2 0 2 3]\n"
            )
        };
        let red = "Material \"diffuse\" \"rgb reflectance\" [.8 .2 .1]\n";
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3);
        let check = |world: &str, albedo, normal| {
            let (a, n) = features(world);
            assert!(near(a, albedo) && near(n, normal), "{world}: {a:?} {n:?}");
        };
        let wall = format!("{red}{}", quad(0.));
        let (color, up) = ([0.8, 0.2, 0.1], [0., 0., 1.]);
        check(&wall, color, up);
        let textured = format!(
            "Texture \"t\" \"spectrum\" \"imagemap\" \"string filename\" \"red.png\"\n\
             Material \"diffuse\" \"texture reflectance\" \"t\"\n{}",
            quad(0.)
        );
        // sRGB 230, 124 and 89.
        check(&textured, [0.7913, 0.2016, 0.0999], up);
        // Smooth surfaces show others; alone they count themselves.
        let pane = format!(
            "Material \"thindielectric\" \"float eta\" 1.0\n{}",
            quad(1.)
        );
        check(&format!("{wall}{pane}"), color, up);
        check(&pane, [1.; 3], up);
        // Behind the eye: a light, to have one.
        let light = "LightSource \"point\"\n";
        check(&format!("{light}{red}{}", quad(9.)), [0.; 3], [0.; 3]);
    }

    #[test]
    fn shaders_validate_and_match_the_rust_layout() {
        let sizes = |source: &str| {
            let module = naga::front::wgsl::Frontend::new()
                .parse(source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
            let structs = module.types.iter().filter_map(|(_, ty)| match ty.inner {
                naga::TypeInner::Struct { span, .. } => Some((ty.name.clone()?, span as usize)),
                _ => None,
            });
            structs.collect::<BTreeMap<_, _>>()
        };
        for source in [PRIMARY_WGSL, TRACE_WGSL] {
            let sizes = sizes(source);
            assert_eq!(sizes["View"], std::mem::size_of::<camera::Params>());
            assert_eq!(sizes["Draw"], std::mem::size_of::<GpuDraw>());
            assert_eq!(sizes["Vertex"], std::mem::size_of::<Vertex>());
            assert_eq!(sizes["Spectrum"], std::mem::size_of::<Spectrum>());
            assert_eq!(sizes["TextureOp"], std::mem::size_of::<textures::Op>());
        }
        let sizes = sizes(TRACE_WGSL);
        assert_eq!(sizes["Params"], std::mem::size_of::<TraceParams>());
        assert_eq!(sizes["Reservoir"], RESERVOIR_BYTES as usize);
        assert_eq!(sizes["Features"], FEATURE_BYTES as usize);
        let material = std::mem::size_of::<materials::Material>();
        assert_eq!(sizes["Material"], material);
        let light = std::mem::size_of::<lights::LightTriangle>();
        assert_eq!(sizes["LightTriangle"], light);
        assert_eq!(sizes["Light"], std::mem::size_of::<lights::GpuLight>());
        assert_eq!(
            sizes["SkyCell"],
            std::mem::size_of::<environment::SkyCell>()
        );
        assert!(TRACE_WGSL.contains(&format!("CURVE_SAMPLES = {};", spectra::SAMPLES)));
    }
}

#[test]
fn slow_images_are_traced_in_bands_of_whole_workgroups() {
    assert_eq!(band_rows(0., [1920, 1080]), 1080);
    // 24 ms in all: two bands.
    assert_eq!(band_rows(24. / (100. * 80.), [100, 80]), 40);
    assert_eq!(band_rows(1., [1920, 1080]), 24);
    assert_eq!(band_rows(1., [3, 1]), 8);
}
