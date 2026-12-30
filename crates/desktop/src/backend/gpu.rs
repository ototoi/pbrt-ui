//! GPU worker thread: owns the PreviewRenderer so the coordinator loop
//! never runs the heavy preview preparation inline.
//!
//! Requests are processed strictly FIFO: install, renders, and gizmo
//! updates share one mailbox, every request carries the preview key it was
//! issued for, and the worker drops requests whose key no longer matches
//! the installed scene. Results flow back over one channel; the
//! coordinator publishes frames and keeps the pick state.
// The frame's channel swap runs on the worker thread; nothing here needs
// the interim allow anymore.
use super::frame::outline_selection;
use super::path_trace::PathTrace;
use super::*;
use crate::project_preview::{MeshBounds, MeshEditions};
use protocol::geometry::{DrawRecord, GeometryManifest};
use protocol::preview_update::{AppliedIds, PreviewUpdate};
use scene_view::PreviewMode;
use scene_view::preview::update::ApplyResult;

/// What the coordinator loop hands to the GPU thread.
pub(super) enum GpuRequest {
    /// Read the geometry package and install it into the renderer.
    Install {
        key: String,
        job_id: String,
        /// The package's slot directory (`geometry.json`'s parent).
        slot: PathBuf,
        /// Install this manifest instead of reading
        /// `geometry.json` from the slot — the transform fast path's light
        /// move, which retargets the installed package's draws and lights
        /// without a job. The slot still answers the blobs and diagnostics;
        /// the install's marker makes the coordinator keep the transform
        /// base it was computed from.
        manifest: Option<Box<GeometryManifest>>,
    },
    /// Drop the installed scene (activation change or preview teardown).
    Clear,
    /// New placements for the installed scene (gizmo preview). `key` pins
    /// the request to the scene the draws were computed against (design
    /// I1); `adopt` additionally advances the installed key to a newer
    /// revision the same geometry now represents, which avoids stale geometry.
    /// transform fast path installs delta-retargeted draws without a new
    /// package). `None` keeps the installed key (the gizmo's own updates).
    UpdateDraws {
        key: String,
        draws: Vec<DrawRecord>,
        adopt: Option<String>,
    },
    /// New placements of the dragged draws alone, by index: a drag sends one
    /// per pointer move.
    MoveDraws {
        key: String,
        moved: Vec<(usize, Vec<[f64; 16]>)>,
    },
    UpdatePlacements {
        key: String,
        adopt: String,
        draws: Vec<DrawRecord>,
        lights: Vec<protocol::geometry::LightRecord>,
    },
    /// Apply to the installed preview, adopting its replacement key on success.
    ApplyUpdate {
        key: Option<String>,
        adopt: String,
        update: Box<PreviewUpdate>,
    },
    Render {
        id: u64,
        key: String,
        camera: ViewerCamera,
        size: [u32; 2],
        mode: DisplayMode,
        highlight: BTreeSet<u32>,
        /// An animation plays.
        playing: bool,
    },
    /// Whether to show path traces without their noise.
    Denoise(bool),
    Shutdown,
}

/// Where in the install pipeline a package failed, so the coordinator can
/// keep the existing two user-facing message texts: parse errors before
/// the renderer is touched, the renderer's own errors after.
pub(super) enum InstallStage {
    Parse,
    Upload,
}

/// What [`GpuResult::Installed`] delivers: everything the old inline
/// success branch installed, minus the heavy work itself. The coordinator
/// applies it to its own bookkeeping exactly where it used to.
pub(super) struct InstalledData {
    pub key: String,
    /// Becomes `project_geometry`: draws for gizmo/orbit gates, cameras,
    /// bounds for FrameAll/FrameSelection, supported times.
    pub manifest: GeometryManifest,
    /// pick_id -> entity node id; becomes `project_pick_nodes`.
    pub bindings: BTreeMap<u32, String>,
    /// mesh_id -> world bounds; becomes `project_object_bounds`.
    pub bounds: BTreeMap<u64, protocol::Bounds>,
    pub lit_notes: Vec<scene_view::preview::LitNote>,
    /// The package's `diagnostics.jsonl` records; its warnings reach the
    /// Console and the status line's unsupported count, its info
    /// notes (S6 media) reach the Console only.
    pub diagnostics: Vec<scene_parse::Diagnostic>,
    /// The slot this package was read from — the echo
    /// of the request's slot; the transform base re-installs from it on
    /// the next light move.
    pub slot: PathBuf,
    /// True when the request carried its manifest —
    /// the fast path's light move re-installing the base package
    /// retargeted. That manifest is the pre-move base with deltas
    /// applied, so `apply_installed` must keep the base it was
    /// computed from; everything else applies normally.
    pub keeps_transform_base: bool,
}

