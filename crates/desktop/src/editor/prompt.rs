//! Small modal dialogs: a text field, the New Project fields, or a
//! yes/no confirmation.
use gpui_kit::component::dialog::{AlertDialog, Dialog, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    WindowExt as _, button::Button, button::ButtonVariants as _, checkbox::Checkbox,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

type OnText = Rc<dyn Fn(String, &mut Window, &mut App)>;
type OnConfirm = Rc<dyn Fn(&mut Window, &mut App)>;
type OnGltfImport = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type OnSequenceStart = Rc<dyn Fn(SequenceStart, &mut Window, &mut App)>;
type OnPreviewClipping =
    Rc<dyn Fn(crate::preview_clipping::PreviewClipping, &mut Window, &mut App)>;

/// Opens a dialog once the menu that asked for it has closed: closing, the
/// menu gives the focus back, and Escape would miss a dialog opened before.
fn open(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) {
    window.defer(cx, move |window, cx| {
        window.open_dialog(cx, build);
    });
}

/// `open` for an alert.
pub fn open_alert(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static,
) {
    window.defer(cx, move |window, cx| {
        window.open_alert_dialog(cx, build);
    });
}

pub fn gltf_import(
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let checked = Rc::new(std::cell::Cell::new(true));
    let on_ok: OnGltfImport = Rc::new(on_ok);
    open(window, cx, move |dialog, _, _| {
        let state = checked.clone();
        let ok_state = checked.clone();
        let ok = on_ok.clone();
        dialog
            .title("Import glTF")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new("gltf-match-axes")
                            .checked(state.get())
                            .on_click(move |value: &bool, _, _| state.set(*value)),
                    )
                    .child("Match the project's axes"),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("gltf-import-cancel").label("Cancel").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("gltf-import-ok")
                            .label("OK")
                            .primary()
                            .on_click(move |_, window, cx| {
                                let value = ok_state.get();
                                window.close_dialog(cx);
                                ok(value, window, cx);
                            }),
                    ),
            )
    });
}

/// Ask for one line of text. `on_ok` runs with the trimmed value when the
/// user presses OK or Enter; Cancel and Escape send nothing.
pub fn text(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    initial: &str,
    on_ok: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let title = title.into();
    let initial = initial.to_owned();
    let state = cx.new(|cx| InputState::new(window, cx).default_value(initial));
    let on_ok: OnText = Rc::new(on_ok);
    {
        let state = state.clone();
        let on_ok = on_ok.clone();
        window
            .subscribe(
                &state.clone(),
                cx,
                move |_, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let value = state.read(cx).value().trim().to_owned();
                        window.close_dialog(cx);
                        on_ok(value, window, cx);
                    }
                },
            )
            .detach();
    }
    // Built again on every frame, also while closing: focus only the first
    // time, or the closed prompt takes the focus back from the workspace.
    let focused = std::cell::Cell::new(false);
    open(window, cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            state.update(cx, |state, cx| state.focus(window, cx));
            super::timeline::select_all_when_drawn(window);
        }
        let ok_state = state.clone();
        let ok = on_ok.clone();
        dialog
            .title(title.clone())
            .child(Input::new(&state))
            .footer(
                DialogFooter::new()
                    .child(Button::new("prompt-cancel").label("Cancel").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("prompt-ok").label("OK").primary().on_click(
                        move |_, window, cx| {
                            let value = ok_state.read(cx).value().trim().to_owned();
                            window.close_dialog(cx);
                            ok(value, window, cx);
                        },
                    )),
            )
    });
}

