use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use yaac_core::attention::Mark;
use yaac_core::design::sheet::ButtonVariant;
use yaac_core::design::{control, row, space, text};
use yaac_core::dialog_view::{self, Block, DialogView, DialogWidth, Span};
use yaac_core::settings::preferences::{Choice, ChoiceOption, SettingId};
use yaac_core::settings::{HomeField, InstanceRow, kind_label, providers_view};
use yaac_protocol::{ProviderKind, TargetId};

use super::{
    ModelGuidanceEdit, heading, inline_plate, paragraph, preference_toggle, quiet_setting_action,
    setting_selector, single_line, tip, valid_model_guidance,
};
use crate::anchors::Anchor;
use crate::app::{Action, YaacApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

pub(super) fn show(ui: &mut Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    heading(ui, &p, "Providers", text::TITLE, "settings.title");
    let st = &app.client.state;
    let target = app
        .ui
        .set
        .providers_target
        .clone()
        .filter(|id| st.target(id).is_some())
        .or_else(|| {
            st.targets
                .iter()
                .find(|target| target.connected())
                .or_else(|| st.targets.first())
                .map(|t| t.entry.id.clone())
        });
    let Some(target) = target else {
        ui.add_space(space::XL);
        paragraph(ui, &p, "No target is connected.", text::CAPTION);
        return;
    };
    if st
        .target(&target)
        .is_some_and(|t| t.instance_configs.is_none() && t.connected())
    {
        app.client.list_instances(&target);
        if let Some(record) = app
            .client
            .state
            .targets
            .iter_mut()
            .find(|t| t.entry.id == target)
        {
            record.instance_configs = Some(Vec::new());
        }
    }
    let Some(view) = providers_view(&app.client.state, &target) else {
        return;
    };
    let offline = view.offline_reason();
    let disabled = offline.as_deref();
    let choice = Choice {
        selected: target.to_string(),
        label: view.target_name.clone(),
        options: app
            .client
            .state
            .targets
            .iter()
            .map(|t| ChoiceOption::new(t.entry.id.to_string(), t.entry.name.to_string()))
            .collect(),
    };
    ui.add_space(space::XL);
    section_header(
        ui,
        &p,
        "providerTarget",
        "Connection",
        "Refresh",
        disabled,
        || {
            actions.push(Action::RefreshProviders(target.clone(), None));
        },
    );
    let detail = view
        .offline
        .then_some("Not connected · showing what was last read.");
    let selected = name_slot(ui, &p, "providerTarget", "Target", detail);
    if let Some(id) = setting_selector(
        ui,
        app,
        SettingId::ProviderTarget,
        "Target",
        &choice,
        selected.right(),
        selected.center().y,
        None,
    ) {
        app.ui.set.providers_target = Some(TargetId::new(id));
    }
    if let Some(record) = app.client.state.target(&target) {
        let waiting = app.client.session_discovery_pending(&target);
        if let Some(on) = record.session_discovery {
            let reason = disabled.or(waiting.then_some("Wait for the current change to finish."));
            if toggle_row(
                ui,
                &p,
                "providerDiscovery",
                "Automatic session discovery",
                "Look for sessions started directly in the target’s harnesses.",
                on,
                reason,
            ) {
                actions.push(Action::SessionDiscovery(target.clone(), !on));
            }
        } else if record.connected() {
            paragraph(
                ui,
                &p,
                if waiting {
                    "Reading session discovery…"
                } else {
                    "Session discovery settings require an updated target daemon."
                },
                text::CAPTION,
            );
        }
    }

    ui.add_space(space::XL);
    let ctx = ui.ctx().clone();
    let target_heading = format!("Instances on {}", view.target_name);
    section_header(
        ui,
        &p,
        "providerInstances",
        &target_heading,
        "Add instance",
        disabled.or(view
            .kinds
            .is_empty()
            .then_some("This target has not reported a harness kind.")),
        || {
            app.ui.set.providers_add_open = true;
            request_focus(&ctx, "settings.row.providerKind.choice");
        },
    );
    if app.ui.set.providers_add_open {
        add_instance(
            ui,
            app,
            &target,
            &view.kinds,
            &view.home_kinds,
            disabled,
            actions,
        );
    }
    for (index, item) in view.rows.iter().enumerate() {
        if index > 0 {
            ui.add_space(space::L);
        }
        instance(ui, app, &target, item, disabled, actions);
    }

    for other in app
        .client
        .state
        .targets
        .iter()
        .filter(|row| row.entry.id != target)
    {
        let Some(other_view) = providers_view(&app.client.state, &other.entry.id) else {
            continue;
        };
        let rows = other_view.rows.iter().filter(|row| row.mark != Mark::Done);
        if rows.clone().next().is_none() {
            continue;
        }
        ui.add_space(space::XL);
        heading(
            ui,
            &p,
            &format!("{} · needs attention", other_view.target_name),
            text::SECTION,
            &format!("settings.section.providerAttention.{}", other.entry.id),
        );
        ui.add_space(space::S);
        for item in rows {
            name_slot(
                ui,
                &p,
                &format!("providerAttention.{}.{}", other.entry.id, item.instance),
                &item.name,
                Some(&item.status),
            );
        }
    }

    if let Some(confirm) = app.client.state.home_confirm.clone() {
        let mut dialog =
            DialogView::new("providerHome", "Change harness home?", DialogWidth::Confirm);
        dialog.body.push(Block::Prose {
            spans: vec![Span {
                text: confirm.text(),
                bold: false,
            }],
        });
        let reason = providers_view(&app.client.state, &confirm.target).map_or_else(
            || Some("The target is no longer configured.".into()),
            |view| view.offline_reason(),
        );
        dialog.actions.push(
            dialog_view::Action::primary("change", "Change home")
                .explicit(true)
                .disabled(reason),
        );
        let mut cancel = dialog_view::Action::cancel();
        cancel.label = "Keep current".into();
        dialog.actions.push(cancel);
        for event in ux_dialog::show(ui.ctx(), &p, &dialog) {
            if let ux_dialog::Event::Action(id) = event {
                actions.push(if id == "change" {
                    Action::ConfirmInstanceHome
                } else {
                    Action::CancelInstanceHome
                });
            }
        }
    }
}

fn row_rect(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

fn button_width(ui: &Ui, label: &str) -> f32 {
    ux::button_size(
        ui,
        &ux::ButtonText {
            variant: ButtonVariant::Quiet,
            label,
            hint: None,
        },
    )
    .x
}

fn section_header(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    title: &str,
    action: &str,
    disabled: Option<&str>,
    activate: impl FnOnce(),
) {
    let rect = row_rect(ui, row::ONE);
    let width = button_width(ui, action);
    let button = rect.with_min_x(rect.right() - width);
    let title_rect = rect.with_max_x(button.left() - space::L);
    let ink = single_line(ui, title_rect, title, text::SECTION, p.text, false);
    ux_side::record_visible(
        ui,
        format!("settings.section.{id}"),
        Anchor {
            visual: title_rect,
            hit: None,
            text: Some(ink),
        },
    );
    if quiet_setting_action(
        ui,
        p,
        button,
        &format!("settings.section.{id}.action"),
        action,
        action,
        disabled,
    ) {
        activate();
    }
    ui.add_space(space::S);
}

fn label(ui: &Ui, p: &Palette, rect: Rect, id: &str, name: &str, detail: Option<&str>, bold: bool) {
    let h = text::UI.line + detail.map_or(0.0, |_| text::CAPTION.line);
    let title = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - h / 2.0),
        vec2(rect.width(), text::UI.line),
    );
    let ink = single_line(
        ui,
        title,
        name,
        if bold { text::ROW_TITLE } else { text::UI },
        p.text,
        false,
    );
    let response = ui.interact(
        title,
        Id::unique((id, "name")),
        if bold {
            Sense::focusable_noninteractive()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Label, true, name);
        info.hint_text = detail.map(str::to_owned);
        info
    });
    ux_side::record_visible(
        ui,
        format!("settings.row.{id}"),
        Anchor {
            visual: rect,
            hit: None,
            text: Some(ink),
        },
    );
    if let Some(detail) = detail {
        let caption =
            Rect::from_min_size(title.left_bottom(), vec2(title.width(), text::CAPTION.line));
        let ink = single_line(ui, caption, detail, text::CAPTION, p.text2, false);
        ui.interact(caption, Id::unique((id, "caption")), Sense::hover())
            .on_hover_text(detail);
        if response.has_focus() {
            tip(
                ui,
                p,
                &response,
                &format!("settings.row.{id}"),
                detail,
                true,
            );
        }
        ux_side::record_visible(
            ui,
            format!("settings.row.{id}.caption"),
            Anchor {
                visual: caption,
                hit: None,
                text: Some(ink),
            },
        );
    }
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
}

