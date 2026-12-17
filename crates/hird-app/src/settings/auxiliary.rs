use egui::{Id, Rect, Sense, Ui, vec2};
use hird_core::design::{control, row, space, text};
use hird_core::prefs::SendKey;
use hird_core::settings::agent_calls as calls;
use hird_core::settings::auxiliary::{self as model, Fact, Toggle};
use hird_core::settings::hubs::LifecycleAction;
use hird_core::settings::preferences::{Choice, SettingId};

use super::hubs::{action_row, bounds, header, label, status};
use super::{caption_paragraph, heading, inline_plate, paragraph, preference_toggle, setting_selector, single_line};
use crate::anchors::Anchor;
use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

const REPOSITORY: &str = "https://github.com/lelemm/hird";

pub(super) fn advanced(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let view = model::advanced(
        &app.client.state,
        app.ui.send_key,
        app.remote_pc().is_some(),
        app.ui.set.diag_target.as_ref(),
    );
    let p = app.p;
    title(ui, &p, "Advanced");
    header(ui, &p, "compose", "Composer", None);
    if let Some(picked) = choice_row(
        ui,
        app,
        SettingId::SendKey,
        model::SEND_KEY,
        Some(view.send_key_caption),
        &view.send_key,
    ) {
        app.ui.send_key = if picked == "enter" {
            SendKey::Enter
        } else {
            SendKey::CtrlEnter
        };
    }

    ui.add_space(space::XL);
    header(ui, &p, "hub", "Hub", None);
    if toggle_row(ui, &p, "hubAlways", &view.always) {
        actions.push(Action::SetAlways(!view.always.on));
    }
    ui.horizontal(|ui| {
        ui.label("Calls from agents");
        let current = app.client.state.hub.agent_call_policy;
        let mut selected = current;
        egui::ComboBox::from_id_salt("agentCallPolicy").selected_text(match current {
            hird_protocol::AgentCallPolicy::Disabled => "Disabled (hide tool)",
            hird_protocol::AgentCallPolicy::Ask => "Require prior authorization",
            hird_protocol::AgentCallPolicy::Always => "Allow when needed",
        }).show_ui(ui, |ui| {
            ui.selectable_value(&mut selected, hird_protocol::AgentCallPolicy::Disabled, "Disabled (hide tool)");
            ui.selectable_value(&mut selected, hird_protocol::AgentCallPolicy::Ask, "Require prior authorization");
            ui.selectable_value(&mut selected, hird_protocol::AgentCallPolicy::Always, "Allow when needed");
        });
        if selected != current { app.client.set_agent_call_policy(selected); }
    });
    if let Some(secs) = app.client.state.hub.agent_call_ring_secs {
        ui.horizontal(|ui| {
            ui.label("Agent calls ring for");
            let current = hird_core::settings::agent_calls::ring_minutes(secs);
            let mut selected = current;
            egui::ComboBox::from_id_salt("agentCallRingSecs").selected_text(hird_core::settings::agent_calls::ring_label(current)).show_ui(ui, |ui| {
                for &m in hird_core::settings::agent_calls::RING_MINUTES {
                    ui.selectable_value(&mut selected, m, hird_core::settings::agent_calls::ring_label(m));
                }
            });
            if selected != current { app.client.set_agent_call_ring_secs(selected * 60); }
        }).response.on_hover_text("How long the phone rings, and the agent waits, before the call counts as unanswered. A phone that reconnects within this time still rings.");
    }
    call_schedule(ui, app);
    let telemetry = Toggle { name: "Diagnostic telemetry", caption: "Share phone connection events with this hub and its agents. Excludes messages, audio and addresses.", on: app.client.state.hub.diagnostic_telemetry == Some(true), disabled: None };
    if toggle_row(ui, &p, "diagnosticTelemetry", &telemetry) {
        app.client.set_diagnostic_telemetry(!telemetry.on);
    }
    let settle = Toggle { name: "Auto settle on PR merge", caption: "Automatically settle threads on new pull request merges. Does not change existing merged threads.", on: app.client.state.hub.auto_settle_on_pr_merge, disabled: None };
    if toggle_row(ui, &p, "autoSettle", &settle) {
        app.client.set_auto_settle_on_pr_merge(!settle.on);
    }
    #[cfg(feature = "hub")]
    let wsl_error = app.wsl_update_line().filter(|_| app.wsl_update_failed());
    #[cfg(not(feature = "hub"))]
    let wsl_error: Option<String> = None;
    if let Some(error) = &view.last_error
        && Some(error) != wsl_error.as_ref()
    {
        status(ui, &p, error, true);
    }
    #[cfg(feature = "hub")]
    {
        super::reclaim_offer(ui, app, actions);
        super::wsl_update_offer(ui, app, actions);
        let daemon_updates = hird_core::update::daemon_offers(&app.client.state);
        let other_hubs = app.other_hub_updates();
        if app.updater.caption().is_some()
            || app.updater.notice.is_some()
            || !daemon_updates.is_empty()
            || app.pc_update_view().is_some()
            || !other_hubs.is_empty()
        {
            ui.add_space(space::XL);
            header(ui, &p, "updates", "Updates", None);
            update_window(ui, app);
            for daemon in daemon_updates {
                let id = format!("daemonUpdate.{}", daemon.id);
                let action = daemon.can_update_now.then_some((
                    "Update now",
                    None,
                    LifecycleAction::UpdateDaemon.explicit(),
                ));
                if action_row(ui, &p, &id, &daemon.status, None, action).0 {
                    actions.push(Action::UpdateDaemon(daemon.id));
                }
            }
            super::pc_update_section(ui, app, actions);
            for (index, value) in other_hubs {
                if action_row(
                    ui,
                    &p,
                    &format!("otherHubUpdate.{index}"),
                    &value,
                    None,
                    Some((
                        "Review update",
                        app.hub_change_unavailable(),
                        LifecycleAction::ReviewOtherHub.explicit(),
                    )),
                )
                .0
                {
                    actions.push(Action::SelectHub(index));
                }
            }
        }
        super::transfer_section(ui, app, actions);
    }

    ui.add_space(space::XL);
    header(ui, &p, "cache", "Cache", None);
    if action_row(
        ui,
        &p,
        "clearCache",
        model::CACHE_NAME,
        Some(model::CACHE_CAPTION),
        Some((model::CLEAR_CACHE, None, false)),
    )
    .0
    {
        app.ui.set.clear_cache_confirm = true;
        ui.memory_mut(|m| m.request_focus(Id::unique("settings.row.clearCache.action.activate")));
        ui.ctx().request_repaint();
    } else if app.ui.set.clear_cache_confirm {
        let dialog = model::clear_cache_confirmation();
        for event in ux_dialog::show(ui.ctx(), &p, &dialog) {
            if let ux_dialog::Event::Action(action) = event {
                app.ui.set.clear_cache_confirm = false;
                if action == "confirm" {
                    actions.push(Action::ClearCache);
                }
            }
        }
    }

    ui.add_space(space::XL);
    header(ui, &p, "diagnostics", "Diagnostics", None);
    if let Some(choice) = &view.diagnostic_target {
        if let Some(picked) = choice_row(
            ui,
            app,
            SettingId::DiagnosticTarget,
            model::DIAGNOSTIC_TARGET,
            None,
            choice,
        ) {
            app.ui.set.diag_target = Some(hird_protocol::TargetId::new(picked));
        }
        ui.add_space(model::DIAGNOSTIC_FACT_GAP);
        facts(ui, &p, &view.diagnostics);
    } else {
        paragraph(ui, &p, "No targets.", text::CAPTION);
    }
}