/// Preview clipping: Automatic (scene-derived) or explicit Manual near/far.
/// Invalid manual values keep the dialog open and show an error.
pub fn preview_clipping(
    window: &mut Window,
    cx: &mut App,
    current: crate::preview_clipping::PreviewClipping,
    on_ok: impl Fn(crate::preview_clipping::PreviewClipping, &mut Window, &mut App) + 'static,
) {
    use crate::preview_clipping::PreviewClipping;
    let automatic = Rc::new(std::cell::Cell::new(matches!(
        current,
        PreviewClipping::Auto
    )));
    let (near, far) = match current {
        PreviewClipping::Manual { near, far } => (near, far),
        PreviewClipping::Auto => (0.001, 1000.),
    };
    let near = cx.new(|cx| InputState::new(window, cx).default_value(near.to_string()));
    let far = cx.new(|cx| InputState::new(window, cx).default_value(far.to_string()));
    let on_ok: OnPreviewClipping = Rc::new(on_ok);
    open(window, cx, move |dialog, _window, _cx| {
        let auto_checked = automatic.clone();
        let auto_toggle = automatic.clone();
        let near_state = near.clone();
        let far_state = far.clone();
        let ok_auto = automatic.clone();
        let ok_near = near.clone();
        let ok_far = far.clone();
        let ok = on_ok.clone();
        dialog
            .title("Preview Clipping")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        Checkbox::new("preview-clipping-auto")
                            .label("Automatic (from the scene bounds)")
                            .checked(auto_checked.get())
                            .on_click(move |checked, _, _| auto_toggle.set(*checked)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(44.)).child("Near"))
                            .child(Input::new(&near_state).w_full()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(44.)).child("Far"))
                            .child(Input::new(&far_state).w_full()),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("preview-clipping-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("preview-clipping-ok")
                            .label("OK")
                            .primary()
                            .on_click(move |_, window, cx| {
                                let clipping = if ok_auto.get() {
                                    Ok(PreviewClipping::Auto)
                                } else {
                                    let parse = |input: &Entity<InputState>| {
                                        input.read(cx).value().trim().parse::<f64>()
                                    };
                                    match (parse(&ok_near), parse(&ok_far)) {
                                        (Ok(near), Ok(far)) => PreviewClipping::manual(near, far),
                                        _ => Err("near and far must be finite numbers".to_owned()),
                                    }
                                };
                                match clipping {
                                    Ok(clipping) => {
                                        window.close_dialog(cx);
                                        ok(clipping, window, cx);
                                    }
                                    Err(error) => {
                                        window.push_notification(
                                            Notification::error(error).title("Preview Clipping"),
                                            cx,
                                        );
                                    }
                                }
                            }),
                    ),
            )
    });
}

/// Ask before a destructive action; `on_confirm` runs only on the confirm
/// button.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    confirm_label: &'static str,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title = title.into();
    let description = description.into();
    let on_confirm: OnConfirm = Rc::new(on_confirm);
    open_alert(window, cx, move |alert, _, _| {
        let on_confirm = on_confirm.clone();
        alert
            .title(title.clone())
            .description(description.clone())
            .footer(
                DialogFooter::new()
                    .justify_center()
                    .child(Button::new("confirm-cancel").label("Cancel").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("confirm-ok")
                            .label(confirm_label)
                            .danger()
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                on_confirm(window, cx);
                            }),
                    ),
            )
    });
}

/// New Project: a destination folder and a title. The Folder
/// row keeps a typed-path field beside the same picker Open Project
/// uses — the picker is preferred, the field keeps the dialog usable
/// where no portal picker exists — and choosing a folder pre-titles an
/// untouched Title field with the folder's name.
/// `on_create` runs with both trimmed values when Create is pressed;
/// Cancel and Escape send nothing.
pub fn new_project(
    window: &mut Window,
    cx: &mut App,
    on_create: impl Fn(String, String, &mut Window, &mut App) + 'static,
) {
    let folder = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("New or empty folder; a used one gets a subfolder named after the title")
    });
    let title = cx.new(|cx| InputState::new(window, cx).placeholder("Project title"));
    // The Create contract mirrors `confirm`'s callback shape a few lines
    // above, shared with the Enter bindings and `create` below.
    #[allow(clippy::type_complexity)]
    let on_create: Rc<dyn Fn(String, String, &mut Window, &mut App)> = Rc::new(on_create);
    // Enter in either field confirms, like prompt::text's OK.
    for field in [&folder, &title] {
        let folder = folder.clone();
        let title = title.clone();
        let on_create = on_create.clone();
        window
            .subscribe(field, cx, move |_, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    create(&on_create, &folder, &title, window, cx);
                }
            })
            .detach();
    }
    // The builder runs on every render: focus Folder only the first time,
    // or a click into Title is pulled straight back.
    let focused = std::cell::Cell::new(false);
    open(window, cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            folder.update(cx, |state, cx| state.focus(window, cx));
        }
        let folder_pick = folder.clone();
        let title_pick = title.clone();
        let create_folder = folder.clone();
        let create_title = title.clone();
        let create_ok = on_create.clone();
        dialog
            .title("New Project")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pb_1()
                    .child(div().text_color(rgb(0x9098a6)).child("Folder"))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap_1()
                            .child(Input::new(&folder).w_full())
                            .child(Button::new("new-project-choose").label("Choose…").on_click(
                                move |_, window, cx| {
                                    choose_folder(window, cx, &folder_pick, &title_pick);
                                },
                            )),
                    )
                    .child(div().pt_1().text_color(rgb(0x9098a6)).child("Title"))
                    .child(Input::new(&title).w_full()),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("new-project-cancel").label("Cancel").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("new-project-create")
                            .label("Create")
                            .primary()
                            .on_click(move |_, window, cx| {
                                create(&create_ok, &create_folder, &create_title, window, cx);
                            }),
                    ),
            )
    });
}

