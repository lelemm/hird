//! Settings and first run projected from the same app state as the egui window.

use super::*;
use crate::settings::{RevokePanel, SshPanel};
use hird_core::attention::Mark;
use hird_core::commands::{self as keys, Scope};
use hird_core::components::{self, Component, ComponentStatus};
use hird_core::display::{Host, in_use_line};
use hird_core::first_run;
use hird_core::keys::{Chord, MouseButton, canonical_key, format_chords};
use hird_core::prefs::SendKey;
use hird_core::settings::agent_calls as calls;
use hird_core::settings::{self as model, DistroPicker, SshAction, TargetAction};
use hird_core::ssh_setup::{
    Credential, Phase, Revoke, RevokePhase, Secret, SetupRecord, SignInMethod, SshConn, SshSetup,
    StepMark, form_ready,
};
use hird_core::state::HelloOutcome;
use hird_protocol::attach::{ConnectionStatus, SshTransport, TargetTransport, WslTransport};
use hird_protocol::{InstanceId, TargetId};

mod appearance_surface;
mod auxiliary;
mod hubs;
mod targets;
mod tailnet;
pub(super) mod projects;
mod browsers;
mod tags;

const REPOSITORY: &str = "https://github.com/lelemm/hird";

fn action(id: &str, label: &str, enabled: bool) -> Value {
    json!({ "id": id, "label": label, "enabled": enabled })
}

fn with(mut value: Value, props: Value) -> Value {
    if let (Some(value), Value::Object(props)) = (value.as_object_mut(), props) {
        value.extend(props);
    }
    value
}

fn args(mut action: Value, values: Value) -> Value {
    action["values"] = values;
    action
}

fn primary(action: Value) -> Value {
    with(action, json!({ "kind": "primary", "default": true }))
}

fn submit(action: Value, clear: bool) -> Value {
    with(action, json!({ "submit": true, "clear": clear }))
}

fn cancel(id: &str, title: &str) -> Value {
    with(
        action(id, title, true),
        json!({ "cancel": true, "detail": "Esc" }),
    )
}

fn toggle(id: &str, title: &str, on: bool, enabled: bool) -> Value {
    with(
        action(id, title, enabled),
        json!({ "kind": "toggle", "checked": on }),
    )
}

fn field(id: &str, label: &str, value: &str, placeholder: &str) -> Value {
    json!({ "id": id, "label": label, "value": value, "placeholder": placeholder })
}

fn choice(id: &str, label: &str, value: Option<&str>, action: &str, options: Vec<Value>) -> Value {
    let mut field =
        json!({ "id": id, "label": label, "type": "choice", "value": value, "action": action });
    field["options"] = Value::Array(options);
    field
}

fn section(id: &str, title: &str, rows: Vec<Value>) -> Value {
    let mut section = json!({ "id": id, "title": title });
    section["rows"] = Value::Array(rows);
    section
}

fn setting_section(id: &str, label: &str, rows: Vec<Value>) -> Value {
    with(section(id, label, rows), json!({
        "kind": "setting", "anchor": format!("settings.section.{id}"),
    }))
}

fn tone(mark: Mark) -> &'static str {
    match mark {
        Mark::Done => "success",
        Mark::NeedsYou | Mark::Paused => "warning",
        Mark::Failed => "error",
        Mark::Running | Mark::Waiting | Mark::Background => "accent",
        _ => "normal",
    }
}

fn settings_target<'a>(app: &'a HirdApp, target: Option<&'a TargetId>) -> Option<&'a TargetId> {
    let state = &app.client.state;
    target.or(app.ui.set.providers_target.as_ref()).filter(|t| state.target(t).is_some()).or_else(|| {
        state
            .targets
            .iter()
            .find(|t| t.connected())
            .or_else(|| state.targets.first())
            .map(|t| &t.entry.id)
    })
}

pub(super) fn upkeep(app: &mut HirdApp, target: Option<&TargetId>) {
    crate::settings::targets::poll_import(app);
    projects::upkeep(app);
    if app.ui.settings && app.ui.settings_page == Page::Browsers {
        let targets: Vec<_> = app.client.state.targets.iter().map(|t| t.entry.id.clone()).collect();
        for id in targets { app.client.target_browser_refresh(&id); }
    }
    let mut actions = Vec::new();
    if let Some(s) = &mut app.ui.set.ssh
        && let Phase::Ready(record) = &s.setup.phase
        && !s.recorded
    {
        let conn = &s.setup.conn;
        let id = s
            .existing
            .clone()
            .unwrap_or_else(|| TargetId::new(conn.name.clone()));
        if s.existing.is_some() {
            actions.push(Action::TargetEnabled(id.clone(), true));
        } else {
            let transport = SshTransport {
                host: conn.host.clone(),
                port: (conn.port != 22).then_some(conn.port),
                user: Some(conn.user.clone()),
                via: None,
            };
            actions.push(Action::AddTarget(
                conn.name.clone(),
                TargetTransport::Ssh(transport),
            ));
        }
        actions.push(Action::SetRecord(id, record.clone()));
        s.recorded = true;
    }
    actions.extend(
        std::mem::take(&mut app.ui.set.records)
            .into_iter()
            .map(|(target, record)| Action::SetRecord(target, record)),
    );
    if app.ui.settings
        && app.ui.settings_page == Page::Providers
        && let Some(target) = settings_target(app, target).cloned()
        && let Some(record) = app
            .client
            .state
            .targets
            .iter_mut()
            .find(|t| t.entry.id == target && t.connected() && t.instance_configs.is_none())
    {
        record.instance_configs = Some(Vec::new());
        app.client.list_instances(&target);
    }
    if !actions.is_empty() {
        app.apply(actions);
    }
}

fn native_preferences(app: &HirdApp, page: Page) -> Option<model::preferences::PreferencesPage> {
    use model::preferences as preferences;
    if app.ui.platform == hird_core::input::Platform::Android { return None }
    Some(match page {
        Page::Notifications => preferences::notifications(app.client.state.hub.notifications),
        Page::Terminal => preferences::terminal(app.ui.terminal),
        Page::Approvals => preferences::approvals(&app.client.state),
        Page::Window => preferences::window(preferences::WindowInput {
            host: host(app), tray_supported: app.shell.has_tray(),
            tray_on_close: app.ui.tray_on_close, voice_language: &app.ui.voice_language,
            device_language: crate::voice_language::settings_device_language(app).as_deref(),
            display: &app.display.file, in_use: &app.display.in_use,
        }),
        _ => return None,
    })
}

pub(super) fn view(app: &HirdApp, target: Option<&TargetId>) -> Value {
    if !app.ui.settings && matches!(app.client.state.hub.outcome, HelloOutcome::WindowOutdated { .. } | HelloOutcome::HubOutdated { .. }) {
        let message = match &app.client.state.hub.outcome {
            HelloOutcome::WindowOutdated { message } => message.as_str(),
            _ => app.client.state.hub.last_error.as_deref().unwrap_or("The hub runs an older build of HIRD."),
        };
        return json!({
            "mode": "updateNeeded", "theme": app.ui.theme.id(), "title": "Update HIRD", "detail": message,
            "sections": [section("updates", "", update_rows(app))],
            "actions": [action("hubs.manage", "Hubs…", true)],
        });
    }
    if !app.ui.settings {
        #[cfg(feature = "hub")]
        if app.choosing_hub() {
            return with(choose_hub(app), json!({ "theme": app.ui.theme.id() }));
        }
        #[cfg(feature = "hub")]
        if let Some(detail) = app.hub_recovery() {
            let available = app.hub_change_unavailable().is_none();
            let mut actions = vec![
                primary(action("hubs.recoverRetry", "Try again", available)),
                action("hubs.manage", "Manage saved hubs…", true),
            ];
            actions.extend(app.hub_rows().into_iter().filter(|hub| !hub.selected).map(|hub|
                args(action("hubs.recoverSelect", &format!("Switch to {}", hub.name), available), json!({ "key": hub.key }))));
            return json!({
                "mode": "hubRecovery", "theme": app.ui.theme.id(), "title": "Can't connect to the hub",
                "detail": detail, "actions": actions, "footer": app.hub_change_unavailable()
            });
        }
        if first_run::is_first_run(&app.client.state)
            && app.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops
            && !app.client.state.targets.iter().any(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.remote_desktop))
            && app.client.state.selection == Selection::None
        {
            return with(welcome(app), json!({ "theme": app.ui.theme.id() }));
        }
        return json!({ "mode": "hidden" });
    }
    let page = app.ui.settings_page;
    let content = match page {
        Page::Targets if app.ui.platform != hird_core::input::Platform::Android => targets::view(app),
        Page::Targets => targets(app),
        Page::Browsers => browsers::view(app),
        Page::Projects => projects::view(app),
        Page::Providers => providers(app, target),
        Page::Skills => crate::catalog_settings::settings_view(app),
        Page::Tags => tags::view(app),
        Page::Appearance if app.ui.platform != hird_core::input::Platform::Android => appearance_surface::view(app),
        Page::Appearance => appearance(app),
        Page::Window => window(app),
        Page::Android if app.ui.platform != hird_core::input::Platform::Android => auxiliary::android(app),
        Page::Android => android(app),
        Page::Terminal => terminal_settings(app),
        Page::Keyboard if app.ui.platform != hird_core::input::Platform::Android => json!({
            "keyboard": model::keyboard::view(&app.ui.bindings, app.ui.set.keys.recording),
        }),
        Page::Keyboard => keyboard(app),
        Page::Approvals => {
            let choices = model::explanation_choices(&app.client.state);
            let models = &app.client.state.hub.explanations;
            let fields: Vec<_> = [("main", "Main model", &models.main), ("fallback", "Fallback model", &models.fallback)].into_iter().map(|(slot, label, selected)| {
                let value = serde_json::to_string(selected).unwrap();
                let mut options = vec![action("null", "None", true)];
                options.extend(choices.iter().map(|(v, name)| action(&serde_json::to_string(v).unwrap(), name, true)));
                if let Some(v) = selected && !choices.iter().any(|(c, _)| c == v) {
                    options.push(action(&value, &format!("{} · {}", v.instance, v.model), false));
                }
                choice(slot, label, Some(&value), &format!("approvals.{slot}"), options)
            }).collect();
            json!({ "sections": [section("models", "Explain commands with", vec![json!({"id":"models","fields":fields})])] })
        }
        Page::Notifications => {
            let prefs = app.client.state.hub.notifications;
            // These are the hub's: on the phone they also govern the desktop's, and the phone's
            // own notifications follow the same switches (P379). Say so, and where to silence
            // only the phone.
            let android = app.ui.platform == hird_core::input::Platform::Android;
            let enabled = if android { "Show request notifications (on the desktop and this phone)" } else { "Show desktop request notifications" };
            let mut rows = Vec::new();
            if android {
                let pc = app.hub_machine().unwrap_or_else(|| "the PC".into());
                rows.push(json!({"id":"shared","detail": format!(
                    "These settings belong to the hub on {pc}: they apply to its desktop notifications and to this phone's alike. To silence only this phone, turn off HIRD's notifications in Android's settings. The sound choice applies to the desktop; the phone uses its own notification sound.")}));
            }
            rows.extend([
                json!({"id":"options","actions":[
                    toggle("notifications.enabled",enabled,prefs.enabled,true),
                    toggle("notifications.questions","Include questions",prefs.include_questions,true),
                    toggle("notifications.sound","Play a sound",prefs.sound,true)]}),
                json!({"id":"sound","fields":[{"id":"soundChoice","label":"Sound","type":"choice","action":"notifications.choice",
                    "value":prefs.sound_choice,"options":[action("reminder","Reminder",true),action("default","Default",true)]}]})
            ]);
            json!({ "sections": [section("notifications", "Notifications", rows)] })
        }
        Page::Hubs if app.ui.platform != hird_core::input::Platform::Android => hubs::view(app),
        Page::Hubs => hubs_page(app),
        Page::Advanced if app.ui.platform != hird_core::input::Platform::Android => auxiliary::advanced(app),
        Page::Advanced => advanced(app),
        Page::About if app.ui.platform != hird_core::input::Platform::Android => auxiliary::about(app),
        Page::About => about(app),
    };
    with(
        content,
        json!({
            "mode": "settings", "page": page.label().to_ascii_lowercase(), "title": page.label(), "theme": app.ui.theme.id(),
            "pageSelector": model::PAGE_SELECTOR_LABEL,
            "pages": Page::ALL.map(|page| json!({ "id": page.label().to_ascii_lowercase(), "label": page.label() })),
            "preferences": native_preferences(app, page),
            "phoneVoiceLanguage": (app.ui.platform == hird_core::input::Platform::Android).then(phone_voice_language),
        }),
    )
}

fn welcome(app: &HirdApp) -> Value {
    let v = first_run::first_run(&app.client.state);
    let mut rows: Vec<_> = v
        .providers
        .iter()
        .enumerate()
        .map(|(i, provider)| {
            json!({
                "id": format!("provider-{i}"), "label": provider.name, "status": provider.word,
                "detail": provider.hint, "tone": if provider.ready { "success" } else { "warning" }
            })
        })
        .collect();
    if v.checking {
        rows.insert(
            0,
            json!({ "id": "checking", "detail": "Checking what is installed…" }),
        );
    }
    let mut actions = Vec::new();
    if let Some(target) = v.target.filter(|_| !v.providers.is_empty()) {
        actions.push(args(
            action("providers.refresh", "Refresh", true),
            json!({ "target": target }),
        ));
    }
    actions.push(primary(with(
        action("first.start", "Start a thread", v.can_start),
        json!({
            "detail": if v.can_start { "Enter" } else { "No provider is ready yet." }
        }),
    )));
    // On a client of another machine's hub (the phone), "this computer" is that machine.
    let pc = app.hub_machine();
    // The target's own name, its machine's (P441): never "(the hub)" in it, a detail says that.
    let computer = v.name.clone().or_else(|| pc.clone()).unwrap_or_else(|| "This computer".into());
    let computer_detail = v.hub_here.then_some(hird_core::settings::HUB_HERE);
    let ssh_detail = pc.as_ref().map_or_else(|| "Run agents on another machine over SSH.".to_owned(), |pc| format!("Run agents on another machine over SSH; {pc} connects to it."));
    let (wsl_title, wsl_detail) = pc.as_ref().map_or_else(
        || ("Turn on WSL".to_owned(), "Run agents inside a Linux distro on this PC.".to_owned()),
        |pc| (format!("Turn on WSL on {pc}"), format!("Run agents inside a Linux distro on {pc}.")),
    );
    json!({
        "mode": "firstRun", "title": "HIRD",
        "detail": "Run your coding agents on any machine, and let them work together.",
        "footer": "Agents keep running when you close this window.",
        "sections": [
            { "id": "computer", "title": computer, "detail": computer_detail, "rows": rows, "actions": actions },
            { "id": "ssh", "title": "Add a server", "detail": ssh_detail,
              "actions": [action("ssh.add", "Add server…", true)] },
            { "id": "wsl", "title": wsl_title, "detail": wsl_detail,
              "actions": [with(action("first.wsl", "Turn on…", app.host_windows), json!({ "detail": if app.host_windows { "" } else { "Windows only" } }))] }
        ]
    })
}

/// Where the hub runs (P435), before any connection: the first-run page's two cards.
#[cfg(feature = "hub")]
fn choose_hub(app: &HirdApp) -> Value {
    use crate::app::local_choice::copy;
    let busy = app.local_hub_busy();
    let trying = app.hub_trying();
    let mut here_rows = vec![json!({ "id": "hint", "detail": copy::HERE_HINT })];
    if let Some(line) = busy {
        here_rows.push(json!({ "id": "busy", "detail": line }));
    }
    if let Some(e) = app.local_hub_error() {
        here_rows.push(json!({ "id": "error", "status": e, "tone": "error" }));
    }
    let (address, label) = &app.ui.hub_add;
    let connect = with(action("first.connect", copy::ELSEWHERE_BUTTON, busy.is_none() && trying.is_none()), json!({ "kind": "primary" }));
    let status = trying.clone().or_else(|| app.hub_add_error().map(str::to_owned));
    let form = json!({ "id": "remote", "layout": "form", "detail": copy::TAILSCALE,
        "status": status, "tone": if trying.is_some() { "" } else { "error" },
        "fields": [with(field("address", "Address", address, "desk or desk.tailnet.ts.net:47380"), json!({ "required": true })),
            field("label", "Label (optional)", label, "Shown instead of the PC's name")],
        "actions": [submit(connect, false)] });
    json!({
        "mode": "firstRun", "title": copy::TITLE, "detail": copy::INTRO,
        "sections": [
            { "id": "here", "title": copy::HERE, "detail": copy::HERE_DETAIL, "rows": here_rows,
              "actions": [primary(action("first.here", copy::HERE_BUTTON, busy.is_none()))] },
            { "id": "elsewhere", "title": copy::ELSEWHERE, "detail": copy::ELSEWHERE_DETAIL, "rows": [form] }
        ]
    })
}

/// Settings → Hubs → Remove This PC, open: a panel with what happens, the hub to switch to
/// first, and Remove.
#[cfg(feature = "hub")]
fn remove_local_panel(app: &HirdApp) -> Option<Value> {
    let v = app.remove_local_view()?;
    let mut rows = vec![json!({ "id": "text", "detail": v.text })];
    if v.switch_needed {
        if v.switch_choices.is_empty() {
            rows.push(json!({ "id": "switch", "detail": "This window is attached to it and no other hub is saved: it will ask where the hub runs again." }));
        } else {
            let options = v.switch_choices.iter().map(|(i, name)| action(&i.to_string(), name, true)).collect::<Vec<_>>();
            rows.push(json!({ "id": "switch", "label": "This window is attached to it. Switch to",
                "fields": [{ "id": "switchTo", "type": "radio", "action": "hubs.removeLocalSwitch",
                    "value": v.switch_to.map(|i| i.to_string()), "options": options }] }));
        }
    }
    if let Some(why) = &v.blocked {
        rows.push(json!({ "id": "blocked", "status": why, "tone": "warning" }));
    }
    let ok = v.blocked.is_none() && (v.switch_choices.is_empty() || v.switch_to.is_some());
    rows.push(json!({ "id": "buttons", "actions": [
        with(action("hubs.removeLocalConfirm", "Remove", ok), json!({ "kind": "primary" })),
        cancel("hubs.removeLocalCancel", "Cancel")] }));
    Some(with(section("removeLocal", &v.title, rows), json!({ "kind": "panel" })))
}

fn targets(app: &HirdApp) -> Value {
    let state = &app.client.state;
    // Move to Tailscale's run, opened from its card: a read-only page instead of the list.
    if app.ui.set.tailnet_run_open
        && let Some(page) = tailnet::run_page(app)
    {
        return json!({ "sections": [page], "actions": [], "closeAllowed": true });
    }
    let v = model::targets_view(state);
    let mut sections = Vec::new();
    let mut header = vec![action("ssh.import", "Import from SSH config", true)];
    let add = action("ssh.add", "Add SSH server", true);
    header.push(if app.ui.set.ssh.is_some() || app.ui.set.revoke.is_some() {
        add
    } else {
        with(add, json!({ "kind": "primary" }))
    });

    if let Some(hosts) = &app.ui.set.ssh_config_hosts {
        let options = hosts
            .iter()
            .map(|host| {
                args(
                    action("ssh.importHost", host, true),
                    json!({ "host": host }),
                )
            })
            .enumerate()
            .map(|(index, mut item)| {
                item["id"] = json!(format!("ssh.importHost.{index}"));
                item
            })
            .collect::<Vec<_>>();
        sections.push(json!({
            "id": "sshImport", "kind": "panel", "title": "Import from SSH config",
            "detail": if hosts.is_empty() { "No hosts were found in ~/.ssh/config." } else { "Choose a host to fill in the form." },
            "actions": options
        }));
    }
    if let Some(panel) = &app.ui.set.ssh {
        sections.push(ssh_panel(app, panel));
    }
    if let Some(panel) = &app.ui.set.revoke {
        sections.push(revoke_panel(app, panel));
    }
    if let Some(card) = tailnet::run_card(app) {
        sections.push(card);
    }

    let mut local = Vec::new();
    if let Some((id, on)) = &v.local
        && let Some(record) = state.target(id)
    {
        let status = match record.entry.state.status {
            ConnectionStatus::Connected => "Connected",
            ConnectionStatus::Connecting => "Connecting…",
            ConnectionStatus::Disabled => "Off",
            _ => "Offline",
        };
        // Named by its machine (P441); that the hub runs there is a detail, not the name.
        let label = record.entry.name.to_string();
        let detail = match record.entry.state.detail.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => format!("{} · {d}", hird_core::settings::HUB_HERE),
            None => hird_core::settings::HUB_HERE.to_owned(),
        };
        local.push(json!({ "id": id, "label": label, "status": status, "detail": detail, "bold": true,
            "actions": [args(toggle("target.enabled", "Enabled", *on, true), json!({ "target": id }))] }));
    }
    sections.push(section("local", hird_core::settings::HUB_HEADING, local));

    // This PC's Windows, from a hub in one of its WSL distros (`windowsInterop`, P429).
    if !v.windows.is_empty() {
        let rows = v.windows.iter().map(|row| {
            let context = json!({ "target": row.id });
            let mut actions = vec![args(toggle("target.enabled", "Enabled", row.enabled, true), context.clone())];
            actions.extend(row.actions.iter().map(|a| {
                args(
                    match a {
                        TargetAction::Retry => action("target.retry", "Retry", true),
                        TargetAction::UpdateNow => action("target.updateDaemon", "Update now", true),
                        TargetAction::UpdateUnavailable(why) => with(action("target.updateDaemon", "Update now", false), json!({ "detail": why })),
                    },
                    context.clone(),
                )
            }));
            let detail = row.daemon.iter().cloned().chain(std::iter::once(row.exe.clone())).collect::<Vec<_>>().join(" · ");
            json!({ "id": format!("windows:{}", row.id), "label": row.name, "status": row.line, "detail": detail, "bold": true,
                "tone": tone(row.mark), "actions": actions })
        }).collect();
        sections.push(section("windows", model::WINDOWS_HEADING, rows));
    }

    let mut ssh = Vec::new();
    let has_ssh = !v.ssh.is_empty();
    if v.ssh.is_empty() {
        ssh.push(json!({ "id": "empty", "detail": "No SSH servers yet." }));
    }
    for row in v.ssh {
        let context = json!({ "target": row.id });
        let mut actions = Vec::new();
        if let Some(on) = row.switch {
            actions.push(args(
                toggle("target.enabled", "Enabled", on, true),
                context.clone(),
            ));
        }
        // The phone starts no move: with the wizard on the hub, Use Tailscale… is desktop only.
        let phone_follows = state.hub.tailnet_migrate;
        actions.extend(row.actions.iter().filter(|a| {
            !(phone_follows && matches!(a, SshAction::UseTailscale | SshAction::UseTailscaleUnavailable(_)))
        }).map(|a| {
            args(
                match a {
                    SshAction::Retry => action("target.retry", "Retry", true),
                    SshAction::SetUp => action("ssh.setupExisting", "Set up…", true),
                    SshAction::Revoke => action("ssh.revoke", "Revoke", true),
                    SshAction::RevokeUnavailable(why) => with(
                        action("ssh.revoke", "Revoke", false),
                        json!({ "detail": why }),
                    ),
                    SshAction::UseTailscale => action("tailnet.useTailscale", "Use Tailscale…", true),
                    SshAction::UseTailscaleUnavailable(why) => with(
                        action("tailnet.useTailscale", "Use Tailscale…", false),
                        json!({ "detail": why }),
                    ),
                    SshAction::Remove => action("target.remove", "Remove", true),
                },
                context.clone(),
            )
        }));
        ssh.push(
            json!({ "id": format!("ssh:{}", row.id), "label": row.name, "status": row.line, "bold": true,
            "detail": row.address, "tone": tone(row.mark), "actions": actions }),
        );
        if app.ui.set.remove_confirm.as_ref() == Some(&row.id) {
            ssh.extend(tailnet::confirm_row(app, &row.id, model::targets_page::ActionId::Remove));
        }
        if app.ui.set.tailnet_confirm.as_ref() == Some(&row.id) {
            ssh.extend(tailnet::confirm_row(app, &row.id, model::targets_page::ActionId::UseTailscale));
        }
    }
    if state.hub.tailnet_migrate && has_ssh {
        ssh.push(json!({ "id": "moveToTailscale", "detail": hird_core::tailnet_wizard::PHONE_LINE }));
    }
    ssh.push(json!({ "id": "legend", "detail": model::LEGEND }));
    // Machines reached over Tailscale, with Add machine… when the hub can add them.
    if let Some(group) = tailnet::android_section(app) {
        sections.push(group);
    }
    if let Some(flow) = tailnet::flow(app) {
        sections.push(tailnet::panel(app, &flow));
    }
    sections.push(section("ssh", "SSH", ssh));
    if app.host_windows {
        sections.push(wsl(app, v.wsl));
    }
    target_defaults(app, &mut sections);
    json!({
        "sections": sections, "actions": header,
        "closeAllowed": app.ui.set.ssh.is_none() && app.ui.set.revoke.is_none()
    })
}

