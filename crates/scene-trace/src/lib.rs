//! A path tracer on GPU ray queries, matching pbrt's own materials. It shares
//! only the `protocol` scene package with `scene-view`.
mod device;
mod scene;

pub use scene::TraceNote;

pub struct TraceRenderer {
    gpu: device::Gpu,
}

impl TraceRenderer {
    /// Whether this machine can trace, or the reason it cannot.
    pub fn support() -> Result<(), String> {
        device::find_adapter().map(|_| ())
    }

    pub fn new() -> Result<Self, String> {
        Ok(Self {
            gpu: device::Gpu::new()?,
        })
    }
}
