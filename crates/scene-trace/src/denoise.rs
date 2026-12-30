//! Intel Open Image Denoise's trained network, run by our own shaders.
mod tza;

use crate::Gpu;
use half::f16;
use std::collections::BTreeMap;

/// Which of the trained networks to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Model {
    /// The quick one, for a view that moves.
    Small,
    Standard,
}

impl Model {
    /// See NOTICE for where they are from.
    fn weights(self) -> &'static [u8] {
        match self {
            Model::Small => include_bytes!("../assets/rt_hdr_alb_nrm_small.tza"),
            Model::Standard => include_bytes!("../assets/rt_hdr_alb_nrm.tza"),
        }
    }
}

const CONVOLUTION_WGSL: &str = include_str!("denoise/convolution.wgsl");
const POOL_WGSL: &str = include_str!("denoise/pool.wgsl");
const PROCESS_WGSL: &str = include_str!("denoise/process.wgsl");

/// `Features` in process.wgsl.
pub(crate) const FEATURE_BYTES: u64 = 32;

/// The size of the pictures changes, but not what is here.
struct Layer {
    pipeline: wgpu::ComputePipeline,
    weights: wgpu::Buffer,
    bias: wgpu::Buffer,
    /// Vectors of 4 channels it makes.
    blocks: u32,
    tile: Tile,
}

/// X, Y and ROWS in convolution.wgsl.
#[derive(Clone, Copy)]
struct Tile {
    blocks: u32,
    threads: u32,
    rows: u32,
}

struct Step {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    groups: [u32; 3],
}

/// Everything to denoise pictures of one size, in the order to run it.
struct Workspace {
    model: Model,
    size: [u32; 2],
    color: wgpu::Buffer,
    features: wgpu::Buffer,
    steps: Vec<Step>,
    /// Of the buffers for the layers.
    #[cfg(test)]
    bytes: u64,
}

#[derive(Default)]
pub(crate) struct Denoiser {
    layers: BTreeMap<(Model, &'static str), Layer>,
    pools: BTreeMap<u32, wgpu::ComputePipeline>,
    /// `bin`, `expose`, `before` and `after` in process.wgsl.
    process: Vec<wgpu::ComputePipeline>,
    workspace: Option<Workspace>,
}

/// Buffers for what the layers make. One is used again once nothing reads
/// what it holds.
struct Memory<'a> {
    gpu: &'a Gpu,
    free: Vec<wgpu::Buffer>,
    #[cfg(test)]
    bytes: u64,
}

impl Memory<'_> {
    fn take(&mut self, size: u64) -> wgpu::Buffer {
        let fits = |buffer: &wgpu::Buffer| (size..=2 * size).contains(&buffer.size());
        match self.free.iter().position(fits) {
            Some(index) => self.free.swap_remove(index),
            None => {
                #[cfg(test)]
                {
                    self.bytes += size;
                }
                crate::output(self.gpu, "scene-trace-layer", size)
            }
        }
    }
}

/// What a layer made.
#[derive(Clone)]
struct Made {
    buffer: wgpu::Buffer,
    blocks: u32,
}

impl Denoiser {
    /// Free what depends on the size of the pictures.
    pub(crate) fn forget_size(&mut self) {
        self.workspace = None;
    }