/// Read both fields, close the dialog, and hand the trimmed values over.
#[allow(clippy::type_complexity)]
fn create(
    on_create: &Rc<dyn Fn(String, String, &mut Window, &mut App)>,
    folder: &Entity<InputState>,
    title: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) {
    let folder = folder.read(cx).value().trim().to_owned();
    let title = title.read(cx).value().trim().to_owned();
    window.close_dialog(cx);
    on_create(folder, title, window, cx);
}

/// The Folder row's picker: a directory-only prompt like Open Project.
fn choose_folder(
    window: &mut Window,
    cx: &mut App,
    folder: &Entity<InputState>,
    title: &Entity<InputState>,
) {
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose the new project folder".into()),
    });
    let folder = folder.clone();
    let title = title.clone();
    window
        .spawn(cx, async move |cx| {
            let paths = match picker.await {
                Ok(Ok(paths)) => paths,
                Ok(Err(error)) => {
                    let error = error.to_string();
                    let _ = cx.update(|window, cx| {
                        super::path_picker::notify_failure(window, cx, &error)
                    });
                    return;
                }
                Err(_) => return,
            };
            if let Some(paths) = paths
                && let Some(path) = paths.into_iter().next()
            {
                let text = path.display().to_string();
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let _ = folder.update_in(cx, |state, window, cx| {
                    state.set_value(text, window, cx);
                });
                let _ = title.update_in(cx, |state, window, cx| {
                    if state.value().trim().is_empty() && !name.is_empty() {
                        state.set_value(name, window, cx);
                    }
                });
            }
        })
        .detach();
}

/// The resolved sequence start dialog: output folder, half-open frame
/// range, and an optional per-sequence sample override (None = the
/// current render settings, which default to the scene Sampler).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SequenceStart {
    pub output_dir: String,
    pub start_frame: u64,
    pub end_frame: u64,
    pub samples_per_pixel: Option<u32>,
}

/// Number of frames the core renders by default for a timeline, matching
/// its last-frame calculation (frame `i` is at `i / fps`, `i / fps <
/// duration`). An empty timeline still has the single frame 0 the core
/// renders when no range is given.
pub(crate) fn sequence_frame_count(duration_seconds: f64, fps: u32) -> u64 {
    let frames = ((duration_seconds * f64::from(fps.max(1)) - 1e-6)
        .ceil()
        .max(0.0)) as u64;
    frames.max(1)
}

/// Validate the output folder on its own, so the dialog can show the
/// message directly under that field and stay open.
pub(crate) fn validate_sequence_output_dir(output_dir: &str) -> Result<(), String> {
    let output_dir = output_dir.trim();
    if output_dir.is_empty() {
        return Err("Choose an output folder".into());
    }
    if !std::path::Path::new(output_dir).is_absolute() {
        return Err("Choose an absolute folder path.".into());
    }
    Ok(())
}

