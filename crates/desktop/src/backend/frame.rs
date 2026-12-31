//! Display adapter phase; state stays owned by Display.
use super::*;
impl Display {
    /// Recompute the outlined pick ids when the selection or the preview
    /// changed, redrawing for a new outline.
    fn sync_highlight(&mut self) {
        let key = (
            self.selected_project_node.clone(),
            self.project_preview_key.clone(),
        );
        if self.highlight_key.as_ref() == Some(&key) {
            return;
        }
        self.highlight_key = Some(key);
        let mut nodes = BTreeSet::new();
        if let Some(id) = self.selected_project_node.clone() {
            // The Scene root is the whole scene, not an object in it: it
            // has no outline. (Selecting it used to light the Floor.)
            let scene_root = self.last_project["active_scene"].as_str();
            if scene_root != Some(id.as_str()) {
                // A group outlines everything under it.
                if let Ok(descendants) =
                    project_descendants(&self.core, &self.last_project["context"]["project"], &id)
                {
                    nodes.extend(descendants);
                }
                nodes.insert(id);
            }
        }
        let bounds = self.project_geometry.as_ref().and_then(|geometry| {
            crate::project_preview::selected_bounds(
                geometry,
                &self.project_pick_nodes,
                &self.project_object_bounds,
                &nodes,
            )
        });
        let _ = self.tx.send(Update::SelectionBounds(
            bounds.map(|bounds| bounds.center()),
        ));
        let highlight = self
            .project_pick_nodes
            .iter()
            .filter(|(_, node)| nodes.contains(*node))
            .map(|(pick, _)| *pick)
            .collect();
        if highlight != self.highlight {
            self.highlight = highlight;
            self.dirty = true;
        }
    }
    /// Take the pick ids of a newly uploaded preview.
    pub(super) fn install_pick_nodes(&mut self, bindings: BTreeMap<u32, String>) {
        self.project_pick_nodes = bindings;
        // The shown frame's pixels hold the ids of the preview before.
        self.pick_frames.clear();
        // The ids follow draw order, so the selection's ids may have moved
        // under an unchanged selection and preview key.
        self.highlight_key = None;
    }

