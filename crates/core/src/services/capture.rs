//! Capture/pick adapter requests and image/pick decoding.
use super::*;

/// Carry what a capture left out or approximated from the capture daemon's
/// reply into the job result.
fn copy_notes(reply: &Value, result: &mut Value) {
    for key in ["lit_notes", "trace_notes"] {
        if let Some(notes) = reply.get(key) {
            result[key] = notes.clone();
        }
    }
}

/// The long side of a scene-camera capture's size: big enough to
/// read, small enough to raster quickly.
const CAPTURE_LONG_SIDE: u32 = 1280;

/// Remove a generated animation manifest even when capture or result
/// processing returns early.
struct StagedAnimationGeometry {
    path: PathBuf,
    manifest: protocol::geometry::GeometryManifest,
    /// Deformed blobs written beside the staged manifest. They are
    /// content-named and removed with the manifest after the capture.
    blobs: Vec<PathBuf>,
}

impl Drop for StagedAnimationGeometry {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for path in &self.blobs {
            let _ = fs::remove_file(path);
        }
    }
}

/// A scene-camera capture's size at the film's aspect ratio: the
/// manifest camera record's `frame_aspect_ratio` when set, else its
/// `film_resolution`, with the long side at `CAPTURE_LONG_SIDE` and the
/// ratio kept after rounding (each side at least one pixel). `None` when
/// the record names no usable aspect — the caller keeps the 1280×720
/// default of `initial_view`.
fn film_capture_size(record: Option<&protocol::geometry::CameraRecord>) -> Option<[u32; 2]> {
    let record = record?;
    let aspect = match record.frame_aspect_ratio {
        Some(aspect) if aspect.is_finite() && aspect > 0. => aspect,
        _ => record
            .film_resolution
            .filter(|[width, height]| *width > 0 && *height > 0)
            .map(|[width, height]| width as f64 / height as f64)?,
    };
    Some(if aspect >= 1. {
        [
            CAPTURE_LONG_SIDE,
            (CAPTURE_LONG_SIDE as f64 / aspect).round().max(1.) as u32,
        ]
    } else {
        [
            (CAPTURE_LONG_SIDE as f64 * aspect).round().max(1.) as u32,
            CAPTURE_LONG_SIDE,
        ]
    })
}

/// The view a scene-camera capture resolves to: the scene camera —
/// or the framed stand-in `initial_view` picks without one — at the
/// film's aspect ratio, with the shared view's mode where one exists and
/// the initial default otherwise. Decided here, so `initial_view`'s own
/// 16:9 default stays untouched for the desktop.
fn scene_capture_view(
    manifest: &protocol::geometry::GeometryManifest,
    shared: Option<&protocol::view::ViewState>,
) -> protocol::view::ViewState {
    let mut view = crate::view::initial(Some(manifest));
    if let Some(size) = film_capture_size(manifest.camera.as_ref()) {
        view.size = size;
    }
    if let Some(shared) = shared {
        view.mode = shared.mode;
    }
    view
}

/// The capture renderer's pixel budget (`scene_view::preview::MAX_PREVIEW_PIXELS`;
/// core does not link scene-view).
const CAPTURE_MAX_PIXELS: u64 = 12_000_000;

/// The view a preview renderer's Render Scene draws: the scene camera at the
/// Film's own resolution, in the mode its options name. The capture size (already at the camera's aspect)
/// stands where the Film is missing, past the renderer's budget, or of
/// another aspect than an explicit `frameaspectratio` (the preview's
/// projection follows the output's aspect, so adopting it would crop).
fn film_view(manifest: &protocol::geometry::GeometryManifest) -> protocol::view::ViewState {
    let mut view = scene_capture_view(manifest, None);
    if let Some(size) = manifest.camera.as_ref().and_then(film_size) {
        view.size = size;
    }
    view
}

fn film_size(camera: &protocol::geometry::CameraRecord) -> Option<[u32; 2]> {
    let [width, height] = camera.film_resolution?;
    let film_aspect = width as f64 / height.max(1) as f64;
    let same_aspect = camera
        .frame_aspect_ratio
        .is_none_or(|aspect| (aspect - film_aspect).abs() <= 1e-3 * aspect.abs());
    (fits_render_limits(width, height)
        && u64::from(width) * u64::from(height) <= CAPTURE_MAX_PIXELS
        && same_aspect)
        .then_some([width, height])
}