fn name_slot(ui: &mut Ui, p: &Palette, id: &str, name: &str, detail: Option<&str>) -> Rect {
    let rect = row_rect(ui, if detail.is_some() { row::TWO } else { row::ONE });
    let name_rect =
        rect.with_max_x(rect.right() - yaac_core::design::settings::CHOICE_MAX - space::L);
    label(ui, p, name_rect, id, name, detail, false);
    rect
}

fn toggle_row(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    name: &str,
    detail: &str,
    on: bool,
    disabled: Option<&str>,
) -> bool {
    let rect = row_rect(ui, row::TWO);
    label(
        ui,
        p,
        rect.with_max_x(rect.right() - control::TOGGLE_W - space::L),
        id,
        name,
        Some(detail),
        false,
    );
    preference_toggle(
        ui,
        p,
        name,
        &format!("settings.row.{id}.toggle"),
        rect.right(),
        rect.center().y,
        on,
        disabled,
        None,
    )
    .clicked()
}

fn slot(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    id: &str,
    name: &str,
    explicit: bool,
    disabled: Option<&str>,
) -> bool {
    super::guard_explicit(ui, id, explicit);
    quiet_setting_action(ui, p, rect, id, name, name, disabled)
}

fn instance(
    ui: &mut Ui,
    app: &mut YaacApp,
    target: &TargetId,
    item: &InstanceRow,
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let p = app.p;
    let id = format!("provider.{}.{}", target, item.instance);
    let buttons = [
        ("refresh", "Refresh"),
        ("edit", "Edit"),
        ("remove", "Remove"),
    ];
    let widths = buttons.map(|(_, label)| button_width(ui, label));
    let status_width = ux_side::width(ui, "Not signed in", ux::font(text::UI));
    let cluster_w = widths.iter().sum::<f32>() + control::TOGGLE_W + status_width + space::L * 3.0;
    let stacked = ui.available_width() - cluster_w < yaac_core::design::settings::NAME_COLUMN_MIN;
    let full = row_rect(
        ui,
        if stacked {
            row::TWO + row::ONE
        } else {
            row::TWO
        },
    );
    let first = full.with_max_y(full.top() + row::TWO);
    let y = if stacked {
        full.bottom() - row::ONE / 2.0
    } else {
        first.center().y
    };
    let action_right = full.right() - control::TOGGLE_W - space::L;
    let actions_left = action_right - widths.iter().sum::<f32>();
    let status_right = if stacked {
        full.right()
    } else {
        actions_left - space::L
    };
    label(
        ui,
        &p,
        first.with_max_x(status_right - status_width - space::L),
        &id,
        &item.name,
        Some(&item.caption()),
        true,
    );
    let status_y = if stacked {
        first.top() + row::PAD_Y + text::UI.line / 2.0
    } else {
        first.center().y
    };
    let rect = Rect::from_center_size(
        pos2(status_right - status_width / 2.0, status_y),
        vec2(status_width, text::UI.line),
    );
    let status = single_line(ui, rect, item.status_phrase(), text::UI, p.text2, true);
    ux_side::record_visible(
        ui,
        format!("settings.row.{id}.status"),
        Anchor {
            visual: rect,
            hit: None,
            text: Some(status),
        },
    );
    if preference_toggle(
        ui,
        &p,
        &item.name,
        &format!("settings.row.{id}.toggle"),
        full.right(),
        y,
        item.enabled,
        disabled,
        None,
    )
    .clicked()
    {
        actions.push(Action::InstanceEnabled(
            target.clone(),
            item.instance.clone(),
            !item.enabled,
        ));
    }
    let mut x = actions_left;
    for ((key, label), width) in buttons.into_iter().zip(widths) {
        let rect = Rect::from_min_size(
            pos2(x, y - control::HEIGHT / 2.0),
            vec2(width, control::HEIGHT),
        );
        x += width;
        if key != "refresh" && !item.editable {
            continue;
        }
        let action_id = format!("settings.row.{id}.action.{key}");
        if slot(ui, &p, rect, &action_id, label, key == "remove", disabled) {
            match key {
                "edit" => {
                    app.ui.set.edit = Some((
                        target.clone(),
                        item.instance.clone(),
                        item.config_name.clone(),
                        item.socket.clone().unwrap_or_default(),
                    ));
                    request_field(ui.ctx(), "editInstance", "name");
                }
                "remove" => actions.push(Action::RemoveInstance(
                    target.clone(),
                    item.instance.clone(),
                )),
                _ => actions.push(Action::RefreshProviders(
                    target.clone(),
                    Some(item.instance.clone()),
                )),
            }
        }
    }
    let indent = ui.spacing().indent;
    ui.spacing_mut().indent = space::L;
    ui.indent(&id, |ui| {
        if let Some(home) = &item.home {
            harness_home(ui, app, target, item, home, &id, disabled, actions);
        }
        if let Some((t, i, name, socket)) = &mut app.ui.set.edit
            && t == target
            && i == &item.instance
        {
            let done = form(ui, &p, "editInstance", "Edit instance", |ui, p| {
                field(ui, p, "editInstance", "name", "Name", name, "Optional");
                field(
                    ui,
                    p,
                    "editInstance",
                    "socket",
                    "Socket",
                    socket,
                    "/path/to/control.sock",
                );
                let picked = form_actions(ui, p, "editInstance", "Save", disabled, false);
                if picked == Some("submit") {
                    actions.push(Action::UpdateInstance(
                        t.clone(),
                        i.clone(),
                        name.clone(),
                        socket.clone(),
                    ));
                }
                picked.is_some()
            });
            if done {
                app.ui.set.edit = None;
                ui.memory_mut(|memory| {
                    memory.request_focus(Id::unique(format!("settings.row.{id}.action.edit")))
                });
            }
        }

        if toggle_row(
            ui,
            &p,
            &format!("{id}.tools"),
            "Offer YAAC tools outside YAAC",
            "Edits this harness’s own configuration.",
            item.outside_tools,
            disabled,
        ) {
            actions.push(Action::OutsideTools(
                target.clone(),
                item.instance.clone(),
                !item.outside_tools,
            ));
        }
        if let Some(trusted) = item.trust_folders
            && toggle_row(
                ui,
                &p,
                &format!("{id}.trust"),
                "Trust folders YAAC works in",
                "Trust project folders when YAAC starts a thread there.",
                trusted,
                disabled,
            )
        {
            actions.push(Action::TrustFolders(
                target.clone(),
                item.instance.clone(),
                !trusted,
            ));
        }
        model_guidance(ui, app, target, item, &id, disabled, actions);
    });
    ui.spacing_mut().indent = indent;
}

