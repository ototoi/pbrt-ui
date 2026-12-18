//! Inspector form lifetime: forms are keyed by revision and edition so a
//! stale form never submits against a newer project.
mod project;
use crate::backend::{Command, Follow};
use crate::editor::color_dialog::ColourEdit;
use crate::editor::{
    EditorPanel, PanelKind, components, graph_selection, parameter_field, parameter_rows,
    transform_form,
};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
/// Return the where-used row label shared by the Inspector's list and the
/// delete dialog's description.
pub(in crate::editor) use project::reference_label;
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

impl EditorPanel {
    pub(in crate::editor::panels) fn prepare_inspector(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let document = self.session.read(cx).document();
        if !matches!(self.kind, PanelKind::Inspector) || document.project().is_none() {
            self.value_edit = None;
            self.timeline_start_input = None;
            return;
        }
        // The selected timeline clip's start field. Keep the mounted input
        // while its placement and start are unchanged, so typing and focus
        // survive unrelated session updates.
        let selected_start = {
            let session = self.session.read(cx);
            session.selected_timeline_placement.and_then(|id| {
                let timeline = session.animation_timeline.as_ref()?;
                let (track, placement) = timeline.tracks.iter().find_map(|track| {
                    track
                        .placements
                        .iter()
                        .find(|placement| placement.id == id)
                        .map(|placement| (track, placement))
                })?;
                Some((id, placement.start_seconds, track.binding.clone()))
            })
        };
        self.timeline_start_input = match (self.timeline_start_input.take(), selected_start) {
            (Some(existing), Some((placement, start, binding)))
                if existing.placement == placement
                    && existing.binding == binding
                    && (existing.start_seconds - start).abs() < 1e-9 =>
            {
                Some(existing)
            }
            (_, Some((placement, start, binding))) => {
                let initial = format!("{start:.3}");
                let input = cx.new(|cx| InputState::new(window, cx).default_value(initial.clone()));
                let submitted = Rc::new(RefCell::new(None));
                let session = self.session.clone();
                let edit_binding = binding.clone();
                cx.subscribe(&input, {
                    let submitted = submitted.clone();
                    let initial = initial.clone();
                    move |_, input, event: &InputEvent, cx| {
                        if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            return;
                        }
                        let value = input.read(cx).value().trim().to_owned();
                        if submitted.borrow().as_deref() == Some(value.as_str()) {
                            return;
                        }
                        let Some(start) =
                            crate::editor::timeline::edited_start_seconds(&initial, &value)
                        else {
                            return;
                        };
                        *submitted.borrow_mut() = Some(value);
                        let binding = binding.clone();
                        session.update(cx, |session, cx| {
                            session.timeline_operation(
                                serde_json::json!({
                                    "kind": "move_placement",
                                    "placement": placement,
                                    "binding": binding,
                                    "start_seconds": start,
                                }),
                                cx,
                            );
                        });
                    }
                })
                .detach();
                Some(crate::editor::timeline::TimelineStartEdit {
                    placement,
                    binding: edit_binding,
                    start_seconds: start,
                    input,
                })
            }
            _ => None,
        };
        let details = self.session.read(cx).project_inspector.clone();
        let project = details["node"]["project"].clone();
        let project = if project.is_object() {
            project
        } else {
            self.session.read(cx).project_value()
        };