/// The size limits a render view must meet (`project.render`'s own).
pub(crate) fn fits_render_limits(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= 8192
        && height <= 8192
        && u64::from(width) * u64::from(height) <= 16_777_216
}

/// Run one capture through the resident daemon when possible; spawn, break
/// or timeout fall back to the historical one-shot `--spec` adapter run.
/// A path-traced capture reports the reason instead: the one-shot run cannot
/// draw it. Returns the daemon's reply.
pub(super) fn run_capture(
    work: &ServiceTask,
    directory: &Path,
    spec: &CaptureSpec,
    output: &Path,
    progress: Option<capture_daemon::Progress>,
) -> Result<Option<Value>, ErrorPayload> {
    if work.task.is_cancelled() {
        return Err(ErrorPayload::new(ErrorCode::Busy, "job cancelled"));
    }
    // The renderer draws size × supersample; refuse past its budget rather
    // than let the adapter fail and the fallback draw it differently.
    let factor = spec.supersample as u64;
    if spec.size[0] as u64 * spec.size[1] as u64 * factor * factor > CAPTURE_MAX_PIXELS {
        let most =
            ((CAPTURE_MAX_PIXELS as f64 / (spec.size[0] as f64 * spec.size[1] as f64)).sqrt()
                as u64)
                .max(1);
        return Err(ErrorPayload::new(
            ErrorCode::InvalidRequest,
            format!(
                "supersample {factor} at {}x{} exceeds the capture budget; use at most {most}",
                spec.size[0], spec.size[1]
            ),
        ));
    }
    let path_trace = spec.mode == protocol::view::DisplayMode::PathTrace;
    let geometry_key = fs::read(&spec.geometry_path)
        .map(|bytes| format!("{:x}", sha2::Sha256::digest(&bytes)))
        .map_err(fail)?;
    {
        let mut daemon = work
            .config
            .capture_daemon
            .lock()
            .map_err(|_| fail("capture daemon lock poisoned"))?;
        if daemon.is_none()
            && let Some(program) = work.config.capture.as_ref()
        {
            match capture_daemon::CaptureDaemon::spawn(program) {
                Ok(session) => *daemon = Some(session),
                Err(error) if path_trace => return Err(error),
                Err(_) => *daemon = None,
            }
        }
        if let Some(session) = daemon.as_mut() {
            match session.capture(&work.task, &geometry_key, spec, output, progress) {
                Ok(reply) => return Ok(Some(reply)),
                Err(error) => {
                    *daemon = None;
                    // A cancelled request must not repaint through the
                    // one-shot fallback; let the job end cancelled.
                    if path_trace || error.code == ErrorCode::Busy {
                        return Err(error);
                    }
                }
            }
        }
    }
    // One-shot fallback: write the spec and run the adapter process once.
    let spec_path = directory.join("capture.json");
    fs::write(&spec_path, serde_json::to_vec(spec).map_err(fail)?).map_err(fail)?;
    let mut command =
        Command::new(work.config.capture.as_ref().ok_or_else(|| {
            ErrorPayload::new(ErrorCode::Unsupported, "capture adapter unavailable")
        })?);
    command.arg("--spec").arg(&spec_path).arg(output);
    let log = directory.join("capture.log");
    run_process(command, &work.task, &log)?;
    Ok(None)
}

