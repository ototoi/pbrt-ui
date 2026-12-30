//! Native project viewport and controls.
use super::Space;
use super::coordinates::{film_frame, image_coordinates_for_size, image_placement};
use super::navigation::{CameraDrag, camera_drag, pinch_dolly};
use crate::backend::Command;
use crate::editor::EditorPanel;
use crate::editor::menu::{
    LitMode, NormalMode, PathTraceMode, PreviewClippingDialog, SolidMode, ToggleDenoise,
    WireframeMode,
};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{
    Disableable as _, Sizable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use protocol::view::DisplayMode;
use scene_view::preview::gizmo::{Projector, Tool};
use scene_view::preview::light_gizmo::LightKind;
use std::time::Instant;

/// `PBRT_UI_DEBUG=1` is the only value that enables debug-only viewport UI.
fn debug_flag_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    crate::debug::enabled_from(value)
}

fn debug_preview_progress() -> bool {
    debug_flag_enabled(std::env::var_os("PBRT_UI_DEBUG").as_deref())
}

/// The top-right "Updating preview…" badge is debug-only while a frame is
/// shown; before the first frame of a scene it is the only sign of life. Errors
/// and stale frame warnings are not progress and stay visible.
fn preview_progress_visible(debug: bool, has_image: bool, pending: bool) -> bool {
    pending && (debug || !has_image)
}

/// The path tracer has yet to show its first picture, which can take seconds;
/// until then the viewport shows the mode before it.
fn path_trace_loading(mode: DisplayMode, samples: Option<u32>, failed: bool) -> bool {
    mode == DisplayMode::PathTrace && samples.is_none() && !failed
}

/// A stale frame is only a failure once no preview update is in flight.
/// While one is pending, the debug-only progress badge is the only status;
/// normal users see the current frame until the replacement arrives.
fn preview_failure_visible(stale_frame: bool, updating: bool) -> bool {
    stale_frame && !updating
}

#[derive(Default)]
pub(in crate::editor) struct FlyClock {
    tick: Option<Instant>,
}

impl FlyClock {
    pub(in crate::editor) fn start_if_idle(&mut self, now: Instant) {
        self.tick.get_or_insert(now);
    }

    pub(in crate::editor) fn consume(&mut self, now: Instant) -> f64 {
        let Some(tick) = self.tick.replace(now) else {
            return 0.;
        };
        now.duration_since(tick).as_secs_f64().min(0.1)
    }

    pub(in crate::editor) fn reset(&mut self) {
        self.tick = None;
    }
}

#[derive(Default)]
pub(in crate::editor) struct FlyKeys {
    right_down: bool,
    held: std::collections::BTreeSet<String>,
}

impl FlyKeys {
    pub(in crate::editor) fn right_down(&mut self) {
        self.right_down = true;
    }
    pub(in crate::editor) fn right_up(&mut self) {
        self.right_down = false;
        self.held.clear();
    }
    pub(in crate::editor) fn clear(&mut self) {
        self.right_up();
    }
    pub(in crate::editor) fn key(&mut self, key: &str, pressed: bool) {
        if !self.right_down {
            return;
        }
        let key = key.to_ascii_lowercase();
        if matches!(key.as_str(), "w" | "a" | "s" | "d" | "q" | "e" | "shift") {
            if pressed {
                self.held.insert(key);
            } else {
                self.held.remove(&key);
            }
        }
    }
    pub(in crate::editor) fn movement(&self) -> [f64; 3] {
        let axis = |positive: &str, negative: &str| {
            (if self.held.contains(positive) { 1. } else { 0. })
                - (if self.held.contains(negative) { 1. } else { 0. })
        };
        [axis("d", "a"), axis("e", "q"), axis("w", "s")]
    }
    pub(in crate::editor) fn faster(&self) -> bool {
        self.held.contains("shift")
    }
    pub(in crate::editor) fn is_down(&self) -> bool {
        self.right_down
    }
    pub(in crate::editor) fn gizmo_shortcuts_allowed(&self) -> bool {
        !self.right_down
    }
}

impl EditorPanel {
    fn begin_camera_drag(
        &mut self,
        drag: CameraDrag,
        position: Point<Pixels>,
        start_fly: bool,
        retarget: bool,
        cx: &mut Context<Self>,
    ) {
        self.navigation_drag = Some(drag);
        self.last_mouse = Some(position);
        self.follow_drag = self
            .session
            .update(cx, |session, cx| session.begin_camera_navigation(cx));
        self.follow_drag_moved = false;
        if start_fly {
            self.fly_keys.right_down();
            self.fly_clock.start_if_idle(Instant::now());
        }
        if retarget {
            let model = self.session.read(cx);
            if crate::editor::session::scene_geometry_interactive(
                model.preview_update.pending(),
                model.stale_frame,
            ) && let Some(xy) =
                image_coordinates_for_size(self.viewport.get(), position, model.image_size)
            {
                let frame_id = model.frame_id;
                self.session
                    .update(cx, |s, cx| s.send(Command::RetargetAt { frame_id, xy }, cx));
            }
        }
    }