/// Results the worker sends back. Render results go to both the frames
/// slot (published by the coordinator) and the coordinator's own pick
/// state, so `Command::Pick`'s frame-id match keeps working.
pub(super) enum GpuResult {
    Installed(Box<InstalledData>),
    PlacementFailed {
        message: String,
    },
    InstallFailed {
        key: String,
        stage: InstallStage,
        message: String,
    },
    RenderedOk {
        id: u64,
        key: String,
        frame: PreviewFrame,
        camera: ViewerCamera,
        /// Samples per pixel, of a path trace.
        samples: Option<u32>,
    },
    RenderFailed {
        message: String,
    },
    TraceFailed {
        message: String,
    },
    TraceNotes {
        key: String,
        lines: Vec<String>,
    },
    /// It is off now.
    DenoiserFailed {
        reason: String,
    },
    /// Sent once, with the first scene.
    PathTraceUnavailable {
        reason: String,
    },
    RenderSkipped {
        key: String,
    },
    PreviewApplied {
        key: String,
        ids: AppliedIds,
        bounds: Option<BTreeMap<u64, protocol::Bounds>>,
    },
    PreviewUpdateFailed {
        key: String,
        request_id: u64,
        message: String,
        confirmed: Option<AppliedIds>,
    },
    /// Lit diagnostics from resource evaluation or the deferred texture stage.
    LitTextures {
        key: String,
        notes: Vec<scene_view::preview::LitNote>,
    },
}

/// Handle for retiring the worker thread when the display loop exits.
pub(super) struct GpuHandle {
    pub requests: mpsc::Sender<GpuRequest>,
    /// Newer work waits for the render under way: finish it early.
    pub hurry: Arc<AtomicBool>,
    join: std::thread::JoinHandle<()>,
}

/// Spawn the worker thread. The renderer is created lazily on the first
/// successful package parse, so environments without a Vulkan adapter
/// (plain `cargo test`) never touch one.
pub(super) fn spawn() -> (GpuHandle, mpsc::Receiver<GpuResult>) {
    let (requests, requests_rx) = mpsc::channel::<GpuRequest>();
    let (results, results_rx) = mpsc::channel::<GpuResult>();
    let hurry = Arc::new(AtomicBool::new(false));
    let path_trace = PathTrace::new(hurry.clone());
    let join = thread::Builder::new()
        .name("preview-gpu".to_owned())
        .spawn(move || worker(requests_rx, results, path_trace))
        .expect("spawn preview gpu thread");
    let handle = GpuHandle {
        requests,
        hurry,
        join,
    };
    (handle, results_rx)
}

impl GpuHandle {
    /// Send `Shutdown` and join the worker thread.
    pub(super) fn stop(self) {
        let _ = self.requests.send(GpuRequest::Shutdown);
        let _ = self.join.join();
    }
}

#[cfg(test)]
impl GpuHandle {
    /// A handle wired to channels the test owns; its join target is a
    /// finished no-op thread.
    pub(super) fn for_tests(requests: mpsc::Sender<GpuRequest>) -> Self {
        Self {
            requests,
            hurry: Default::default(),
            join: thread::Builder::new()
                .name("preview-gpu-test".to_owned())
                .spawn(|| {})
                .expect("test thread"),
        }
    }

    /// A headless handle for coordinator-side fixtures: sends land in a
    /// dropped channel and fail silently — no worker, no adapter.
    pub(super) fn orphan() -> Self {
        Self::for_tests(mpsc::channel().0)
    }
}