/// The same offer and handlers on Advanced and About. The caption applies the
/// updater's compatibility and stale-offer checks.
/// The hub owns the schedule; display and validate the same civil-time rules as Android.
fn call_schedule(ui: &mut Ui, app: &mut HirdApp) {
    let hub = &app.client.state.hub;
    let enabled = calls::schedule_ready(hub);
    let configured = hub.time_zone.as_deref().unwrap_or_default();
    let system = calls::system_label(hub.effective_time_zone.as_deref());
    let selected = if configured.is_empty() { system.clone() } else { calls::time_zone_label(configured) };
    let periods = hub.agent_call_quiet_periods.clone();
    let mut picked = None;
    let mut change = None;
    ui.push_id(("callSchedule", hub.hub_id.as_deref()), |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.label("Hub time zone");
            let combo_id = ui.make_persistent_id("hubTimeZone");
            egui::ComboBox::from_id_salt("hubTimeZone")
                .selected_text(selected)
                .height(320.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    let mut filter = ui.data_mut(|d| d.get_temp::<String>(combo_id)).unwrap_or_default();
                    ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Search time zones"));
                    let query = filter.trim().to_lowercase();
                    if ui.selectable_label(configured.is_empty(), system).clicked() {
                        picked = Some("");
                    }
                    for zone in calls::time_zones(configured).iter().filter(|zone| {
                        query.is_empty()
                            || zone.label.to_lowercase().contains(&query)
                            || zone.id.to_lowercase().contains(&query)
                    }) {
                        if ui.selectable_label(configured == zone.id, &zone.label).clicked() {
                            picked = Some(zone.id);
                        }
                    }
                    if picked.is_some() {
                        filter.clear();
                        ui.close();
                    }
                    ui.data_mut(|d| d.insert_temp(combo_id, filter));
                }).response.on_hover_text("Hub time zone");
        });
        if !enabled {
            ui.label("Connect to a hub that supports time zone settings to edit this schedule.");
        }
        ui.add_space(space::S);
        ui.label(egui::RichText::new("Do not disturb").strong());
        caption_paragraph(ui, &app.p, calls::QUIET_HELP);
        ui.add_enabled_ui(enabled, |ui| {
            for (index, period) in periods.iter().copied().enumerate() {
                if let Some(next) = quiet_period_row(ui, &periods, Some((index, period))) {
                    change = Some(next);
                }
            }
            if periods.len() < calls::LIMIT
                && let Some(next) = quiet_period_row(ui, &periods, None)
            {
                change = Some(next);
            }
        });
    });
    if let Some(zone) = picked && zone != configured {
        app.client.set_time_zone(zone);
    }
    if let Some(next) = change {
        app.client.set_agent_call_quiet_periods(next);
    }
}