    /// Receive the GPU worker's results. An install lands exactly where
    /// the old inline success branch put it; a render refreshes the pick
    /// state and publishes to the frames slot.
    ///
    /// Freshness is the request's echoed key against the tracked preview
    /// key — no per-frame Core call. UI `take_frame` keeps its
    /// strict scene-key match as the final defense.
    pub(super) fn poll_gpu(&mut self) {
        while let Ok(result) = self.gpu_rx.try_recv() {
            match result {
                gpu::GpuResult::Installed(data) => {
                    self.install_in_flight = false;
                    if data.key == self.project_preview_key.clone().unwrap_or_default() {
                        self.applied_preview_ids = Default::default();
                        self.apply_installed(*data);
                        if self.pose_needs_sync {
                            let reference = self.last_project["context"]["project"].clone();
                            let key =
                                project_preview_key(&reference, &self.last_project["active_scene"]);
                            // Keep the request when the install still has a
                            // queued successor; its completion retries.
                            if self.try_transform_fast_path(&key, &reference, false, false) {
                                self.pose_needs_sync = false;
                                if self.animation_timeline.is_some() {
                                    // Playback waits until a render shows this pose.
                                    self.animation_applied_frame = Some(self.animation_frame);
                                }
                            }
                        }
                    }
                    self.flush_queued_install();
                }
                gpu::GpuResult::InstallFailed {
                    key,
                    stage,
                    message,
                } => {
                    self.install_in_flight = false;
                    let prefix = match stage {
                        gpu::InstallStage::Parse => "Project preview parse",
                        gpu::InstallStage::Upload => "Project preview upload",
                    };
                    if key == self.project_preview_key.clone().unwrap_or_default() {
                        let text = format!("{prefix}: {message}");
                        self.fail_current_camera_preview();
                        let _ = self.tx.send(Update::PreviewUnavailable(Some(text.clone())));
                        let _ = self.tx.send(Update::Status(text));
                    }
                    self.flush_queued_install();
                }
                gpu::GpuResult::PreviewApplied { key, ids, bounds } => {
                    self.preview_update_applied(key, ids, bounds);
                }
                gpu::GpuResult::PreviewUpdateFailed {
                    key,
                    request_id,
                    message,
                    confirmed,
                } => {
                    self.preview_update_failed(&key, request_id, message, confirmed);
                }
                gpu::GpuResult::PlacementFailed { message } => {
                    self.pick_frames.clear();
                    let _ = self
                        .tx
                        .send(Update::Status(format!("Preview placement: {message}")));
                }
                gpu::GpuResult::RenderedOk {
                    id,
                    key,
                    frame,
                    camera,
                    samples,
                } => {
                    self.render_in_flight = false;
                    let shows_frame = self.render_animation_frame.take();
                    let shows_absolute =
                        shows_frame.and_then(|_| self.animation_pending_absolute.take());
                    if Some(&key) != self.project_preview_key.as_ref()
                        || self.preview_update.is_some()
                        || self.render_pose_generation != self.animation_pose_generation
                    {
                        // The next frame is of another scene or pose.
                        self.trace_samples = None;
                        continue;
                    }
                    if let Some(shown) = shows_frame
                        && self.animation_timeline.is_some()
                    {
                        // Playback's frame period starts when the frame is
                        // on screen, not when its pose reached the GPU.
                        self.animation_shown_frame = Some(shown);
                        self.animation_shown_absolute = Some(shows_absolute.unwrap_or(shown));
                        self.animation_awaiting_frame = None;
                        self.animation_frame_shown_at = Some(Instant::now());
                    }
                    self.frame_id = id;
                    if !self.refining {
                        self.first_frame_id = id;
                    }
                    self.trace_samples = samples;
                    self.trace_published = samples.map(|_| Instant::now());
                    self.trace_error = None;
                    // The panel may still show the view before this one. The
                    // frames of a path trace that only gets less noisy share one.
                    while self.pick_frames.len() > 1
                        && !self.pick_frames.contains_key(&self.first_frame_id)
                    {
                        self.pick_frames.pop_first();
                    }
                    // Only pick ids are retained; RGBA is sent once to GPUI.
                    self.pick_frames.insert(
                        self.first_frame_id,
                        PreviewFrame {
                            rgba: Vec::new(),
                            pick_ids: frame.pick_ids.clone(),
                            width: frame.width,
                            height: frame.height,
                            backend: frame.backend.clone(),
                        },
                    );
                    if let Ok(mut latest) = self.frames.lock() {
                        *latest = Some(FrameUpdate {
                            scene_key: key,
                            id,
                            frame,
                            camera,
                            samples,
                        });
                    }
                }
                gpu::GpuResult::RenderFailed { message } => {
                    self.render_in_flight = false;
                    self.release_playback();
                    self.pick_frames.clear();
                    let _ = self.tx.send(Update::Status(format!("Preview: {message}")));
                }
                gpu::GpuResult::TraceFailed { message } => {
                    self.render_in_flight = false;
                    self.release_playback();
                    self.pick_frames.clear();
                    self.trace_samples = None;
                    if self.trace_error.as_ref() != Some(&message) {
                        let text = format!("Path Trace: {message}");
                        let _ = self.tx.send(Update::PreviewUnavailable(Some(text)));
                        self.trace_error = Some(message);
                    }
                }
                gpu::GpuResult::TraceNotes { key, lines } => {
                    if Some(&key) == self.project_preview_key.as_ref() {
                        for line in &lines {
                            if !self.logged_trace_notes.contains(line) {
                                let _ = self.tx.send(Update::Log(line.clone()));
                            }
                        }
                        self.logged_trace_notes = lines;
                    }
                }
                gpu::GpuResult::DenoiserFailed { reason } => {
                    let text = format!("Path Trace: denoising was turned off: {reason}");
                    let _ = self.tx.send(Update::Log(text));
                    let _ = self.tx.send(Update::Denoise(false));
                }
                gpu::GpuResult::PathTraceUnavailable { reason } => {
                    let _ = self.tx.send(Update::PathTraceUnavailable(reason));
                }
                gpu::GpuResult::RenderSkipped { key } => {
                    self.render_in_flight = false;
                    if self.preview_ready
                        && self.preview_update.is_none()
                        && self.project_preview_key.as_ref() == Some(&key)
                    {
                        self.fallback_preview_package();
                    }
                }
                gpu::GpuResult::LitTextures { key, notes } => {
                    // The render that ran the deferred lit texture
                    // stage reports its notes — evaluate's and the stage's
                    // own, the scene's current list. Log them through the
                    // install notes' dedup; a skipped key is a scene the
                    // display has already moved on from.
                    if Some(&key) == self.project_preview_key.as_ref()
                        && self.preview_update.is_none()
                    {
                        self.log_lit_notes(&notes);
                    }
                }
            }
        }
    }