/// A receiver for fixtures whose results are all injected by the test.
#[cfg(test)]
pub(super) fn orphan_rx() -> mpsc::Receiver<GpuResult> {
    mpsc::channel().1
}

fn worker(
    requests: mpsc::Receiver<GpuRequest>,
    results: mpsc::Sender<GpuResult>,
    mut path_trace: PathTrace,
) {
    let mut renderer: Option<PreviewRenderer> = None;
    let mut editions = MeshEditions::default();
    let mut mesh_bounds = MeshBounds::default();
    let mut installed_key: Option<String> = None;
    let mut checked_path_trace = false;
    loop {
        let request = match path_trace.kept_for() {
            Some(left) => requests.recv_timeout(left),
            None => (requests.recv()).map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        let request = match request {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                path_trace.release();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if renderer.is_some() && !checked_path_trace {
            checked_path_trace = true;
            if let Err(reason) = scene_trace::TraceRenderer::support() {
                let _ = results.send(GpuResult::PathTraceUnavailable { reason });
            }
        }
        match request {
            GpuRequest::Shutdown => break,
            GpuRequest::Denoise(on) => path_trace.denoise(on),
            GpuRequest::Clear => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.clear_scene();
                }
                editions = MeshEditions::default();
                mesh_bounds = MeshBounds::default();
                installed_key = None;
                path_trace.clear();
            }
            GpuRequest::UpdateDraws { key, draws, adopt } => {
                // A gizmo delta computed against the previous geometry must
                // never land on the newly installed scene.
                if installed_key.as_deref() == Some(key.as_str())
                    && let Some(renderer) = renderer.as_mut()
                {
                    match renderer.update_draws(&draws) {
                        Ok(()) => {
                            path_trace.place(draws, None);
                            if let Some(adopted) = adopt {
                                installed_key = Some(adopted);
                            }
                        }
                        Err(message) => {
                            let _ = results.send(GpuResult::PlacementFailed { message });
                        }
                    }
                }
            }
            GpuRequest::MoveDraws { key, moved } => {
                if installed_key.as_deref() == Some(key.as_str())
                    && let Some(renderer) = renderer.as_mut()
                {
                    path_trace.move_draws(&moved);
                    if let Err(message) = renderer.move_draws(moved) {
                        let _ = results.send(GpuResult::PlacementFailed { message });
                    }
                }
            }
            GpuRequest::UpdatePlacements {
                key,
                adopt,
                draws,
                lights,
            } => {
                if installed_key.as_deref() == Some(key.as_str())
                    && let Some(renderer) = renderer.as_mut()
                {
                    match renderer.update_placements(&draws, Some(&lights)) {
                        Ok(()) => {
                            path_trace.place(draws, Some(lights));
                            installed_key = Some(adopt);
                        }
                        Err(message) => {
                            let _ = results.send(GpuResult::PlacementFailed { message });
                        }
                    }
                }
            }
            GpuRequest::ApplyUpdate {
                key,
                adopt,
                mut update,
            } => {
                let started = Instant::now();
                let request_id = update.request_id();
                let resources_changed = matches!(
                    *update,
                    PreviewUpdate::InstallBase { .. } | PreviewUpdate::UpdateAppearance { .. }
                );
                let result = if installed_key == key {
                    if renderer.is_none() && matches!(*update, PreviewUpdate::InstallBase { .. }) {
                        match PreviewRenderer::new() {
                            Ok(created) => renderer = Some(created),
                            Err(message) => {
                                let _ = results.send(GpuResult::PreviewUpdateFailed {
                                    key: adopt,
                                    request_id,
                                    message,
                                    confirmed: None,
                                });
                                continue;
                            }
                        }
                    }
                    renderer
                        .as_mut()
                        .ok_or_else(|| "no preview renderer".to_owned().into())
                        .and_then(|renderer| {
                            apply_preview_update(renderer, &mut editions, &mut update)
                        })
                } else {
                    Err("the preview changed before the update was applied"
                        .to_owned()
                        .into())
                };
                preview_timing::record("update_gpu", started, None, &adopt, None);
                match result {
                    Ok((ids, bounds)) => {
                        path_trace.apply(*update);
                        installed_key = Some(adopt.clone());
                        let _ = results.send(GpuResult::PreviewApplied {
                            key: adopt.clone(),
                            ids,
                            bounds,
                        });
                        if resources_changed && let Some(renderer) = &renderer {
                            let _ = results.send(GpuResult::LitTextures {
                                key: adopt,
                                notes: renderer.lit_notes().to_vec(),
                            });
                        }
                    }
                    Err(PreviewApplyFailure { message, confirmed }) => {
                        let _ = results.send(GpuResult::PreviewUpdateFailed {
                            key: adopt,
                            request_id,
                            message,
                            confirmed,
                        });
                    }
                }
            }
            GpuRequest::Install {
                key,
                job_id,
                slot,
                manifest,
            } => {
                match install(
                    &mut renderer,
                    &mut editions,
                    &mut mesh_bounds,
                    &key,
                    &job_id,
                    &slot,
                    manifest,
                ) {
                    Ok(data) => {
                        installed_key = Some(key);
                        path_trace.install(data.manifest.clone(), data.slot.clone());
                        let _ = results.send(GpuResult::Installed(Box::new(data)));
                    }
                    Err((stage, message)) => {
                        let _ = results.send(GpuResult::InstallFailed {
                            key,
                            stage,
                            message,
                        });
                    }
                }
            }
            GpuRequest::Render {
                id,
                key,
                camera,
                size,
                mode,
                highlight,
                playing,
            } => {
                let Some(renderer) = renderer
                    .as_mut()
                    .filter(|_| installed_key.as_deref() == Some(key.as_str()))
                else {
                    let _ = results.send(GpuResult::RenderSkipped { key });
                    continue;
                };
                let started = Instant::now();
                let Some(mode) = raster_mode(mode) else {
                    let result = match path_trace.render(camera, size, playing) {
                        Ok(traced) => {
                            preview_timing::record("path_trace", started, None, &key, Some(id));
                            if let Some(lines) = traced.notes {
                                let key = key.clone();
                                let _ = results.send(GpuResult::TraceNotes { key, lines });
                            }
                            if let Some(reason) = traced.denoiser_failed {
                                let _ = results.send(GpuResult::DenoiserFailed { reason });
                            }
                            GpuResult::RenderedOk {
                                id,
                                key,
                                frame: finish_frame(traced.frame, &highlight, PreviewMode::Lit),
                                camera,
                                samples: Some(traced.samples),
                            }
                        }
                        Err(message) => GpuResult::TraceFailed { message },
                    };
                    let _ = results.send(result);
                    continue;
                };
                path_trace.leave();
                let mut rendered = renderer.render(camera, size[0], size[1], mode, 0.0);
                if rendered.is_err() && path_trace.kept_for().is_some() {
                    // It may need the memory of the scene kept for later.
                    path_trace.release();
                    rendered = renderer.render(camera, size[0], size[1], mode, 0.0);
                }
                match rendered {
                    Ok(frame) => {
                        // Design order: render → outline → rgb-a conversion,
                        // then the frame_render record covers the whole
                        // worker-side finish.
                        let frame = finish_frame(frame, &highlight, mode);
                        preview_timing::record("frame_render", started, None, &key, Some(id));
                        // A render that ran the deferred lit
                        // texture stage reports it as the same
                        // `lit_textures` stage the install used to print —
                        // the install's line read zero — and the notes the
                        // stage folded
                        // reach the Console with the same switch to Lit.
                        if let Some(stage) = renderer.take_rendered_lit_textures() {
                            preview_timing::record_duration(
                                "lit_textures",
                                stage.timings.lit_textures,
                                None,
                                &key,
                                Some(id),
                            );
                            if !stage.notes.is_empty() {
                                let _ = results.send(GpuResult::LitTextures {
                                    key: key.clone(),
                                    notes: stage.notes,
                                });
                            }
                        }
                        let _ = results.send(GpuResult::RenderedOk {
                            id,
                            key,
                            frame,
                            camera,
                            samples: None,
                        });
                    }
                    Err(message) => {
                        let _ = results.send(GpuResult::RenderFailed { message });
                    }
                }
            }
        }
    }
}