fn quiet_period_row(
    ui: &mut Ui,
    periods: &[hird_protocol::AgentCallQuietPeriod],
    edit: Option<(usize, hird_protocol::AgentCallQuietPeriod)>,
) -> Option<Vec<hird_protocol::AgentCallQuietPeriod>> {
    let original = edit.map_or(calls::DEFAULT_PERIOD, |(_, period)| period);
    let id = ui.make_persistent_id(("quietPeriod", edit, edit.is_none().then_some(periods)));
    let (mut start, mut end, mut error) = ui.data_mut(|data| {
        data.get_temp::<(String, String, Option<String>)>(id)
    }).unwrap_or_else(|| (calls::format_minute(original.start_minute), calls::format_minute(original.end_minute), None));
    let mut next = None;
    ui.push_id(id, |ui| {
        ui.horizontal_wrapped(|ui| {
            if let Some((index, _)) = edit {
                ui.label(format!("Period {}", index + 1));
            } else {
                ui.label("New period");
            }
            let start_label = ui.label("Start");
            let start_edit = ui.add(egui::TextEdit::singleline(&mut start).desired_width(52.0))
                .labelled_by(start_label.id);
            let end_label = ui.label("End");
            let end_edit = ui.add(egui::TextEdit::singleline(&mut end).desired_width(52.0))
                .labelled_by(end_label.id);
            if start_edit.changed() || end_edit.changed() { error = None; }
            let period = calls::period(&start, &end);
            let dirty = edit.is_none() || period.as_ref().ok() != Some(&original);
            if ui.add_enabled(dirty, egui::Button::new(if edit.is_some() { "Save" } else { "Add period" })).clicked() {
                match period.and_then(|period| calls::change_period(periods, edit, Some(period))) {
                    Ok(updated) => next = Some(updated),
                    Err(message) => error = Some(message),
                }
            }
            if edit.is_some() && ui.button("Remove").clicked() {
                match calls::change_period(periods, edit, None) {
                    Ok(updated) => next = Some(updated),
                    Err(message) => error = Some(message),
                }
            }
        });
        if let Some(message) = &error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
    });
    ui.data_mut(|data| {
        if next.is_some() { data.remove::<(String, String, Option<String>)>(id); }
        else { data.insert_temp(id, (start, end, error)); }
    });
    next
}

