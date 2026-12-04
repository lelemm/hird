//! Shared facts and controls on the desktop Android, Advanced and About pages.
use super::*;
use yaac_core::settings::{auxiliary as shared, preferences::Choice};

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

pub(super) fn android(app: &YaacApp) -> Value {
    let source = shared::android(&app.client.state);
    let mut rows = vec![toggle_row("tailscaleAttach", "android.tailscale", &source.tailscale)];
    rows.extend(source.status.map(fact_row));
    json!({ "sections": [auxiliary_section("tailscale", "Tailscale", rows)] })
}

pub(super) fn advanced(app: &YaacApp) -> Value {
    let source = shared::advanced(&app.client.state, app.ui.send_key, app.remote_pc().is_some(),
        app.ui.set.diag_target.as_ref());
    let send = selector_row("sendKey", shared::SEND_KEY, Some(source.send_key_caption),
        "sendKey", "advanced.sendKey", source.send_key);
    let mut hub = vec![toggle_row("hubAlways", "advanced.always", &source.always)];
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
fn transfer_section(app: &YaacApp) -> Value {
    use yaac_core::settings::hubs as model;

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
    with(auxiliary_section("transfer", model::TRANSFER_TITLE, rows), json!({
        "inlineActions": true,
        "detail": model::TRANSFER_DESCRIPTION,
        "actions": [header_action("transfer", "refresh", "hub.transferRefresh", model::TRANSFER_REFRESH, None)],
    }))
}

pub(super) fn about(app: &YaacApp) -> Value {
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
    let mut sections = vec![auxiliary_section("version", "YAAC", version), components];
    let updates = update_rows(app);
    if !updates.is_empty() {
        sections.push(auxiliary_section("updates", "Updates", updates));
    }
    let diagnose = crate::troubleshoot::choice(&app.client.state).is_some();
    sections.push(with(auxiliary_section("troubleshoot", "Troubleshoot", vec![]), json!({
        "inlineActions": true,
        "actions": [header_action("troubleshoot", "show", "about.troubleshoot",
            if app.troubleshoot.open { "Hide" } else { "Show" },
            (!diagnose && !app.troubleshoot.open).then_some(crate::troubleshoot::UNAVAILABLE))],
    })));
    if app.troubleshoot.open {
        sections.extend(super::about(app)["sections"].as_array().into_iter().flatten()
            .filter(|section| section["id"] == "troubleshoot").map(|section| with(section.clone(), json!({
                "id": "troubleshootForm", "anchor": "settings.flow.troubleshoot",
                "kind": "panel", "title": "Describe the problem", "focus": true,
            }))));
    }
    json!({ "sections": sections })
}
