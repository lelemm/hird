//! Tailnet targets in the controller's Settings → Targets (docs/07-ui.md#targets): **Use
//! Tailscale…** on a connected SSH row, the Tailscale section with **Add machine…**, its
//! warnings, the tailnet **Remove**, and the Add machine flow. The model is the shared Targets
//! page's; every hub call goes through the client, which gives each state-changing one its own
//! operation id (invariant 10). Passwords and passphrases arrive in the command's values, are
//! moved into a zeroised secret and sent once (invariant 12).

use super::*;
use hird_core::settings::targets_page::{self as shared, ActionId, ActionView, FieldId, Flow, Step, Tone};

/// The shared Tailscale flow, bound to the Add machine draft.
pub(super) fn flow(app: &HirdApp) -> Option<Flow> {
    crate::settings::targets::tailnet_flow_view(app)
}

fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Connected => "success",
        Tone::Working => "accent",
        Tone::Warning => "warning",
        Tone::Failed => "error",
        Tone::Neutral | Tone::Muted => "normal",
    }
}

/// A target row's warnings, as rows under it.
pub(super) fn warning_rows(base: &str, warnings: &[shared::Status]) -> Vec<Value> {
    warnings
        .iter()
        .enumerate()
        .map(|(index, w)| json!({ "id": format!("{base}.warning.{index}"), "status": w.text, "detail": w.detail, "tone": tone(w.tone) }))
        .collect()
}

/// The command of a flow action, or `None` for those the native field draws itself.
fn flow_command(control: &ActionView) -> Option<&'static str> {
    Some(match control.id {
        ActionId::ReachMachine => "tailnet.reach",
        ActionId::Back => "tailnet.back",
        ActionId::ConfirmHost => "tailnet.confirmHost",
        ActionId::Connect => "tailnet.signIn",
        ActionId::TryAgain => "tailnet.tryAgain",
        ActionId::Done | ActionId::Close => "tailnet.close",
        ActionId::DismissInterrupted => "tailnet.dismissInterrupted",
        _ => return None,
    })
}

/// The Tailscale flow as a panel.
pub(super) fn panel(app: &HirdApp, flow: &Flow) -> Value {
    let base = format!("settings.tailnetFlow.{}", flow.step.as_str());
    let mut rows = Vec::new();
    if let Some(summary) = &flow.summary {
        rows.push(json!({ "id": "summary", "detail": summary, "flowSummary": true }));
    }
    rows.extend(flow.statuses.iter().enumerate().map(|(index, s)| {
        json!({ "id": format!("status-{index}"), "status": s.text, "detail": s.detail, "tone": tone(s.tone),
            "flowStatus": { "glyph": s.flow_mark().glyph(), "tone": tone(s.tone) } })
    }));
    if flow.step == Step::Machines && !flow.choices.is_empty() {
        let actions: Vec<_> = flow
            .choices
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let node = item.argument.clone().unwrap_or_default();
                let mut button = args(action("tailnet.choose", &item.label, item.enabled), json!({ "node": node }));
                button["id"] = json!(format!("tailnet.choose.{index}"));
                button["anchor"] = json!(format!("{base}.action.{}.{node}", item.id.as_str()));
                button
            })
            .collect();
        rows.push(json!({ "id": "machines", "layout": "form", "actions": actions }));
    }
    if let Some(code) = &flow.code {
        let actions = code
            .action
            .as_ref()
            .map(|c| vec![with(action("tailnet.copy", &c.label, c.enabled), json!({ "kind": "copy", "text": code.text }))])
            .unwrap_or_default();
        rows.push(json!({ "id": "code", "label": code.label, "layout": "code", "detail": code.text, "actions": actions }));
    }
    let draft = app.ui.set.tailnet_draft.as_ref();
    let mut fields = Vec::new();
    if flow.step == Step::SignIn {
        let method = |id| if id == ActionId::Password { "password" } else { "key" };
        let options = flow.choices.iter().map(|item| action(method(item.id), &item.label, item.enabled)).collect();
        fields.push(with(choice("method", "Sign-in method", flow.selected.map(method), "tailnet.method", options), json!({ "type": "radio" })));
    }
    for f in &flow.fields {
        let detail = f.invalid.as_ref().or(f.detail.as_ref());
        fields.push(match f.id {
            FieldId::Password | FieldId::Passphrase => {
                json!({ "id": f.id.as_str(), "label": f.label, "type": "password", "show": true, "detail": detail })
            }
            FieldId::KeyPath => key_file_field(app, draft.map_or("", |d| d.key_path.as_str())),
            id => {
                let value = match id {
                    FieldId::Name => draft.map_or("", |d| d.name.as_str()),
                    FieldId::User => draft.map_or("", |d| d.user.as_str()),
                    _ => "",
                };
                with(field(id.as_str(), &f.label, value, &f.placeholder), json!({ "detail": detail }))
            }
        });
    }
    let actions: Vec<_> = flow
        .actions
        .iter()
        .filter_map(|control| {
            let command = flow_command(control)?;
            let button = with(action(command, &control.label, control.enabled), json!({
                "anchor": format!("{base}.action.{}", control.id.as_str()), "detail": control.reason,
            }));
            Some(match control.id {
                ActionId::Close => with(button, json!({ "cancel": true })),
                ActionId::ReachMachine | ActionId::Connect => submit(primary(button), false),
                ActionId::Done | ActionId::ConfirmHost | ActionId::TryAgain | ActionId::DismissInterrupted => primary(button),
                _ => button,
            })
        })
        .collect();
    if !fields.is_empty() || !actions.is_empty() || flow.note.is_some() {
        rows.push(json!({ "id": "input", "layout": "form", "detail": flow.note, "fields": fields, "actions": actions }));
    }
    with(section("tailnetFlow", &flow.title, rows), json!({ "kind": "panel", "anchor": base, "focus": true }))
}

