//! File/process executor for capture and render jobs. No GPU types enter core.
use crate::state::LoadTask;
use protocol::{ErrorCode, ErrorPayload, jobs::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
#[derive(Clone)]
pub struct ServiceConfig {
    pub gui: bool,
    pub capture: Option<PathBuf>,
    pub renderer: Option<PathBuf>,
    pub directory: Arc<project::Stage>,
    /// Shared content-keyed tessellation cache so repeated project captures
    /// (and capture/pick pairs of one snapshot) skip re-tessellation, exactly
    /// like the desktop preview refresh. Interior-mutable and process-local.
    pub geometry_cache: Arc<std::sync::Mutex<scene_parse::GeometryCache>>,
    /// Resident capture adapter. `None` until the first capture spawns it
    /// (or after a break, when jobs fall back to one-shot adapter runs).
    pub capture_daemon: Arc<std::sync::Mutex<Option<capture_daemon::CaptureDaemon>>>,
    /// One `Library/Jobs` folder per project, shared by every clone so job
    /// artifacts outlive the project; removed when the last clone drops.
    pub project_directories:
        Arc<std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<project::Stage>>>>,
}
impl ServiceConfig {
    pub(crate) fn for_project(&self, project: Option<&Path>) -> Result<Self, ErrorPayload> {
        let directory = match project {
            Some(folder) => self.project_job_directory(folder).map_err(fail)?,
            None => self.directory.clone(),
        };
        let mut config = self.clone();
        config.directory = directory;
        Ok(config)
    }

    fn project_job_directory(&self, folder: &Path) -> std::io::Result<Arc<project::Stage>> {
        let mut directories = self
            .project_directories
            .lock()
            .expect("job directory map poisoned");
        if let Some(directory) = directories.get(folder) {
            return Ok(directory.clone());
        }
        let directory = Arc::new(project::jobs_tempdir_in(&folder.join("Library/Jobs"))?);
        directories.insert(folder.to_path_buf(), directory.clone());
        Ok(directory)
    }

    pub fn discover(renderer: Option<PathBuf>) -> Result<Self, ErrorPayload> {
        let renderer = renderer.or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|path| path.with_file_name(format!("pbrt-r4{}", std::env::consts::EXE_SUFFIX)))
                .filter(|path| path.is_file())
        });
        let capture = std::env::current_exe()
            .ok()
            .map(|path| {
                path.with_file_name(format!("pbrt-ui-capture{}", std::env::consts::EXE_SUFFIX))
            })
            .filter(|path| path.is_file());
        if renderer
            .as_ref()
            .is_some_and(|p| !p.is_absolute() || !p.is_file())
        {
            return Err(fail("renderer must be an absolute executable path"));
        }
        Ok(Self {
            gui: false,
            capture,
            renderer,
            directory: Arc::new(
                project::jobs_tempdir_in(&project::cache_directory().map_err(fail)?)
                    .map_err(fail)?,
            ),
            geometry_cache: Arc::new(std::sync::Mutex::new(scene_parse::GeometryCache::new(
                1024 * 1024 * 1024,
            ))),
            capture_daemon: Arc::new(std::sync::Mutex::new(None)),
            project_directories: Default::default(),
        })
    }
}

/// How a capture draws, besides its view.
#[derive(Clone, Copy)]
pub struct CaptureOptions {
    /// Over the view's own mode.
    pub mode: Option<protocol::view::DisplayMode>,
    pub debug_albedo: bool,
    pub debug_ao: bool,
    /// Draw at this many times the size per axis and average down.
    pub supersample: u32,
    /// Paths per pixel in `path_trace` mode.
    pub samples: Option<u32>,
    /// Remove the noise in `path_trace` mode; None does.
    pub denoise: Option<bool>,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            mode: None,
            debug_albedo: false,
            debug_ao: false,
            supersample: 1,
            samples: None,
            denoise: None,
        }
    }
}