        // The node editor's selected value node: the inline colour page
        // of its owner's parameter — the editor body itself (a
        // Viewer keeps the page; ColourEdit refuses its own edits). The
        // page keys and builds by the LIVE project: the node editor's
        // owner-details ask runs at that same reference, and the
        // Inspector's last item can hold a scene node's older one —
        // a page built on that would refuse its own second edit.
        // Lifecycle: the editor is
        // named by owner and parameter, so an edit's revision refreshes
        // it instead of rebuilding, and it stays mounted while the new
        // owner details travel — typing and focus survive both.
        let target = self.session.read(cx).graph_value();
        let owner_page = target.and_then(|(_, owner, parameter)| {
            // The owner's answer the node editor asked at this very
            // reference; the page keys and builds by the same one.
            let current = self.session.read(cx).project_value();
            let details = self
                .session
                .read(cx)
                .resource_details
                .get(owner)
                .filter(|(read_at, _)| *read_at == current)
                .map(|(_, details)| details.clone())?;
            let row = graph_selection::value_row(&details, parameter)?;
            Some((
                owner.to_owned(),
                parameter.to_owned(),
                current,
                details,
                row,
            ))
        });
        let mounted = self
            .value_edit
            .as_ref()
            .map(|(owner, parameter, _)| (owner.as_str(), parameter.as_str()));
        match graph_selection::value_page_action(
            target.map(|(_, owner, parameter)| (owner, parameter)),
            owner_page.is_some(),
            mounted,
        ) {
            graph_selection::ValuePageAction::Mount => {
                let (owner, parameter, page_project, details, row) =
                    owner_page.expect("mount rides an answered page");
                let target = serde_json::json!({"kind":"resource","id":owner});
                let items = std::rc::Rc::new(details["items"].clone());
                self.value_edit = Some((
                    owner,
                    parameter,
                    cx.new(|cx| {
                        ColourEdit::new(
                            self.session.clone(),
                            target,
                            page_project.clone(),
                            &details,
                            row,
                            items,
                            window,
                            cx,
                        )
                    }),
                ));
            }
            graph_selection::ValuePageAction::Refresh => {
                // The decision sends Refresh only when the mounted
                // editor is this very target's — pin it where the
                // two tuples meet.
                debug_assert_eq!(
                    mounted,
                    owner_page
                        .as_ref()
                        .map(|(owner, parameter, ..)| (owner.as_str(), parameter.as_str())),
                    "refresh keeps the target's own editor mounted"
                );
                let (_, _, page_project, details, row) =
                    owner_page.expect("refresh rides an answered page");
                let scale =
                    parameter_rows::dialog_scale(&parameter_rows::rows(&details["parameters"]));
                let (page_project, row, items) = (
                    page_project.clone(),
                    row.clone(),
                    std::rc::Rc::new(details["items"].clone()),
                );
                if let Some((_, _, edit)) = &self.value_edit {
                    edit.update(cx, |edit, cx| {
                        edit.refresh(&page_project, &row, scale, items, window, cx);
                    });
                }
            }
            // The owner's page details are still in flight for this
            // very target: the mounted editor stays exactly as it is —
            // rebuilding or dropping it would discard the drafts.
            graph_selection::ValuePageAction::Keep => {}
            graph_selection::ValuePageAction::Discard => self.value_edit = None,
        }
        // A Viewer is read-only: drop every edit form so no stale form can
        // submit against it. The value page keeps its editor —
        // ColourEdit refuses its own edits with the Viewer's message.
        if document.is_read_only() {
            self.parameter_forms.clear();
            self.transform_forms.clear();
            self.label_input = None;
            self.timeline_start_input = None;
            return;
        }