    /// Replace `color`, linear sRGB in vectors of 4, by a picture without
    /// noise. `features` holds `Features` as in process.wgsl.
    pub(crate) fn run(
        &mut self,
        gpu: &Gpu,
        model: Model,
        size: [u32; 2],
        color: &wgpu::Buffer,
        features: &wgpu::Buffer,
    ) -> Result<(), String> {
        let ready = self.workspace.as_ref().is_some_and(|w| {
            (w.model, w.size, &w.color, &w.features) == (model, size, color, features)
        });
        if !ready {
            // Free the old one before making the new.
            self.workspace = None;
            self.workspace = Some(self.prepare(gpu, model, size, color, features)?);
        }
        let workspace = self.workspace.as_ref().expect("made above");
        gpu.checked(|| {
            for step in &workspace.steps {
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&step.pipeline);
                    pass.set_bind_group(0, &step.bindings, &[]);
                    let [x, y, z] = step.groups;
                    pass.dispatch_workgroups(x, y, z);
                }
                // One by one: the window is drawn between submits.
                gpu.queue.submit([encoder.finish()]);
            }
            Ok(())
        })
    }

    fn prepare(
        &mut self,
        gpu: &Gpu,
        model: Model,
        size: [u32; 2],
        color: &wgpu::Buffer,
        features: &wgpu::Buffer,
    ) -> Result<Workspace, String> {
        if self.process.is_empty() {
            let entries = ["bin", "expose", "before", "after"];
            let made = entries.map(|entry| compute(gpu, "", PROCESS_WGSL, entry));
            self.process = made.into_iter().collect::<Result<_, _>>()?;
        }
        self.load(gpu, model)?;
        gpu.checked(|| self.steps(gpu, model, size, color, features))
    }

    /// Make the pipelines and upload the weights of `model`, once.
    fn load(&mut self, gpu: &Gpu, model: Model) -> Result<(), String> {
        if self.layers.contains_key(&(model, LAYERS[0].0)) {
            return Ok(());
        }
        let tensors = tza::parse(model.weights())?;
        // What each layer makes, by its name.
        let mut channels = BTreeMap::from([("input", INPUT_CHANNELS)]);
        let mut layers = Vec::new();
        for (name, from, skip) in LAYERS {
            let tensor = |part: &str| {
                let name = format!("{name}.{part}");
                tensors.get(&name).ok_or(format!("no weights for {name}"))
            };
            let (weights, bias) = (tensor("weight")?, tensor("bias")?);
            let [made, taken, 3, 3] = weights.dims[..] else {
                return Err(format!("{name} is not a 3x3 convolution"));
            };
            let from = channels[from];
            let skip = skip.map_or(0, |skip| channels[skip]);
            // Vectors of 4 are filled except at the end.
            if taken != from + skip || (skip > 0 && from % 4 != 0) || bias.dims != [made] {
                return Err(format!("{name} does not fit the layers before it"));
            }
            channels.insert(name, made);
            let blocks = made.div_ceil(4) as u32;
            let tile = match blocks {
                1 => Tile {
                    blocks: 1,
                    threads: 32,
                    rows: 4,
                },
                _ if blocks.is_multiple_of(8) => Tile {
                    blocks: 8,
                    threads: 8,
                    rows: 8,
                },
                _ => Tile {
                    blocks: 4,
                    threads: 8,
                    rows: 8,
                },
            };
            let constants = format!(
                "const DECODES = {};\nconst FROM = {}u;\nconst SKIP = {}u;\nconst OUT = {blocks}u;\n\
                 const X = {}u;\nconst Y = {}u;\nconst ROWS = {}u;\n",
                skip > 0,
                from.div_ceil(4),
                skip.div_ceil(4),
                tile.blocks,
                tile.threads,
                tile.rows,
            );
            let mut offsets = bias.values.iter().map(|v| v.to_f32()).collect::<Vec<_>>();
            offsets.resize(4 * blocks as usize, 0.);
            let usage = wgpu::BufferUsages::STORAGE;
            let packed = real_bytes(gpu, &packed(&weights.values, made, taken));
            let upload = |label, bytes: &[u8]| gpu.checked(|| gpu.buffer(label, bytes, usage));
            let layer = Layer {
                pipeline: compute(gpu, &constants, CONVOLUTION_WGSL, "main")?,
                weights: upload("scene-trace-weights", &packed)?,
                bias: upload("scene-trace-bias", bytemuck::cast_slice(&offsets))?,
                blocks,
                tile,
            };
            layers.push(((model, name), layer));
            if POOLED.contains(&name) && !self.pools.contains_key(&blocks) {
                let constants = format!("const OUT = {blocks}u;\n");
                let pool = compute(gpu, &constants, POOL_WGSL, "main")?;
                self.pools.insert(blocks, pool);
            }
        }
        self.layers.extend(layers);
        Ok(())
    }

    fn steps(
        &self,
        gpu: &Gpu,
        model: Model,
        size: [u32; 2],
        color: &wgpu::Buffer,
        features: &wgpu::Buffer,
    ) -> Result<Workspace, String> {
        let padded = size.map(|side| side.next_multiple_of(16));
        let bins = size.map(|side| side.div_ceil(16));
        let uniform = |values: &[u32]| {
            let bytes = bytemuck::cast_slice(values);
            gpu.buffer("scene-trace-sizes", bytes, wgpu::BufferUsages::UNIFORM)
        };
        let sizes = uniform(&[size, padded, bins].concat())?;
        let mut memory = Memory {
            gpu,
            free: Vec::new(),
            #[cfg(test)]
            bytes: 0,
        };
        let real = if has_f16(gpu) { 2 } else { 4 };
        // Of a picture of the network, at each of its 5 sizes.
        let bytes = |level: u32, blocks: u32| {
            let pixels = u64::from(padded[0] >> level) * u64::from(padded[1] >> level);
            pixels * u64::from(blocks) * 4 * real
        };
        let levels = (0..5).map(|level| uniform(&padded.map(|side| side >> level)));
        let levels = levels.collect::<Result<Vec<_>, _>>()?;

        let exposure = memory.take(4 * (1 + u64::from(bins[0]) * u64::from(bins[1])));
        let input = Made {
            blocks: INPUT_CHANNELS.div_ceil(4) as u32,
            buffer: memory.take(bytes(0, 3)),
        };
        let mut steps = Vec::new();
        let mut step =
            |pipeline: &wgpu::ComputePipeline, groups, buffers: &[(u32, &wgpu::Buffer)]| {
                let entries: Vec<_> = buffers
                    .iter()
                    .map(|(binding, buffer)| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: buffer.as_entire_binding(),
                    })
                    .collect();
                let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("scene-trace-denoise"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &entries,
                });
                let pipeline = pipeline.clone();
                steps.push(Step {
                    pipeline,
                    bindings,
                    groups,
                });
            };
        let tiles = |[width, height]: [u32; 2]| [width.div_ceil(8), height.div_ceil(8), 1];
        let [bin, expose, before, after] = &self.process[..] else {
            unreachable!("made in prepare")
        };
        step(bin, tiles(bins), &[(0, &sizes), (1, color), (3, &exposure)]);
        step(expose, [1; 3], &[(0, &sizes), (3, &exposure)]);
        let buffers = [
            (0, &sizes),
            (1, color),
            (2, features),
            (3, &exposure),
            (4, &input.buffer),
        ];
        step(before, tiles(padded), &buffers);

        let mut made = BTreeMap::from([("input", input)]);
        let mut level = 0;
        for (index, (name, from, skip)) in LAYERS.into_iter().enumerate() {
            // A decoder's first layer enlarges what it takes.
            if skip.is_some() {
                level -= 1;
            }
            let layer = &self.layers[&(model, name)];
            let source = made[from].buffer.clone();
            let beside = skip.map_or(source.clone(), |skip| made[skip].buffer.clone());
            let result = memory.take(bytes(level, layer.blocks));
            let pixels = (padded[0] >> level) * (padded[1] >> level);
            let count = pixels.div_ceil(layer.tile.threads * layer.tile.rows);
            // A dispatch takes no more than 65535 along each axis.
            let deep = count.div_ceil(1 << 15);
            let groups = [
                count.div_ceil(deep),
                layer.blocks.div_ceil(layer.tile.blocks),
                deep,
            ];
            let buffers = [
                (0, &levels[level as usize]),
                (1, &layer.weights),
                (2, &layer.bias),
                (3, &source),
                (4, &beside),
                (5, &result),
            ];
            step(&layer.pipeline, groups, &buffers);
            let mut result = Made {
                buffer: result,
                blocks: layer.blocks,
            };
            if POOLED.contains(&name) {
                let smaller = memory.take(bytes(level + 1, layer.blocks));
                let half = padded.map(|side| side >> (level + 1));
                let buffers = [
                    (0, &levels[level as usize]),
                    (1, &result.buffer),
                    (2, &smaller),
                ];
                step(&self.pools[&layer.blocks], tiles(half), &buffers);
                memory
                    .free
                    .push(std::mem::replace(&mut result.buffer, smaller));
                level += 1;
            }
            made.insert(name, result);
            let later = &LAYERS[index + 1..];
            let done = |name: &&str| later.iter().all(|(_, a, b)| a != name && *b != Some(*name));
            for name in [Some(from), skip].into_iter().flatten().filter(done) {
                memory
                    .free
                    .extend(made.remove(name).map(|made| made.buffer));
            }
        }
        let output = &made[LAYERS[LAYERS.len() - 1].0];
        assert_eq!(output.blocks, 1);
        let buffers = [(0, &sizes), (1, color), (3, &exposure), (5, &output.buffer)];
        step(after, tiles(size), &buffers);
        Ok(Workspace {
            model,
            size,
            color: color.clone(),
            features: features.clone(),
            steps,
            #[cfg(test)]
            bytes: memory.bytes,
        })
    }
}

