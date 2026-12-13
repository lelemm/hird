use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use hird_core::attention::Mark;
use hird_core::design::sheet::ButtonVariant;
use hird_core::design::{control, row, space, text};
use hird_core::settings::preferences::{Choice, ChoiceOption, SettingId};
use hird_core::settings::{self as shared, HomeField, InstanceRow, kind_label, providers_view};
use hird_protocol::{ProviderKind, TargetId};

use super::{
    ModelGuidanceEdit, heading, inline_plate, paragraph, preference_toggle, quiet_setting_action,
    setting_selector, single_line, tip, valid_model_guidance,
};
use crate::anchors::Anchor;
use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

pub(super) fn show(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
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
        shared::PROVIDER_CONNECTION,
        "Refresh",
        disabled,
        || {
            actions.push(Action::RefreshProviders(target.clone(), None));
        },
    );
    let detail = view
        .offline
        .then_some(shared::PROVIDER_OFFLINE_CAPTION);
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
            let reason = disabled.or(waiting.then_some(shared::PROVIDER_DISCOVERY_PENDING));
            if toggle_row(
                ui,
                &p,
                "providerDiscovery",
                shared::PROVIDER_DISCOVERY,
                shared::PROVIDER_DISCOVERY_CAPTION,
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
                    shared::PROVIDER_DISCOVERY_LOADING
                } else {
                    shared::PROVIDER_DISCOVERY_UNAVAILABLE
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
        shared::ADD_PROVIDER_INSTANCE,
        disabled.or(view
            .kinds
            .is_empty()
            .then_some(shared::NO_PROVIDER_KIND)),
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
            &shared::provider_attention_title(&other_view.target_name),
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

    if let Some(confirm) = app.client.state.maintain_confirm.clone() {
        let reason = providers_view(&app.client.state, &confirm.target).map_or_else(
            || Some("The target is no longer configured.".into()),
            |view| view.offline_reason(),
        );
        for event in ux_dialog::show(ui.ctx(), &p, &confirm.dialog(reason)) {
            if let ux_dialog::Event::Action(id) = event {
                actions.push(if id == "confirm" {
                    Action::ConfirmMaintenance
                } else {
                    Action::CancelMaintenance
                });
            }
        }
    }
    if let Some(confirm) = app.client.state.home_confirm.clone() {
        let reason = providers_view(&app.client.state, &confirm.target).map_or_else(
            || Some("The target is no longer configured.".into()),
            |view| view.offline_reason(),
        );
        for event in ux_dialog::show(ui.ctx(), &p, &confirm.dialog(reason)) {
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
        rect.with_max_x(rect.right() - hird_core::design::settings::PROVIDER_FORM.choice_name_reserve);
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
    app: &mut HirdApp,
    target: &TargetId,
    item: &InstanceRow,
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let p = app.p;
    let id = format!("provider.{}.{}", target, item.instance);
    let buttons = shared::PROVIDER_INSTANCE_CONTROLS;
    let widths = buttons.map(|(_, label)| button_width(ui, label));
    let status_width = ux_side::width(ui, "Not signed in", ux::font(text::UI));
    let cluster_w = widths.iter().sum::<f32>() + control::TOGGLE_W + status_width + space::L * 3.0;
    let stacked = ui.available_width() - cluster_w < hird_core::design::settings::NAME_COLUMN_MIN;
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
        maintenance(ui, app, target, item, &id, disabled, actions);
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
            shared::PROVIDER_TOOLS,
            shared::PROVIDER_TOOLS_CAPTION,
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
                shared::PROVIDER_TRUST,
                shared::PROVIDER_TRUST_CAPTION,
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
        if let Some(resume) = item.resume_at_limit
            && toggle_row(
                ui,
                &p,
                &format!("{id}.limit"),
                shared::PROVIDER_LIMIT,
                shared::PROVIDER_LIMIT_CAPTION,
                resume,
                disabled,
            )
        {
            actions.push(Action::ResumeAtLimit(
                target.clone(),
                item.instance.clone(),
                !resume,
            ));
        }
        model_guidance(ui, app, target, item, &id, disabled, actions);
    });
    ui.spacing_mut().indent = indent;
}