/// Defaults… (target-default-tier) on Android's Targets page: on every target row whose hub keeps
/// a default tier, before Remove; the row's line begins *Starts in Full access*; the open panel
/// follows its row's section.
fn target_defaults(app: &HirdApp, sections: &mut Vec<Value>) {
    let state = &app.client.state;
    let mut panel_after = None;
    for (index, section) in sections.iter_mut().enumerate() {
        let Some(rows) = section["rows"].as_array_mut() else { continue };
        for row in rows.iter_mut() {
            let target = row["actions"].as_array().and_then(|a| a.iter().find_map(|a| a["values"]["target"].as_str().map(TargetId::from)));
            let Some(target) = target.filter(|_| row["layout"].is_null()) else { continue };
            let Some(tier) = hird_core::target_defaults::current(state, &target) else { continue };
            let item = args(action("target.defaults", hird_core::target_defaults::MENU_ITEM, true), json!({ "target": target }));
            if let Some(actions) = row["actions"].as_array_mut() {
                let at = actions.iter().position(|a| a["id"] == "target.remove").unwrap_or(actions.len());
                actions.insert(at, item);
            }
            if let Some(starts) = hird_core::target_defaults::status(&tier) {
                row["detail"] = json!(match row["detail"].as_str().filter(|d| !d.is_empty()) {
                    Some(d) => format!("{starts} · {d}"),
                    None => starts,
                });
            }
            if app.ui.set.target_defaults.as_ref().is_some_and(|p| p.target == target) {
                panel_after = Some((index, row["label"].as_str().unwrap_or_default().to_owned()));
            }
        }
    }
    if let (Some((index, name)), Some(plate)) = (panel_after, &app.ui.set.target_defaults) {
        sections.insert(index + 1, targets::defaults(app, plate, &name));
    }
}

fn wsl(app: &HirdApp, targets: Vec<model::WslRow>) -> Value {
    let state = &app.client.state;
    let on = state.wsl_on;
    let mut rows = vec![
        json!({ "id": "switch", "label": "Run agents inside Linux distros on this PC",
        "actions": [toggle("wsl.enabled", if on { "On" } else { "Off" }, on, true)] }),
    ];
    if !on {
        rows.push(json!({ "id": "off", "detail": "Off. Turn it on to run agents inside a Linux distro on this PC." }));
        return section("wsl", "WSL", rows);
    }
    for row in targets {
        let context = json!({ "target": row.id });
        rows.push(json!({ "id": format!("wsl:{}", row.id), "label": format!("{} · {}", row.distro, row.user),
            "status": if row.enabled { row.note.as_deref().unwrap_or("") } else { "Off" }, "tone": tone(row.mark),
            "actions": [args(toggle("target.enabled", "Enabled", row.enabled, true), context.clone()), args(action("target.remove", "Remove", true), context)]
        }));
        if app.ui.set.remove_confirm.as_ref() == Some(&row.id) {
            rows.extend(tailnet::confirm_row(app, &row.id, model::targets_page::ActionId::Remove));
        }
    }
    let (distro, note, ready) = match model::distro_picker(state) {
        DistroPicker::Loading => (
            json!({ "id": "distro", "label": "Distro", "type": "choice", "enabled": false, "placeholder": "Loading…" }),
            String::new(),
            false,
        ),
        DistroPicker::Choose { options, selected } => {
            let choices = options.iter().map(|option| with(action(&option.name, &option.label, true), json!({
                "detail": if option.added { format!("{} · already added", option.state) } else { option.state.to_owned() }
            }))).collect();
            (
                with(
                    choice(
                        "distro",
                        "Distro",
                        selected.as_deref(),
                        "wsl.choose",
                        choices,
                    ),
                    json!({ "required": true, "placeholder": model::CHOOSE_DISTRO }),
                ),
                String::new(),
                true,
            )
        }
        DistroPicker::Typed { message } => (
            with(
                field("distro", "Distro", "", "Type the distro's name"),
                json!({ "required": true }),
            ),
            format!(
                "The installed distros could not be listed ({message}). Type the distro's name."
            ),
            true,
        ),
    };
    rows.push(json!({ "id": "add", "layout": "inline", "detail": note,
        "fields": [distro, field("user", "User (optional)", "", "Distro default")],
        "actions": [action("wsl.refresh", "Refresh", true), submit(action("wsl.add", "Add", ready), true)]
    }));
    rows.push(json!({ "id": "note", "detail": "Adding a distro again with another user opens a second session to it." }));
    section("wsl", "WSL", rows)
}

fn ssh_panel(app: &HirdApp, panel: &SshPanel) -> Value {
    let phase = &panel.setup.phase;
    let editable = matches!(phase, Phase::Form | Phase::Unreached(_));
    let input = |id, label, value, placeholder| {
        with(
            field(id, label, value, placeholder),
            json!({ "enabled": editable }),
        )
    };
    let mut rows = vec![json!({
        "id": "connection", "layout": "form", "resetKey": panel.existing,
        "fields": [
            input("name", "Name", &panel.name, "devbox"),
            input("user", "User", &panel.user, "user"),
            with(input("host", "Host", &panel.host, "host.example.com"), json!({ "required": true })),
            with(input("port", "Port", &panel.port, "22"), json!({ "required": true, "validation": "port" }))
        ],
        "actions": if editable {
            vec![submit(primary(action("ssh.setup", "Setup", true)), false), cancel("ssh.close", "Cancel")]
        } else { vec![] }
    })];
    rows.extend(panel.setup.steps.iter().cloned().chain(panel.setup.current()).enumerate().map(|(index, step)| {
        let tone = match step.mark {
            StepMark::Done => "success",
            StepMark::Current => "accent",
            StepMark::Failed => "error",
            StepMark::Hollow => "normal",
        };
        json!({ "id": format!("step-{index}"), "status": step.text, "detail": step.detail, "tone": tone })
    }));
    match phase {
        Phase::Form | Phase::Working => {}
        Phase::Unreached(message) => {
            rows.push(json!({ "id": "error", "status": message, "tone": "error" }));
        }
        Phase::ConfirmHost(key) => {
            rows.push(json!({ "id": "fingerprint", "label": format!("This server's key fingerprint · {}", key.algorithm),
                "layout": "code", "detail": key.fingerprint }));
            rows.push(json!({ "id": "hostConfirm", "detail": "Check it against what your server administrator gave you.", "layout": "form",
                "actions": [primary(action("ssh.confirmHost", "This is the right server", true)), cancel("ssh.close", "Cancel")] }));
        }
        Phase::SignIn { error } => {
            let method = match panel.method {
                SignInMethod::Password => "password",
                SignInMethod::KeyFile => "key",
            };
            let mut fields = vec![with(
                choice(
                    "method",
                    "Sign-in method",
                    Some(method),
                    "ssh.method",
                    vec![
                        action("password", "Password", true),
                        action("key", "Key file", true),
                    ],
                ),
                json!({ "type": "radio" }),
            )];
            if panel.method == SignInMethod::Password {
                fields.push(
                    json!({ "id": "password", "label": "Password", "type": "password", "show": true,
                    "detail": "Used once. HIRD does not save it." }),
                );
            } else {
                fields.extend([
                    key_file_field(app, &panel.key_path),
                    json!({ "id": "passphrase", "label": "Passphrase (optional)", "type": "password",
                        "detail": "HIRD uses the file and passphrase once to install its own key." })
                ]);
            }
            if let Some(error) = error {
                rows.push(json!({ "id": "authError", "status": error, "tone": "error", "detail": "Nothing was changed on the server." }));
            }
            rows.push(json!({ "id": "signIn", "label": "Sign in", "detail": panel.setup.next_preview(), "layout": "form",
                "fields": fields,
                "actions": [submit(primary(action("ssh.signIn", "Connect", true)), false), cancel("ssh.close", "Cancel")]
            }));
        }
        Phase::Ready(record) => {
            let name = &panel.setup.conn.name;
            let mut actions = vec![primary(action("ssh.close", "Done", true))];
            let detail = if let Some(key) = record.installed() {
                actions.push(action("ssh.revokeReady", "Revoke", true));
                format!(
                    "HIRD can now connect to {name} without a password. HIRD added one line marked `{}` to `~/.ssh/authorized_keys`. Revoke removes that line.",
                    key.comment
                )
            } else {
                format!("Password-less access to {name} was already in place.")
            };
            rows.push(json!({ "id": "ready", "status": "Ready.", "tone": "success", "detail": detail, "layout": "form", "actions": actions }));
        }
        Phase::Failed { cleaned_up } => {
            if !cleaned_up && let Some(key) = panel.setup.leftover() {
                rows.push(json!({ "id": "leftover", "label": "HIRD's key may still be on the server. To remove it by hand, delete this line:",
                    "layout": "code", "detail": key.line,
                    "actions": [with(action("ssh.copy", "Copy", true), json!({ "kind": "copy", "text": key.line }))] }));
            }
            rows.push(json!({ "id": "failed", "layout": "form",
                "actions": [with(action("ssh.tryAgain", "Try again", true), json!({ "kind": "primary" })), cancel("ssh.close", "Close")] }));
        }
    }
    let title = if matches!(phase, Phase::Failed { .. }) {
        "Could not finish"
    } else {
        "Add SSH server"
    };
    with(section("sshSetup", title, rows), json!({ "kind": "panel" }))
}

fn revoke_panel(app: &HirdApp, panel: &RevokePanel) -> Value {
    let name = &panel.revoke.conn.name;
    let (title, rows) = match &panel.revoke.phase {
        RevokePhase::Working => (
            "Revoke",
            vec![
                json!({ "id": "working", "status": format!("Removing HIRD's key from {name}…"), "tone": "accent" }),
            ],
        ),
        RevokePhase::Revoked => {
            let detail = match app.client.state.ssh_records.get(&panel.target) {
                Some(SetupRecord::RemovedByHand { date }) => {
                    format!("{name} · Not set up · removed by hand on {date}")
                }
                Some(SetupRecord::Revoked { date }) => {
                    format!("{name} · Not set up · HIRD's key was removed on {date}")
                }
                _ => format!("{name} · Not set up"),
            };
            (
                "Revoked",
                vec![json!({ "id": "revoked", "status": detail,
                    "detail": "Revoke removes the key HIRD installed.", "actions": [cancel("ssh.revokeClose", "Close")]
                })],
            )
        }
        RevokePhase::CouldNotRevoke { reason } => (
            "Could not revoke",
            vec![
                json!({ "id": "reason", "status": reason, "tone": "error",
                "detail": format!("HIRD's key remains on {name}. HIRD has kept its copy so it can finish this later.") }),
                json!({ "id": "key", "label": format!("To remove it by hand, delete this line from ~/.ssh/authorized_keys on {name}:"), "layout": "code",
                "detail": panel.revoke.key.line,
                "actions": [with(action("ssh.copy", "Copy", true), json!({ "kind": "copy", "text": panel.revoke.key.line }))] }),
                json!({ "id": "actions", "layout": "form",
                "actions": [with(action("ssh.revokeRetry", "Try again", true), json!({ "kind": "primary" })),
                    action("ssh.revokeRemoved", "I removed it myself", true), cancel("ssh.revokeClose", "Close")] }),
            ],
        ),
    };
    with(
        section("sshRevoke", title, rows),
        json!({ "kind": "panel" }),
    )
}

fn target_options(app: &HirdApp) -> Vec<Value> {
    app.client
        .state
        .targets
        .iter()
        .map(|t| action(t.entry.id.as_str(), t.entry.name.as_str(), true))
        .collect()
}

fn providers(app: &HirdApp, target: Option<&TargetId>) -> Value {
    let state = &app.client.state;
    let native = app.ui.platform != hird_core::input::Platform::Android;
    let target = settings_target(app, target);
    let view = target.and_then(|t| model::providers_view(state, t));
    let offline = view.as_ref().and_then(|v| v.offline_reason());
    let refresh = target.and_then(|id| state.target(id)).map(|target| {
        with(args(action("providers.refresh", "Refresh", target.connected()), json!({ "target": target.entry.id })),
            json!({ "detail": offline.as_deref().unwrap_or("Re-check all providers and models on this target") }))
    });
    let mut target_selector = choice("target", "Target", target.map(TargetId::as_str), "providers.target", target_options(app));
    let mut connection = Vec::new();
    if native {
        target_selector = with(target_selector, json!({ "type": "selector", "label": "", "accessName": "Target",
            "anchor": "settings.row.providerTarget.choice", "menu": "providerTarget" }));
        connection.push(json!({
            "id": "selection", "label": "Target", "layout": "setting", "anchor": "settings.row.providerTarget",
            "reservedChoice": true, "labelColumn": true,
            "detail": offline.as_ref().map(|_| model::PROVIDER_OFFLINE_CAPTION), "fields": [target_selector],
        }));
    } else {
        connection.push(json!({ "id": "selection", "layout": "inline", "fields": [target_selector],
            "actions": refresh.iter().collect::<Vec<_>>() }));
    }
    if let Some(record) = target.and_then(|id| state.target(id)) {
        let pending = app.client.session_discovery_pending(&record.entry.id);
        if let Some(on) = record.session_discovery {
            let reason = offline.as_deref().or(pending.then_some(model::PROVIDER_DISCOVERY_PENDING));
            let mut control = args(toggle("providers.sessionDiscovery", model::PROVIDER_DISCOVERY,
                on, record.connected() && !pending), json!({ "target": record.entry.id }));
            if native {
                control = with(control, json!({ "anchor": "settings.row.providerDiscovery.toggle", "iconOnly": true,
                    "detail": reason }));
            }
            connection.push(json!({
                "id": "automatic", "layout": if native { "setting" } else { "form" },
                "label": native.then_some(model::PROVIDER_DISCOVERY), "labelColumn": native,
                "anchor": "settings.row.providerDiscovery", "detail": model::PROVIDER_DISCOVERY_CAPTION,
                "actions": [control],
            }));
        } else if record.connected() {
            connection.push(json!({ "id": "unavailable",
                "detail": if pending { model::PROVIDER_DISCOVERY_LOADING } else { model::PROVIDER_DISCOVERY_UNAVAILABLE },
            }));
        }
    }
    let mut sections = if native {
        let actions: Vec<_> = refresh.into_iter().map(|control| with(control, json!({
            "anchor": "settings.section.providerTarget.action", "kind": "quiet"
        }))).collect();
        vec![with(setting_section("providerTarget", model::PROVIDER_CONNECTION, connection),
            json!({ "actions": actions, "inlineActions": true, "labelHeader": true }))]
    } else {
        vec![section("target", "", connection)]
    };
    let Some(v) = view else {
        return json!({ "sections": sections, "detail": "No target is connected." });
    };
    let target = &v.target;
    let mut rows = Vec::new();
    for (index, row) in v.rows.iter().enumerate() {
        let context = json!({ "target": target, "instance": row.instance });
        let base = format!("settings.row.provider.{}.{}", target, row.instance);
        let mut actions: Vec<_> = model::PROVIDER_INSTANCE_CONTROLS.into_iter()
            .filter(|(id, _)| *id == "refresh" || row.editable)
            .map(|(id, label)| {
                let command = if id == "refresh" { "providers.refresh".into() } else { format!("provider.{id}") };
                let mut control = args(action(&command, label, !v.offline), context.clone());
                if native {
                    control = with(control, json!({ "anchor": format!("{base}.action.{id}"),
                        "kind": "quiet", "detail": offline, "slot": id, "explicit": id == "remove",
                    }));
                }
                control
            }).collect();
        let mut on = args(toggle("provider.enabled", if native { &row.name } else { "Enabled" }, row.enabled, !v.offline), context.clone());
        if native {
            on = with(on, json!({ "anchor": format!("{base}.toggle"), "iconOnly": true, "detail": offline, "slot": "toggle" }));
        }
        actions.insert(0, on);
        let mut facts = row.facts.clone();
        if let Some(socket) = &row.socket {
            facts.push(format!("`{socket}`"));
        }
        let mut instance = json!({ "id": format!("{}:{}", target, row.instance), "label": row.name, "status": row.status,
            "detail": facts.join(" · "), "tone": tone(row.mark), "actions": actions });
        if native {
            instance = with(instance, json!({ "anchor": base, "layout": "setting", "bold": true,
                "providerInstance": true, "instanceGap": index > 0,
                "detail": row.caption(), "status": row.status_phrase(), "tone": "muted",
                "columnActions": model::PROVIDER_INSTANCE_CONTROLS.into_iter().map(|(id, label)| json!({ "id": id, "label": label })).collect::<Vec<_>>(),
                "statusSample": "Not signed in", "columnToggle": true,
            }));
        }
        rows.push(instance);
        maintenance_rows(app, target, row, native, v.offline, offline.as_deref(), &base, &mut rows);
        // The harness home (P300): the folder in use, Change, the inline field, and the
        // confirmation when the new folder is another store.
        if let Some(home) = &row.home {
            let editing = app.ui.set.home_edit.as_ref().filter(|(t, i, _)| t == target && i == &row.instance);
            if native {
                let anchor = format!("{base}.home");
                let change = with(args(action("provider.homeEdit", "Change", !v.offline), context.clone()),
                    json!({ "anchor": format!("{anchor}.action.change"), "kind": "quiet", "detail": offline }));
                rows.push(json!({ "id": format!("home:{}:{}", target, row.instance), "anchor": anchor,
                    "label": model::PROVIDER_HOME, "detail": home.display_path(), "layout": "setting",
                    "providerIndent": true, "labelColumn": true, "actions": [change] }));
            }
            if let Some((_, _, text)) = editing {
                let mut acts = vec![submit(args(action("provider.homeSave", "Save", !v.offline), context.clone()), false)];
                if home.set.is_some() {
                    acts.push(args(action("provider.homeDefault", "Use default", !v.offline), context.clone()));
                }
                acts.push(cancel("provider.homeCancel", "Cancel"));
                rows.push(json!({ "id": format!("home-edit:{}:{}", target, row.instance), "layout": "inline",
                    "detail": "Empty: the harness default. Threads stay with the store they belong to.", "providerIndent": native,
                    "fields": [field("home", "Harness home", text, &home.placeholder())],
                    "actions": acts }));
            } else if !native {
                rows.push(json!({ "id": format!("home:{}:{}", target, row.instance), "label": model::PROVIDER_HOME,
                    "detail": home.line(),
                    "actions": [args(action("provider.homeEdit", "Change", !v.offline), context.clone())] }));
            }
            if app.ui.platform == hird_core::input::Platform::Android
                && let Some(c) = state.home_confirm.as_ref().filter(|c| &c.target == target && c.instance == row.instance) {
                rows.push(json!({ "id": format!("home-confirm:{}:{}", target, row.instance), "label": "Another store",
                    "status": c.text(), "tone": "warning",
                    "actions": [primary(action("provider.homeConfirm", "Change home", !v.offline)), action("provider.homeKeep", "Keep current", true)] }));
            }
        }
        if let Some((edit_target, instance, name, socket)) = &app.ui.set.edit
            && edit_target == target
            && instance == &row.instance
        {
            rows.push(json!({ "id": format!("edit:{}:{}", target, row.instance), "layout": "inline", "providerIndent": native,
                "fields": [field("name", "Name (optional)", name, "Name"), field("socket", "Socket (optional)", socket, "/path/to/control.sock")],
                "actions": [
                    submit(args(action("provider.save", "Save", !v.offline), context.clone()), false),
                    cancel("provider.cancel", "Cancel")
                ]
            }));
        }
        let preferences = [
            ("tools", "provider.outside", model::PROVIDER_TOOLS, model::PROVIDER_TOOLS_CAPTION, Some(row.outside_tools)),
            ("trust", "provider.trust", model::PROVIDER_TRUST, model::PROVIDER_TRUST_CAPTION, row.trust_folders),
            ("limit", "provider.resumeAtLimit", model::PROVIDER_LIMIT, model::PROVIDER_LIMIT_CAPTION, row.resume_at_limit),
        ];
        let mut compact = Vec::new();
        for (key, command, label, detail, on) in preferences {
            let Some(on) = on else { continue };
            let control_label = if !native && key == "tools" { "Offer HIRD tools to sessions started outside HIRD" } else { label };
            let control = args(toggle(command, control_label, on, !v.offline), context.clone());
            if native {
                let anchor = format!("{base}.{key}");
                rows.push(json!({ "id": anchor, "anchor": anchor, "label": label, "detail": detail,
                    "layout": "setting", "providerIndent": true, "labelColumn": true, "actions": [
                        with(control, json!({ "anchor": format!("{anchor}.toggle"), "iconOnly": true, "detail": offline }))
                    ] }));
            } else {
                compact.push(control);
            }
        }
        if !native {
            rows.push(json!({ "id": format!("prefs:{}:{}", target, row.instance), "layout": "form", "actions": compact }));
        }
        if !row.model_guidance.is_empty() {
            let context = json!({ "target": target, "instance": row.instance });
            let expanded = app.ui.set.model_guidance_panel.as_ref() == Some(&(target.clone(), row.instance.clone()));
            let verb = if expanded { "Hide" } else { "Show" };
            let disclosure_action = args(action("provider.bestUsePanel", verb, true), context);
            let summary = if native {
                let label = model::provider_guidance_label(row.model_guidance.len());
                json!({ "layout": "disclosure", "providerIndent": true, "actions": [with(disclosure_action, json!({
                    "kind": "disclosure", "anchor": format!("{base}.modelGuidance"), "disclosureLabel": label,
                    "accessName": format!("{verb} {label}"),
                }))] })
            } else {
                json!({ "label": "Model guidance", "actions": [disclosure_action] })
            };
            rows.push(with(summary, json!({ "id": format!("model-guidance:{target}:{}", row.instance) })));
            if expanded {
                for model in &row.model_guidance {
                    let context = json!({ "target": target, "instance": row.instance, "model": model.id,
                        "expectedModel": model.specific });
                    let id = format!("best-use:{target}:{}:{}", row.instance, model.id);
                    let dimmed = model.enabled == Some(false);
                    let mut acts = Vec::new();
                    let anchor = format!("{base}.model.{}", model.id);
                    if let Some(on) = model.enabled {
                        let toggle = args(toggle("provider.modelEnabled", "Model enabled", on, !v.offline), context.clone());
                        acts.push(if native { with(toggle, json!({ "anchor": format!("{anchor}.toggle"),
                            "iconOnly": true, "detail": offline })) } else { toggle });
                    }
                    if let Some(edit) = app.ui.set.model_guidance_edit.as_ref().filter(|edit| edit.matches(target, &row.instance, model)) {
                        acts.push(submit(args(action("provider.bestUseSave", "Save", !v.offline), context), true));
                        acts.push(cancel("provider.bestUseCancel", "Cancel"));
                        rows.push(json!({ "id": format!("{id}:edit"), "label": model.name, "layout": "form", "dimmed": dimmed,
                            "providerIndent": native, "fields": [with(field("bestUse", "Best used as", &edit.text, "Best used as"), json!({ "required": true }))],
                            "actions": acts }));
                    } else {
                        if model.guidance_editable {
                            acts.push(args(action("provider.bestUseEdit", "Edit", !v.offline), context.clone()));
                            if model.custom() {
                                acts.push(args(action("provider.bestUseReset", "Reset to generated", !v.offline), context));
                            }
                        }
                        rows.push(if native { json!({ "id": id, "anchor": anchor,
                            "label": model.name, "detail": model.caption(), "layout": "setting", "bold": true,
                            "providerIndent": true, "labelColumn": true, "dimmed": dimmed, "actions": acts }) }
                        else { json!({ "id": id, "label": model.name, "status": model.provenance(), "dimmed": dimmed,
                            "detail": model.guidance_editable.then(|| format!("Best used as: {}", model.summary())), "actions": acts }) });
                    }
                }
            }
        }
    }
    if native {
        let reason = offline.as_deref().or(v.kinds.is_empty().then_some(model::NO_PROVIDER_KIND));
        sections.push(with(setting_section("providerInstances", &format!("Instances on {}", v.target_name), vec![]),
            json!({ "inlineActions": true, "labelHeader": true, "actions": [with(action("provider.openAdd", model::ADD_PROVIDER_INSTANCE, reason.is_none()),
                json!({ "kind": "quiet", "anchor": "settings.section.providerInstances.action", "detail": reason }))] })));
    } else {
        sections.push(section("instances", "Instances", std::mem::take(&mut rows)));
    }

    let active_kind = app
        .ui
        .set
        .add_kind
        .as_ref()
        .filter(|kind| v.kinds.contains(kind))
        .or_else(|| v.kinds.first());
    let choices = v
        .kinds
        .iter()
        .map(|kind| action(kind.as_str(), &model::kind_label(state, kind), true))
        .collect();
    let kind = &model::PROVIDER_KIND_FIELD;
    let choice_id = kind.id.as_str();
    let mut add_fields = vec![with(choice(choice_id, kind.label, active_kind.map(|kind| kind.as_str()), "provider.kind", choices), json!({
        "required": true, "type": if native { "selector" } else { "choice" },
        "anchor": "settings.row.providerKind.choice", "menu": "providerKind",
        "placeholder": if native { kind.placeholder } else { kind.compact_placeholder },
    }))];
    let home_available = active_kind.is_some_and(|kind| v.home_kinds.contains(kind));
    add_fields.extend(model::provider_add_text_fields(home_available).map(|descriptor| {
        let id = descriptor.id.as_str();
        let (label, placeholder) = if native { (descriptor.label, descriptor.placeholder) }
                                   else { (descriptor.compact_label, descriptor.compact_placeholder) };
        with(field(id, label, "", placeholder),
            json!({ "validation": "any", "anchor": native.then(|| format!("settings.flow.addInstance.field.{id}")) }))
    }));
    if !native || app.ui.set.providers_add_open {
        let mut controls = vec![submit(args(action("provider.add", model::PROVIDER_ADD_LABEL, !v.offline && active_kind.is_some()),
            json!({ "target": target })), true)];
        if native {
            controls[0] = primary(with(controls[0].clone(), json!({ "anchor": "settings.flow.addInstance.action.submit",
                "detail": offline.as_deref().unwrap_or(model::PROVIDER_ADD_REQUIREMENT) })));
            controls.push(with(cancel("provider.closeAdd", model::PROVIDER_CANCEL_LABEL),
                json!({ "anchor": "settings.flow.addInstance.action.cancel", "kind": "quiet" })));
        }
        let mut add = section("add", model::ADD_PROVIDER_INSTANCE, vec![json!({
            "id": format!("add:{target}"),
            "layout": if native { "form" } else { "inline" },
            "providerForm": native,
            "detail": (!native).then_some("A second instance of a kind needs a name, its own socket, or its own harness home."),
            "fields": add_fields, "actions": controls,
        })]);
        if native {
            add = with(add, json!({ "kind": "panel", "anchor": "settings.flow.addInstance", "focus": true, "tightTitle": true, "providerForm": true }));
        }
        sections.push(add);
    }
    if native {
        sections.push(with(section("instances", "", rows), json!({ "kind": "settingContinuation" })));
    }
    for other in state.targets.iter().filter(|t| &t.entry.id != target) {
        if let Some(view) = model::providers_view(state, &other.entry.id) {
            let heading = model::provider_attention_title(&view.target_name);
            let section_id = format!("providerAttention.{}", other.entry.id);
            let needs: Vec<_> = view.rows.iter().filter(|row| row.mark != Mark::Done).map(|row| {
                if native {
                    json!({ "id": row.instance, "label": row.name, "detail": row.status, "layout": "setting",
                        "anchor": format!("settings.row.{section_id}.{}", row.instance),
                        "labelColumn": true, "reservedChoice": true })
                } else {
                    json!({ "id": row.instance, "label": row.name, "status": row.status, "tone": tone(row.mark) })
                }
            }).collect();
            if !needs.is_empty() {
                sections.push(if native { setting_section(&section_id, &heading, needs) }
                    else { section(other.entry.id.as_str(), &heading, needs) });
            }
        }
    }
    json!({
        "detail": if !native && v.offline { format!("{} is not connected · showing what was last read.", v.target_name) } else { String::new() },
        "sections": sections
    })
}