    /// End a follow-mode drag: write the view to the followed camera once.
    fn finish_follow_drag(&mut self, cx: &mut Context<Self>) {
        if self.follow_drag && self.follow_drag_moved {
            self.session
                .update(cx, |session, cx| session.commit_followed_camera(cx));
        }
        self.follow_drag = false;
        self.follow_drag_moved = false;
    }
}
impl EditorPanel {
    pub(super) fn project_scene(&self, cx: &mut Context<Self>) -> AnyElement {
        // The preview draws at the viewport's size, known after layout.
        let size = self.viewport.get().size;
        let size = [
            f32::from(size.width).max(0.) as u32,
            f32::from(size.height).max(0.) as u32,
        ];
        if size[0] > 1 && size[1] > 1 && self.viewport_requested.replace(size) != size {
            self.session
                .update(cx, |s, cx| s.send(Command::Resize(size), cx));
        }
        let model = self.session.read(cx);
        let follow_label = model.follow_camera.as_ref().map(|_| {
            model
                .follow_camera_label
                .clone()
                .unwrap_or_else(|| "Camera".to_owned())
        });
        if model.project.active_scene.is_none() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child("No scene is open")
                .into_any_element();
        }
        let image = model.image.clone();
        model.backend.frame_painted(model.frame_id);
        let updating = model.preview_update.pending();
        let show_progress = preview_progress_visible(
            debug_preview_progress(),
            image.is_some(),
            model.preview_update.show_progress(),
        );
        let loading = path_trace_loading(
            model.preview_mode,
            model.trace_samples,
            model.preview_error.is_some() || model.path_trace_unavailable.is_some(),
        );
        let show_progress = show_progress || loading;
        let stale_frame = model.stale_frame;
        let preview_error = model.preview_error.clone();
        let session_entity = self.session.clone();
        // Wrap rather than push the ⋯ menu out of a narrow panel.
        let mut toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .p_2()
            .bg(rgb(0x303238));
        {
            let session = session_entity.clone();
            toolbar = toolbar.child(
                Button::new("project-frame-all")
                    .icon(assets::IconName::Scan)
                    .small()
                    .tooltip("Frame all geometry (Shift+F); Shift-click focuses the selection (F)")
                    .on_click(move |event, _, cx| {
                        session.update(cx, |s, cx| {
                            s.send(
                                if event.modifiers().shift {
                                    Command::FrameSelection
                                } else {
                                    Command::FrameAll
                                },
                                cx,
                            )
                        })
                    }),
            );
        }
        // The display mode is this viewport's own: its buttons live here and
        // dispatch the same actions as View ▸ Solid/Normal/Wireframe/Lit.
        toolbar = toolbar.child(div().w(px(1.)).h(px(20.)).bg(rgb(0x4a4d55)));
        // Lit identifies its preview mode rather than
        // adding reflection shading — a direct-light approximation
        // whose metals stay darker than a render.
        const LIT_TOOLTIP: &str = "Lit: approximate direct lighting, no reflections — metals look darker than in a render";
        const PATH_TRACE_TOOLTIP: &str = "Path Trace: the scene's light and materials as in a render, getting less noisy over time";
        for (id, icon, label, value) in [
            (
                "mode-solid",
                assets::IconName::Box,
                "Solid",
                DisplayMode::Solid,
            ),
            (
                "mode-normal",
                assets::IconName::ScanSearch,
                "Normal",
                DisplayMode::Normal,
            ),
            (
                "mode-wire",
                assets::IconName::Triangle,
                "Wireframe",
                DisplayMode::Wireframe,
            ),
            ("mode-lit", assets::IconName::Sun, "Lit", DisplayMode::Lit),
            (
                "mode-path-trace",
                assets::IconName::Aperture,
                "Path Trace",
                DisplayMode::PathTrace,
            ),
        ] {
            let unavailable = model
                .path_trace_unavailable
                .as_ref()
                .filter(|_| value == DisplayMode::PathTrace);
            let action: Box<dyn Action> = match value {
                DisplayMode::Solid => Box::new(SolidMode),
                DisplayMode::Normal => Box::new(NormalMode),
                DisplayMode::Wireframe => Box::new(WireframeMode),
                DisplayMode::Lit => Box::new(LitMode),
                DisplayMode::PathTrace => Box::new(PathTraceMode),
            };
            toolbar = toolbar.child(
                Button::new(id)
                    .icon(icon)
                    .small()
                    // `toggled` is the accessible pressed state. The dark
                    // theme's selected fill matches the toolbar, so the
                    // current mode is painted as a primary button.
                    // All are icon-only, like the gizmo tools; the
                    // hover tooltip names the mode.
                    .when(model.preview_mode == value, |button| button.primary())
                    .toggled(model.preview_mode == value)
                    .disabled(unavailable.is_some())
                    .tooltip(match (value, unavailable) {
                        (_, Some(reason)) => format!("Path Trace is not available: {reason}"),
                        (DisplayMode::Lit, _) => LIT_TOOLTIP.to_owned(),
                        (DisplayMode::PathTrace, _) => PATH_TRACE_TOOLTIP.to_owned(),
                        _ => label.to_owned(),
                    })
                    .accessibility_label(label)
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(action.boxed_clone(), cx);
                    }),
            );
        }
        if model.preview_mode == DisplayMode::PathTrace {
            toolbar = toolbar.child(
                Button::new("denoise")
                    .icon(assets::IconName::Sparkles)
                    .small()
                    .when(model.denoise, |button| button.primary())
                    .toggled(model.denoise)
                    .tooltip("Denoise: remove the noise once the view is still, and in playback")
                    .accessibility_label("Denoise")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleDenoise), cx);
                    }),
            );
        }
        // Transform tools and the Local / World space.
        toolbar = toolbar.child(div().w(px(1.)).h(px(20.)).bg(rgb(0x4a4d55)));
        for (id, icon, label, tool) in [
            (
                "gizmo-none",
                assets::IconName::MousePointer,
                "Select (Q)",
                Tool::None,
            ),
            (
                "gizmo-move",
                assets::IconName::Move3d,
                "Move (W)",
                Tool::Move,
            ),
            (
                "gizmo-rotate",
                assets::IconName::Rotate3d,
                "Rotate (E)",
                Tool::Rotate,
            ),
            (
                "gizmo-scale",
                assets::IconName::Scale3d,
                "Scale (R)",
                Tool::Scale,
            ),
        ] {
            let on = self.gizmo_tool == tool;
            toolbar = toolbar.child(
                Button::new(id)
                    .icon(icon)
                    .small()
                    .when(on, |button| button.primary())
                    .toggled(on)
                    .tooltip(label)
                    .accessibility_label(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.gizmo_set_tool(tool, cx))),
            );
        }
        // Scale is always local, so the space toggle shows only for Move/Rotate.
        if matches!(self.gizmo_tool, Tool::Move | Tool::Rotate) {
            let world = self.gizmo_space == Space::World;
            let (icon, tooltip) = gizmo_space_face(world);
            toolbar = toolbar.child(
                Button::new("gizmo-space")
                    .icon(icon)
                    .small()
                    // Icon-only like the preview-mode and gizmo-tool
                    // buttons; the icon and the tooltip name the
                    // axes the toggle switches away from.
                    .tooltip(tooltip)
                    .accessibility_label(tooltip)
                    .on_click(cx.listener(|this, _, _, cx| this.gizmo_toggle_space(cx))),
            );
        }
        let pivot_label = if self.gizmo_center { "Center" } else { "Pivot" };
        let pivot_tooltip = format!("{pivot_label} (Z)");
        toolbar = toolbar.child(
            Button::new("gizmo-pivot")
                .label(pivot_label)
                .small()
                .when(self.gizmo_center, |button| button.primary())
                .toggled(self.gizmo_center)
                .tooltip(pivot_tooltip.clone())
                .accessibility_label(pivot_tooltip)
                .on_click(cx.listener(|this, _, _, cx| this.gizmo_toggle_pivot(cx))),
        );
        toolbar = toolbar.child(
            Button::new("gizmo-snap")
                .icon(assets::IconName::Grid3x3)
                .small()
                .when(self.snap_enabled, |button| button.primary())
                .toggled(self.snap_enabled)
                .tooltip("Snap: move 0.1, rotate 15°, scale 0.1 (Ctrl inverts)")
                .accessibility_label("Snap")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_snap(cx))),
        );
        toolbar = toolbar.child(
            Button::new("scene-overlays")
                .icon(if self.overlays_visible {
                    assets::IconName::Eye
                } else {
                    assets::IconName::EyeOff
                })
                .small()
                .when(self.overlays_visible, |button| button.primary())
                .toggled(self.overlays_visible)
                .accessibility_label("Overlays")
                .tooltip(if self.overlays_visible {
                    "Hide gizmo, light guides and selection outline"
                } else {
                    "Show gizmo, light guides and selection outline"
                })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_overlays(cx))),
        );
        toolbar = toolbar.child(
            Button::new("scene-render-frame")
                .icon(assets::IconName::Clapperboard)
                .small()
                .when(self.render_frame_visible, |button| button.primary())
                .toggled(self.render_frame_visible)
                .accessibility_label("Render frame")
                .tooltip(if self.render_frame_visible {
                    "Hide the film's aspect frame"
                } else {
                    "Show the film's aspect frame"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.render_frame_visible = !this.render_frame_visible;
                    cx.notify();
                })),
        );
        // Scene-level settings live in the ⋯ menu at the toolbar's end.
        toolbar = toolbar.child(div().flex_1());
        toolbar = toolbar.child(
            Button::new("scene-menu")
                .icon(assets::IconName::Ellipsis)
                .small()
                .tooltip("Scene menu")
                .accessibility_label("Scene menu")
                .dropdown_menu(|menu, _, _| {
                    menu.menu("Preview Clipping…", Box::new(PreviewClippingDialog))
                }),
        );
        let bounds = self.viewport.clone();
        let drop_bounds = bounds.clone();
        let drop_session = self.session.clone();
        let scene_root = model.project.active_scene.map(|id| id.to_string());
        let drop_camera = model.view_camera;
        let drop_size = model.image_size;
        let drop_up = model
            .project
            .active_up
            .map(|up| up.vector())
            .unwrap_or([0., 1., 0.]);
        let drop_point = move |camera: &scene_view::ViewerCamera, bounds, mouse| {
            let normalized = image_coordinates_for_size(bounds, mouse, drop_size)?;
            crate::editor::instance_drop::drop_point(camera, drop_size, normalized, drop_up)
        };
        let object_definition_drag = self.object_definition_drag.clone();
        let track_definition_drag = object_definition_drag.clone();
        let mut viewport = div()
            .id("project-scene-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(rgb(0x17191e))
            .can_drop(|value, _, _| {
                value
                    .downcast_ref::<super::super::contents::ContentsDrag>()
                    .is_some_and(|drag| {
                        crate::editor::instance_drop::definition_of(&drag.entry).is_some()
                    })
            })
            .on_drag_move::<super::super::contents::ContentsDrag>(move |event, _, cx| {
                let drag = event.drag(cx);
                track_definition_drag
                    .set(crate::editor::instance_drop::definition_of(&drag.entry).is_some());
            })
            .on_drop(
                move |drag: &super::super::contents::ContentsDrag, window, cx| {
                    let Some(definition) = crate::editor::instance_drop::definition_of(&drag.entry)
                    else {
                        return;
                    };
                    let (Some(scene_root), Some(camera)) =
                        (scene_root.as_deref(), drop_camera.as_ref())
                    else {
                        return;
                    };
                    let Some(point) =
                        drop_point(camera, drop_bounds.get(), window.mouse_position())
                    else {
                        return;
                    };
                    let view = crate::editor::instance_drop::drop_view(camera, point);
                    let edits =
                        crate::editor::instance_drop::unpack_edits(&definition, scene_root, view);
                    drop_session.update(cx, |session, cx| {
                        let project = session.project_value();
                        session.send(
                            Command::Apply {
                                project,
                                edits,
                                // The drop unpacks into a plain group;
                                // select that root, not a shape inside it.
                                follow: crate::backend::Follow::RevealFirstCreated {
                                    parent: scene_root.to_owned(),
                                },
                                form: None,
                            },
                            cx,
                        );
                    });
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    let modifiers = window.modifiers();
                    if let Some(drag) = camera_drag(
                        MouseButton::Left,
                        modifiers.shift,
                        modifiers.alt,
                        modifiers.control,
                        modifiers.platform,
                    ) {
                        this.begin_camera_drag(
                            drag,
                            event.position,
                            false,
                            drag == CameraDrag::Orbit,
                            cx,
                        );
                        return;
                    }
                    // A press on a gizmo handle drags it instead of picking;
                    // then the light's own handles — the transform
                    // gizmo's press wins when both are under the pointer.
                    if this.overlays_visible && this.gizmo_press(event.position, cx) {
                        cx.notify();
                        return;
                    }
                    if this.overlays_visible && this.light_press(event.position, cx) {
                        cx.notify();
                        return;
                    }
                    let model = this.session.read(cx);
                    if crate::editor::session::scene_geometry_interactive(
                        model.preview_update.pending(),
                        model.stale_frame,
                    ) && let Some(xy) = image_coordinates_for_size(
                        this.viewport.get(),
                        event.position,
                        model.image_size,
                    ) {
                        let frame_id = model.frame_id;
                        this.session
                            .update(cx, |s, cx| s.send(Command::Pick { frame_id, xy }, cx));
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    // A right click while dragging the gizmo cancels it.
                    if this.gizmo_cancel(cx) {
                        return;
                    }
                    let modifiers = window.modifiers();
                    let drag = camera_drag(
                        MouseButton::Right,
                        modifiers.shift,
                        modifiers.alt,
                        modifiers.control,
                        modifiers.platform,
                    )
                    .expect("right button always starts camera navigation");
                    let fly = drag == CameraDrag::Orbit;
                    this.begin_camera_drag(drag, event.position, fly, fly, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                    this.gizmo_release(cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                    this.gizmo_release(cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.last_mouse = None;
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                    this.fly_keys.right_up();
                    this.fly_clock.reset();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.last_mouse = None;
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                    this.fly_keys.right_up();
                    this.fly_clock.reset();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.last_mouse = None;
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.last_mouse = None;
                    this.navigation_drag = None;
                    this.finish_follow_drag(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.begin_camera_drag(CameraDrag::Pan, event.position, false, false, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                // The toolbar toggle is the persistent state; Ctrl
                // temporarily inverts it for this drag.
                let snap = effective_snap(this.snap_enabled, window.modifiers().secondary(cx));
                if let Some(drag) = this.navigation_drag {
                    if let Some(last) = this.last_mouse.replace(event.position) {
                        let dx = f64::from(f32::from(event.position.x - last.x));
                        let dy = f64::from(f32::from(event.position.y - last.y));
                        if this.follow_drag && (dx != 0. || dy != 0.) {
                            this.follow_drag_moved = true;
                        }
                        let command = match drag {
                            CameraDrag::Orbit => Command::Orbit(-dx * 0.008, -dy * 0.008),
                            CameraDrag::Pan => Command::Pan(-dx * 0.002, dy * 0.002),
                        };
                        this.session.update(cx, |s, cx| s.send(command, cx));
                    }
                    return;
                }
                match event.pressed_button {
                    Some(MouseButton::Left) if this.overlays_visible => {
                        this.gizmo_move(event.position, true, snap, cx)
                    }
                    None if this.overlays_visible => {
                        this.gizmo_move(event.position, false, snap, cx)
                    }
                    _ => {}
                }
                if this.gizmo_drag.is_some() || this.light_drag.is_some() {
                    this.last_mouse = None;
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                // A drag in progress keeps its press-time mapping; the
                // light cone drag is dropped by the same stale check.
                if this.gizmo_drag.is_some() || this.light_drag.is_some() {
                    return;
                }
                let delta = match event.delta {
                    ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)) * 0.005,
                    ScrollDelta::Lines(p) => f64::from(p.y) * 0.12,
                };
                this.session.update(cx, |s, cx| {
                    // Wheel up (positive y) moves closer, as in Unity and Blender.
                    s.send(Command::Dolly(delta), cx);
                    s.commit_followed_camera_after_wheel(cx);
                });
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                if this.gizmo_drag.is_some() || this.light_drag.is_some() || event.delta == 0. {
                    return;
                }
                let delta = pinch_dolly(event.delta);
                this.session.update(cx, |s, cx| {
                    s.send(Command::Dolly(delta), cx);
                    s.commit_followed_camera_after_wheel(cx);
                });
            }));
        if let Some(image) = image {
            viewport = viewport.child(
                img(image)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }
        // Display-only film frame: the darkened matte and the border are
        // painted below the gizmos and have no mouse handlers, so picking
        // and drags are unchanged.
        if self.render_frame_visible
            && let Some(aspect) = model.film_aspect
        {
            // Through the followed camera the preview's vertical FOV is
            // the film's, so the film's bounds are the full preview height.
            let through_camera = model.follow_camera.is_some();
            viewport = viewport.child(
                canvas(
                    |_, _, _| {},
                    move |rect, _, window, _| {
                        paint_render_frame(window, rect, aspect, through_camera)
                    },
                )
                .absolute()
                .size_full(),
            );
        }
        let gizmo = if !self.overlays_visible || stale_frame || updating {
            None
        } else {
            self.gizmo_view(cx)
        };
        let gizmo_shapes = match &gizmo {
            Some(Ok(view)) => self.gizmo_paint_list(view),
            _ => Vec::new(),
        };
        let animated = matches!(&gizmo, Some(Ok(view)) if view.target.animated);
        let gizmo_reason = match gizmo {
            Some(Err(reason)) => Some(reason),
            _ => None,
        };
        // The selected light draws under the transform gizmo,
        // whatever the tool and in the read-only Viewer. A
        // spot's cone drag in progress paints its own lines — but
        // a stale or updating frame hides them all, and gizmo_move
        // drops the drag on the same condition, like the gizmo's.
        let light = if !self.overlays_visible || stale_frame || updating {
            None
        } else {
            self.light_view(cx)
        };
        let light_shapes = if stale_frame || updating {
            Vec::new()
        } else {
            match &self.light_drag {
                Some(_) => self.light_drag_paint_list(),
                None => match &light {
                    Some(view) => self.light_paint_list(view),
                    None => Vec::new(),
                },
            }
        };
        let bone_shapes = if !self.overlays_visible || stale_frame || updating {
            Vec::new()
        } else {
            self.bone_paint_list(cx)
        };
        viewport = viewport.child(
            canvas(
                move |rect, window, _| {
                    // refresh() is ignored mid-draw, and the dock's cached
                    // panel would be reused anyway: notify it next frame.
                    if bounds.replace(rect).size != rect.size {
                        window.request_animation_frame();
                    }
                },
                move |rect, _, window, cx| {
                    // Gizmo paths paint after the same layer's text
                    // and quads, so handle lines that run past the
                    // viewport would still land on the hint bar (and the
                    // toolbar) — clip them to the viewport while painting.
                    window.with_content_mask(Some(ContentMask { bounds: rect }), |window| {
                        // Drag movement schedules a window redraw in GPUI. Use
                        // the current pointer so crossing the image edge clears
                        // the marker even while the drag is still active.
                        if !cx.has_active_drag() {
                            object_definition_drag.set(false);
                        }
                        if object_definition_drag.get()
                            && let Some(camera) = drop_camera.as_ref()
                            && let Some(world_point) =
                                drop_point(camera, rect, window.mouse_position())
                        {
                            paint_drop_marker(window, rect, camera, drop_size, world_point);
                        }
                        // Bone lines and the light's thin wire-frame sit under the
                        // transform gizmo's own handles.
                        super::gizmo::paint(&bone_shapes, window, px(super::gizmo::BONE_WIDTH));
                        super::gizmo::paint(&light_shapes, window, px(super::gizmo::LIGHT_WIDTH));
                        super::gizmo::paint(&gizmo_shapes, window, px(2.5))
                    })
                },
            )
            .absolute()
            .size_full(),
        );
        let mut root = div().size_full().flex().flex_col().bg(rgb(0x17191e));
        if let Some(label) = follow_label {
            let stop_session = session_entity.clone();
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(0xd8e6f2))
                    .bg(rgb(0x2c4256))
                    .child(format!("Viewing through {label}"))
                    .child("·")
                    .child(Button::new("follow-stop").label("Stop").small().on_click(
                        move |_, _, cx| {
                            stop_session.update(cx, |session, cx| session.stop_follow_camera(cx));
                        },
                    )),
            );
        }
        root.child(toolbar)
            .child(
                viewport.when(
                    show_progress
                        || preview_failure_visible(stale_frame, updating)
                        || preview_error.is_some(),
                    |view| {
                    // Deferred draws the badge after the gizmo's paths,
                    // so the gizmo can no longer paint over it. The badge has
                    // no mouse handlers, so the viewport keeps its events.
                    view.child(deferred(
                        div()
                            .absolute()
                            .top_2()
                            .right_2()
                            .p_2()
                            .bg(rgb(0x303238))
                            .flex()
                            .items_center()
                            .gap_2()
                            // Non-blocking status: a small spinner beside the
                            // "Updating preview…" text.
                            .when(show_progress && preview_error.is_none(), |row| {
                                row.child(Spinner::new().small())
                            })
                            .child(if let Some(error) = preview_error {
                                if stale_frame {
                                    format!("{error} · showing last frame")
                                } else {
                                    error
                                }
                            } else if preview_failure_visible(stale_frame, updating) {
                                "Preview update failed · showing last frame".to_owned()
                            } else if loading {
                                "Loading Path Trace…".to_owned()
                            } else {
                                "Updating preview…".to_owned()
                            }),
                    ))
                },
                ),
            )
            .child(
                // The gizmo's paths paint after this layer's quads,
                // and its lines are clipped only to the viewport — the
                // hint bar draws deferred on the panel's
                // opaque background, so overlay UI stays readable and
                // above the gizmo. The bar registers no mouse handlers,
                // so the viewport keeps its events.
                deferred(
                    div()
                        .h(px(22.))
                        .px_2()
                        .text_xs()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(rgb(0x9298a5))
                        .bg(rgb(0x17191e))
                        .child(if !self.overlays_visible {
                            "Overlays hidden · click to select · F focus".to_owned()
                        } else {
                            match gizmo_reason {
                                Some(reason) => format!("No gizmo: {reason}"),
                                None if animated => super::gizmo::ANIMATED_BY_TIMELINE.to_owned(),
                                None => {
                                let verb = match self.gizmo_tool {
                                    Tool::None => "W/E/R move/rotate/scale · click to select",
                                    Tool::Move => "Drag to move",
                                    Tool::Rotate => "Drag to rotate",
                                    Tool::Scale => "Drag to scale",
                                };
                                // Use one phrase about the
                                // selected light's drag, only where a
                                // drag can run at all.
                                let kind = light.as_ref().map(|view| view.light.values.kind);
                                let editable = !self
                                    .session
                                    .read(cx)
                                    .document()
                                    .is_read_only();
                                // The drag phrase rides right after the
                                // verb so a narrow panel's ellipsis cuts
                                // the generic keys, not it.
                                let drag_hint = light_drag_hint(kind, editable).unwrap_or("");
                                let snap = if self.snap_enabled { "on" } else { "off" };
                                format!(
                                    "{verb}{drag_hint} · Snap {snap} (Ctrl inverts) · X Local/World · Esc cancel · RMB/Alt+drag orbit · Shift+RMB pan · F focus"
                                )
                                }
                            }
                        }),
                ),
            )
            .into_any_element()
    }
}

impl EditorPanel {
    fn toggle_overlays(&mut self, cx: &mut Context<Self>) {
        self.gizmo_cancel(cx);
        self.gizmo_hover = None;
        self.light_hover = None;
        self.overlays_visible = !self.overlays_visible;
        if let Some(path) = &self.viewport_state_path
            && let Err(error) =
                crate::editor::layout::save_overlays(path, self.kind.name(), self.overlays_visible)
        {
            self.session.update(cx, |session, cx| {
                session.status = format!("Could not save viewport preferences: {error}");
                cx.notify();
            });
        }
        self.session.update(cx, |session, cx| {
            session.send(Command::Overlays(self.overlays_visible), cx)
        });
        cx.notify();
    }

    fn toggle_snap(&mut self, cx: &mut Context<Self>) {
        self.snap_enabled = !self.snap_enabled;
        if let Some(path) = &self.viewport_state_path
            && let Err(error) =
                crate::editor::layout::save_snapping(path, self.kind.name(), self.snap_enabled)
        {
            self.session.update(cx, |session, cx| {
                session.status = format!("Could not save viewport preferences: {error}");
                cx.notify();
            });
        }
        cx.notify();
    }
}

/// Ctrl inverts the persistent snap toggle for one drag.
fn effective_snap(enabled: bool, ctrl: bool) -> bool {
    enabled ^ ctrl
}

/// The Local / World toggle's icon and tooltip follow the space it
/// switches away from — Local shows a box, World the globe — naming the
/// current axes and the X key, like the preview-mode buttons name
/// their mode.
fn gizmo_space_face(world: bool) -> (assets::IconName, &'static str) {
    if world {
        (assets::IconName::Globe, "World axes (X)")
    } else {
        (assets::IconName::Box, "Local axes (X)")
    }
}

/// The hint bar's one phrase about a selected light's
/// drag — only where a drag can run (the Viewer shows its plain lines
/// with no handles). A spot drags its cone, a distant light its aim
/// arrow; point, goniometric and projection lights draw no handle.
fn light_drag_hint(kind: Option<LightKind>, editable: bool) -> Option<&'static str> {
    match (kind, editable) {
        (Some(LightKind::Spot), true) => Some(" · drag the cone to edit"),
        (Some(LightKind::Distant), true) => Some(" · drag the arrow to aim"),
        _ => None,
    }
}

/// The film's aspect frame over the viewport: a translucent dark matte
/// outside the frame and a thin border. Display only — the canvas has no
/// mouse handlers, so picking and the gizmo are unchanged. Through the
/// followed camera the frame can be wider than the viewport, so painting
/// is clipped to the canvas.
fn paint_render_frame(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    aspect: f64,
    through_camera: bool,
) {
    let Some(frame) = film_frame(bounds, aspect, through_camera) else {
        return;
    };
    let dark = rgba(0x00000088);
    let left = f32::from(bounds.origin.x);
    let top = f32::from(bounds.origin.y);
    let right = left + f32::from(bounds.size.width);
    let bottom = top + f32::from(bounds.size.height);
    let frame_left = f32::from(frame.origin.x);
    let frame_top = f32::from(frame.origin.y);
    let frame_right = frame_left + f32::from(frame.size.width);
    let frame_bottom = frame_top + f32::from(frame.size.height);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for rect in [
            // left and right run the full height; top and bottom sit between
            // them so the four never overlap.
            (left, top, frame_left, bottom),
            (frame_right, top, right, bottom),
            (frame_left, top, frame_right, frame_top),
            (frame_left, frame_bottom, frame_right, bottom),
        ] {
            paint_rect(window, rect, dark);
        }
        let mut border = PathBuilder::stroke(px(1.));
        border.move_to(point(px(frame_left), px(frame_top)));
        border.line_to(point(px(frame_right), px(frame_top)));
        border.line_to(point(px(frame_right), px(frame_bottom)));
        border.line_to(point(px(frame_left), px(frame_bottom)));
        border.close();
        if let Ok(border) = border.build() {
            window.paint_path(border, rgba(0xd8dee9cc));
        }
    });
}

