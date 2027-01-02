//! The Path Trace display mode on the GPU worker.
use super::*;
use protocol::geometry::{DrawRecord, GeometryManifest, LightRecord};
use protocol::preview_update::{PreviewFrame as PosedFrame, PreviewUpdate};
use protocol::view::Camera;
use scene_trace::{FrameKind, Model, TraceNote, TraceRenderer};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The picture is good enough by then; the GPU rests.
pub(crate) const MAX_SAMPLES: u32 = 1024;
/// How long one frame may take while the view or the scene changes.
const INTERACTIVE_MILLISECONDS: f64 = 40.;
/// How long to accumulate before showing the result and looking at requests.
const BATCH: Duration = Duration::from_millis(100);
/// How long the tracer keeps its scene after another mode took over: coming
/// back is then immediate, and its GPU memory is not held for good.
const KEPT: Duration = Duration::from_secs(60);

/// How long a view has to be still before the denoiser runs. What it guesses
/// from the few samples of a moved camera or an edit swims from frame to frame,
/// and a slow drag must not switch between the two.
const SETTLED: Duration = Duration::from_millis(300);

enum Files {
    Resident(Arc<BTreeMap<String, Arc<[u8]>>>),
    /// The directory of the preview package, read when it is needed.
    Package(PathBuf),
}

/// The scene the worker shows, kept in every mode so that this one can start.
struct Source {
    manifest: Arc<GeometryManifest>,
    files: Files,
    /// What changed since `manifest`, but for the two below.
    posed: Option<PosedFrame>,
    draws: Vec<DrawRecord>,
    lights: Vec<LightRecord>,
}

/// What the tracer has not seen yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    #[default]
    Nothing,
    Placements,
    Scene,
}

pub(super) struct Traced {
    pub frame: PreviewFrame,
    pub samples: u32,
    /// For the Console, when the scene was loaded.
    pub notes: Option<Vec<String>>,
    /// Why the denoiser stopped, once; it stays off until it is asked for
    /// again.
    pub denoiser_failed: Option<String>,
}

/// The picture without noise that stays until there is a better one.
struct Denoised {
    frame: PreviewFrame,
    samples: u32,
    made: Instant,
}

#[derive(Default)]
pub(super) struct PathTrace {
    source: Option<Source>,
    change: Change,
    tracer: Option<TraceRenderer>,
    view: Option<(Camera, [u32; 2])>,
    /// The tracer draws at the view's size divided by this.
    divisor: u32,
    samples: u32,
    /// Show the samples as they are, without the denoiser.
    raw: bool,
    denoised: Option<Denoised>,
    /// When the view or the scene last changed, but for playback.
    moved: Option<Instant>,
    /// Milliseconds the denoiser and the read-back took per pixel in the last
    /// frame of a moving view.
    finish_cost: f64,
    /// Why it stopped; it stays so until the scene or the mode changes.
    failed: Option<String>,
    /// When another mode took over from the tracer that is still kept.
    left: Option<Instant>,
    /// Newer work waits: show what there is.
    hurry: Arc<AtomicBool>,
}