/// The SSH sign-in's key file. It is read by the hub, on its computer: on the phone the field
/// takes a path there and says so, and nothing is picked from the phone's storage — HIRD never
/// copies the user's own keys (invariant 12, P445).
fn key_file_field(app: &HirdApp, path: &str) -> Value {
    if app.ui.platform == hird_core::input::Platform::Android {
        let pc = app.hub_machine().unwrap_or_else(|| "the PC".into());
        return with(field("keyPath", &format!("Key file on {pc}"), path, "~/.ssh/id_ed25519"), json!({ "type": "text", "required": true,
            "detail": format!("A path on {pc}, where the hub reads it. Keys are not sent from this phone: HIRD never copies your own keys.") }));
    }
    with(field("keyPath", "Key file", path, "Choose a key file"), json!({ "type": "file", "required": true }))
}

fn appearance(app: &HirdApp) -> Value {
    let theme = app.ui.theme.id();
    let default_size = crate::theme::size::UI;
    let mut choices = vec![action("default", "HIRD default", true)];
    choices.extend(app.fonts.choices.iter().map(|choice| json!({
        "id": choice.id, "label": choice.label, "enabled": true, "fontPreview": choice.native
    })));
    let value = |role: crate::fonts::Role| {
        let current = role.get(&app.ui.fonts);
        if app.fonts.choices.iter().any(|choice| choice.id == current) { current } else { "default" }
    };
    let limit = hird_core::settings::appearance::pill_limit(app.ui.pill_limit);
    json!({ "sections": [
        { "id": "chatLayout", "title": "Chat layout", "rows": [
            { "id": "pillLimit", "detail": hird_core::settings::appearance::PILL_LIMIT_CAPTION,
              "fields": [{ "id": "limit", "label": hird_core::settings::appearance::PILL_LIMIT_NAME, "type": "choice",
                "value": limit.selected, "action": "appearance.pillLimit",
                "options": limit.options.iter().map(|o| action(&o.id, &o.label, true)).collect::<Vec<_>>() }] }
        ] },
        { "id": "theme", "rows": [
            { "id": "theme", "fields": [{ "id": "theme", "label": "Theme", "type": "choice", "value": theme, "action": "appearance.theme",
                "options": [action("system", "Follow the system", true), action("dark", "Dark", true), action("light", "Light", true), action("custom", "Custom", true)] }] }
        ] },
        { "id": "font", "title": "Font size", "detail": "Scales the whole window; agent prose stays the largest text.", "rows": [
            { "id": "font", "label": format!("{:.1} pt", app.ui.font_size), "actions": [
                action("appearance.smaller", "Smaller", app.ui.font_size > 11.0),
                action("appearance.larger", "Larger", app.ui.font_size < 18.0),
                action("appearance.reset", "Reset", (app.ui.font_size - default_size).abs() > 0.01)
            ] }
        ] },
        { "id": "font-families", "title": "Fonts", "detail": (!app.fonts.catalog_ready).then_some("Loading installed fonts…"), "rows": [
            { "id": "normal-font", "layout": "inline", "fontSample": format!("{}\n{}", crate::fonts::SAMPLE, crate::fonts::NERD_SAMPLE),
                "fields": [{"id": "font", "label": "Normal font", "type": "choice", "sample": format!("{}\n{}", crate::fonts::SAMPLE, crate::fonts::NERD_SAMPLE), "value": value(crate::fonts::Role::Normal), "action": "appearance.normalFont", "options": choices}],
                "actions": [action("appearance.importNormal", "Import font…", !app.fonts.importing())]
            },
            { "id": "code-font", "layout": "inline", "fontSample": format!("{}\n{}", crate::fonts::CODE_SAMPLE, crate::fonts::NERD_SAMPLE), "codeFontSample": true,
                "fields": [{"id": "font", "label": "Code font", "type": "choice", "sample": format!("{}\n{}", crate::fonts::CODE_SAMPLE, crate::fonts::NERD_SAMPLE), "codeFont": true, "value": value(crate::fonts::Role::Code), "action": "appearance.codeFont", "options": choices}],
                "actions": [action("appearance.importCode", "Import font…", !app.fonts.importing())]
            },
            { "id": "font-error", "label": if app.fonts.importing() { Some("Sending the font to the hub…".to_owned()) } else { app.fonts.error.clone() } }
        ] },
        {"id":"custom-themes","title":"Custom themes","detail":app.theme_import.error,
         "actions":[action("appearance.importTheme","Import JSON…",!app.theme_import.importing() && !app.theme_import.exporting())],
         "cards":app.ui.themes.entries.values().map(|t| {
            json!({
                "name": t.name,
                "selected": app.ui.theme == ThemeChoice::Custom && app.ui.themes.selected == t.name,
                "palette": crate::theme::Palette::custom(t).view_colors(),
                "exportAction": args(action("appearance.exportTheme", hird_core::settings::appearance::EXPORT_THEME,
                    !app.theme_import.importing() && !app.theme_import.exporting()), json!({"name": t.name})),
            })
        }).collect::<Vec<_>>()}
    ] })
}

fn host(app: &HirdApp) -> Host {
    if app.host_windows {
        Host::Windows
    } else {
        Host::current()
    }
}

fn window(app: &HirdApp) -> Value {
    if app.ui.platform == hird_core::input::Platform::Android {
        return android_window(app);
    }
    let host = host(app);
    let mut rows = vec![json!({ "id": "current", "detail": in_use_line(&app.display.in_use, host) })];
    if app.display.restart_needed() {
        rows.push(json!({ "id": "restart", "status": "Applies when HIRD starts again." }));
    }
    if let Some(crashed) = app.display.file.crashed {
        rows.push(json!({ "id": "crashed", "detail": format!("{} is skipped until you try it again.", crashed.label(host)),
            "actions": [action("window.retryRenderer", "Try it again", true)] }));
    }
    let tray_enabled = app.shell.has_tray();
    json!({
        "sections": [
            section("close", "Closing the window", vec![json!({
                "id": "tray",
                "detail": if tray_enabled {
                    "Closing the window hides it in the system tray. Click the tray icon to open it again. Its menu has Quit. The hub keeps running either way."
                } else {
                    "Closing the window quits HIRD. The hub keeps running."
                },
                "actions": [toggle("window.tray", "Keep running in the tray when closed", tray_enabled && app.ui.tray_on_close, tray_enabled)]
            })]),
            section("display", "Display", rows),
            section("voice", "Voice", vec![voice_language_row(app)]),
        ]
    })
}

/// The option id for "Same as this device" (an empty id would read as no value).
const SAME_AS_DEVICE_ID: &str = "device";

/// The phone keeps the choice and the device locale locally; both clients use the same labels.
fn phone_voice_language() -> Value {
    use hird_core::voice_language::{CHOICES, SAME_AS_DEVICE};
    json!({
        "label": VOICE_LANGUAGE_LABEL,
        "deviceDefault": SAME_AS_DEVICE,
        "options": CHOICES.iter().map(|(tag, _)| action(tag, model::preferences::voice_language_label(tag), true)).collect::<Vec<_>>(),
    })
}

const VOICE_LANGUAGE_LABEL: &str = "Voice call language";

/// Settings → Window → Voice call language (docs/plan/voice-call.md § Language). The phone keeps
/// its own choice (ui/Settings.kt), so only the desktop shows this row.
fn voice_language_row(app: &HirdApp) -> Value {
    use hird_core::voice_language::{CHOICES, SAME_AS_DEVICE, label};
    let device = crate::voice_language::device();
    let same = match device.as_deref() {
        Some(tag) => format!("{SAME_AS_DEVICE} ({})", label(tag)),
        None => SAME_AS_DEVICE.to_owned(),
    };
    let mut options = vec![action(SAME_AS_DEVICE_ID, &same, true)];
    options.extend(CHOICES.iter().map(|(tag, name)| action(tag, name, true)));
    let chosen = &app.ui.voice_language;
    if !chosen.is_empty() && !CHOICES.iter().any(|(tag, _)| tag == chosen) {
        options.push(action(chosen, chosen, true));
    }
    let value = if chosen.is_empty() { SAME_AS_DEVICE_ID } else { chosen.as_str() };
    json!({
        "id": "voiceLanguage",
        "detail": "The language voice calls speak and dictation listens for. Code identifiers stay as they are.",
        "fields": [choice("voiceLanguage", VOICE_LANGUAGE_LABEL, Some(value), "window.voiceLanguage", options)]
    })
}

/// Settings → Android: whether the hub accepts the Android client over Tailscale (P377). The
/// setting is the hub's; in the Android app the page says so, naming the hub's computer.
fn android(app: &HirdApp) -> Value {
    let hub = &app.client.state.hub;
    let pc = app.hub_machine().unwrap_or_else(|| "the PC".into());
    let detail = format!("This setting belongs to the hub on {pc}. With it on, the hub accepts this phone over Tailscale, only from devices signed in to the same Tailscale account. Nothing is paired or stored. Turning it off ends this phone's connection.");
    json!({
        "sections": [section("tailscale", "Tailscale", vec![
            json!({ "id": "tailscale", "layout": "form", "detail": detail,
                "actions": [toggle("android.tailscale", "Allow the Android client over Tailscale", hub.tailscale_attach.unwrap_or(false), hub.tailscale_attach.is_some())]
            }),
            json!({ "id": "tailscaleStatus", "status": hub.tailscale_status })
        ])]
    })
}

/// Settings → Window in the Android app: the tray setting is **Keep running in the
/// background** (the same preference; its ongoing notification is the tray icon), and the
/// renderer is Android's own, so it is one line saying so, with nothing to choose.
fn android_window(app: &HirdApp) -> Value {
    json!({
        "sections": [
            section("close", "Leaving the app", vec![json!({
                "id": "tray",
                "detail": "HIRD stays attached in the background, with an ongoing notification. The notification has Open and Quit; Quit ends this app, never the hub.",
                "actions": [toggle("window.tray", "Keep running in the background", app.ui.tray_on_close, true)]
            })]),
            section("display", "Display", vec![
                json!({ "id": "current", "detail": "Drawn by Android (Jetpack Compose)." })
            ]),
        ]
    })
}

fn terminal_settings(app: &HirdApp) -> Value {
    let prefs = &app.ui.terminal;
    let controls = [
        ("copyOnSelect", "Copy on select", prefs.copy_on_select),
        ("ctrlVToShell", "Ctrl+V goes to the shell", prefs.ctrl_v_to_shell),
        ("confirmPaste", "Ask before pasting several lines", prefs.confirm_multiline_paste),
    ];
    let rows = controls.into_iter().map(|(id, label, enabled)| json!({
        "id": id, "actions": [toggle(&format!("terminal.{id}"),label,enabled,true)]
    })).collect();
    json!({ "sections": [section("clipboard","Clipboard and selection",rows)] })
}

fn keyboard(app: &HirdApp) -> Value {
    let bindings = &app.ui.bindings;
    let conflict = &app.ui.set.keys.conflict;
    let sections: Vec<_> = keys::Group::ALL.into_iter().map(|group| {
        let mut rows = Vec::new();
        for d in keys::COMMANDS.iter().filter(|d| d.group == group) {
            let fixed = d.cmd == keys::Cmd::Commander;
            let chords = if fixed { keys::default_chords(d) } else { bindings.chords(d.cmd) };
            let mut actions = Vec::new();
            let global = d.scope == Scope::Global && !fixed;
            let mut shortcut = json!({ "id": "chord", "type": "shortcut", "value": format_chords(&chords) });
            if global {
                shortcut["action"] = json!(format!("keys.record/{}", d.id));
                let default = format_chords(&keys::default_chords(d));
                let reset_description = if default.is_empty() { "Back to no key".to_owned() } else { format!("Back to {default}") };
                let params = json!({ "command": d.id });
                actions.extend([
                    args(action("keys.clear", "Clear", !chords.is_empty()), params.clone()),
                    args(with(action("keys.reset", "Reset", bindings.is_changed(d.cmd)), json!({ "detail": reset_description })), params)
                ]);
            } else if fixed {
                shortcut["detail"] = json!("Hardware keyboard");
            } else if let Scope::Local(where_) = d.scope {
                shortcut["detail"] = json!(where_);
                shortcut["placeholder"] = json!("—");
            }
            if global || matches!(d.cmd, keys::Cmd::NextTerminal | keys::Cmd::PrevTerminal) {
                actions.push(args(toggle("keys.inTerminal", "Works in the terminal", bindings.works_in_terminal(d.cmd), true),
                    json!({ "command": d.id })));
            }
            rows.push(json!({
                "id": d.id, "label": d.name, "detail": d.explain, "fields": [shortcut], "actions": actions
            }));
            if let Some((command, chord, other)) = conflict
                && *command == d.cmd
            {
                let other = keys::def_of(*other);
                let (text, actions) = match other.scope {
                    Scope::Global => (format!("{chord} is used by {}.", other.name),
                        vec![with(action("keys.replace", "Replace", true), json!({ "kind": "primary" })), cancel("keys.cancel", "Cancel")]),
                    Scope::Local(desc) => (format!("{chord} is used by {} {desc}. Choose another key.", other.name), vec![cancel("keys.cancel", "Cancel")])
                };
                rows.push(json!({ "id": format!("conflict:{}", d.id), "status": text, "tone": "warning", "actions": actions }));
            }
            if fixed {
                rows.push(json!({ "id": "note:commander", "detail": "Some input methods receive Ctrl+Space before HIRD." }));
            } else if let Some(note) = chords.iter().find_map(keys::os_note) {
                rows.push(json!({ "id": format!("note:{}", d.id), "detail": note }));
            }
        }
        section(group.label(), group.label(), rows)
    }).collect();
    json!({
        "detail": app.ui.input.pick(
            "Every command is also in the Commander. Click a key to record a new one. Esc cancels and Backspace clears. Keys without Ctrl or Alt act only when no text field has focus.",
            "Ctrl+Space opens Commander with a hardware keyboard. Tap an editable chord to record a new one. Esc cancels and Backspace clears. Keys without Ctrl or Alt act only when no text field has focus.",
        ),
        "actions": [action("keys.resetAll", "Reset all", !bindings.overrides.0.is_empty() || !bindings.in_terminal.is_empty())],
        "sections": sections
    })
}

fn call_schedule_rows(hub: &hird_core::state::HubState) -> Vec<Value> {
    let enabled = calls::schedule_ready(hub);
    let configured = hub.time_zone.as_deref().unwrap_or_default();
    let mut options = vec![action("", &calls::system_label(hub.effective_time_zone.as_deref()), true)];
    let zones = calls::time_zones(configured);
    options.extend(zones.iter().map(|zone| action(zone.id, &zone.label, true)));
    let mut rows = vec![
        json!({
            "id": "timeZone",
            "status": (!enabled).then_some("Connect to a hub that supports time zone settings to edit this schedule."),
            "fields": [with(choice("timeZone", "Hub time zone", Some(configured), "advanced.timeZone", options),
                json!({ "enabled": enabled, "searchable": true }))]
        }),
        json!({"id": "quietHours", "label": "Do not disturb", "bold": true, "detail": calls::QUIET_HELP}),
    ];
    let periods = &hub.agent_call_quiet_periods;
    let period_row = |id: String, label: String, period: hird_protocol::AgentCallQuietPeriod, actions: Vec<Value>| json!({
        "id": id, "label": label, "layout": "form",
        "fields": [
            {"id": "start", "label": "Start", "type": "time", "value": calls::format_minute(period.start_minute), "enabled": enabled},
            {"id": "end", "label": "End", "type": "time", "value": calls::format_minute(period.end_minute), "enabled": enabled}
        ],
        "actions": actions
    });
    for (index, period) in periods.iter().copied().enumerate() {
        let expected = json!({ "index": index, "originalStart": period.start_minute, "originalEnd": period.end_minute });
        let save = args(with(submit(primary(action("advanced.quietSave", "Save", enabled)), false),
            json!({ "requireChange": true })), expected.clone());
        let remove = args(with(action("advanced.quietRemove", "Remove", enabled),
            json!({ "kind": "danger", "resetFields": true })), expected);
        rows.push(period_row(
            format!("quiet:{index}:{}:{}", period.start_minute, period.end_minute),
            format!("Period {}", index + 1), period, vec![save, remove],
        ));
    }
    if periods.len() < calls::LIMIT {
        rows.push(period_row(
            format!("quietNew:{}", serde_json::to_string(periods).unwrap_or_default()),
            "New period".into(), calls::DEFAULT_PERIOD,
            vec![submit(primary(action("advanced.quietAdd", "Add period", enabled)), false)],
        ));
    }
    rows
}