/// Color, albedo and normal.
const INPUT_CHANNELS: usize = 9;

/// The network (training/model.py of Open Image Denoise): each layer's name,
/// the one it takes, and for a decoder's first the one it takes besides.
const LAYERS: [(&str, &str, Option<&str>); 16] = [
    ("enc_conv0", "input", None),
    ("enc_conv1", "enc_conv0", None),
    ("enc_conv2", "enc_conv1", None),
    ("enc_conv3", "enc_conv2", None),
    ("enc_conv4", "enc_conv3", None),
    ("enc_conv5a", "enc_conv4", None),
    ("enc_conv5b", "enc_conv5a", None),
    ("dec_conv4a", "enc_conv5b", Some("enc_conv3")),
    ("dec_conv4b", "dec_conv4a", None),
    ("dec_conv3a", "dec_conv4b", Some("enc_conv2")),
    ("dec_conv3b", "dec_conv3a", None),
    ("dec_conv2a", "dec_conv3b", Some("enc_conv1")),
    ("dec_conv2b", "dec_conv2a", None),
    ("dec_conv1a", "dec_conv2b", Some("input")),
    ("dec_conv1b", "dec_conv1a", None),
    ("dec_conv0", "dec_conv1b", None),
];
/// Those whose result is halved in size.
const POOLED: [&str; 4] = ["enc_conv1", "enc_conv2", "enc_conv3", "enc_conv4"];