/// The raster renderer's mode, or `None` for the path tracer.
fn raster_mode(mode: DisplayMode) -> Option<PreviewMode> {
    match mode {
        DisplayMode::Solid => Some(PreviewMode::Solid),
        DisplayMode::Normal => Some(PreviewMode::Normal),
        DisplayMode::Wireframe => Some(PreviewMode::Wireframe),
        DisplayMode::Lit => Some(PreviewMode::Lit),
        DisplayMode::PathTrace => None,
    }
}

struct PreviewApplyFailure {
    message: String,
    confirmed: Option<AppliedIds>,
}

impl From<String> for PreviewApplyFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            confirmed: None,
        }
    }
}

fn apply_preview_update(
    renderer: &mut PreviewRenderer,
    editions: &mut MeshEditions,
    update: &mut PreviewUpdate,
) -> Result<(AppliedIds, Option<BTreeMap<u64, protocol::Bounds>>), PreviewApplyFailure> {
    let staged = if let PreviewUpdate::InstallBase { resources, .. }
    | PreviewUpdate::UpdateAppearance { resources, .. } = update
    {
        let (ledger, mesh_editions) = editions.staged_update(&resources.manifest)?;
        let bounds = resources.object_bounds.clone();
        Arc::make_mut(resources).editions = mesh_editions;
        Some((ledger, bounds))
    } else {
        None
    };
    match renderer.apply_update(update) {
        ApplyResult::Applied { ids } => {
            let bounds = staged.map(|(ledger, bounds)| {
                *editions = ledger;
                Arc::unwrap_or_clone(bounds)
            });
            Ok((ids, bounds))
        }
        ApplyResult::OutOfDate { reason, ids } => Err(PreviewApplyFailure {
            message: reason,
            confirmed: Some(ids),
        }),
        ApplyResult::Error { reason } => Err(reason.into()),
    }
}