fn advanced(app: &HirdApp) -> Value {
    let state = &app.client.state;
    let target = app
        .ui
        .set
        .diag_target
        .as_ref()
        .filter(|id| state.target(id).is_some())
        .or_else(|| state.targets.first().map(|t| &t.entry.id));
    let diag = if let Some(target) = target {
        let mut rows = vec![json!({ "id": "target", "fields": [
            choice("target", "Target", Some(target.as_str()), "diag.target", target_options(app))
        ] })];
        rows.extend(
            model::diagnostics(state, target)
                .into_iter()
                .enumerate()
                .map(|(index, (field, value))| {
                    json!({
                        "id": format!("diagnostic-{index}"), "label": field, "detail": value
                    })
                }),
        );
        rows
    } else {
        vec![json!({ "id": "empty", "detail": "No targets." })]
    };
    json!({ "sections": [
        section("send", "", vec![json!({ "id": "send", "fields": [{
            "id": "sendKey", "label": "Send key", "type": "choice", "action": "advanced.sendKey",
            "value": if app.ui.send_key == SendKey::Enter { "enter" } else { "ctrlEnter" },
            "options": [action("enter", "Enter sends · Shift+Enter is a new line", true),
                action("ctrlEnter", "Ctrl+Enter sends · Enter is a new line", true)]
        }] })]),
        section("hub", "Hub", vec![
            json!({ "id": "hub", "layout": "form",
                "detail": "Agents on different machines keep working together while this window is closed. Off: the hub exits a while after the last window closes and nothing is running.",
                // A client of a hub on another computer (the phone) shows it, never changes it:
                // the hub refuses (`remote_not_allowed`).
                "actions": [with(toggle("advanced.always", "Start the hub at login and keep it running", state.hub.always.unwrap_or(true), app.remote_pc().is_none()),
                    json!({ "detail": if app.remote_pc().is_some() { "Set on the PC." } else { "" } }))]
            }),
            json!({"id":"agentCallPolicy", "detail":"Let agents ring a connected HIRD Android phone. You must still answer before the microphone opens.",
                "fields":[{"id":"agentCallPolicy", "label":"Calls from agents", "type":"choice", "action":"advanced.agentCallPolicy",
                    "value":state.hub.agent_call_policy, "options":[action("disabled","Disabled (hide tool)",true),action("ask","Require prior authorization",true),action("always","Allow when needed",true)]}]}),
        ].into_iter().chain(state.hub.agent_call_ring_secs.map(|secs| json!({"id":"agentCallRingSecs",
            "detail":"How long the phone rings, and the agent waits, before the call counts as unanswered. A phone that reconnects within this time still rings.",
            "fields":[{"id":"agentCallRingSecs", "label":"Agent calls ring for", "type":"choice", "action":"advanced.agentCallRingSecs",
                "value": (calls::ring_minutes(secs) * 60).to_string(),
                "options": calls::RING_MINUTES.iter().map(|m| action(&(m * 60).to_string(), &calls::ring_label(*m), true)).collect::<Vec<_>>()}]})))
        .chain(call_schedule_rows(&state.hub)).chain([
            json!({"id":"diagnosticTelemetry", "detail":"Share phone connection events with this hub and its agents. Excludes messages, audio and addresses.",
                "actions":[toggle("advanced.diagnosticTelemetry", "Diagnostic telemetry", state.hub.diagnostic_telemetry == Some(true), true)]}),
            json!({"id":"autoSettle", "detail":"Automatically settle threads on new pull request merges. Does not change existing merged threads.",
                "actions":[toggle("advanced.autoSettle", "Auto settle on PR merge", state.hub.auto_settle_on_pr_merge, true)]}),
            json!({ "id": "error", "status": state.hub.last_error, "tone": "error" })
        ]).chain(update_rows(app)).chain(wsl_update_rows(app)).chain(reclaim_rows(app)).chain(transfer_rows(app)).collect()),
        section("cache", "Cache", vec![json!({
            "id": "cache", "detail": "Thread lists and transcripts are read again from each target. Drafts are kept.",
            "actions": [action("advanced.clearCache", "Clear cache", true)]
        })]),
        section("diagnostics", "Diagnostics", diag)
    ] })
}

fn update_rows(app: &HirdApp) -> Vec<Value> {
    let mut rows: Vec<_> = host_update_row(app).into_iter().collect();
    if let Some(offer) = app.update_offers().ui
        && let Some(caption) = app.updater.caption()
    {
        let label = match offer.source {
            hird_core::update::UpdateSource::Hub => format!("Update HIRD (this window) to build {}", hird_core::update::build_number(&offer.build).unwrap_or_default()),
            hird_core::update::UpdateSource::Github => "Update HIRD".into(),
        };
        let actions = match caption.action {
            Some(crate::updater::CaptionAction::Download) => vec![action("update.download", &label, true)],
            Some(crate::updater::CaptionAction::Install) => vec![action("update.install", "Restart to update", true)],
            None => vec![],
        };
        rows.push(json!({ "id": "windowUpdate", "detail": caption.tooltip, "actions": actions }));
    }
    #[cfg(feature = "hub")]
    for (index, label) in app.other_hub_updates() {
        rows.push(json!({
            "id": format!("savedHubUpdate:{index}"),
            "actions": [args(with(action("hubs.select", &label, true),
                json!({ "detail": "Switch to this hub to review the update." })), json!({ "index": index }))]
        }));
    }
    for daemon in hird_core::update::daemon_offers(&app.client.state) {
        let mut row = json!({ "id": format!("daemonUpdate:{}", daemon.id), "status": daemon.status });
        if daemon.can_update_now {
            row["actions"] = json!([args(action("target.updateDaemon", "Update now", true), json!({ "target": daemon.id }))]);
        }
        rows.push(row);
    }
    rows
}

/// The hub in this PC's WSL being brought to this build, or **Retry** when that failed (P423).
fn wsl_update_rows(app: &HirdApp) -> Vec<Value> {
    #[cfg(feature = "hub")]
    if let Some(line) = app.wsl_update_line() {
        let failed = app.wsl_update_failed();
        let actions = if failed { vec![with(action("hubs.retry", "Retry", true), json!({ "kind": "primary" }))] } else { Vec::new() };
        return vec![json!({ "id": "wslHubUpdate", "status": line, "tone": if failed { "warning" } else { "accent" }, "actions": actions })];
    }
    let _ = app;
    Vec::new()
}

/// **Start the hub here again**, when the hub moved away from this PC and does not answer.
fn reclaim_rows(app: &HirdApp) -> Vec<Value> {
    #[cfg(feature = "hub")]
    if let Some(line) = app.reclaim_line() {
        return vec![json!({ "id": "reclaim", "status": line, "tone": "warning",
            "actions": [with(action("hubs.reclaim", "Start the hub here again", true), json!({ "kind": "primary",
                "confirm": { "title": "Start the hub on this computer again?",
                    "text": app.reclaim_confirm_text(),
                    "ok": "Start here" } }))] })];
    }
    let _ = app;
    Vec::new()
}

/// Settings → Advanced → Hub → Transfer hub to… (docs/15-hub-transfer.md): the destinations
/// (those that cannot take the hub greyed, with why), a confirmation, then progress.
fn transfer_rows(app: &HirdApp) -> Vec<Value> {
    #[cfg(feature = "hub")]
    {
        let view = app.transfer_view();
        let mut row = json!({ "id": "transfer", "layout": "form",
            "detail": "Move the hub, with its threads, drafts and messages, to one of your targets: a WSL distro, a Linux server over SSH, or this PC's Windows. This window follows it there; phones reach it over Tailscale." });
        match &view.choices {
            Ok(choices) => {
                let options: Vec<Value> = choices.iter().map(|c| json!({
                    "id": c.target.as_str(), "label": c.label, "enabled": c.eligible, "detail": c.reason.clone().unwrap_or_default()
                })).collect();
                row["fields"] = json!([choice("transferTarget", "Transfer hub to", view.picked.as_ref().map(|t| t.as_str()), "hub.transferTarget", options)]);
            }
            Err(line) => row["status"] = json!(line),
        }
        let mut start = with(action("hub.transferStart", "Transfer hub…", view.can_start), json!({ "kind": "primary" }));
        if let Some((title, text)) = &view.confirm {
            start["confirm"] = json!({ "title": title, "text": text, "ok": "Transfer" });
        }
        row["actions"] = json!([start, action("hub.transferRefresh", "Refresh", app.client.state.hub.attached)]);
        std::iter::once(row).chain(transfer_progress_row(view.progress)).collect()
    }
    #[cfg(not(feature = "hub"))]
    {
        let _ = app;
        Vec::new()
    }
}

#[cfg(feature = "hub")]
fn transfer_progress_row(progress: Option<model::hubs::TransferProgress>) -> Option<Value> {
    let p = progress?;
    let mut progress = json!({ "id": "transferProgress", "label": p.label, "status": p.message,
        "tone": if p.failed { "error" } else { "" } });
    if p.confirm_routes {
        progress["actions"] = json!([
            with(action("hub.transferAcceptRoutes", "Transfer and disable listed targets", true), json!({ "kind": "primary" })),
            action("hub.transferCancelRoutes", "Cancel transfer", true)
        ]);
    } else if p.running {
        progress["fields"] = json!([{ "id": "progress", "type": "progress", "value": p.percent }]);
    }
    Some(progress)
}

/// Settings → Hubs (P412): the hubs this window can attach to, one at a time.
fn hubs_page(app: &HirdApp) -> Value {
    #[cfg(feature = "hub")]
    if app.desk_hubs.is_some() {
        let rows: Vec<Value> = app.hub_rows().into_iter().map(|h| {
            let mut actions = Vec::new();
            if !h.selected {
                actions.push(args(action("hubs.select", "Switch to this hub", true), json!({ "index": h.index })));
            }
            actions.push(args(with(action("hubs.rename", "Rename…", true), json!({ "detail": "The name shown for this hub here; empty uses the hub's own name." })),
                json!({ "key": h.key })));
            if h.retry {
                actions.push(args(action("hubs.retry", "Retry", true), json!({ "index": h.index })));
            }
            if h.reclaim {
                actions.push(args(with(action("hubs.reclaim", "Start the hub here again", true), json!({ "kind": "primary",
                    "confirm": { "title": "Start the hub on this computer again?",
                        "text": app.reclaim_confirm_text(),
                        "ok": "Start here" } })), json!({ "index": h.index })));
            }
            if h.local {
                // This PC: its hub is retired; the panel below says what that means (P435).
                actions.push(action("hubs.removeLocal", "Remove", app.local_hub_busy().is_none()));
            } else {
                let mut remove = with(action("hubs.remove", "Remove", h.removable), json!({
                    "detail": if h.selected { "Switch to another hub first." } else { "" },
                }));
                if app.ui.platform == hird_core::input::Platform::Android {
                    remove["confirm"] = json!({ "title": format!("Remove {}?", h.name),
                        "text": "This window forgets the hub. The hub itself, its threads and its targets are not touched.", "ok": "Remove" });
                }
                actions.push(args(remove, json!({ "index": h.index })));
            }
            json!({ "id": format!("hub-{}", h.index), "label": if h.selected { format!("✓ {}", h.name) } else { h.name.clone() },
                "detail": h.detail, "status": h.status, "tone": if h.retry { "warning" } else { "" }, "actions": actions })
        }).collect();
        let add = json!({ "id": "add", "layout": "form",
            "detail": "A hub on another computer, by its Tailscale name or address. That hub must allow clients over Tailscale (Settings → Android on that computer).",
            "status": app.hub_add_error(), "tone": "error",
            "fields": [with(field("address", "Address", "", "desk or desk.tailnet.ts.net:47380"), json!({ "required": true })),
                field("label", "Label (optional)", "", "Shown instead of the PC's name")],
            "actions": [submit(with(action("hubs.add", "Add hub", true), json!({ "kind": "primary" })), true)] });
        let mut rows = rows;
        if let Some(line) = app.local_hub_busy() {
            rows.push(json!({ "id": "localBusy", "detail": line }));
        }
        if let Some(e) = app.local_hub_error() {
            rows.push(json!({ "id": "localError", "status": e, "tone": "error" }));
        }
        let mut add_rows = vec![add];
        if app.can_run_hub_here() {
            use crate::app::local_choice::copy;
            add_rows.push(json!({ "id": "runHere", "detail": copy::RUN_HERE_DETAIL,
                "actions": [action("hubs.runHere", copy::RUN_HERE, true)] }));
        }
        let mut sections = vec![section("hubs", "Hubs", rows)];
        sections.extend(remove_local_panel(app));
        sections.push(section("addHub", "Add a hub", add_rows));
        return json!({
            "detail": "This window is attached to one hub at a time. Switching detaches from the current hub; its turns keep running.",
            "sections": sections
        });
    }
    let _ = app;
    json!({ "sections": [section("hubs", "Hubs", vec![json!({ "id": "none", "detail": "Hubs are kept by the app on this device." })])] })
}

fn component_row(component: Component, id: &str, release: bool, detail: Option<&str>) -> Value {
    let (status, tone) = match component.status {
        ComponentStatus::Current => (
            (if release {
                "this HIRD is up to date"
            } else {
                "up to date"
            })
            .to_owned(),
            "normal",
        ),
        ComponentStatus::Outdated(why) if release => (why, "warning"),
        ComponentStatus::Outdated(why) => (format!("needs updating · {why}"), "warning"),
        ComponentStatus::Unknown(why) => (why, "normal"),
    };
    let build = component.build.unwrap_or_else(|| "—".to_owned());
    json!({ "id": id, "label": format!("{} · {}", component.name, build), "status": status, "tone": tone, "detail": detail })
}

fn about(app: &HirdApp) -> Value {
    use crate::updater::Phase;
    let (version, id) = crate::BUILD.split_once('+').unwrap_or((crate::BUILD, ""));
    let build = if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
        format!("Build {id}")
    } else {
        format!("Development build ({id})")
    };
    let diagnostic = crate::troubleshoot::choice(&app.client.state);
    let info = with(
        section("build", &format!("HIRD {version}"), Vec::new()),
        json!({
            "detail": format!("{build} · {}", crate::BUILD),
            "actions": [
                with(action("about.releases", "Releases", true), json!({ "kind": "link" })),
                with(action("about.source", "Source", true), json!({ "kind": "link" })),
                with(action("about.troubleshoot", "Troubleshoot", diagnostic.is_some() || app.troubleshoot.open),
                    json!({ "detail": if diagnostic.is_none() { crate::troubleshoot::UNAVAILABLE } else { "" } }))
            ]
        }),
    );
    let mut components: Vec<_> = components::components(&app.client.state, crate::BUILD)
        .into_iter()
        .enumerate()
        .map(|(i, c)| component_row(c, &format!("component-{i}"), false, None))
        .collect();
    let last_checked = crate::settings::release_status(app);
    components.push(component_row(
        components::release(&app.updater.check, crate::BUILD),
        "release",
        true,
        last_checked.as_deref(),
    ));
    match &app.updater.phase {
        _ if app.updater.caption().is_none() => {}
        Phase::Idle => {}
        Phase::Installing(_) => {}
        Phase::Available(found) => components.push(json!({
            "id": "update", "label": format!("HIRD {} is available", found.manifest.version),
            "actions": [with(action("update.download", "Download", true), json!({ "kind": "primary" }))]
        })),
        Phase::Downloading { source, done, total } => components.push(json!({
            "id": "update", "label": format!("Downloading HIRD {}…", source.version()),
            "fields": [{ "id": "progress", "type": "progress", "value": (*total > 0).then(|| (100.0 * *done as f64 / *total as f64).min(100.0)) }]
        })),
        Phase::Ready(pending) => components.push(json!({
            "id": "update", "label": format!("HIRD {} is downloaded", pending.version),
            "actions": [with(action("update.install", "Restart to update", true), json!({ "kind": "primary" }))]
        })),
        Phase::StoppingHub { pending, label } => components.push(json!({
            "id": "update", "label": format!("HIRD {} is downloaded", pending.version),
            "status": format!("Stopping the hub in {label} to install it…"), "tone": "accent"
        })),
        Phase::Failed { message, .. } => components.push(json!({
            "id": "update", "status": message, "tone": "error",
            "actions": [action("update.download", "Try again", true)]
        }))
    }
    if let Some(notice) = &app.updater.notice {
        components.push(json!({ "id": "updateNotice", "status": notice, "tone": "warning" }));
    }
    let components = with(section("components", "Components", components), json!({
        "inlineActions": true,
        "actions": [with(action("about.refresh", "Refresh", true),
            json!({ "detail": "Check target connections and the latest release now" }))]
    }));
    let mut sections = vec![info, components];
    if let Some(pc) = host_update_section(app) {
        sections.push(pc);
    }
    if app.troubleshoot.open {
        let panel = &app.troubleshoot;
        let pending = panel.pending_label();
        let status = pending.map(|label| format!("Diagnosing with {label}…"))
            .or_else(|| panel.error.clone())
            .unwrap_or_else(|| diagnostic.as_ref().map_or(crate::troubleshoot::UNAVAILABLE, |c| c.label.as_str()).to_owned());
        let mut rows = vec![json!({
            "id": "symptom", "layout": "form",
            "status": status, "tone": if panel.error.is_some() { "error" } else { "" },
            "fields": [{
                "id": "symptom", "type": "textarea", "label": "Symptom", "value": panel.symptom,
                "placeholder": "What is happening?", "height": 90, "required": true,
                "enabled": pending.is_none(), "maxLength": crate::troubleshoot::MAX_SYMPTOM
            }],
            "actions": [with(action("about.diagnose", "Diagnose", diagnostic.is_some() && pending.is_none()),
                json!({ "kind": "primary", "submit": true }))]
        })];
        if !panel.report.is_empty() {
            rows.push(json!({
                "id": "diagnostic-report", "layout": "form", "resetKey": panel.report_version.to_string(),
                "fields": [{
                    "id": "report", "type": "textarea", "label": "Developer handoff",
                    "value": panel.report, "height": 290
                }],
                "actions": [with(action("about.copyReport", "Copy report", true), json!({ "copyField": "report" }))]
            }));
        }
        sections.push(with(section("troubleshoot", "Troubleshoot", rows),
            json!({ "detail": crate::troubleshoot::GUIDANCE })));
    }
    json!({ "sections": sections })
}

/// A phone newer than its PC's hub: **Update HIRD on <pc> to <build>**, and how that update
/// stands (`hub/update/request`, docs/install.md#updating-from-the-phone). Only for a hub on
/// another computer, and only while the phone's build is the newer release.
fn host_update_pc(app: &HirdApp) -> Option<String> {
    #[cfg(feature = "hub")]
    return app.update_hub_name();
    #[cfg(not(feature = "hub"))]
    app.remote_pc()
}

fn host_update_section(app: &HirdApp) -> Option<Value> {
    host_update_view(&host_update_pc(app)?, crate::BUILD, &app.client.state.hub)
}

/// The same row on its own, for the shell (`shell.hub.pcUpdate`): a phone newer than the hub
/// is not attached, so the card that says so carries the button (Settings may be out of reach).
pub(super) fn host_update_row(app: &HirdApp) -> Option<Value> {
    let section = host_update_section(app)?;
    section["rows"].as_array()?.first().cloned()
}

fn host_update_view(pc: &str, own: &str, hub: &hird_core::state::HubState) -> Option<Value> {
    use hird_core::state::HostUpdatePhase as P;
    let offered = hird_core::update::offers_host_update(own, hub.build.as_deref());
    let update = hub.host_update.as_ref()
        .filter(|u| u.requested_here || matches!(u.phase, P::Failed(_) | P::Succeeded(_)))
        .filter(|u| !offered || u.build == own || !matches!(u.phase, P::Succeeded(_)));
    if !offered && update.is_none() {
        return None;
    }
    let number = |b: &str| hird_core::update::build_number(b).map_or_else(|| b.to_owned(), |n| n.to_string());
    let label = format!("Update HIRD on {pc} to build {}", number(own));
    let button = || with(action("pc.update", &label, true), json!({
        "kind": "primary",
        "confirm": {
            "title": format!("Update HIRD on {pc}?"),
            "text": crate::updater::hub_update_confirmation(pc, own, hub.hub_kind),
            "ok": "Update"
        }
    }));
    let mut row = json!({ "id": "pc", "label": format!("HIRD on {pc}"),
        "detail": format!("{pc} runs HIRD {}; this device runs {own}.", hub.build.as_deref().unwrap_or("?")) });
    match update.map(|u| &u.phase) {
        None => row["actions"] = json!([button()]),
        Some(P::Requesting) => row["status"] = json!(format!("Asking {pc} to update…")),
        Some(P::Downloading { done, total }) => {
            row["status"] = json!(format!("{pc} is downloading HIRD {own}…"));
            row["fields"] = json!([{ "id": "progress", "type": "progress", "value": (*total > 0).then(|| (100.0 * *done as f64 / *total as f64).min(100.0)) }]);
        }
        Some(P::Installing) => row["status"] = json!(format!("{pc} is installing HIRD {own} and restarting its hub.")),
        Some(P::Restarting) => row["status"] = json!(format!("{pc} is updating… This device reconnects when it is back.")),
        Some(P::Other(phase)) => row["status"] = json!(format!("{pc}: {phase}")),
        Some(P::Succeeded(message)) => {
            row["status"] = json!(message);
            row["updateOutcome"] = json!("succeeded");
        }
        Some(P::Failed(why)) => {
            row["status"] = json!(why);
            row["tone"] = json!("error");
            if offered {
                row["actions"] = json!([button()]);
            }
        }
    }
    Some(section("pc", &format!("HIRD on {pc}"), vec![row]))
}

/// A stale frame can navigate local recovery, but never send/approve/update through a cached hub.
pub(super) fn hub_recovery_command_allowed(app: &HirdApp, p: &Value) -> bool {
    if app.hub_recovery().is_none() { return false }
    let id = string(p, "id");
    matches!(id, "hubs.manage" | "hubs.recoverSelect" | "hubs.recoverRetry")
        || (app.ui.settings && app.ui.settings_page == Page::Hubs
            && matches!(id, "hubs.select" | "hubs.retry" | "hubs.add" | "hubs.openAdd" | "hubs.closeAdd"))
}