fn update_window(ui: &mut Ui, app: &mut HirdApp) {
    use crate::updater::{CaptionAction, Phase};

    let p = app.p;
    if let Some(caption) = app.updater.caption() {
        let failure = caption.tooltip.ends_with(" · Try again");
        let (status, control) = match caption.action {
            Some(CaptionAction::Download) if failure => (
                caption
                    .tooltip
                    .strip_suffix(" · Try again")
                    .unwrap_or(&caption.tooltip),
                Some(("Retry", None, LifecycleAction::RetryDownload.explicit())),
            ),
            Some(CaptionAction::Download) => (
                caption
                    .tooltip
                    .strip_suffix(" · Download")
                    .unwrap_or(&caption.tooltip),
                Some(("Download", None, LifecycleAction::Download.explicit())),
            ),
            Some(CaptionAction::Install) => (
                caption
                    .tooltip
                    .strip_suffix(" · Restart to update")
                    .unwrap_or(&caption.tooltip),
                Some((
                    "Restart to update",
                    None,
                    LifecycleAction::RestartWindow.explicit(),
                )),
            ),
            None => (caption.tooltip.as_str(), None),
        };
        let clicked = action_row(
            ui,
            &p,
            "windowUpdate",
            "This window",
            (!failure).then_some(status),
            control,
        )
        .0;
        match caption.action.filter(|_| clicked) {
            Some(CaptionAction::Download) => app.updater.download(),
            Some(CaptionAction::Install) => {
                if let Err(error) = app.install_update() {
                    app.updater.notice = Some(error);
                }
            }
            None => {}
        }
        if failure {
            super::hubs::status(ui, &p, status, true);
        }
        if let Phase::Downloading { total, .. } = &app.updater.phase
            && *total > 0
        {
            super::progress_meter(ui, &p, caption.progress * 100.0);
        }
    }
    if let Some(notice) = &app.updater.notice {
        super::hubs::status(ui, &p, notice, true);
    }
}

pub(super) fn about(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let view = model::about(
        &app.client.state,
        app.client.build(),
        &app.updater.check,
        super::release_status(app),
    );
    title(ui, &p, "About");
    header(ui, &p, "version", "HIRD", None);
    facts(ui, &p, &view.application);
    for (id, name, url) in [
        (
            "projectReleases",
            model::RELEASES,
            format!("{REPOSITORY}/releases"),
        ),
        ("projectSource", model::SOURCE_REPOSITORY, REPOSITORY.into()),
    ] {
        if action_row(
            ui,
            &p,
            id,
            name,
            None,
            Some((model::OPEN_IN_BROWSER, None, false)),
        )
        .0
        {
            crate::browser::open(&url);
        }
    }
    ui.add_space(space::XL);
    if header(
        ui,
        &p,
        "components",
        "Components",
        Some((
            "settings.section.components.action.refresh",
            "Refresh",
            None,
        )),
    ) {
        actions.push(Action::RefreshComponents);
    }
    facts(ui, &p, &view.components);
    #[cfg(feature = "hub")]
    let pc_update = app.pc_update_view().is_some();
    #[cfg(not(feature = "hub"))]
    let pc_update = false;
    if pc_update || app.updater.caption().is_some() || app.updater.notice.is_some() {
        ui.add_space(space::XL);
        header(ui, &p, "updates", "Updates", None);
        update_window(ui, app);
        #[cfg(feature = "hub")]
        super::pc_update_section(ui, app, actions);
    }
    ui.add_space(space::XL);
    let enabled = crate::troubleshoot::choice(&app.client.state).is_some();
    let trigger = "settings.section.troubleshoot.action.show";
    let text = if app.troubleshoot.open {
        "Hide"
    } else {
        "Show"
    };
    if header(
        ui,
        &p,
        "troubleshoot",
        "Troubleshoot",
        Some((
            trigger,
            text,
            (!enabled && !app.troubleshoot.open).then_some(crate::troubleshoot::UNAVAILABLE),
        )),
    ) {
        app.troubleshoot.open = !app.troubleshoot.open;
        if app.troubleshoot.open {
            ui.memory_mut(|m| {
                m.request_focus(Id::unique(model::TROUBLESHOOT_SYMPTOM.anchor))
            });
        }
    }
    if app.troubleshoot.open {
        troubleshoot(ui, app);
    }
}