/// An inline confirmation (Android): the shared model's text and buttons for this target's
/// row action.
pub(super) fn confirm_row(app: &HirdApp, target: &TargetId, opener: ActionId) -> Option<Value> {
    let page = targets::model(app);
    let row = page.sections.iter().flat_map(|s| &s.rows).find(|r| r.target.as_ref() == Some(target))?;
    let confirm = row.actions.iter().find(|a| a.id == opener)?.confirm.as_deref()?;
    let context = json!({ "target": target });
    let actions: Vec<_> = confirm
        .actions
        .iter()
        .filter_map(|a| {
            Some(match a.id {
                ActionId::RemoveOnly => args(action("target.removeOnly", &a.label, a.enabled), context.clone()),
                ActionId::RevokeFirst => args(action("ssh.revoke", &a.label, a.enabled), context.clone()),
                ActionId::RemoveTailnet => args(action("tailnet.remove", &a.label, a.enabled), context.clone()),
                ActionId::SwitchTailnet => primary(args(action("tailnet.switch", &a.label, a.enabled), context.clone())),
                ActionId::Close if opener == ActionId::UseTailscale => cancel("tailnet.confirmCancel", &a.label),
                ActionId::Close => cancel("target.removeCancel", &a.label),
                _ => return None,
            })
        })
        .collect();
    Some(json!({ "id": format!("confirm:{target}"), "label": confirm.body, "layout": "form", "actions": actions }))
}

/// The Tailscale section on Android: tailnet rows (with warnings and their inline Remove
/// confirmation), **Add machine…**, and the section's note.
pub(super) fn android_section(app: &HirdApp) -> Option<Value> {
    let page = targets::model(app);
    let group = page.sections.into_iter().find(|s| s.id == shared::SectionId::Tailnet)?;
    let mut rows = Vec::new();
    for row in &group.rows {
        let context = json!({ "target": row.target });
        let mut actions = Vec::new();
        if let Some(on) = row.toggle {
            actions.push(args(toggle("target.enabled", "Enabled", on, true), context.clone()));
        }
        for control in &row.actions {
            let command = match control.id {
                ActionId::Retry => "target.retry",
                ActionId::UpdateDaemon => "target.updateDaemon",
                ActionId::Remove => "target.remove",
                _ => continue,
            };
            actions.push(args(with(action(command, &control.label, control.enabled), json!({ "detail": control.reason })), context.clone()));
        }
        let status = row.status.as_ref().map(|s| s.text.as_str());
        rows.push(json!({ "id": row.id, "label": row.name, "status": status, "detail": row.caption, "bold": true,
            "tone": if row.status.as_ref().is_some_and(|s| s.tone == Tone::Muted) { "muted" } else { "normal" },
            "actions": actions }));
        rows.extend(warning_rows(&row.id, &row.warnings));
        if let Some(target) = &row.target
            && app.ui.set.remove_confirm.as_ref() == Some(target)
        {
            rows.extend(confirm_row(app, target, ActionId::Remove));
        }
    }
    for control in &group.actions {
        if control.id == ActionId::AddMachine {
            rows.push(json!({ "id": "addMachine", "layout": "form",
                "actions": [with(action("tailnet.add", &control.label, control.enabled), json!({ "detail": control.reason }))] }));
        }
    }
    if let Some(note) = &group.note {
        rows.push(json!({ "id": "note", "detail": note }));
    }
    Some(section("tailnet", &group.title, rows))
}

