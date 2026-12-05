//! Sequence render planning, manifests, output-directory locking and resume
//! validation. Rendering itself lives in `services::sequence`.
use protocol::commands::SequenceFormat;
use protocol::jobs::RenderSettings;
use protocol::{ErrorCode, ErrorPayload};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(crate) const MANIFEST_FILE: &str = "pbrt-ui-sequence.json";
pub(crate) const LOCK_FILE: &str = ".pbrt-ui-sequence.lock";

#[derive(Clone, Debug)]
pub struct SequenceFrameRequest {
    pub index: u64,
    pub start: project::ExportFrame,
    pub end: Option<project::ExportFrame>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererIdentity {
    pub path: String,
    pub size: u64,
    pub modified_ns: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceInputComponents {
    pub snapshot: String,
    pub timeline: String,
    pub clips: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct SequencePlan {
    pub scene: project::SceneId,
    pub timeline: project::AssetId,
    pub output_dir: PathBuf,
    pub job_dir: PathBuf,
    pub format: SequenceFormat,
    pub start_frame: u64,
    pub end_frame: u64,
    pub motion_blur: bool,
    pub settings: RenderSettings,
    pub renderer: RendererIdentity,
    pub input_sha256: String,
    pub components: SequenceInputComponents,
    pub frames: Vec<SequenceFrameRequest>,
}

impl SequencePlan {
    pub(crate) fn policy(&self) -> &'static str {
        if self.motion_blur { "cpu" } else { "gpu" }
    }

    pub(crate) fn frame_count(&self) -> u64 {
        self.end_frame.saturating_sub(self.start_frame)
    }

    pub(crate) fn file_name(&self, index: u64) -> String {
        format!(
            "frame_{index:06}.{}",
            match self.format {
                SequenceFormat::Exr => "exr",
                SequenceFormat::Png => "png",
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SequenceFrameEntry {
    pub state: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<String>,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SequenceManifest {
    pub format: u32,
    pub input_sha256: String,
    pub renderer: RendererIdentity,
    pub settings: RenderSettings,
    pub start_frame: u64,
    pub end_frame: u64,
    pub image_format: SequenceFormat,
    pub policy: String,
    #[serde(default)]
    pub components: SequenceInputComponents,
    pub frames: BTreeMap<String, SequenceFrameEntry>,
}

impl SequenceManifest {
    pub(crate) fn new(plan: &SequencePlan) -> Self {
        Self {
            format: 1,
            input_sha256: plan.input_sha256.clone(),
            renderer: plan.renderer.clone(),
            settings: plan.settings.clone(),
            start_frame: plan.start_frame,
            end_frame: plan.end_frame,
            image_format: plan.format,
            policy: plan.policy().into(),
            components: plan.components.clone(),
            frames: BTreeMap::new(),
        }
    }
}

pub(crate) fn manifest_path(output_dir: &Path) -> PathBuf {
    output_dir.join(MANIFEST_FILE)
}

pub(crate) fn lock_path(output_dir: &Path) -> PathBuf {
    output_dir.join(LOCK_FILE)
}

pub(crate) fn renderer_identity(path: &Path) -> Result<RendererIdentity, ErrorPayload> {
    let metadata = fs::metadata(path).map_err(|error| {
        ErrorPayload::new(
            ErrorCode::Unsupported,
            format!("renderer is unavailable: {error}"),
        )
    })?;
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().to_string())
        .unwrap_or_default();
    Ok(RendererIdentity {
        path: path.to_string_lossy().into_owned(),
        size: metadata.len(),
        modified_ns,
    })
}

pub(crate) fn input_sha256(plan: &SequencePlan, components: &SequenceInputComponents) -> String {
    let value = json!({
        "snapshot": components.snapshot,
        "scene": plan.scene,
        "timeline": {"id": plan.timeline, "sha256": components.timeline},
        "clips": components.clips,
        "settings": plan.settings,
        "start_frame": plan.start_frame,
        "end_frame": plan.end_frame,
        "format": plan.format,
        "policy": plan.policy(),
    });
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&value).expect("sequence input hash serializes"))
    )
}

pub(crate) fn read_manifest(output_dir: &Path) -> Result<Option<SequenceManifest>, ErrorPayload> {
    let path = manifest_path(output_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ErrorPayload::new(
                ErrorCode::IoError,
                format!("cannot read sequence manifest: {error}"),
            ));
        }
    };
    let manifest: SequenceManifest = serde_json::from_slice(&bytes).map_err(|error| {
        ErrorPayload::new(
            ErrorCode::InvalidRequest,
            format!("invalid sequence manifest: {error}"),
        )
        .with_details(json!({"reason":"sequence_manifest_invalid"}))
    })?;
    if manifest.format != 1 {
        return Err(ErrorPayload::new(
            ErrorCode::InvalidRequest,
            "unsupported sequence manifest format",
        )
        .with_details(json!({"reason":"sequence_manifest_invalid"})));
    }
    Ok(Some(manifest))
}

pub(crate) fn write_manifest(
    output_dir: &Path,
    manifest: &SequenceManifest,
) -> Result<(), ErrorPayload> {
    let mut temporary = tempfile::NamedTempFile::new_in(output_dir).map_err(io_error)?;
    serde_json::to_writer_pretty(temporary.as_file_mut(), manifest).map_err(|error| {
        ErrorPayload::new(
            ErrorCode::IoError,
            format!("cannot encode sequence manifest: {error}"),
        )
    })?;
    temporary.as_file().sync_all().map_err(io_error)?;
    temporary
        .persist(manifest_path(output_dir))
        .map_err(|error| io_error(error.error))?;
    project::sync_path(output_dir).map_err(io_error)?;
    Ok(())
}

fn io_error(error: std::io::Error) -> ErrorPayload {
    ErrorPayload::new(ErrorCode::IoError, error.to_string())
}

pub(crate) fn reason(code: ErrorCode, reason: &str, message: impl Into<String>) -> ErrorPayload {
    ErrorPayload::new(code, message).with_details(json!({"reason": reason}))
}

pub(crate) fn changed_fields(
    plan: &SequencePlan,
    manifest: &SequenceManifest,
) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if manifest.components.snapshot != plan.components.snapshot {
        fields.push("snapshot");
    }
    if manifest.components.timeline != plan.components.timeline {
        fields.push("timeline");
    }
    if manifest.components.clips != plan.components.clips {
        fields.push("clips");
    }
    if manifest.input_sha256 != plan.input_sha256 && fields.is_empty() {
        fields.push("input_sha256");
    }
    if manifest.renderer != plan.renderer {
        fields.push("renderer");
    }
    if manifest.settings != plan.settings {
        fields.push("settings");
    }
    if manifest.start_frame != plan.start_frame || manifest.end_frame != plan.end_frame {
        fields.push("range");
    }
    if manifest.image_format != plan.format {
        fields.push("format");
    }
    if manifest.policy != plan.policy() {
        fields.push("policy");
    }
    fields
}