pub(super) fn pick_nodes(manifest: &GeometryManifest) -> BTreeMap<u32, String> {
    manifest
        .draws
        .iter()
        .filter_map(|draw| {
            draw.entity_id
                .as_ref()
                .map(|entity| (draw.pick_id, entity.as_str().to_owned()))
        })
        .collect()
}

/// One install: parse the package, compute the coordinator's metadata, and
/// upload into the renderer. Moved from the old inline
/// `poll_project_preview` success branch; every timing stage keeps its
/// name so scratch measurements stay comparable.
/// orders the reads: manifest first, the staging and the
/// blob decision on the manifest alone, then only the needed blobs off
/// the disk.
/// `manifest_override` carries the fast path's retargeted
/// manifest instead of reading `geometry.json`; the slot still answers
/// the blobs and diagnostics, and the result is marked so the
/// coordinator keeps its transform base.
fn install(
    renderer: &mut Option<PreviewRenderer>,
    editions: &mut MeshEditions,
    mesh_bounds: &mut MeshBounds,
    key: &str,
    job_id: &str,
    slot: &std::path::Path,
    manifest_override: Option<Box<GeometryManifest>>,
) -> Result<InstalledData, (InstallStage, String)> {
    let started = Instant::now();
    let keeps_transform_base = manifest_override.is_some();
    let manifest = match manifest_override {
        Some(manifest) => *manifest,
        None => scene_parse::read_preview_manifest(slot)
            .map_err(|error| (InstallStage::Parse, error.to_string()))?,
    };
    let (staged_editions, mesh_editions) = editions
        .staged_update(&manifest)
        .map_err(|error| (InstallStage::Parse, error))?;
    preview_timing::record("mesh_editions", started, Some(job_id), key, None);
    let started = Instant::now();
    // The renderer's committed identities decide which image blobs an
    // update can proceed without; everything else is read.
    let needed = crate::project_preview::needed_blob_names(
        editions,
        &staged_editions,
        mesh_bounds,
        &manifest,
        |name| {
            renderer
                .as_ref()
                .is_some_and(|renderer| renderer.resident_blob(name, &manifest))
        },
    );
    let blobs = scene_parse::read_preview_blobs(slot, &manifest, &needed)
        .map_err(|error| (InstallStage::Parse, error.to_string()))?;
    let diagnostics = scene_parse::read_preview_diagnostics(slot)
        .map_err(|error| (InstallStage::Parse, error.to_string()))?;
    preview_timing::record("package_read", started, Some(job_id), key, None);
    let bindings = pick_nodes(&manifest);
    let started = Instant::now();
    let bounds = mesh_bounds
        .object_bounds(&manifest, &blobs)
        .map_err(|error| (InstallStage::Parse, error))?;
    preview_timing::record("bounds", started, Some(job_id), key, None);
    if renderer.is_none() {
        let started = Instant::now();
        *renderer = Some(PreviewRenderer::new().map_err(|error| (InstallStage::Upload, error))?);
        preview_timing::record("renderer_setup", started, Some(job_id), key, None);
    }
    let renderer = renderer.as_mut().expect("the renderer was just ensured");
    let started = Instant::now();
    renderer
        .update_scene(&manifest, &blobs, &mesh_editions)
        .map_err(|error| (InstallStage::Upload, error))?;
    preview_timing::record("gpu_scene_update", started, Some(job_id), key, None);
    // The split of gpu_scene_update: the renderer reports each stage's
    // share of the line above, in the order the stages ran. The
    // lit texture stage defers to the first Lit render, so its line here
    // measures zero; the render that runs the stage prints the real
    // `lit_textures` line.
    let timings = renderer.last_update_timings();
    preview_timing::record_duration("gpu_meshes", timings.mesh, Some(job_id), key, None);
    preview_timing::record_duration(
        "lit_evaluate",
        timings.lit_evaluate,
        Some(job_id),
        key,
        None,
    );
    preview_timing::record_duration(
        "lit_textures",
        timings.lit_textures,
        Some(job_id),
        key,
        None,
    );
    preview_timing::record_duration("environment", timings.environment, Some(job_id), key, None);
    // The upload survived, so its digest history survives with it: commit
    // the staged ledger here. An earlier commit lets a failed install prune
    // the record of meshes it omits, and a later re-add with changed
    // content would then reuse the live scene's edition 1 — rendering the
    // outdated buffers.
    *editions = staged_editions;
    // The deferred texture stage has not run, so these are the
    // evaluate notes; the texture folds join on the first Lit render,
    // through the render result's LitTextures message.
    let lit_notes = renderer.lit_notes().to_vec();
    Ok(InstalledData {
        key: key.to_owned(),
        manifest,
        bindings,
        bounds,
        lit_notes,
        diagnostics,
        slot: slot.to_owned(),
        keeps_transform_base,
    })
}