/// Validate the sequence start dialog. `frame_count` is the timeline's
/// whole range, so the defaults `0` and `frame_count` mean "all frames".
pub(crate) fn parse_sequence_start(
    output_dir: &str,
    start_frame: &str,
    end_frame: &str,
    samples_per_pixel: &str,
    frame_count: u64,
) -> Result<SequenceStart, String> {
    let output_dir = output_dir.trim();
    validate_sequence_output_dir(output_dir)?;
    let parse_frame = |text: &str, label: &str| -> Result<u64, String> {
        text.trim()
            .parse::<u64>()
            .map_err(|_| format!("{label} frame must be a whole number"))
    };
    let start_frame = parse_frame(start_frame, "Start")?;
    let end_frame = parse_frame(end_frame, "End")?;
    if start_frame >= end_frame || end_frame > frame_count {
        return Err(format!(
            "Frame range must satisfy 0 <= start < end <= {frame_count}"
        ));
    }
    let samples = samples_per_pixel.trim();
    let samples_per_pixel = if samples.is_empty() {
        None
    } else {
        let value = samples
            .parse::<u32>()
            .map_err(|_| "Samples per pixel must be a whole number".to_owned())?;
        if !(1..=1_048_576).contains(&value) {
            return Err("Samples per pixel must be between 1 and 1048576".into());
        }
        Some(value)
    };
    Ok(SequenceStart {
        output_dir: output_dir.to_owned(),
        start_frame,
        end_frame,
        samples_per_pixel,
    })
}

/// Sequence start: output folder, frame range and samples per pixel.
/// Defaults are the whole timeline and the current render settings' sample
/// value (an empty field sends no per-sequence override).
pub(crate) fn sequence_render(
    window: &mut Window,
    cx: &mut App,
    title: String,
    frame_count: u64,
    on_start: impl Fn(SequenceStart, &mut Window, &mut App) + 'static,
) {
    let output = cx.new(|cx| InputState::new(window, cx).placeholder("Output folder"));
    let start = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let end = cx.new(|cx| InputState::new(window, cx).default_value(frame_count.to_string()));
    let samples = cx.new(|cx| InputState::new(window, cx).placeholder("Current"));
    let error = cx.new(|_| String::new());
    let output_error = cx.new(|_| String::new());
    let on_start: OnSequenceStart = Rc::new(on_start);
    for field in [&output, &start, &end, &samples] {
        let output = output.clone();
        let start = start.clone();
        let end = end.clone();
        let samples = samples.clone();
        let error = error.clone();
        let output_error = output_error.clone();
        let on_start = on_start.clone();
        window
            .subscribe(field, cx, move |_, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    submit_sequence_start(
                        &on_start,
                        &output,
                        &start,
                        &end,
                        &samples,
                        &error,
                        &output_error,
                        frame_count,
                        window,
                        cx,
                    );
                }
            })
            .detach();
    }
    open(window, cx, move |dialog, _, cx| {
        let output_picker = output.clone();
        let output_ok = output.clone();
        let start_ok = start.clone();
        let end_ok = end.clone();
        let samples_ok = samples.clone();
        let error_ok = error.clone();
        let output_error_ok = output_error.clone();
        let on_start_ok = on_start.clone();
        let error_text = error.read(cx).clone();
        let output_error_text = output_error.read(cx).clone();
        dialog
            .title(title.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pb_1()
                    .child(div().text_color(rgb(0x9098a6)).child("Output folder"))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap_1()
                            .child(Input::new(&output).w_full())
                            .child(
                                Button::new("sequence-choose-output")
                                    .label("Choose…")
                                    .on_click(move |_, window, cx| {
                                        choose_sequence_output(window, cx, &output_picker);
                                    }),
                            ),
                    )
                    .when(!output_error_text.is_empty(), |column| {
                        column.child(div().text_color(rgb(0xd99a74)).child(output_error_text))
                    })
                    .child(div().pt_1().text_color(rgb(0x9098a6)).child("Start frame"))
                    .child(Input::new(&start).w_full())
                    .child(
                        div()
                            .pt_1()
                            .text_color(rgb(0x9098a6))
                            .child(format!("End frame (exclusive, {frame_count} frames)")),
                    )
                    .child(Input::new(&end).w_full())
                    .child(
                        div()
                            .pt_1()
                            .text_color(rgb(0x9098a6))
                            .child("Samples per pixel (empty = current render settings)"),
                    )
                    .child(Input::new(&samples).w_full())
                    .when(!error_text.is_empty(), |column| {
                        column.child(div().pt_1().text_color(rgb(0xd99a74)).child(error_text))
                    }),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("sequence-cancel").label("Cancel").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("sequence-start")
                            .label("Start")
                            .primary()
                            .on_click(move |_, window, cx| {
                                submit_sequence_start(
                                    &on_start_ok,
                                    &output_ok,
                                    &start_ok,
                                    &end_ok,
                                    &samples_ok,
                                    &error_ok,
                                    &output_error_ok,
                                    frame_count,
                                    window,
                                    cx,
                                );
                            }),
                    ),
            )
    });
}

