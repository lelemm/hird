//! Adapt the shared Targets page to the Android Settings controls.
use super::*;
use hird_core::settings::targets_page::{
    self as shared, ActionId, ActionStyle, ActionView, DistroControl, DistroInput, FieldId, SectionId, Step, Tone,
};

pub(super) fn model(app: &HirdApp) -> shared::TargetsPage {
    let draft = app.ui.set.wsl_add_open.then_some(DistroInput {
        distro: &app.ui.set.wsl_distro,
        user: &app.ui.set.wsl_user,
    });
    let mut page = shared::targets_page(
        &app.client.state,
        app.host_windows,
        draft,
        crate::settings::targets::flow_view(app),
    );
    page.tailnet_flow = super::tailnet::flow(app);
    page
}

fn section_action(section: SectionId, control: &ActionView) -> Value {
    let command = match control.id {
        ActionId::AddSsh => "ssh.add",
        ActionId::Import => "ssh.import",
        ActionId::OpenDistro => "wsl.open",
        ActionId::AddMachine => "tailnet.add",
        ActionId::MoveToTailscale => "tailnet.move",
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
        "slot": control.id.row_slot().as_str(),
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

pub(super) fn view(app: &HirdApp) -> Value {
    let page = model(app);
    let ssh_focus_return = page.ssh_flow.as_ref().map(|_| {
        let target = app.ui.set.revoke.as_ref().map(|panel| &panel.target)
            .or_else(|| app.ui.set.ssh.as_ref().and_then(|panel| panel.existing.as_ref()));
        shared::ssh_focus_fallbacks(&page, target)
    });
    let mut sections = Vec::new();
    for group in page.sections {
        let note_gap = group.note_gap();
        let mut rows = Vec::new();
        let names: Vec<_> = group.rows.iter().filter_map(|r| Some((r.target.clone()?, r.name.clone()))).collect();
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
                    ActionId::Defaults => "target.defaults",
                    // Edited on the desktop for now; the row's caption names it here too.
                    ActionId::ProjectsFolder => continue,
                    ActionId::UseTailscale => "tailnet.useTailscale",
                    ActionId::BackToSsh => "tailnet.backToSsh",
                    ActionId::ForgetSsh => "tailnet.forgetSsh",
                    _ => unreachable!("unexpected target row action"),
                };
                actions.push(args(target_action(id, &format!("{base}.action.{}", control.id.as_str()), &control),
                    values.clone()));
            }
            if let Some(on) = row.toggle {
                let command = if row.target.is_some() { "target.enabled" } else { "wsl.enabled" };
                let control = with(toggle(command, &row.name, on, true), json!({
                    "anchor": format!("{base}.toggle"), "iconOnly": true, "slot": "toggle",
                }));
                actions.push(args(control, values));
            }
            rows.push(json!({
                "id": row.id, "anchor": base, "layout": "setting", "targetRow": true,
                "label": row.name, "detail": row.caption, "bold": row.kind != shared::RowKind::WslIntegration,
                "status": row.status.as_ref().map(|status| &status.text),
                "tone": if row.status.as_ref().is_some_and(|status| status.tone == Tone::Muted) { "muted" } else { "normal" },
                "actions": actions,
            }));
            rows.extend(super::tailnet::warning_rows(&base, &row.warnings));
        }
        if let Some(note) = group.note {
            rows.push(json!({
                "id": "note", "detail": note, "targetNoteLine": hird_core::design::text::CAPTION_PARAGRAPH.line,
                "noteGap": note_gap,
            }));
        }
        sections.push(with(section(group.id.as_str(), &group.title, rows), json!({
            "anchor": format!("settings.section.{}", group.id.as_str()), "kind": "setting",
            "targetSlots": ActionId::ROW_SLOTS.map(ActionId::as_str), "inlineActions": !group.actions.is_empty(),
            "targetHeader": (!group.actions.is_empty()).then_some(shared::TARGET_HEADER),
            "actions": group.actions.iter().map(|item| section_action(group.id, item)).collect::<Vec<_>>(),
        })));
        if let Some(plate) = &app.ui.set.target_defaults
            && let Some((_, name)) = names.iter().find(|(t, _)| *t == plate.target)
        {
            sections.push(defaults(app, plate, name));
        }
        if group.id == SectionId::Ssh && let Some(flow) = &page.ssh_flow {
            let mut panel = ssh_flow(app, flow);
            panel["focusReturn"] = json!(ssh_focus_return);
            sections.push(panel);
        }
        if group.id == SectionId::Tailnet && let Some(flow) = &page.tailnet_flow {
            sections.push(super::tailnet::panel(app, flow));
        }
        if group.id == SectionId::Wsl && let Some(add) = &page.add_distro {
            sections.push(distro(app, add));
        }
    }
    json!({ "title": page.title, "sections": sections })
}