    /// Turn a dirty display into a render request. The old serial
    /// `render_frame` ran here on this thread; the draw itself now belongs
    /// to the GPU worker, so the loop keeps its poll cadence while heavy
    /// preview work runs.
    pub(super) fn issue_gpu(&mut self) {
        self.sync_highlight();
        let refining = !self.dirty && self.path_trace_continues();
        if self.render_in_flight && (self.dirty || self.preview_update.is_some()) {
            self.gpu.hurry.store(true, Ordering::Relaxed);
        }
        if !(self.dirty || refining)
            || self.render_in_flight
            || !self.preview_ready
            || self.preview_update.is_some()
        {
            return;
        }
        let Some(key) = self.project_preview_key.clone() else {
            return;
        };
        // Auto clipping follows the eye every frame; a manual setting is
        // applied here too so the render, pick buffer and instance drop all
        // use the same near/far.
        self.apply_preview_clipping();
        let next = self.frame_id + 1;
        self.gpu.hurry.store(false, Ordering::Relaxed);
        if self
            .gpu
            .requests
            .send(gpu::GpuRequest::Render {
                id: next,
                key,
                camera: self.camera,
                size: self.size,
                mode: self.mode,
                highlight: highlight_for_overlays(self.overlays_visible, &self.highlight),
                playing: self.animation_playing,
            })
            .is_ok()
        {
            self.render_in_flight = true;
            self.refining = refining;
            self.render_pose_generation = self.animation_pose_generation;
            self.render_animation_frame = self.animation_applied_frame.take();
            self.dirty = false;
        }
    }

    fn release_playback(&mut self) {
        // A failed render still releases playback rather than
        // stalling it on a frame that will never appear.
        if let Some(shown) = self.render_animation_frame.take()
            && self.animation_timeline.is_some()
        {
            self.animation_shown_frame = Some(shown);
            self.animation_shown_absolute =
                Some(self.animation_pending_absolute.take().unwrap_or(shown));
            self.animation_awaiting_frame = None;
            self.animation_frame_shown_at = Some(Instant::now());
        }
    }

    pub(super) fn set_mode(&mut self, mode: DisplayMode) {
        self.normal_maps_due = mode == DisplayMode::PathTrace;
        self.mode = mode;
        self.trace_samples = None;
        self.trace_error = None;
        self.dirty = true;
        let _ = self.tx.send(Update::Mode(mode));
    }

    pub(super) fn set_denoise(&mut self, on: bool) {
        let _ = self.gpu.requests.send(gpu::GpuRequest::Denoise(on));
        let _ = self.tx.send(Update::Denoise(on));
        // The samples stay: only what is shown of them changes.
        self.dirty = true;
    }

    /// The scene was prepared for the other modes, which show no normal maps.
    pub(super) fn request_normal_maps(&mut self) {
        if self.normal_maps_due && self.preview_ready && self.preview_update.is_none() {
            // Not again when it fails: the package that follows is complete
            // but for these maps.
            self.normal_maps_due = false;
            self.request_latest_preview();
        }
    }