fn paint_rect(window: &mut Window, rect: (f32, f32, f32, f32), color: Rgba) {
    let (left, top, right, bottom) = rect;
    if right <= left || bottom <= top {
        return;
    }
    let mut path = PathBuilder::fill();
    path.add_polygon(
        &[
            point(px(left), px(top)),
            point(px(right), px(top)),
            point(px(right), px(bottom)),
            point(px(left), px(bottom)),
        ],
        true,
    );
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_drop_marker(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    camera: &scene_view::ViewerCamera,
    image_size: [u32; 2],
    world_point: [f64; 3],
) {
    let Some((origin, scale)) = image_placement(bounds, image_size) else {
        return;
    };
    let Some([x, y]) = Projector::new(camera, image_size[0], image_size[1])
        .and_then(|projector| projector.project(world_point))
    else {
        return;
    };
    let center = origin + point(px((x * scale) as f32), px((y * scale) as f32));
    let radius = px(8.);
    let mut diamond = PathBuilder::fill();
    diamond.move_to(center - point(px(0.), radius));
    diamond.line_to(center + point(radius, px(0.)));
    diamond.line_to(center + point(px(0.), radius));
    diamond.line_to(center - point(radius, px(0.)));
    diamond.close();
    if let Ok(path) = diamond.build() {
        window.paint_path(path, rgb(0x79e0a0));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FlyClock, FlyKeys, LightKind, debug_flag_enabled, effective_snap, gizmo_space_face,
        light_drag_hint, path_trace_loading, preview_failure_visible, preview_progress_visible,
    };
    use gpui_kit::assets;
    use protocol::view::DisplayMode;
    use std::ffi::OsStr;
    use std::time::{Duration, Instant};

    #[test]
    fn ctrl_temporarily_inverts_the_snap_toggle() {
        assert!(!effective_snap(false, false));
        assert!(effective_snap(false, true));
        assert!(effective_snap(true, false));
        assert!(!effective_snap(true, true));
    }

    #[test]
    fn preview_progress_requires_debug_env_exactly_one() {
        assert!(debug_flag_enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true"), Some("01")] {
            assert!(
                !debug_flag_enabled(value.map(OsStr::new)),
                "{value:?} must not enable debug"
            );
        }
        assert!(preview_progress_visible(true, true, true));
        assert!(!preview_progress_visible(false, true, true));
        assert!(preview_progress_visible(false, false, true));
        assert!(!preview_progress_visible(true, true, false));
        assert!(!preview_progress_visible(false, false, false));
        assert!(path_trace_loading(DisplayMode::PathTrace, None, false));
        assert!(!path_trace_loading(DisplayMode::PathTrace, None, true));
        assert!(!path_trace_loading(DisplayMode::PathTrace, Some(1), false));
        assert!(!path_trace_loading(DisplayMode::Lit, None, false));
    }

    #[test]
    fn a_pending_preview_is_not_reported_as_a_failure() {
        assert!(preview_failure_visible(true, false));
        assert!(!preview_failure_visible(true, true));
        assert!(!preview_failure_visible(false, false));
        assert!(!preview_failure_visible(false, true));
    }

    /// The icon and tooltip follow the space the toggle switches
    /// from — Local shows a box, World the globe — and each names the
    /// current axes with the X key, like the mode buttons name their
    /// mode.
    #[test]
    fn space_toggle_names_the_current_axes_and_the_key() {
        assert_eq!(
            gizmo_space_face(false),
            (assets::IconName::Box, "Local axes (X)")
        );
        assert_eq!(
            gizmo_space_face(true),
            (assets::IconName::Globe, "World axes (X)")
        );
    }

    /// The hint names the drag only for a light with
    /// handles in an editable document — a spot's cone, a distant
    /// light's aim arrow; the Viewer never drags.
    #[test]
    fn the_drag_hint_names_a_light_with_handles_only() {
        assert_eq!(
            light_drag_hint(Some(LightKind::Spot), true),
            Some(" · drag the cone to edit")
        );
        assert_eq!(
            light_drag_hint(Some(LightKind::Distant), true),
            Some(" · drag the arrow to aim")
        );
        assert_eq!(
            light_drag_hint(Some(LightKind::Point), true),
            None,
            "a point light has no handle"
        );
        assert_eq!(
            light_drag_hint(Some(LightKind::Goniometric), true),
            None,
            "goniometric and projection lights draw no handle"
        );
        assert_eq!(
            light_drag_hint(Some(LightKind::Distant), false),
            None,
            "the Viewer never drags"
        );
        assert_eq!(light_drag_hint(None, true), None);
        assert_eq!(light_drag_hint(None, false), None);
    }

    #[test]
    fn fly_keys_track_press_release_and_clear_on_right_button_up() {
        let mut keys = FlyKeys::default();
        keys.key("w", true);
        assert_eq!(keys.movement(), [0., 0., 0.]);
        keys.right_down();
        keys.key("W", true);
        keys.key("d", true);
        assert_eq!(keys.movement(), [1., 0., 1.]);
        keys.key("w", false);
        assert_eq!(keys.movement(), [1., 0., 0.]);
        keys.key("shift", true);
        assert!(keys.faster());
        keys.right_up();
        assert!(!keys.is_down());
        assert_eq!(keys.movement(), [0., 0., 0.]);
        assert!(!keys.faster());
    }

    #[test]
    fn fly_clock_keeps_elapsed_time_across_repeated_keys_until_consumed() {
        let start = Instant::now();
        let mut clock = FlyClock::default();
        clock.start_if_idle(start);
        clock.start_if_idle(start + Duration::from_millis(20));
        assert!((clock.consume(start + Duration::from_millis(50)) - 0.05).abs() < 0.001);
        assert!((clock.consume(start + Duration::from_millis(80)) - 0.03).abs() < 0.001);
    }

    #[test]
    fn gizmo_keys_do_not_dispatch_as_tools_while_flying() {
        let mut keys = FlyKeys::default();
        keys.right_down();
        keys.key("w", true);
        assert!(keys.is_down());
        assert!(!keys.gizmo_shortcuts_allowed());
        assert_eq!(keys.movement(), [0., 0., 1.]);
        keys.right_up();
        assert!(keys.gizmo_shortcuts_allowed());
    }
}