/// Move to Tailscale on the phone, which only follows a run (owner, 2026-12-18): the run card at
/// the top of Settings → Targets, read-only.
pub(super) fn run_card(app: &HirdApp) -> Option<Value> {
    let run = app.client.state.tailnet.run.as_ref()?;
    let card = hird_core::tailnet_wizard::run_card(run, true);
    let mut rows = vec![json!({ "id": "text", "label": card.text, "detail": card.detail, "bold": true,
        "actions": [primary(action("tailnet.runOpen", "Open", true))] })];
    if hird_core::tailnet_wizard::over(run) {
        rows.push(json!({ "id": "note", "detail": hird_core::tailnet_wizard::PHONE_CHANGE }));
    }
    Some(with(section("tailnetRun", hird_core::tailnet_wizard::TITLE, rows), json!({ "kind": "panel" })))
}

/// The phone's read-only run page: every target's state and reason, no actions but Back.
pub(super) fn run_page(app: &HirdApp) -> Option<Value> {
    let run = app.client.state.tailnet.run.as_ref()?;
    let v = hird_core::tailnet_wizard::phone_view(run);
    let tone = |t: hird_core::tailnet_wizard::Tone| match t {
        hird_core::tailnet_wizard::Tone::Good => "success",
        hird_core::tailnet_wizard::Tone::Working => "accent",
        hird_core::tailnet_wizard::Tone::Warning => "warning",
        hird_core::tailnet_wizard::Tone::Failed => "error",
        hird_core::tailnet_wizard::Tone::Muted => "muted",
        hird_core::tailnet_wizard::Tone::Normal => "normal",
    };
    let mut rows = vec![json!({ "id": "intro", "detail": v.intro })];
    if let Some(summary) = &v.summary {
        rows.push(json!({ "id": "summary", "label": summary, "bold": true }));
    }
    for r in &v.rows {
        let detail = r.lines.iter().map(|l| match &l.code {
            Some(c) => format!("{} {c}", l.text),
            None => l.text.clone(),
        }).collect::<Vec<_>>().join("\n");
        rows.push(json!({ "id": format!("run:{}", r.target), "label": r.label, "status": r.state, "tone": tone(r.tone),
            "detail": (!detail.is_empty()).then_some(detail), "bold": true }));
    }
    for (index, note) in v.notes.iter().enumerate() {
        rows.push(json!({ "id": format!("note-{index}"), "detail": note }));
    }
    rows.push(json!({ "id": "back", "layout": "form", "actions": [cancel("tailnet.runBack", "Back")] }));
    Some(section("tailnetRun", &v.title, rows))
}

fn secret_value(values: &Value, key: &str) -> Secret {
    let mut out = Secret::new();
    for c in values[key].as_str().unwrap_or_default().chars() {
        out.push(c);
    }
    out
}