impl CaptureOptions {
    /// How the renderer the settings choose draws; None for pbrt-r4.
    pub fn for_render(settings: &RenderSettings) -> Result<Option<Self>, ErrorPayload> {
        let Some(mode) = settings.renderer.preview_mode() else {
            return Ok(None);
        };
        let mut options = Self {
            mode: Some(mode),
            ..Default::default()
        };
        if options.path_trace() {
            let most = protocol::jobs::MAX_CAPTURE_SAMPLES;
            if settings.samples_per_pixel.is_some_and(|n| n > most) {
                return Err(ErrorPayload::new(
                    ErrorCode::InvalidRequest,
                    format!("Path Trace takes at most {most} samples per pixel"),
                ));
            }
            options.samples = settings.samples_per_pixel;
        } else {
            options.supersample = settings.lit_supersample.unwrap_or(1);
        }
        Ok(Some(options))
    }

    /// Paths per pixel to draw; None in the modes that take none.
    pub fn resolved_samples(&self) -> Option<u32> {
        self.path_trace().then(|| {
            self.samples
                .unwrap_or(protocol::jobs::DEFAULT_CAPTURE_SAMPLES)
        })
    }

    /// Whether to remove the noise; None in the modes without any.
    pub fn resolved_denoise(&self) -> Option<bool> {
        self.path_trace().then(|| self.denoise.unwrap_or(true))
    }

    pub fn path_trace(&self) -> bool {
        self.mode == Some(protocol::view::DisplayMode::PathTrace)
    }
}

#[derive(Clone)]
pub enum Work {
    ProjectRender {
        root: String,
        project: protocol::project::ProjectRef,
        settings: RenderSettings,
        view: Option<protocol::view::ViewState>,
        ipr: bool,
    },
    ProjectSequence {
        plan: crate::sequence::SequencePlan,
        sequence: Box<pbrt_io::SequenceExport<'static>>,
    },
    /// A sequence with a preview renderer: frames drawn through the capture
    /// adapter instead of exported and rendered by r4.
    ProjectCaptureSequence {
        plan: crate::sequence::SequencePlan,
        source: Box<CaptureSequence>,
    },
    ProjectCapture {
        destination: Option<String>,
        project: protocol::project::ProjectRef,
        view: Option<protocol::view::ViewState>,
        /// View revision pinned with the request, reported in the frame key.
        view_revision: protocol::Revision,
        pick: Option<[f64; 2]>,
        options: CaptureOptions,
        /// Capture's camera selection; pick always passes `None`.
        camera: Option<protocol::project::RenderCamera>,
        /// A Render Scene / Render View with a preview renderer.
        final_render: bool,
        /// Prepared at job acceptance; later seeks cannot change this job.
        /// Prepared pose and accepted timeline time; `view.time` stays zero.
        animation: Option<(Box<project::PreparedAnimation>, f64)>,
        /// Prepared package and the skinning inputs used to deform it.
        capture: crate::preview_update::PreparedCapture,
        /// Active scene of the pinned snapshot, for definition/skin fallback.
        scene: Option<project::SceneDocument>,
    },
    Export {
        artifact: Artifact,
        path: String,
        overwrite: bool,
    },
}
/// What each frame of a preview renderer's sequence is drawn from.
#[derive(Clone)]
pub struct CaptureSequence {
    pub capture: crate::preview_update::PreparedCapture,
    /// Active scene of the pinned snapshot, for definition/skin fallback.
    pub scene: Option<project::SceneDocument>,
    pub project: protocol::project::ProjectRef,
    pub view_revision: protocol::Revision,
    pub options: CaptureOptions,
}
pub struct ServiceTask {
    pub task: LoadTask,
    pub work: Work,
    pub config: ServiceConfig,
}