pub(super) fn command(
    app: &mut HirdApp,
    settings_selection: &mut Option<TargetId>,
    name: &str,
    p: &Value,
) -> Result<(), String> {
    if name != "settings.action" {
        return Err("Unknown settings command.".into());
    }
    let id = string(p, "id");
    let values = &p["values"];
    if id.starts_with("browsers.") {
        return browsers::command(app, id, values);
    }
    if id.starts_with("projects.") {
        return projects::command(app, id, values);
    }
    if id.starts_with("catalog.") {
        return crate::catalog_settings::settings_command(app, id, values);
    }
    if id.starts_with("tags.") {
        return tags::command(app, id, values);
    }
    let action = match id {
        "first.start" if first_run::first_run(&app.client.state).can_start => Action::StartFirstThread,
        "first.wsl" if app.host_windows => {
            app.apply(vec![
                Action::WslOn(true),
                Action::SettingsPage(Page::Targets),
            ]);
            return Ok(());
        }
        "ssh.add" => {
            crate::settings::targets::cancel_import(app);
            app.ui.set.ssh = Some(SshPanel::new(app.now(), None));
            app.ui.set.revoke = None;
            if !app.ui.settings || app.ui.settings_page != Page::Targets {
                app.apply(vec![Action::SettingsPage(Page::Targets)]);
            }
            return Ok(());
        }
        "target.enabled" => Action::TargetEnabled(target_id(app, values)?, checked(values)?),
        "target.retry" => Action::Retry(target_id(app, values)?),
        "target.updateDaemon" => Action::UpdateDaemon(target_id(app, values)?),
        "target.remove" => {
            let target = target_id(app, values)?;
            if app.ui.platform != hird_core::input::Platform::Android {
                return targets::begin_confirmation(app, &target, model::targets_page::ActionId::Remove);
            }
            // Inline, with the shared confirmation's words: what Remove forgets and keeps.
            tailnet::confirm_row(app, &target, model::targets_page::ActionId::Remove).ok_or("Remove is unavailable.")?;
            app.ui.set.remove_confirm = Some(target);
            return Ok(());
        }
        "target.removeOnly" => {
            let target = target_id(app, values)?;
            if app.ui.set.remove_confirm.as_ref() != Some(&target) {
                return Err("The removal confirmation has closed.".into());
            }
            app.ui.set.remove_confirm = None;
            Action::RemoveTarget(target)
        }
        "target.removeCancel" => {
            app.ui.set.remove_confirm = None;
            return Ok(());
        }
        "wsl.enabled" if app.host_windows => Action::WslOn(checked(values)?),
        "wsl.open" if app.host_windows && app.client.state.wsl_on => {
            app.ui.set.wsl_add_open = true;
            Action::LoadDistros
        }
        "target.defaults" => {
            let target = target_id(app, values)?;
            app.ui.set.target_defaults = Some(hird_core::target_defaults::Plate::open(&app.client.state, &target)
                .ok_or("This hub cannot keep a target's default mode; update it first.")?);
            return Ok(());
        }
        "targetDefaults.set" => {
            let plate = app.ui.set.target_defaults.as_mut().ok_or("The defaults panel has closed.")?;
            let key = values["tier"].as_str().or(values["value"].as_str()).unwrap_or_default();
            plate.key = hird_core::target_defaults::option(key).ok_or("Choose a tier.")?.key;
            plate.error = None;
            return Ok(());
        }
        "targetDefaults.save" => {
            // The client asks for Full access in its own confirmation before sending this.
            let plate = app.ui.set.target_defaults.clone().ok_or("The defaults panel has closed.")?;
            // The confirmation the client showed was for the tier the panel showed; a different
            // one in the submitted values is refused rather than saved unconfirmed.
            if values["tier"].as_str().is_some_and(|k| k != plate.key) {
                return Err("The choice changed. Review it and save again.".into());
            }
            if let Some(reason) = plate.save_blocked(&app.client.state) { return Err(reason.into()); }
            let option = hird_core::target_defaults::option(plate.key).ok_or("Choose a tier.")?;
            if !app.client.set_target_default_tier(&plate.target, option.tier) {
                return Err("This hub cannot keep a target's default mode; update it first.".into());
            }
            app.ui.set.target_defaults = None;
            return Ok(());
        }
        "targetDefaults.cancel" => {
            app.ui.set.target_defaults = None;
            return Ok(());
        }
        "wsl.close" => {
            app.ui.set.wsl_add_open = false;
            app.ui.set.wsl_distro.clear();
            app.ui.set.wsl_user.clear();
            return Ok(());
        }
        "wsl.refresh" if app.host_windows && app.client.state.wsl_on => Action::LoadDistros,
        "wsl.choose" if app.host_windows && app.client.state.wsl_on => {
            let distro = string(values, "distro");
            if !app
                .client
                .state
                .wsl_distros
                .list
                .iter()
                .any(|d| d.name == distro)
            {
                return Err("Choose an installed distribution.".into());
            }
            app.client.choose_wsl_distro(Some(distro.to_owned()));
            return Ok(());
        }
        "wsl.add" if app.host_windows && app.client.state.wsl_on => {
            let distro = string(values, "distro").trim();
            if distro.is_empty()
                || match model::distro_picker(&app.client.state) {
                    DistroPicker::Loading => true,
                    DistroPicker::Choose { options, .. } => {
                        !options.iter().any(|option| option.name == distro)
                    }
                    DistroPicker::Typed { .. } => false,
                }
            {
                return Err("Choose a distribution to add.".into());
            }
            let user = string(values, "user").trim();
            if user.contains('\0') {
                return Err("Remove the null character from the user name.".into());
            }
            app.ui.set.wsl_add_open = false;
            let name = if user.is_empty() {
                format!("wsl: {distro}")
            } else {
                format!("wsl: {distro} ({user})")
            };
            let transport = WslTransport {
                distro: distro.to_owned(),
                user: (!user.is_empty()).then(|| user.to_owned()),
            };
            app.client.choose_wsl_distro(None);
            Action::AddTarget(name, TargetTransport::Wsl(transport))
        }
        "providers.target" => {
            *settings_selection = Some(target_id(app, values)?);
            return Ok(());
        }
        "providers.sessionDiscovery" => Action::SessionDiscovery(target_id(app, values)?, checked(values)?),
        "providers.refresh" => {
            let target = connected_target(app, values)?;
            let instance = string(values, "instance");
            let instance = if instance.is_empty() {
                None
            } else {
                Some(instance_id(app, &target, values)?)
            };
            Action::RefreshProviders(target, instance)
        }
        "provider.kind" => {
            let target = settings_target(app, settings_selection.as_ref())
                .ok_or("No target is selected.")?;
            app.ui.set.add_kind = Some(provider_kind(app, target, values)?);
            return Ok(());
        }
        "provider.openAdd" => {
            app.ui.set.providers_add_open = true;
            return Ok(());
        }
        "provider.closeAdd" => {
            app.ui.set.providers_add_open = false;
            return Ok(());
        }
        "provider.add" => {
            let target = connected_target(app, values)?;
            let kind = provider_kind(app, &target, values)?;
            let name = string(values, "name").trim();
            let socket = string(values, "socket").trim();
            // The harness home (P300): only for a kind whose instances report it.
            let home_kind = model::providers_view(&app.client.state, &target).is_some_and(|v| v.home_kinds.contains(&kind));
            let home = if home_kind { string(values, "home").trim() } else { "" };
            if name.is_empty() && socket.is_empty() && home.is_empty() {
                return Err("Supply a name, socket or harness home for the instance.".into());
            }
            app.ui.set.providers_add_open = false;
            Action::AddInstance(target, kind, name.to_owned(), socket.to_owned(), home.to_owned())
        }
        "provider.cancel" => {
            app.ui.set.edit = None;
            return Ok(());
        }
        "provider.bestUsePanel" => {
            let target = target_id(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let scope = (target, instance);
            app.ui.set.model_guidance_panel = (app.ui.set.model_guidance_panel.as_ref() != Some(&scope)).then_some(scope);
            app.ui.set.model_guidance_edit = None;
            return Ok(());
        }
        "provider.bestUseCancel" => {
            app.ui.set.model_guidance_edit = None;
            return Ok(());
        }
        "provider.modelEnabled" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let provider = app.client.state.target(&target)
                .and_then(|t| t.providers.iter().find(|p| p.instance == instance))
                .filter(|p| p.capabilities.contains(&hird_protocol::Capability::ModelAvailability))
                .ok_or_else(|| "This provider instance has no model switch.".to_owned())?;
            let model = hird_protocol::ModelId::new(string(values, "model"));
            if provider.find_model(&model).is_none() {
                return Err("This provider instance no longer lists that model.".into());
            }
            let enabled = values["checked"].as_bool().ok_or_else(|| "Expected a model switch value.".to_owned())?;
            Action::ModelEnabled(target, instance, model, enabled)
        }
        "provider.explainsApprovals" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let model = hird_protocol::ModelId::new(string(values, "model"));
            let enabled = values["checked"].as_bool().ok_or_else(|| "Expected an explanation model switch value.".to_owned())?;
            Action::ApprovalExplanationModel(target, instance, enabled.then_some(model))
        }
        "provider.bestUseEdit" | "provider.bestUseSave" | "provider.bestUseReset" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let model = model::providers_view(&app.client.state, &target)
                .and_then(|view| view.rows.into_iter().find(|row| row.instance == instance))
                .and_then(|row| row.model_guidance.into_iter().find(|m| {
                    m.id.as_str() == string(values, "model") && m.specific.as_str() == string(values, "expectedModel")
                }))
                .ok_or_else(|| "The model changed while you were editing. Reopen its current guidance.".to_owned())?;
            if id == "provider.bestUseEdit" {
                app.ui.set.model_guidance_edit = Some(crate::settings::ModelGuidanceEdit::new(&target, &instance, &model));
                return Ok(());
            }
            let summary = if id == "provider.bestUseSave" {
                let text = string(values, "bestUse").trim();
                if !crate::settings::valid_model_guidance(text) {
                    return Err("Enter a model recommendation or reset it to generated guidance.".into());
                }
                Some(text.to_owned())
            } else {
                None
            };
            app.ui.set.model_guidance_edit = None;
            Action::ModelBestUse(target, instance, model.id, model.specific, summary)
        }
        "provider.homeCancel" => {
            app.ui.set.home_edit = None;
            return Ok(());
        }
        "provider.maintain" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let wanted = hird_core::settings::maintenance::action_from_key(string(values, "action"))
                .ok_or("This maintenance action is unavailable.")?;
            // Only what the row offers now (capabilities, status, nothing in flight).
            model::providers_view(&app.client.state, &target)
                .and_then(|v| v.rows.into_iter().find(|row| row.instance == instance))
                .filter(|row| row.offers.iter().any(|o| o.action == wanted))
                .ok_or("This instance does not offer that now.")?;
            Action::Maintain(target, instance, wanted)
        }
        "provider.maintainConfirm" => Action::ConfirmMaintenance,
        "provider.maintainCancel" => Action::CancelMaintenance,
        "provider.maintenanceClear" => {
            let target = target_id(app, values)?;
            let instance = instance_id(app, &target, values)?;
            Action::DismissMaintenance(target, instance)
        }
        "provider.signInOpen" => {
            let target = target_id(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let url = model::providers_view(&app.client.state, &target)
                .and_then(|v| v.rows.into_iter().find(|row| row.instance == instance))
                .and_then(|row| row.outcome.into_iter().find_map(|o| o.sign_in))
                .and_then(|w| w.url)
                .ok_or("No sign-in is waiting here.")?;
            Action::OpenUrl(url)
        }
        "provider.signInCode" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let code = string(values, "code").trim();
            if code.is_empty() {
                return Err("Paste the code the sign-in page shows.".into());
            }
            Action::SignInCode(target, instance, crate::app::SecretCode(code.to_owned()))
        }
        "provider.homeConfirm" => Action::ConfirmInstanceHome,
        "provider.homeKeep" => Action::CancelInstanceHome,
        "provider.homeEdit" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let home = model::providers_view(&app.client.state, &target)
                .and_then(|v| v.rows.into_iter().find(|row| row.instance == instance))
                .and_then(|row| row.home)
                .ok_or("This instance has no harness home to set.")?;
            app.ui.set.home_edit = Some((target, instance, home.set.unwrap_or_default()));
            return Ok(());
        }
        "provider.homeSave" | "provider.homeDefault" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            if !app.ui.set.home_edit.as_ref().is_some_and(|(t, i, _)| t == &target && i == &instance) {
                return Err("This harness home is not being edited.".into());
            }
            app.ui.set.home_edit = None;
            let home = if id == "provider.homeSave" { string(values, "home").trim().to_owned() } else { String::new() };
            Action::InstanceHome(target, instance, home)
        }
        "provider.edit" => {
            let target = connected_target(app, values)?;
            let instance = instance_id(app, &target, values)?;
            let config = app
                .client
                .state
                .target(&target)
                .and_then(|record| record.instance_configs.as_ref())
                .and_then(|configs| configs.iter().find(|c| c.id == instance && !c.implicit))
                .ok_or("This provider cannot be edited.")?;
            let name = config.name.clone().unwrap_or_default();
            let socket = config
                .endpoint
                .as_ref()
                .and_then(|e| e.socket.as_ref())
                .map(ToString::to_string)
                .unwrap_or_default();
            app.ui.set.edit = Some((target, instance, name, socket));
            return Ok(());
        }
        "provider.enabled" | "provider.outside" | "provider.trust" | "provider.resumeAtLimit" | "provider.save"
        | "provider.remove" => provider_command(app, id, values)?,
        "diag.target" => {
            app.ui.set.diag_target = Some(target_id(app, values)?);
            return Ok(());
        }
        "appearance.importTheme" => { app.import_theme(); return Ok(()); }
        "appearance.exportTheme" => { return app.export_theme(string(values, "name")); }
        "appearance.selectTheme" => { app.select_theme(string(values,"name"))?; return Ok(()); }
        "appearance.pillLimit" => {
            app.ui.pill_limit = string(values, "limit").parse::<usize>().ok()
                .filter(|n| (hird_core::agents::PILL_LIMIT_MIN..=hird_core::agents::PILL_MAX).contains(n))
                .ok_or("Choose a floating worker limit from 1 to 7.")?;
            return Ok(());
        }
        "appearance.chatAlignment" => {
            app.ui.chat_alignment = hird_core::shell_layout::ChatAlignment::from_id(string(values, "alignment"))
                .ok_or("Choose Centered or Left aligned.")?;
            return Ok(());
        }
        "appearance.theme" => Action::Theme(match string(values, "theme") {
            "custom" => ThemeChoice::Custom,
            "dark" => ThemeChoice::Dark,
            "light" => ThemeChoice::Light,
            "system" => ThemeChoice::System,
            _ => return Err("Choose a theme.".into()),
        }),
        "appearance.normalFont" | "appearance.codeFont" => {
            let choice = string(values, "font");
            let role = if id == "appearance.normalFont" { crate::fonts::Role::Normal } else { crate::fonts::Role::Code };
            if choice == "default" || app.fonts.choices.iter().any(|font| font.id == choice) {
                role.set(&mut app.ui.fonts, if choice == "default" { String::new() } else { choice.to_owned() });
            }
            return Ok(());
        }
        "appearance.importNormal" | "appearance.importCode" => {
            let role = if id == "appearance.importNormal" { crate::fonts::Role::Normal } else { crate::fonts::Role::Code };
            app.import_font(role);
            return Ok(());
        }
        "appearance.smaller" | "appearance.larger" | "appearance.reset" => {
            use model::appearance::{SizeAction, SizeStepper};
            let change = match id {
                "appearance.smaller" => SizeAction::Smaller,
                "appearance.larger" => SizeAction::Larger,
                _ => SizeAction::Reset,
            };
            app.ui.font_size = SizeStepper::new(app.ui.font_size).apply(change);
            return Ok(());
        }
        "terminal.copyOnSelect" | "terminal.ctrlVToShell" | "terminal.confirmPaste" => {
            let on = checked(values)?;
            match id {
                "terminal.copyOnSelect" => app.ui.terminal.copy_on_select = on,
                "terminal.ctrlVToShell" => app.ui.terminal.ctrl_v_to_shell = on,
                _ => app.ui.terminal.confirm_multiline_paste = on,
            }
            return Ok(());
        }
        "android.tailscale" => {
            app.client.set_tailscale_attach(checked(values)?);
            return Ok(());
        }
        "window.tray" if app.shell.has_tray() || app.ui.platform == hird_core::input::Platform::Android => {
            app.ui.tray_on_close = checked(values)?;
            return Ok(());
        }
        "window.voiceLanguage" => {
            let picked = string(values, "voiceLanguage");
            app.ui.voice_language = if picked == SAME_AS_DEVICE_ID {
                String::new()
            } else {
                hird_core::voice_language::normalize(picked).ok_or("This language is unavailable.")?
            };
            return Ok(());
        }
        "window.retryRenderer" => {
            app.display.choose(app.display.file.renderer);
            return Ok(());
        }
        "approvals.main" | "approvals.fallback" => {
            let slot = id.trim_start_matches("approvals.");
            let value: Option<hird_protocol::ExplanationModel> = serde_json::from_str(string(values, slot)).map_err(|_| "Unknown model.")?;
            if value.as_ref().is_some_and(|v| !model::explanation_choices(&app.client.state).iter().any(|(c, _)| c == v)) { return Err("Model unavailable.".into()); }
            let mut models = app.client.state.hub.explanations.clone();
            if slot == "main" { models.main = value; } else { models.fallback = value; }
            app.client.set_explanations(models);
            return Ok(());
        }
        "advanced.agentCallPolicy" => {
            let policy = match string(values, "agentCallPolicy") {
                "disabled" => hird_protocol::AgentCallPolicy::Disabled,
                "ask" => hird_protocol::AgentCallPolicy::Ask,
                "always" => hird_protocol::AgentCallPolicy::Always,
                _ => return Err("Choose an agent call policy.".into()),
            };
            app.client.set_agent_call_policy(policy);
            return Ok(());
        }
        "advanced.agentCallRingSecs" => {
            let secs: u32 = string(values, "agentCallRingSecs").parse().map_err(|_| "Choose how long agent calls ring.")?;
            if !calls::RING_MINUTES.iter().any(|m| m * 60 == secs) { return Err("Choose how long agent calls ring.".into()); }
            app.client.set_agent_call_ring_secs(secs);
            return Ok(());
        }
        "advanced.timeZone" => {
            let hub = &app.client.state.hub;
            if !calls::schedule_ready(hub) { return Err("Connect to the hub to edit its time zone.".into()); }
            let zone = values["timeZone"].as_str().filter(|zone| calls::valid_time_zone(zone))
                .ok_or("Choose a hub time zone.")?;
            if zone != hub.time_zone.as_deref().unwrap_or_default() {
                app.client.set_time_zone(zone);
            }
            return Ok(());
        }
        "advanced.quietAdd" | "advanced.quietSave" | "advanced.quietRemove" => {
            let hub = &app.client.state.hub;
            if !calls::schedule_ready(hub) { return Err("Connect to the hub to edit its schedule.".into()); }
            let number = |key: &str| values[key].as_u64().ok_or("Choose a quiet period.");
            let edit = if id == "advanced.quietAdd" { None } else {
                Some((
                    usize::try_from(number("index")?).map_err(|_| "Unknown period.")?,
                    hird_protocol::AgentCallQuietPeriod {
                        start_minute: u16::try_from(number("originalStart")?).map_err(|_| "Unknown start time.")?,
                        end_minute: u16::try_from(number("originalEnd")?).map_err(|_| "Unknown end time.")?,
                    },
                ))
            };
            let replacement = if id == "advanced.quietRemove" { None } else {
                Some(calls::period(string(values, "start"), string(values, "end"))?)
            };
            let next = calls::change_period(&hub.agent_call_quiet_periods, edit, replacement)?;
            if next != hub.agent_call_quiet_periods {
                app.client.set_agent_call_quiet_periods(next);
            }
            return Ok(());
        }
        "advanced.diagnosticTelemetry" => {
            app.client.set_diagnostic_telemetry(checked(values)?);
            return Ok(());
        }
        "advanced.autoSettle" => {
            app.client.set_auto_settle_on_pr_merge(checked(values)?);
            return Ok(());
        }
        "advanced.sendKey" => {
            app.ui.send_key = match string(values, "sendKey") {
                "enter" => SendKey::Enter,
                "ctrlEnter" => SendKey::CtrlEnter,
                _ => return Err("Choose a send key.".into()),
            };
            return Ok(());
        }
        "notifications.enabled" | "notifications.questions" | "notifications.sound" | "notifications.choice" => {
            let mut prefs = app.client.state.hub.notifications;
            match id {
                "notifications.enabled" => prefs.enabled = checked(values)?,
                "notifications.questions" => prefs.include_questions = checked(values)?,
                "notifications.sound" => prefs.sound = checked(values)?,
                _ => prefs.sound_choice = serde_json::from_value(json!(string(values, "soundChoice"))).map_err(|_| "Unknown sound.")?,
            }
            app.client.set_notifications(prefs);
            return Ok(());
        }
        "advanced.always" => Action::SetAlways(checked(values)?),
        "hubs.select" => Action::SelectHub(index(values)?),
        #[cfg(feature = "hub")]
        "hubs.recoverSelect" if app.hub_recovery().is_some() && app.hub_change_unavailable().is_none() => {
            let key = string(values, "key");
            let row = app.hub_rows().into_iter().find(|hub| !hub.selected && hub.key == key)
                .ok_or("That hub is no longer saved.")?;
            Action::SelectHub(row.index)
        }
        #[cfg(feature = "hub")]
        "hubs.recoverRetry" if app.hub_recovery().is_some() && app.hub_change_unavailable().is_none() => Action::RetryHub,
        "hubs.manage" => Action::SettingsPage(Page::Hubs),
        #[cfg(feature = "hub")]
        "hubs.remove" if app.ui.platform != hird_core::input::Platform::Android => {
            let index = index(values)?;
            app.ui.hub_remove_confirm = app.hub_rows().into_iter().find(|h| h.index == index && h.removable && !h.local)
                .map(|h| h.key);
            return Ok(());
        }
        "hubs.remove" => Action::RemoveHub(index(values)?),
        "hubs.rename" => {
            #[cfg(feature = "hub")]
            {
                let key = string(values, "key");
                let row = app.hub_rows().into_iter().find(|h| h.key == key).ok_or("That hub is no longer saved.")?;
                app.ui.hub_rename = Some((row.key, row.label));
            }
            return Ok(());
        }
        "hubs.openAdd" => {
            app.ui.set.hub_add_open = true;
            return Ok(());
        }
        "hubs.closeAdd" => {
            app.ui.set.hub_add_open = false;
            return Ok(());
        }
        "hubs.saveRename" => {
            let (key, _) = app.ui.hub_rename.take().ok_or("The rename form has closed.")?;
            Action::RenameHub(key, string(values, "label").to_owned())
        }
        "hubs.cancelRename" => {
            app.ui.hub_rename = None;
            return Ok(());
        }
        "hubs.retry" => Action::RetryHub,
        "hubs.reclaim" => Action::ReclaimHub,
        "hubs.add" => Action::AddHub(string(values, "address").to_owned(), string(values, "label").to_owned()),
        "hubs.removeLocal" => Action::RemoveLocalOpen,
        "hubs.removeLocalSwitch" => Action::RemoveLocalSwitch(string(values, "switchTo").parse().map_err(|_| "Expected a hub.")?),
        "hubs.removeLocalConfirm" => Action::RemoveLocalConfirm,
        "hubs.removeLocalCancel" => Action::RemoveLocalCancel,
        "hubs.runHere" | "first.here" => Action::UseThisComputer,
        "first.connect" => Action::TryHub(string(values, "address").to_owned(), string(values, "label").to_owned()),
        "hub.transferRefresh" => Action::TransferCandidates,
        #[cfg(feature = "hub")]
        "hub.tailnetAdd" => return app.open_tailnet_machine(string(values, "host")),
        "hub.transferTarget" => Action::TransferTarget(TargetId::new(string(values, "transferTarget"))),
        #[cfg(feature = "hub")]
        "hub.reviewTransfer" if app.ui.settings && app.ui.settings_page == Page::Advanced
            && app.ui.platform != hird_core::input::Platform::Android => {
            let view = app.transfer_view();
            app.ui.transfer_confirm = view.picked.filter(|_| view.can_start);
            return Ok(());
        }
        "hub.transferStart" if app.ui.platform == hird_core::input::Platform::Android => Action::TransferStart,
        "hub.transferAcceptRoutes" => Action::TransferConfirmRoutes(true),
        "hub.transferCancelRoutes" => Action::TransferConfirmRoutes(false),
        "advanced.clearCache" if app.ui.platform != hird_core::input::Platform::Android => {
            app.ui.set.clear_cache_confirm = true;
            return Ok(());
        }
        "advanced.clearCache" => Action::ClearCache,
        "about.releases" => Action::OpenUrl(format!("{REPOSITORY}/releases")),
        "about.source" => Action::OpenUrl(REPOSITORY.to_owned()),
        "about.refresh" => Action::RefreshComponents,
        "about.troubleshoot" => {
            app.troubleshoot.open = !app.troubleshoot.open;
            return Ok(());
        }
        "about.diagnose" => {
            app.troubleshoot.symptom = string(values, "symptom").to_owned();
            app.troubleshoot.start(&mut app.client, "Android", app.host_windows);
            return Ok(());
        }
        "update.download" => {
            app.updater.download();
            return Ok(());
        }
        "pc.update" if host_update_pc(app).is_some() => {
            app.client.request_host_update();
            return Ok(());
        }
        "update.install" => {
            if let Err(error) = app.install_update() {
                app.updater.notice = Some(error);
            }
            return Ok(());
        }
        _ if id.starts_with("keys.") => return keyboard_command(app, id, values),
        _ if id.starts_with("ssh.") => return ssh_command(app, id, values),
        _ if id.starts_with("tailnet.") => return tailnet::command(app, id, values),
        _ => return Err("This settings action is unavailable.".into()),
    };
    app.apply(vec![action]);
    Ok(())
}