fn harness_home(
    ui: &mut Ui,
    app: &mut YaacApp,
    target: &TargetId,
    item: &InstanceRow,
    home: &HomeField,
    id: &str,
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let p = app.p;
    let rect = row_rect(ui, row::TWO);
    let width = button_width(ui, "Change");
    let button = Rect::from_center_size(
        pos2(rect.right() - width / 2.0, rect.center().y),
        vec2(width, control::HEIGHT),
    );
    let path = home
        .set
        .as_deref()
        .or(home.effective.as_deref())
        .unwrap_or("Harness default");
    label(
        ui,
        &p,
        rect.with_max_x(button.left() - space::L),
        &format!("{id}.home"),
        "Harness home",
        Some(path),
        false,
    );
    let change = format!("settings.row.{id}.home.action.change");
    if slot(ui, &p, button, &change, "Change", false, disabled) {
        app.ui.set.home_edit = Some((
            target.clone(),
            item.instance.clone(),
            home.set.clone().unwrap_or_default(),
        ));
        request_field(ui.ctx(), "providerHome", "path");
    }
    if let Some((t, i, path)) = &mut app.ui.set.home_edit
        && t == target
        && i == &item.instance
    {
        let done = form(ui, &p, "providerHome", "Change harness home", |ui, p| {
            field(
                ui,
                p,
                "providerHome",
                "path",
                "Home",
                path,
                &home.placeholder(),
            );
            let picked = form_actions(ui, p, "providerHome", "Save", disabled, home.set.is_some());
            if matches!(picked, Some("submit" | "default")) {
                let next = if picked == Some("default") {
                    String::new()
                } else {
                    path.trim().to_owned()
                };
                actions.push(Action::InstanceHome(t.clone(), i.clone(), next));
            }
            picked.is_some()
        });
        if done {
            app.ui.set.home_edit = None;
            ui.memory_mut(|memory| memory.request_focus(Id::unique(change)));
        }
    }
}

