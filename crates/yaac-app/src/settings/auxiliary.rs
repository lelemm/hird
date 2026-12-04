use egui::{Id, Rect, Sense, Ui, vec2};
use yaac_core::design::{control, row, space, text};
use yaac_core::prefs::SendKey;
use yaac_core::settings::auxiliary::{self as model, Fact, Toggle};
use yaac_core::settings::hubs::LifecycleAction;
use yaac_core::settings::preferences::{Choice, SettingId};

use super::hubs::{action_row, bounds, header, label, status};
use super::{heading, inline_plate, paragraph, preference_toggle, setting_selector, single_line};
use crate::anchors::Anchor;
use crate::app::{Action, YaacApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

const REPOSITORY: &str = "https://github.com/lelemm/yaac";

pub(super) fn advanced(ui: &mut Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let view = model::advanced(
        &app.client.state,
        app.ui.send_key,
        app.remote_pc().is_some(),
        app.ui.set.diag_target.as_ref(),
    );
    let p = app.p;
    title(ui, &p, "Advanced");
    header(ui, &p, "compose", "Composer", None);
    let detail = match app.ui.send_key {
        SendKey::Enter => "Shift+Enter starts a new line.",
        SendKey::CtrlEnter => "Enter starts a new line.",
    };
    if let Some(picked) = choice_row(
        ui,
        app,
        SettingId::SendKey,
        "Send key",
        Some(detail),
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
        let daemon_updates = yaac_core::update::daemon_offers(&app.client.state);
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
        "Thread and transcript cache",
        Some("YAAC reads thread lists and transcripts again. Drafts are kept."),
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
            "Diagnostic target",
            None,
            choice,
        ) {
            app.ui.set.diag_target = Some(yaac_protocol::TargetId::new(picked));
        }
        ui.add_space(space::S);
        facts(ui, &p, &view.diagnostics);
    } else {
        paragraph(ui, &p, "No targets.", text::CAPTION);
    }
}

/// The same offer and handlers on Advanced and About. The caption applies the
/// updater's compatibility and stale-offer checks.
fn update_window(ui: &mut Ui, app: &mut YaacApp) {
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

pub(super) fn about(ui: &mut Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let release_status = if app.updater.refreshing {
        Some("Checking for a release…".into())
    } else {
        app.updater.last_checked.map(|at| {
            let local = chrono::DateTime::<chrono::Local>::from(at);
            format!("Last checked {}", local.format("%Y-%m-%d %H:%M"))
        })
    };
    let view = model::about(
        &app.client.state,
        app.client.build(),
        &app.updater.check,
        release_status,
    );
    title(ui, &p, "About");
    header(ui, &p, "version", "YAAC", None);
    facts(
        ui,
        &p,
        &[
            Fact {
                id: "applicationVersion".into(),
                name: "Version".into(),
                value: view.version,
                detail: None,
                needs_attention: false,
            },
            Fact {
                id: "applicationBuild".into(),
                name: "Build".into(),
                value: view.build,
                detail: None,
                needs_attention: false,
            },
        ],
    );
    for (id, name, url) in [
        (
            "projectReleases",
            "Releases",
            format!("{REPOSITORY}/releases"),
        ),
        ("projectSource", "Source repository", REPOSITORY.into()),
    ] {
        if action_row(
            ui,
            &p,
            id,
            name,
            None,
            Some(("Open in browser", None, false)),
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
                m.request_focus(Id::unique("settings.flow.troubleshoot.field.symptom"))
            });
        }
    }
    if app.troubleshoot.open {
        troubleshoot(ui, app);
    }
}

fn troubleshoot(ui: &mut Ui, app: &mut YaacApp) {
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
        "Describe the problem",
        |ui, p| {
            ui.add_space(space::L);
            paragraph(ui, p, GUIDANCE, text::CAPTION);
            ui.add_space(space::L);
            ui.add_enabled_ui(!pending, |ui| {
                multiline(
                    ui,
                    p,
                    "settings.flow.troubleshoot.field.symptom",
                    "Symptom",
                    &mut panel.symptom,
                    "What is happening?",
                    4,
                );
            });
            if let Some((at, _)) = panel.symptom.char_indices().nth(MAX_SYMPTOM) {
                panel.symptom.truncate(at);
            }
            if let Some(label) = panel.pending_label() {
                status(ui, p, &format!("Diagnosing with {label}…"), false);
            } else if let Some(error) = &panel.error {
                status(ui, p, error, true);
            } else {
                status(
                    ui,
                    p,
                    selection
                        .as_ref()
                        .map_or(UNAVAILABLE, |value| value.label.as_str()),
                    false,
                );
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
                "Support diagnosis",
                None,
                Some(("Diagnose", reason, false)),
            )
            .0
            {
                panel.start(&mut app.client, "egui", app.host_windows);
            }
            if !panel.report.is_empty() {
                ui.add_space(space::L);
                if header(
                    ui,
                    p,
                    "developerHandoff",
                    "Developer handoff",
                    Some((
                        "settings.flow.troubleshoot.action.copy",
                        "Copy report",
                        None,
                    )),
                ) {
                    ui.ctx().copy_text(panel.report.clone());
                }
                multiline(
                    ui,
                    p,
                    "settings.flow.troubleshoot.field.report",
                    "Report",
                    &mut panel.report,
                    "",
                    8,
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

pub(super) fn android(ui: &mut Ui, app: &mut YaacApp) {
    let p = app.p;
    let view = model::android(&app.client.state);
    title(ui, &p, "Android");
    header(ui, &p, "tailscale", "Tailscale", None);
    if toggle_row(ui, &p, "tailscaleAttach", &view.tailscale) {
        app.client.set_tailscale_attach(!view.tailscale.on);
    }
    if let Some(value) = &view.status {
        let state = Fact {
            id: "tailscaleStatus".into(),
            name: "Hub status".into(),
            value: value.clone(),
            detail: None,
            needs_attention: false,
        };
        facts(ui, &p, &[state]);
    }
}

fn title(ui: &mut Ui, p: &Palette, name: &str) {
    ui.spacing_mut().item_spacing.y = 0.0;
    heading(ui, p, name, text::TITLE, "settings.title");
    ui.add_space(space::XL);
}

fn choice_row(
    ui: &mut Ui,
    app: &mut YaacApp,
    id: SettingId,
    name: &str,
    detail: Option<&str>,
    choice: &Choice,
) -> Option<String> {
    let p = app.p;
    let rect = bounds(ui, if detail.is_some() { row::TWO } else { row::ONE });
    let width = ux_side::width(ui, &choice.label, ux::font(text::UI))
        .min(yaac_core::design::settings::CHOICE_MAX);
    label(
        ui,
        &p,
        rect.with_max_x(rect.right() - width - space::L),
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
        .min(width * 0.40);
    let stacked = width - name_width - space::L < yaac_core::design::settings::NAME_COLUMN_MIN;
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
                    super::status_message(ui, p, detail, yaac_core::dialog_view::Tone::Warning);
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