fn ssh_flow(app: &HirdApp, flow: &shared::Flow) -> Value {
    let base = format!("settings.flow.{}", flow.step.as_str());
    let mut rows = Vec::new();
    if let Some(summary) = &flow.summary {
        rows.push(json!({ "id": "summary", "detail": summary, "flowSummary": true }));
    }
    rows.extend(flow.statuses.iter().enumerate().map(|(index, state)| {
        let first_gap = if index == 0 { shared::SSH_SIGN_IN_LAYOUT.field_group_gap } else { 0.0 };
        json!({
            "id": format!("status-{index}"), "status": state.text, "detail": state.detail,
            "flowStatus": { "glyph": state.flow_mark().glyph(), "tone": status_tone(state.tone), "gapBefore": first_gap },
        })
    }));
    if flow.step == Step::Import {
        let actions: Vec<_> = flow.choices.iter().enumerate().map(|(index, item)| {
            let command = format!("ssh.importHost.{index}");
            let alias = item.argument.as_deref().unwrap_or_default();
            let anchor = format!("{base}.action.{}.{alias}", item.id.as_str());
            args(target_action(&command, &anchor, item), json!({ "host": alias }))
        }).collect();
        rows.push(json!({ "id": "hosts", "layout": "form", "actions": actions }));
    }
    if let Some(code) = &flow.code {
        let actions = code.action.as_ref().map(|control| vec![with(
            target_action("ssh.copy", &format!("{base}.action.copy"), control),
            json!({ "kind": "copy", "text": code.text }),
        )]).unwrap_or_default();
        rows.push(json!({ "id": "code", "label": code.label, "layout": "code", "detail": code.text,
            "codeAnchor": format!("{base}.code"), "actions": actions }));
    }

    let mut fields = Vec::new();
    if let Some(panel) = &app.ui.set.ssh {
        if flow.step == Step::SignIn {
            let method = |id| if id == ActionId::Password { "password" } else { "key" };
            let options = flow.choices.iter().map(|item| with(action(method(item.id), &item.label, item.enabled),
                json!({ "anchor": format!("{base}.action.{}", item.id.as_str()) })))
                .collect();
            fields.push(with(choice("method", "", flow.selected.map(method), "ssh.method", options),
                json!({ "type": "radio" })));
        }
        for descriptor in &flow.fields {
            let draft: &str = match descriptor.id {
                FieldId::Name => &panel.name,
                FieldId::User => &panel.user,
                FieldId::Host => &panel.host,
                FieldId::Port => &panel.port,
                FieldId::KeyPath => &panel.key_path,
                _ => "",
            };
            let control = |id| flow.actions.iter().find(|item| item.id == id);
            let reveal = control(ActionId::Reveal);
            let browse = control(ActionId::Browse);
            let mut input = with(field(descriptor.id.as_str(), &descriptor.label, draft, &descriptor.placeholder), json!({
                "anchor": format!("{base}.field.{}", descriptor.id.as_str()),
                "detail": descriptor.invalid.as_ref().or(descriptor.detail.as_ref()),
                "required": matches!(descriptor.id, FieldId::Host | FieldId::Port),
            }));
            match descriptor.id {
                FieldId::Port => input["validation"] = json!("port"),
                FieldId::Password | FieldId::Passphrase => {
                    // The native credential stays in the field until Connect is explicitly invoked.
                    input["type"] = json!("password");
                    input["show"] = json!(reveal.is_some());
                    input["showLabel"] = json!(shared::SHOW_CREDENTIAL);
                    input["hideLabel"] = json!(shared::HIDE_CREDENTIAL);
                    input["actionAnchor"] = json!(reveal.map(|action| format!("{base}.action.{}", action.id.as_str())));
                }
                FieldId::KeyPath if browse.is_some() => {
                    input["type"] = json!("file");
                    input["browseLabel"] = json!(browse.map(|item| &item.label));
                    input["actionAnchor"] = json!(browse.map(|action| format!("{base}.action.{}", action.id.as_str())));
                }
                _ => {}
            }
            fields.push(input);
        }
    }
    let actions: Vec<_> = flow.actions.iter().filter_map(|control| {
        let id = match control.id {
            ActionId::Probe => "ssh.setup",
            ActionId::ConfirmHost => "ssh.confirmHost",
            ActionId::Connect => "ssh.signIn",
            ActionId::Done => "ssh.close",
            ActionId::RevokeReady => "ssh.revokeReady",
            ActionId::TryAgain => "ssh.tryAgain",
            ActionId::RetryRevoke => "ssh.revokeRetry",
            ActionId::RemovedByHand => "ssh.revokeRemoved",
            ActionId::Close => match flow.step {
                Step::Revoked | Step::CouldNotRevoke => "ssh.revokeClose",
                _ => "ssh.close",
            },
            ActionId::Reveal | ActionId::Browse => return None,
            _ => unreachable!("unexpected SSH flow action"),
        };
        let anchor = format!("{base}.action.{}", control.id.as_str());
        let button = target_action(id, &anchor, control);
        Some(match control.id {
            ActionId::Close => with(button, json!({ "cancel": true })),
            ActionId::Probe => submit(primary(with(button, json!({ "enabled": true }))), false),
            ActionId::Connect => submit(primary(button), false),
            ActionId::Done | ActionId::ConfirmHost | ActionId::TryAgain | ActionId::RetryRevoke => primary(button),
            _ => button,
        })
    }).collect();
    let layout = shared::SSH_FLOW_ACTIONS_LAYOUT;
    rows.push(json!({
        "id": "input", "layout": "form", "detail": flow.note, "fields": fields, "actions": actions,
        "formActions": { "gapBefore": layout.gap_before, "spacing": layout.spacing, "noteGap": layout.note_gap },
        "sshSignIn": (flow.step == Step::SignIn).then(|| {
            let layout = shared::SSH_SIGN_IN_LAYOUT;
            json!({ "columnGap": layout.column_gap, "groupGap": layout.field_group_gap,
                "fieldWidthAtLeast": layout.field_width_at_least })
        }),
    }));
    with(section(flow.step.as_str(), &flow.title, rows), json!({
        "kind": "panel", "anchor": base, "focus": true, "tightTitle": true,
    }))
}

