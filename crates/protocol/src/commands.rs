//! Typed parameters and results for implemented methods. Every method rejects
//! unknown parameters; each method has an explicit DTO.

use crate::{ErrorPayload, JobId, Revision, SceneId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

/// A purpose-made dock arrangement: the same panels in the same places,
/// sized for the job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutPreset {
    #[default]
    Default,
    /// A tall Timeline.
    Animation,
    /// A wide Render panel.
    Render,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResetLayoutParams {
    #[serde(default)]
    pub preset: LayoutPreset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelloParams {
    pub client_name: String,
    pub supported_protocols: Vec<String>,
}

/// `app.quit`: end the host (the desktop app or `pbrt-ui-host`) after the
/// same unsaved-changes guard as `project.close`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuitParams {
    #[serde(default)]
    pub discard_unsaved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobParams {
    pub job_id: JobId,
}

fn default_limit() -> usize {
    100
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJobsParams {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadEventsParams {
    pub after: Revision,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub wait_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub command_queue: usize,
    pub request_records: usize,
    pub retained_events: usize,
    pub max_line_bytes: usize,
    pub max_page_size: usize,
    pub max_event_wait_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            command_queue: 256,
            request_records: 100_000,
            retained_events: 10_000,
            max_line_bytes: crate::MAX_LINE_BYTES,
            max_page_size: 1000,
            max_event_wait_ms: 30_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub project_management: bool,
    pub project_editing: bool,
    pub project_export: bool,
    pub scene_capture: bool,
    pub render: bool,
    pub ipr: bool,
    pub workspace_layout: bool,
    pub project: ProjectCapabilities,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCapabilities {
    pub viewer_mode: bool,
    pub multi_scene: bool,
    pub folder_format: bool,
    pub scene_graph: bool,
    pub presets: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    #[serde(default)]
    pub project: Option<crate::project::ProjectRef>,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    pub job_id: JobId,
    pub kind: String,
    pub state: JobState,
    pub phase: String,
    pub root_path: String,
    pub scene_id: Option<SceneId>,
    pub error: Option<ErrorPayload>,
    #[serde(default)]
    pub artifacts: Vec<crate::ArtifactId>,
    /// Completed units for jobs that report progress (render_sequence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u64>,
    /// Total units for jobs that report progress (render_sequence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Absolute path of the frame image a sequence job most recently
    /// finished; clients read it directly, with no image transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_frame_file: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppState {
    pub project: crate::project::ProjectState,
    pub session_id: SessionId,
    pub settings_revision: Revision,
    pub event_sequence: Revision,
    pub layout_revision: Revision,
    /// The preset the last layout reset applied.
    #[serde(default)]
    pub layout_preset: LayoutPreset,
    pub ipr: crate::jobs::IprStatus,
    /// Current session pose generation, sampled with the project context.
    #[serde(default)]
    pub animation_pose_generation: u64,
    #[serde(default)]
    pub animation_timeline_selected: bool,
    /// `app.quit` was accepted; the host is shutting down.
    #[serde(default)]
    pub quit_requested: bool,
}

/// Session-only animation state. No project revision or edit-history state is changed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationState {
    pub project: crate::project::ProjectRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<crate::SceneId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<uuid::Uuid>,
    pub time_seconds: f64,
    pub frame: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    pub pose_generation: u64,
    pub playing: bool,
    /// Whether playback wraps to frame 0 at the end.
    #[serde(default)]
    pub looping: bool,
    pub diagnostics: Vec<AnimationDiagnostic>,
    /// Resolution of every track binding in the selected timeline.
    #[serde(default)]
    pub bindings: Vec<AnimationBinding>,
    /// Why a playback request was a no-op (`stale_frame` / `not_playing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<AnimationStateDetails>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationBinding {
    pub binding: String,
    pub nodes: Vec<AnimationBindingNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationBindingNode {
    pub id: String,
    pub kind: String,
    /// Whether the node carries this binding itself, rather than inheriting
    /// it from an object definition.
    #[serde(default)]
    pub own_animator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationStateDetails {
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationDiagnostic {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    /// The timeline track's display name, when the problem belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    /// The clip's display name, when the problem belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationSelectTimelineParams {
    pub project: crate::project::ProjectRef,
    pub timeline: Option<uuid::Uuid>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationCameraParams {
    pub project: crate::project::ProjectRef,
    pub node: uuid::Uuid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationCamera {
    pub camera_to_world: [f64; 16],
    pub fov_degrees: f64,
    /// The image is mirrored (negative determinant); pass it on as the view's `mirror`.
    pub mirror: bool,
    pub time_seconds: f64,
    pub pose_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationNodeWorld {
    /// Row-major world matrix at the session playhead.
    pub world: [f64; 16],
    /// A track moves this node's own transform (not only an ancestor's).
    pub animated: bool,
    pub time_seconds: f64,
    pub pose_generation: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationSeekParams {
    pub project: crate::project::ProjectRef,
    pub time_seconds: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationStateParams {
    pub project: crate::project::ProjectRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationPlayParams {
    pub project: crate::project::ProjectRef,
    /// Start (or continue) playback with wrap-around at the timeline end.
    #[serde(default)]
    pub r#loop: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationPauseParams {
    pub project: crate::project::ProjectRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationAdvanceParams {
    pub project: crate::project::ProjectRef,
    pub from_frame: u64,
    /// Jump straight to this frame instead of advancing one frame. The
    /// target is clamped to the last frame, or wrapped when looping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_frame: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequenceFormat {
    Exr,
    Png,
}

/// Alternate names kept for callers that include the operation in the type.
pub type RenderSequenceFormat = SequenceFormat;
pub type AnimationRenderSequenceFormat = SequenceFormat;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationRenderSequenceParams {
    pub project: crate::project::ProjectRef,
    #[serde(default)]
    pub scene: Option<crate::SceneId>,
    pub timeline: uuid::Uuid,
    pub output_dir: String,
    pub format: SequenceFormat,
    /// Per-sequence sample override; None uses the current render settings
    /// (the scene Sampler when those are unset).
    #[serde(default)]
    pub samples_per_pixel: Option<u32>,
    #[serde(default)]
    pub start_frame: Option<u64>,
    /// Exclusive end frame; defaults to the timeline's last frame + 1.
    #[serde(default)]
    pub end_frame: Option<u64>,
    pub expected_settings_revision: Revision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationRenderSequence {
    pub job_id: JobId,
    pub frames: u64,
    pub motion_blur: bool,
}

#[cfg(test)]
mod tests {
    use super::AnimationPlayParams;
    use serde_json::json;

    #[test]
    fn animation_play_loop_is_optional_and_defaults_to_false() {
        let project = json!({"project_id": uuid::Uuid::nil(), "revision": "1", "activation": "1"});
        let plain: AnimationPlayParams =
            serde_json::from_value(json!({"project": project.clone()})).unwrap();
        assert!(!plain.r#loop);
        let looping: AnimationPlayParams =
            serde_json::from_value(json!({"project": project, "loop": true})).unwrap();
        assert!(looping.r#loop);
    }
}
