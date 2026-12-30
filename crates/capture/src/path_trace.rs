//! Captures drawn by the path tracer.
use protocol::jobs::{CaptureSpec, DEFAULT_CAPTURE_SAMPLES};
use scene_trace::{FrameKind, Model, TraceNote, TraceRenderer};
use scene_view::PreviewFrame;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Accumulate the samples the capture asks for. There is no progress to wait
/// for: the host cancels by ending this process.
pub fn draw(
    renderer: &mut TraceRenderer,
    spec: &CaptureSpec,
) -> Result<(PreviewFrame, Value), String> {
    let samples = spec.samples.unwrap_or(DEFAULT_CAPTURE_SAMPLES);
    // An earlier capture of the same view may have left samples behind.
    renderer.restart();
    renderer.set_view(&spec.camera, spec.size)?;
    for _ in 0..samples.max(1) {
        renderer.step()?;
    }
    let frame = renderer.frame(if spec.denoise.unwrap_or(true) {
        FrameKind::Denoised(Model::Standard)
    } else {
        FrameKind::Raw
    })?;
    let frame = PreviewFrame {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
        pick_ids: frame.pick_ids,
        backend: renderer.backend().into(),
    };
    Ok((frame, notes(renderer.notes())))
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
