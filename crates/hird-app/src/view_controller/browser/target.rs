//! The visible Android surface owns the cast. Keep JPEGs out of the tab projection so
//! address, focus and stall changes never retransmit or compare picture data.
use super::*;
use crate::file_pane::TabKind;
use crate::preview_ui::target::{NOT_CONNECTED, STALLED};
use base64::Engine;
use hird_core::pane_view::PaneChoice;
use hird_protocol::{
    BrowserHistory, TargetBrowserInput, TargetBrowserThreadState, TargetBrowserViewport,
};

#[derive(Default)]
pub(super) struct TargetPipe {
    selected: Option<ThreadKey>,
    mirrored: Option<TargetBrowserThreadState>,
    frame_cast: Option<String>,
}

// A thread can have tabs on several profiles. Older daemons only report the
// connection of the profile selected for new tabs.
fn tab_connected(client: &Client, key: &ThreadKey, name: &str) -> bool {
    client
        .state
        .target_browser
        .threads
        .get(key)
        .is_some_and(|s| {
            s.connected_tabs
                .as_ref()
                .map_or(s.connected, |tabs| tabs.iter().any(|t| t == name))
        })
}

impl TargetPipe {
    pub(super) fn update(
        &mut self,
        app: &mut HirdApp,
        visible: Option<&ThreadKey>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let client = &mut app.client;
        for (key, name) in std::mem::take(&mut app.browsers.closed_target) {
            client.target_tab_close(&key, &name);
        }
        // Core deduplicates reads and invalidates them when the target goes offline.
        if let Some(key) = visible {
            client.target_browser_refresh(&key.target);
            client.target_browser_thread(key);
        }
        let visible = visible.filter(|k| client.target_browser_supported(&k.target));
        if self.selected.as_ref() != visible {
            self.selected = visible.cloned();
            self.mirrored = None;
        }
        if let Some(key) = visible {
            let state = client.state.target_browser.threads.get(key);
            if self.mirrored.as_ref() != state {
                app.browsers.sync_target(key, state);
                self.mirrored = state.cloned();
            }
        }
        let active = visible.and_then(|k| {
            let area = app.browsers.areas.get(k)?;
            let TabKind::TargetBrowser(name) = &app.browsers.tab(k, area.active)?.kind else {
                return None;
            };
            if area.chat {
                return None;
            }
            client
                .state
                .target_browser
                .cast_of(k, name)
                .map(|(id, _)| id.clone())
        });
        let stale: Vec<_> = client
            .state
            .target_browser
            .casts
            .keys()
            .filter(|id| Some(*id) != active.as_ref())
            .cloned()
            .collect();
        for id in stale {
            client.target_uncast(&id);
        }
        if let Some(id) = active.as_ref()
            && let Some(frame) = client.target_take_frame(id)
        {
            let jpeg = base64::engine::general_purpose::STANDARD.encode(frame.jpeg);
            write_frame(
                out,
                &json!({"views":{"castFrame":{"cast":id,"seq":frame.seq,"jpeg":jpeg}}}),
            )?;
            self.frame_cast = active;
        } else if self.frame_cast.is_some() && self.frame_cast != active {
            self.frame_cast = None;
            write_frame(out, &json!({"views":{"castFrame":null}}))?;
        }
        Ok(())
    }
}

impl TargetPipe {
    pub(super) fn describe(&self, client: &Client, key: &ThreadKey, name: &str) -> Value {
        // While backgrounded Compose can still observe the cleared cast. A ready transition
        // on return prompts a fresh viewport even when the surface has not changed size.
        let tb = &client.state.target_browser;
        let connected = self.selected.as_ref() == Some(key) && tab_connected(client, key, name);
        let cast = tb.cast_of(key, name);
        let ended = cast.and_then(|(_, c)| c.ended.as_deref());
        let notice = ended.or_else(|| {
            if !connected && !name.is_empty() {
                Some(NOT_CONNECTED)
            } else if cast.is_some_and(|(_, c)| c.stalled) {
                Some(STALLED)
            } else {
                cast.and_then(|(_, c)| c.notice.as_deref())
            }
        });
        json!({"cast":cast.map(|(id,_)|id), "notice":notice, "ready":connected && !name.is_empty() && ended.is_none(),
        "editable":connected && ended.is_none() && cast.is_some_and(|(_,c)|c.editable),
        "showAgain":connected && ended.is_some(),
        "waiting":crate::preview_ui::target::CONNECTING})
    }
}

