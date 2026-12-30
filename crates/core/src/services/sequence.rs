//! Sequential render job: one frame at a time, verified and atomically
//! published, with manifest-based resume.
use super::*;
use crate::sequence::{self, SequenceFrameEntry, SequenceManifest, SequencePlan};

pub(super) fn execute(
    work: &ServiceTask,
    plan: &SequencePlan,
    sequence: &pbrt_io::SequenceExport<'static>,
    artifacts: &mut Vec<Artifact>,
    status: std::sync::mpsc::Sender<StatusUpdate>,
) -> Result<Value, ErrorPayload> {
    execute_frames(work, plan, artifacts, status, |index, temps, artifacts| {
        let frame = plan.frame(index);
        let scene = match sequence.write_frame(
            index,
            &pbrt_io::FramePoses {
                start: frame.start,
                end: frame.end,
                world_from_node: frame.world_from_node,
                morph_weights: frame.morph_weights,
                expression_weights: frame.expression_weights,
            },
        ) {
            Ok(path) => path,
            Err(error) => {
                return Err(ErrorPayload::new(
                    ErrorCode::IoError,
                    format!("failed to write frame {index}: {error}"),
                ));
            }
        };
        let render_log = plan.job_dir.join(format!("frame_{index:06}.render.log"));
        let temp_exr = plan
            .output_dir
            .join(format!(".frame_{index:06}-{}.exr", Uuid::new_v4()));
        temps.0.push(temp_exr.clone());
        let renderer = work
            .config
            .renderer
            .as_ref()
            .ok_or_else(|| ErrorPayload::new(ErrorCode::Unsupported, "renderer unavailable"))?;
        let mut command = Command::new(renderer);
        command.arg("--outfile").arg(&temp_exr);
        for argument in render::render_arguments(&plan.settings, false) {
            command.arg(argument);
        }
        command.arg(&scene);
        if let Err(error) = run_process(command, &work.task, &render_log) {
            push_log(artifacts, &render_log, index);
            return Err(error);
        }
        if let Err(error) = verify_exr(&temp_exr) {
            push_log(artifacts, &render_log, index);
            return Err(error);
        }
        if let Err(error) = sync_file(&temp_exr) {
            push_log(artifacts, &render_log, index);
            return Err(error);
        }
        match plan.format {
            protocol::commands::SequenceFormat::Exr => Ok((temp_exr, vec![render_log])),
            protocol::commands::SequenceFormat::Png => {
                let temp_png = plan
                    .output_dir
                    .join(format!(".frame_{index:06}-{}.png", Uuid::new_v4()));
                temps.0.push(temp_png.clone());
                let convert_log = plan.job_dir.join(format!("frame_{index:06}.convert.log"));
                let converter = work.config.capture.as_ref().ok_or_else(|| {
                    ErrorPayload::new(ErrorCode::Unsupported, "PNG converter unavailable")
                        .with_details(json!({"reason":"png_unavailable"}))
                })?;
                let mut command = Command::new(converter);
                command.arg("--convert").arg(&temp_exr).arg(&temp_png);
                let checked = run_process(command, &work.task, &convert_log)
                    .and_then(|_| verify_png(&temp_png))
                    .and_then(|_| sync_file(&temp_png));
                if let Err(error) = checked {
                    push_log(artifacts, &convert_log, index);
                    push_log(artifacts, &render_log, index);
                    return Err(error);
                }
                Ok((temp_png, vec![render_log]))
            }
        }
    })
}

/// A preview renderer's sequence: each frame is the prepared preview posed at the frame's
/// time and drawn through the capture adapter as a PNG.
pub(super) fn execute_captured(
    work: &ServiceTask,
    plan: &SequencePlan,
    source: &CaptureSequence,
    artifacts: &mut Vec<Artifact>,
    status: std::sync::mpsc::Sender<StatusUpdate>,
) -> Result<Value, ErrorPayload> {
    if work.config.capture.is_none() {
        return Err(ErrorPayload::new(
            ErrorCode::Unsupported,
            "capture adapter unavailable",
        ));
    }
    let staged = capture::stage_base(work, &source.capture, &plan.job_dir.join("geometry"))?;
    execute_frames(work, plan, artifacts, status, |index, temps, _| {
        let temp_png = plan
            .output_dir
            .join(format!(".frame_{index:06}-{}.png", Uuid::new_v4()));
        temps.0.push(temp_png.clone());
        // The adapter also writes a pick buffer beside the image; frames need none.
        temps.0.push(temp_png.with_extension("pick"));
        capture::draw_sequence_frame(
            work,
            source,
            &staged,
            &plan.prepared,
            index as f64 / f64::from(plan.fps),
            &plan.job_dir,
            &temp_png,
        )?;
        verify_png(&temp_png)?;
        sync_file(&temp_png)?;
        Ok((temp_png, Vec::new()))
    })
}