fn model_guidance(
    ui: &mut Ui,
    app: &mut YaacApp,
    target: &TargetId,
    item: &InstanceRow,
    id: &str,
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    if item.model_guidance.is_empty() {
        return;
    }
    let p = app.p;
    let key = (target.clone(), item.instance.clone());
    let expanded = app.ui.set.model_guidance_panel.as_ref() == Some(&key);
    let rect = row_rect(ui, row::ONE);
    let anchor = format!("settings.row.{id}.modelGuidance");
    let response = ui.interact(rect, Id::unique(&anchor), Sense::click());
    let state = ux_side::state(&response, &anchor);
    ux::row_back(ui.painter(), &p, rect, state);
    let count = item.model_guidance.len();
    let disclosure = format!(
        "Model guidance · {count} {}",
        if count == 1 { "model" } else { "models" }
    );
    let verb = if expanded { "Hide" } else { "Show" };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{verb} {disclosure}"))
    });
    let ink = single_line(
        ui,
        rect.shrink2(vec2(space::S, 0.0)),
        &disclosure,
        text::UI,
        p.text,
        false,
    );
    single_line(
        ui,
        rect.shrink2(vec2(space::S, 0.0)),
        verb,
        text::UI,
        p.text,
        true,
    );
    ux::row_front(ui.painter(), &p, rect, state);
    ux_side::record_visible(
        ui,
        anchor,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: Some(ink),
        },
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if response.clicked() {
        app.ui.set.model_guidance_panel = (!expanded).then_some(key);
        app.ui.set.model_guidance_edit = None;
    }
    if !expanded {
        return;
    }
    for model in &item.model_guidance {
        let base = format!("{id}.model.{}", model.id);
        let rect = row_rect(
            ui,
            if model.guidance_editable {
                row::TWO
            } else {
                row::ONE
            },
        );
        let editing = app
            .ui
            .set
            .model_guidance_edit
            .as_ref()
            .is_some_and(|draft| draft.matches(target, &item.instance, model));
        let mut right = rect.right() - control::TOGGLE_W - space::L;
        for (key, label, exists) in [
            ("reset", "Reset to generated", model.custom()),
            ("edit", "Edit", model.guidance_editable),
        ] {
            let width = button_width(ui, label);
            let button = Rect::from_min_size(
                pos2(right - width, rect.center().y - control::HEIGHT / 2.0),
                vec2(width, control::HEIGHT),
            );
            right -= width;
            if !editing
                && exists
                && slot(
                    ui,
                    &p,
                    button,
                    &format!("settings.row.{base}.action.{key}"),
                    label,
                    key == "reset",
                    disabled,
                )
            {
                if key == "reset" {
                    actions.push(Action::ModelBestUse(
                        target.clone(),
                        item.instance.clone(),
                        model.id.clone(),
                        model.specific.clone(),
                        None,
                    ));
                } else {
                    app.ui.set.model_guidance_edit =
                        Some(ModelGuidanceEdit::new(target, &item.instance, model));
                    request_field(ui.ctx(), "modelGuidance", "guidance");
                }
            }
        }
        let detail = model.caption();
        label(
            ui,
            &p,
            rect.with_max_x(right - space::L),
            &base,
            &model.name,
            (!detail.is_empty()).then_some(detail.as_str()),
            true,
        );
        if let Some(on) = model.enabled
            && preference_toggle(
                ui,
                &p,
                &model.name,
                &format!("settings.row.{base}.toggle"),
                rect.right(),
                rect.center().y,
                on,
                disabled,
                None,
            )
            .clicked()
        {
            actions.push(Action::ModelEnabled(
                target.clone(),
                item.instance.clone(),
                model.id.clone(),
                !on,
            ));
        }
        if editing && let Some(edit) = &mut app.ui.set.model_guidance_edit {
            let done = form(ui, &p, "modelGuidance", "Edit model guidance", |ui, p| {
                ui.add_space(space::L);
                paragraph(ui, p, "Best used as", text::CAPTION);
                ui.add_space(space::LABEL_GAP);
                super::auxiliary::multiline(
                    ui,
                    p,
                    "settings.flow.modelGuidance.field.guidance",
                    "Best used as",
                    &mut edit.text,
                    "",
                    4,
                );
                let reason = disabled.or((!valid_model_guidance(&edit.text))
                    .then_some("Enter model guidance within the allowed length."));
                let picked = form_actions(ui, p, "modelGuidance", "Save", reason, false);
                if picked == Some("submit") {
                    actions.push(Action::ModelBestUse(
                        target.clone(),
                        item.instance.clone(),
                        model.id.clone(),
                        model.specific.clone(),
                        Some(edit.text.trim().to_owned()),
                    ));
                }
                picked.is_some()
            });
            if done {
                app.ui.set.model_guidance_edit = None;
                ui.memory_mut(|memory| {
                    memory.request_focus(Id::unique(format!("settings.row.{base}.action.edit")))
                });
            }
        }
    }
}

