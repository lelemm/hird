//! Shared facts and controls on the desktop Android, Advanced and About pages.
use super::*;
use hird_core::settings::{auxiliary as shared, preferences::Choice};

fn auxiliary_section(id: &str, title: &str, rows: Vec<Value>) -> Value {
    with(setting_section(id, title, rows), json!({ "flushRows": true }))
}

fn toggle_row(id: &str, command: &str, source: &shared::Toggle) -> Value {
    let base = format!("settings.row.{id}");
    let widget = with(toggle(command, source.name, source.on, source.disabled.is_none()), json!({
        "anchor": format!("{base}.toggle"), "iconOnly": true, "detail": source.disabled,
    }));
    json!({ "id": id, "anchor": base, "label": source.name, "detail": source.caption,
        "layout": "setting", "labelColumn": true, "bold": true, "actions": [widget] })
}

fn selector_row(id: &str, label: &str, detail: Option<&str>, field: &str, command: &str, source: Choice) -> Value {
    let base = format!("settings.row.{id}");
    let options = source.options.into_iter().map(|option| with(action(&option.id, &option.label, option.disabled.is_none()),
        json!({ "detail": option.disabled }))).collect();
    let widget = with(choice(field, "", Some(&source.selected), command, options),
        json!({ "anchor": format!("{base}.choice"), "accessName": label, "type": "selector", "menu": id, "placeholder": source.label }));
    json!({ "id": id, "anchor": base, "label": label, "detail": detail,
        "layout": "setting", "labelColumn": true, "measuredChoice": true, "bold": detail.is_some(), "fields": [widget] })
}

fn action_row(id: &str, label: &str, detail: Option<&str>, command: &str, verb: &str) -> Value {
    let base = format!("settings.row.{id}");
    json!({ "id": id, "anchor": base, "layout": "setting", "labelColumn": true, "label": label, "detail": detail, "bold": detail.is_some(),
        "actions": [with(action(command, verb, true), json!({ "kind": "quiet", "anchor": format!("{base}.action.activate") }))] })
}

fn header_action(id: &str, name: &str, command: &str, label: &str, blocked: Option<&str>) -> Value {
    with(action(command, label, blocked.is_none()), json!({
        "kind": "quiet", "anchor": format!("settings.section.{id}.action.{name}"), "detail": blocked,
    }))
}

fn fact_row(fact: shared::Fact) -> Value {
    let anchor = format!("settings.row.{}", fact.id);
    json!({
        "id": fact.id, "anchor": anchor, "label": fact.name, "detail": fact.detail,
        "layout": "fact", "value": fact.value, "tone": if fact.needs_attention { "warning" } else { "normal" },
    })
}

pub(super) fn android(app: &HirdApp) -> Value {
    let source = shared::android(&app.client.state);
    let mut rows = vec![toggle_row("tailscaleAttach", "android.tailscale", &source.tailscale)];
    rows.extend(source.status.map(fact_row));
    json!({ "sections": [auxiliary_section("tailscale", "Tailscale", rows)] })
}

pub(super) fn advanced(app: &HirdApp) -> Value {
    let source = shared::advanced(&app.client.state, app.ui.send_key, app.remote_pc().is_some(),
        app.ui.set.diag_target.as_ref());
    let send = selector_row("sendKey", shared::SEND_KEY, Some(source.send_key_caption),
        "sendKey", "advanced.sendKey", source.send_key);
    let mut hub = vec![toggle_row("hubAlways", "advanced.always", &source.always)];
    hub.push(toggle_row("diagnosticTelemetry", "advanced.diagnosticTelemetry", &shared::Toggle {
        name: "Diagnostic telemetry", caption: "Share phone connection events with this hub and its agents. Excludes messages, audio and addresses.",
        on: app.client.state.hub.diagnostic_telemetry == Some(true), disabled: None,
    }));
    hub.push(toggle_row("autoSettle", "advanced.autoSettle", &shared::Toggle {
        name: "Auto settle on PR merge", caption: "Automatically settle threads on new pull request merges. Does not change existing merged threads.",
        on: app.client.state.hub.auto_settle_on_pr_merge, disabled: None,
    }));
    if let Some(error) = source.last_error {
        hub.push(json!({ "id": "error", "status": error, "tone": "error" }));
    }
    hub.extend(reclaim_rows(app));
    hub.extend(wsl_update_rows(app));

    let mut sections = vec![
        auxiliary_section("compose", "Composer", vec![send]),
        auxiliary_section("hub", "Hub", hub),
    ];
    let updates = update_rows(app);
    if !updates.is_empty() {
        sections.push(auxiliary_section("updates", "Updates", updates));
    }
    #[cfg(feature = "hub")]
    sections.push(transfer_section(app));
    sections.push(auxiliary_section("cache", "Cache", vec![action_row("clearCache", shared::CACHE_NAME,
        Some(shared::CACHE_CAPTION), "advanced.clearCache", shared::CLEAR_CACHE)]));

    let details = if let Some(target) = source.diagnostic_target {
        let mut rows = vec![with(selector_row("diagnosticTarget", shared::DIAGNOSTIC_TARGET, None,
            "target", "diag.target", target), json!({ "gapAfter": shared::DIAGNOSTIC_FACT_GAP }))];
        rows.extend(source.diagnostics.into_iter().map(fact_row));
        rows
    } else {
        vec![json!({ "id": "empty", "detail": "No targets." })]
    };
    sections.push(auxiliary_section("diagnostics", "Diagnostics", details));
    json!({ "sections": sections })
}