fn index(values: &Value) -> Result<usize, String> {
    values["index"].as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| "Expected a hub.".to_owned())
}

fn checked(values: &Value) -> Result<bool, String> {
    values["checked"]
        .as_bool()
        .ok_or_else(|| "The switch value is missing.".into())
}

/// Sign in, update, restart the daemon (P633): the offers, the last outcome with what it needs
/// from the user, and on Android the confirmation (the desktop shows it as a dialog).
#[allow(clippy::too_many_arguments)]
fn maintenance_rows(app: &HirdApp, target: &TargetId, row: &model::InstanceRow, native: bool, offline: bool,
    offline_reason: Option<&str>, base: &str, rows: &mut Vec<Value>) {
    use hird_core::settings::maintenance as maint;
    let context = |extra: Value| with(json!({ "target": target, "instance": row.instance }), extra);
    for offer in &row.offers {
        let key = maint::action_key(&offer.action);
        let mut control = args(action("provider.maintain", &offer.label, !offline), context(json!({ "action": key })));
        let anchor = format!("{base}.maintain.{key}");
        if native {
            control = with(control, json!({ "anchor": format!("{anchor}.action"), "kind": "quiet", "detail": offline_reason }));
            rows.push(json!({ "id": format!("maintain:{target}:{}:{key}", row.instance), "anchor": anchor, "label": offer.line,
                "layout": "setting", "providerIndent": true, "labelColumn": true, "actions": [control] }));
        } else {
            rows.push(json!({ "id": format!("maintain:{target}:{}:{key}", row.instance), "label": offer.line, "actions": [control] }));
        }
    }
    // One row per line (an update's steps, P674); the actions go on the last.
    let count = row.outcome.len();
    for (index, outcome) in row.outcome.iter().enumerate() {
        let mut acts = Vec::new();
        if index + 1 == count {
        if let Some(wait) = &outcome.sign_in {
            if wait.url.is_some() {
                acts.push(primary(args(action("provider.signInOpen", maint::OPEN_PAGE, true), context(json!({})))));
            }
            if let Some(code) = &wait.user_code {
                acts.push(with(action("provider.signInCopy", "Copy code", true), json!({ "kind": "copy", "text": code })));
            }
        }
        if !row.offers.is_empty() || outcome.sign_in.is_some() {
            acts.push(args(action("provider.maintenanceClear", "Clear", true), context(json!({}))));
        }
        }
        let suffix = if index == 0 { String::new() } else { format!(".{index}") };
        rows.push(json!({ "id": format!("maintenance:{target}:{}{suffix}", row.instance), "anchor": format!("{base}.maintenance{suffix}"),
            "status": outcome.text, "detail": outcome.detail, "tone": outcome.tone.as_str(), "providerIndent": native,
            "actions": acts }));
    }
    if row.wants_code {
        // The code is a secret: the field starts empty, is a password field, and clears once sent.
        let code = with(field("code", maint::CODE_LABEL, "", maint::CODE_PLACEHOLDER), json!({ "type": "password" }));
        rows.push(json!({ "id": format!("sign-in-code:{target}:{}", row.instance), "layout": "inline", "providerIndent": native,
            "fields": [code],
            "actions": [submit(args(action("provider.signInCode", maint::SEND_CODE, !offline), context(json!({}))), true)] }));
    }
    if !native
        && let Some(c) = app.client.state.maintain_confirm.as_ref().filter(|c| &c.target == target && c.instance == row.instance)
    {
        let confirm = action("provider.maintainConfirm", c.confirm_label(), !offline);
        let confirm = if c.interrupts_work() { with(confirm, json!({ "kind": "danger" })) } else { primary(confirm) };
        // The text on its own row, the buttons on the next: a long list of interrupted turns
        // would otherwise squeeze the text beside them (checked on the emulator).
        rows.push(json!({ "id": format!("maintain-confirm:{target}:{}", row.instance), "label": c.title(),
            "status": c.text(), "tone": "warning" }));
        rows.push(json!({ "id": format!("maintain-confirm-actions:{target}:{}", row.instance),
            "actions": [confirm, action("provider.maintainCancel", "Cancel", true)] }));
    }
}

fn target_id(app: &HirdApp, values: &Value) -> Result<TargetId, String> {
    let target = TargetId::from(string(values, "target"));
    app.client
        .state
        .target(&target)
        .map(|_| target)
        .ok_or_else(|| "The target is unavailable.".into())
}

fn connected_target(app: &HirdApp, values: &Value) -> Result<TargetId, String> {
    let target = target_id(app, values)?;
    if app
        .client
        .state
        .target(&target)
        .is_some_and(|record| record.connected())
    {
        Ok(target)
    } else {
        Err("The target is offline.".into())
    }
}

fn instance_id(app: &HirdApp, target: &TargetId, values: &Value) -> Result<InstanceId, String> {
    let instance = InstanceId::from(string(values, "instance"));
    if app.client.state.target(target).is_some_and(|record| {
        record
            .providers
            .iter()
            .any(|provider| provider.instance == instance)
    }) {
        Ok(instance)
    } else {
        Err("The provider instance is unavailable.".into())
    }
}

fn provider_kind(
    app: &HirdApp,
    target: &TargetId,
    values: &Value,
) -> Result<hird_protocol::ProviderKind, String> {
    model::providers_view(&app.client.state, target)
        .and_then(|view| {
            view.kinds
                .into_iter()
                .find(|kind| kind.as_str() == string(values, "kind"))
        })
        .ok_or_else(|| "Choose an available provider kind.".into())
}

fn provider_command(app: &mut HirdApp, id: &str, values: &Value) -> Result<Action, String> {
    let target = connected_target(app, values)?;
    let instance = instance_id(app, &target, values)?;
    let row = model::providers_view(&app.client.state, &target)
        .and_then(|v| v.rows.into_iter().find(|row| row.instance == instance))
        .ok_or("The provider instance is unavailable.")?;
    match id {
        "provider.enabled" => Ok(Action::InstanceEnabled(target, instance, checked(values)?)),
        "provider.outside" => Ok(Action::OutsideTools(target, instance, checked(values)?)),
        "provider.trust" if row.trust_folders.is_some() => {
            Ok(Action::TrustFolders(target, instance, checked(values)?))
        }
        "provider.resumeAtLimit" if row.resume_at_limit.is_some() => {
            Ok(Action::ResumeAtLimit(target, instance, checked(values)?))
        }
        "provider.remove" if row.editable => Ok(Action::RemoveInstance(target, instance)),
        "provider.save"
            if row.editable
                && app
                    .ui
                    .set
                    .edit
                    .as_ref()
                    .is_some_and(|(t, i, _, _)| t == &target && i == &instance) =>
        {
            app.ui.set.edit = None;
            Ok(Action::UpdateInstance(
                target,
                instance,
                string(values, "name").to_owned(),
                string(values, "socket").to_owned(),
            ))
        }
        _ => Err("This provider action is unavailable.".into()),
    }
}

pub(super) fn keyboard_command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    let android = app.ui.platform == hird_core::input::Platform::Android;
    let fixed = |cmd| android && cmd == keys::Cmd::Commander;
    if let Some(id) = id.strip_prefix("keys.record/") {
        let def = keys::by_id(id)
            .filter(|d| d.scope == Scope::Global && !fixed(d.cmd))
            .ok_or("This shortcut is fixed.")?;
        let key = string(values, "key");
        if key.is_empty() {
            app.ui.bindings.clear(def.cmd);
            app.ui.set.keys.conflict = None;
            return Ok(());
        }
        let pressed = |name| values[name].as_bool().unwrap_or(false);
        let chord = match key {
            "MouseBack" => Chord::mouse(MouseButton::Back),
            "MouseForward" => Chord::mouse(MouseButton::Forward),
            key => Chord::key(
                pressed("ctrl") || pressed("command"),
                pressed("shift"),
                pressed("alt"),
                &canonical_key(key).ok_or("This key is unavailable.")?,
            ),
        };
        if android && keys::default_chords(keys::def_of(keys::Cmd::Commander)).contains(&chord) {
            return Err("Ctrl+Space opens Commander on Android.".into());
        }
        crate::keyboard::record(app, def.cmd, chord);
        return Ok(());
    }
    match id {
        "keys.inTerminal" => {
            let def = keys::by_id(string(values, "command")).ok_or("Unknown command.")?;
            if fixed(def.cmd) { return Err("This shortcut is fixed.".into()); }
            app.ui.bindings.set_in_terminal(def.cmd, checked(values)?);
        }
        "keys.clear" | "keys.reset" => {
            let def = keys::by_id(string(values, "command"))
                .filter(|d| d.scope == Scope::Global && !fixed(d.cmd))
                .ok_or("This shortcut is fixed.")?;
            if id == "keys.clear" {
                app.ui.bindings.clear(def.cmd);
            } else {
                app.ui.bindings.reset(def.cmd);
            }
            app.ui.set.keys.conflict = None;
        }
        "keys.resetAll" => {
            app.ui.bindings.reset_all();
            app.ui.bindings.in_terminal.clear();
            app.ui.set.keys = crate::keyboard::KeysUi::default();
        }
        "keys.cancel" => app.ui.set.keys.conflict = None,
        "keys.replace" => {
            let Some((cmd, chord, _)) = app.ui.set.keys.conflict.clone() else {
                return Ok(());
            };
            if app
                .ui
                .bindings
                .conflict(&chord, cmd)
                .is_some_and(|other| keys::def_of(other).scope != Scope::Global)
            {
                return Err("This shortcut is fixed.".into());
            }
            app.ui.bindings.assign(cmd, chord, true);
            app.ui.set.keys.conflict = None;
        }
        _ => return Err("This keyboard action is unavailable.".into()),
    }
    Ok(())
}

fn ssh_command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    match id {
        "ssh.import" => {
            app.ui.set.ssh = None;
            app.ui.set.revoke = None;
            app.ui.set.ssh_config_hosts = None;
            crate::settings::targets::start_import(app);
        }
        id if id.starts_with("ssh.importHost.") => {
            let host = string(values, "host");
            if !app
                .ui
                .set
                .ssh_config_hosts
                .as_ref()
                .is_some_and(|hosts| hosts.iter().any(|listed| listed == host))
            {
                return Err("This SSH config host is unavailable.".into());
            }
            let mut panel = SshPanel::new(app.now(), None);
            panel.name = host.to_owned();
            panel.host = host.to_owned();
            app.ui.set.ssh = Some(panel);
            app.ui.set.revoke = None;
            app.ui.set.ssh_config_hosts = None;
        }
        "ssh.setupExisting" => {
            let target = target_id(app, values)?;
            let record = app
                .client
                .state
                .target(&target)
                .ok_or("The target is unavailable.")?;
            let TargetTransport::Ssh(transport) = &record.entry.transport else {
                return Err("Choose an SSH target.".into());
            };
            app.ui.set.ssh = Some(SshPanel::new(
                app.now(),
                Some((target, transport, record.entry.name.as_str())),
            ));
            app.ui.set.revoke = None;
        }
        "ssh.setup" => {
            let host = string(values, "host").trim();
            let port = string(values, "port").trim();
            if !form_ready(host, port) {
                return Err("Fill in the host and a valid port.".into());
            }
            let now = app.now();
            let s = app
                .ui
                .set
                .ssh
                .as_mut()
                .filter(|s| matches!(s.setup.phase, Phase::Form | Phase::Unreached(_)))
                .ok_or("The setup form has closed.")?;
            s.name = string(values, "name").trim().to_owned();
            s.host = host.to_owned();
            s.port = port.to_owned();
            s.user = string(values, "user").trim().to_owned();
            let conn = SshConn {
                name: if s.name.is_empty() {
                    s.host.clone()
                } else {
                    s.name.clone()
                },
                host: s.host.clone(),
                port: s.port.parse().map_err(|_| "Fill in a valid port.")?,
                user: s.user.clone(),
            };
            s.setup = SshSetup::new(conn, now).in_zone(now, app.zone);
            s.setup.start(app.ssh.as_mut());
        }
        "ssh.confirmHost" => {
            let s = app
                .ui
                .set
                .ssh
                .as_mut()
                .filter(|s| matches!(s.setup.phase, Phase::ConfirmHost(_)))
                .ok_or("The fingerprint confirmation has closed.")?;
            s.setup.confirm_host(app.ssh.as_mut());
        }
        "ssh.method" | "ssh.signIn" => {
            let s = app
                .ui
                .set
                .ssh
                .as_mut()
                .filter(|s| matches!(s.setup.phase, Phase::SignIn { .. }))
                .ok_or("The sign-in form has closed.")?;
            s.method = match string(values, "method") {
                "password" => SignInMethod::Password,
                "key" => SignInMethod::KeyFile,
                _ => return Err("Choose how to sign in.".into()),
            };
            if id == "ssh.signIn" {
                let credential = match s.method {
                    SignInMethod::Password => {
                        Credential::Password(secret(string(values, "password")))
                    }
                    SignInMethod::KeyFile => {
                        let path = string(values, "keyPath").trim();
                        s.key_path = path.to_owned();
                        let passphrase = string(values, "passphrase");
                        Credential::KeyFile {
                            path: path.to_owned(),
                            passphrase: (!passphrase.is_empty()).then(|| secret(passphrase)),
                        }
                    }
                };
                s.setup.sign_in(app.ssh.as_mut(), credential);
            }
        }
        "ssh.tryAgain" => {
            let s = app
                .ui
                .set
                .ssh
                .as_mut()
                .filter(|s| matches!(s.setup.phase, Phase::Failed { .. }))
                .ok_or("Setup has already moved on.")?;
            s.setup.try_again();
        }
        "ssh.close" => {
            crate::settings::targets::cancel_import(app);
            if app
                .ui
                .set
                .ssh
                .as_ref()
                .is_some_and(|s| !matches!(s.setup.phase, Phase::Working))
            {
                app.ui.set.ssh = None;
            }
        }
        "ssh.revoke" => {
            let target = target_id(app, values)?;
            if app.ui.platform != hird_core::input::Platform::Android {
                return targets::begin_confirmation(app, &target, model::targets_page::ActionId::Revoke);
            }
            app.client.state.target(&target).ok_or("The target is unavailable.")?;
            let conn = app.client.state.revoke_conn(&target).ok_or("Choose an SSH target.")?;
            let key = app
                .client
                .state
                .ssh_records
                .get(&target)
                .and_then(SetupRecord::installed)
                .ok_or("HIRD installed no key on this server.")?
                .clone();
            start_revoke(app, target, conn, key);
        }
        "ssh.revokeReady" => {
            if app.ui.platform != hird_core::input::Platform::Android {
                return targets::confirm_ready_revoke(app);
            }
            let s = app
                .ui
                .set
                .ssh
                .as_ref()
                .ok_or("The setup panel has closed.")?;
            let Phase::Ready(record) = &s.setup.phase else {
                return Err("This setup is still in progress.".into());
            };
            let key = record
                .installed()
                .ok_or("HIRD installed no key on this server.")?
                .clone();
            let conn = s.setup.conn.clone();
            let target = s
                .existing
                .clone()
                .unwrap_or_else(|| TargetId::new(conn.name.clone()));
            start_revoke(app, target, conn, key);
        }
        "ssh.revokeClose" => {
            if app
                .ui
                .set
                .revoke
                .as_ref()
                .is_some_and(|r| r.revoke.phase != RevokePhase::Working)
            {
                app.ui.set.revoke = None;
            }
        }
        "ssh.revokeRetry" | "ssh.revokeRemoved" => {
            let panel = app
                .ui
                .set
                .revoke
                .as_mut()
                .filter(|r| matches!(r.revoke.phase, RevokePhase::CouldNotRevoke { .. }))
                .ok_or("This revoke attempt has closed.")?;
            if id == "ssh.revokeRetry" {
                panel.revoke.retry(app.ssh.as_mut());
            } else {
                let record = panel.revoke.removed_by_hand();
                let target = panel.target.clone();
                app.apply(vec![Action::SetRecord(target, record)]);
            }
        }
        "ssh.copy" => {
            return Err("Clipboard is unavailable. Select the key line to copy it.".into());
        }
        _ => return Err("This SSH action is unavailable.".into()),
    }
    Ok(())
}

fn secret(value: &str) -> Secret {
    let mut out = Secret::new();
    for c in value.chars() {
        out.push(c);
    }
    out
}