fn add_instance(
    ui: &mut Ui,
    app: &mut YaacApp,
    target: &TargetId,
    kinds: &[ProviderKind],
    home_kinds: &[ProviderKind],
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let p = app.p;
    if app
        .ui
        .set
        .add_kind
        .as_ref()
        .is_none_or(|kind| !kinds.contains(kind))
    {
        app.ui.set.add_kind = kinds.first().cloned();
    }
    let done = form(ui, &p, "addInstance", "Add instance", |ui, p| {
        let options: Vec<_> = kinds
            .iter()
            .map(|kind| ChoiceOption::new(kind.to_string(), kind_label(&app.client.state, kind)))
            .collect();
        let selected = app
            .ui
            .set
            .add_kind
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let label = options
            .iter()
            .find(|row| row.id == selected)
            .map_or("Choose a kind", |row| &row.label)
            .to_owned();
        let rect = name_slot(ui, p, "providerKind", "Kind", None);
        if let Some(picked) = setting_selector(
            ui,
            app,
            SettingId::ProviderKind,
            "Kind",
            &Choice {
                selected,
                label,
                options,
            },
            rect.right(),
            rect.center().y,
            None,
        ) {
            app.ui.set.add_kind = kinds.iter().find(|kind| kind.as_str() == picked).cloned();
        }
        let s = &mut app.ui.set;
        field(
            ui,
            p,
            "addInstance",
            "name",
            "Name",
            &mut s.add_name,
            "Optional",
        );
        field(
            ui,
            p,
            "addInstance",
            "socket",
            "Socket",
            &mut s.add_socket,
            "/path/to/control.sock",
        );
        let show_home = s
            .add_kind
            .as_ref()
            .is_some_and(|kind| home_kinds.contains(kind));
        if show_home {
            field(
                ui,
                p,
                "addInstance",
                "home",
                "Harness home",
                &mut s.add_home,
                "Optional",
            );
        }
        let home = if show_home {
            s.add_home.trim().to_owned()
        } else {
            String::new()
        };
        let reason = (s.add_kind.is_none()
            || (s.add_name.trim().is_empty() && s.add_socket.trim().is_empty() && home.is_empty()))
        .then_some("Choose a kind and enter a name, socket, or harness home.");
        let picked = form_actions(ui, p, "addInstance", "Add", disabled.or(reason), false);
        if picked == Some("submit")
            && let Some(kind) = s.add_kind.clone()
        {
            actions.push(Action::AddInstance(
                target.clone(),
                kind,
                std::mem::take(&mut s.add_name),
                std::mem::take(&mut s.add_socket),
                home,
            ));
            s.add_home.clear();
        }
        picked.is_some()
    });
    if done {
        app.ui.set.providers_add_open = false;
        ui.memory_mut(|memory| {
            memory.request_focus(Id::unique("settings.section.providerInstances.action"))
        });
    }
}