#[allow(clippy::too_many_arguments)]
fn submit_sequence_start(
    on_start: &OnSequenceStart,
    output: &Entity<InputState>,
    start: &Entity<InputState>,
    end: &Entity<InputState>,
    samples: &Entity<InputState>,
    error: &Entity<String>,
    output_error: &Entity<String>,
    frame_count: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let output_dir = output.read(cx).value();
    let start_frame = start.read(cx).value();
    let end_frame = end.read(cx).value();
    let samples_per_pixel = samples.read(cx).value();
    if let Err(message) = validate_sequence_output_dir(&output_dir) {
        output_error.update(cx, |text, cx| {
            *text = message;
            cx.notify();
        });
        error.update(cx, |text, cx| {
            text.clear();
            cx.notify();
        });
        return;
    }
    output_error.update(cx, |text, cx| {
        text.clear();
        cx.notify();
    });
    match parse_sequence_start(
        &output_dir,
        &start_frame,
        &end_frame,
        &samples_per_pixel,
        frame_count,
    ) {
        Ok(options) => {
            window.close_dialog(cx);
            on_start(options, window, cx);
        }
        Err(message) => {
            error.update(cx, |text, cx| {
                *text = message;
                cx.notify();
            });
        }
    }
}

fn choose_sequence_output(window: &mut Window, cx: &mut App, output: &Entity<InputState>) {
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Render Sequence output folder".into()),
    });
    let output = output.clone();
    window
        .spawn(cx, async move |cx| {
            let paths = match picker.await {
                Ok(Ok(paths)) => paths,
                Ok(Err(error)) => {
                    let error = error.to_string();
                    let _ = cx.update(|window, cx| {
                        super::path_picker::notify_failure(window, cx, &error)
                    });
                    return;
                }
                Err(_) => return,
            };
            if let Some(paths) = paths
                && let Some(path) = paths.into_iter().next()
            {
                let text = path.display().to_string();
                let _ = output.update_in(cx, |state, window, cx| {
                    state.set_value(text, window, cx);
                });
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{SequenceStart, parse_sequence_start, sequence_frame_count};

    #[test]
    fn frame_count_matches_the_core_timeline_range() {
        assert_eq!(sequence_frame_count(3.0, 1), 3);
        assert_eq!(sequence_frame_count(2.0, 24), 48);
        assert_eq!(sequence_frame_count(1.5, 24), 36);
        assert_eq!(sequence_frame_count(0.0, 24), 1);
    }

    #[test]
    fn sequence_start_requires_an_absolute_output_folder() {
        let error = parse_sequence_start("frames/shot", "0", "48", "", 48).unwrap_err();
        assert_eq!(error, "Choose an absolute folder path.");
        let output = std::env::temp_dir().join("frames");
        assert!(parse_sequence_start(output.to_str().unwrap(), "0", "48", "", 48).is_ok());
    }

    #[test]
    fn sequence_start_defaults_to_the_whole_timeline_and_no_sample_override() {
        let output = std::env::temp_dir().join("frames");
        let output = output.to_str().unwrap();
        let options = parse_sequence_start(output, "0", "48", "", 48).unwrap();
        assert_eq!(
            options,
            SequenceStart {
                output_dir: output.into(),
                start_frame: 0,
                end_frame: 48,
                samples_per_pixel: None,
            }
        );
    }

    #[test]
    fn sequence_start_accepts_a_range_and_sample_override() {
        let output = std::env::temp_dir().join("frames");
        let output = output.to_str().unwrap();
        let options = parse_sequence_start(&format!(" {output} "), "2", "5", "16", 48).unwrap();
        assert_eq!(
            options,
            SequenceStart {
                output_dir: output.into(),
                start_frame: 2,
                end_frame: 5,
                samples_per_pixel: Some(16),
            }
        );
    }

    #[test]
    fn sequence_start_rejects_empty_output_bad_ranges_and_bad_samples() {
        assert!(parse_sequence_start("", "0", "48", "", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "5", "5", "", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "0", "49", "", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "x", "48", "", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "0", "48", "0", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "0", "48", "1048577", 48).is_err());
        assert!(parse_sequence_start("/tmp/frames", "0", "48", "many", 48).is_err());
    }
}