/// Sign in, update, restart the daemon (P633): one row per offer, then the last outcome with
/// what it needs from the user (the sign-in page, its code).
fn maintenance(
    ui: &mut Ui,
    app: &mut HirdApp,
    target: &TargetId,
    item: &InstanceRow,
    id: &str,
    disabled: Option<&str>,
    actions: &mut Vec<Action>,
) {
    use hird_core::settings::maintenance::{self as maint, OutcomeTone};
    let p = app.p;
    for offer in &item.offers {
        let key = maint::action_key(&offer.action);
        let rect = row_rect(ui, row::ONE);
        let width = button_width(ui, &offer.label);
        let button = Rect::from_center_size(
            pos2(rect.right() - width / 2.0, rect.center().y),
            vec2(width, control::HEIGHT),
        );
        label(ui, &p, rect.with_max_x(button.left() - space::L), &format!("{id}.maintain.{key}"), &offer.line, None, false);
        let anchor = format!("settings.row.{id}.maintain.{key}.action");
        if slot(ui, &p, button, &anchor, &offer.label, false, disabled) {
            actions.push(Action::Maintain(target.clone(), item.instance.clone(), offer.action.clone()));
        }
    }
    // One line, or one per step of an update (P674); the buttons follow the last.
    for (index, line) in item.outcome.iter().enumerate() {
        let ink = match line.tone {
            OutcomeTone::Muted => p.text2,
            OutcomeTone::Done => p.done,
            OutcomeTone::Warning => p.needs,
            OutcomeTone::Failure => p.failed,
        };
        ui.add_space(space::S);
        let response = ui.add(
            egui::Label::new(egui::RichText::new(&line.text).font(ux::font(text::UI)).color(ink)).wrap(),
        );
        let suffix = if index == 0 { String::new() } else { format!(".{index}") };
        ux_side::record_visible(
            ui,
            format!("settings.row.{id}.maintenance{suffix}"),
            Anchor { visual: response.rect, hit: None, text: Some(response.rect) },
        );
        if let Some(detail) = &line.detail {
            paragraph(ui, &p, detail, text::CAPTION);
        }
    }
    let Some(outcome) = item.outcome.last() else {
        return;
    };
    let mut buttons: Vec<(&str, String)> = Vec::new();
    if let Some(wait) = &outcome.sign_in {
        if wait.url.is_some() {
            buttons.push(("open", maint::OPEN_PAGE.to_owned()));
        }
        if wait.user_code.is_some() {
            buttons.push(("copy", "Copy code".to_owned()));
        }
    }
    if !item.offers.is_empty() || outcome.sign_in.is_some() {
        buttons.push(("dismiss", "Clear".to_owned()));
    }
    if !buttons.is_empty() {
        ui.add_space(space::S);
        let picked = ui
            .horizontal(|ui| {
                let mut picked = None;
                for (key, text) in &buttons {
                    let (rect, _) = ui.allocate_exact_size(vec2(button_width(ui, text), control::HEIGHT), Sense::hover());
                    let reason = if *key == "dismiss" { None } else { disabled };
                    if slot(ui, &p, rect, &format!("settings.row.{id}.maintenance.action.{key}"), text, false, reason) {
                        picked = Some(*key);
                    }
                }
                picked
            })
            .inner;
        match (picked, &outcome.sign_in) {
            (Some("open"), Some(wait)) => {
                if let Some(url) = &wait.url {
                    actions.push(Action::OpenUrl(url.clone()));
                }
            }
            (Some("copy"), Some(wait)) => {
                if let Some(code) = &wait.user_code {
                    ui.ctx().copy_text(code.clone());
                }
            }
            (Some("dismiss"), _) => {
                actions.push(Action::DismissMaintenance(target.clone(), item.instance.clone()));
            }
            _ => {}
        }
    }
    if item.wants_code {
        let slot_key = (target.clone(), item.instance.clone());
        // Each instance has its own draft: another instance's row leaves it alone.
        let mut code = app.ui.set.sign_in_code.remove(&slot_key).map(|c| c.0).unwrap_or_default();
        field_with(ui, &p, "signInCode", &format!("{}.{}", target, item.instance), maint::CODE_LABEL, &mut code, maint::CODE_PLACEHOLDER, true);
        ui.add_space(space::S);
        let width = button_width(ui, maint::SEND_CODE);
        let (rect, _) = ui.allocate_exact_size(vec2(width, control::HEIGHT), Sense::hover());
        let reason = disabled.or(code.trim().is_empty().then_some("Paste the code first."));
        if slot(ui, &p, rect, &format!("settings.row.{id}.signInCode.action.send"), maint::SEND_CODE, false, reason) {
            actions.push(Action::SignInCode(target.clone(), item.instance.clone(), crate::app::SecretCode(std::mem::take(&mut code))));
        }
        // Kept only while the field is open; cleared once sent.
        if !code.is_empty() {
            app.ui.set.sign_in_code.insert(slot_key, crate::app::SecretCode(code));
        }
    } else {
        app.ui.set.sign_in_code.remove(&(target.clone(), item.instance.clone()));
    }
}