fn form(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    name: &str,
    body: impl FnOnce(&mut Ui, &Palette) -> bool,
) -> bool {
    ui.add_space(space::L);
    let plate = inline_plate(ui, p, &format!("settings.flow.{id}"), name, body);
    plate.inner
        || (!egui::Popup::is_any_open(ui.ctx()) && super::hubs::escape(ui, plate.response.rect))
}

fn field_id(form: &str, id: &str) -> String {
    format!("settings.flow.{form}.field.{id}")
}

fn request_field(ctx: &egui::Context, form: &str, field: &str) {
    request_focus(ctx, &field_id(form, field));
}

fn request_focus(ctx: &egui::Context, id: &str) {
    ctx.input_mut(|input| {
        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
    });
    ctx.memory_mut(|memory| memory.request_focus(Id::unique(id)));
}

fn field(
    ui: &mut Ui,
    p: &Palette,
    form: &str,
    id: &str,
    name: &str,
    value: &mut String,
    placeholder: &str,
) {
    ui.add_space(space::L);
    paragraph(ui, p, name, text::CAPTION);
    ui.add_space(space::LABEL_GAP);
    let rect = row_rect(ui, control::HEIGHT);
    let name_id = field_id(form, id);
    let widget = Id::unique(&name_id);
    let hover = ui.interact(rect, widget.with("plate"), Sense::hover());
    let mut state = ux_side::state(&hover, &name_id);
    state.focused |= ui.memory(|memory| memory.has_focus(widget));
    let response = ux_dialog::edit_text(ui, p, rect, widget, value, placeholder, 1, state);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    ux_side::record_visible(
        ui,
        name_id,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: None,
        },
    );
}