        // Parameters: the node or resource itself, then every component
        // that edits another node.
        // A spectrum data resource's page builds none of
        // them — its Inspector shows the read-only summary instead, so
        // its wavelengths/values tables never become fields.
        // The component kind of each parameter target, for friendly labels
        // (the camera's Blur / Focus distance). The node's own target is
        // its entity or configuration; the others name their component.
        let own_kind = details["node"]["data"]["entity"]
            .as_str()
            .or(details["node"]["data"]["configuration"].as_str())
            .or(details["resource"]["kind"].as_str())
            .unwrap_or_default()
            .to_owned();
        let component_kinds: std::collections::HashMap<String, String> =
            details["node"]["components"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|component| {
                    let id = component["parameter_target"]["id"].as_str()?;
                    let kind = component["kind"].as_str()?;
                    Some((id.to_owned(), kind.to_owned()))
                })
                .collect();
        let mut pages: Vec<(Value, Value, String, String)> = Vec::new();
        if details["parameter_target"].is_object()
            && project::item_builds_parameter_rows(&details["item"])
        {
            let edition = details["resource"]["edition"]
                .as_str()
                .or(details["node"]["edition"].as_str())
                .unwrap_or("0")
                .to_owned();
            pages.push((
                details["parameter_target"].clone(),
                details["parameters"].clone(),
                edition,
                own_kind,
            ));
        }
        for (id, page) in details["component_parameters"]
            .as_object()
            .into_iter()
            .flatten()
        {
            pages.push((
                serde_json::json!({"kind":"node","id":id}),
                page.clone(),
                project["revision"].as_str().unwrap_or("0").to_owned(),
                component_kinds.get(id).cloned().unwrap_or_default(),
            ));
        }
        let items = std::rc::Rc::new(details["items"].clone());
        let mut forms = Vec::new();
        for (target, page, edition, kind) in pages {
            let target_id = target["id"].as_str().unwrap_or_default().to_owned();
            // Build one typed field per table row (declared or greyed
            // default) and per declared parameter the table lacks.
            let scale_row = parameter_rows::dialog_scale(&parameter_rows::rows(&page));
            for row in parameter_rows::rows(&page) {
                // The unset state is part of the key: crossing it rebuilds
                // the field so its "not set" placeholder never lingers
                // after a real value (or the other way round).
                let key = format!(
                    "{project}:{target}:{edition}:{}:{}:{}:{}",
                    row.value_type,
                    row.name,
                    row.declared,
                    parameter_rows::is_unset(&row)
                );
                let form_id = format!("parameter:{target_id}:{}", row.name);
                let reset = self
                    .session
                    .update(cx, |session, _| session.edit_feedback.take_reset(&form_id));
                let existing = self
                    .parameter_forms
                    .iter()
                    .find(|(existing, _, _)| existing == &key && !reset)
                    .map(|(_, _, form)| form.clone());
                if existing.is_none() {
                    // A rebuild of a field that was on screen: tell the user
                    // if it overwrote unsent typing.
                    let previous = self
                        .parameter_forms
                        .iter()
                        .find(|(_, _, form)| form.read(cx).form_id() == form_id)
                        .map(|(_, _, form)| form.read(cx).has_unsent_changes(cx));
                    if let Some(modified) = previous {
                        self.session.update(cx, |session, _| {
                            session.edit_feedback.replaced(&form_id, modified && !reset)
                        });
                    }
                }
                let existing = existing.or_else(|| {
                    let form = self
                        .parameter_forms
                        .iter()
                        .find(|(_, _, form)| form.read(cx).form_id() == form_id)
                        .map(|(_, _, form)| form.clone())?;
                    form.update(cx, |form, cx| {
                        form.refresh_texts(
                            &project,
                            &row,
                            scale_row.clone(),
                            items.clone(),
                            window,
                            cx,
                        )
                    })
                    .then_some(form)
                });
                let form = existing.unwrap_or_else(|| {
                    cx.new(|cx| {
                        parameter_field::ParameterField::new(
                            self.session.clone(),
                            target.clone(),
                            project.clone(),
                            &kind,
                            &page,
                            row,
                            items.clone(),
                            window,
                            cx,
                        )
                    })
                });
                forms.push((key, target_id.clone(), form));
            }
        }
        self.parameter_forms = forms;