/// The frame loop both renderers share: resume from the manifest, then per
/// missing frame make its verified file (`produce` returns it and the logs
/// to attach if publishing fails), record it pending, publish it under its
/// final name and record it complete, reporting progress.
fn execute_frames(
    work: &ServiceTask,
    plan: &SequencePlan,
    artifacts: &mut Vec<Artifact>,
    status: std::sync::mpsc::Sender<StatusUpdate>,
    mut produce: impl FnMut(
        u64,
        &mut TempFiles,
        &mut Vec<Artifact>,
    ) -> Result<(PathBuf, Vec<PathBuf>), ErrorPayload>,
) -> Result<Value, ErrorPayload> {
    fs::create_dir_all(&plan.job_dir).map_err(fail)?;
    fs::create_dir_all(&plan.output_dir).map_err(fail)?;
    let mut manifest = match sequence::read_manifest(&plan.output_dir)? {
        Some(manifest) => manifest,
        None => {
            let manifest = SequenceManifest::new(plan);
            sequence::write_manifest(&plan.output_dir, &manifest)?;
            manifest
        }
    };
    let total = plan.frame_count();
    let mut completed = reconcile(plan, &mut manifest)?;
    let mut done = (plan.start_frame..plan.end_frame)
        .filter(|index| completed.contains(index))
        .count() as u64;
    // Resume may already have finished frames; the newest of them is what
    // the Render panel shows before this run publishes its first frame.
    let mut last_frame_file = (plan.start_frame..plan.end_frame)
        .filter(|index| completed.contains(index))
        .max()
        .map(|index| plan.output_dir.join(plan.file_name(index)))
        .map(|path| path.to_string_lossy().into_owned());
    send_status(
        &status,
        work.task.job_id,
        done,
        total,
        last_frame_file.clone(),
    );

    for index in plan.start_frame..plan.end_frame {
        if completed.contains(&index) {
            continue;
        }
        if work.task.is_cancelled() {
            return Err(ErrorPayload::new(
                ErrorCode::Cancelled,
                "sequence render cancelled",
            ));
        }
        let mut temps = TempFiles(Vec::new());
        let (publish_source, logs) = produce(index, &mut temps, artifacts)?;
        let push_logs = |artifacts: &mut Vec<Artifact>| {
            for log in &logs {
                push_log(artifacts, log, index);
            }
        };
        let final_name = plan.file_name(index);
        let sha256 = match sha256_file(&publish_source) {
            Ok(sha256) => sha256,
            Err(error) => {
                push_logs(artifacts);
                return Err(error);
            }
        };
        let temp_name = publish_source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| ErrorPayload::new(ErrorCode::IoError, "non UTF-8 temp name"))?
            .to_owned();
        manifest.frames.insert(
            index.to_string(),
            SequenceFrameEntry {
                state: "pending".into(),
                file: final_name.clone(),
                temp: Some(temp_name),
                sha256: sha256.clone(),
            },
        );
        sequence::write_manifest(&plan.output_dir, &manifest)?;
        // The pending entry now names this file; resume reconciles it.
        temps.0.retain(|path| path != &publish_source);

        let final_path = plan.output_dir.join(&final_name);
        pbrt_io::publish(&publish_source, &final_path).map_err(|error| match error {
            pbrt_io::Error::Io(source) if source.kind() == std::io::ErrorKind::AlreadyExists => {
                sequence::reason(
                    ErrorCode::InvalidRequest,
                    "output_not_empty",
                    format!("output image {final_name} already exists"),
                )
            }
            error => ErrorPayload::new(ErrorCode::IoError, error.to_string()),
        })?;
        manifest.frames.insert(
            index.to_string(),
            SequenceFrameEntry {
                state: "complete".into(),
                file: final_name,
                temp: None,
                sha256,
            },
        );
        if let Err(error) = sequence::write_manifest(&plan.output_dir, &manifest) {
            push_logs(artifacts);
            return Err(error);
        }
        completed.insert(index);
        done += 1;
        last_frame_file = Some(final_path.to_string_lossy().into_owned());
        send_status(
            &status,
            work.task.job_id,
            done,
            total,
            last_frame_file.clone(),
        );
    }
    Ok(json!({
        "frames": total,
        "output_dir": plan.output_dir,
        "manifest": sequence::manifest_path(&plan.output_dir),
        "last_frame_file": last_frame_file,
    }))
}