impl PathTrace {
    pub(super) fn new(hurry: Arc<AtomicBool>) -> Self {
        Self {
            hurry,
            ..Self::default()
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self {
            raw: self.raw,
            hurry: self.hurry.clone(),
            ..Self::default()
        };
    }

    pub(super) fn denoise(&mut self, on: bool) {
        self.raw = !on;
        self.denoised = None;
    }

    /// Another mode shows the scene; edits still reach `source`.
    pub(super) fn leave(&mut self) {
        self.failed = None;
        if self.tracer.is_some() {
            self.left.get_or_insert_with(Instant::now);
        }
    }

    /// How much longer to keep the tracer that another mode took over from.
    pub(super) fn kept_for(&self) -> Option<Duration> {
        Some(KEPT.saturating_sub(self.left?.elapsed()))
    }

    pub(super) fn install(&mut self, manifest: GeometryManifest, slot: PathBuf) {
        self.source = Some(Source {
            draws: manifest.draws.clone(),
            lights: manifest.lights.clone(),
            manifest: Arc::new(manifest),
            files: Files::Package(slot),
            posed: None,
        });
        self.changed(Change::Scene);
    }

    /// Follow an update the raster renderer has applied.
    pub(super) fn apply(&mut self, update: PreviewUpdate) {
        let (resources, mut frame) = match update {
            PreviewUpdate::InstallBase {
                resources, frame, ..
            }
            | PreviewUpdate::UpdateAppearance {
                resources, frame, ..
            } => (Some(resources), frame),
            PreviewUpdate::ApplyFrame { frame, .. } => (None, frame),
            PreviewUpdate::UpToDate { .. } | PreviewUpdate::Waiting { .. } => return,
        };
        let draws = std::mem::take(&mut frame.draws);
        let lights = std::mem::take(&mut frame.lights);
        if let Some(resources) = resources {
            self.source = Some(Source {
                manifest: resources.manifest.clone(),
                files: Files::Resident(resources.blobs.clone()),
                posed: Some(frame),
                draws,
                lights,
            });
            self.changed(Change::Scene);
        } else if let Some(source) = &mut self.source {
            let before = source.posed.as_ref().map(|posed| &posed.deformed_meshes);
            let same_shapes = match before {
                Some(before) => *before == frame.deformed_meshes,
                None => frame.deformed_meshes.is_empty(),
            };
            source.posed = Some(frame);
            source.draws = draws;
            source.lights = lights;
            // shortcut: a deformed mesh loads the whole scene again; update
            // its BLAS alone when characters play too slowly.
            self.changed(if same_shapes {
                Change::Placements
            } else {
                Change::Scene
            });
        }
    }

    pub(super) fn place(&mut self, draws: Vec<DrawRecord>, lights: Option<Vec<LightRecord>>) {
        if let Some(source) = &mut self.source {
            source.draws = draws;
            if let Some(lights) = lights {
                source.lights = lights;
            }
            self.changed(Change::Placements);
        }
    }

    pub(super) fn move_draws(&mut self, moved: &[(usize, Vec<[f64; 16]>)]) {
        if let Some(source) = &mut self.source {
            for (index, matrices) in moved {
                if let Some(draw) = source.draws.get_mut(*index) {
                    draw.world_from_object.clone_from(matrices);
                }
            }
            self.changed(Change::Placements);
        }
    }

    fn changed(&mut self, change: Change) {
        self.change = self.change.max(change);
        self.failed = None;
    }

    /// Trace the next samples. The first ones of a view or scene come alone,
    /// and smaller when that is what it takes to follow the mouse. Only the
    /// playback of an animation denoises them.
    pub(super) fn render(
        &mut self,
        camera: ViewerCamera,
        size: [u32; 2],
        playing: bool,
    ) -> Result<Traced, String> {
        if let Some(reason) = &self.failed {
            return Err(reason.clone());
        }
        self.left = None;
        let camera = camera.to_protocol();
        let again = self.tracer.is_some();
        let mut result = self.attempt(&camera, size, playing);
        if result.is_err() {
            self.release();
            // The device may have been lost; a new one gets one chance.
            if again {
                result = self.attempt(&camera, size, playing);
            }
        }
        if let Err(reason) = &result {
            self.release();
            self.failed = Some(reason.clone());
        }
        result
    }

    /// wgpu panics on some errors, such as a lost device. The worker thread
    /// has to survive them.
    fn attempt(
        &mut self,
        camera: &Camera,
        size: [u32; 2],
        playing: bool,
    ) -> Result<Traced, String> {
        catch_unwind(AssertUnwindSafe(|| self.trace(camera, size, playing))).unwrap_or_else(
            |panic| {
                let reason = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied())
                    .unwrap_or("unknown error");
                Err(format!("the path tracer stopped: {reason}"))
            },
        )
    }

