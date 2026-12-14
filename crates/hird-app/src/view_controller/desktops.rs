//! Android projection of the same desktops, choices and resize timer as egui.
//! The renderer owns gestures and layout. Pictures never enter a view.
use super::*;
use hird_core::{
    desktops::{self, Size},
    schedules::SidebarTab,
};
use hird_protocol::attach::{DesktopAnswer, DesktopInput, DesktopRef, DesktopTeamsMode};

pub(super) fn sidebar(app: &HirdApp, map: &AttentionMap, view: &mut Value) {
    if app.ui.sidebar_tab != SidebarTab::Desktops {
        return;
    }
    let d = &app.client.desktops;
    let state = &app.client.state;
    let rows: Vec<_> = d.rows(state, &app.ui.search).into_iter().map(|(id,row)| {
        let e = &d.entries[&id];
        json!({"id":id, "machine":state.target_name(&id.target), "title":row.title,
            "tone":sidebar_view::tone(row.lead.mark), "status":row.trailing,
            "detail":format!("{} · {}", d.routes(&id,state).join(" / "), desktops::method_label(desktops::preferred(e).as_ref()))})
    }).collect();
    let targets: Vec<_> = crate::desktop_ui::targets(state)
        .into_iter()
        .map(|id| json!({"id":id,"name":state.target_name(&id)}))
        .collect();
    let methods: Vec<_> = d
        .current()
        .into_iter()
        .flat_map(desktops::methods)
        .map(|m| json!({"id":m,"label":desktops::method_label(Some(&m))}))
        .collect();
    let thread = d
        .thread()
        .and_then(|k| hird_core::agents::row_for(state, map, k, 0))
        .map(|row| super::agents::row(app, &row, app.now()));
    view["desktops"] = json!({
        "rows":rows, "targets":targets, "new":app.ui.desktop.new,
        "selected":d.selected, "entry":d.current(), "stream":d.stream, "error":d.error,
        "failure":d.current().and_then(|e|e.failure.as_ref()).map(desktops::failure),
        "teamsLabel":desktops::OBSERVE_TEAMS, "teamsHelp":teams_help(app),
        "teamsStatus":d.teams_notice.as_deref().or(d.teams_status()),
        "teamsMode":d.current().map(desktops::teams_mode),
        "teamsCallsAvailable":app.client.teams_calls_available(),
        "teamsLocalConsent":d.teams_consent(),
        "teamsAudioActive":app.client.teams_audio_active(),
        "teamsMuted":false,
        "teamsCamera":false,
        "teamsGeneration":d.generation().to_string(),
        "teamsTrace":app.client.teams_trace(),
        "methods":methods,"thread":thread,"audio":d.audio,"audioStopped":app.desktop_audio.output.failed(),
    });
}

/// One line: what the setting does, and why calls cannot be chosen here if they cannot.
fn teams_help(app: &HirdApp) -> String {
    let d = &app.client.desktops;
    let mut help = format!("{}. ", desktops::TEAMS_APPLIES);
    match d.current().and_then(desktops::teams_calls_unavailable) {
        Some(why) => help.push_str(why),
        None => help.push_str(desktops::TEAMS_CALLS_NOTE),
    }
    help
}

pub(super) fn present(app: &mut HirdApp, area: Option<Size>, ctx: &egui::Context) {
    let Some(size) = area else {
        return;
    };
    app.client.desktop_open(size);
    let d = &mut app.client.desktops;
    let enabled = d.stream.is_some() && d.current().is_some_and(|e| e.resizable);
    let (request, wait) = d.resize.update(size, Instant::now(), enabled);
    if let Some(wait) = wait {
        ctx.request_repaint_after(wait);
    }
    if let Some(size) = request {
        app.client.desktop_resize(size);
    }
}

fn size(p: &Value) -> Option<Size> {
    let pixels = |v: &Value| u16::try_from(v.as_u64()?.clamp(200, 8192)).ok();
    Some(Size {
        width: pixels(&p["width"])? & !1,
        height: pixels(&p["height"])?,
        scale: Some(u32::try_from(p["scale"].as_u64()?.clamp(100, 500)).ok()?),
    })
}