fn distro(app: &HirdApp, add: &shared::AddDistro) -> Value {
    let base = "settings.flow.addDistro";
    let name = add.distro.id.as_str();
    let label = &add.distro.label;
    let (input, note, ready) = match &add.picker {
        DistroControl::Loading => (with(field(name, label, "", &add.distro.placeholder),
            json!({ "enabled": false })), None, false),
        DistroControl::Choose { options, selected } => {
            let options = options.iter().map(|option| with(action(&option.value, &option.label, true),
                json!({ "detail": option.detail }))).collect();
            (with(choice(name, label, selected.as_deref(), "wsl.choose", options),
                json!({ "type": "selector", "menu": "wsl", "menuLayout": shared::DISTRO_MENU })), None, true)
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
            ActionId::Close => with(target_action("wsl.close", &anchor, item), json!({ "cancel": true })),
            _ => unreachable!("unexpected distro action"),
        }
    }).collect::<Vec<_>>();
    let reason = if add.user.invalid.is_none() {
        add.actions.iter().find_map(|item| item.reason.as_deref())
    } else {
        None
    };
    with(section("wslAdd", &add.title, vec![json!({
        "id": "add", "layout": "form", "distroLayout": true, "distroNote": add.note, "distroHelp": note,
        "distroReason": reason, "distroReasonAnchor": format!("{base}.reason"),
        "fields": [input, user], "actions": actions,
    })]), json!({ "kind": "panel", "anchor": base, "focus": true, "tightTitle": true }))
}