fn troubleshoot(ui: &mut Ui, app: &mut HirdApp) {
    use crate::troubleshoot::{GUIDANCE, MAX_SYMPTOM, UNAVAILABLE, choice};
    let p = app.p;
    let selection = choice(&app.client.state);
    let panel = &mut app.troubleshoot;
    let pending = panel.pending_label().is_some();
    ui.add_space(space::L);
    let plate = inline_plate(
        ui,
        &p,
        "settings.flow.troubleshoot",
        model::TROUBLESHOOT_TITLE,
        |ui, p| {
            ui.add_space(model::TROUBLESHOOT_GUIDANCE_GAP);
            caption_paragraph(ui, p, GUIDANCE);
            ui.add_space(model::TROUBLESHOOT_GUIDANCE_GAP);
            ui.add_enabled_ui(!pending, |ui| {
                multiline(
                    ui,
                    p,
                    model::TROUBLESHOOT_SYMPTOM.anchor,
                    model::TROUBLESHOOT_SYMPTOM.name,
                    &mut panel.symptom,
                    model::TROUBLESHOOT_SYMPTOM.placeholder,
                    model::TROUBLESHOOT_SYMPTOM.lines,
                );
            });
            if let Some((at, _)) = panel.symptom.char_indices().nth(MAX_SYMPTOM) {
                panel.symptom.truncate(at);
            }
            if let Some(label) = panel.pending_label() {
                caption_paragraph(ui, p, &format!("Diagnosing with {label}…"));
            } else if let Some(error) = &panel.error {
                status(ui, p, error, true);
            } else {
                caption_paragraph(ui, p, selection.as_ref()
                    .map_or(UNAVAILABLE, |value| value.label.as_str()));
            }
            let reason = if pending {
                Some("A diagnosis is running.")
            } else if selection.is_none() {
                Some(UNAVAILABLE)
            } else {
                panel
                    .symptom
                    .trim()
                    .is_empty()
                    .then_some("Describe what happened first.")
            };
            if action_row(
                ui,
                p,
                "diagnose",
                model::TROUBLESHOOT_NAME,
                None,
                Some((model::TROUBLESHOOT_ACTION, reason, false)),
            )
            .0
            {
                panel.start(&mut app.client, "egui", app.host_windows);
            }
            if !panel.report.is_empty() {
                let heading = &model::TROUBLESHOOT_REPORT_HEADER;
                ui.add_space(heading.gap_before);
                if header(
                    ui,
                    p,
                    heading.id,
                    heading.name,
                    Some((
                        heading.action_anchor,
                        heading.action_label,
                        None,
                    )),
                ) {
                    ui.ctx().copy_text(panel.report.clone());
                }
                multiline(
                    ui,
                    p,
                    model::TROUBLESHOOT_REPORT.anchor,
                    model::TROUBLESHOOT_REPORT.name,
                    &mut panel.report,
                    model::TROUBLESHOOT_REPORT.placeholder,
                    model::TROUBLESHOOT_REPORT.lines,
                );
            }
        },
    );
    if super::hubs::escape(ui, plate.response.rect) {
        panel.open = false;
        ui.memory_mut(|m| m.request_focus(Id::unique("settings.section.troubleshoot.action.show")));
    }
}

pub(super) fn multiline(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    name: &str,
    value: &mut String,
    placeholder: &str,
    lines: u32,
) {
    let rect = bounds(ui, ux_dialog::field_h(lines));
    let id_ = Id::unique(id);
    let hover = ui.interact(rect, id_.with("plate"), Sense::hover());
    let state = ux_side::state(&hover, id);
    let response = ux_dialog::edit_text(ui, p, rect, id_, value, placeholder, lines, state);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, name));
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: None,
        },
    );
}