        // Transform: one local-transform form per node, in the shown mode.
        let mut transforms = Vec::new();
        let node_id = details["node"]["node_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let show_matrix = self.session.read(cx).transform_matrix;
        for component in details["node"]["components"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let local = &component["local"];
            // Camera editability is determined by whether its own Options
            // transform can be represented safely; selection is independent
            // of which Camera is active for rendering.
            let object_editable = matches!(
                details["node"]["object"].as_str(),
                Some("camera" | "group" | "shape" | "light" | "instance")
            );
            let editable = object_editable && component["editable"] != false;
            if component["kind"] != "transform" || !local["matrix"].is_array() || !editable {
                continue;
            }
            let matrix = show_matrix || !local["trs"].is_object();
            let key = format!("{project}:{node_id}:{matrix}:{local}");
            let form_id = format!("transform:{node_id}");
            let reset = self
                .session
                .update(cx, |session, _| session.edit_feedback.take_reset(&form_id));
            if let Some(existing) = self
                .transform_forms
                .iter()
                .find(|(k, _, _)| *k == key && !reset)
            {
                transforms.push(existing.clone());
                continue;
            }
            let previous = self
                .transform_forms
                .iter()
                .find(|(_, id, _)| *id == node_id)
                .map(|(_, _, form)| form.read(cx).has_unsent_changes(cx));
            if let Some(modified) = previous {
                self.session.update(cx, |session, _| {
                    session.edit_feedback.replaced(&form_id, modified && !reset)
                });
            }
            if let Some(form) = self
                .transform_forms
                .iter()
                .find(|(_, id, _)| *id == node_id)
                .map(|(_, _, form)| form.clone())
                && form.update(cx, |form, cx| {
                    form.refresh(&project, local, matrix, window, cx)
                })
            {
                transforms.push((key, node_id.clone(), form));
                continue;
            }
            let form = cx.new(|cx| {
                transform_form::TransformForm::new(
                    self.session.clone(),
                    node_id.clone(),
                    project.clone(),
                    local,
                    matrix,
                    window,
                    cx,
                )
            });
            transforms.push((key, node_id.clone(), form));
        }
        self.transform_forms = transforms;

        // Expression and morph weight sliders: built once per value, applied on release.
        let node = details["node"]["node_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut sliders = Vec::new();
        for component in details["node"]["components"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let controls: Vec<(String, f64, Value)> = match component["kind"].as_str() {
                Some("vrm") => component["expressions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|expression| {
                        let name = expression["name"].as_str()?.to_owned();
                        Some((
                            format!("expression:{name}"),
                            expression["weight"].as_f64().unwrap_or(0.),
                            serde_json::json!({"kind":"set_vrm_expression_weight",
                                "node_id":node,"expression":name}),
                        ))
                    })
                    .collect(),
                Some("morph_weights") => component["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        let index = item["index"].as_u64().unwrap_or(0);
                        (
                            format!("morph:{index}"),
                            item["weight"].as_f64().unwrap_or(0.),
                            serde_json::json!({"kind":"set_morph_weight",
                                "node_id":node,"index":index}),
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            };
            for (control, weight, edit) in controls {
                let key = weight_slider_key(&node, &control, weight);
                if let Some(kept) = self.weight_sliders.iter().find(|(old, _)| *old == key) {
                    sliders.push(kept.clone());
                    continue;
                }
                let slider = cx.new(|_| {
                    gpui_kit::component::slider::SliderState::new()
                        .min(0.)
                        .max(1.)
                        .step(0.01)
                        .default_value(weight as f32)
                });
                let session = self.session.clone();
                cx.subscribe(
                    &slider,
                    move |_, _, event: &gpui_kit::component::slider::SliderEvent, cx| {
                        if matches!(event, gpui_kit::component::slider::SliderEvent::Release(_)) {
                            let mut edit = edit.clone();
                            edit["weight"] =
                                crate::editor::colour_wheel::slider_value(event).into();
                            project::apply(&session, "weight-slider", edit, cx);
                        }
                    },
                )
                .detach();
                sliders.push((key, slider));
            }
        }
        self.weight_sliders = sliders;

        // Animator binding: Enter or blur rebinds; tracks keep their names.
        // An object's Animator may sit on its own group (`node_id`).
        let animator = details["node"]["components"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|component| component["kind"] == "animator")
            .and_then(|component| {
                component["binding"].as_str().zip(
                    component["node_id"]
                        .as_str()
                        .or(details["node"]["node_id"].as_str()),
                )
            })
            .map(|(binding, node)| (binding.to_owned(), node.to_owned()));
        self.animator_input = match animator {
            Some((binding, node)) => {
                let key = format!("{project}:{node}:{binding}");
                match self.animator_input.take().filter(|(old, _)| *old == key) {
                    Some(kept) => Some(kept),
                    None => {
                        let input =
                            cx.new(|cx| InputState::new(window, cx).default_value(&binding));
                        let session = self.session.clone();
                        cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                                return;
                            }
                            let value = input.read(cx).value().trim().to_owned();
                            if value.is_empty() || value == binding {
                                return;
                            }
                            session.update(cx, |session, cx| {
                                let project = session.project_value();
                                session.send(
                                    Command::Apply {
                                        project,
                                        edits: vec![serde_json::json!({"kind":"set_animator",
                                            "node_id":node,"binding":value})],
                                        follow: Follow::Nothing,
                                        form: None,
                                    },
                                    cx,
                                );
                            });
                        })
                        .detach();
                        Some((key, input))
                    }
                }
            }
            None => None,
        };

        // Label: Enter renames the node or resource.
        let label = details["resource"]["label"]
            .as_str()
            .or(details["node"]["label"].as_str())
            .filter(|_| {
                details["resource"].is_object()
                    || (details["node"].is_object() && details["node"]["data"]["kind"] != "scene")
            });
        let key = label.map(|label| {
            format!(
                "{project}:{}:{}:{label}",
                details["node"]["node_id"], details["resource"]["resource_id"]
            )
        });
        let form_id = label_form_id(&details);
        let reset = self
            .session
            .update(cx, |session, _| session.edit_feedback.take_reset(&form_id));
        match (key, label) {
            (Some(key), Some(label)) => {
                if reset || self.label_input.as_ref().map(|(k, _, _)| k) != Some(&key) {
                    if let Some((_, previous, input)) = &self.label_input {
                        let modified = input.read(cx).value() != previous.as_str();
                        self.session.update(cx, |session, _| {
                            session.edit_feedback.replaced(&form_id, modified && !reset)
                        });
                    }
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(label));
                    let session = self.session.clone();
                    let form = form_id.clone();
                    cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                        if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            return;
                        }
                        let value = input.read(cx).value().to_string();
                        session.update(cx, |session, cx| {
                            let details = session.project_inspector.clone();
                            let project = session.project_value();
                            if let Some(edit) = components::rename_edit(&details, &value) {
                                session.edit_feedback.submitted(&form);
                                session.send(
                                    Command::Apply {
                                        project,
                                        edits: vec![edit],
                                        follow: Follow::Nothing,
                                        form: Some(form.clone()),
                                    },
                                    cx,
                                );
                            }
                        });
                    })
                    .detach();
                    self.label_input = Some((key, label.to_owned(), input));
                }
            }
            _ => self.label_input = None,
        }
    }
}

