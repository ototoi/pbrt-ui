//! Timeline panel: playback, scrubbing, track and placement editing.
use super::{EditorPanel, Session};
use crate::backend::{Command, Follow};
use gpui_kit::component::Icon;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable as _, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use protocol::Method;
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};

pub(super) const HEADER_WIDTH: f32 = 160.0;
pub(super) const ROW_HEIGHT: f32 = 44.0;
pub(super) const RULER_HEIGHT: f32 = 26.0;
pub(super) const MIN_ZOOM: f32 = 1.0;
pub(super) const MAX_ZOOM: f32 = 64.0;

/// Horizontal scale: at zoom 1 the whole duration fits `width` pixels.
pub(super) fn pixels_per_second(duration: f64, width: f64, zoom: f32) -> f64 {
    let base = if duration > 0.0 {
        width / duration
    } else {
        width
    };
    (base * f64::from(zoom)).max(0.0001)
}

pub(super) fn time_to_x(time: f64, duration: f64, width: f64, zoom: f32) -> f32 {
    (time.max(0.0) * pixels_per_second(duration, width, zoom)) as f32
}

pub(super) fn x_to_time(x: f32, duration: f64, width: f64, zoom: f32) -> f64 {
    (f64::from(x).max(0.0) / pixels_per_second(duration, width, zoom)).max(0.0)
}

/// The clip time a drop at content x `x` places or moves to: the pointer
/// position on the frame grid. `x` is relative to the timeline content, so
/// the track header is already excluded.
pub(super) fn drop_time_at_x(x: f32, duration: f64, width: f64, zoom: f32, fps: u32) -> f64 {
    snap_time_to_frame(x_to_time(x, duration, width, zoom), fps)
}

/// Why `binding` has no target in the current scene, from the core's
/// animation state. `None` when the state does not know the binding or the
/// binding resolves to at least one node.
pub(super) fn unresolved_binding_reason(
    state: Option<&protocol::commands::AnimationState>,
    binding: &str,
) -> Option<String> {
    let state = state?;
    let resolved = state
        .bindings
        .iter()
        .find(|candidate| candidate.binding == binding)?;
    if !resolved.nodes.is_empty() {
        return None;
    }
    Some(
        state
            .diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic.code == "animation_binding_unresolved"
                    && diagnostic.binding.as_deref() == Some(binding)
            })
            .map(|diagnostic| diagnostic.message.clone())
            .unwrap_or_else(|| format!("No scene node has Animator binding {binding:?}")),
    )
}