    /// The shown path trace can use more samples, and somebody sees it.
    fn path_trace_continues(&self) -> bool {
        self.mode == DisplayMode::PathTrace
            && self
                .trace_samples
                .is_some_and(|samples| samples < path_trace::MAX_SAMPLES)
            && self.painted_frame.load(Ordering::Relaxed) >= self.frame_id
    }

    /// Whether its next frame or paint is due any moment.
    pub(super) fn awaits_path_trace(&self) -> bool {
        self.mode == DisplayMode::PathTrace
            && (self.render_in_flight
                || self.trace_samples.unwrap_or(0) < path_trace::MAX_SAMPLES
                    && self
                        .trace_published
                        .is_some_and(|at| at.elapsed() < Duration::from_secs(1)))
    }
}

fn highlight_for_overlays(visible: bool, highlight: &BTreeSet<u32>) -> BTreeSet<u32> {
    if visible {
        highlight.clone()
    } else {
        BTreeSet::new()
    }
}

/// Outline both sides of the selected silhouette, optionally tinting its interior.
pub(super) fn outline_selection(
    rgba: &mut [u8],
    ids: &[u32],
    width: usize,
    selected: &BTreeSet<u32>,
    tint_interior: bool,
) {
    const COLOR: [u8; 3] = [255, 160, 40];
    if selected.is_empty() || width == 0 || ids.len() * 4 != rgba.len() {
        return;
    }
    let height = ids.len() / width;
    let inside = |x: usize, y: usize| selected.contains(&ids[y * width + x]);
    for y in 0..height {
        for x in 0..width {
            let here = inside(x, y);
            let edge = [(0, -1), (0, 1), (-1, 0), (1, 0)].iter().any(|(dx, dy)| {
                let (nx, ny) = (x as isize + dx, y as isize + dy);
                if nx < 0 || ny < 0 || nx >= width as isize || ny >= height as isize {
                    return false;
                }
                inside(nx as usize, ny as usize) != here
            });
            let pixel = &mut rgba[(y * width + x) * 4..][..3];
            if edge {
                pixel.copy_from_slice(&COLOR);
            } else if here && tint_interior {
                for (channel, color) in pixel.iter_mut().zip(COLOR) {
                    *channel = ((u16::from(*channel) * 3 + u16::from(color)) / 4) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod outline_tests {
    use super::*;

    #[test]
    fn hiding_overlays_suppresses_outline_without_changing_selection_ids() {
        let selected = BTreeSet::from([3, 7]);
        assert_eq!(highlight_for_overlays(true, &selected), selected);
        assert!(highlight_for_overlays(false, &selected).is_empty());
    }

    #[test]
    fn the_selection_is_tinted_and_outlined_on_both_sides_of_its_edge() {
        // 4x1: background, selected, selected, background.
        let ids = [0, 7, 7, 0];
        let mut rgba = vec![0u8; 16];
        outline_selection(&mut rgba, &ids, 4, &BTreeSet::from([7]), true);
        let pixels: Vec<_> = rgba.chunks(4).map(|p| [p[0], p[1], p[2]]).collect();
        assert_eq!(pixels, vec![[255, 160, 40]; 4]);

        // 5x1: the middle selected pixel is interior: tinted, not solid.
        let ids = [7, 7, 7, 0, 0];
        let mut rgba = vec![0u8; 20];
        outline_selection(&mut rgba, &ids, 5, &BTreeSet::from([7]), true);
        assert_eq!(&rgba[0..3], &[63, 40, 10]);
        assert_eq!(&rgba[4..7], &[63, 40, 10]);
        assert_eq!(&rgba[8..11], &[255, 160, 40]);
        assert_eq!(&rgba[12..15], &[255, 160, 40]);
        assert_eq!(&rgba[16..19], &[0, 0, 0]);

        // Nothing selected: untouched.
        let ids = [7, 7, 7, 0, 0];
        let mut rgba = vec![9u8; 20];
        outline_selection(&mut rgba, &ids, 5, &BTreeSet::new(), true);
        assert!(rgba.iter().all(|v| *v == 9));
    }
}