fn form_actions(
    ui: &mut Ui,
    p: &Palette,
    form: &str,
    label: &str,
    reason: Option<&str>,
    default: bool,
) -> Option<&'static str> {
    ui.add_space(space::XL);
    ui.horizontal(|ui| {
        let mut action = None;
        let button = ux::ButtonText {
            variant: ButtonVariant::Primary,
            label,
            hint: None,
        };
        let (rect, _) = ui.allocate_exact_size(ux::button_size(ui, &button), Sense::hover());
        let id = format!("settings.flow.{form}.action.submit");
        let response = ui.interact(
            rect,
            Id::unique(&id),
            if reason.is_none() {
                Sense::click()
            } else {
                Sense::focusable_noninteractive()
            },
        );
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Button, reason.is_none(), label);
            info.hint_text = reason.map(str::to_owned);
            info
        });
        let mut state = ux_side::state(&response, &id);
        state.disabled |= reason.is_some();
        ux_side::record_visible(ui, &id, ux::paint_button(ui, p, rect, state, &button));
        if let Some(why) = reason {
            tip(ui, p, &response, &id, why, state.focused);
        }
        if response.clicked() {
            action = Some("submit");
        }
        for (key, label) in [("default", "Use default"), ("cancel", "Cancel")] {
            if key == "default" && !default {
                continue;
            }
            let (rect, _) = ui.allocate_exact_size(
                vec2(button_width(ui, label), control::HEIGHT),
                Sense::hover(),
            );
            if slot(
                ui,
                p,
                rect,
                &format!("settings.flow.{form}.action.{key}"),
                label,
                false,
                if key == "default" { reason } else { None },
            ) {
                action = Some(key);
            }
        }
        action
    })
    .inner
}