fn fail(error: impl ToString) -> ErrorPayload {
    ErrorPayload::new(ErrorCode::IoError, error.to_string())
}
pub struct WorkResult {
    pub result: Result<Value, ErrorPayload>,
    pub artifacts: Vec<Artifact>,
}
/// Mid-job progress for jobs with a known unit count (sequence frames).
#[derive(Clone, Debug)]
pub struct StatusUpdate {
    pub job_id: protocol::JobId,
    pub done: u64,
    pub total: u64,
    pub phase: String,
    /// Absolute path of the frame image most recently finished, when the
    /// job publishes files the desktop can read directly.
    pub last_frame_file: Option<String>,
}
/// A temp directory only this user can enter: render jobs and previews hold
/// the scene and hard links to project assets. Windows' `%TEMP%` is already
/// per-user.
pub(crate) fn private_tempdir_in(parent: &Path) -> std::io::Result<tempfile::TempDir> {
    // Only Unix narrows the permissions, so only Unix needs `mut`.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

/// `create_dir_all` whose new directories only this user can enter.
pub(crate) fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(test)]
mod directory_tests {
    use super::*;

    #[test]
    fn project_jobs_are_created_under_library_jobs_and_cache_is_retained_without_project() {
        let cache = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let config = ServiceConfig {
            gui: false,
            capture: None,
            renderer: None,
            directory: Arc::new(project::jobs_tempdir_in(cache.path()).unwrap()),
            geometry_cache: Default::default(),
            capture_daemon: Default::default(),
            project_directories: Default::default(),
        };
        let fallback = config.for_project(None).unwrap();
        assert_eq!(fallback.directory.path(), config.directory.path());
        let project_config = config.for_project(Some(project.path())).unwrap();
        assert!(
            project_config
                .directory
                .path()
                .starts_with(project.path().join("Library/Jobs"))
        );
        let job_folder = project_config.directory.path().join("job");
        fs::create_dir_all(&job_folder).unwrap();
        assert!(job_folder.exists());
        drop(project_config);
        let again = config.for_project(Some(project.path())).unwrap();
        assert!(job_folder.exists(), "artifacts outlive the job's config");
        drop((again, fallback, config));
        assert!(!job_folder.exists(), "the last config removes the folder");
    }
}

mod artifact_io;
mod capture;
pub(crate) use capture::fits_render_limits;
pub mod capture_daemon;
mod child_group;
mod process;
mod render;
mod sequence;
mod view_scene;
use artifact_io::artifact;
use process::run_process;
use view_scene::write_view_scene;
pub fn execute(
    work: ServiceTask,
    progress: std::sync::mpsc::Sender<(protocol::JobId, Artifact)>,
    status: std::sync::mpsc::Sender<StatusUpdate>,
) -> WorkResult {
    let directory = work
        .config
        .directory
        .path()
        .join(work.task.job_id.to_string());
    let mut artifacts = Vec::new();
    let result = (|| {
        fs::create_dir_all(&directory).map_err(fail)?;
        if work.task.is_cancelled() {
            return Err(ErrorPayload::new(ErrorCode::Busy, "job cancelled"));
        }
        match &work.work {
            Work::ProjectCapture { .. } => {
                capture::execute(&work, &directory, &mut artifacts, progress, status)
            }
            Work::ProjectRender { .. } => {
                render::execute(&work, &directory, &mut artifacts, progress)
            }
            Work::ProjectSequence { plan, sequence } => {
                sequence::execute(&work, plan, sequence.as_ref(), &mut artifacts, status)
            }
            Work::ProjectCaptureSequence { plan, source } => {
                sequence::execute_captured(&work, plan, source, &mut artifacts, status)
            }
            Work::Export { .. } => artifact_io::export(&work),
        }
    })();
    if matches!(&work.work, Work::ProjectRender { ipr: true, .. }) {
        let _ = fs::remove_dir_all(&directory);
    }
    if let Work::ProjectRender { project, .. } | Work::ProjectCapture { project, .. } = &work.work {
        for artifact in &mut artifacts {
            artifact.metadata["project"] = json!(project);
        }
    }
    if let Work::ProjectSequence { plan, .. } | Work::ProjectCaptureSequence { plan, .. } =
        &work.work
    {
        for artifact in &mut artifacts {
            artifact.metadata["project"] = json!(plan.scene);
        }
    }
    WorkResult { result, artifacts }
}