    pub(super) fn release(&mut self) {
        let tracer = self.tracer.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(tracer)));
        self.left = None;
        self.view = None;
        self.denoised = None;
        self.change = Change::Scene;
    }

    fn trace(&mut self, camera: &Camera, size: [u32; 2], playing: bool) -> Result<Traced, String> {
        let source = self.source.as_ref().ok_or("no scene is loaded")?;
        let tracer = match &mut self.tracer {
            Some(tracer) => tracer,
            None => {
                self.change = Change::Scene;
                let tracer = self.tracer.insert(TraceRenderer::new()?);
                tracer.compile_in_background();
                tracer
            }
        };
        let mut notes = None;
        let moved = self.change == Change::Placements
            && tracer.update_placements(&source.draws, &source.lights)?;
        if self.change != Change::Nothing && !moved {
            source.load(tracer)?;
            notes = Some(note_lines(tracer.notes()));
        }
        let view = Some((camera.clone(), size));
        let fresh = self.change != Change::Nothing || self.view != view;
        self.change = Change::Nothing;
        let divisor = if fresh {
            divisor(tracer.pixel_cost() + self.finish_cost, size)
        } else {
            1
        };
        let resized = divisor != self.divisor;
        if fresh || resized {
            tracer.set_view(camera, size.map(|side| side.div_ceil(divisor)))?;
            (self.view, self.divisor, self.samples) = (view, divisor, 0);
        }
        let started = Instant::now();
        while self.samples < MAX_SAMPLES {
            let step = Instant::now();
            // The denoiser of a playback needs samples that share no lights.
            let progress = if fresh && !playing {
                tracer.step_moving()?
            } else {
                tracer.step()?
            };
            self.samples = progress.samples;
            if fresh
                || self.hurry.load(Ordering::Relaxed)
                || started.elapsed() + step.elapsed() > BATCH
            {
                break;
            }
        }
        let traced = started.elapsed();
        let mut denoiser_failed = None;
        let mut frame = None;
        if fresh {
            self.denoised = None;
            if !playing {
                self.moved = Some(Instant::now());
            }
        }
        let still = self.moved.is_none_or(|moved| moved.elapsed() >= SETTLED);
        if !self.raw && (playing || !fresh && (still || self.samples >= MAX_SAMPLES)) {
            let last = self.denoised.as_ref();
            let last = last.map(|last| (last.samples, last.made.elapsed()));
            let hurried = last.is_some() && self.hurry.load(Ordering::Relaxed);
            if !fresh && (hurried || !denoise_again(self.samples, last)) {
                frame = self.denoised.as_ref().map(|last| last.frame.clone());
            } else {
                let model = if fresh { Model::Small } else { Model::Standard };
                match tracer.frame(FrameKind::Denoised(model)) {
                    Ok(made) => frame = Some(enlarged(made, size, tracer.backend())),
                    Err(reason) => {
                        self.raw = true;
                        self.denoised = None;
                        denoiser_failed = Some(reason);
                    }
                }
                if !fresh {
                    self.denoised = frame.clone().map(|frame| Denoised {
                        frame,
                        samples: self.samples,
                        made: Instant::now(),
                    });
                }
            }
        }
        let frame = match frame {
            Some(frame) => frame,
            None => enlarged(tracer.frame(FrameKind::Raw)?, size, tracer.backend()),
        };
        // The first frame of a size also makes the buffers.
        if fresh && (!resized || self.finish_cost == 0.) {
            let pixels = size.map(|side| f64::from(side.div_ceil(divisor)));
            let finished = started.elapsed() - traced;
            self.finish_cost = finished.as_secs_f64() * 1e3 / (pixels[0] * pixels[1]);
        }
        Ok(Traced {
            frame,
            // A view that only seems to have moved keeps its samples.
            samples: self.samples.min(MAX_SAMPLES),
            notes,
            denoiser_failed,
        })
    }
}

impl Source {
    fn load(&self, tracer: &mut TraceRenderer) -> Result<(), String> {
        let mut manifest = self.manifest.as_ref().clone();
        let mut deformed = &BTreeMap::new();
        if let Some(posed) = &self.posed {
            posed.apply_to(&mut manifest);
            deformed = &posed.deformed_meshes;
        }
        manifest.draws.clone_from(&self.draws);
        manifest.lights.clone_from(&self.lights);
        match &self.files {
            Files::Resident(files) => tracer.set_posed_scene(&manifest, files, deformed),
            Files::Package(slot) => {
                let names = self.manifest.blobs.keys().cloned().collect();
                let files = scene_parse::read_preview_blobs(slot, &self.manifest, &names)
                    .map_err(|error| error.to_string())?;
                tracer.set_posed_scene(&manifest, &files, deformed)
            }
        }
    }
}