#[cfg(feature = "hub")]
fn transfer_section(app: &HirdApp) -> Value {
    use hird_core::settings::hubs as model;

    let view = app.transfer_view();
    let mut rows = match view.destination() {
        Err(message) => vec![json!({ "id": "transferStatus", "layout": "settingContinuation", "detail": message })],
        Ok(destination) => {
            let selector = with(selector_row("transferTarget", model::TRANSFER_DESTINATION, None,
                "transferTarget", "hub.transferTarget", destination), json!({ "reservedChoice": true, "measuredChoice": false }));
            let mut start = action_row("transferStart", model::TRANSFER_START_LABEL, None,
                "hub.reviewTransfer", model::TRANSFER_START);
            let reason = view.start_reason();
            start["actions"][0]["enabled"] = json!(reason.is_none());
            start["actions"][0]["detail"] = json!(reason);
            start["actions"][0]["explicit"] = json!(model::LifecycleAction::OpenConfirmation.explicit());
            vec![selector, start]
        }
    };
    // Progress keeps the existing action wiring while the transfer section is open.
    rows.extend(transfer_progress_row(view.progress));
    if let Some(tailnet) = &view.tailnet {
        rows.extend(tailnet_rows(tailnet));
    }
    with(auxiliary_section("transfer", model::TRANSFER_TITLE, rows), json!({
        "inlineActions": true,
        "detail": model::TRANSFER_DESCRIPTION,
        "actions": [header_action("transfer", "refresh", "hub.transferRefresh", model::TRANSFER_REFRESH, None)],
    }))
}

/// **Other machines on your tailnet** (P632): a heading row, then one row per machine whose
/// action opens **Add an SSH connection** with it filled in.
#[cfg(feature = "hub")]
fn tailnet_rows(view: &hird_core::settings::hubs::TailnetView) -> Vec<Value> {
    use hird_core::settings::hubs as model;
    let mut rows = vec![json!({ "id": "tailnetMachines", "anchor": "settings.row.tailnetMachines",
        "label": model::TAILNET_TITLE, "detail": model::TAILNET_DESCRIPTION, "layout": "setting", "bold": true })];
    if let Some(line) = &view.line {
        rows.push(json!({ "id": "tailnetStatus", "layout": "settingContinuation", "detail": line }));
    }
    rows.extend(view.machines.iter().enumerate().map(|(index, m)| {
        let id = format!("tailnetMachine.{index}");
        let mut row = action_row(&id, &m.name, Some(&m.caption), "hub.tailnetAdd", model::TAILNET_ADD);
        row["actions"][0]["values"] = json!({ "host": m.host });
        row["bold"] = json!(false);
        row
    }));
    rows
}