/// The renderers give RGBA, and GPUI paints BGRA.
pub(super) fn swap_rgba_to_bgra(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Outline the selection and convert the readback in one place, so the
/// frame the coordinator publishes paints as-is and the UI thread keeps
/// none of the old per-frame conversion. The image is detached from the GPUI
/// thread). The order matches the old serial pipeline exactly — the
/// outline is painted on the RGBA readback, then the channels swap — so
/// the on-screen outline color stays byte-identical to before.
fn finish_frame(
    mut frame: PreviewFrame,
    highlight: &BTreeSet<u32>,
    mode: PreviewMode,
) -> PreviewFrame {
    outline_selection(
        &mut frame.rgba,
        &frame.pick_ids,
        frame.width as usize,
        highlight,
        mode != PreviewMode::Lit,
    );
    swap_rgba_to_bgra(&mut frame.rgba);
    frame
}

/// Compile-time ownership proof for the worker thread (wgpu 30 handles are
/// Arc-based and Send+Sync; the doc comment on `PreviewRenderer` says one
/// renderer per display thread as a design premise, not a limit).
#[allow(dead_code)]
fn assert_handles_cross_threads() {
    fn assert_send<T: Send>() {}
    assert_send::<PreviewRenderer>();
    assert_send::<MeshEditions>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_rgba_to_bgra_swaps_channels() {
        let mut rgba = [10u8, 11, 12, 255, 1, 2, 3, 255];
        swap_rgba_to_bgra(&mut rgba);
        assert_eq!(rgba, [12, 11, 10, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn shutdown_joins_promptly_with_no_work() {
        let (handle, _results) = spawn();
        let started = std::time::Instant::now();
        handle.stop();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "shutdown join lagged: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn install_reports_parse_failure_for_missing_package() {
        let (handle, results) = spawn();
        handle
            .requests
            .send(GpuRequest::Install {
                key: "k".into(),
                job_id: "j".into(),
                slot: PathBuf::from("/nonexistent-preview-threading-slot"),
                manifest: None,
            })
            .unwrap();
        let result = results
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a gpu result");
        match result {
            GpuResult::InstallFailed {
                stage: InstallStage::Parse,
                message,
                ..
            } => assert!(!message.is_empty()),
            GpuResult::InstallFailed { .. } => panic!("expected the Parse stage"),
            _ => panic!("expected an InstallFailed result"),
        }
        // The failed install must not have left the thread wedged.
        handle.stop();
    }

    #[test]
    fn stale_updates_and_renders_report_terminal_results() {
        let (handle, results) = spawn();
        handle
            .requests
            .send(GpuRequest::UpdateDraws {
                key: "stale".into(),
                draws: vec![],
                adopt: None,
            })
            .unwrap();
        handle
            .requests
            .send(GpuRequest::ApplyUpdate {
                key: Some("stale".into()),
                adopt: "new".into(),
                update: Box::new(PreviewUpdate::UpToDate {
                    ids: AppliedIds {
                        request_id: 9,
                        ..Default::default()
                    },
                }),
            })
            .unwrap();
        handle
            .requests
            .send(GpuRequest::Render {
                id: 1,
                key: "stale".into(),
                camera: ViewerCamera::frame(None, 16. / 9.),
                size: [8, 8],
                mode: DisplayMode::Solid,
                highlight: BTreeSet::new(),
                playing: false,
            })
            .unwrap();
        let timeout = std::time::Duration::from_secs(5);
        assert!(matches!(
            results.recv_timeout(timeout).unwrap(),
            GpuResult::PreviewUpdateFailed { key, request_id: 9, .. } if key == "new"
        ));
        assert!(matches!(
            results.recv_timeout(timeout).unwrap(),
            GpuResult::RenderSkipped { key } if key == "stale"
        ));
        handle.stop();
    }

    #[test]
    fn outline_paint_survives_the_rgba_swap() {
        // One row of five: unselected, unselected, selected,
        // unselected, unselected. The outline paints both sides of the
        // silhouette; the outer pixels pass through — with their channels
        // swapped, which is the point.
        let frame = PreviewFrame {
            rgba: vec![
                1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255,
            ],
            pick_ids: vec![0, 0, 7, 0, 0],
            width: 5,
            height: 1,
            backend: "headless".into(),
        };
        let frame = finish_frame(frame, &BTreeSet::from([7]), PreviewMode::Solid);
        // Untouched pixels swap their channels: BGRA [1,2,3] → rgba [3,2,1].
        assert_eq!(&frame.rgba[0..4], &[3, 2, 1, 255]);
        assert_eq!(&frame.rgba[16..20], &[3, 2, 1, 255]);
        // The outline constant paints [255, 160, 40] into the BGRA bytes on
        // both sides of the edge; the channel swap then reorders it, so
        // the displayed outline is rgb — byte-identical to
        // the old serial pipeline.
        assert_eq!(&frame.rgba[4..8], &[40, 160, 255, 255]);
        assert_eq!(&frame.rgba[8..12], &[40, 160, 255, 255]);
        assert_eq!(&frame.rgba[12..16], &[40, 160, 255, 255]);
    }

    #[test]
    fn lit_selection_keeps_the_shaded_interior() {
        let frame = PreviewFrame {
            rgba: [10, 30, 90, 255].repeat(7),
            pick_ids: vec![0, 0, 7, 7, 7, 0, 0],
            width: 7,
            height: 1,
            backend: "headless".into(),
        };
        let frame = finish_frame(frame, &BTreeSet::from([7]), PreviewMode::Lit);
        let shaded = &[90, 30, 10, 255];
        let outline = &[40, 160, 255, 255];
        assert!(
            frame
                .rgba
                .chunks_exact(4)
                .eq([shaded, outline, outline, shaded, outline, outline, shaded,])
        );
    }
}