/// Wheel-up zooms in and wheel-down zooms out, with the same factor curve in
/// both directions.
pub(super) fn zoom_after_wheel(zoom: f32, delta: f32) -> f32 {
    if delta == 0.0 {
        return zoom;
    }
    (zoom * (1.0 + delta)).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// A scroll offset is zero at the top and negative into the content.
pub(super) fn scroll_after_wheel(offset: f32, delta: f32, max_offset: f32) -> f32 {
    (offset + delta).clamp(-max_offset.max(0.0), 0.0)
}

/// Within this many pixels a clip drag prefers 0, the playhead, or another
/// clip's end over the frame grid.
pub(super) const CLIP_SNAP_PIXELS: f32 = 6.0;

/// Where a dragged clip starts: the nearest frame, unless 0, the playhead,
/// or another clip's end on the same track is closer and within
/// [`CLIP_SNAP_PIXELS`]. `snapping` false (Shift) returns the raw time.
pub(super) fn snap_clip_drag_start(
    raw_start: f64,
    fps: u32,
    pixels_per_second: f64,
    playhead_seconds: f64,
    other_clip_ends: &[f64],
    snapping: bool,
) -> f64 {
    let raw_start = raw_start.max(0.0);
    if !snapping {
        return raw_start;
    }
    let frame = snap_time_to_frame(raw_start, fps);
    let threshold = f64::from(CLIP_SNAP_PIXELS) / pixels_per_second.max(0.0001);
    let mut best = frame;
    let mut best_distance = (frame - raw_start).abs();
    for candidate in std::iter::once(0.0)
        .chain(std::iter::once(playhead_seconds))
        .chain(other_clip_ends.iter().copied())
    {
        if !candidate.is_finite() || candidate < 0.0 {
            continue;
        }
        let distance = (candidate - raw_start).abs();
        if distance <= threshold && distance < best_distance {
            best = candidate;
            best_distance = distance;
        }
    }
    best
}

pub(super) fn snap_time_to_frame(time: f64, fps: u32) -> f64 {
    let fps = f64::from(fps.max(1));
    (time.max(0.0) * fps).round() / fps
}

pub(super) fn frame_time(frame: u64, fps: u32) -> f64 {
    frame as f64 / f64::from(fps.max(1))
}

/// The last whole frame that starts before the timeline duration.
pub(super) fn last_frame(duration: f64, fps: u32) -> u64 {
    ((duration.max(0.0) * f64::from(fps.max(1)) - 1e-6)
        .ceil()
        .max(0.0) as u64)
        .saturating_sub(1)
}

pub(super) fn step_frame(frame: u64, delta: i64, duration: f64, fps: u32) -> u64 {
    let last = i128::from(last_frame(duration, fps));
    (i128::from(frame) + i128::from(delta)).clamp(0, last) as u64
}

/// The frame a relative step starts from: the latest requested seek while
/// one is outstanding, otherwise the acknowledged animation state frame.
pub(super) fn step_base_frame(pending_seek: Option<f64>, state_frame: u64, fps: u32) -> u64 {
    pending_seek.map_or(state_frame, |time| {
        (time.max(0.0) * f64::from(fps.max(1))).round() as u64
    })
}

/// A ruler seek lands on a frame boundary, never past the last frame.
pub(super) fn snap_seek_time(time: f64, duration: f64, fps: u32) -> f64 {
    if duration <= 0.0 {
        return 0.0;
    }
    let last = frame_time(last_frame(duration, fps), fps);
    snap_time_to_frame(time, fps).clamp(0.0, last)
}

/// Whether the Timeline can key `binding`: it must resolve to exactly one
/// node, and that node must carry the Animator itself.
pub(super) fn is_keyable_binding(
    state: Option<&protocol::commands::AnimationState>,
    binding: &str,
) -> bool {
    state
        .and_then(|state| {
            state
                .bindings
                .iter()
                .find(|candidate| candidate.binding == binding)
        })
        .is_some_and(|resolved| resolved.nodes.len() == 1 && resolved.nodes[0].own_animator)
}

/// The distinct key times of a clip, across its TRS and fov channels.
pub(super) fn key_times(clip: &project::AnimationClip) -> Vec<f64> {
    let mut times = std::collections::BTreeSet::new();
    for channel in &clip.channels {
        if !channel.target_path.is_empty()
            || !matches!(
                channel.property,
                project::AnimationProperty::Translation
                    | project::AnimationProperty::Rotation
                    | project::AnimationProperty::Scale
                    | project::AnimationProperty::Fov
                    | project::AnimationProperty::Expression
                    | project::AnimationProperty::Active
            )
        {
            continue;
        }
        for key in &channel.keys {
            times.insert(key.time_seconds.to_bits());
        }
    }
    let mut times = times.into_iter().map(f64::from_bits).collect::<Vec<f64>>();
    times.sort_by(f64::total_cmp);
    times
}

/// Typing replaces a field opened by a click. The field is drawn one frame
/// after the click, so select its text the frame after that.
pub(super) fn select_all_when_drawn(window: &mut Window) {
    window.on_next_frame(|window, _| {
        window.on_next_frame(|window, cx| {
            window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        });
    });
}

/// The length field's text: seconds, with an optional trailing "s".
pub(super) fn parse_duration(text: &str) -> Option<f64> {
    let text = text.trim();
    let seconds = text
        .strip_suffix('s')
        .unwrap_or(text)
        .trim()
        .parse::<f64>()
        .ok()?;
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

pub(super) fn parse_fps(text: &str) -> Option<u32> {
    let fps = text.trim().parse::<u32>().ok()?;
    (1..=240).contains(&fps).then_some(fps)
}

/// The start field accepts zero and any finite nonnegative number of
/// seconds, with an optional trailing "s".
pub(super) fn parse_start_seconds(text: &str) -> Option<f64> {
    let text = text.trim();
    let seconds = text
        .strip_suffix('s')
        .unwrap_or(text)
        .trim()
        .parse::<f64>()
        .ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

/// The start a clip field submits on Enter/Blur. `None` while the text is
/// still the value the field opened with, so focusing and leaving the field
/// does not move a frame-aligned clip to its rounded display value.
pub(super) fn edited_start_seconds(initial: &str, text: &str) -> Option<f64> {
    let text = text.trim();
    if text == initial {
        return None;
    }
    parse_start_seconds(text)
}

pub(super) fn placement_end(start_seconds: f64, duration_seconds: f64) -> f64 {
    start_seconds + duration_seconds
}

/// Duplicate places a full clip at the end of the source placement on the
/// same track. The core assigns the new placement its own id.
pub(super) fn duplicate_placement_operation(
    binding: &str,
    clip: project::AssetId,
    start_seconds: f64,
    duration_seconds: f64,
) -> Value {
    json!({
        "kind": "place_clip",
        "binding": binding,
        "clip": clip,
        "start_seconds": placement_end(start_seconds, duration_seconds),
    })
}

/// The edit that flips whether a placement holds its last value past its end.
pub(super) fn toggle_hold_operation(placement: uuid::Uuid, hold: bool) -> Value {
    json!({"kind": "set_placement_hold", "placement": placement, "hold": !hold})
}

/// Whether retargeting the track at `row` to `binding` would collide with a
/// different track that already uses it. The row's own track is excluded:
/// retargeting an unresolved track onto its own binding is the repair path
/// (the bind flow adds the missing Animator and skips the rename).
pub(super) fn retarget_binding_conflict(
    tracks: &[project::AnimationTrack],
    row: usize,
    binding: &str,
) -> bool {
    tracks
        .iter()
        .enumerate()
        .any(|(index, track)| index != row && track.binding == binding)
}

/// The edits a node drop sends, in one transaction: an Animator named by the
/// node's label when it has none, then the track rename or a new track.
pub(super) fn node_binding_edits(
    timeline: &str,
    node: &str,
    binding: Option<&(String, bool)>,
    track: Option<String>,
    existing: &[String],
) -> Vec<Value> {
    let Some((binding, has_animator)) = binding.filter(|(binding, _)| !binding.is_empty()) else {
        return Vec::new();
    };
    let mut edits = Vec::new();
    if !has_animator {
        edits.push(json!({"kind":"set_animator","node_id":node,"binding":binding}));
    }
    let operation = match track {
        Some(track) if track != *binding => {
            Some(json!({"kind":"set_track_binding","binding":track,"to":binding}))
        }
        Some(_) => None,
        None if existing.contains(binding) => None,
        None => Some(json!({"kind":"add_track","binding":binding})),
    };
    if let Some(operation) = operation {
        edits.push(
            json!({"kind":"edit_animation_timeline","timeline":timeline,"operation":operation}),
        );
    }
    edits
}

/// The new timeline a clip drop creates when none is open: beside the clip,
/// with the same unique-name rule as Contents ▸ New ▸ Animation ▸ Timeline.
pub(super) fn timeline_drop_location(clip_location: &str, taken: &[String]) -> String {
    let folder = super::contents_tree::parent(clip_location);
    super::contents_tree::join(
        folder,
        &super::contents_tree::unique_name(taken, "Timeline", ".timeline"),
    )
}

/// A timeline drop's create edit followed by its first track/placement edit,
/// so the whole drop is one undo step. The caller supplies the id because the
/// timeline does not exist until the apply runs.
pub(super) fn timeline_creation_edits(
    timeline: &str,
    location: String,
    mut edits: Vec<Value>,
) -> Vec<Value> {
    let mut all = Vec::with_capacity(edits.len() + 1);
    all.push(json!({
        "kind":"create_animation_timeline",
        "id":timeline,
        "location":location,
    }));
    all.append(&mut edits);
    all
}

pub(super) fn key_timeline_time(placement: &project::AnimationPlacement, clip_time: f64) -> f64 {
    placement.start_seconds + (clip_time - placement.source_start_seconds)
}

pub(super) fn key_marker_x(
    placement: &project::AnimationPlacement,
    clip_time: f64,
    duration: f64,
    width: f64,
    zoom: f32,
) -> f32 {
    time_to_x(
        key_timeline_time(placement, clip_time),
        duration,
        width,
        zoom,
    )
}

#[cfg(test)]
pub(super) fn key_hit(x: f32, marker_x: f32) -> bool {
    (x - marker_x).abs() <= 7.0
}

/// Convert a pointer timeline time to a frame-snapped clip time and back to
/// the timeline time the edit should send.
pub(super) fn frame_at_time(time: f64, fps: u32) -> u64 {
    (time.max(0.0) * f64::from(fps.max(1))).floor() as u64
}

#[cfg(test)]
pub(super) fn clamp_seek_time(time: f64, duration: f64) -> f64 {
    if duration <= 0.0 {
        return 0.0;
    }
    // Seek requires 0 <= time < duration.
    let last = f64::from_bits(duration.to_bits() - 1);
    time.clamp(0.0, last)
}

fn inspector_clip_row(label: &str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .gap_2()
        .py(px(2.))
        .child(
            div()
                .w(px(92.))
                .flex_shrink_0()
                .text_color(rgb(0x9098a6))
                .child(label.to_owned()),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// A band's label: the clip's file name, or a short id while unknown.
fn clip_label(
    names: &std::collections::BTreeMap<String, String>,
    clip: project::AssetId,
) -> String {
    let id = clip.to_string();
    names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| id[..8].to_owned())
}

pub(super) fn unique_track_name(existing: &[String], base: &str) -> String {
    let base = if base.trim().is_empty() {
        "Track"
    } else {
        base
    };
    if !existing.iter().any(|name| name == base) {
        return base.to_owned();
    }
    for suffix in 1.. {
        let candidate = format!("{base}_{suffix}");
        if !existing.iter().any(|name| name == &candidate) {
            return candidate;
        }
    }
    unreachable!("an unbounded suffix search always finds a name")
}

#[cfg(test)]
pub(super) fn drop_row(y: f32, track_count: usize) -> Option<usize> {
    if y < 0.0 {
        return None;
    }
    let row = (y / ROW_HEIGHT) as usize;
    (row < track_count).then_some(row)
}

/// A tick step that keeps labels about `min_pixels` apart.
pub(super) fn frame_step(fps: u32, pixels_per_second: f64, min_pixels: f32) -> u64 {
    let fps = fps.max(1);
    let frames = (f64::from(min_pixels) * f64::from(fps) / pixels_per_second.max(0.0001))
        .ceil()
        .max(1.0) as u64;
    frames.max(1)
}

pub(super) struct TimelineTrackContext<'a> {
    clips: &'a std::collections::BTreeMap<String, String>,
    clip_payloads: &'a std::collections::BTreeMap<String, project::AnimationClip>,
    keyable: bool,
    read_only: bool,
    /// Why the track's binding has no scene target, when it has none.
    unresolved: Option<String>,
    /// The selected node's binding already has its own track.
    selected_binding_has_track: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PlacementPreview {
    pub placement: uuid::Uuid,
    pub binding: String,
    pub start_seconds: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SelectedKey {
    pub placement: uuid::Uuid,
    pub clip_time: f64,
}

#[derive(Clone, Debug)]
pub(super) struct KeyPreview {
    pub placement: uuid::Uuid,
    pub from_seconds: f64,
    pub to_seconds: f64,
}

#[derive(Clone, Debug)]
struct KeyDrag {
    placement: uuid::Uuid,
    clip_time: f64,
}

pub(super) struct TrackRename {
    pub binding: String,
    pub name: String,
    pub input: Entity<InputState>,
}

#[derive(Clone, Copy)]
struct TimelineMetrics {
    duration: f64,
    fps: u32,
    available: f32,
    zoom: f32,
    pps: f64,
}

pub(super) struct TimelineStartEdit {
    pub placement: uuid::Uuid,
    pub binding: String,
    pub start_seconds: f64,
    pub input: Entity<InputState>,
}

pub(super) struct TimelinePanel {
    pub zoom: f32,
    pub drag_preview: Option<PlacementPreview>,
    pub drag_grab_offset: f64,
    pub selected_key: Option<SelectedKey>,
    pub key_drag_preview: Option<KeyPreview>,
    pub scrub_held: bool,
    pub renaming: Option<TrackRename>,
    pub duration_edit: Option<Entity<InputState>>,
    pub fps_edit: Option<Entity<InputState>>,
    pub scroll: ScrollHandle,
    /// The open timeline and its track count at the last render, so a new
    /// track (appended last) can be scrolled into view.
    pub seen_tracks: Option<(String, usize)>,
    pub panel_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub content_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl TimelinePanel {
    pub(super) fn new() -> Self {
        Self {
            zoom: 1.0,
            drag_preview: None,
            drag_grab_offset: 0.0,
            selected_key: None,
            key_drag_preview: None,
            scrub_held: false,
            renaming: None,
            duration_edit: None,
            fps_edit: None,
            scroll: ScrollHandle::new(),
            seen_tracks: None,
            panel_bounds: Rc::new(Cell::new(Bounds::default())),
            content_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }
}

#[derive(Clone)]
struct PlacementDrag {
    placement: uuid::Uuid,
}

struct DragLabel(String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(rgb(0x3a3d45))
            .text_sm()
            .text_color(rgb(0xd4d7dd))
            .child(self.0.clone())
    }
}

impl Session {
    /// Select the clip the Inspector shows. Selection is session state, not
    /// an edit, so it never enters the Undo history.
    pub(super) fn select_timeline_placement(
        &mut self,
        placement: Option<uuid::Uuid>,
        cx: &mut Context<Self>,
    ) {
        if self.selected_timeline_placement != placement {
            self.selected_timeline_placement = placement;
            cx.notify();
        }
    }

    /// Latest-only scrub: one seek in flight, replaced by the newest position.
    pub(super) fn timeline_scrub(&mut self, time: f64, cx: &mut Context<Self>) {
        self.animation_scrub_pending = Some(time);
        if self.animation_scrub_in_flight {
            self.animation_seek_target = Some(time);
            return;
        }
        let project = self.project_value();
        if !project.is_object() {
            return;
        }
        let Some(time) = self.animation_scrub_pending.take() else {
            return;
        };
        self.animation_scrub_in_flight = true;
        self.animation_seek_target = Some(time);
        self.send(
            Command::AnimationSeek {
                project,
                time_seconds: time,
            },
            cx,
        );
    }

    pub(super) fn timeline_operation(&mut self, operation: Value, cx: &mut Context<Self>) {
        let Some(timeline) = self.animation_timeline_id.clone() else {
            return;
        };
        let project = self.project_value();
        if !project.is_object() {
            return;
        }
        self.send(
            Command::Apply {
                project,
                edits: vec![json!({
                    "kind":"edit_animation_timeline",
                    "timeline":timeline,
                    "operation":operation,
                })],
                follow: Follow::Nothing,
                form: None,
            },
            cx,
        );
    }

    /// A free timeline location in `folder`, using Contents' naming rule.
    fn new_timeline_location(&self, folder: &str) -> String {
        let taken = self.contents.names_in(folder);
        super::contents_tree::join(
            folder,
            &super::contents_tree::unique_name(&taken, "Timeline", ".timeline"),
        )
    }

    /// Create a timeline and apply its first edits as one undo step, then
    /// select it in the Timeline panel.
    fn apply_new_timeline(
        &mut self,
        timeline: String,
        location: String,
        edits: Vec<Value>,
        cx: &mut Context<Self>,
    ) {
        let project = self.project_value();
        if !project.is_object() {
            return;
        }
        let edits = timeline_creation_edits(&timeline, location, edits);
        self.send(
            Command::Apply {
                project,
                edits,
                follow: Follow::SelectTimeline { timeline },
                form: None,
            },
            cx,
        );
    }

    /// A clip dropped on the empty Timeline target with no timeline open:
    /// create one beside the clip, select it, and place the clip at the drop
    /// time. One apply, so one undo step.
    pub(super) fn drop_clip_without_timeline(
        &mut self,
        entry: &Value,
        clip: String,
        time: f64,
        cx: &mut Context<Self>,
    ) {
        let folder = entry["location"]
            .as_str()
            .map(super::contents_tree::parent)
            .map(str::to_owned)
            .unwrap_or_else(|| super::contents_tree::target_folder(self.contents.selected()));
        let timeline = uuid::Uuid::new_v4().to_string();
        let location = match entry["location"].as_str() {
            Some(clip_location) => {
                let taken = self.contents.names_in(&folder);
                timeline_drop_location(clip_location, &taken)
            }
            None => self.new_timeline_location(&folder),
        };
        let edits = vec![json!({
            "kind":"edit_animation_timeline",
            "timeline":timeline,
            "operation":{"kind":"place_clip","clip":clip,"start_seconds":time},
        })];
        self.apply_new_timeline(timeline, location, edits, cx);
    }

    /// A Hierarchy node dropped on a track header (`track`) or the empty
    /// area binds that track, or a new one, to the node. With no timeline open,
    /// the same apply creates one first and selects it.
    pub(super) fn bind_dropped_node(
        &mut self,
        drag: &super::hierarchy::HierarchyDrag,
        track: Option<String>,
        existing: &[String],
        cx: &mut Context<Self>,
    ) {
        let open_timeline = self.animation_timeline_id.clone();
        let timeline = open_timeline
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let project = self.project_value();
        if !project.is_object() {
            return;
        }
        let edits = node_binding_edits(
            &timeline,
            &drag.node,
            drag.binding.as_ref(),
            track,
            existing,
        );
        if edits.is_empty() {
            return;
        }
        if open_timeline.is_some() {
            self.send(
                Command::Apply {
                    project,
                    edits,
                    follow: Follow::Nothing,
                    form: None,
                },
                cx,
            );
        } else {
            let folder = super::contents_tree::target_folder(self.contents.selected());
            let location = self.new_timeline_location(&folder);
            self.apply_new_timeline(timeline, location, edits, cx);
        }
    }
}

impl EditorPanel {
    /// Refresh the picker and selected payload when the panel is opened.
    pub(super) fn refresh_timeline(&mut self, cx: &mut Context<Self>) {
        let project = self.session.read(cx).project_value();
        if !project.is_object() {
            return;
        }
        let timeline = self.session.read(cx).animation_timeline_id.clone();
        self.session.update(cx, |session, cx| {
            session.send(
                Command::AnimationTimelines {
                    project: project.clone(),
                },
                cx,
            );
            if let Some(timeline) = timeline {
                session.send(Command::AnimationTimeline { project, timeline }, cx);
            }
        });
    }

    /// The Inspector page for the clip selected in the Timeline. Returns
    /// `None` when there is no valid selection, so the normal Inspector
    /// target shows instead.
    pub(super) fn timeline_clip_inspector(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let id = session.selected_timeline_placement?;
        let timeline = session.animation_timeline.as_ref()?;
        let (track, placement) = timeline.tracks.iter().find_map(|track| {
            track
                .placements
                .iter()
                .find(|placement| placement.id == id)
                .map(|placement| (track, placement))
        })?;
        let clip_name = clip_label(&session.animation_clip_names, placement.clip);
        let fps = Self::session_fps(session);
        let frame = frame_at_time(placement.start_seconds, fps);
        let start_input = self
            .timeline_start_input
            .as_ref()
            .filter(|edit| {
                edit.placement == id
                    && edit.binding == track.binding
                    && (edit.start_seconds - placement.start_seconds).abs() < 1e-9
            })
            .map(|edit| edit.input.clone());
        let start_value = if let Some(input) = start_input {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(88.)).child(Input::new(&input).xsmall()))
                .child(
                    div()
                        .text_color(rgb(0x9098a6))
                        .child(format!("s · frame {frame}")),
                )
                .into_any_element()
        } else {
            div()
                .child(format!("{:.3} s · frame {frame}", placement.start_seconds))
                .into_any_element()
        };
        let page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .child(Icon::new(assets::IconName::Clapperboard).size(px(18.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(clip_name),
                            )
                            .child(
                                div()
                                    .text_color(rgb(0x9098a6))
                                    .truncate()
                                    .child(format!("clip on track {}", track.binding)),
                            ),
                    ),
            )
            .child(inspector_clip_row("Start", start_value))
            .child(inspector_clip_row(
                "Length",
                div().child(format!("{:.3} s", placement.duration_seconds)),
            ));
        Some(page.into_any_element())
    }

    /// Delete removes the selected band. Bound on the panel wrapper because
    /// that element holds the panel's focus handle.
    pub(super) fn timeline_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.timeline.renaming.is_some() {
            return;
        }
        if matches!(event.keystroke.key.as_str(), "delete" | "backspace") {
            if let Some(key) = self.timeline.selected_key.clone() {
                self.delete_key(key.placement, key.clip_time, cx);
            } else if let Some(placement) = self.session.read(cx).selected_timeline_placement {
                self.remove_placement(placement, cx);
            }
        }
    }

    pub(super) fn timeline_go_to_start(&mut self, cx: &mut Context<Self>) {
        self.timeline_seek_frame(0, cx);
    }

    pub(super) fn timeline_go_to_end(&mut self, cx: &mut Context<Self>) {
        let frame = {
            let session = self.session.read(cx);
            let fps = Self::session_fps(session);
            let duration = session
                .animation_timeline
                .as_ref()
                .map_or(0.0, |timeline| timeline.duration_seconds);
            last_frame(duration, fps)
        };
        self.timeline_seek_frame(frame, cx);
    }

    pub(super) fn timeline_step_frame(&mut self, delta: i64, cx: &mut Context<Self>) {
        let frame = {
            let session = self.session.read(cx);
            let Some(state) = session.animation_state.as_ref() else {
                return;
            };
            let fps = Self::session_fps(session);
            let duration = session
                .animation_timeline
                .as_ref()
                .map_or(0.0, |timeline| timeline.duration_seconds);
            let base = step_base_frame(session.animation_seek_target, state.frame, fps);
            step_frame(base, delta, duration, fps)
        };
        self.timeline_seek_frame(frame, cx);
    }

    fn timeline_seek_frame(&mut self, frame: u64, cx: &mut Context<Self>) {
        let time = {
            let session = self.session.read(cx);
            frame_time(frame, Self::session_fps(session))
        };
        self.session
            .update(cx, |session, cx| session.timeline_scrub(time, cx));
    }

    pub(super) fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        let (method, params) = {
            let session = self.session.read(cx);
            if session.animation_timeline_id.is_none() {
                return;
            }
            let project = session.project_value();
            if !project.is_object() {
                return;
            }
            if session
                .animation_state
                .as_ref()
                .is_some_and(|state| state.playing)
            {
                (Method::AnimationPause, json!({"project": project}))
            } else {
                (
                    Method::AnimationPlay,
                    json!({"project": project, "loop": session.loop_enabled}),
                )
            }
        };
        self.session.update(cx, |session, cx| {
            session.send(Command::Animation { method, params }, cx);
        });
    }

    pub(super) fn toggle_loop(&mut self, cx: &mut Context<Self>) {
        let (looping, playing, project) = self.session.update(cx, |session, _| {
            session.loop_enabled = !session.loop_enabled;
            (
                session.loop_enabled,
                session
                    .animation_state
                    .as_ref()
                    .is_some_and(|state| state.playing),
                session.project_value(),
            )
        });
        if playing && project.is_object() {
            self.session.update(cx, |session, cx| {
                session.send(
                    Command::Animation {
                        method: Method::AnimationPlay,
                        params: json!({"project": project, "loop": looping}),
                    },
                    cx,
                );
            });
        }
        cx.notify();
    }

    fn session_fps(session: &Session) -> u32 {
        session
            .animation_state
            .as_ref()
            .and_then(|state| state.fps)
            .or_else(|| {
                session
                    .animation_timeline
                    .as_ref()
                    .map(|timeline| timeline.fps)
            })
            .unwrap_or(24)
            .max(1)
    }

    pub(super) fn timeline_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !cx.has_active_drag() {
            self.timeline.drag_preview = None;
            self.timeline.key_drag_preview = None;
        }
        // While playing, the backend's looping state is what the Loop button
        // shows; keep the shared preference in step so both panels agree.
        let state_loop = {
            let session = self.session.read(cx);
            session
                .animation_state
                .as_ref()
                .filter(|state| state.playing)
                .map(|state| state.looping)
        };
        if let Some(looping) = state_loop {
            self.session
                .update(cx, |session, _| session.loop_enabled = looping);
        }
        let session = self.session.read(cx);
        let state = session.animation_state.clone();
        let timeline = session.animation_timeline.clone();
        let timeline_error = session.animation_timeline_error.clone();
        let timelines = session.animation_timelines.clone();
        let clips = session.animation_clip_names.clone();
        let clip_payloads = session.animation_clips.clone();
        let read_only = session.document().is_read_only();
        let selected_placement = session.selected_timeline_placement;
        let selected_timeline = session.animation_timeline_id.clone();
        let seen = selected_timeline
            .clone()
            .zip(timeline.as_ref().map(|timeline| timeline.tracks.len()));
        if let (Some((id, count)), Some((seen_id, seen_count))) =
            (&seen, &self.timeline.seen_tracks)
            && id == seen_id
            && count > seen_count
        {
            self.timeline.scroll.scroll_to_bottom();
        }
        self.timeline.seen_tracks = seen;
        let playing = state.as_ref().is_some_and(|state| state.playing);
        let dropped = session.animation_dropped_frames;
        let looping = session.loop_enabled;
        let time = state.as_ref().map_or(0.0, |state| state.time_seconds);
        let frame = state.as_ref().map_or(0, |state| state.frame);
        let fps = state
            .as_ref()
            .and_then(|state| state.fps)
            .or_else(|| timeline.as_ref().map(|timeline| timeline.fps))
            .unwrap_or(24);
        let duration = timeline
            .as_ref()
            .map(|timeline| timeline.duration_seconds)
            .unwrap_or(0.0);
        let bindings = timeline
            .as_ref()
            .map(|timeline| {
                timeline
                    .tracks
                    .iter()
                    .map(|track| track.binding.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let panel_width = f32::from(self.timeline.panel_bounds.get().size.width);
        let available = if panel_width > HEADER_WIDTH + 40.0 {
            panel_width - HEADER_WIDTH - 8.0
        } else {
            640.0
        };
        let zoom = self.timeline.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let right_width = (available * zoom).max(1.0);
        let pps = pixels_per_second(duration, f64::from(available), zoom);
        let playhead_x = time_to_x(time, duration, f64::from(available), zoom);

        let picker_label = selected_timeline
            .as_ref()
            .and_then(|id| {
                timelines
                    .iter()
                    .find(|entry| entry["id"].as_str() == Some(id.as_str()))
            })
            .and_then(|entry| entry["name"].as_str())
            .unwrap_or(if selected_timeline.is_some() {
                "Timeline"
            } else {
                "No timeline"
            })
            .to_owned();
        // Timelines become current by double-clicking them in Contents.
        let picker = div().text_xs().child(picker_label);

        let no_timeline = selected_timeline.is_none();
        let start_button = Button::new("timeline-start")
            .icon(assets::IconName::SkipBack)
            .xsmall()
            .disabled(no_timeline)
            .tooltip("Go to the first frame (Home)")
            .on_click(cx.listener(|this, _, _, cx| this.timeline_go_to_start(cx)));
        let back_button = Button::new("timeline-back")
            .icon(assets::IconName::StepBack)
            .xsmall()
            .disabled(no_timeline)
            .tooltip("Previous frame (Left)")
            .on_click(cx.listener(|this, _, _, cx| this.timeline_step_frame(-1, cx)));
        let play_button = Button::new("timeline-play")
            .icon(if playing {
                assets::IconName::Pause
            } else {
                assets::IconName::Play
            })
            .xsmall()
            .disabled(no_timeline)
            .tooltip(if playing {
                "Pause (Space)"
            } else {
                "Play (Space)"
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_playback(cx)));
        let forward_button = Button::new("timeline-forward")
            .icon(assets::IconName::StepForward)
            .xsmall()
            .disabled(no_timeline)
            .tooltip("Next frame (Right)")
            .on_click(cx.listener(|this, _, _, cx| this.timeline_step_frame(1, cx)));
        let end_button = Button::new("timeline-end")
            .icon(assets::IconName::SkipForward)
            .xsmall()
            .disabled(no_timeline)
            .tooltip("Go to the last frame (End)")
            .on_click(cx.listener(|this, _, _, cx| this.timeline_go_to_end(cx)));
        let loop_button = Button::new("timeline-loop")
            .icon(assets::IconName::Repeat)
            .xsmall()
            .toggled(looping)
            .disabled(no_timeline)
            .tooltip("Loop playback")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_loop(cx)));

        let time_label = if playing && dropped > 0 {
            format!("{time:.3} s   frame {frame}   dropped {dropped}")
        } else {
            format!("{time:.3} s   frame {frame}")
        };
        // The length is edited here: keys and clips past the end need a longer timeline.
        let duration_control = if let Some(input) = self.timeline.duration_edit.clone() {
            div()
                .flex_none()
                .w(px(72.0))
                .child(Input::new(&input).xsmall())
                .into_any_element()
        } else {
            Button::new("timeline-duration")
                .label(format!("{duration:.3} s"))
                .xsmall()
                .disabled(no_timeline || read_only)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.begin_duration_edit(duration, window, cx);
                }))
                .into_any_element()
        };
        let fps_control = if let Some(input) = self.timeline.fps_edit.clone() {
            div()
                .flex_none()
                .w(px(52.0))
                .child(Input::new(&input).xsmall())
                .into_any_element()
        } else {
            Button::new("timeline-fps")
                .label(format!("{fps} fps"))
                .xsmall()
                .disabled(no_timeline || read_only)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.begin_fps_edit(fps, window, cx);
                }))
                .into_any_element()
        };
        let header = div()
            .flex()
            // Wrap instead of squeezing the edit fields when the panel is narrow.
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(0x353943))
            .child(picker)
            .child(start_button)
            .child(back_button)
            .child(play_button)
            .child(forward_button)
            .child(end_button)
            .child(loop_button)
            .child(div().text_xs().text_color(rgb(0x8d93a1)).child(time_label))
            .child(fps_control)
            .child(duration_control);

        let metrics = TimelineMetrics {
            duration,
            fps,
            available,
            zoom,
            pps,
        };
        // Retargeting onto a binding that already has a track is refused by
        // core, so the menu item is disabled instead of failing silently.
        // The row's own track is not a conflict: retargeting an unresolved
        // track onto its own binding repairs it.
        let selected_binding = {
            let session = self.session.read(cx);
            session
                .selected_project_node
                .as_deref()
                .and_then(|node| super::project_actions::node_binding(&session.project_tree, node))
                .map(|(binding, _)| binding)
        };
        let track_rows = timeline
            .as_ref()
            .map(|timeline| {
                timeline
                    .tracks
                    .iter()
                    .enumerate()
                    .map(|(row, track)| {
                        let selected_binding_has_track =
                            selected_binding.as_deref().is_some_and(|binding| {
                                retarget_binding_conflict(&timeline.tracks, row, binding)
                            });
                        self.timeline_track(
                            track,
                            metrics,
                            selected_placement,
                            TimelineTrackContext {
                                clips: &clips,
                                clip_payloads: &clip_payloads,
                                keyable: is_keyable_binding(state.as_ref(), &track.binding),
                                read_only,
                                unresolved: unresolved_binding_reason(
                                    state.as_ref(),
                                    &track.binding,
                                ),
                                selected_binding_has_track,
                            },
                            cx,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // The ruler stays at the top while the tracks scroll under it: it is
        // drawn last, moved down by the vertical scroll, over a spacer.
        let scroll_y = -f32::from(self.timeline.scroll.offset().y);
        let ruler = div()
            .absolute()
            .left_0()
            .top(px(scroll_y.max(0.0)))
            .bg(rgb(0x202228))
            // Or a click also selects the clip scrolled under the ruler.
            .block_mouse_except_scroll()
            .child(self.timeline_ruler(metrics, playhead_x, cx));
        let mut scroll_content = div()
            .relative()
            .flex()
            .flex_col()
            .w(px(HEADER_WIDTH + right_width))
            .child(div().h(px(RULER_HEIGHT)).flex_none())
            .children(track_rows);
        if let Some(error) = timeline_error {
            scroll_content = scroll_content.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(rgb(0xd08080))
                    .child(error),
            );
        }
        scroll_content = scroll_content.child(ruler);
        // The drop target is pinned below the scrolled track list so a short
        // panel never hides it. The wheel scrolls this area manually; the
        // scrollbar overlays it, so Ctrl+wheel can zoom without also
        // scrolling.
        let scroll = self.timeline.scroll.clone();
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("timeline-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .track_scroll(&scroll)
                            .child(scroll_content),
                    )
                    .vertical_scrollbar(&scroll),
            )
            .child(self.timeline_empty_target(timeline.as_ref(), metrics, read_only, cx));

        let add_track = {
            let session = self.session.clone();
            let bindings = bindings.clone();
            Button::new("timeline-add-track")
                .label("+ Track")
                .xsmall()
                .disabled(read_only || selected_timeline.is_none())
                .on_click(move |_, _, cx| {
                    let binding = unique_track_name(&bindings, "Track");
                    let session = session.clone();
                    session.update(cx, |session, cx| {
                        session
                            .timeline_operation(json!({"kind":"add_track","binding":binding}), cx);
                    });
                })
        };

        let panel_bounds = self.timeline.panel_bounds.clone();
        let panel_canvas = canvas(
            move |bounds, window, _| {
                let previous = panel_bounds.replace(bounds);
                if previous.size.width != bounds.size.width {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let root = div()
            .id("timeline-panel")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x202228))
            .text_color(rgb(0xd4d7dd))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if event.modifiers.control {
                    let delta = match event.delta {
                        ScrollDelta::Pixels(p) => f32::from(p.y) * 0.005,
                        ScrollDelta::Lines(p) => p.y * 0.12,
                    };
                    if delta == 0.0 {
                        return;
                    }
                    this.timeline.zoom = zoom_after_wheel(this.timeline.zoom, delta);
                    cx.notify();
                    return;
                }
                // Plain wheel scrolls the track list in both directions.
                let delta = event.delta.pixel_delta(window.line_height());
                let scroll = this.timeline.scroll.clone();
                let offset = scroll.offset();
                let max_offset = scroll.max_offset();
                let next = point(
                    px(scroll_after_wheel(
                        f32::from(offset.x),
                        f32::from(delta.x),
                        f32::from(max_offset.x),
                    )),
                    px(scroll_after_wheel(
                        f32::from(offset.y),
                        f32::from(delta.y),
                        f32::from(max_offset.y),
                    )),
                );
                if next != offset {
                    scroll.set_offset(next);
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if !this.timeline.scrub_held {
                    return;
                }
                this.timeline_scrub_at(event.position, duration, available, zoom, fps, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.timeline.scrub_held = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.timeline.scrub_held = false;
                }),
            )
            .child(panel_canvas)
            .child(header)
            .child(body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(0x353943))
                    .child(add_track),
            );
        root.into_any_element()
    }

    fn timeline_ruler(
        &mut self,
        metrics: TimelineMetrics,
        playhead_x: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let TimelineMetrics {
            duration,
            fps,
            available,
            zoom,
            pps,
        } = metrics;
        let step = frame_step(fps, pps, 80.0);
        let mut ticks = div().relative().h(px(RULER_HEIGHT)).w(px(available * zoom));
        if duration > 0.0 {
            let frames = (duration * f64::from(fps.max(1))).ceil() as u64;
            for frame in (0..=frames).step_by(step as usize) {
                let x = time_to_x(
                    frame as f64 / f64::from(fps.max(1)),
                    duration,
                    f64::from(available),
                    zoom,
                );
                ticks = ticks.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top_0()
                        .h_full()
                        .border_l_1()
                        .border_color(rgb(0x454a55))
                        .child(
                            div()
                                .pl_1()
                                .text_xs()
                                .whitespace_nowrap()
                                .text_color(rgb(0x8d93a1))
                                .child(frame.to_string()),
                        ),
                );
            }
        }
        let content_bounds = self.timeline.content_bounds.clone();
        let ruler_canvas = canvas(
            move |bounds, _, _| {
                content_bounds.set(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        ticks = ticks.child(ruler_canvas).child(
            div()
                .absolute()
                .left(px(playhead_x))
                .top_0()
                .h_full()
                .w(px(2.0))
                .bg(rgb(0xe0a458)),
        );
        let down_bounds = self.timeline.content_bounds.clone();
        div()
            .flex()
            .child(div().w(px(HEADER_WIDTH)).h(px(RULER_HEIGHT)))
            .child(ticks.id("timeline-ruler").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.timeline.scrub_held = true;
                    let bounds = down_bounds.get();
                    let x = f32::from(event.position.x - bounds.origin.x);
                    let time = snap_seek_time(
                        x_to_time(x, duration, f64::from(available), zoom),
                        duration,
                        fps,
                    );
                    this.session
                        .update(cx, |session, cx| session.timeline_scrub(time, cx));
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn timeline_track(
        &mut self,
        track: &project::AnimationTrack,
        metrics: TimelineMetrics,
        selected_placement: Option<uuid::Uuid>,
        context: TimelineTrackContext<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let TimelineTrackContext {
            clips,
            clip_payloads,
            keyable,
            read_only,
            unresolved,
            selected_binding_has_track,
        } = context;
        let TimelineMetrics {
            duration,
            fps,
            available,
            zoom,
            pps,
        } = metrics;
        let header = self.timeline_track_header(
            track,
            keyable,
            read_only,
            unresolved.clone(),
            selected_binding_has_track,
            cx,
        );
        let ghost = {
            let preview = self
                .timeline
                .drag_preview
                .clone()
                .filter(|preview| preview.binding == track.binding);
            preview.and_then(|preview| {
                let session = self.session.read(cx);
                let timeline = session.animation_timeline.as_ref()?;
                let source = timeline.tracks.iter().find(|track| {
                    track
                        .placements
                        .iter()
                        .any(|placement| placement.id == preview.placement)
                })?;
                if source.binding == track.binding {
                    return None;
                }
                let placement = source
                    .placements
                    .iter()
                    .find(|placement| placement.id == preview.placement)?;
                let clip_name = clip_label(clips, placement.clip);
                Some((clip_name, placement.duration_seconds, preview.start_seconds))
            })
        };
        let row_placements = track
            .placements
            .iter()
            .map(|placement| placement.id)
            .collect::<Vec<_>>();
        let mut row = div()
            .id(SharedString::from(format!(
                "timeline-row-{}",
                track.binding
            )))
            .relative()
            .h(px(ROW_HEIGHT))
            .w(px(available * zoom))
            .border_b_1()
            .border_color(rgb(0x30333a))
            .drag_over::<PlacementDrag>(|style, _, _, _| style.bg(rgb(0x2b3b32)))
            .drag_over::<super::panels::contents::ContentsDrag>(|style, _, _, _| {
                style.bg(rgb(0x2b3b32))
            })
            .when(unresolved.is_some(), |this| this.opacity(0.55));
        for placement in &track.placements {
            let clip_name = clip_label(clips, placement.clip);
            let preview = self
                .timeline
                .drag_preview
                .as_ref()
                .filter(|preview| {
                    preview.placement == placement.id && preview.binding == track.binding
                })
                .map(|preview| preview.start_seconds);
            let start = preview.unwrap_or(placement.start_seconds);
            let x = time_to_x(start, duration, f64::from(available), zoom);
            let width = (placement.duration_seconds * pps).max(6.0) as f32;
            let selected = selected_placement == Some(placement.id);
            let placement_id = placement.id;
            let placement_start = placement.start_seconds;
            let menu_binding = track.binding.clone();
            let menu_clip = placement.clip;
            let menu_duration = placement.duration_seconds;
            let menu_hold = placement.hold;
            let band = div()
                .id(SharedString::from(format!(
                    "timeline-placement-{placement_id}"
                )))
                .absolute()
                .left(px(x))
                .top(px(3.0))
                .h(px(ROW_HEIGHT - 6.0))
                .w(px(width))
                .rounded_sm()
                .border_1()
                .border_color(if selected {
                    rgb(0xe0a458)
                } else {
                    rgb(0x5b7a99)
                })
                .bg(if selected {
                    rgb(0x4a4132)
                } else {
                    rgb(0x2d3d4d)
                })
                .overflow_hidden()
                .px_1()
                .text_xs()
                .child(if placement.hold {
                    format!("{clip_name} ⇥")
                } else {
                    clip_name.clone()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        // Delete reaches the panel only while it holds focus.
                        this.focus.focus(window, cx);
                        this.session.update(cx, |session, cx| {
                            session.select_timeline_placement(Some(placement_id), cx)
                        });
                        this.timeline.selected_key = None;
                        let bounds = this.timeline.content_bounds.get();
                        let x = f32::from(event.position.x - bounds.origin.x);
                        let pointer_time = x_to_time(x, duration, f64::from(available), zoom);
                        this.timeline.drag_grab_offset = (pointer_time - placement_start).max(0.0);
                        cx.notify();
                    }),
                )
                .on_drag(
                    PlacementDrag {
                        placement: placement_id,
                    },
                    move |_, _, _, cx| cx.new(|_| DragLabel(clip_name.clone())),
                )
                .context_menu({
                    let this = cx.entity().downgrade();
                    let menu_binding = menu_binding.clone();
                    move |menu, _, _| {
                        let this_delete = this.clone();
                        let this_move = this.clone();
                        let this_duplicate = this.clone();
                        let this_hold = this.clone();
                        let move_binding = menu_binding.clone();
                        let duplicate_binding = menu_binding.clone();
                        menu.item(PopupMenuItem::new("Delete").on_click(move |_, _, cx| {
                            let _ = this_delete.update(cx, |this, cx| {
                                this.remove_placement(placement_id, cx);
                            });
                        }))
                        .item(
                            PopupMenuItem::new("Move to Playhead").on_click(move |_, _, cx| {
                                let _ = this_move.update(cx, |this, cx| {
                                    let time = this
                                        .session
                                        .read(cx)
                                        .animation_state
                                        .as_ref()
                                        .map_or(0.0, |state| state.time_seconds);
                                    this.move_placement(placement_id, &move_binding, time, cx);
                                });
                            }),
                        )
                        .item(PopupMenuItem::new("Duplicate").on_click(move |_, _, cx| {
                            let _ = this_duplicate.update(cx, |this, cx| {
                                let operation = duplicate_placement_operation(
                                    &duplicate_binding,
                                    menu_clip,
                                    placement_start,
                                    menu_duration,
                                );
                                this.session.update(cx, |session, cx| {
                                    session.timeline_operation(operation, cx);
                                });
                            });
                        }))
                        .item(
                            PopupMenuItem::new("Hold Last Value")
                                .checked(menu_hold)
                                .on_click(move |_, _, cx| {
                                    let _ = this_hold.update(cx, |this, cx| {
                                        if this.session.read(cx).document().is_read_only() {
                                            return;
                                        }
                                        this.session.update(cx, |session, cx| {
                                            session.timeline_operation(
                                                toggle_hold_operation(placement_id, menu_hold),
                                                cx,
                                            );
                                        });
                                    });
                                }),
                        )
                    }
                });
            row = row.child(band);
            if keyable && let Some(clip) = clip_payloads.get(&placement.clip.to_string()) {
                for key_time in key_times(clip) {
                    let timeline_time = key_timeline_time(placement, key_time);
                    if timeline_time < placement.start_seconds
                        || timeline_time >= placement.start_seconds + placement.duration_seconds
                    {
                        continue;
                    }
                    let shown_time = self
                        .timeline
                        .key_drag_preview
                        .as_ref()
                        .filter(|preview| {
                            preview.placement == placement_id
                                && (preview.from_seconds - key_time).abs() < 1e-9
                        })
                        .map(|preview| preview.to_seconds)
                        .unwrap_or(key_time);
                    let key_x =
                        key_marker_x(placement, shown_time, duration, f64::from(available), zoom);
                    let selected = self.timeline.selected_key.as_ref().is_some_and(|key| {
                        key.placement == placement_id && (key.clip_time - key_time).abs() < 1e-9
                    });
                    let marker = div()
                        .id(SharedString::from(format!(
                            "timeline-key-{placement_id}-{}",
                            key_time.to_bits()
                        )))
                        .absolute()
                        .left(px(key_x - 6.0))
                        .top(px(0.0))
                        .w(px(12.0))
                        .h(px(14.0))
                        .text_xs()
                        .text_color(if selected {
                            rgb(0xe0a458)
                        } else {
                            rgb(0x9fc3e0)
                        })
                        .child("◆")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.focus.focus(window, cx);
                                this.session.update(cx, |session, cx| {
                                    session.select_timeline_placement(None, cx)
                                });
                                this.timeline.selected_key = Some(SelectedKey {
                                    placement: placement_id,
                                    clip_time: key_time,
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_drag(
                            KeyDrag {
                                placement: placement_id,
                                clip_time: key_time,
                            },
                            move |_, _, _, cx| cx.new(|_| DragLabel(format!("Key {key_time:.3}"))),
                        )
                        .context_menu({
                            let this = cx.entity().downgrade();
                            move |menu, _, _| {
                                let this = this.clone();
                                menu.item(PopupMenuItem::new("Delete Key").on_click(
                                    move |_, _, cx| {
                                        let _ = this.update(cx, |this, cx| {
                                            this.delete_key(placement_id, key_time, cx);
                                        });
                                    },
                                ))
                            }
                        });
                    row = row.child(marker);
                }
            }
        }
        if let Some((clip_name, duration_seconds, start)) = ghost {
            let x = time_to_x(start, duration, f64::from(available), zoom);
            let width = (duration_seconds * pps).max(6.0) as f32;
            row = row.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(3.0))
                    .h(px(ROW_HEIGHT - 6.0))
                    .w(px(width))
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(0xe0a458))
                    .bg(rgb(0x4a4132))
                    .overflow_hidden()
                    .px_1()
                    .text_xs()
                    .child(clip_name),
            );
        }
        let drop_binding = track.binding.clone();
        let move_binding = track.binding.clone();
        let drag_binding = track.binding.clone();
        let key_drop_binding = track.binding.clone();
        let key_move_placements = row_placements.clone();
        let key_drop_placements = row_placements.clone();
        let drop_session = self.session.clone();
        let row = row
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                }),
            )
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<PlacementDrag>, _, cx| {
                    let bounds = this.timeline.content_bounds.get();
                    let x = f32::from(event.event.position.x - bounds.origin.x);
                    let pointer = x_to_time(x, duration, f64::from(available), zoom);
                    let placement = event.drag(cx).placement;
                    let raw = (pointer - this.timeline.drag_grab_offset).max(0.0);
                    let (playhead, other_ends) = {
                        let session = this.session.read(cx);
                        let playhead = session
                            .animation_state
                            .as_ref()
                            .map_or(0.0, |state| state.time_seconds);
                        let ends = session
                            .animation_timeline
                            .as_ref()
                            .and_then(|timeline| {
                                timeline
                                    .tracks
                                    .iter()
                                    .find(|track| track.binding == drag_binding)
                            })
                            .map(|track| {
                                track
                                    .placements
                                    .iter()
                                    .filter(|candidate| candidate.id != placement)
                                    .map(|candidate| {
                                        candidate.start_seconds + candidate.duration_seconds
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        (playhead, ends)
                    };
                    let start = snap_clip_drag_start(
                        raw,
                        fps,
                        pps,
                        playhead,
                        &other_ends,
                        !event.event.modifiers.shift,
                    );
                    this.timeline.drag_preview = Some(PlacementPreview {
                        placement,
                        binding: drag_binding.clone(),
                        start_seconds: start,
                    });
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(move |this, drag: &PlacementDrag, _, cx| {
                let start = this
                    .timeline
                    .drag_preview
                    .as_ref()
                    .filter(|preview| {
                        preview.placement == drag.placement && preview.binding == move_binding
                    })
                    .map(|preview| preview.start_seconds);
                this.timeline.drag_preview = None;
                this.session.update(cx, |session, cx| {
                    session.select_timeline_placement(Some(drag.placement), cx)
                });
                if let Some(start) = start {
                    this.move_placement(drag.placement, &move_binding, start, cx);
                }
            }))
            .on_drop(cx.listener(
                move |this, drag: &super::panels::contents::ContentsDrag, window, cx| {
                    if drag.entry["media_type"] != project::CLIP_MEDIA_TYPE {
                        return;
                    }
                    // Read the drop position directly: a drop on a child band
                    // or a fast drag may not have delivered a drag-move to
                    // this row.
                    let bounds = this.timeline.content_bounds.get();
                    let x = f32::from(window.mouse_position().x - bounds.origin.x);
                    let time = drop_time_at_x(x, duration, f64::from(available), zoom, fps);
                    let clip = drag.entry["id"].as_str().unwrap_or_default().to_owned();
                    if clip.is_empty() {
                        return;
                    }
                    let binding = drop_binding.clone();
                    drop_session.update(cx, |session, cx| {
                        session.timeline_operation(
                            json!({
                                "kind":"place_clip",
                                "binding":binding,
                                "clip":clip,
                                "start_seconds":time,
                            }),
                            cx,
                        );
                    });
                },
            ))
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<KeyDrag>, _, cx| {
                    let drag = event.drag(cx);
                    if !key_move_placements.contains(&drag.placement) {
                        return;
                    }
                    let Some(timeline) = this.session.read(cx).animation_timeline.clone() else {
                        return;
                    };
                    let Some(placement) = timeline
                        .tracks
                        .iter()
                        .flat_map(|track| &track.placements)
                        .find(|placement| placement.id == drag.placement)
                        .cloned()
                    else {
                        return;
                    };
                    let bounds = this.timeline.content_bounds.get();
                    let x = f32::from(event.event.position.x - bounds.origin.x);
                    let pointer = x_to_time(x, duration, f64::from(available), zoom);
                    let min = placement.start_seconds;
                    let max = (placement.start_seconds + placement.duration_seconds
                        - 1.0 / f64::from(fps.max(1)))
                    .max(min);
                    let timeline_time = snap_time_to_frame(pointer, fps).clamp(min, max);
                    let clip_time =
                        placement.source_start_seconds + (timeline_time - placement.start_seconds);
                    this.timeline.key_drag_preview = Some(KeyPreview {
                        placement: drag.placement,
                        from_seconds: drag.clip_time,
                        to_seconds: clip_time,
                    });
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(move |this, drag: &KeyDrag, _, cx| {
                if !key_drop_placements.contains(&drag.placement) {
                    return;
                }
                let Some(preview) = this.timeline.key_drag_preview.take() else {
                    return;
                };
                if preview.placement != drag.placement {
                    return;
                }
                let Some(timeline) = this.session.read(cx).animation_timeline.clone() else {
                    return;
                };
                let Some(placement) = timeline
                    .tracks
                    .iter()
                    .flat_map(|track| &track.placements)
                    .find(|placement| placement.id == drag.placement)
                else {
                    return;
                };
                let from_seconds = key_timeline_time(placement, drag.clip_time);
                let to_seconds = key_timeline_time(placement, preview.to_seconds);
                this.timeline.selected_key = Some(SelectedKey {
                    placement: drag.placement,
                    clip_time: preview.to_seconds,
                });
                this.session.update(cx, |session, cx| {
                    session.key_operation(
                        key_drop_binding.clone(),
                        json!({
                            "kind":"move",
                            "from_seconds":from_seconds,
                            "to_seconds":to_seconds,
                        }),
                        cx,
                    );
                });
            }));
        div().flex().child(header).child(row).into_any_element()
    }

    fn timeline_track_header(
        &mut self,
        track: &project::AnimationTrack,
        keyable: bool,
        read_only: bool,
        unresolved: Option<String>,
        selected_binding_has_track: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let binding = track.binding.clone();
        let name = track.name.clone().unwrap_or_else(|| binding.clone());
        let has_warning = unresolved.is_some();
        let warning = unresolved.map(|reason| {
            div()
                .id(SharedString::from(format!(
                    "timeline-track-warning-{binding}"
                )))
                .flex_none()
                .child(
                    Icon::new(assets::IconName::TriangleAlert)
                        .size(px(13.))
                        .text_color(rgb(0xd0a060)),
                )
                .tooltip(super::components::text_tooltip(reason))
        });
        let renaming = self
            .timeline
            .renaming
            .as_ref()
            .filter(|rename| rename.binding == track.binding)
            .map(|rename| rename.input.clone());
        let content = if let Some(input) = renaming {
            Input::new(&input).xsmall().w_full().into_any_element()
        } else {
            div()
                .id(SharedString::from(format!(
                    "timeline-track-header-{}",
                    track.binding
                )))
                .flex()
                .gap_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .child(name.clone())
                // The binding shows beside a name that differs from it.
                .when(track.name.is_some(), |this| {
                    this.child(div().text_color(rgb(0x7d8390)).child(binding.clone()))
                })
                .when(has_warning, |this| this.opacity(0.55))
                .on_click(cx.listener({
                    let binding = binding.clone();
                    let name = name.clone();
                    move |this, _, window, cx| {
                        if !read_only {
                            this.begin_track_rename(binding.clone(), name.clone(), window, cx);
                        }
                    }
                }))
                .into_any_element()
        };
        let key_session = self.session.clone();
        let key_button = (keyable && !read_only).then(|| {
            let binding = binding.clone();
            let session = key_session.clone();
            Button::new(SharedString::from(format!("timeline-key-button-{binding}")))
                .label("◆ Key")
                .xsmall()
                .on_click(move |_, _, cx| {
                    let binding = binding.clone();
                    let session = session.clone();
                    session.update(cx, |session, cx| {
                        session.record_key(binding, cx);
                    });
                })
        });
        let rename_binding = binding.clone();
        let rename_name = name.clone();
        let delete_binding = binding.clone();
        let can_retarget =
            self.session.read(cx).selected_project_node.is_some() && !selected_binding_has_track;
        let this = cx.entity().downgrade();
        div()
            .w(px(HEADER_WIDTH))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_r_1()
            .border_color(rgb(0x30333a))
            .child(div().flex_1().overflow_hidden().child(content))
            .children(warning)
            .children(key_button)
            .when(!read_only, |this| {
                let track = binding.clone();
                let session = self.session.clone();
                this.drag_over::<super::hierarchy::HierarchyDrag>(|style, _, _, _| {
                    style.bg(rgb(0x2b3b32))
                })
                .on_drop(move |drag: &super::hierarchy::HierarchyDrag, _, cx| {
                    let track = track.clone();
                    session.update(cx, |session, cx| {
                        session.bind_dropped_node(drag, Some(track), &[], cx)
                    });
                })
            })
            .context_menu(move |menu, _, _| {
                let this_rename = this.clone();
                let this_delete = this.clone();
                let this_retarget = this.clone();
                let rename = rename_binding.clone();
                let rename_name = rename_name.clone();
                let delete = delete_binding.clone();
                let retarget = binding.clone();
                menu.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    let rename = rename.clone();
                    let rename_name = rename_name.clone();
                    let _ = this_rename.update(cx, |this, cx| {
                        this.begin_track_rename(rename, rename_name, window, cx);
                    });
                }))
                .item(
                    PopupMenuItem::new("Delete Track").on_click(move |_, _, cx| {
                        let delete = delete.clone();
                        let _ = this_delete.update(cx, |this, cx| {
                            this.remove_track(delete, cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(if selected_binding_has_track {
                        "Retarget to Selected Node (it already has a track)"
                    } else {
                        "Retarget to Selected Node"
                    })
                    .disabled(!can_retarget)
                    .on_click(move |_, _, cx| {
                        let track = retarget.clone();
                        let _ = this_retarget.update(cx, |this, cx| {
                            this.retarget_track_to_selected_node(track, cx);
                        });
                    }),
                )
            })
            .into_any_element()
    }

    fn timeline_empty_target(
        &mut self,
        timeline: Option<&project::AnimationTimeline>,
        metrics: TimelineMetrics,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let TimelineMetrics {
            duration,
            fps,
            available,
            zoom,
            ..
        } = metrics;
        let bindings = timeline
            .map(|timeline| {
                timeline
                    .tracks
                    .iter()
                    .map(|track| track.binding.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let session = self.session.clone();
        div()
            .id("timeline-empty-target")
            .flex()
            .flex_none()
            .h(px(ROW_HEIGHT * 0.6))
            .w_full()
            // A rule above the hint shows where the scrolled track list ends,
            // so a row cut by the panel edge does not read as overlapped.
            .border_t_1()
            .border_color(rgb(0x454a55))
            .items_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                }),
            )
            .child(div().w(px(HEADER_WIDTH)))
            .child(
                div()
                    .id("timeline-empty-drop")
                    .flex_1()
                    .h_full()
                    .text_xs()
                    .text_color(rgb(0x676d78))
                    .child("Drop a clip or a Hierarchy node here to create a track")
                    .when(!read_only, |this| {
                        let node_session = session.clone();
                        let node_bindings = bindings.clone();
                        let this = this
                            .drag_over::<super::hierarchy::HierarchyDrag>(|style, _, _, _| {
                                style.bg(rgb(0x2b3b32))
                            })
                            .on_drop(move |drag: &super::hierarchy::HierarchyDrag, _, cx| {
                                node_session.update(cx, |session, cx| {
                                    session.bind_dropped_node(drag, None, &node_bindings, cx)
                                });
                            });
                        this.drag_over::<super::panels::contents::ContentsDrag>(|style, _, _, _| {
                            style.bg(rgb(0x2b3b32))
                        })
                        .on_drop(cx.listener(
                            move |this,
                                  drag: &super::panels::contents::ContentsDrag,
                                  window,
                                  cx| {
                                if drag.entry["media_type"] != project::CLIP_MEDIA_TYPE {
                                    return;
                                }
                                // The pinned target sits outside the scrolled
                                // content, but the ruler canvas origin still
                                // gives the matching content x.
                                let bounds = this.timeline.content_bounds.get();
                                let x = f32::from(window.mouse_position().x - bounds.origin.x);
                                let time =
                                    drop_time_at_x(x, duration, f64::from(available), zoom, fps);
                                let Some(clip) = drag.entry["id"].as_str() else {
                                    return;
                                };
                                // No binding: the core uses the clip's default binding (or
                                // its file name) and adds that track when it is missing.
                                let clip = clip.to_owned();
                                session.update(cx, |session, cx| {
                                    if session.animation_timeline_id.is_none() {
                                        session.drop_clip_without_timeline(
                                            &drag.entry,
                                            clip,
                                            time,
                                            cx,
                                        );
                                    } else {
                                        session.timeline_operation(
                                            json!({
                                                "kind":"place_clip",
                                                "clip":clip,
                                                "start_seconds":time,
                                            }),
                                            cx,
                                        );
                                    }
                                });
                            },
                        ))
                    }),
            )
            .into_any_element()
    }

    fn timeline_scrub_at(
        &mut self,
        position: Point<Pixels>,
        duration: f64,
        available: f32,
        zoom: f32,
        fps: u32,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.timeline.content_bounds.get();
        let x = f32::from(position.x - bounds.origin.x);
        let time = snap_seek_time(
            x_to_time(x, duration, f64::from(available), zoom),
            duration,
            fps,
        );
        self.session
            .update(cx, |session, cx| session.timeline_scrub(time, cx));
    }

    fn begin_track_rename(
        &mut self,
        binding: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(&name));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_track_rename(cx);
            }
        })
        .detach();
        input.update(cx, |input, cx| input.focus(window, cx));
        select_all_when_drawn(window);
        self.timeline.renaming = Some(TrackRename {
            binding,
            name,
            input,
        });
        cx.notify();
    }

    fn begin_duration_edit(&mut self, duration: f64, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).default_value(format!("{duration:.3}")));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_duration_edit(cx);
            }
        })
        .detach();
        input.update(cx, |input, cx| input.focus(window, cx));
        select_all_when_drawn(window);
        self.timeline.duration_edit = Some(input);
        cx.notify();
    }

    fn finish_duration_edit(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.timeline.duration_edit.take() else {
            return;
        };
        cx.notify();
        let Some(seconds) = parse_duration(input.read(cx).value().as_ref()) else {
            return;
        };
        self.session.update(cx, |session, cx| {
            session.timeline_operation(json!({"kind":"set_timing","duration_seconds":seconds}), cx);
        });
    }

    fn begin_fps_edit(&mut self, fps: u32, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(fps.max(1).to_string()));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_fps_edit(cx);
            }
        })
        .detach();
        input.update(cx, |input, cx| input.focus(window, cx));
        select_all_when_drawn(window);
        self.timeline.fps_edit = Some(input);
        cx.notify();
    }

    fn finish_fps_edit(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.timeline.fps_edit.take() else {
            return;
        };
        cx.notify();
        let Some(fps) = parse_fps(input.read(cx).value().as_ref()) else {
            return;
        };
        self.session.update(cx, |session, cx| {
            session.timeline_operation(json!({"kind":"set_timing","fps":fps}), cx);
        });
    }

    fn finish_track_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.timeline.renaming.take() else {
            return;
        };
        // An empty name shows the binding again.
        let value = rename.input.read(cx).value().trim().to_owned();
        if value == rename.name {
            cx.notify();
            return;
        }
        self.session.update(cx, |session, cx| {
            session.timeline_operation(
                json!({
                    "kind":"rename_track",
                    "binding":rename.binding,
                    "name":value,
                }),
                cx,
            );
        });
    }

    fn delete_key(&mut self, placement: uuid::Uuid, clip_time: f64, cx: &mut Context<Self>) {
        if self.session.read(cx).document().is_read_only() {
            return;
        }
        let Some(timeline) = self.session.read(cx).animation_timeline.clone() else {
            return;
        };
        let Some((binding, placement)) = timeline.tracks.iter().find_map(|track| {
            track
                .placements
                .iter()
                .find(|candidate| candidate.id == placement)
                .map(|placement| (track.binding.clone(), placement.clone()))
        }) else {
            return;
        };
        let time_seconds = key_timeline_time(&placement, clip_time);
        self.timeline.selected_key = None;
        self.session.update(cx, |session, cx| {
            session.key_operation(
                binding,
                json!({"kind":"delete","time_seconds":time_seconds}),
                cx,
            );
        });
    }

    fn remove_placement(&mut self, placement: uuid::Uuid, cx: &mut Context<Self>) {
        if self.session.read(cx).document().is_read_only() {
            return;
        }
        self.session.update(cx, |session, cx| {
            session.select_timeline_placement(None, cx);
            session
                .timeline_operation(json!({"kind":"remove_placement","placement":placement}), cx);
        });
    }

    fn remove_track(&mut self, binding: String, cx: &mut Context<Self>) {
        if self.session.read(cx).document().is_read_only() {
            return;
        }
        self.session.update(cx, |session, cx| {
            session.timeline_operation(json!({"kind":"remove_track","binding":binding}), cx);
        });
    }

    fn retarget_track_to_selected_node(&mut self, track: String, cx: &mut Context<Self>) {
        let (node, binding) = {
            let session = self.session.read(cx);
            let Some(node) = session.selected_project_node.clone() else {
                return;
            };
            let binding = super::project_actions::node_binding(&session.project_tree, &node);
            (node, binding)
        };
        let Some(binding) = binding else {
            return;
        };
        self.session.update(cx, |session, cx| {
            let drag = super::hierarchy::HierarchyDrag {
                node,
                binding: Some(binding),
                movable: false,
            };
            session.bind_dropped_node(&drag, Some(track), &[], cx);
        });
    }

    fn move_placement(
        &mut self,
        placement: uuid::Uuid,
        binding: &str,
        start_seconds: f64,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            session.timeline_operation(
                json!({
                    "kind":"move_placement",
                    "placement":placement,
                    "binding":binding,
                    "start_seconds":start_seconds,
                }),
                cx,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{key_hit, key_marker_x, key_timeline_time, key_times, parse_duration};

    fn channel(property: project::AnimationProperty, times: &[f64]) -> project::AnimationChannel {
        project::AnimationChannel {
            expression: None,
            target_path: Vec::new(),
            property,
            interpolation: project::AnimationInterpolation::Linear,
            keys: times
                .iter()
                .map(|time| project::AnimationKey {
                    time_seconds: *time,
                    value: vec![0.0],
                    in_tangent: None,
                    out_tangent: None,
                })
                .collect(),
        }
    }

    #[test]
    fn key_times_are_unique_sorted_and_ignore_other_targets() {
        let mut clip = project::AnimationClip {
            default_binding: None,
            format: 1,
            duration_seconds: 2.0,
            channels: vec![
                channel(project::AnimationProperty::Translation, &[0.5, 0.0]),
                channel(project::AnimationProperty::Rotation, &[0.5, 1.0]),
            ],
        };
        clip.channels.push(project::AnimationChannel {
            target_path: vec!["Child".into()],
            property: project::AnimationProperty::Fov,
            expression: None,
            interpolation: project::AnimationInterpolation::Linear,
            keys: vec![project::AnimationKey {
                time_seconds: 0.25,
                value: vec![45.0],
                in_tangent: None,
                out_tangent: None,
            }],
        });
        assert_eq!(key_times(&clip), vec![0.0, 0.5, 1.0]);
    }

    #[test]
    fn key_marker_positions_and_hit_testing_use_timeline_time() {
        let placement = project::AnimationPlacement {
            id: uuid::Uuid::new_v4(),
            clip: project::AssetId::new(),
            start_seconds: 0.5,
            source_start_seconds: 0.25,
            duration_seconds: 1.0,
            hold: false,
        };
        let x = key_marker_x(&placement, 1.0, 2.0, 200.0, 1.0);
        assert_eq!(key_timeline_time(&placement, 1.0), 1.25);
        assert!((x - 125.0).abs() < 1e-4, "{x}");
        assert!(key_hit(125.0, x));
        assert!(key_hit(132.0, x));
        assert!(!key_hit(133.0, x));
    }

    #[test]
    fn duration_field_accepts_positive_seconds_only() {
        assert_eq!(parse_duration(" 2.5 s"), Some(2.5));
        assert_eq!(parse_duration("3"), Some(3.0));
        assert_eq!(parse_duration("0"), None);
        assert_eq!(parse_duration("-1"), None);
        assert_eq!(parse_duration("abc"), None);
    }

    #[test]
    fn a_dropped_clip_creates_its_timeline_beside_it_with_a_unique_name() {
        use super::timeline_drop_location;
        assert_eq!(
            timeline_drop_location("Animations/Walk.animclip", &[]),
            "Animations/Timeline.timeline"
        );
        assert_eq!(
            timeline_drop_location(
                "Animations/Walk.animclip",
                &["Timeline.timeline".to_owned()]
            ),
            "Animations/Timeline (1).timeline"
        );
        assert_eq!(
            timeline_drop_location("Walk.animclip", &[]),
            "Timeline.timeline"
        );
    }

    #[test]
    fn dropping_a_node_binds_the_track_and_adds_an_animator_only_when_missing() {
        use super::node_binding_edits;
        let with = ("Ball".to_owned(), true);
        assert_eq!(
            node_binding_edits("t", "n", Some(&with), Some("Track".into()), &[]),
            [
                serde_json::json!({"kind":"edit_animation_timeline","timeline":"t",
                "operation":{"kind":"set_track_binding","binding":"Track","to":"Ball"}})
            ]
        );
        assert!(node_binding_edits("t", "n", Some(&with), Some("Ball".into()), &[]).is_empty());
        let without = ("Cube".to_owned(), false);
        assert_eq!(
            node_binding_edits("t", "n", Some(&without), None, &[]),
            [
                serde_json::json!({"kind":"set_animator","node_id":"n","binding":"Cube"}),
                serde_json::json!({"kind":"edit_animation_timeline","timeline":"t",
                    "operation":{"kind":"add_track","binding":"Cube"}}),
            ]
        );
        assert!(node_binding_edits("t", "n", Some(&with), None, &["Ball".to_owned()]).is_empty());
    }
}