fn has_f16(gpu: &Gpu) -> bool {
    gpu.device.features().contains(wgpu::Features::SHADER_F16)
}

/// `values` as `real` in the shaders.
fn real_bytes(gpu: &Gpu, values: &[f16]) -> Vec<u8> {
    if has_f16(gpu) {
        return values.iter().flat_map(|v| v.to_le_bytes()).collect();
    }
    values
        .iter()
        .flat_map(|v| v.to_f32().to_le_bytes())
        .collect()
}

/// `weights`, [made][taken][3][3], in the order convolution.wgsl reads them:
/// [neighbor][taken / 4][made / 4][taken % 4][made % 4].
fn packed(weights: &[f16], made: usize, taken: usize) -> Vec<f16> {
    let (rows, columns) = (made.div_ceil(4), taken.div_ceil(4));
    let mut packed = vec![f16::ZERO; 9 * columns * rows * 16];
    for (index, weight) in weights.iter().enumerate() {
        let (to, from, neighbor) = (index / 9 / taken, index / 9 % taken, index % 9);
        let block = (neighbor * columns + from / 4) * rows + to / 4;
        packed[16 * block + 4 * (from % 4) + to % 4] = *weight;
    }
    packed
}

fn compute(
    gpu: &Gpu,
    constants: &str,
    source: &str,
    entry: &str,
) -> Result<wgpu::ComputePipeline, String> {
    let real = if has_f16(gpu) {
        "enable f16;\nalias real = f16;\n"
    } else {
        "alias real = f32;\n"
    };
    gpu.checked(|| {
        let descriptor = wgpu::ShaderModuleDescriptor {
            label: Some("scene-trace-denoise"),
            source: wgpu::ShaderSource::Wgsl([real, constants, source].concat().into()),
        };
        // SAFETY: the shaders are ours. `steps` binds buffers as large as the
        // sizes it passes, no index they compute leaves those, their loops
        // end, and they divide by nothing that can be zero.
        let module = unsafe {
            let checks = wgpu::ShaderRuntimeChecks::unchecked();
            gpu.device.create_shader_module_trusted(descriptor, checks)
        };
        Ok(gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("scene-trace-denoise"),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    zero_initialize_workgroup_memory: false,
                    ..Default::default()
                },
                cache: None,
            }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 53;
    const HEIGHT: usize = 38;

    /// From tools/denoise-reference.py: color, albedo, normal, and what Open
    /// Image Denoise makes of them with the small and the standard network.
    fn reference() -> Vec<Vec<[f32; 3]>> {
        let bytes = include_bytes!("../assets/tests/denoised.bin");
        let values = bytes.as_chunks().0.iter();
        let values: Vec<_> = values.map(|b| f16::from_le_bytes(*b).to_f32()).collect();
        let images = values.as_chunks::<3>().0.chunks(WIDTH * HEIGHT);
        images.map(|image| image.to_vec()).collect()
    }

    fn denoise(
        gpu: &Gpu,
        model: Model,
        size: [u32; 2],
        color: &[[f32; 3]],
        albedo: &[[f32; 3]],
        normal: &[[f32; 3]],
    ) -> Vec<[f32; 3]> {
        // Sums of two samples.
        let features: Vec<[f32; 4]> = albedo
            .iter()
            .zip(normal)
            .flat_map(|(a, n)| [[a[0], a[1], a[2], 1.], [n[0], n[1], n[2], 0.]])
            .map(|v| v.map(|v| 2. * v))
            .collect();
        let color: Vec<_> = color.iter().map(|c| [c[0], c[1], c[2], 1.]).collect();
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
        let color = gpu
            .buffer("color", bytemuck::cast_slice(&color), usage)
            .unwrap();
        let features = bytemuck::cast_slice(&features);
        let features = gpu.buffer("features", features, usage).unwrap();
        let mut denoiser = Denoiser::default();
        denoiser.run(gpu, model, size, &color, &features).unwrap();
        let encoder = gpu.device.create_command_encoder(&Default::default());
        let bytes = gpu.read(encoder, &color).unwrap();
        let pixels = bytemuck::pod_collect_to_vec::<_, [f32; 4]>(&bytes);
        pixels.iter().map(|p| [p[0], p[1], p[2]]).collect()
    }

    /// The largest difference relative to the value, but no value counts as
    /// darker than 0.01.
    fn error(made: &[[f32; 3]], expected: &[[f32; 3]]) -> f32 {
        let pairs = made.as_flattened().iter().zip(expected.as_flattened());
        let errors = pairs.map(|(a, b)| (a - b).abs() / b.max(0.01));
        // Not `f32::max`, which would hide NaN.
        errors.fold(0., |most, e| if e <= most { most } else { e })
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter with ray query"]
    fn pictures_match_open_image_denoise() {
        let size = [WIDTH as u32, HEIGHT as u32];
        let images = reference();
        for gpu in [Gpu::new().unwrap(), Gpu::without_f16().unwrap()] {
            for (model, expected) in [(Model::Small, 3), (Model::Standard, 4)] {
                let run = |scale: f32| {
                    let color: Vec<_> = images[0].iter().map(|c| c.map(|v| v * scale)).collect();
                    let made = denoise(&gpu, model, size, &color, &images[1], &images[2]);
                    made.iter()
                        .map(|c| c.map(|v| v / scale))
                        .collect::<Vec<_>>()
                };
                for scale in [1., 1000.] {
                    let error = error(&run(scale), &images[expected]);
                    println!("{model:?} x{scale}, f16 {}: {error}", has_f16(&gpu));
                    assert!(error < 0.02, "{model:?} x{scale}: {error}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter with ray query"]
    fn odd_pictures_stay_finite() {
        let gpu = Gpu::new().unwrap();
        for size in [[1, 1], [3, 40], [17, 16]] {
            let pixels = (size[0] * size[1]) as usize;
            for color in [0., f32::NAN, 1e30, -1.] {
                let zero = vec![[0.; 3]; pixels];
                let color = vec![[color; 3]; pixels];
                let made = denoise(&gpu, Model::Small, size, &color, &zero, &zero);
                let good = |v: &f32| v.is_finite() && *v >= 0.;
                assert!(made.as_flattened().iter().all(good), "{size:?} {color:?}");
            }
        }
    }

    /// Run with `--release --nocapture`.
    #[test]
    #[ignore = "measures time on the GPU"]
    fn denoise_time() {
        let gpu = Gpu::new().unwrap();
        for [width, height] in [[960, 540], [1280, 720], [1920, 1080]] {
            let pixels = u64::from(width) * u64::from(height);
            let color = crate::output(&gpu, "color", 16 * pixels);
            let features = crate::output(&gpu, "features", FEATURE_BYTES * pixels);
            for model in [Model::Small, Model::Standard] {
                let mut denoiser = Denoiser::default();
                let mut run = || {
                    let started = std::time::Instant::now();
                    let size = [width, height];
                    denoiser.run(&gpu, model, size, &color, &features).unwrap();
                    gpu.wait().unwrap();
                    started.elapsed().as_secs_f64() * 1000.
                };
                let first = run();
                let mut times: Vec<_> = (0..15).map(|_| run()).collect();
                times.sort_by(f64::total_cmp);
                let bytes = denoiser.workspace.as_ref().unwrap().bytes;
                println!(
                    "{width}x{height} {model:?}: {:.1} ms, first {first:.0} ms, {} MiB",
                    times[7],
                    bytes >> 20
                );
            }
        }
    }
}
