//! Captures drawn by the path tracer.
use protocol::jobs::{CaptureSpec, DEFAULT_CAPTURE_SAMPLES};
use scene_trace::{FrameKind, Model, TraceNote, TraceRenderer};
use scene_view::PreviewFrame;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Between two pictures of an unfinished capture; longer where one is slow to
/// make, so that they take a tenth of the time at most.
const PROGRESS: Duration = Duration::from_millis(500);

type Progress<'a> = &'a mut dyn FnMut(u32, &PreviewFrame);

/// Accumulate the samples the capture asks for, and call `progress` with the
/// samples so far and their picture now and then. The host cancels by ending
/// this process.
pub fn draw(
    renderer: &mut TraceRenderer,
    spec: &CaptureSpec,
    mut progress: Option<Progress>,
) -> Result<(PreviewFrame, Value), String> {
    let samples = spec.samples.unwrap_or(DEFAULT_CAPTURE_SAMPLES).max(1);
    let kind = if spec.denoise.unwrap_or(true) {
        FrameKind::Denoised(Model::Standard)
    } else {
        FrameKind::Raw
    };
    // An earlier capture of the same view may have left samples behind.
    renderer.restart();
    renderer.set_view(&spec.camera, spec.size)?;
    let mut due = Instant::now() + PROGRESS;
    for done in 1..=samples {
        renderer.step()?;
        if let Some(progress) = &mut progress
            && done < samples
            && Instant::now() >= due
        {
            let started = Instant::now();
            progress(done, &picture(renderer, kind)?);
            due = Instant::now() + PROGRESS.max(10 * started.elapsed());
        }
    }
    let frame = picture(renderer, kind)?;
    Ok((frame, notes(renderer.notes())))
}

fn picture(renderer: &mut TraceRenderer, kind: FrameKind) -> Result<PreviewFrame, String> {
    let frame = renderer.frame(kind)?;
    Ok(PreviewFrame {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
        pick_ids: frame.pick_ids,
        backend: renderer.backend().into(),
    })
}

/// Each message once, with the number of shapes it is about; 0 for one about
/// the scene or a material.
fn notes(notes: &[TraceNote]) -> Value {
    let mut shapes = BTreeMap::<&str, usize>::new();
    for note in notes {
        *shapes.entry(&note.message).or_default() += usize::from(note.pick_id.is_some());
    }
    shapes
        .into_iter()
        .map(|(message, shapes)| json!({"message": message, "shapes": shapes}))
        .collect()
}

#[test]
fn a_note_is_listed_once_with_its_shapes() {
    let note = |pick_id, message: &str| TraceNote {
        pick_id,
        message: message.into(),
    };
    let listed = notes(&[
        note(Some(1), "gray"),
        note(None, "sky"),
        note(Some(2), "gray"),
    ]);
    let expected = json!([{"message":"gray","shapes":2},{"message":"sky","shapes":0}]);
    assert_eq!(listed, expected);
}
