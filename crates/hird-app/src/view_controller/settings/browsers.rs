//! Settings → Browsers. Use the ordinary Settings rows, actions and clipboard button.
use super::*;
use crate::settings::browsers::{INTRO, listener, status};

pub(super) fn view(app: &HirdApp) -> Value {
    let state = &app.client.state;
    let tb = &state.target_browser;
    let mut sections = Vec::new();
    for target in &state.targets {
        let id = &target.entry.id;
        if !app.client.target_browser_supported(id) {
            continue;
        }
        let title = target.entry.name.to_string();
        let Some(list) = tb.lists.get(id) else {
            sections.push(
                json!({"id":id,"title":title,"detail":"Reading the browsers on this machine…"}),
            );
            continue;
        };
        let mut rows = vec![
            json!({"id":"pair","detail":listener(&list.listener),"actions":[args(action("browsers.pair","Pair a browser profile",true),json!({"target":id}))]}),
        ];
        if let Some((code, expires)) = tb.codes.get(id) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            if *expires > now {
                let left = expires - now;
                app.ctx
                    .request_repaint_after(std::time::Duration::from_millis(
                        (left - 1) % 60_000 + 1,
                    ));
                let minutes = left.div_ceil(60_000);
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                rows.push(json!({"id":"code","label":code,"detail":format!("Paste it into the HIRD extension’s popup. It works once, for {minutes} more {unit}."),
                    "actions":[{"id":"copy","kind":"copy","label":"Copy","text":code}]}));
            }
        }
        for b in &list.browsers {
            let title = if b.side.as_deref() == Some("windows") {
                format!("{} (Windows)", b.name)
            } else {
                b.name.clone()
            };
            rows.push(json!({"id":b.id,"label":title,"bold":true,"detail":b.profiles.is_empty().then_some("No profiles found.")}));
            for prof in &b.profiles {
                let mut actions = vec![];
                if let Some(pair) = &prof.pairing {
                    let values = json!({"target":id,"pairing":pair.id});
                    if !prof.connected && b.can_open && !prof.dir.is_empty() {
                        actions.push(args(action("browsers.open", "Open", true), values.clone()));
                    }
                    actions.push(args(action("browsers.forget", "Forget", true), values));
                }
                rows.push(json!({"id":format!("profile-{}",rows.len()),"label":prof.name,"detail":status(prof),"actions":actions}));
                if let Some(pair) = &prof.pairing {
                    for grant in &pair.grants {
                        let key = hird_core::ThreadKey::new(id.clone(), grant.thread_id.clone());
                        let title = state
                            .summary(&key)
                            .map_or_else(|| key.thread.to_string(), |s| s.title.clone());
                        rows.push(json!({"id":format!("grant-{}",rows.len()),"detail":format!("Agents of “{title}” may use it"),
                            "actions":[args(action("browsers.revoke","Revoke",true),json!({"target":id,"pairing":pair.id,"thread":key.thread}))]}));
                    }
                }
            }
        }
        sections.push(section(id.as_str(), &title, rows));
    }
    if sections.is_empty() {
        sections.push(json!({"id":"empty","detail":"No connected machine can reach its browsers yet: its hirdd needs updating."}));
    }
    json!({"detail":INTRO,"sections":sections})
}

pub(super) fn command(app: &mut HirdApp, cmd: &str, v: &Value) -> Result<(), String> {
    let client = &mut app.client;
    let target = TargetId::new(string(v, "target"));
    if !app.ui.settings
        || app.ui.settings_page != Page::Browsers
        || !client.target_browser_supported(&target)
    {
        return Err("The browser settings are no longer available.".into());
    }
    if cmd == "browsers.pair" {
        client.target_browser_pair(&target);
        return Ok(());
    }
    let pairing = string(v, "pairing");
    let profile = client
        .state
        .target_browser
        .paired(&target)
        .into_iter()
        .find(|p| p.pairing == pairing)
        .ok_or("This profile is no longer paired.")?;
    match cmd {
        "browsers.open" if !profile.connected && profile.can_open => {
            client.target_browser_open_profile(&target, &profile.browser, &profile.dir)
        }
        "browsers.forget" => client.target_browser_unpair(&target, pairing),
        "browsers.revoke" => client.target_browser_revoke(
            &target,
            pairing,
            &hird_protocol::ThreadId::new(string(v, "thread")),
        ),
        _ => return Err("This browser action is unavailable.".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_target_browser_settings_actions() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        crate::screenshot::setup(&mut app, "target-browser-settings");
        app.demo.as_ref().unwrap().drain();
        app.pump_demo();
        let page = view(&app);
        let actions = page["sections"][0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|r| r["actions"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        assert!(
            actions
                .iter()
                .any(|a| a["kind"] == "copy" && a["text"].as_str().unwrap().starts_with("hird:"))
        );
        for id in ["browsers.pair", "browsers.revoke", "browsers.forget"] {
            let a = actions.iter().find(|a| a["id"] == id).unwrap();
            super::super::command(&mut app, &mut None, "settings.action", a).unwrap();
        }
        let seen = app.demo.as_ref().unwrap().target_browser_seen();
        assert!(seen.iter().any(|(m, p)| m == "targetBrowser/revoke"
            && p["threadId"] == "t-billing"
            && p["pairing"] == "p-demo-work"));
        assert!(seen.iter().any(|(m, _)| m == "targetBrowser/unpair"));
    }
}