fn harness_home(
    ui: &mut Ui,
    app: &mut HirdApp,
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
    let path = home.display_path();
    label(
        ui,
        &p,
        rect.with_max_x(button.left() - space::L),
        &format!("{id}.home"),
        shared::PROVIDER_HOME,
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
    app: &mut HirdApp,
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
    let disclosure = shared::provider_guidance_label(item.model_guidance.len());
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
    app: &mut HirdApp,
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
    let done = form(ui, &p, "addInstance", shared::ADD_PROVIDER_INSTANCE, |ui, p| {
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
            .map_or(shared::PROVIDER_KIND_FIELD.placeholder, |row| &row.label)
            .to_owned();
        let rect = name_slot(ui, p, "providerKind", shared::PROVIDER_KIND_FIELD.label, None);
        if let Some(picked) = setting_selector(
            ui,
            app,
            SettingId::ProviderKind,
            shared::PROVIDER_KIND_FIELD.label,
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
        let show_home = s.add_kind.as_ref().is_some_and(|kind| home_kinds.contains(kind));
        for descriptor in shared::provider_add_text_fields(show_home) {
            let value = match descriptor.id {
                shared::ProviderFieldId::Name => &mut s.add_name,
                shared::ProviderFieldId::Socket => &mut s.add_socket,
                shared::ProviderFieldId::Home => &mut s.add_home,
                shared::ProviderFieldId::Kind => unreachable!("kind is a choice"),
            };
            field(ui, p, "addInstance", descriptor.id.as_str(), descriptor.label, value, descriptor.placeholder);
        }
        let home = if show_home {
            s.add_home.trim().to_owned()
        } else {
            String::new()
        };
        let ready = shared::provider_add_ready(s.add_kind.is_some(), [&s.add_name, &s.add_socket, &home]);
        let reason = (!ready).then_some(shared::PROVIDER_ADD_REQUIREMENT);
        let picked = form_actions(ui, p, "addInstance", shared::PROVIDER_ADD_LABEL, disabled.or(reason), false);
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
    ui.add_space(hird_core::design::settings::PROVIDER_FORM.open_gap);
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
    field_with(ui, p, form, id, name, value, placeholder, false);
}

/// A field; `secret` masks what is typed (a pasted sign-in code, P633).
#[allow(clippy::too_many_arguments)]
fn field_with(
    ui: &mut Ui,
    p: &Palette,
    form: &str,
    id: &str,
    name: &str,
    value: &mut String,
    placeholder: &str,
    secret: bool,
) {
    let layout = hird_core::design::settings::PROVIDER_FORM;
    ui.add_space(layout.field_gap);
    paragraph(ui, p, name, text::CAPTION);
    ui.add_space(layout.label_gap);
    let rect = row_rect(ui, layout.field_height);
    let name_id = field_id(form, id);
    let widget = Id::unique(&name_id);
    let hover = ui.interact(rect, widget.with("plate"), Sense::hover());
    let mut state = ux_side::state(&hover, &name_id);
    state.focused |= ui.memory(|memory| memory.has_focus(widget));
    let response = ux_dialog::edit_text_with(ui, p, rect, widget, value, placeholder, 1, state, secret);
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
    let layout = hird_core::design::settings::PROVIDER_FORM;
    ui.add_space(layout.actions_gap);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = layout.action_spacing;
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
        for (key, label) in [("default", "Use default"), ("cancel", shared::PROVIDER_CANCEL_LABEL)] {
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