pub(super) fn command(
    app: &mut HirdApp,
    key: &ThreadKey,
    cmd: &str,
    p: &Value,
) -> Result<bool, String> {
    let choice = match cmd {
        "browser.targetBrowser" => {
            let pairing = string(p, "pairing");
            if !app
                .client
                .state
                .target_browser
                .paired(&key.target)
                .iter()
                .any(|v| v.pairing == pairing && (v.connected || v.can_open))
            {
                return Err(NOT_CONNECTED.into());
            }
            Some(PaneChoice::TargetBrowser(pairing.to_owned()))
        }
        "browser.targetBrowserStop" => Some(PaneChoice::TargetBrowserStop),
        "browser.targetBrowserPair" => Some(PaneChoice::TargetBrowserPair),
        _ => None,
    };
    if let Some(choice) = choice {
        crate::preview_ui::add_pane_tab(app, key, choice);
        return Ok(true);
    }
    let Some(area) = app
        .browsers
        .areas
        .get(key)
        .filter(|a| !a.chat && Some(a.active) == p["tab"].as_u64())
    else {
        return Ok(false);
    };
    let Some(TabKind::TargetBrowser(name)) =
        app.browsers.tab(key, area.active).map(|tab| &tab.kind)
    else {
        return Ok(false);
    };
    let client = &mut app.client;
    let cast = client.state.target_browser.cast_of(key, name);
    match cmd {
        "browser.targetNavigate" => {
            let url = string(&p["data"], "url").trim();
            if url.is_empty() {
                return Ok(false);
            }
            if name.is_empty() {
                client.target_tab_open(key, url);
            } else {
                client.target_tab_navigate(key, name, url);
            }
        }
        "browser.targetHistory" if !name.is_empty() => {
            let history = match string(p, "history") {
                "back" => BrowserHistory::Back,
                "forward" => BrowserHistory::Forward,
                "reload" => BrowserHistory::Reload,
                "stop" => BrowserHistory::Stop,
                _ => return Ok(false),
            };
            client.target_tab_history(key, name, history);
        }
        "browser.targetViewport"
            if !name.is_empty()
                && tab_connected(client, key, name)
                && cast.is_none_or(|(_, c)| c.ended.is_none()) =>
        {
            let mut viewport: TargetBrowserViewport = serde_json::from_value(p["viewport"].clone())
                .map_err(|_| "Invalid browser viewport")?;
            viewport.mobile = true;
            client.target_cast(key, name, viewport);
            client.target_flush_input();
            return Ok(true);
        }
        _ => {
            let Some((id, c)) = cast.filter(|(id, _)| id.as_str() == string(p, "cast")) else {
                return Ok(false);
            };
            let id = id.clone();
            match cmd {
                "browser.targetDrawn" => {
                    if let Some(seq) = p["seq"].as_u64() {
                        client.target_frame_drawn(&id, seq);
                    }
                }
                "browser.targetHide" => {
                    client.target_uncast(&id);
                    return Ok(true);
                }
                "browser.targetInput" if c.ended.is_none() => {
                    let samples: Vec<TargetBrowserInput> =
                        serde_json::from_value(p["samples"].clone())
                            .map_err(|_| "Invalid browser input")?;
                    if let Some(touch) = p["touch"].as_bool().filter(|t| *t != c.viewport.touch) {
                        let mut viewport = c.viewport.clone();
                        viewport.touch = touch;
                        client.target_cast(key, name, viewport);
                    }
                    for sample in samples {
                        client.target_input(&id, sample);
                    }
                    client.target_flush_input();
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::methods::names as m;

    #[test]
    fn android_target_browser_menu_cast_input_ack_and_hide() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        crate::screenshot::setup(&mut app, "target-browser-settings");
        app.ui.settings = false;
        let key = selected_thread(&app).unwrap().clone();
        let mut pipe = BrowserPipe::default();
        let update = |app: &mut HirdApp, pipe: &mut BrowserPipe| {
            app.demo.as_ref().unwrap().drain();
            app.pump_demo();
            let mut out = Vec::new();
            pipe.target.update(app, Some(&key), &mut out).unwrap();
            out
        };
        update(&mut app, &mut pipe);
        update(&mut app, &mut pipe);
        let view = pipe.view(&app.browsers, &app.client, Some(&key), &Default::default());
        let row = view["addMenu"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["choice"] == "targetBrowser")
            .unwrap();
        assert_eq!(row["label"], "Microsoft Edge · Work");
        let mut p = json!({"thread":key.address(),"pairing":row["pairing"]});
        pipe.command(&mut app, true, "browser.targetBrowser", &p)
            .unwrap();
        update(&mut app, &mut pipe);
        p["tab"] = json!(app.browsers.areas[&key].active);
        p["data"] = json!({"url":"https://crm.contoso.example"});
        pipe.command(&mut app, true, "browser.targetNavigate", &p)
            .unwrap();
        update(&mut app, &mut pipe);
        p["viewport"] = json!({"width":412,"height":640,"scale":2,"mobile":true,"touch":true});
        pipe.command(&mut app, true, "browser.targetViewport", &p)
            .unwrap();
        let out = update(&mut app, &mut pipe);
        let frame = serde_json::from_slice::<Value>(&out).unwrap()["views"]["castFrame"].clone();
        assert!(frame["jpeg"].as_str().unwrap().starts_with("/9j/"));
        let seen = |a: &HirdApp, method: &str| {
            a.demo
                .as_ref()
                .unwrap()
                .target_browser_seen()
                .into_iter()
                .filter(|(m, _)| m == method)
                .map(|(_, p)| p)
                .collect::<Vec<_>>()
        };
        assert!(seen(&app, m::TARGET_BROWSER_FRAME_ACK).is_empty());
        p["cast"] = frame["cast"].clone();
        p["seq"] = frame["seq"].clone();
        p["samples"] = json!([{"kind":"touch","touch":{"t":5,"kind":"down","points":[{"id":0,"x":1,"y":2}]}},{"kind":"text","text":{"t":15,"text":"á","composing":true}}]);
        for cmd in [
            "browser.targetInput",
            "browser.targetDrawn",
            "browser.targetDrawn",
        ] {
            pipe.command(&mut app, true, cmd, &p).unwrap();
        }
        assert_eq!(seen(&app, m::TARGET_BROWSER_FRAME_ACK).len(), 1);
        let input = seen(&app, m::TARGET_BROWSER_INPUT);
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["samples"][1]["text"]["composing"], true);
        let id = p["cast"].as_str().unwrap();
        let cast = app.client.state.target_browser.casts.get_mut(id).unwrap();
        let name = cast.tab.clone();
        cast.stalled = true;
        cast.editable = true;
        let state = pipe.target.describe(&app.client, &key, &name);
        assert_eq!(state["notice"], STALLED);
        assert_eq!(state["editable"], true);
        app.client
            .state
            .target_browser
            .casts
            .get_mut(id)
            .unwrap()
            .ended = Some("Another client is showing this tab.".into());
        assert_eq!(
            pipe.target.describe(&app.client, &key, &name)["notice"],
            "Another client is showing this tab."
        );
        pipe.command(&mut app, true, "browser.targetViewport", &p)
            .unwrap();
        assert_eq!(seen(&app, m::TARGET_BROWSER_CAST).len(), 1);
        assert_eq!(
            pipe.target.describe(&app.client, &key, &name)["showAgain"],
            true
        );
        pipe.command(&mut app, true, "browser.targetHide", &p)
            .unwrap();
        assert_eq!(
            pipe.target.describe(&app.client, &key, &name)["ready"],
            true
        );
        let thread = app
            .client
            .state
            .target_browser
            .threads
            .get_mut(&key)
            .unwrap();
        thread.connected_tabs = Some(vec!["other".into()]);
        let state = pipe.target.describe(&app.client, &key, &name);
        assert_eq!(state["notice"], NOT_CONNECTED);
        assert_eq!(state["ready"], false);
        pipe.command(&mut app, true, "browser.targetViewport", &p)
            .unwrap();
        assert_eq!(seen(&app, m::TARGET_BROWSER_CAST).len(), 1);
        let thread = app
            .client
            .state
            .target_browser
            .threads
            .get_mut(&key)
            .unwrap();
        thread.connected = false;
        thread.connected_tabs = Some(vec![name.clone()]);
        pipe.command(&mut app, true, "browser.targetViewport", &p)
            .unwrap();
        assert_eq!(seen(&app, m::TARGET_BROWSER_CAST).len(), 2);
        p["history"] = json!("stop");
        pipe.command(&mut app, true, "browser.targetHistory", &p)
            .unwrap();
        assert_eq!(
            seen(&app, m::TARGET_BROWSER_TAB).last().unwrap()["action"]["history"],
            "stop"
        );
        pipe.target.update(&mut app, None, &mut Vec::new()).unwrap();
        assert!(app.client.state.target_browser.casts.is_empty());
        assert_eq!(
            pipe.target.describe(&app.client, &key, &name)["ready"],
            false
        );
        update(&mut app, &mut pipe);
        assert_eq!(
            pipe.target.describe(&app.client, &key, &name)["ready"],
            true
        );
    }
}