pub(super) fn begin_confirmation(app: &mut HirdApp, target: &TargetId, id: ActionId) -> Result<(), String> {
    let page = model(app);
    let row = page.sections.iter().flat_map(|section| &section.rows)
        .find(|row| row.target.as_ref() == Some(target)).ok_or("The target is unavailable.")?;
    let item = row.actions.iter().find(|item| item.id == id && item.enabled)
        .ok_or("This action is unavailable.")?;
    let confirmation = item.confirm.as_deref().ok_or("This action needs a confirmation.")?;
    crate::settings::targets::begin_confirmation(app, confirmation.clone(), Some(target.clone()));
    Ok(())
}

pub(super) fn confirm_ready_revoke(app: &mut HirdApp) -> Result<(), String> {
    let flow = crate::settings::targets::flow_view(app).ok_or("The setup panel has closed.")?;
    let confirm = flow.actions.iter().find(|item| item.id == ActionId::RevokeReady)
        .and_then(|item| item.confirm.as_deref()).ok_or("HIRD installed no key on this server.")?;
    crate::settings::targets::begin_confirmation(app, confirm.clone(), None);
    Ok(())
}

/// **Defaults…** (target-default-tier) as a panel under its section: the radio list, then Save
/// (with Android's own confirmation when it saves Full access, asked once) and Cancel.
pub(super) fn defaults(app: &HirdApp, plate: &hird_core::target_defaults::Plate, name: &str) -> Value {
    use hird_core::target_defaults as td;
    let base = "settings.flow.targetDefaults";
    let options = td::options().into_iter().map(|o| with(action(o.key, o.label, true),
        json!({ "detail": o.detail, "anchor": format!("{base}.{}", o.key) }))).collect();
    let mut tier = choice("tier", td::FIELD, Some(plate.key), "targetDefaults.set", options);
    tier["type"] = json!("radio");
    let blocked = plate.save_blocked(&app.client.state);
    let mut save = submit(primary(with(action("targetDefaults.save", td::SAVE, blocked.is_none()),
        json!({ "anchor": format!("{base}.action.save"), "detail": blocked }))), false);
    if plate.needs_confirmation() {
        save["confirm"] = json!({ "title": td::confirm_title(name), "text": td::confirm_body(name), "ok": td::CONFIRM_FULL_ACCESS });
        // The confirmation's button in the danger colour; never the panel's default action.
        save["kind"] = json!("danger");
        save["default"] = json!(false);
    }
    let close = with(action("targetDefaults.cancel", "Cancel", true),
        json!({ "cancel": true, "anchor": format!("{base}.action.cancel") }));
    let detail = match &plate.error { Some(e) => format!("{}\n{e}", td::NOTE), None => td::NOTE.to_owned() };
    with(section("targetDefaults", &format!("{} · {name}", td::TITLE), vec![json!({
        "id": "input", "layout": "form", "detail": detail, "fields": [tier], "actions": [save, close],
    })]), json!({ "kind": "panel", "anchor": base, "focus": true, "tightTitle": true }))
}