pub(super) fn execute(
    work: &ServiceTask,
    directory: &std::path::Path,
    artifacts: &mut Vec<Artifact>,
    progress: std::sync::mpsc::Sender<(protocol::JobId, Artifact)>,
    status: std::sync::mpsc::Sender<StatusUpdate>,
) -> Result<Value, ErrorPayload> {
    match &work.work {
        Work::ProjectCapture {
            destination,
            project,
            view,
            view_revision,
            pick,
            options,
            camera,
            final_render,
            animation,
            capture,
            scene,
        } => {
            let resources = &capture.resources;
            if work.config.capture.is_none() {
                return Err(ErrorPayload::new(
                    ErrorCode::Unsupported,
                    "capture adapter unavailable",
                ));
            }
            let package_root = destination
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(|| directory.join("geometry"));
            let base = stage_base(work, capture, &package_root)?;
            let preview = &base.preview;
            let animated_geometry = pose(
                &base,
                capture,
                scene.as_ref(),
                animation
                    .as_ref()
                    .map(|(prepared, time)| (prepared.as_ref(), *time)),
            )?;
            let manifest = animated_geometry
                .as_ref()
                .map(|geometry| &geometry.manifest)
                .unwrap_or(&preview.manifest);
            // Resolve the effective view. `camera: "scene"` frames the
            // posed scene camera at the film's aspect ratio, ignoring any
            // shared camera pose and size, with the shared view's mode where
            // one exists; a shared-view capture keeps it whole.
            let mut view =
                if *final_render && *camera == Some(protocol::project::RenderCamera::Scene) {
                    film_view(manifest)
                } else if *camera == Some(protocol::project::RenderCamera::Scene) {
                    scene_capture_view(manifest, view.as_ref())
                } else {
                    view.clone()
                        .unwrap_or_else(|| scene_capture_view(manifest, None))
                };
            // A pick may draw another mode than the view it reports.
            let mode = options.mode.unwrap_or(view.mode);
            if pick.is_none() {
                view.mode = mode;
            }
            let samples = options.resolved_samples();
            let denoise = options.resolved_denoise();
            let spec = CaptureSpec {
                geometry_path: animated_geometry
                    .as_ref()
                    .map(|geometry| geometry.path.clone())
                    .unwrap_or_else(|| package_root.join("geometry.json"))
                    .to_str()
                    .ok_or_else(|| fail("non UTF-8 geometry path"))?
                    .into(),
                camera: view.camera.clone(),
                size: view.size,
                mode,
                debug_albedo: options.debug_albedo,
                debug_ao: options.debug_ao,
                supersample: options.supersample,
                samples,
                denoise,
                time: 0.0,
                frame_key: protocol::view::FrameKey {
                    scene_id: project.project_id,
                    scene_revision: project.revision.clone(),
                    view_revision: view_revision.clone(),
                },
            };
            let output = directory.join("preview.png");
            let prefix = directory.join("progress-");
            let mut report = |value: &Value| {
                let (Some(done), Some(total)) = (value["done"].as_u64(), value["total"].as_u64())
                else {
                    return;
                };
                let _ = status.send(StatusUpdate {
                    job_id: work.task.job_id,
                    done,
                    total,
                    phase: format!("{done} / {total} samples"),
                    last_frame_file: None,
                });
                let metadata = json!({"kind":"render_preview","partial":true,"project":project});
                if let Some(image) = value["image"].as_str()
                    && let Ok(artifact) = artifact(Path::new(image), "image/png", metadata)
                {
                    let _ = progress.send((work.task.job_id, artifact));
                }
            };
            let reports = (*final_render && mode == protocol::view::DisplayMode::PathTrace)
                .then(|| prefix.to_str())
                .flatten()
                .map(|prefix| (prefix, &mut report as &mut dyn FnMut(&Value)));
            let reply = run_capture(work, directory, &spec, &output, reports)?;
            if let Some(xy) = pick {
                let bytes = fs::read(output.with_extension("pick")).map_err(fail)?;
                let x =
                    ((xy[0] * spec.size[0] as f64).floor() as usize).min(spec.size[0] as usize - 1);
                let y =
                    ((xy[1] * spec.size[1] as f64).floor() as usize).min(spec.size[1] as usize - 1);
                let offset = (y * spec.size[0] as usize + x) * 4;
                let pick_id = u32::from_le_bytes(
                    bytes
                        .get(offset..offset + 4)
                        .ok_or_else(|| fail("invalid pick buffer"))?
                        .try_into()
                        .unwrap(),
                );
                // The direct program pinned every draw to its project node;
                // the manifest is the only binding source.
                let node_id = preview
                    .manifest
                    .draws
                    .iter()
                    .find(|draw| draw.pick_id == pick_id)
                    .and_then(|draw| draw.entity_id.as_ref());
                return Ok(json!({
                    "project": project,
                    "view": view,
                    "view_revision": view_revision,
                    "pick_id": pick_id,
                    "node_id": node_id,
                }));
            }
            let unsupported = preview.manifest.unsupported.len() + resources.warning_count;
            let mut metadata = json!({"kind":"project_capture","project":project,"camera":spec.camera,"size":spec.size,"mode":spec.mode,"debug_albedo":spec.debug_albedo,"debug_ao":spec.debug_ao,"time":spec.time,"unsupported":unsupported});
            if let Some(samples) = samples {
                metadata["samples"] = json!(samples);
            }
            if let Some(denoise) = denoise {
                metadata["denoise"] = json!(denoise);
            }
            let result = artifact(&output, "image/png", metadata)?;
            let id = result.artifact_id;
            artifacts.push(result);
            let mut result = json!({
                "artifact_id": id,
                "project": project,
                "view": view,
                "view_revision": view_revision,
            });
            if let Some(reply) = reply {
                copy_notes(&reply, &mut result);
            }
            Ok(result)
        }
        _ => unreachable!("capture dispatch"),
    }
}