pub(super) fn command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    let android = app.ui.platform == hird_core::input::Platform::Android;
    match id {
        "tailnet.add" => {
            if !crate::settings::targets::open_add_machine(app) {
                return Err(hird_core::settings::TAILNET_BUSY.into());
            }
        }
        id if id.starts_with("tailnet.choose") => {
            let node = string(values, "node");
            if !app.client.tailnet_add_choose(node) {
                return Err("This machine is not listed any more.".into());
            }
            let name = app.client.state.tailnet.add.as_ref().map(|a| a.name.clone()).unwrap_or_default();
            if let Some(draft) = &mut app.ui.set.tailnet_draft {
                draft.name = name;
            }
        }
        "tailnet.back" => app.client.tailnet_add_back(),
        "tailnet.reach" => {
            let (name, user) = (string(values, "name").to_owned(), string(values, "user").to_owned());
            if let Some(draft) = &mut app.ui.set.tailnet_draft {
                draft.name.clone_from(&name);
                draft.user.clone_from(&user);
            }
            if !app.client.tailnet_add_reach(&name, &user) {
                return Err("The Add machine form has closed.".into());
            }
        }
        "tailnet.confirmHost" => {
            if !app.client.tailnet_add_confirm() {
                return Err("The fingerprint confirmation has closed.".into());
            }
        }
        "tailnet.method" | "tailnet.signIn" => {
            let method = match string(values, "method") {
                "password" => SignInMethod::Password,
                "key" => SignInMethod::KeyFile,
                _ => return Err("Choose how to sign in.".into()),
            };
            let draft = app.ui.set.tailnet_draft.as_mut().ok_or("The sign-in form has closed.")?;
            draft.method = method;
            if id == "tailnet.signIn" {
                let credential = match method {
                    SignInMethod::Password => Credential::Password(secret_value(values, "password")),
                    SignInMethod::KeyFile => {
                        let path = string(values, "keyPath").trim().to_owned();
                        draft.key_path.clone_from(&path);
                        let passphrase = secret_value(values, "passphrase");
                        Credential::KeyFile { path, passphrase: (!passphrase.is_empty()).then_some(passphrase) }
                    }
                };
                app.client.tailnet_add_sign_in(credential);
            }
        }
        "tailnet.tryAgain" => app.client.tailnet_add_try_again(),
        "tailnet.dismissInterrupted" => app.client.tailnet_dismiss_interrupted(),
        "tailnet.close" => {
            if app.client.state.tailnet.op.is_some() {
                app.client.tailnet_close_op();
            } else {
                app.client.tailnet_add_close();
                if app.client.state.tailnet.add.is_none() {
                    app.ui.set.tailnet_draft = None;
                }
            }
        }
        // Move to Tailscale starts on the desktop only; the phone follows a run (owner,
        // 2026-12-18).
        "tailnet.move" if !android => {
            if !app.client.tailnet_wizard_open(None) {
                return Err("Move to Tailscale is unavailable.".into());
            }
        }
        "tailnet.backToSsh" | "tailnet.forgetSsh" if !android => {
            let target = target_id(app, values)?;
            let opener = if id == "tailnet.backToSsh" { ActionId::BackToSsh } else { ActionId::ForgetSsh };
            return targets::begin_confirmation(app, &target, opener);
        }
        "tailnet.runOpen" => app.ui.set.tailnet_run_open = app.client.state.tailnet.run.is_some(),
        "tailnet.runBack" => app.ui.set.tailnet_run_open = false,
        "tailnet.useTailscale" if !android && app.client.state.hub.tailnet_migrate => {
            let target = target_id(app, values)?;
            if !app.client.tailnet_wizard_open(Some([target].into())) {
                return Err("Move to Tailscale is unavailable.".into());
            }
        }
        "tailnet.useTailscale" if android && app.client.state.hub.tailnet_migrate => {
            return Err(hird_core::tailnet_wizard::PHONE_LINE.into());
        }
        "tailnet.useTailscale" => {
            let target = target_id(app, values)?;
            if !android {
                return targets::begin_confirmation(app, &target, ActionId::UseTailscale);
            }
            confirm_row(app, &target, ActionId::UseTailscale).ok_or("Use Tailscale is unavailable.")?;
            app.ui.set.tailnet_confirm = Some(target);
        }
        "tailnet.switch" => {
            let target = target_id(app, values)?;
            if app.ui.set.tailnet_confirm.as_ref() != Some(&target) {
                return Err("The confirmation has closed.".into());
            }
            app.ui.set.tailnet_confirm = None;
            app.apply(vec![Action::TailnetSwitch(target)]);
        }
        "tailnet.remove" => {
            let target = target_id(app, values)?;
            if app.ui.set.remove_confirm.as_ref() != Some(&target) {
                return Err("The removal confirmation has closed.".into());
            }
            app.ui.set.remove_confirm = None;
            app.apply(vec![Action::TailnetRemove(target)]);
        }
        "tailnet.confirmCancel" => app.ui.set.tailnet_confirm = None,
        "tailnet.copy" => return Err("Clipboard is unavailable. Select the key line to copy it.".into()),
        _ => return Err("This Tailscale action is unavailable.".into()),
    }
    Ok(())
}
