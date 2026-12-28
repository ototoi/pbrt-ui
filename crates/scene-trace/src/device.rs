//! The Vulkan device with ray queries.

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
}

/// The adapter to trace on. This never opens a device: the Intel UHD 620
/// Vulkan driver kills the process in `request_device`.
pub(crate) fn find_adapter() -> Result<wgpu::Adapter, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        // shortcut: wgpu also has DX12 and Metal ray queries; enable each
        // once it has been tested on real hardware.
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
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