/// The header label's form id: the resource or node it renames.
pub(super) fn label_form_id(details: &Value) -> String {
    let id = details["resource"]["resource_id"]
        .as_str()
        .or(details["node"]["node_id"].as_str())
        .unwrap_or_default();
    format!("label:{id}")
}

impl EditorPanel {
    pub(in crate::editor::panels) fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let document = self.session.read(cx).document();
        let details = if document.project().is_some() {
            self.session.read(cx).project_inspector.clone()
        } else {
            serde_json::json!({"message":"Open a project or a PBRT scene to inspect it"})
        };
        // A node editor's selected value node shows its inline colour
        // page instead of the item target the Inspector last had
        // The page heading shows "owner · parameter", with the colour
        // dialog's content expanded in place.
        let value_target = self
            .session
            .read(cx)
            .graph_value()
            .filter(|_| document.project().is_some())
            .map(|(_, owner, parameter)| (owner.to_owned(), parameter.to_owned()));
        let content = match self.timeline_clip_inspector(cx) {
            Some(page) => page,
            None => match value_target {
                Some((owner, parameter)) => self.value_node_page(&owner, &parameter, cx),
                None => self.project_inspector(&details, document.is_read_only(), cx),
            },
        };
        div()
            .id("inspector-body")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.inspector_scroll)
            .p_3()
            .text_xs()
            .child(content)
            .into_any_element()
    }

    /// The value node's page: the owning resource and its parameter in
    /// the header, the shared colour editor below — the same fields the
    /// row's colour box opens in a popover, writing the owner's
    /// declaration with the existing `colour_edits`. An eta/k value of a
    /// conductor owner also shows the read-only Metal colour row above
    /// the editor, like the material page does before its eta.
    fn value_node_page(&self, owner: &str, parameter: &str, cx: &mut Context<Self>) -> AnyElement {
        let details = {
            let session = self.session.read(cx);
            let project = session.project_value();
            session
                .resource_details
                .get(owner)
                .filter(|(read_at, _)| *read_at == project)
                .map(|(_, details)| details.clone())
                .unwrap_or_default()
        };
        let label = details["resource"]["label"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| owner.chars().take(8).collect());
        // The Metal colour row answers through the conductor role,
        // whichever metal row the page is; it asks by the owner's own eta.
        let target = serde_json::json!({"kind":"resource","id":owner});
        let metal = match details["resource"]["implementation"].as_str() {
            Some("conductor") if matches!(parameter, "eta" | "k") => Some(
                parameter_field::metal_colour_row(&self.session, &target, "eta", cx),
            ),
            Some("coatedconductor") if matches!(parameter, "conductor.eta" | "conductor.k") => {
                Some(parameter_field::metal_colour_row(
                    &self.session,
                    &target,
                    "conductor.eta",
                    cx,
                ))
            }
            _ => None,
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .pb_2()
            .child(Icon::new(assets::IconName::Palette).size(px(18.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(format!("{label} · {parameter}")),
                    )
                    .child(
                        div()
                            .text_color(rgb(0x9098a6))
                            .truncate()
                            .child("spectrum value of the node graph"),
                    ),
            );
        let body = match &self.value_edit {
            Some((_, _, edit)) => div().child(edit.clone()),
            None => div()
                .text_color(rgb(0x9098a6))
                .child("reading the parameter's page…"),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .children(metal)
            .child(body)
            .into_any_element()
    }
}

/// A weight slider's cache key: a new value (an undo, another client) builds
/// a fresh slider at that value.
pub(super) fn weight_slider_key(node: &str, control: &str, weight: f64) -> String {
    format!("{node}:{control}:{weight}")
}