/// True if this changes a view. Motion and acknowledgements go straight to the link.
pub(super) fn command(
    app: &mut HirdApp,
    command: &str,
    p: &Value,
    area: &mut Option<Size>,
) -> bool {
    match command {
        "desktop.invalid" if p["stream"] == json!(app.client.desktops.stream) => {
            app.client.desktops.error = Some("The picture could not be decoded.".into());
        }
        "desktop.refresh" => app.client.desktop_list(),
        "desktop.new" => {
            crate::desktop_ui::select(app, None);
            *area = None;
        }
        "desktop.add" => {
            let target = string(p, "target").into();
            if let Some(id) = desktops::address(target, string(p, "address"))
                && crate::desktop_ui::targets(&app.client.state).contains(&id.target)
            {
                app.client.desktops.error = None;
                app.client.desktop_add(&id);
                app.ui.desktop.new = false;
            } else {
                app.client.desktops.error =
                    Some("Choose a connected target and enter a host or host:port.".into());
            }
        }
        "desktop.select" => {
            if let Ok(id) = serde_json::from_value::<DesktopRef>(p["id"].clone())
                && app.client.desktops.entries.contains_key(&id)
            {
                if app.client.desktops.selected.as_ref() != Some(&id) {
                    *area = None;
                }
                crate::desktop_ui::select(app, Some(id));
            }
        }
        // Device-local: any time, whether or not a desktop is open.
        "desktop.teamsConsent" => {
            let Some(granted) = p["granted"].as_bool() else { return false };
            app.client.desktop_teams_consent(granted);
        }
        "desktop.hide" => {
            app.client.desktop_hide();
            app.ui.desktop.new = false;
            *area = None;
        }
        _ if app.client.desktops.selected.is_none()
            || p["id"] != json!(app.client.desktops.selected) =>
        {
            return false;
        }
        "desktop.area" => *area = size(p),
        "desktop.teamsMode" => {
            let Ok(mode) = serde_json::from_value::<DesktopTeamsMode>(p["mode"].clone()) else { return false };
            if mode == DesktopTeamsMode::Calls && !app.client.teams_calls_available() {
                return false;
            }
            app.client.desktop_teams_mode(mode);
        }
        "desktop.chat" => {
            app.client.desktop_release();
            app.ui.desktop.chat_shown = p["shown"] == true;
            if let Some(k) =
                key(app, string(p, "thread")).or_else(|| app.client.desktops.thread().cloned())
                && let Some(id) = app.client.desktops.selected.clone()
            {
                app.client.desktops.threads.insert(id, k.clone());
                if app.ui.desktop.chat_shown && selected_thread(app) != Some(&k) {
                    app.open(&k, None);
                }
            }
        }
        "desktop.remove" => {
            if let Some(id) = app.client.desktops.selected.clone() {
                app.client.desktop_hide();
                app.client.desktop_remove(&id);
            }
        }
        _ if p["stream"] != json!(app.client.desktops.stream) => return false,
        "desktop.answer" => {
            if let Ok(answer) = serde_json::from_value::<DesktopAnswer>(p["answer"].clone()) {
                app.client.desktop_answer(answer);
            }
        }
        "desktop.observeTeams" => {
            let Some(enabled) = p["enabled"].as_bool() else { return false };
            app.client.desktop_observe_teams(enabled);
        }
        // Commands for a running call carry the view's generation; a stale one is ignored.
        "desktop.teamsMute" | "desktop.teamsCamera"
            if p["generation"].as_str() != Some(&app.client.desktops.generation().to_string()) =>
        {
            return false;
        }
        "desktop.teamsMute" => {
            if p["muted"].as_bool().is_none() {
                return false;
            }
            // No call has audio yet; nothing to mute. Say so rather than pretend.
            if !app.client.teams_audio_active() {
                app.client.desktops.teams_notice = Some(desktops::TEAMS_NO_CALL.into());
            }
        }
        "desktop.teamsCamera" => {
            if p["enabled"].as_bool() == Some(true) {
                app.client.desktops.teams_notice = Some(desktops::TEAMS_CAMERA_UNAVAILABLE.into());
            }
        }
        "desktop.retryAudio" => app.retry_desktop_audio(),
        "desktop.mute" => {
            if let Some(muted) = p["muted"].as_bool() {
                app.client.desktop_mute(muted);
            }
        }
        "desktop.audioRemote" => {
            if let Some(remote) = p["remote"].as_bool() {
                app.client.desktop_audio_remote(remote);
            }
        }
        "desktop.disconnect" => app.client.desktop_disconnect(),
        "desktop.release" => app.client.desktop_release(),
        "desktop.input" => {
            if let Ok(inputs) = serde_json::from_value::<Vec<DesktopInput>>(p["inputs"].clone()) {
                app.client.desktops.keyboard = true;
                app.client.desktop_input(inputs);
            }
            return false;
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{StreamId, attach::DesktopEntry};

    #[test]
    fn android_desktop_tab_and_late_commands() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        sidebar_view::command(
            &mut app,
            &ctx,
            "sidebar.action",
            &json!({"action":"tab.desktops"}),
        )
        .unwrap();
        let desktop: DesktopEntry = serde_json::from_value(json!({
            "target":"devbox","host":"workstation","port":3389,"kind":"typed",
            "state":"needsPassword","userName":"local","method":"nla","saved":true
        }))
        .unwrap();
        let id = desktop.desktop.clone();
        app.client.desktops.entries.insert(id.clone(), desktop);
        let mut area = None;
        command(&mut app, "desktop.select", &json!({"id":id}), &mut area);
        app.client.desktops.stream = Some(StreamId(7));
        let view = sidebar_view::view(&app, &AttentionMap::compute(&app.client.state), 0);
        assert_eq!(view["scheduleTabs"][2]["selected"], true);
        assert_eq!(view["desktops"]["entry"]["userName"], "local");
        assert_eq!(view["desktops"]["teamsLabel"], desktops::OBSERVE_TEAMS);
        assert!(view["desktops"]["teamsStatus"].is_null());
        let toggle = |stream| json!({"id":id,"stream":stream,"enabled":true});
        assert!(!command(&mut app, "desktop.observeTeams", &toggle(5), &mut area));
        assert!(command(&mut app, "desktop.observeTeams", &toggle(7), &mut area));
        assert_eq!(app.client.desktops.stream, Some(StreamId(7)));
        // Teams calls (P728): the entry's hub knows no calls mode, so calls are refused.
        assert_eq!(view["desktops"]["teamsMode"], "off");
        assert_eq!(view["desktops"]["teamsCallsAvailable"], false);
        assert_eq!(view["desktops"]["teamsLocalConsent"], false);
        assert_eq!(view["desktops"]["teamsAudioActive"], false);
        assert!(view["desktops"]["teamsGeneration"].is_string());
        assert!(view["desktops"]["teamsTrace"].is_null());
        assert!(!command(&mut app, "desktop.teamsMode", &json!({"id":id,"mode":"calls"}), &mut area));
        assert!(command(&mut app, "desktop.teamsMode", &json!({"id":id,"mode":"observe"}), &mut area));
        assert!(command(&mut app, "desktop.teamsConsent", &json!({"granted":false}), &mut area));
        let generation = app.client.desktops.generation().to_string();
        let camera = json!({"id":id,"stream":7,"generation":generation,"enabled":true});
        assert!(!command(&mut app, "desktop.teamsCamera", &json!({"id":id,"stream":7,"generation":"0x","enabled":true}), &mut area));
        assert!(command(&mut app, "desktop.teamsCamera", &camera, &mut area));
        let view = sidebar_view::view(&app, &AttentionMap::compute(&app.client.state), 0);
        assert_eq!(view["desktops"]["teamsStatus"], desktops::TEAMS_CAMERA_UNAVAILABLE);
        assert!(app.client.desktops.error.is_none(), "a refusal never blocks the desktop");
        assert_eq!(view["desktops"]["rows"][0]["status"], "Needs you");
        command(
            &mut app,
            "desktop.area",
            &json!({"id":id,"width":1081,"height":1250,"scale":263}),
            &mut area,
        );
        assert_eq!(
            area,
            Some(Size {
                width: 1080,
                height: 1250,
                scale: Some(263)
            })
        );
        let input =
            |stream| json!({"id":id,"stream":stream,"inputs":[{"kind":"move","x":100,"y":30}]});
        command(&mut app, "desktop.input", &input(5), &mut area);
        assert!(!app.client.desktops.keyboard);
        command(&mut app, "desktop.input", &input(7), &mut area);
        assert!(app.client.desktops.keyboard);
        command(&mut app, "desktop.hide", &Value::Null, &mut area);
        assert!(app.client.desktops.stream.is_none());
        assert!(!app.client.desktops.keyboard);
    }
    // A pill or "Open worker" link in the chat beside a desktop opens another thread: the
    // desktop stays, and its chat follows (egui reads the desktop's thread, Android matches it
    // against the shell's thread).
    #[test]
    fn a_thread_opened_from_the_desktop_chat_becomes_its_chat() {
        use hird_core::demo::threads;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        sidebar_view::command(&mut app, &ctx, "sidebar.action", &json!({"action":"tab.desktops"})).unwrap();
        let desktop: DesktopEntry = serde_json::from_value(json!({
            "target":"devbox","host":"workstation","port":3389,"kind":"typed",
            "state":"needsPassword","userName":"local","method":"nla","saved":true
        }))
        .unwrap();
        let id = desktop.desktop.clone();
        app.client.desktops.entries.insert(id.clone(), desktop);
        let mut area = None;
        command(&mut app, "desktop.select", &json!({"id":id}), &mut area);
        let first = threads::orchestrator();
        command(&mut app, "desktop.chat", &json!({"id":id,"thread":first.address(),"shown":true}), &mut area);
        assert_eq!(app.client.desktops.thread(), Some(&first));
        let worker = threads::index();
        app.apply(vec![crate::app::Action::OpenAt(worker.clone(), None)]);
        assert_eq!(app.ui.sidebar_tab, hird_core::schedules::SidebarTab::Desktops);
        assert_eq!(app.client.desktops.selected.as_ref(), Some(&id));
        assert_eq!(app.client.desktops.thread(), Some(&worker));
        assert_eq!(selected_thread(&app), Some(&worker));
    }
}
