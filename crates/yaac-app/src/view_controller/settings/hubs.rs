//! The desktop saved hubs section and its inline add and rename forms.
use super::*;
use yaac_core::settings::hubs::{self as shared, SavedHubAction};

pub(super) fn view(app: &YaacApp) -> Value {
    #[cfg(feature = "hub")]
    if app.desk_hubs.is_some() {
        return desktop(app);
    }
    hubs_page(app)
}

#[cfg(feature = "hub")]
fn desktop(app: &YaacApp) -> Value {
    let mut sections = Vec::new();
    let mut rows = Vec::new();
    for hub in app.hub_rows() {
        let base = format!("settings.row.hub.{}", hub.key);
        let controls = hub.controls(app.hub_change_unavailable());
        let columns = controls.iter().map(|item| json!({ "id": item.id, "label": item.label })).collect::<Vec<_>>();
        let actions: Vec<_> = controls.into_iter()
            .filter(|item| item.visible)
            .map(|item| {
                let (id, values) = match item.action {
                    SavedHubAction::Switch => ("hubs.select", json!({ "index": hub.index })),
                    SavedHubAction::Retry => ("hubs.retry", json!({ "index": hub.index })),
                    SavedHubAction::Rename => ("hubs.rename", json!({ "key": hub.key })),
                    SavedHubAction::Remove if hub.local => ("hubs.removeLocal", Value::Null),
                    SavedHubAction::Remove => ("hubs.remove", json!({ "index": hub.index })),
                };
                let anchor = format!("{base}.action.{}", item.id);
                args(with(action(id, item.label, item.reason.is_none()), json!({
                    "kind": "quiet", "anchor": anchor, "detail": item.reason, "explicit": item.explicit, "slot": item.id,
                })), values)
            }).collect();
        rows.push(json!({
            "id": hub.key, "anchor": base, "layout": "setting", "label": hub.name,
            "selected": hub.selected, "detail": hub.detail, "bold": true, "status": hub.status,
            "tone": "muted", "actions": actions, "columnActions": columns, "statusSample": shared::NOT_REACHABLE,
        }));
        if let Some((key, label)) = &app.ui.hub_rename && key == &hub.key {
            sections.push(with(setting_section("savedHubs", shared::SAVED_HUBS, std::mem::take(&mut rows)),
                saved_hub_heading()));
            let base = "settings.flow.renameHub";
            let form = rename(&hub.name, &hub.own_name, label);
            sections.push(with(panel("renameHub", &format!("Rename {}", hub.name), base, form),
                json!({ "gapAfter": shared::HUB_FORM_LAYOUT.rename_after })));
        }
    }
    if sections.is_empty() {
        sections.push(with(setting_section("savedHubs", shared::SAVED_HUBS, rows), saved_hub_heading()));
    } else if !rows.is_empty() {
        sections.push(with(section("otherHubs", "", rows), json!({ "kind": "settingContinuation" })));
    }
    if app.ui.set.hub_add_open {
        let base = "settings.flow.addHub";
        let fields = [
            with(field("address", shared::ADD_HUB_ADDRESS, &app.ui.hub_add.0, ""), json!({
                "anchor": format!("{base}.field.address"), "required": true,
            })),
            with(field("label", shared::ADD_HUB_LABEL, &app.ui.hub_add.1, ""),
                json!({ "anchor": format!("{base}.field.label") })),
        ];
        let form = json!({ "id": "input", "layout": "form", "detail": shared::ADD_HUB_NOTE,
            "status": app.hub_add_error(), "tone": "error", "fields": fields, "actions": [
                submit_button(base, "hubs.add", shared::ADD_HUB_SUBMIT),
                cancel_button(base, "hubs.closeAdd"),
            ],
        });
        sections.push(panel("addHub", shared::ADD_HUB, base, form));
    }
    sections.extend(remove_local_panel(app));
    let mut status = reclaim_rows(app);
    if let Some(line) = app.local_hub_busy() {
        status.push(json!({ "id": "localBusy", "detail": line }));
    }
    if let Some(error) = app.local_hub_error() {
        status.push(json!({ "id": "localError", "status": error, "tone": "error" }));
    }
    if app.can_run_hub_here() {
        use crate::app::local_choice::copy;
        let control = with(action("hubs.runHere", copy::RUN_HERE, true), json!({
            "kind": "quiet", "anchor": "settings.row.runHubHere.action.activate", "explicit": true,
        }));
        status.push(json!({ "id": "runHubHere", "layout": "setting", "anchor": "settings.row.runHubHere",
            "label": "Local hub", "detail": copy::RUN_HERE_DETAIL, "actions": [control] }));
    }
    if !status.is_empty() {
        sections.push(section("hubStatus", "", status));
    }
    json!({ "sections": sections })
}

#[cfg(feature = "hub")]
fn rename(hub: &str, own_name: &str, label: &str) -> Value {
    let base = "settings.flow.renameHub";
    json!({ "id": hub, "layout": "form", "fields": [
        with(field("label", "Label", label, &format!("Default: {own_name}")),
            json!({ "anchor": format!("{base}.field.label") })),
    ], "actions": [
        submit_button(base, "hubs.saveRename", "Save"),
        cancel_button(base, "hubs.cancelRename"),
    ] })
}

#[cfg(feature = "hub")]
fn panel(id: &str, label: &str, anchor: &str, form: Value) -> Value {
    let layout = shared::HUB_FORM_LAYOUT;
    let form = with(form, json!({
        "panelTextFieldGap": layout.field_gap,
        "formActions": { "gapBefore": layout.actions_gap, "spacing": layout.actions_spacing, "noteGap": layout.note_gap },
    }));
    with(section(id, label, vec![form]), json!({ "kind": "panel", "anchor": anchor, "focus": true, "tightTitle": true }))
}

#[cfg(feature = "hub")]
fn submit_button(base: &str, id: &str, label: &str) -> Value {
    submit(primary(with(action(id, label, true), json!({ "anchor": format!("{base}.action.submit") }))), false)
}

#[cfg(feature = "hub")]
fn cancel_button(base: &str, id: &str) -> Value {
    with(cancel(id, "Cancel"), json!({ "anchor": format!("{base}.action.cancel") }))
}

#[cfg(feature = "hub")]
fn saved_hub_heading() -> Value {
    json!({
        "detail": shared::SAVED_HUBS_NOTE, "inlineActions": true, "labelHeader": true,
        "headerActionOutset": yaac_core::design::settings::SECTION_ACTION_OUTSET,
        "actions": [
            with(action("hubs.openAdd", shared::ADD_HUB, true), json!({
                "kind": "quiet", "anchor": "settings.section.savedHubs.action.add",
            }))
        ],
    })
}
