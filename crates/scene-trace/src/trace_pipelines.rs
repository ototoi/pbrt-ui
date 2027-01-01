//! The path tracer compiled for what a scene uses. The driver takes seconds
//! for each, so a window can have them made while it goes on drawing.

use crate::device::Gpu;
use crate::scene::Uses;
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
            None => compile(gpu, &self.layout, key)?,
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
        let thread = std::thread::spawn(move || compile(&gpu, &layout, key));
        self.due.insert(key, thread);
    }
}

fn finish(thread: JoinHandle<Made>) -> Made {
    let failed = |_| Err("compiling the path tracer failed".into());
    thread.join().unwrap_or_else(failed)
}

fn compile(gpu: &Gpu, layout: &wgpu::PipelineLayout, (uses, reuses): Key) -> Made {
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
    ];
    let label = "scene-trace-paths";
    crate::pipeline(gpu, label, crate::TRACE_WGSL, Some(layout), &constants)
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
}