fn start_revoke(
    app: &mut HirdApp,
    target: TargetId,
    conn: SshConn,
    key: hird_core::ssh_setup::InstalledKey,
) {
    let now = app.now();
    let revoke = Revoke::start(conn, key, now, app.ssh.as_mut()).in_zone(now, app.zone);
    app.ui.set.revoke = Some(RevokePanel { target, revoke });
    app.ui.set.ssh = None;
    app.ui.set.remove_confirm = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_schedule_projects_native_time_fields_and_the_hub_system_choice() {
        let mut hub = hird_core::state::HubState {
            attached: true,
            effective_time_zone: Some("America/Sao_Paulo".into()),
            agent_call_quiet_periods: vec![calls::DEFAULT_PERIOD],
            ..Default::default()
        };
        let rows = call_schedule_rows(&hub);
        let field = &rows[0]["fields"][0];
        assert_eq!(field["action"], "advanced.timeZone");
        assert_eq!(field["value"], "");
        assert_eq!(field["options"][0]["id"], "");
        assert_eq!(field["options"][0]["label"], "Use hub system time zone (Sao Paulo · America)");
        assert_eq!(field["enabled"], true);
        assert_eq!(rows[2]["fields"][0]["type"], "time");
        assert_eq!(rows[2]["fields"][0]["value"], "22:00");
        assert_eq!(rows[2]["fields"][1]["value"], "07:00");
        assert_eq!(rows[2]["actions"][0]["id"], "advanced.quietSave");
        assert_eq!(rows[2]["actions"][1]["id"], "advanced.quietRemove");
        assert_eq!(rows[3]["actions"][0]["id"], "advanced.quietAdd");
        hub.reconnecting = true;
        let rows = call_schedule_rows(&hub);
        assert_eq!(rows[0]["fields"][0]["enabled"], false);
        assert_eq!(rows[2]["actions"][1]["enabled"], false);
    }

    #[test]
    fn target_defaults_panel_confirms_full_access_once_and_saves_it_on_the_hub() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        app.ui.settings = true;
        app.ui.settings_page = Page::Targets;
        for _ in 0..6 { app.pump_demo(); }
        let run = |app: &mut HirdApp, id: &str, values: Value| command(app, &mut None, "settings.action", &json!({ "id": id, "values": values }));
        let target = app.client.state.targets.iter().find(|t| t.entry.default_tier.is_some()).unwrap().entry.id.clone();
        let rows = |app: &HirdApp| super::targets(app)["sections"].as_array().unwrap().iter()
            .flat_map(|s| s["rows"].as_array().cloned().unwrap_or_default()).collect::<Vec<_>>();
        let row = rows(&app).into_iter().find(|r| r["actions"].as_array().is_some_and(|a| a.iter().any(|a| a["id"] == "target.defaults" && a["values"]["target"] == json!(target)))).expect("a Defaults… action on the row");
        assert!(!row["detail"].as_str().unwrap_or_default().contains("Starts in"));

        run(&mut app, "target.defaults", json!({ "target": target })).unwrap();
        let panel = |app: &HirdApp| super::targets(app)["sections"].as_array().unwrap().iter().find(|s| s["id"] == "targetDefaults").cloned().expect("the panel");
        let field = &panel(&app)["rows"][0]["fields"][0];
        assert_eq!((field["type"].as_str(), field["value"].as_str()), (Some("radio"), Some("harnessDefault")));
        let options: Vec<_> = field["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap().to_owned()).collect();
        assert_eq!(options, ["Harness default", "Read only", "Ask", "Auto", "Full access"]);
        assert!(panel(&app)["rows"][0]["actions"][0]["confirm"].is_null(), "no confirmation for the harness default");

        run(&mut app, "targetDefaults.set", json!({ "tier": "fullAccess" })).unwrap();
        let save = panel(&app)["rows"][0]["actions"][0].clone();
        assert_eq!(save["confirm"]["ok"], "Use Full access", "Android asks once before sending it");
        // A submit whose choice differs from the confirmed one is refused, not saved unconfirmed.
        assert!(run(&mut app, "targetDefaults.save", json!({ "tier": "auto" })).is_err());
        run(&mut app, "targetDefaults.save", json!({ "tier": "fullAccess" })).unwrap();
        assert!(app.ui.set.target_defaults.is_none());
        let sent: Vec<_> = app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, m, _)| m == "hub/targets/update").collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].2["defaultTier"], "fullAccess");
        for _ in 0..6 { app.pump_demo(); }
        let row = rows(&app).into_iter().find(|r| r["actions"].as_array().is_some_and(|a| a.iter().any(|a| a["values"]["target"] == json!(target)))).unwrap();
        assert!(row["detail"].as_str().unwrap().starts_with("Starts in Full access"));
    }

    #[test]
    fn chat_alignment_appearance_switches_the_desktop_preference() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let field = |app: &HirdApp| appearance_surface::view(app)["sections"][0]["rows"][0]["fields"][0].clone();
        assert_eq!(field(&app)["value"], "centered");
        command(&mut app, &mut None, "settings.action",
            &json!({ "id": "appearance.chatAlignment", "values": { "alignment": "left" } })).unwrap();
        assert_eq!(field(&app)["value"], "left");
        assert_eq!(app.ui.prefs().value(hird_core::prefs::keys::CHAT_ALIGNMENT), "left");
    }

    #[test]
    fn floating_worker_limit_is_a_shared_appearance_preference() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let desktop = appearance_surface::view(&app);
        assert_eq!(desktop["sections"][0]["rows"][1]["fields"][0]["value"], "3");
        command(&mut app, &mut None, "settings.action",
            &json!({"id":"appearance.pillLimit","values":{"limit":"6"}})).unwrap();
        assert_eq!(app.ui.prefs().value(hird_core::prefs::keys::PILL_LIMIT), 6);
        app.ui.platform = hird_core::input::Platform::Android;
        let mobile = appearance(&app);
        let field = &mobile["sections"][0]["rows"][0]["fields"][0];
        assert_eq!(field["value"], "6");
        assert_eq!(field["options"].as_array().unwrap().len(), 7);
        assert!(command(&mut app, &mut None, "settings.action",
            &json!({"id":"appearance.pillLimit","values":{"limit":"8"}})).is_err());
        assert_eq!(app.ui.pill_limit, 6);
    }

    #[test]
    fn android_custom_themes_offer_export_with_the_exact_name() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        app.ui.settings_page = Page::Appearance;
        let theme = hird_core::themes::Theme::parse(br#"{"name":"Harbor","colors":{}}"#).unwrap();
        std::sync::Arc::make_mut(&mut app.ui.themes).import(theme, false).unwrap();
        let page = appearance(&app);
        let section = page["sections"].as_array().unwrap().iter()
            .find(|section| section["id"] == "custom-themes").expect("custom theme section");
        let cards = &section["cards"];
        assert_eq!(cards[0]["exportAction"]["id"], "appearance.exportTheme");
        assert_eq!(cards[0]["exportAction"]["values"]["name"], "Harbor");
        assert_eq!(cards[0]["exportAction"]["enabled"], true);
        assert!(command(&mut app, &mut None, "settings.action",
            &json!({"id":"appearance.exportTheme","values":{"name":"missing"}})).is_err());
    }


    /// Tailnet phase 2 on Android: **Use Tailscale…** on a connected SSH row with its inline
    /// confirmation, the Tailscale section's **Add machine…**, and the machine list.
    #[test]
    fn android_offers_use_tailscale_and_add_machine_with_inline_confirmations() {
        use hird_protocol::attach::{HubTailnetMachine, HubTailnetMachines, HubTailnetMachinesResult};
        use hird_core::tailnet_targets::{AddPhase, TailnetOpKind};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let mut entries: Vec<_> = app.client.state.targets.iter().map(|t| t.entry.clone()).collect();
        entries.push(serde_json::from_value(json!({
            "id": "box", "name": "box", "transport": { "kind": "ssh", "host": "box.example.com" }, "enabled": true,
            "state": { "status": "connected", "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": true } }
        })).unwrap());
        app.client.state.set_targets(entries);
        let section = |app: &HirdApp, id: &str| targets(app)["sections"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned();
        let ids = |row: &Value| row["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let ssh_row = |app: &HirdApp| section(app, "ssh").unwrap()["rows"].as_array().unwrap().iter().find(|r| r["id"] == "ssh:box").cloned().unwrap();
        assert!(!ids(&ssh_row(&app)).contains(&"tailnet.useTailscale".to_owned()), "an older hub");
        assert!(section(&app, "tailnet").is_none());

        app.client.state.hub.tailnet_targets = true;
        let machines = HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: HubTailnetMachines {
                machines: vec![HubTailnetMachine { name: "spare".into(), host: "spare.tail0.ts.net".into(), os: "linux".into(), tailscale_ssh: false, node: "nSpare".into() }],
                unavailable: None,
            },
        };
        app.client.state.tailnet.machines = Some(Ok(machines.clone()));
        assert!(ids(&ssh_row(&app)).contains(&"tailnet.useTailscale".to_owned()));
        let tailnet = section(&app, "tailnet").expect("shown with no rows");
        let add = tailnet["rows"].as_array().unwrap().iter().find(|r| r["id"] == "addMachine").unwrap();
        assert_eq!((add["actions"][0]["id"].as_str(), add["actions"][0]["enabled"].as_bool()), (Some("tailnet.add"), Some(true)));

        let target = json!({ "target": "box" });
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.useTailscale", "values": target })).unwrap();
        let rows = section(&app, "ssh").unwrap()["rows"].as_array().unwrap().clone();
        let confirm = rows.iter().find(|r| r["id"] == "confirm:box").expect("inline confirmation");
        assert!(confirm["label"].as_str().unwrap().contains("serve this hub over Tailscale on box"));
        assert_eq!(ids(confirm), ["tailnet.switch", "tailnet.confirmCancel"]);
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.switch", "values": target })).unwrap();
        assert_eq!(app.client.state.tailnet.op.as_ref().map(|op| op.kind), Some(TailnetOpKind::Switch));
        assert!(command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.switch", "values": target })).is_err(), "the confirmation closed");
        app.client.state.tailnet.op = None;

        // Remove asks first, with what it forgets and keeps.
        command(&mut app, &mut None, "settings.action", &json!({ "id": "target.remove", "values": target })).unwrap();
        assert!(app.client.state.target(&TargetId::new("box")).is_some(), "not removed before the confirmation");
        let rows = section(&app, "ssh").unwrap()["rows"].as_array().unwrap().clone();
        let confirm = rows.iter().find(|r| r["id"] == "confirm:box").unwrap();
        assert!(confirm["label"].as_str().unwrap().contains(model::targets_page::REMOVE_KEEPS));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "target.removeCancel" })).unwrap();

        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.add" })).unwrap();
        app.client.state.tailnet.machines = Some(Ok(machines));
        let flow = section(&app, "tailnetFlow").expect("the Add machine panel");
        let choice = &flow["rows"].as_array().unwrap().iter().find(|r| r["id"] == "machines").unwrap()["actions"][0];
        assert_eq!((choice["id"].as_str(), choice["values"]["node"].as_str()), (Some("tailnet.choose.0"), Some("nSpare")));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.choose.0", "values": choice["values"] })).unwrap();
        assert_eq!(app.client.state.tailnet.add.as_ref().unwrap().phase, AddPhase::Form);
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.reach", "values": { "name": "spare", "user": "dev" } })).unwrap();
        let add = app.client.state.tailnet.add.as_ref().unwrap();
        assert_eq!((add.phase.clone(), add.user.as_deref()), (AddPhase::Reaching, Some("dev")));
    }

    /// Move to Tailscale on the phone (owner, 2026-12-18): it only follows a run. No Move to
    /// Tailscale, card or Use Tailscale; one line under SSH; a read-only run card and page.
    #[test]
    fn android_only_follows_a_move_to_tailscale_run() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let mut entries: Vec<_> = app.client.state.targets.iter().map(|t| t.entry.clone()).collect();
        entries.push(serde_json::from_value(json!({
            "id": "box", "name": "box", "transport": { "kind": "ssh", "host": "box.example.com" }, "enabled": true,
            "state": { "status": "connected", "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": true } }
        })).unwrap());
        app.client.state.set_targets(entries);
        app.client.state.hub.tailnet_targets = true;
        app.client.state.hub.tailnet_migrate = true;
        app.client.state.tailnet.machines = Some(Ok(hird_protocol::attach::HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: hird_protocol::attach::HubTailnetMachines { machines: Vec::new(), unavailable: None },
        }));
        let all = |app: &HirdApp| serde_json::to_string(&targets(app)).unwrap();
        let section = |app: &HirdApp, id: &str| targets(app)["sections"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned();
        let page = all(&app);
        assert!(!page.contains("tailnet.useTailscale") && !page.contains("tailnet.move") && !page.contains("Not now"), "no entry point on the phone");
        let ssh = section(&app, "ssh").unwrap();
        assert!(ssh["rows"].as_array().unwrap().iter().any(|r| r["detail"] == hird_core::tailnet_wizard::PHONE_LINE));
        assert!(section(&app, "tailnetRun").is_none(), "no card without a run");
        assert!(command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.move" })).is_err());
        assert!(command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.useTailscale", "values": { "target": "box" } })).is_err());
        assert!(app.client.state.tailnet.wizard.is_none());

        app.client.state.tailnet.run = Some(serde_json::from_value(json!({ "opId": "op-1", "state": "running", "removeKey": true, "waitIdle": false, "startedAtMs": 1,
            "targets": [
                { "id": "gpc", "name": "gaming-pc", "machine": "gaming-pc", "state": "moved", "key": { "kind": "revoked" } },
                { "id": "box", "name": "box", "machine": "box", "state": "moving", "text": "Checking it answers over Tailscale…" }
            ] })).unwrap());
        let card = section(&app, "tailnetRun").expect("the run card");
        assert_eq!(card["rows"][0]["label"], "Moving to Tailscale · 1 of 2");
        assert_eq!(card["rows"][0]["detail"], "box: Checking it answers over Tailscale…");
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.runOpen" })).unwrap();
        let page = targets(&app);
        let sections = page["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 1);
        let rows = sections[0]["rows"].as_array().unwrap();
        let moved = rows.iter().find(|r| r["id"] == "run:gpc").unwrap();
        assert_eq!(moved["status"], "Moved · Ready over Tailscale · HIRD's key removed");
        let actions: Vec<_> = rows.iter().flat_map(|r| r["actions"].as_array().cloned().unwrap_or_default()).map(|a| a["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(actions, ["tailnet.runBack"], "read-only: Back only");
        assert!(rows.iter().any(|r| r["detail"] == hird_core::tailnet_wizard::PHONE_FOLLOW));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "tailnet.runBack" })).unwrap();
        assert!(section(&app, "ssh").is_some());
    }

    #[test]
    fn the_pcs_windows_target_is_listed_with_its_hirdd_and_update_now() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let mut entries: Vec<_> = app.client.state.targets.iter().map(|t| t.entry.clone()).collect();
        entries.push(serde_json::from_value(json!({
            "id": "tw", "name": "This PC (Windows)", "transport": { "kind": "windowsInterop", "exe": "/mnt/c/HIRD/hird.exe" },
            "enabled": true,
            "state": { "status": "connected", "daemon": { "build": "0.1.0+1062", "older": true, "canUpdate": true, "schemaHashMatches": true } }
        })).unwrap());
        app.client.state.set_targets(entries);
        let page = targets(&app);
        let windows = page["sections"].as_array().unwrap().iter().find(|s| s["id"] == "windows").expect("a Windows section");
        assert_eq!(windows["title"], "Windows");
        let row = &windows["rows"][0];
        assert_eq!(row["label"], "This PC (Windows)");
        assert_eq!(row["status"], "Ready");
        assert_eq!(row["detail"], "hirdd 0.1.0+1062 · older than this HIRD; it is updated when idle · /mnt/c/HIRD/hird.exe");
        let ids: Vec<&str> = row["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["target.enabled", "target.updateDaemon"]);
        assert_eq!(row["actions"][1]["label"], "Update now");
        // Update now with a turn in progress there asks first (components::update_now_dialog).
        let t = TargetId::new("tw");
        app.client.state.upsert_summary(&t, serde_json::from_value(json!({
            "id": "a", "instance": "fake", "title": "a", "cwd": "/w", "state": "running", "control": "mine", "originKind": "hird",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        })).unwrap());
        command(&mut app, &mut None, "settings.action", &json!({ "id": "target.updateDaemon", "values": { "target": "tw" } })).unwrap();
        assert_eq!(app.ui.update_now.as_ref().map(|d| d.target.clone()), Some(t));
    }

    #[test]
    fn on_android_the_notification_page_says_the_settings_are_the_hubs() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.settings = true;
        app.ui.settings_page = Page::Notifications;
        let desktop = view(&app, None);
        assert_eq!(desktop["sections"][0]["rows"][0]["actions"][0]["label"], "Show desktop request notifications");
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.platform", &json!({ "platform": "android" })).unwrap();
        let phone = view(&app, None);
        let rows = phone["sections"][0]["rows"].as_array().unwrap();
        assert!(rows[0]["detail"].as_str().unwrap().contains("Android's settings"));
        assert_eq!(rows[1]["actions"][0]["label"], "Show request notifications (on the desktop and this phone)");
        assert_eq!(rows[1]["actions"][0]["id"], "notifications.enabled", "the same hub setting");
    }

    #[test]
    fn on_android_the_window_page_offers_running_in_the_background_and_no_renderer_choice() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let desktop = window(&app);
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.platform", &json!({ "platform": "android" })).unwrap();
        let android = window(&app);
        assert_ne!(desktop, android);
        let tray = &android["sections"][0]["rows"][0];
        assert_eq!(tray["actions"][0]["label"], "Keep running in the background");
        assert_eq!(tray["actions"][0]["enabled"], true);
        assert!(tray["detail"].as_str().unwrap().contains("Open and Quit"));
        let display = android["sections"][1]["rows"].as_array().unwrap();
        assert_eq!(display.len(), 1);
        assert!(display[0].get("fields").is_none(), "nothing to choose");
        // The same preference as the desktop's tray toggle.
        command(&mut app, &mut None, "settings.action", &json!({ "id": "window.tray", "values": { "checked": false } })).unwrap();
        assert!(!app.ui.tray_on_close);
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.platform", &json!({ "platform": "desktop" })).unwrap();
        assert_eq!(window(&app)["sections"][0], {
            let mut back = crate::app::tests::demo_app(&ctx);
            back.ui.tray_on_close = false;
            window(&back)["sections"][0].clone()
        });
    }

    #[test]
    fn the_tailscale_toggle_is_on_the_android_page_not_the_window_page() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        assert_eq!(Page::ALL[Page::ALL.iter().position(|p| *p == Page::Window).unwrap() + 1], Page::Android);
        let toggles = |v: &Value| v.to_string().contains("tailscale");
        assert!(!toggles(&window(&app)), "Window no longer holds it");
        app.client.state.hub.tailscale_attach = Some(true);
        app.ui.settings = true;
        app.ui.settings_page = Page::Android;
        let desktop = view(&app, None);
        assert_eq!(desktop["page"], "android");
        let row = &desktop["sections"][0]["rows"][0];
        assert_eq!(row["actions"][0]["id"], "android.tailscale");
        assert_eq!(row["actions"][0]["label"], "Allow the Android client over Tailscale");
        assert_eq!(row["actions"][0]["enabled"], true);
        assert!(!row["detail"].as_str().unwrap().contains("belongs to the hub"));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "android.tailscale", "values": { "checked": false } })).unwrap();
        assert_eq!(app.client.state.hub.tailscale_attach, Some(false));
        // On the phone it is the same hub setting, and the page says whose it is.
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.platform", &json!({ "platform": "android" })).unwrap();
        assert!(!toggles(&window(&app)));
        let phone = view(&app, None);
        let row = &phone["sections"][0]["rows"][0];
        assert_eq!(row["actions"][0]["id"], "android.tailscale");
        assert!(row["detail"].as_str().unwrap().contains("This setting belongs to the hub on"));
    }

    #[test]
    fn touch_input_changes_only_the_texts_that_name_a_mechanic() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let pointer = keyboard(&app);
        assert!(pointer["detail"].as_str().unwrap().contains("Click a key"));
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.inputMode", &json!({ "mode": "touch" })).unwrap();
        let touch = keyboard(&app);
        assert!(touch["detail"].as_str().unwrap().contains("Ctrl+Space opens Commander with a hardware keyboard"));
        assert_eq!(pointer["sections"], touch["sections"]);
        super::super::dispatch(&mut app, &ctx, &mut None, "shell.inputMode", &json!({ "mode": "pointer" })).unwrap();
        assert_eq!(keyboard(&app), pointer);
    }

    #[test]
    fn android_settings_keeps_commander_a_read_only_hardware_chord() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        app.ui.platform = hird_core::input::Platform::Android;
        let view = keyboard(&app);
        let commander = view["sections"].as_array().unwrap().iter()
            .flat_map(|section| section["rows"].as_array().unwrap())
            .find(|row| row["id"] == "commander").unwrap();
        assert_eq!(commander["fields"][0]["value"], "Ctrl+Space");
        assert!(commander["fields"][0]["action"].is_null());
        assert!(commander["actions"].as_array().unwrap().is_empty());
        assert!(keyboard_command(&mut app, "keys.clear", &json!({ "command": "commander" })).is_err());
        assert!(keyboard_command(&mut app, "keys.record/model", &json!({ "key": "Space", "ctrl": true })).is_err());
    }

    #[test]
    fn keyboard_switch_updates_the_shortcut_dispatched_by_a_focused_terminal() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let allows = |app: &HirdApp, id: &str| super::super::navigation::shortcuts(app).into_iter()
            .find(|binding| binding["id"] == id).unwrap()["inTerminal"] == true;
        assert!(!allows(&app, "commander"));
        assert!(allows(&app, "toggle-terminal-panel"));
        keyboard_command(&mut app, "keys.inTerminal", &json!({"command":"commander", "checked":true})).unwrap();
        assert!(allows(&app, "commander"));
    }

    #[test]
    fn model_guidance_editor_sends_the_specific_model_and_preserves_the_text() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let local = TargetId::new("local");
        let target = app.client.state.targets.iter_mut().find(|target| target.entry.id == local).unwrap();
        let provider = target.providers.iter_mut().find(|provider| !provider.models.is_empty()).unwrap();
        provider.capabilities.push(hird_protocol::Capability::ModelBestUse);
        let model = &mut provider.models[0];
        model.resolved_model = Some(hird_protocol::ModelId::new("specific-model"));
        model.best_use = Some(hird_protocol::ModelBestUse { summary: "Small tests".into(), custom: true });
        let identity = json!({ "target": local, "instance": provider.instance, "model": model.id, "expectedModel": "specific-model" });
        let mut selected = Some(local.clone());
        command(&mut app, &mut selected, "settings.action", &json!({
            "id": "provider.bestUsePanel", "values": identity,
        })).unwrap();
        let view = providers(&app, Some(&local));
        let rows = view["sections"].as_array().unwrap().iter().find(|section| section["id"] == "instances").unwrap()["rows"].as_array().unwrap();
        let row = rows.iter().find(|row| row["detail"] == "Small tests · User-edited").unwrap();
        let edit = row["actions"].as_array().unwrap().iter()
            .find(|action| action["id"] == "provider.bestUseEdit").unwrap();
        command(&mut app, &mut selected, "settings.action", edit).unwrap();
        assert_eq!(app.ui.set.model_guidance_edit.as_ref().unwrap().text, "Small tests");
        let mut values = identity;
        values["bestUse"] = json!("Review focused changes");
        command(&mut app, &mut selected, "settings.action", &json!({ "id": "provider.bestUseSave", "values": values })).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)| {
            target.as_ref() == Some(&local) && method == hird_protocol::methods::names::PROVIDER_MODEL_BEST_USE_SET
                && params["expectedModel"] == "specific-model" && params["summary"] == "Review focused changes"
                && params["opId"].is_string()
        }));
    }

    #[cfg(feature = "hub")]
    #[test]
    fn a_fresh_install_shows_where_the_hub_runs_and_this_pc_can_be_removed() {
        use crate::app::hub_views::tests::{local, window};
        let dir = tempfile::tempdir().unwrap();
        let mut app = window(local(dir.path()));
        let page = view(&app, None);
        assert_eq!((page["mode"].as_str(), page["title"].as_str()), (Some("firstRun"), Some("Where should HIRD coordinate your agents?")));
        assert!(page["detail"].as_str().unwrap().contains("The hub is the one place"));
        let (here, elsewhere) = (&page["sections"][0], &page["sections"][1]);
        assert_eq!((here["title"].as_str(), elsewhere["title"].as_str()), (Some("On this computer"), Some("On another computer")));
        assert_eq!(here["actions"][0]["id"], "first.here");
        let form = &elsewhere["rows"][0];
        assert_eq!((form["layout"].as_str(), form["actions"][0]["id"].as_str()), (Some("form"), Some("first.connect")));
        assert!(form["detail"].as_str().unwrap().contains("Tailscale"));
        // A malformed address is refused on the page, and nothing is attached.
        command(&mut app, &mut None, "settings.action", &json!({ "id": "first.connect", "values": { "address": "a b", "label": "" } })).unwrap();
        assert!(view(&app, None)["sections"][1]["rows"][0]["status"].as_str().unwrap().contains("Tailscale name"));
        assert!(app.hub.is_none());
        // Settings stays reachable over the page; closing it shows the page again.
        app.ui.settings = true;
        assert_eq!(view(&app, None)["mode"], "settings");
        app.ui.settings = false;

        // This PC chosen, then Remove: a panel with what happens, not a plain confirm.
        let fake = std::sync::Arc::new(crate::app::hub_views::tests::FakeLocalHub::default());
        app.desk_hubs.as_mut().unwrap().local_ops = Some(fake.clone());
        command(&mut app, &mut None, "settings.action", &json!({ "id": "first.here", "values": {} })).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.local_hub_busy().is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.local_hub_upkeep();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(*fake.activated.lock().unwrap(), 1);
        app.ui.settings = true;
        app.ui.settings_page = Page::Hubs;
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.removeLocal", "values": {} })).unwrap();
        let page = view(&app, None);
        let panel = page["sections"].as_array().unwrap().iter().find(|s| s["id"] == "removeLocal").unwrap();
        assert_eq!((panel["kind"].as_str(), panel["title"].as_str()), (Some("panel"), Some("Remove This PC?")));
        assert!(panel["rows"][0]["detail"].as_str().unwrap().contains("stops coordinating"));
        let buttons = panel["rows"].as_array().unwrap().last().unwrap();
        assert_eq!((buttons["actions"][0]["id"].as_str(), buttons["actions"][0]["enabled"].as_bool()), (Some("hubs.removeLocalConfirm"), Some(true)));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.removeLocalCancel", "values": {} })).unwrap();
        assert!(view(&app, None)["sections"].as_array().unwrap().iter().all(|s| s["id"] != "removeLocal"));
        assert_eq!(*fake.retired.lock().unwrap(), 0);
    }

    #[cfg(feature = "hub")]
    #[test]
    fn failed_saved_hub_recovery_uses_live_routes_and_not_cached_commands() {
        use crate::app::hubs::{SavedHub, SavedHubs};
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::hub_views::tests::window(crate::app::hub_views::tests::local(dir.path()));
        let entry = |address: &str, label: &str| SavedHub {
            address: Some(address.into()), label: Some(label.into()), ..Default::default()
        };
        app.desk_hubs.as_mut().unwrap().saved =
            SavedHubs::in_memory(vec![entry("127.0.0.1:1", "Old route"), entry("127.0.0.1:2", "WSL hub")], 0);
        app.attach_selected_hub();
        app.client.state.hub.outcome = HelloOutcome::Rejected("The saved route is unavailable.".into());
        let page = view(&app, None);
        assert_eq!(page["mode"], "hubRecovery");
        let actions = page["actions"].as_array().unwrap();
        let switch = actions.iter().find(|a| a["id"] == "hubs.recoverSelect").unwrap();
        assert_eq!(switch["label"], "Switch to WSL hub");
        assert!(hub_recovery_command_allowed(&app, switch));
        assert!(!hub_recovery_command_allowed(&app, &json!({"id": "advanced.clearCache"})));
        assert!(!hub_recovery_command_allowed(&app, &json!({"id": "target.updateDaemon"})));
        assert!(command(&mut app, &mut None, "settings.action",
            &json!({"id":"hubs.recoverSelect", "values":{"key":"old frame with invalid route"}})).is_err());
        command(&mut app, &mut None, "settings.action", switch).unwrap();
        assert_eq!(app.hub_address(), Some("127.0.0.1:2"));
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.hubs.len(), 2);
    }

    #[cfg(feature = "hub")]
    #[test]
    fn the_hubs_page_the_badge_and_transfer_rows_follow_the_controller() {
        use crate::app::hubs::{SavedHub, SavedHubs};
        use hird_core::state::{HubTransfer, HubTransferPhase};
        use hird_protocol::attach::HubTransferCandidate;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        assert!(crate::view_controller::hubs_view(&app).is_null(), "no saved hubs: nothing for the shell");
        let remote = SavedHub { address: Some("lab:47380".into()), label: Some("Lab".into()), ..Default::default() };
        app.desk_hubs = Some(crate::app::DeskHubs::for_test(SavedHubs::in_memory(vec![SavedHub::default(), remote], 0)));
        let shell = crate::view_controller::hubs_view(&app);
        assert_eq!(shell["badge"], "T");
        assert_eq!(shell["list"][1]["name"], "Lab");
        assert_eq!(shell["list"][1]["status"], "Not attached");
        app.ui.settings = true;
        app.ui.settings_page = Page::Hubs;
        let page = view(&app, None);
        assert_eq!(page["page"], "hubs");
        let rows = &page["sections"][0]["rows"];
        assert_eq!(rows[0]["label"], "This PC");
        assert_eq!(rows[0]["selected"], true);
        let remove = rows[0]["actions"].as_array().unwrap().iter().find(|a| a["id"] == "hubs.removeLocal").unwrap();
        assert_eq!(remove["enabled"], true, "This PC can be removed: its hub is retired (P435)");
        assert!(remove.get("confirm").is_none(), "its confirmation is a panel of its own");
        let select = &rows[1]["actions"][0];
        assert_eq!((select["id"].as_str(), select["values"]["index"].as_u64()), (Some("hubs.select"), Some(1)));
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.openAdd" })).unwrap();
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.add", "values": { "address": "", "label": "" } })).unwrap();
        let add_page = view(&app, None);
        let add = add_page["sections"].as_array().unwrap().iter().find(|section| section["id"] == "addHub").unwrap();
        assert!(add["rows"][0]["status"].as_str().unwrap().contains("Tailscale name"));

        // Rename…: the inline form starts with the label, and leaving it empty returns to the hub's own name.
        let rename = rows[1]["actions"].as_array().unwrap().iter().find(|a| a["id"] == "hubs.rename").unwrap();
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.rename", "values": rename["values"] })).unwrap();
        let rename_page = view(&app, None);
        let form = rename_page["sections"].as_array().unwrap().iter().find(|section| section["id"] == "renameHub").unwrap();
        assert_eq!(form["rows"][0]["fields"][0]["value"], "Lab");
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.saveRename", "values": { "label": " Home " } })).unwrap();
        assert!(app.ui.hub_rename.is_none());
        assert_eq!(crate::view_controller::hubs_view(&app)["list"][1]["name"], "Home");
        assert_eq!(crate::view_controller::hubs_view(&app)["badge"], "T");
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.rename", "values": rename["values"] })).unwrap();
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hubs.saveRename", "values": { "label": "" } })).unwrap();
        assert_eq!(crate::view_controller::hubs_view(&app)["list"][1]["name"], "lab");

        // Transfer hub to…: ineligible targets greyed with why; Transfer only once one is picked.
        app.ui.settings_page = Page::Advanced;
        app.client.state.hub.attached = true;
        app.client.state.hub.transfer_candidates = Some(Ok(vec![
            HubTransferCandidate { target_id: TargetId::new("box"), label: "box".into(), eligible: true, reason: None, warning: None },
            HubTransferCandidate { target_id: TargetId::new("wsl"), label: "Ubuntu".into(), eligible: false, reason: Some("A hub inside WSL would share Windows' Tailscale address".into()), warning: None },
        ]));
        let transfer = |app: &HirdApp| {
            let v = view(app, None);
            let hub = v["sections"].as_array().unwrap().iter().find(|s| s["id"] == "transfer").unwrap().clone();
            hub["rows"].as_array().unwrap().clone()
        };
        let rows = transfer(&app);
        let destination = rows.iter().find(|r| r["id"] == "transferTarget").unwrap();
        let options = &destination["fields"][0]["options"];
        assert_eq!((options[1]["enabled"].as_bool(), options[1]["detail"].as_str().unwrap().contains("WSL")), (Some(false), true));
        assert_eq!(rows.iter().find(|r| r["id"] == "transferStart").unwrap()["actions"][0]["enabled"], false);
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.transferTarget", "values": { "transferTarget": "box" } })).unwrap();
        let rows = transfer(&app);
        let start = &rows.iter().find(|r| r["id"] == "transferStart").unwrap()["actions"][0];
        assert_eq!(start["enabled"], true);
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.reviewTransfer", "values": {} })).unwrap();
        assert!(app.client.state.hub.transfer.is_none());
        assert_eq!(crate::view_controller::dialogs::view(&app)["submit"], "Transfer");
        crate::view_controller::dialogs::command(&mut app, "dialog.cancel", &json!({ "id": "hubTransfer" })).unwrap();
        assert!(app.client.state.hub.transfer.is_none());
        assert!(app.ui.transfer_confirm.is_none());
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.reviewTransfer", "values": {} })).unwrap();
        crate::view_controller::dialogs::command(&mut app, "dialog.submit", &json!({ "id": "hubTransfer" })).unwrap();
        assert_eq!(app.client.state.hub.transfer.as_ref().unwrap().phase, HubTransferPhase::Requesting);
        app.client.state.hub.transfer = Some(HubTransfer { op_id: None, target_id: TargetId::new("box"), phase: HubTransferPhase::Copying, done: Some(1), total: Some(4), message: None });
        let rows = transfer(&app);
        let progress = rows.iter().find(|r| r["id"] == "transferProgress").unwrap();
        assert_eq!(progress["fields"][0]["value"], 25.0);
        assert!(progress["label"].as_str().unwrap().contains("box"));
        assert_eq!(rows.iter().find(|r| r["id"] == "transferStart").unwrap()["actions"][0]["enabled"], false, "not while one runs");
    }

    /// P632: **Other machines on your tailnet** shows only when the hub announced it, and a
    /// machine's action opens **Add an SSH connection** with its name and host filled in.
    #[cfg(feature = "hub")]
    #[test]
    fn a_tailnet_machine_opens_the_ssh_form_filled_in() {
        use hird_protocol::attach::{HubTailnetMachine, HubTailnetMachines};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.settings = true;
        app.ui.settings_page = Page::Advanced;
        app.client.state.hub.attached = true;
        app.client.state.hub.transfer_candidates = Some(Ok(Vec::new()));
        app.client.state.hub.transfer_tailnet = Some(HubTailnetMachines {
            machines: vec![HubTailnetMachine { name: "spare".into(), host: "spare.tail0.ts.net".into(), os: "linux".into(), tailscale_ssh: true, node: String::new() }],
            unavailable: None,
        });
        let rows = |app: &HirdApp| {
            let v = view(app, None);
            let section = v["sections"].as_array().unwrap().iter().find(|s| s["id"] == "transfer").unwrap().clone();
            section["rows"].as_array().unwrap().clone()
        };
        assert!(rows(&app).iter().all(|r| r["id"] != "tailnetMachines"), "an older hub did not announce the group");
        app.client.state.hub.tailnet_machines = true;
        let listed = rows(&app);
        assert!(listed.iter().any(|r| r["id"] == "tailnetMachines"));
        let machine = listed.iter().find(|r| r["id"] == "tailnetMachine.0").unwrap();
        assert_eq!(machine["label"], "spare");
        assert_eq!(machine["detail"], "Linux · spare.tail0.ts.net · Tailscale SSH");
        let open = &machine["actions"][0];
        assert_eq!(open["id"], "hub.tailnetAdd");

        assert!(command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.tailnetAdd", "values": { "host": "elsewhere" } })).is_err(),
            "only a listed machine fills the form");
        assert!(app.ui.set.ssh.is_none());
        // A Revoke that is running keeps its panel: the machine waits until it is done.
        {
            use hird_core::ssh_setup::{Revoke, RevokePhase, SshConn};
            let conn = SshConn { name: "box".into(), host: "box.example.com".into(), port: 22, user: "dev".into() };
            let revoke = Revoke::start(conn, hird_core::demo::ssh::demo_line("box"), app.now(), app.ssh.as_mut());
            assert_eq!(revoke.phase, RevokePhase::Working);
            app.ui.set.revoke = Some(crate::settings::RevokePanel { target: TargetId::new("box"), revoke });
            let refused = command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.tailnetAdd", "values": open["values"] }));
            assert_eq!(refused.unwrap_err(), crate::app::hub_views::TAILNET_BUSY);
            assert!(app.ui.set.revoke.is_some() && app.ui.set.ssh.is_none(), "the running Revoke is kept");
            app.ui.set.revoke = None;
        }
        command(&mut app, &mut None, "settings.action", &json!({ "id": "hub.tailnetAdd", "values": open["values"] })).unwrap();
        let panel = app.ui.set.ssh.as_ref().expect("Add an SSH connection is open");
        assert_eq!((panel.name.as_str(), panel.host.as_str(), panel.port.as_str()), ("spare", "spare.tail0.ts.net", "22"));
        assert_eq!(app.ui.settings_page, Page::Targets);
        assert!(app.client.state.hub.transfer.is_none(), "nothing was started");

        // Tailscale stopped on the hub's computer: the group says why.
        app.ui.settings_page = Page::Advanced;
        app.client.state.hub.transfer_tailnet = Some(HubTailnetMachines { machines: Vec::new(), unavailable: Some("Tailscale is not running on this host (state: Stopped).".into()) });
        let status = rows(&app).into_iter().find(|r| r["id"] == "tailnetStatus").unwrap();
        assert!(status["detail"].as_str().unwrap().contains("Stopped"));
    }

    #[test]
    fn the_pc_update_button_shows_only_for_a_phone_newer_than_its_hub() {
        use hird_core::state::{HostUpdate, HostUpdatePhase, HubState};
        let hub = |build: &str| HubState { build: Some(build.into()), ..HubState::default() };
        let phone = "0.1.0+1060";
        assert!(host_update_view("desk", phone, &hub(phone)).is_none(), "the same build");
        assert!(host_update_view("desk", phone, &hub("0.1.0+1070")).is_none(), "an older phone");
        assert!(host_update_view("desk", "0.1.0+dev.ab", &hub("0.1.0+1050")).is_none(), "a development phone");
        assert!(host_update_view("desk", phone, &HubState::default()).is_none(), "the hub's build unknown");
        let view = host_update_view("desk", phone, &hub("0.1.0+1050")).unwrap();
        let button = &view["rows"][0]["actions"][0];
        assert_eq!(button["id"], "pc.update");
        assert_eq!(button["label"], "Update HIRD on desk to build 1060");
        assert_eq!(button["confirm"]["ok"], "Update");
        // While it runs: the state, no button; after the drop, "updating…".
        let mut state = hub("0.1.0+1050");
        state.host_update = Some(HostUpdate { build: phone.into(), phase: HostUpdatePhase::Downloading { done: 1, total: 4 }, requested_here: true });
        let view = host_update_view("desk", phone, &state).unwrap();
        assert!(view["rows"][0]["actions"].is_null());
        assert_eq!(view["rows"][0]["fields"][0]["value"], 25.0);
        state.host_update.as_mut().unwrap().phase = HostUpdatePhase::Restarting;
        let view = host_update_view("desk", phone, &state).unwrap();
        assert!(view["rows"][0]["status"].as_str().unwrap().contains("desk is updating"));
        // Failed: why, and the button again.
        state.host_update.as_mut().unwrap().phase = HostUpdatePhase::Failed("GitHub could not be reached".into());
        let view = host_update_view("desk", phone, &state).unwrap();
        assert_eq!(view["rows"][0]["tone"], "error");
        assert_eq!(view["rows"][0]["actions"][0]["id"], "pc.update");

        // A successful update is retained in Settings, but it is no longer an offer.
        state.build = Some(phone.into());
        state.host_update.as_mut().unwrap().phase = HostUpdatePhase::Succeeded("Both are up to date.".into());
        let view = host_update_view("desk", phone, &state).unwrap();
        assert_eq!(view["rows"][0]["status"], "Both are up to date.");
        assert_eq!(view["rows"][0]["updateOutcome"], "succeeded");
        assert!(view["rows"][0]["actions"].is_null());

        let next = host_update_view("desk", "0.1.0+1070", &state).unwrap();
        assert_eq!(next["rows"][0]["actions"][0]["id"], "pc.update");
        assert!(next["rows"][0]["updateOutcome"].is_null());
    }

    #[test]
    fn off_model_stays_dimmed_and_can_be_turned_on_from_settings() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let local = TargetId::new("local");
        let target = app.client.state.targets.iter_mut().find(|target| target.entry.id == local).unwrap();
        let provider = target.providers.iter_mut().find(|provider| !provider.models.is_empty()).unwrap();
        provider.capabilities.push(hird_protocol::Capability::ModelAvailability);
        let off = provider.models.remove(0);
        let identity = json!({ "target": local, "instance": provider.instance, "model": off.id });
        provider.disabled_models.push(off);

        let mut selected = Some(local.clone());
        command(&mut app, &mut selected, "settings.action", &json!({
            "id": "provider.bestUsePanel", "values": identity,
        })).unwrap();
        let view = providers(&app, Some(&local));
        let rows = view["sections"].as_array().unwrap().iter()
            .find(|section| section["id"] == "instances").unwrap()["rows"].as_array().unwrap();
        let row = rows.iter().find(|row| row["dimmed"] == true).unwrap();
        let toggle = &row["actions"][0];
        assert_eq!(toggle["id"], "provider.modelEnabled");
        assert_eq!(toggle["checked"], false);
        assert_eq!(toggle["enabled"], true);

        let mut values = identity;
        values["checked"] = json!(true);
        command(&mut app, &mut selected, "settings.action", &json!({
            "id": "provider.modelEnabled", "values": values,
        })).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)| {
            target.as_ref() == Some(&local) && method == hird_protocol::methods::names::PROVIDER_INSTANCE_SET_MODEL_ENABLED
                && params["instance"] == values["instance"] && params["model"] == values["model"]
                && params["enabled"] == true && params["opId"].is_string()
        }));
    }

    #[test]
    fn session_discovery_switch_updates_only_the_selected_target() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let local = TargetId::new("local");
        let remote = TargetId::new("devbox");
        let toggle = |app: &HirdApp, target: &TargetId| {
            let page = providers(app, Some(target));
            page["sections"][0]["rows"].as_array().unwrap().iter().find(|row| row["id"] == "automatic")
                .unwrap()["actions"][0].clone()
        };
        assert_eq!(toggle(&app, &local)["id"], "providers.sessionDiscovery");
        assert_eq!(toggle(&app, &local)["checked"], true);
        assert_eq!(toggle(&app, &remote)["checked"], true);

        command(&mut app, &mut Some(local.clone()), "settings.action", &json!({
            "id": "providers.sessionDiscovery", "values": { "target": local, "checked": false },
        })).unwrap();
        assert_eq!(toggle(&app, &local)["enabled"], false, "update is pending");
        app.client.pump();
        assert_eq!(toggle(&app, &local)["checked"], false);
        assert_eq!(toggle(&app, &remote)["checked"], true);
    }

    #[test]
    fn about_diagnosis_routes_to_the_ready_remote_harness_and_shows_the_report() {
        use hird_protocol::attach::ConnectionStatus;
        use hird_protocol::{Capability, EffortId, EffortInfo, ModelId, ProviderStatus};

        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        for target in &mut app.client.state.targets {
            target.entry.state.status = ConnectionStatus::Offline;
        }
        let button = |app: &HirdApp| about(app)["sections"][0]["actions"][2]["enabled"].clone();
        assert_eq!(button(&app), false);
        let remote = app.client.state.targets.iter_mut()
            .find(|target| target.entry.id.as_str() == "devbox").unwrap();
        remote.entry.state.status = ConnectionStatus::Connected;
        let provider = remote.providers.first_mut().unwrap();
        provider.status = ProviderStatus::Ready;
        provider.capabilities.push(Capability::Troubleshoot);
        let model = provider.models.first_mut().unwrap();
        model.id = ModelId::new("fixture-model-id");
        model.display_name = "Opus 5.5".into();
        model.hidden = false;
        model.efforts = vec![EffortInfo {
            id: EffortId::new("fixture-effort-id"), display_name: Some("Medium".into()), description: None,
        }];
        assert_eq!(button(&app), true);
        let mut target = None;
        command(&mut app, &mut target, "settings.action", &json!({ "id": "about.troubleshoot" })).unwrap();
        command(&mut app, &mut target, "settings.action", &json!({
            "id": "about.diagnose", "values": { "symptom": "The window is blank." }
        })).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)| {
            target.as_ref().is_some_and(|id| id.as_str() == "devbox")
                && method == hird_protocol::methods::names::DIAGNOSTICS_TROUBLESHOOT
                && params["model"] == "fixture-model-id"
                && params["effort"] == "fixture-effort-id"
                && params["symptom"] == "The window is blank."
        }));
        app.troubleshoot.report = "Developer report".into();
        assert_eq!(about(&app)["sections"][2]["rows"][1]["fields"][0]["value"], "Developer report");
    }

    #[test]
    fn about_refresh_rechecks_enabled_offline_targets_without_enabling_others() {
        use hird_protocol::attach::{self, ConnectionStatus};
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let offline = TargetId::new("devbox");
        for target in &mut app.client.state.targets {
            target.entry.state.status = if target.entry.id.as_str() == "local" {
                ConnectionStatus::Connected
            } else {
                target.entry.enabled = target.entry.id == offline;
                ConnectionStatus::Offline
            };
        }

        let view = about(&app);
        let section = &view["sections"][1];
        assert_eq!(section["inlineActions"], true);
        let refresh = &section["actions"][0];
        assert_eq!(refresh["id"], "about.refresh");
        let before = app.demo.as_ref().unwrap().requests().len();
        command(&mut app, &mut None, "settings.action", refresh).unwrap();
        let requests = app.demo.as_ref().unwrap().requests();
        let messages: Vec<_> = requests[before..].iter()
            .map(|(_, method, params)| (method.as_str(), params.clone())).collect();
        assert_eq!(messages, [
            (hird_core::client::hub_names::TARGETS_RECONNECT, json!({ "id": offline })),
            (attach::names::TARGETS_LIST, json!({})),
        ]);
    }

    #[test]
    fn refresh_is_available_when_the_local_provider_list_is_empty() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let local = TargetId::new("local");
        let target = app.client.state.targets.iter_mut().find(|t| t.entry.id == local).unwrap();
        target.providers.clear();

        let view = providers(&app, Some(&local));
        let refresh = &view["sections"][0]["actions"][0];
        assert_eq!(refresh["id"], "providers.refresh");
        assert_eq!(refresh["enabled"], true);
        assert_eq!(refresh["values"], json!({ "target": local }));

        command(&mut app, &mut Some(local.clone()), "settings.action", refresh).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)| {
            target.as_ref() == Some(&local) && method == hird_protocol::methods::names::PROVIDER_REFRESH
                && params.get("instance").is_none()
        }));
    }

    /// Every row of the Providers page, in order.
    fn provider_rows(view: &Value) -> Vec<Value> {
        view["sections"].as_array().into_iter().flatten()
            .flat_map(|section| section["rows"].as_array().cloned().unwrap_or_default()).collect()
    }

    #[test]
    fn harness_maintenance_rows_and_actions_reach_the_target() {
        use hird_core::settings::maintenance::{CodeState, MaintenanceConfirm, MaintenanceState, SignInWait};
        use hird_protocol::methods::names as m;
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        app.ui.platform = hird_core::input::Platform::Android;
        let local = TargetId::new("local");
        let record = app.client.state.targets.iter_mut().find(|t| t.entry.id == local).unwrap();
        let provider = &mut record.providers[0];
        provider.status = hird_protocol::ProviderStatus::NeedsAuth;
        provider.capabilities.extend([hird_protocol::Capability::HarnessSignIn, hird_protocol::Capability::HarnessUpdate,
            hird_protocol::Capability::HarnessDaemonRestart]);
        provider.maintenance = Some(hird_protocol::HarnessMaintenance { daemon_running: Some("9.8".into()),
            update_parts: vec![hird_protocol::MaintenanceStep { part: hird_protocol::HarnessPart::Cli, command: "x update".into(),
                from: Some("9.0".into()), to: Some("9.9".into()), interrupts_work: false, outcome: None, reason: None, output: None }],
            ..Default::default() });
        let instance = provider.instance.clone();

        let rows = provider_rows(&providers(&app, Some(&local)));
        let labels: Vec<_> = rows.iter().filter(|r| r["id"].as_str().is_some_and(|id| id.starts_with("maintain:")))
            .map(|r| (r["label"].as_str().unwrap().to_owned(), r["actions"][0]["label"].as_str().unwrap().to_owned())).collect();
        assert_eq!(labels, [
            ("Harness sign-in".to_owned(), "Sign in…".to_owned()),
            ("CLI 9.0 → 9.9".to_owned(), "Update to 9.9…".to_owned()),
            ("daemon still on 9.8".to_owned(), "Restart".to_owned()),
        ]);
        let restart = rows.iter().find(|r| r["label"] == "daemon still on 9.8").unwrap()["actions"][0].clone();
        assert_eq!(restart["id"], "provider.maintain");
        let before = app.demo.as_ref().unwrap().requests().len();
        command(&mut app, &mut Some(local.clone()), "settings.action", &restart).unwrap();
        let sent: Vec<_> = app.demo.as_ref().unwrap().requests()[before..].iter()
            .filter(|(_, method, _)| method == m::PROVIDER_INSTANCE_MAINTAIN).map(|(_, _, p)| p.clone()).collect();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0]["action"].as_str(), sent[0]["confirmed"].as_bool()), (Some("restartDaemon"), Some(false)));

        // The confirmation (Android: a row; the desktop shows a dialog).
        app.client.state.maintenance.clear();
        app.client.state.maintain_confirm = Some(MaintenanceConfirm { target: local.clone(), instance: instance.clone(),
            action: hird_protocol::MaintenanceAction::RestartDaemon, command: Some("x restart".into()), interrupts: Vec::new(), steps: Vec::new() });
        let rows = provider_rows(&providers(&app, Some(&local)));
        let confirm = rows.iter().find(|r| r["id"].as_str().is_some_and(|id| id.starts_with("maintain-confirm:"))).unwrap();
        assert!(confirm["status"].as_str().unwrap().contains("No turn in HIRD would be interrupted."));
        assert!(confirm["status"].as_str().unwrap().contains("Runs: x restart"), "a restart names its command, no version change");
        let buttons = rows.iter().find(|r| r["id"].as_str().is_some_and(|id| id.starts_with("maintain-confirm-actions:"))).unwrap();
        assert_eq!(buttons["actions"][0]["kind"], "danger");
        let before = app.demo.as_ref().unwrap().requests().len();
        command(&mut app, &mut Some(local.clone()), "settings.action", &buttons["actions"][0].clone()).unwrap();
        let sent: Vec<_> = app.demo.as_ref().unwrap().requests()[before..].iter()
            .filter(|(_, method, _)| method == m::PROVIDER_INSTANCE_MAINTAIN).map(|(_, _, p)| p.clone()).collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["confirmed"], true);

        // A sign-in that waits for the page's code: a password field, sent once.
        app.client.state.maintenance.insert((local.clone(), instance), MaintenanceState::SignIn(SignInWait {
            url: Some("https://example.test/login".into()), user_code: Some("WXYZ".into()), accepts_code: true, code: CodeState::NotSent }));
        let rows = provider_rows(&providers(&app, Some(&local)));
        let line = rows.iter().find(|r| r["id"].as_str().is_some_and(|id| id.starts_with("maintenance:"))).unwrap();
        assert!(line["actions"].as_array().unwrap().iter().any(|a| a["kind"] == "copy" && a["text"] == "WXYZ"));
        let open = line["actions"][0].clone();
        assert_eq!(open["id"], "provider.signInOpen");
        let field = rows.iter().find(|r| r["id"].as_str().is_some_and(|id| id.starts_with("sign-in-code:"))).unwrap();
        assert_eq!((field["fields"][0]["type"].as_str(), field["fields"][0]["value"].as_str()), (Some("password"), Some("")));
        let mut send = field["actions"][0].clone();
        assert_eq!(send["clear"], true);
        send["values"]["code"] = json!("pasted-secret");
        let before = app.demo.as_ref().unwrap().requests().len();
        command(&mut app, &mut Some(local.clone()), "settings.action", &send).unwrap();
        let sent: Vec<_> = app.demo.as_ref().unwrap().requests()[before..].iter()
            .filter(|(_, method, _)| method == m::PROVIDER_INSTANCE_SIGN_IN_CODE).map(|(_, _, p)| p.clone()).collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["code"], "pasted-secret");
    }
}