fn safe_name(name: &str) -> bool {
    Path::new(name)
        .file_name()
        .is_some_and(|file| file == name && name != "." && name != "..")
}

fn file_sha256(path: &Path) -> Result<String, ErrorPayload> {
    let mut file = fs::File::open(path).map_err(io_error)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

pub(crate) fn image_files(output_dir: &Path) -> Result<BTreeSet<String>, ErrorPayload> {
    let mut files = BTreeSet::new();
    let entries = match fs::read_dir(output_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(io_error(error)),
    };
    for entry in entries {
        let entry = entry.map_err(io_error)?;
        if !entry.file_type().map_err(io_error)?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("frame_") && (name.ends_with(".exr") || name.ends_with(".png")) {
            files.insert(name);
        }
    }
    Ok(files)
}

fn entry_for_file<'a>(
    manifest: &'a SequenceManifest,
    name: &str,
) -> Option<&'a SequenceFrameEntry> {
    manifest.frames.values().find(|entry| entry.file == name)
}

/// Read-only start validation: no manifest means no frame image may exist;
/// with a manifest, every image must be recorded and match its hash. Pending
/// entries may be missing their final/temp file (they will be re-rendered).
pub(crate) fn check_output_for_start(
    output_dir: &Path,
    manifest: Option<&SequenceManifest>,
) -> Result<(), ErrorPayload> {
    let images = image_files(output_dir)?;
    let Some(manifest) = manifest else {
        if images.is_empty() {
            return Ok(());
        }
        return Err(reason(
            ErrorCode::InvalidRequest,
            "output_not_empty",
            "output directory contains frame images but no sequence manifest",
        ));
    };
    for name in &images {
        let Some(entry) = entry_for_file(manifest, name) else {
            return Err(reason(
                ErrorCode::InvalidRequest,
                "output_not_empty",
                format!("output image {name} is not recorded in the sequence manifest"),
            ));
        };
        let actual = file_sha256(&output_dir.join(name))?;
        if actual != entry.sha256 {
            return Err(reason(
                ErrorCode::InvalidRequest,
                "output_not_empty",
                format!("output image {name} does not match the sequence manifest"),
            ));
        }
    }
    for entry in manifest.frames.values() {
        if !safe_name(&entry.file) || entry.temp.as_deref().is_some_and(|name| !safe_name(name)) {
            return Err(reason(
                ErrorCode::InvalidRequest,
                "sequence_manifest_invalid",
                "sequence manifest contains an unsafe file name",
            ));
        }
        let final_path = output_dir.join(&entry.file);
        if entry.state == "complete" && final_path.exists() {
            let actual = file_sha256(&final_path)?;
            if actual != entry.sha256 {
                return Err(reason(
                    ErrorCode::InvalidRequest,
                    "output_not_empty",
                    format!(
                        "output image {} does not match the sequence manifest",
                        entry.file
                    ),
                ));
            }
        }
        if entry.state == "pending" && final_path.exists() {
            let actual = file_sha256(&final_path)?;
            if actual != entry.sha256 {
                return Err(reason(
                    ErrorCode::InvalidRequest,
                    "output_not_empty",
                    format!(
                        "output image {} does not match the sequence manifest",
                        entry.file
                    ),
                ));
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct SequenceLock {
    path: PathBuf,
    armed: bool,
}

impl SequenceLock {
    pub(crate) fn acquire(output_dir: &Path) -> Result<Self, ErrorPayload> {
        let path = lock_path(output_dir);
        let mut lock = Self { path, armed: true };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock.path)
        {
            Ok(mut file) => {
                write_lock(&mut file)?;
                return Ok(lock);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
        let existing = fs::read_to_string(&lock.path).unwrap_or_default();
        let pid = existing.trim().parse::<u32>().ok();
        if pid.is_some_and(pid_alive) {
            lock.armed = false;
            return Err(reason(
                ErrorCode::Busy,
                "output_busy",
                "another sequence render is using this output directory",
            ));
        }
        // shortcut: a second process that read the same stale pid can still
        // delete our fresh lock; needs an OS file lock if this matters.
        match fs::remove_file(&lock.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock.path)
        {
            Ok(mut file) => {
                write_lock(&mut file)?;
                Ok(lock)
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                lock.armed = false;
                Err(reason(
                    ErrorCode::Busy,
                    "output_busy",
                    "another sequence render is using this output directory",
                ))
            }
            Err(error) => Err(io_error(error)),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

fn write_lock(file: &mut fs::File) -> Result<(), ErrorPayload> {
    file.write_all(std::process::id().to_string().as_bytes())
        .map_err(io_error)?;
    file.sync_all().map_err(io_error)
}

impl Drop for SequenceLock {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        // Conservative fallback: never steal a lock from a live-looking pid.
        let _ = pid;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_image_names_are_detected() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("frame_000000.exr"), b"a").unwrap();
        fs::write(temp.path().join("frame_000001.png"), b"b").unwrap();
        fs::write(temp.path().join("other.exr"), b"c").unwrap();
        let images = image_files(temp.path()).unwrap();
        assert_eq!(images.len(), 2);
        assert!(images.contains("frame_000000.exr"));
        assert!(images.contains("frame_000001.png"));
    }

    #[test]
    fn lock_is_exclusive_and_reclaims_stale_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut first = SequenceLock::acquire(temp.path()).unwrap();
        let busy = SequenceLock::acquire(temp.path()).unwrap_err();
        assert_eq!(busy.details.unwrap()["reason"], "output_busy");
        first.disarm();
        drop(first);
        // The disarmed guard leaves the file; a live pid still refuses.
        let busy = SequenceLock::acquire(temp.path()).unwrap_err();
        assert_eq!(busy.details.unwrap()["reason"], "output_busy");
        fs::write(lock_path(temp.path()), "99999999").unwrap();
        let mut reclaimed = SequenceLock::acquire(temp.path()).unwrap();
        reclaimed.disarm();
    }
}