fn reconcile(
    plan: &SequencePlan,
    manifest: &mut SequenceManifest,
) -> Result<std::collections::BTreeSet<u64>, ErrorPayload> {
    let mut completed = std::collections::BTreeSet::new();
    let mut changed = false;
    let entries = manifest.frames.clone();
    for (key, entry) in entries {
        let index = key.parse::<u64>().map_err(|_| {
            sequence::reason(
                ErrorCode::InvalidRequest,
                "sequence_manifest_invalid",
                "sequence manifest has a non-numeric frame key",
            )
        })?;
        let final_path = plan.output_dir.join(&entry.file);
        if entry.state == "complete" {
            if final_path.is_file() && sha256_file(&final_path)? == entry.sha256 {
                completed.insert(index);
            } else if final_path.exists() {
                return Err(sequence::reason(
                    ErrorCode::InvalidRequest,
                    "output_not_empty",
                    format!("output image {} does not match the manifest", entry.file),
                ));
            }
            continue;
        }
        if entry.state != "pending" {
            return Err(sequence::reason(
                ErrorCode::InvalidRequest,
                "sequence_manifest_invalid",
                "sequence manifest has an unknown frame state",
            ));
        }
        if final_path.is_file() {
            if sha256_file(&final_path)? != entry.sha256 {
                return Err(sequence::reason(
                    ErrorCode::InvalidRequest,
                    "output_not_empty",
                    format!("output image {} does not match the manifest", entry.file),
                ));
            }
            manifest.frames.insert(
                key,
                SequenceFrameEntry {
                    state: "complete".into(),
                    file: entry.file,
                    temp: None,
                    sha256: entry.sha256,
                },
            );
            completed.insert(index);
            changed = true;
            continue;
        }
        if let Some(temp) = &entry.temp {
            let temp_path = plan.output_dir.join(temp);
            if temp_path.is_file() && sha256_file(&temp_path)? == entry.sha256 {
                pbrt_io::publish(&temp_path, &final_path)
                    .map_err(|error| ErrorPayload::new(ErrorCode::IoError, error.to_string()))?;
                manifest.frames.insert(
                    key,
                    SequenceFrameEntry {
                        state: "complete".into(),
                        file: entry.file,
                        temp: None,
                        sha256: entry.sha256,
                    },
                );
                completed.insert(index);
                changed = true;
            }
        }
    }
    if changed {
        sequence::write_manifest(&plan.output_dir, manifest)?;
    }
    Ok(completed)
}

fn verify_exr(path: &Path) -> Result<(), ErrorPayload> {
    let mut signature = [0; 4];
    fs::File::open(path)
        .map_err(fail)?
        .read_exact(&mut signature)
        .map_err(fail)?;
    if signature != [0x76, 0x2f, 0x31, 0x01] {
        return Err(ErrorPayload::new(
            ErrorCode::OutputInvalid,
            "renderer output is not an EXR image",
        ));
    }
    Ok(())
}

fn verify_png(path: &Path) -> Result<(), ErrorPayload> {
    let mut signature = [0; 8];
    fs::File::open(path)
        .map_err(fail)?
        .read_exact(&mut signature)
        .map_err(fail)?;
    if signature != [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'] {
        return Err(ErrorPayload::new(
            ErrorCode::OutputInvalid,
            "PNG conversion did not produce a PNG image",
        ));
    }
    Ok(())
}

fn sync_file(path: &Path) -> Result<(), ErrorPayload> {
    fs::File::open(path).map_err(fail)?.sync_all().map_err(fail)
}

fn sha256_file(path: &Path) -> Result<String, ErrorPayload> {
    let mut file = fs::File::open(path).map_err(fail)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(fail)?;
        if count == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

fn push_log(artifacts: &mut Vec<Artifact>, path: &Path, frame: u64) {
    if let Ok(artifact) = artifact(
        path,
        "text/plain",
        json!({"kind":"renderer_log","frame":frame}),
    ) {
        artifacts.push(artifact);
    }
}

fn send_status(
    status: &std::sync::mpsc::Sender<StatusUpdate>,
    job_id: protocol::JobId,
    done: u64,
    total: u64,
    last_frame_file: Option<String>,
) {
    let _ = status.send(StatusUpdate {
        job_id,
        done,
        total,
        phase: format!("frame {done} / {total}"),
        last_frame_file,
    });
}

use std::io::Read;
use std::path::Path;
use uuid::Uuid;

/// Temporary images in the output folder, removed when the frame ends
/// unless a pending manifest entry has taken one over.
struct TempFiles(Vec<PathBuf>);

impl Drop for TempFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}