/// Whether a still view with `samples` is worth denoising again after the last
/// time, which had fewer.
fn denoise_again(samples: u32, last: Option<(u32, Duration)>) -> bool {
    let Some((before, ago)) = last else {
        return true;
    };
    samples > before
        && (samples >= MAX_SAMPLES
            || ago >= Duration::from_secs(10)
            || samples >= (2 * before).max(4) && ago >= Duration::from_millis(500))
}

/// How much smaller each side has to be for a frame that is quick enough.
fn divisor(pixel_cost: f64, [width, height]: [u32; 2]) -> u32 {
    let full = pixel_cost * f64::from(width) * f64::from(height);
    [1, 2]
        .into_iter()
        .find(|divisor| full / f64::from(divisor * divisor) <= INTERACTIVE_MILLISECONDS)
        .unwrap_or(4)
}

/// `frame` at `size`, each pixel repeated.
fn enlarged(frame: scene_trace::Frame, size: [u32; 2], backend: &str) -> PreviewFrame {
    let [width, height] = size;
    let (mut rgba, mut pick_ids) = (frame.rgba, frame.pick_ids);
    if [frame.width, frame.height] != size {
        let row = |y: u32| {
            let y = u64::from(y) * u64::from(frame.height) / u64::from(height);
            (0..width).map(move |x| {
                let x = u64::from(x) * u64::from(frame.width) / u64::from(width);
                (y * u64::from(frame.width) + x) as usize
            })
        };
        let pixels = rgba.as_chunks::<4>().0;
        rgba = (0..height)
            .flat_map(|y| row(y).flat_map(|at| pixels[at]))
            .collect();
        pick_ids = (0..height)
            .flat_map(|y| row(y).map(|at| pick_ids[at]))
            .collect();
    }
    PreviewFrame {
        rgba,
        pick_ids,
        width,
        height,
        backend: backend.into(),
    }
}