pub(super) fn android(ui: &mut Ui, app: &mut HirdApp) {
    let p = app.p;
    let view = model::android(&app.client.state);
    title(ui, &p, "Android");
    header(ui, &p, "tailscale", "Tailscale", None);
    if toggle_row(ui, &p, "tailscaleAttach", &view.tailscale) {
        app.client.set_tailscale_attach(!view.tailscale.on);
    }
    if let Some(status) = &view.status {
        facts(ui, &p, std::slice::from_ref(status));
    }
}

fn title(ui: &mut Ui, p: &Palette, name: &str) {
    ui.spacing_mut().item_spacing.y = 0.0;
    heading(ui, p, name, text::TITLE, "settings.title");
    ui.add_space(space::XL);
}

fn choice_row(
    ui: &mut Ui,
    app: &mut HirdApp,
    id: SettingId,
    name: &str,
    detail: Option<&str>,
    choice: &Choice,
) -> Option<String> {
    let p = app.p;
    let rect = bounds(ui, if detail.is_some() { row::TWO } else { row::ONE });
    let width = ux_side::width(ui, &choice.label, ux::font(text::UI))
        .min(hird_core::design::settings::CHOICE_MAX);
    label(
        ui,
        &p,
        rect.with_max_x(rect.right() - width - hird_core::design::settings::CHOICE_NAME_GAP),
        &format!("settings.row.{}", id.as_str()),
        name,
        detail,
    );
    setting_selector(
        ui,
        app,
        id,
        name,
        choice,
        rect.right(),
        rect.center().y,
        None,
    )
}

fn toggle_row(ui: &mut Ui, p: &Palette, id: &str, toggle: &Toggle) -> bool {
    let base = format!("settings.row.{id}");
    let rect = bounds(ui, row::TWO);
    label(
        ui,
        p,
        rect.with_max_x(rect.right() - control::TOGGLE_W - space::L),
        &base,
        toggle.name,
        Some(toggle.caption),
    );
    preference_toggle(
        ui,
        p,
        toggle.name,
        &format!("{base}.toggle"),
        rect.right(),
        rect.center().y,
        toggle.on,
        toggle.disabled,
        None,
    )
    .clicked()
}

fn facts(ui: &mut Ui, p: &Palette, rows: &[Fact]) {
    let width = ui.available_width();
    let name_width = rows
        .iter()
        .map(|fact| ux_side::width(ui, &fact.name, ux::font(text::UI)))
        .fold(0.0, f32::max)
        .min(width * hird_core::design::settings::FACT_NAME_MAX_SHARE);
    let stacked = width - name_width - space::L < hird_core::design::settings::NAME_COLUMN_MIN;
    for fact in rows {
        let anchor = format!("settings.row.{}", fact.id);
        let value = |ui: &mut Ui| {
            let response = ui.add(
                egui::Label::new(
                    egui::RichText::new(&fact.value)
                        .font(ux::font(text::UI))
                        .color(p.text),
                )
                .wrap()
                .selectable(true),
            );
            ux_side::record_visible(
                ui,
                format!("{anchor}.value"),
                Anchor {
                    visual: response.rect,
                    hit: None,
                    text: Some(response.rect),
                },
            );
            if let Some(detail) = &fact.detail {
                if fact.needs_attention {
                    super::status_message(ui, p, detail, hird_core::dialog_view::Tone::Warning);
                } else {
                    status(ui, p, detail, false);
                }
            }
        };
        ui.add_space(space::S);
        let name = egui::RichText::new(&fact.name)
            .font(ux::font(text::UI))
            .color(p.text2);
        if stacked {
            ui.add(egui::Label::new(name).wrap());
            value(ui);
        } else {
            ui.horizontal_top(|ui| {
                let rect =
                    Rect::from_min_size(ui.next_widget_position(), vec2(name_width, text::UI.line));
                let ink = single_line(ui, rect, &fact.name, text::UI, p.text2, false);
                ui.allocate_rect(rect.with_max_x(rect.right() + space::L), Sense::hover());
                ux_side::record_visible(
                    ui,
                    &anchor,
                    Anchor {
                        visual: rect,
                        hit: None,
                        text: Some(ink),
                    },
                );
                ui.vertical(value);
            });
        }
        ui.add_space(space::S);
    }
}
