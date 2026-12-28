//! The Vulkan device with ray queries.
use std::sync::OnceLock;

const FEATURES: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY;

pub(crate) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    pub(crate) fn new() -> Result<Self, String> {
        let adapter = find_adapter()?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("scene-trace"),
            required_features: FEATURES,
            required_limits: adapter.limits(),
            // SAFETY: ray queries are experimental in wgpu; every BLAS
            // and TLAS is built from validated input before it is traced.
            experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            default_queue: Default::default(),
        }))
        .map_err(|error| format!("cannot open the Path Trace device: {error}"))?;
        Ok(Self { device, queue })
    }

    /// Run `work`, turning any wgpu error it raises into `Err`; wgpu would
    /// otherwise end the process.
    pub(crate) fn checked<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = work();
        let validation = pollster::block_on(validation.pop());
        let memory = pollster::block_on(memory.pop());
        match memory.or(validation) {
            Some(error) => Err(format!("Path Trace GPU error: {error}")),
            None => result,
        }
    }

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
            // shortcut: wgpu also has DX12 and Metal ray queries; enable each
            // once it has been tested on real hardware.
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    });
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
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
                "no Vulkan adapter was found".to_owned()
            } else {
                format!("found {}", names.join(", "))
            };
            Err(format!(
                "Path Trace needs a Vulkan GPU with ray query; {found}"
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
}