/// The prepared preview package, written once; frames pose beside it.
pub(super) struct StagedBase {
    preview: scene_parse::PreviewGeometry,
    root: PathBuf,
}

pub(super) fn stage_base(
    work: &ServiceTask,
    capture: &crate::preview_update::PreparedCapture,
    root: &Path,
) -> Result<StagedBase, ErrorPayload> {
    let resources = &capture.resources;
    let preview = scene_parse::PreviewGeometry {
        manifest: resources.manifest.as_ref().clone(),
        blobs: resources
            .blobs
            .iter()
            .map(|(name, bytes)| (name.clone(), bytes.to_vec()))
            .collect(),
        diagnostics: Vec::new(),
    };
    let blob_store = work.config.directory.path().join("capture-blobs");
    scene_parse::export::write_preview_with_store(&preview, root, false, Some(&blob_store))
        .map_err(fail)?;
    Ok(StagedBase {
        preview,
        root: root.to_owned(),
    })
}

/// The base posed at one animation time (and skinned); `None` when nothing
/// moves, so the base package draws as it is.
fn pose(
    base: &StagedBase,
    capture: &crate::preview_update::PreparedCapture,
    scene: Option<&project::SceneDocument>,
    animation: Option<(&project::PreparedAnimation, f64)>,
) -> Result<Option<StagedAnimationGeometry>, ErrorPayload> {
    let frame = animation.map(|(prepared, time_seconds)| prepared.sample(time_seconds));
    let mut object_bounds = capture.resources.object_bounds.as_ref().clone();
    let deformed_meshes = crate::preview_update::deform_skinned_meshes(
        scene,
        &capture.skinning,
        frame.as_ref(),
        &mut object_bounds,
    );
    // The base package also holds inactive nodes with an Animator (a key
    // may turn them on); without a frame they still have to be hidden.
    let kept_inactive = scene.is_some_and(|scene| {
        scene
            .nodes
            .values()
            .any(|node| !node.active && node.animator.is_some())
    });
    if animation.is_none() && deformed_meshes.is_empty() && !kept_inactive {
        return Ok(None);
    }
    stage_animated_preview(
        &base.preview,
        scene,
        animation.map(|(prepared, _)| prepared).zip(frame.as_ref()),
        &deformed_meshes,
        &object_bounds,
        &base.root,
        animation.map_or(0.0, |(_, time_seconds)| time_seconds),
    )
    .map(Some)
}

/// One frame of a preview renderer's sequence: the base posed at `time_seconds`, drawn from the
/// posed scene camera like its Render Scene, written to `output`.
pub(super) fn draw_sequence_frame(
    work: &ServiceTask,
    source: &super::CaptureSequence,
    base: &StagedBase,
    prepared: &project::PreparedAnimation,
    time_seconds: f64,
    directory: &Path,
    output: &Path,
) -> Result<(), ErrorPayload> {
    let posed = pose(
        base,
        &source.capture,
        source.scene.as_ref(),
        Some((prepared, time_seconds)),
    )?;
    let manifest = posed
        .as_ref()
        .map(|geometry| &geometry.manifest)
        .unwrap_or(&base.preview.manifest);
    let view = film_view(manifest);
    let spec = CaptureSpec {
        geometry_path: posed
            .as_ref()
            .map(|geometry| geometry.path.clone())
            .unwrap_or_else(|| base.root.join("geometry.json"))
            .to_str()
            .ok_or_else(|| fail("non UTF-8 geometry path"))?
            .into(),
        camera: view.camera,
        size: view.size,
        mode: source.options.mode.unwrap_or(view.mode),
        debug_albedo: false,
        debug_ao: false,
        supersample: source.options.supersample,
        samples: source.options.resolved_samples(),
        denoise: source.options.resolved_denoise(),
        time: 0.0,
        frame_key: protocol::view::FrameKey {
            scene_id: source.project.project_id,
            scene_revision: source.project.revision.clone(),
            view_revision: source.view_revision.clone(),
        },
    };
    run_capture(work, directory, &spec, output, None)?;
    Ok(())
}

