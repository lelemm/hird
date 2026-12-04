//! Adapt the shared Targets page to the WPF Settings controls.
use super::*;
use yaac_core::settings::targets_page::{
    self as shared, ActionId, ActionStyle, ActionView, DistroControl, DistroInput, SectionId, Tone,
};

pub(super) fn model(app: &YaacApp) -> shared::TargetsPage {
    let draft = app.ui.set.wsl_add_open.then_some(DistroInput {
        distro: &app.ui.set.wsl_distro,
        user: &app.ui.set.wsl_user,
    });
    shared::targets_page(
        &app.client.state,
        app.host_windows,
        draft,
        crate::settings::targets::flow_view(app),
    )
}

fn section_action(section: SectionId, control: &ActionView) -> Value {
    let command = match control.id {
        ActionId::AddSsh => "ssh.add",
        ActionId::Import => "ssh.import",
        ActionId::OpenDistro => "wsl.open",
        _ => unreachable!("unexpected action in {:?}", section),
    };
    target_action(command, &format!("settings.section.{}.action.{}", section.as_str(), control.id.as_str()), control)
}

fn target_action(command: &str, anchor: &str, control: &ActionView) -> Value {
    let style = match control.style {
        ActionStyle::Primary => "primary",
        ActionStyle::Danger => "danger",
        ActionStyle::Quiet => "quiet",
    };
    with(action(command, &control.label, control.enabled), json!({
        "anchor": anchor, "kind": style, "detail": control.reason, "keyHint": control.key_hint,
    }))
}

fn status_tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Connected => "success",
        Tone::Working => "accent",
        Tone::Warning => "warning",
        Tone::Failed => "error",
        Tone::Neutral | Tone::Muted => "normal",
    }
}

pub(super) fn view(app: &YaacApp) -> Value {
    let page = model(app);
    let mut sections = Vec::new();
    for group in page.sections {
        let mut rows = Vec::new();
        for row in group.rows {
            let base = format!("settings.row.{}", row.id);
            let values = json!({ "target": row.target });
            let mut actions = Vec::new();
            for control in row.actions {
                let id = match control.id {
                    ActionId::Retry => "target.retry",
                    ActionId::UpdateDaemon => "target.updateDaemon",
                    ActionId::SetUp => "ssh.setupExisting",
                    ActionId::Revoke => "ssh.revoke",
                    ActionId::Remove => "target.remove",
                    _ => unreachable!("unexpected target row action"),
                };
                actions.push(args(target_action(id, &format!("{base}.action.{}", control.id.as_str()), &control),
                    values.clone()));
            }
            if let Some(on) = row.toggle {
                let command = if row.target.is_some() { "target.enabled" } else { "wsl.enabled" };
                let control = with(toggle(command, &row.name, on, true), json!({
                    "anchor": format!("{base}.toggle"), "iconOnly": true,
                }));
                actions.push(args(control, values));
            }
            rows.push(json!({
                "id": row.id, "anchor": base, "layout": "setting",
                "label": row.name, "detail": row.caption,
                "status": row.status.as_ref().map(|status| &status.text),
                "tone": row.status.as_ref().map(|status| status_tone(status.tone)), "actions": actions,
            }));
        }
        if let Some(note) = group.note {
            rows.push(json!({ "id": "note", "detail": note }));
        }
        sections.push(with(section(group.id.as_str(), &group.title, rows), json!({
            "anchor": format!("settings.section.{}", group.id.as_str()), "kind": "setting",
            "inlineActions": !group.actions.is_empty(),
            "actions": group.actions.iter().map(|item| section_action(group.id, item)).collect::<Vec<_>>(),
        })));
        if group.id == SectionId::Ssh {
            if let Some(panel) = &app.ui.set.ssh {
                sections.push(super::ssh_panel(app, panel));
            }
            if let Some(panel) = &app.ui.set.revoke {
                sections.push(super::revoke_panel(app, panel));
            }
            if app.ui.set.ssh.is_none() && app.ui.set.revoke.is_none()
                && let Some(flow) = &page.ssh_flow
            {
                sections.push(import(flow));
            }
        }
        if group.id == SectionId::Wsl && let Some(add) = &page.add_distro {
            sections.push(distro(app, add));
        }
    }
    json!({ "title": page.title, "sections": sections })
}

fn import(flow: &shared::Flow) -> Value {
    let rows = flow.statuses.iter().enumerate().map(|(index, state)| json!({
        "id": format!("status-{index}"), "status": state.text, "tone": status_tone(state.tone),
    })).collect();
    let mut actions: Vec<_> = flow.choices.iter().enumerate().map(|(index, item)| {
        let id = format!("ssh.importHost.{index}");
        args(action(&id, &item.label, item.enabled), json!({ "host": item.argument }))
    }).collect();
    actions.extend(flow.actions.iter().map(|item| cancel("ssh.close", &item.label)));
    with(section("sshImport", &flow.title, rows), json!({
        "kind": "panel", "detail": flow.note, "actions": actions,
    }))
}

fn distro(app: &YaacApp, add: &shared::AddDistro) -> Value {
    let base = "settings.flow.addDistro";
    let name = add.distro.id.as_str();
    let label = &add.distro.label;
    let (input, note, ready) = match &add.picker {
        DistroControl::Loading => (with(field(name, label, "", &add.distro.placeholder),
            json!({ "enabled": false })), None, false),
        DistroControl::Choose { options, selected } => {
            let options = options.iter().map(|option| with(action(&option.value, &option.label, true),
                json!({ "detail": option.detail }))).collect();
            (choice(name, label, selected.as_deref(), "wsl.choose", options), None, true)
        }
        DistroControl::Typed { message } => (field(name, label, &app.ui.set.wsl_distro, &add.distro.placeholder),
            Some(message), true),
    };
    let input = with(input, json!({ "anchor": format!("{base}.field.distro"), "required": true, "placeholder": add.distro.placeholder }));
    let user = with(field(add.user.id.as_str(), &add.user.label, &app.ui.set.wsl_user, &add.user.placeholder),
        json!({ "anchor": format!("{base}.field.user"), "detail": add.user.invalid, "validation": "noNull" }));
    let actions = add.actions.iter().map(|item| {
        let anchor = format!("{base}.action.{}", item.id.as_str());
        match item.id {
            ActionId::AddDistro => {
                let button = target_action("wsl.add", &anchor, item);
                submit(primary(with(button, json!({ "enabled": ready }))), true)
            }
            ActionId::Refresh => target_action("wsl.refresh", &anchor, item),
            ActionId::Close => with(cancel("wsl.close", &item.label), json!({ "anchor": anchor })),
            _ => unreachable!("unexpected distro action"),
        }
    }).collect::<Vec<_>>();
    with(section("wslAdd", &add.title, vec![json!({
        "id": "add", "layout": "form", "detail": note, "fields": [input, user], "actions": actions,
    }), json!({"id": "note", "detail": add.note})]), json!({ "kind": "panel", "anchor": base }))
}

pub(super) fn begin_confirmation(app: &mut YaacApp, target: &TargetId, id: ActionId) -> Result<(), String> {
    let page = model(app);
    let row = page.sections.iter().flat_map(|section| &section.rows)
        .find(|row| row.target.as_ref() == Some(target)).ok_or("The target is unavailable.")?;
    let item = row.actions.iter().find(|item| item.id == id && item.enabled)
        .ok_or("This action is unavailable.")?;
    let confirmation = item.confirm.as_deref().ok_or("This action needs a confirmation.")?;
    crate::settings::targets::begin_confirmation(app, confirmation.clone(), Some(target.clone()));
    Ok(())
}