/// Each message once, with the number of shapes it is about.
fn note_lines(notes: &[TraceNote]) -> Vec<String> {
    let mut shapes = BTreeMap::<&str, usize>::new();
    for note in notes {
        *shapes.entry(&note.message).or_default() += usize::from(note.pick_id.is_some());
    }
    let line = |(message, shapes): (&str, usize)| match shapes {
        0 => format!("Path Trace: {message}"),
        1 => format!("Path Trace: {message} (1 shape)"),
        _ => format!("Path Trace: {message} ({shapes} shapes)"),
    };
    shapes.into_iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_scenes_are_drawn_smaller_while_they_change() {
        let size = [1000, 1000];
        assert_eq!(divisor(0., size), 1);
        assert_eq!(divisor(40e-6, size), 1);
        assert_eq!(divisor(41e-6, size), 2);
        assert_eq!(divisor(161e-6, size), 4);
        assert_eq!(divisor(1., size), 4);
    }

    #[test]
    fn a_still_view_is_denoised_when_it_has_many_more_samples() {
        let again = |samples, before, ago| {
            denoise_again(samples, Some((before, Duration::from_millis(ago))))
        };
        assert!(denoise_again(1, None));
        assert!(!again(3, 1, 600) && again(4, 1, 600));
        assert!(!again(4, 1, 400));
        assert!(!again(199, 100, 9000) && again(200, 100, 600));
        assert!(again(101, 100, 10_000) && !again(100, 100, 10_000));
        assert!(again(MAX_SAMPLES, MAX_SAMPLES - 1, 0));
        assert!(!again(MAX_SAMPLES, MAX_SAMPLES, 20_000));
    }

    #[test]
    fn the_denoiser_stays_off_with_another_scene() {
        let mut path = PathTrace::default();
        assert!(!path.raw);
        path.denoise(false);
        path.clear();
        assert!(path.raw);
    }

    #[test]
    fn a_small_frame_is_enlarged_with_its_pick_ids() {
        let frame = scene_trace::Frame {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
            pick_ids: vec![7, 9],
        };
        let large = enlarged(frame, [3, 2], "metal");
        assert_eq!((large.width, large.height), (3, 2));
        assert_eq!(large.backend, "metal");
        assert_eq!(large.pick_ids, [7, 7, 9, 7, 7, 9]);
        assert_eq!(large.rgba[..12], [1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(large.rgba.len(), 24);
    }

    #[test]
    fn a_note_is_logged_once_with_its_shapes() {
        let note = |pick_id, message: &str| TraceNote {
            pick_id,
            message: message.into(),
        };
        let notes = [
            note(Some(1), "gray"),
            note(None, "sky"),
            note(Some(2), "gray"),
            note(Some(2), "flat"),
        ];
        assert_eq!(
            note_lines(&notes),
            [
                "Path Trace: flat (1 shape)",
                "Path Trace: gray (2 shapes)",
                "Path Trace: sky"
            ]
        );
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter with ray query"]
    fn a_still_view_ends_early_when_newer_work_waits() {
        let directory = tempfile::tempdir().unwrap();
        let scene = directory.path().join("scene.pbrt");
        std::fs::write(&scene, "WorldBegin\nShape \"sphere\"\n").unwrap();
        let scene = scene_parse::parse_scene(scene, Default::default()).unwrap();
        let hurry = Arc::new(AtomicBool::new(false));
        let mut path = PathTrace::new(hurry.clone());
        path.install(scene.manifest, PathBuf::new());
        let blobs = scene
            .blobs
            .into_iter()
            .map(|(name, bytes)| (name, bytes.into()));
        path.source.as_mut().unwrap().files = Files::Resident(Arc::new(blobs.collect()));
        // Compiles nothing on other threads: the driver crashes when a process
        // ends meanwhile.
        path.tracer = Some(TraceRenderer::new().unwrap());
        let camera = ViewerCamera::frame(None, 1.);
        let mut draw = || path.render(camera, [8, 8], false).unwrap().samples;
        assert_eq!(draw(), 1);
        hurry.store(true, Ordering::Relaxed);
        assert_eq!((draw(), draw()), (2, 3));
        hurry.store(false, Ordering::Relaxed);
        assert!(draw() > 4);
        // A moved camera shows its samples until it rests, playback does not.
        path.moved = Instant::now().checked_sub(SETTLED);
        path.render(camera, [8, 8], false).unwrap();
        assert!(path.denoised.is_some());
        path.render(camera, [8, 9], false).unwrap();
        // One sample, not all of them in one batch.
        hurry.store(true, Ordering::Relaxed);
        path.render(camera, [8, 9], false).unwrap();
        assert!(path.denoised.is_none());
        path.render(camera, [8, 9], true).unwrap();
        assert!(path.denoised.is_some());
    }

    #[test]
    fn a_tracer_is_kept_for_a_while_after_its_mode() {
        let mut path = PathTrace::default();
        path.leave();
        assert_eq!(path.kept_for(), None, "there is none");
        let ago = |seconds| Instant::now().checked_sub(Duration::from_secs(seconds));
        path.left = ago(20);
        let left = path.kept_for().unwrap().as_secs();
        assert!((38..=40).contains(&left), "{left}");
        path.left = ago(70);
        assert_eq!(path.kept_for(), Some(Duration::ZERO));
        path.release();
        assert_eq!((path.kept_for(), path.change), (None, Change::Scene));
    }

    #[test]
    fn a_failure_is_kept_until_the_scene_changes() {
        let mut path = PathTrace::default();
        let camera = ViewerCamera::frame(None, 1.);
        let reason = path.render(camera, [8, 8], false).err().unwrap();
        assert_eq!(path.failed.as_ref(), Some(&reason));
        path.install(GeometryManifest::default(), PathBuf::new());
        assert_eq!(path.failed, None);
        assert_eq!(path.change, Change::Scene);
    }
}