fn append_f32x3(blob: &mut Vec<u8>, values: &[[f32; 3]]) -> protocol::geometry::ArrayRef {
    let offset = protocol::geometry::append_aligned_array(
        blob,
        &protocol::geometry::positions_bytes(values),
    );
    protocol::geometry::ArrayRef {
        offset,
        count: values.len() as u64,
        stride: protocol::geometry::POSITION_STRIDE,
    }
}

fn stage_animated_preview(
    preview: &scene_parse::PreviewGeometry,
    scene: Option<&project::SceneDocument>,
    animation: Option<(&project::PreparedAnimation, &project::FramePose)>,
    deformed_meshes: &std::collections::BTreeMap<u64, protocol::preview_update::DeformedMesh>,
    object_bounds: &std::collections::BTreeMap<u64, protocol::Bounds>,
    root: &Path,
    time_seconds: f64,
) -> Result<StagedAnimationGeometry, ErrorPayload> {
    let mut manifest = preview.manifest.clone();
    manifest.animation_seconds = time_seconds;
    if let Some((prepared, frame)) = animation {
        project::apply_frame_to_preview(prepared, frame, &mut manifest, object_bounds);
    } else {
        if !deformed_meshes.is_empty() {
            project::apply_bounds_to_preview(&mut manifest, object_bounds);
        }
        if let Some(scene) = scene {
            project::hide_inactive_in_preview(scene, &mut manifest);
        }
    }
    let mut blobs = Vec::new();
    for (mesh_id, deformed) in deformed_meshes {
        let index = manifest
            .meshes
            .iter()
            .position(|mesh| mesh.mesh_id == *mesh_id)
            .ok_or_else(|| fail("deformed capture mesh is missing from the manifest"))?;
        let mut record = manifest.meshes[index].clone();
        if deformed.positions.len() != record.positions.count as usize {
            return Err(fail(
                "deformed capture vertex count does not match the mesh",
            ));
        }
        if !deformed.normals.is_empty() && deformed.normals.len() != deformed.positions.len() {
            return Err(fail(
                "deformed capture normal count does not match positions",
            ));
        }
        let source = preview
            .blobs
            .get(&record.blob)
            .ok_or_else(|| fail("capture mesh blob is missing"))?;
        let mut blob = source.clone();
        record.positions = append_f32x3(&mut blob, &deformed.positions);
        record.normals = if deformed.normals.is_empty() {
            None
        } else {
            Some(append_f32x3(&mut blob, &deformed.normals))
        };
        let sha256 = format!("{:x}", Sha256::digest(&blob));
        let name = format!("geometry/posed-{sha256}.bin");
        let path = root.join(&name);
        fs::write(&path, &blob).map_err(fail)?;
        manifest.blobs.insert(
            name.clone(),
            protocol::package::PackageFile {
                size: blob.len() as u64,
                sha256,
            },
        );
        record.blob = name;
        manifest.meshes[index] = record;
        blobs.push(path);
    }
    // Reuse the already-published base package for unchanged blobs. The
    // staged manifest names the deformed blobs written beside it.
    let geometry = serde_json::to_vec(&manifest).map_err(fail)?;
    let path = root.join(format!(".animation-geometry-{}.json", uuid::Uuid::new_v4()));
    fs::write(&path, geometry).map_err(fail)?;
    Ok(StagedAnimationGeometry {
        path,
        manifest,
        blobs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::geometry::CameraRecord;

    fn empty_manifest() -> protocol::geometry::GeometryManifest {
        protocol::geometry::GeometryManifest {
            version: 1,
            tessellation: Default::default(),
            supported_times: vec![0.0],
            bounds: None,
            meshes: Vec::new(),
            draws: Vec::new(),
            unsupported: Vec::new(),
            camera: None,
            blobs: Default::default(),
            materials: Vec::new(),
            lights: Vec::new(),
            textures: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn staged_animation_geometry_is_removed_on_drop() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(".animation-geometry-test.json");
        fs::write(&path, b"{}").unwrap();
        {
            let _staged = StagedAnimationGeometry {
                path: path.clone(),
                manifest: empty_manifest(),
                blobs: Vec::new(),
            };
            assert!(path.exists());
        }
        assert!(!path.exists());
    }

    /// Any CameraRecord shape enough for size computation.
    fn record(frame_aspect_ratio: Option<f64>, film_resolution: Option<[u32; 2]>) -> CameraRecord {
        CameraRecord {
            kind: "perspective".into(),
            camera_from_world: [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ],
            look_at: None,
            fov_degrees: None,
            screenwindow: None,
            frame_aspect_ratio,
            shutter: [0., 1.],
            film_resolution,
            film_exposure: None,
            lens_radius: 0.,
        }
    }

    /// A capture size keeps the Film resolution's ratio at a 1280 long
    /// side: landscape keeps the width, portrait the height.
    #[test]
    fn film_capture_size_follows_the_film_resolution() {
        assert_eq!(
            film_capture_size(Some(&record(None, Some([1920, 1080])))),
            Some([1280, 720])
        );
        assert_eq!(
            film_capture_size(Some(&record(None, Some([600, 800])))),
            Some([960, 1280])
        );
    }

    /// An explicit frameaspectratio wins over the film resolution.
    #[test]
    fn film_capture_size_prefers_frame_aspect_ratio() {
        assert_eq!(
            film_capture_size(Some(&record(Some(2.0), Some([640, 480])))),
            Some([1280, 640])
        );
        assert_eq!(
            film_capture_size(Some(&record(Some(0.75), Some([1920, 1080])))),
            Some([960, 1280])
        );
    }

    /// The short side rounds and never drops below one pixel.
    #[test]
    fn film_capture_size_rounds_and_clamps_the_short_side() {
        // 1280/3 = 426.67.
        assert_eq!(
            film_capture_size(Some(&record(Some(3.0), None))),
            Some([1280, 427])
        );
        assert_eq!(
            film_capture_size(Some(&record(None, Some([1, 1])))),
            Some([1280, 1280])
        );
        // Extreme ratios stay a pixel wide, not zero.
        assert_eq!(
            film_capture_size(Some(&record(Some(1e9), None))),
            Some([1280, 1])
        );
        assert_eq!(
            film_capture_size(Some(&record(Some(1e-9), None))),
            Some([1, 1280])
        );
    }

    /// Without a camera record or any aspect the 1280×720 default stands.
    #[test]
    fn film_capture_size_stays_1280_720_without_an_aspect() {
        assert_eq!(film_capture_size(None), None);
        assert_eq!(film_capture_size(Some(&record(None, None))), None);
        // A degenerate resolution contributes no ratio.
        assert_eq!(film_capture_size(Some(&record(None, Some([0, 800])))), None);
    }

    #[test]
    fn lit_render_uses_the_film_size_only_within_budget_and_aspect() {
        assert_eq!(
            film_size(&record(None, Some([1920, 1080]))),
            Some([1920, 1080])
        );
        assert_eq!(
            film_size(&record(Some(16. / 9.), Some([1920, 1080]))),
            Some([1920, 1080])
        );
        // 4096² is within the render limits but past the capture budget.
        assert_eq!(film_size(&record(None, Some([4096, 4096]))), None);
        // A square Film framed at 2:1 keeps the capture's 2:1 size.
        assert_eq!(film_size(&record(Some(2.0), Some([800, 800]))), None);
        assert_eq!(film_size(&record(None, None)), None);
    }

    #[test]
    fn capture_jobs_pass_lit_notes_through() {
        let reply = json!({"ok": true, "lit_notes": [
            {"reason": "hair: shown as gray diffuse", "material": "hair", "draws": 3}
        ]});
        let mut result = json!({"artifact_id": "a"});
        copy_notes(&reply, &mut result);
        assert_eq!(result["lit_notes"], reply["lit_notes"]);
        let mut plain = json!({"artifact_id": "a"});
        copy_notes(&json!({"ok": true}), &mut plain);
        assert!(
            plain.get("lit_notes").is_none(),
            "no notes key without notes"
        );
    }
}
