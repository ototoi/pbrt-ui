//! The Vulkan or Metal device with ray queries.
use std::sync::OnceLock;

// shortcut: wgpu also has DX12 ray queries; add it once it has been tested on
// real hardware.
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::METAL);
const FEATURES: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY
    .union(wgpu::Features::TEXTURE_BINDING_ARRAY)
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING);

pub(crate) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub backend: wgpu::Backend,
    /// For `accel::build_tlas`.
    pub binds_tlas: OnceLock<wgpu::ComputePipeline>,
}

impl Gpu {
    pub(crate) fn new() -> Result<Self, String> {
        Self::open(&find_adapter()?)
    }

    fn open(adapter: &wgpu::Adapter) -> Result<Self, String> {
        // Only makes the denoiser faster.
        let half_floats = adapter.features() & wgpu::Features::SHADER_F16;
        Self::open_with(adapter, FEATURES | half_floats)
    }

    #[cfg(test)]
    pub(crate) fn without_f16() -> Result<Self, String> {
        Self::open_with(&find_adapter()?, FEATURES)
    }

    fn open_with(adapter: &wgpu::Adapter, features: wgpu::Features) -> Result<Self, String> {
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("scene-trace"),
            required_features: features,
            required_limits: adapter.limits(),
            // SAFETY: ray queries are experimental in wgpu; every BLAS
            // and TLAS is built from validated input before it is traced.
            experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            default_queue: Default::default(),
        }))
        .map_err(|error| format!("cannot open the Path Trace device: {error}"))?;
        Ok(Self {
            device,
            queue,
            backend: adapter.get_info().backend,
            binds_tlas: OnceLock::new(),
        })
    }

    /// Run `work`, turning any wgpu error it raises into `Err`; wgpu would
    /// otherwise end the process.
    pub(crate) fn checked<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let result = work();
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        let memory = pollster::block_on(memory.pop());
        match memory.or(validation).or(internal) {
            Some(error) => Err(format!("Path Trace GPU error: {error}")),
            None => result,
        }
    }

    /// A buffer holding `contents`, whose length must be a nonzero multiple of 4.
    /// The device survives running out of GPU memory for the buffer itself,
    /// but wgpu gives it up when the memory for the upload runs out.
    pub(crate) fn buffer(
        &self,
        label: &str,
        contents: &[u8],
        usage: wgpu::BufferUsages,
    ) -> Result<wgpu::Buffer, String> {
        // Not `create_buffer_init`: it panics when the allocation fails.
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: contents.len() as u64,
            usage,
            mapped_at_creation: true,
        });
        buffer
            .get_mapped_range_mut(..)
            .map_err(|error| format!("cannot fill the {label} buffer: {error}"))?
            .copy_from_slice(contents);
        buffer.unmap();
        Ok(buffer)
    }

    /// wgpu panics here when the device is lost.
    pub(crate) fn wait(&self) -> Result<(), String> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|error| format!("Path Trace GPU wait failed: {error}"))
    }

    /// Submit `encoder`, then return what it left in `buffer`.
    pub(crate) fn read(
        &self,
        mut encoder: wgpu::CommandEncoder,
        buffer: &wgpu::Buffer,
    ) -> Result<Vec<u8>, String> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-trace-readback"),
            size: buffer.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, buffer.size());
        self.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.wait()?;
        receiver
            .recv()
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("cannot read the image back: {error}"))?;
        let bytes = staging
            .slice(..)
            .get_mapped_range()
            .map_err(|error| format!("cannot read the image back: {error}"))?
            .to_vec();
        Ok(bytes)
    }
}

/// The adapter to trace on. This never opens a device: the Intel UHD 620
/// Vulkan driver kills the process in `request_device`.
pub(crate) fn find_adapter() -> Result<wgpu::Adapter, String> {
    // One instance for the whole process: the NVIDIA driver cannot be loaded
    // again after about 12 rounds of unloading it with the last instance.
    static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();
    let instance = INSTANCE.get_or_init(|| {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: BACKENDS,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    });
    let mut adapters = pollster::block_on(instance.enumerate_adapters(BACKENDS));
    let candidates: Vec<_> = adapters
        .iter()
        .map(|adapter| {
            (
                adapter.features().contains(FEATURES),
                adapter.get_info().device_type,
            )
        })
        .collect();
    match choose(&candidates) {
        Some(index) => Ok(adapters.swap_remove(index)),
        None => {
            let names: Vec<_> = adapters.iter().map(|a| a.get_info().name).collect();
            let found = if names.is_empty() {
                "no Vulkan or Metal adapter was found".to_owned()
            } else {
                format!("found {}", names.join(", "))
            };
            Err(format!(
                "Path Trace needs a Vulkan or Metal GPU with ray query; {found}"
            ))
        }
    }
}

/// Pick from `(has ray query, type)`, preferring a discrete GPU.
fn choose(candidates: &[(bool, wgpu::DeviceType)]) -> Option<usize> {
    let usable =
        |(ray_query, kind): (bool, wgpu::DeviceType)| ray_query && kind != wgpu::DeviceType::Cpu;
    candidates
        .iter()
        .position(|c| usable(*c) && c.1 == wgpu::DeviceType::DiscreteGpu)
        .or_else(|| candidates.iter().position(|c| usable(*c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_discrete_adapter_with_ray_query_wins() {
        use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};
        assert_eq!(
            choose(&[(true, IntegratedGpu), (true, DiscreteGpu)]),
            Some(1)
        );
        assert_eq!(
            choose(&[(false, DiscreteGpu), (true, IntegratedGpu)]),
            Some(1)
        );
        assert_eq!(choose(&[(false, DiscreteGpu)]), None);
        // A software rasteriser is too slow to offer as a preview.
        assert_eq!(choose(&[(true, Cpu)]), None);
        assert_eq!(choose(&[]), None);
    }

    /// A budget threshold makes wgpu refuse the allocation without filling
    /// the GPU. 400 MiB is over it where the CPU sees 256 MiB of GPU memory.
    /// wgpu has no such threshold on Metal.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    #[ignore = "requires a Vulkan adapter with ray query"]
    fn running_out_of_memory_is_an_error() {
        let mut descriptor = wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        };
        descriptor.memory_budget_thresholds.for_resource_creation = Some(50);
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
            .into_iter()
            .find(|adapter| adapter.features().contains(FEATURES))
            .unwrap();
        let gpu = Gpu::open(&adapter).unwrap();
        let contents = vec![0; 400 << 20];
        let error = gpu
            .checked(|| gpu.buffer("too big", &contents, wgpu::BufferUsages::STORAGE))
            .unwrap_err();
        assert!(error.to_lowercase().contains("memory"), "{error}");
        // The upload is what fails here, so the device is lost; using it
        // again is an error too, not a panic.
        assert!(
            gpu.checked(|| gpu.buffer("small", &[0; 4], wgpu::BufferUsages::STORAGE))
                .is_err()
        );
    }
}