pub(super) fn about(app: &HirdApp) -> Value {
    let source = shared::about(&app.client.state, app.client.build(), &app.updater.check,
        crate::settings::release_status(app));
    let mut version = source.application.into_iter().map(fact_row).collect::<Vec<_>>();
    version.extend([
        action_row("projectReleases", shared::RELEASES, None, "about.releases", shared::OPEN_IN_BROWSER),
        action_row("projectSource", shared::SOURCE_REPOSITORY, None, "about.source", shared::OPEN_IN_BROWSER),
    ]);
    let components = with(auxiliary_section("components", "Components",
        source.components.into_iter().map(fact_row).collect()), json!({
        "inlineActions": true,
        "actions": [header_action("components", "refresh", "about.refresh", "Refresh", None)],
    }));
    let mut sections = vec![auxiliary_section("version", "HIRD", version), components];
    let updates = update_rows(app);
    if !updates.is_empty() {
        sections.push(auxiliary_section("updates", "Updates", updates));
    }
    let diagnose = crate::troubleshoot::choice(&app.client.state).is_some();
    sections.push(with(auxiliary_section("troubleshoot", "Troubleshoot", vec![]), json!({
        "inlineActions": true,
        "actions": [with(header_action("troubleshoot", "show", "about.troubleshoot",
            if app.troubleshoot.open { "Hide" } else { "Show" },
            (!diagnose && !app.troubleshoot.open).then_some(crate::troubleshoot::UNAVAILABLE)),
            json!({ "cancel": app.troubleshoot.open }))],
    })));
    if app.troubleshoot.open {
        sections.push(troubleshoot_form(app));
    }
    json!({ "sections": sections })
}

fn troubleshoot_form(app: &HirdApp) -> Value {
    use crate::troubleshoot::{MAX_SYMPTOM, UNAVAILABLE, choice};
    let panel = &app.troubleshoot;
    let target = choice(&app.client.state);
    let pending = panel.pending_label();
    let status = pending.map(|label| format!("Diagnosing with {label}…"))
        .or_else(|| panel.error.clone())
        .unwrap_or_else(|| target.as_ref().map_or(UNAVAILABLE, |choice| &choice.label).to_owned());
    let field = |descriptor: &shared::TroubleshootField, value: &str| json!({
        "id": descriptor.id, "anchor": descriptor.anchor, "accessName": descriptor.name,
        "placeholder": descriptor.placeholder, "value": value, "panelField": true,
        "type": "textarea", "height": hird_core::design::control::field_height(descriptor.lines),
    });
    let mut rows = vec![json!({
        "id": "diagnose", "label": shared::TROUBLESHOOT_NAME,
        "layout": "form", "controlsFirst": true, "labelAnchor": "settings.row.diagnose",
        "labelBold": hird_core::design::text::UI.bold,
        "statusLine": if panel.error.is_some() { hird_core::design::text::UI.line }
            else { hird_core::design::text::CAPTION_PARAGRAPH.line },
        "status": status, "tone": if panel.error.is_some() { "error" } else { "" },
        "fields": [with(field(&shared::TROUBLESHOOT_SYMPTOM, &panel.symptom), json!({
            "enabled": pending.is_none(), "maxLength": MAX_SYMPTOM, "required": true,
        }))],
        "actions": [with(action("about.diagnose", shared::TROUBLESHOOT_ACTION, target.is_some() && pending.is_none()),
            json!({ "kind": "quiet", "anchor": "settings.row.diagnose.action.activate", "submit": true }))],
    })];
    if !panel.report.is_empty() {
        let heading = &shared::TROUBLESHOOT_REPORT_HEADER;
        rows.push(json!({
            "id": "diagnostic-report", "label": heading.name, "layout": "form", "resetKey": panel.report_version.to_string(),
            "formHeader": { "anchor": format!("settings.section.{}", heading.id), "gapBefore": heading.gap_before },
            "fields": [field(&shared::TROUBLESHOOT_REPORT, &panel.report)],
            "actions": [with(action("about.copyReport", heading.action_label, true), json!({
                "copyField": shared::TROUBLESHOOT_REPORT.id, "anchor": heading.action_anchor, "kind": "quiet",
            }))],
        }));
    }
    json!({ "id": "troubleshootForm", "anchor": "settings.flow.troubleshoot", "kind": "panel",
        "title": shared::TROUBLESHOOT_TITLE, "detail": shared::TROUBLESHOOT_GUIDANCE,
        "guidanceGap": shared::TROUBLESHOOT_GUIDANCE_GAP,
        "guidanceLine": hird_core::design::text::CAPTION_PARAGRAPH.line, "focus": true, "rows": rows })
}
