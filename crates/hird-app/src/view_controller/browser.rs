//! Pipe adapter for the shared browser controller. Only WPF presentation state lives here.
use std::io::{self, Write};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use hird_core::{ThreadKey, client::Client};
use hird_core::shell_layout::{self, ChatSplit};

use super::{selected_thread, string, write_frame};
use super::files::{self, FilesPipe};
use crate::{app::HirdApp, preview_controller};

pub(super) fn tools() -> Value {
    use hird_core::pane_view::{self, Tool};
    let mut tools = pane_view::BROWSER_LEADING_TOOLS.into_iter()
        .chain(pane_view::BROWSER_TRAILING_TOOLS)
        .chain([Tool::StopPage, Tool::BrowserMore])
        .map(|tool| {
            let (id, label, glyph) = tool.view();
            (id.to_owned(), json!({ "id": id, "label": label, "glyph": glyph, "shortcut": tool.shortcut() }))
        }).collect::<serde_json::Map<_, _>>();
    tools.insert("focusOrder".into(), json!(pane_view::browser_toolbar_focus_order().collect::<Vec<_>>()));
    tools.into()
}

#[cfg(feature = "preview")]
mod native;

#[derive(Default)]
pub(super) struct BrowserPipe {
    previous: Value,
    plan_markdown: super::markdown_view::MarkdownView,
    files: FilesPipe,
    terminals: [super::terminal::TerminalPipe; 2],
    #[cfg(feature = "preview")]
    native: native::Surfaces,
    /// The last `browserHost` state sent to an external host (Android).
    host_state: Value,
}

impl BrowserPipe {
    pub(super) fn update(
        &mut self,
        app: &mut HirdApp,
        shown: bool,
        wake: impl Fn() + Clone + Send + Sync + 'static,
        stdout: &mut impl Write,
    ) -> io::Result<Option<Duration>> {
        let thread = (!app.ui.settings)
            .then(|| selected_thread(app).cloned())
            .flatten();
        let split_chat_width = match (thread.as_ref(), app.ui.layout_size) {
            (Some(key), Some(viewport)) => fit_split(app, key, viewport.x),
            _ => None,
        };
        let visible = thread.as_ref().filter(|_| shown);
        app.browsers.retain_tab_switch(visible);
        if let Some(key) = visible.filter(|key| crate::terminal::unavailable(&app.client,key).is_none()) {
            app.browsers.terms.shells(&mut app.client, &key.target);
        }
        app.browsers.check_runtime(wake.clone());
        if app.browsers.poll_runtime() {
            app.ctx.request_repaint();
        }
        app.browsers.set_file_wake(wake.clone());
        let external_confirmation = app.browsers.external_confirmation.as_ref().map(|request| request.serial);
        let next = app.browsers.tick(&mut app.client, visible, Instant::now());

        #[cfg(feature = "preview")]
        let updates = self.native.pump(&mut app.browsers, &mut app.client, visible, wake.clone());
        if app.browsers.external_confirmation.as_ref().map(|request| request.serial) != external_confirmation {
            app.ctx.request_repaint();
        }
        #[cfg(feature = "preview")]
        let next = match (next, app.browsers.browser_retry(Instant::now())) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Agent browser calls (docs/11-preview.md#agents), on the calling thread's tabs.
        #[cfg(feature = "preview")]
        let agent = app.browser_agent.step(&mut app.client, &mut app.browsers, &mut self.native, Instant::now());
        #[cfg(not(feature = "preview"))]
        let agent = app.browser_agent.step(&mut app.client, &mut app.browsers, Instant::now());
        let mut next = match (next, agent) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };

        self.files.prepare(
            thread
                .as_ref()
                .and_then(|key| app.browsers.areas.get(key))
                .filter(|area| !area.chat),
            app.browsers.side_by_side,
            wake.clone(),
        )?;
        let mut current = self.view(&app.browsers, &app.client, thread.as_ref(), &app.ui.terminal);
        if let Some(k)=thread.as_ref(){ current["btw"]=crate::btw::view(app,k); }
        self.plan_markdown.select(thread.as_ref());
        if let Some(k)=thread.as_ref().filter(|k| crate::planning::active(app,k)) {
            let mut plan=crate::planning::view(app,k);
            if let Some(text)=plan["markdown"].as_str() {
                let id=hird_protocol::ItemId::new(format!("proposal:{}",plan["revision"]));
                plan["blocks"]=self.plan_markdown.blocks(&id,"plan",text,false,true);
            }
            current["plan"]=plan;
        }
        if let Some(tab) = thread.as_ref().and_then(|k| app.browsers.areas.get(k))
            .filter(|area| !area.chat)
            .and_then(|area| area.tabs.iter().find(|tab| tab.id == area.active))
            && let Some(doc) = tab.markdown.as_ref()
        {
            current["markdown"] = json!({"id": tab.id, "text": doc.text,
                "blocks": doc.blocks.iter().map(super::markdown_view::block).collect::<Vec<_>>()});
        }
        current["splitChatWidth"] = json!(split_chat_width);
        if app.preview_ui.demo_page {
            current["demoPage"] = json!(hird_core::pane_view::BROWSER_DEMO_PAGE);
        }
        if current != self.previous {
            write_frame(stdout, &json!({ "views": { "browser": current } }))?;
            self.previous = current;
        }
        if let Some(text) = app.browsers.terms.clipboard.take() {
            write_frame(stdout,&json!({"terminalCopy":text,"terminalNotice":"Copied by the terminal"}))?;
        }
        let terminal_theme = (app.ui.theme != crate::theme::ThemeChoice::System)
            .then(|| crate::terminal_ui::theme_of(&app.palette_for(&app.ctx)));
        for (index, pipe) in self.terminals.iter_mut().enumerate() {
            let panel = index == 1;
            let active = visible.and_then(|key| super::terminal::tabs::active(&app.browsers,key,panel));
            if let Some((_, id)) = active { app.browsers.terms.mark_shown(id); }
            let request_focus = active.is_some_and(|(_, id)| app.browsers.terms.focus == Some(id));
            let session = active.and_then(|(tab,id)| Some((tab,app.browsers.terms.get_mut(id)?)));
            pipe.surface(panel);
            pipe.sync_paste_prompt(visible.zip(session.as_ref()).and_then(|(key, (tab, session))| {
                Some((key, *tab, session.paste_confirm.as_deref()?))
            }));
            if let Some(wait) = pipe.update(session, terminal_theme, stdout)? {
                next = Some(next.map_or(wait, |existing| existing.min(wait)));
            }
            if request_focus && let Some((tab,_))=active {
                app.browsers.terms.focus = None;
                write_frame(stdout,&json!({"terminalFocus":{"tab":tab,"panel":panel}}))?;
            }
        }
        if std::mem::take(&mut app.browsers.terms.focus_composer) {
            write_frame(stdout,&json!({"terminalFocus":{"composer":true}}))?;
        }
        if let Some(message) = app.browsers.notice.take() {
            write_frame(stdout, &json!({ "error": message }))?;
        }

        #[cfg(feature = "preview")]
        self.native.write(updates, stdout)?;
        // The embedder's own browser host (Android, P380): what should run, and agent actions.
        if let Some(state) = app.browsers.external_view(visible)
            && state != self.host_state
        {
            write_frame(stdout, &json!({ "browserHost": state }))?;
            self.host_state = state;
        }
        for call in app.browsers.external.as_mut().map(|h| std::mem::take(&mut h.outbox)).unwrap_or_default() {
            write_frame(stdout, &json!({ "browserHostCall": call }))?;
        }
        Ok(if self.files.write(stdout)? { Some(Duration::ZERO) } else { next })
    }

    fn view(
        &self,
        browsers: &preview_controller::Browsers,
        client: &Client,
        thread: Option<&ThreadKey>,
        prefs: &hird_core::prefs::TerminalPrefs,
    ) -> Value {
        let reason = browsers.reason(client, thread);
        let area = thread.and_then(|thread| browsers.areas.get(thread));
        let attention = thread
            .filter(|_| area.is_some_and(|area| area.tabs_full_screen() && !area.chat))
            .map(|key| {
                let map = hird_core::attention::AttentionMap::compute(&client.state);
                let mark = hird_core::attention::display(&client.state, &map, key).mark;
                (browsers.chat_marked(client, &map, key), super::sidebar_view::tone(mark))
            });
        let chat_logo = thread
            .and_then(|key| client.state.provider_of(key))
            .and_then(|provider| crate::logos::for_kind(provider.kind.as_str()));
        let server_list = thread.zip(area).map(|(key, area)| {
            use hird_core::pane_view;
            let machine = client.state.target_name(&key.target);
            let folder = client.state.project_of(key).map(|project| project.folder.as_str())
                .or_else(|| client.state.summary(key).map(|summary| summary.cwd.as_str()));
            let ports = area.ports.iter().map(|port| {
                let server = pane_view::ServerView::new(port, folder);
                json!({ "title": server.title, "detail": server.detail, "url": server.url,
                    "anchor": server.anchor(), "accessibleName": server.accessible_label() })
            }).collect::<Vec<_>>();
            json!({ "heading": pane_view::servers_title(&machine), "addressHint": pane_view::ADDRESS_PROMPT,
                "empty": pane_view::no_servers(&machine), "start": pane_view::START_SERVER,
                "discovering": !area.ports_discovered, "error": area.ports_error, "ports": ports })
        });
        let mut state = json!({
            "thread": thread.map(ThreadKey::address),
            "chat": area.is_some_and(|a| a.chat),
            "chatMarked": attention.is_some_and(|(marked, _)| marked),
            "chatTone": attention.map(|(_, tone)| tone),
            "chatTitle": thread.and_then(|key| client.state.summary(key)).map(|s| &s.title),
            "chatLogo": chat_logo.map(|(logo, _)| crate::logos::source(logo).0),
            "chatLogoColor": chat_logo.and_then(|(_, color)| color).map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())),
            "serverList": server_list,
            "reason": reason,
            "host": thread.and_then(|key| client.browser_host(key)),
            "filesReason": files::reason(client, thread),
            "files": self.files.view(area, browsers.side_by_side),
            "external": reason.is_some() && thread.is_some_and(|k| preview_controller::supported(client, k)),
            "active": area.map(|area| area.active),
            "ratio": area.map(|area| area.ratio),
            "fullScreen": area.is_some_and(|area| area.tabs_full_screen()),
            "oneView": browsers.one_view,
            "conversation": hird_core::pane_view::CONVERSATION,
            "splitReason": hird_core::pane_view::SPLIT_NEEDS_ROOM,
            "tabSwitcher": thread.and_then(|thread| browsers.switch_tab_index(thread)).zip(area).map(|(index, area)| json!({
                "index": index,
                "tabs": std::iter::once("Chat").chain(area.tabs.iter().map(|tab| {
                    if !tab.title.is_empty() { tab.title.as_str() } else if !tab.display_address().is_empty() { tab.display_address() } else { "New tab" }
                })).collect::<Vec<_>>(),
            })),
            "tabs": area.map(|area| area.tabs.iter().map(|tab| json!({
                "id": tab.id, "url": tab.display_address(), "title": tab.title, "loading": tab.loading,
                "artifact": tab.artifact_name().is_some(),
                "localHtml": browsers.external.is_some() && tab.html_permissions().is_some(),
                "htmlToggles": tab.html_permissions().map(|permissions|
                    pane_view::HtmlPermissions::TOGGLES.map(|permission| permissions.toggle(permission))),
                "kind": files::kind(tab), "path": tab.kind.path(),
                "mark": tab.kind.path().and_then(|path| {
                    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                    area.tree.folders.get(dir)?.entries.iter().find(|e| e.name == name)?.git.as_ref()
                }),
                "back": tab.back, "forward": tab.forward, "error": tab.error,
                "surface": self.has_surface(tab.id),
                "agentLogo": tab.agent.as_deref().and_then(crate::logos::for_kind).map(|(logo, _)| crate::logos::source(logo).0),
                "agentLogoColor": tab.agent.as_deref().and_then(crate::logos::for_kind).and_then(|(_, color)| color)
                    .map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())),
            })).collect::<Vec<_>>()).unwrap_or_default(),
        });
        super::terminal::tabs::decorate(&mut state,browsers,client,thread,prefs);
        use hird_core::pane_view::{self, AddPaneRow, PaneChoice};
        let host = thread.and_then(|key| client.browser_host(key));
        let browser = state["reason"].as_str().map(str::to_owned).or_else(|| {
            host.filter(|host| !host.here).map(|_| pane_view::SWITCH_BROWSER_PC.into())
        });
        let shells = thread.and_then(|key| browsers.terms.shells.get(&key.target)).and_then(|shells| {
            match shells {
                crate::terminal::Shells::Ready(shells) => Some(shells.as_slice()),
                _ => None,
            }
        }).unwrap_or_default();
        let rows = pane_view::add_pane_rows(browser, state["filesReason"].as_str().map(str::to_owned),
            state["terminalReason"].as_str().map(str::to_owned), host, shells);
        state["addMenu"] = json!(rows.into_iter().map(|row| match row {
            AddPaneRow::Heading { id, label } => json!({ "id": id, "label": label, "type": "header" }),
            AddPaneRow::Item { id, label, choice, reason } => {
                let mut item = json!({ "id": id, "label": label, "disabled": reason });
                match choice {
                    PaneChoice::Browser => item["choice"] = json!("browser"),
                    PaneChoice::Files => item["choice"] = json!("files"),
                    PaneChoice::Terminal(shell) => {
                        item["choice"] = json!("terminal");
                        item["shell"] = json!(shell.map(|shell| shell.path));
                    }
                    PaneChoice::Host(device) => {
                        item["choice"] = json!("host");
                        item["device"] = json!(device);
                    }
                }
                item
            }
        }).collect::<Vec<_>>());
        state
    }

    fn has_surface(&self, id: u64) -> bool {
        #[cfg(feature = "preview")]
        return self.native.contains(id);
        #[cfg(not(feature = "preview"))]
        {
            let _ = id;
            false
        }
    }

    // Return true when the command may have changed browser view state.
    pub(super) fn command(
        &mut self,
        app: &mut HirdApp,
        shown: bool,
        command: &str,
        payload: &Value,
    ) -> Result<bool, String> {
        let id = payload["tab"].as_u64();
        let data = &payload["data"];
        if command == "terminal.ack" {
            return Ok(self.terminals[usize::from(payload["panel"]==true)].ack(payload["frame"].as_u64()));
        }
        // The external host's reports apply whatever thread is shown.
        if command == "browser.hostEvent" {
            app.browsers.external_event(payload);
            return Ok(true);
        }
        if command == "browser.hostResult" {
            app.browsers.external_result(&mut app.client, payload);
            return Ok(true);
        }
        if command == "browser.frameAck" {
            #[cfg(feature = "preview")]
            if let (Some(tab), Some(frame)) = (id, data["id"].as_u64()) {
                self.native.ack(tab, frame, data["retry"] == true);
            }
            return Ok(false);
        }
        // Completion for a menu, dialog or composition can arrive after switching threads.
        if command == "browser.input" {
            #[cfg(feature = "preview")]
            if let (Some(tab), Some(key)) = (
                id,
                ThreadKey::from_address(&hird_protocol::Address(
                    string(payload, "thread").to_owned(),
                )),
            ) {
                self.native.input(
                    &key,
                    tab,
                    data,
                    shown && !app.ui.settings && selected_thread(app) == Some(&key),
                )?;
            }
            return Ok(false);
        }
        let Some(thread) = selected_thread(app)
            .filter(|key| shown && !app.ui.settings && key.address().0 == string(payload, "thread"))
            .cloned()
        else {
            return Ok(false);
        };

        if command.starts_with("terminal.") {
            let pipe = &mut self.terminals[usize::from(payload["panel"]==true)];
            return super::terminal::tabs::command(pipe,app,&thread,id,command,payload);
        }
        if command.starts_with("files.") {
            return self.files.command(app, &thread, id, command, data, payload);
        }
        if matches!(command, "browser.new" | "browser.openExternal" | "browser.openExternalPrompt" | "browser.chat"
            | "browser.select" | "browser.navigate" | "browser.history" | "browser.close"
            | "browser.inspect" | "browser.external" | "browser.fullScreen" | "browser.htmlPermission")
        {
            app.client.browser_interaction(Some(&thread));
        }
        let browsers = &mut app.browsers;
        match command {
            "browser.hostSelect" => {
                let device = serde_json::from_value(payload["device"].clone()).map_err(|_| "Unknown browser device")?;
                app.client.select_browser_host(&thread, device);
            }
            "browser.new" => {
                browsers.new_tab(&app.client, &thread)?;
            }
            "browser.openExternalPrompt" => {
                app.ui.open_address = Some((thread.clone(), app.preview_ui.external_address.clone(), None));
            }
            "browser.openExternal" => {
                browsers.external_address(&mut app.client, &thread, string(payload, "url"))?;
            }
            "browser.fullScreen" => {
                browsers.set_full_screen(&thread, payload["fullScreen"] == true);
            }
            "browser.chat" => browsers.select_chat(&thread),
            "browser.switchTab" => match string(payload, "mode") {
                "cycle" => { browsers.cycle_tab(&thread); }
                "commit" => browsers.finish_tab_switch(&thread, true),
                "cancel" => browsers.finish_tab_switch(&thread, false),
                _ => return Ok(false),
            },
            "browser.ratio" => {
                if let Some(area) = browsers.areas.get_mut(&thread)
                    && let Some(ratio) = payload["ratio"].as_f64()
                {
                    area.ratio = ratio.clamp(0.15, 0.85) as f32;
                }
            }
            _ => {
                let Some(id) = id.filter(|id| {
                    browsers
                        .areas
                        .get(&thread)
                        .is_some_and(|area| area.tabs.iter().any(|tab| tab.id == *id))
                }) else {
                    return Ok(false);
                };
                match command {
                    "browser.close" => browsers.close(&thread, id),
                    // Back, forward, reload and stop, for an external host's tab.
                    "browser.history" => browsers.external_history(&thread, id, string(payload, "history"))?,
                    "browser.select" => browsers.select(&thread, id),
                    "browser.htmlLink" => {
                        if let Some(nav) = data["nav"].as_u64() {
                            browsers.external_html_link(&thread, id, nav, string(data, "url"));
                        }
                    }
                    "browser.htmlPermission" => {
                        let Ok(permission) = serde_json::from_value(data["permission"].clone()) else {
                            return Ok(false);
                        };
                        let Some(enabled) = data["enabled"].as_bool() else { return Ok(false) };
                        return Ok(browsers.set_html_permission(&thread, id, permission, enabled));
                    }

                    "browser.navigate" | "browser.external" | "browser.inspect"
                        if browsers.tab(&thread, id).is_none_or(|tab| tab.kind != crate::file_pane::TabKind::Browser) =>
                    {
                        return Ok(false);
                    }
                    "browser.navigate" => {
                        browsers.navigate(&mut app.client, &thread, id, string(data, "url"))?;
                        #[cfg(feature = "preview")]
                        if let Some(tab) = browsers.tab_mut(&thread, id) {
                            self.native
                                .send(id, hird_preview::wire::Action::Navigate(tab.url.clone()));
                        }
                    }
                    "browser.external" => browsers.external(&mut app.client, &thread, id)?,
                    "browser.inspect" => {
                        #[cfg(feature = "preview")]
                        if let Some(tab) = browsers.tab_mut(&thread, id) {
                            let name = if tab.title.is_empty() {
                                &tab.url
                            } else {
                                &tab.title
                            };
                            let target = app
                                .client
                                .state
                                .target(&thread.target)
                                .map_or(thread.target.as_str(), |target| {
                                    target.entry.name.as_str()
                                });
                            self.native.send(
                                id,
                                hird_preview::wire::Action::Inspect {
                                    title: format!("DevTools · {name} · {target}"),
                                    at: serde_json::from_value(data["at"].clone()).ok(),
                                },
                            );
                        }
                        return Ok(false);
                    }
                    _ => return Ok(false),
                }
            }
        }
        Ok(true)
    }
}

fn fit_split(app: &mut HirdApp, thread: &ThreadKey, width: f32) -> Option<f32> {
    let area = app.browsers.areas.get_mut(thread)?;
    if area.one_view {
        return None;
    }
    let sidebar = app.ui.sidebar.shown(width < hird_core::design::shell::SIDEBAR_INLINE_FROM);
    let map = hird_core::attention::AttentionMap::compute(&app.client.state);
    let related = hird_core::agents::context_panel(&app.client.state, &map, thread).is_some();
    let split = shell_layout::chat_split(width - sidebar, area.ratio, related);
    area.fit_tabs(split == ChatSplit::Tabs);
    match split {
        ChatSplit::Split { chat, .. } => Some(chat),
        ChatSplit::Tabs => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_browser_view_as_an_independent_pipe_update() {
        use crate::preview_controller::{BrowserArea, BrowserTab, Browsers};
        use hird_core::demo::{Scenario, threads};

        let (client, _hub) = crate::app::demo_client(Scenario::Fleet);
        let key = threads::orchestrator();
        let mut area = BrowserArea::default();
        let mut tab = BrowserTab::default();
        tab.id = 17;
        tab.title = "Preview".into();
        area.tabs.push(tab);
        area.active = 17;
        area.ratio = 0.42;
        area.full_screen = true;

        let browser = BrowserPipe::default();
        let mut browsers = Browsers::default();
        browsers.areas.insert(key.clone(), area);
        let state = browser.view(&browsers, &client, Some(&key), &Default::default());

        let mut pipe = Vec::new();
        write_frame(&mut pipe, &json!({ "views": { "browser": state } })).unwrap();
        assert_eq!(pipe.last(), Some(&b'\n'));
        let received: Value = serde_json::from_slice(&pipe).unwrap();
        let state = &received["views"]["browser"];
        assert_eq!(state["thread"], json!(key.address()));
        assert_eq!(state["active"], 17);
        assert_eq!(state["tabs"][0]["title"], "Preview");
        assert_eq!(state["fullScreen"], true);
        assert!(browser.view(&browsers, &client, None, &Default::default())["active"].is_null());

        browsers.select_chat(&key);
        let chat = browser.view(&browsers, &client, Some(&key), &Default::default());
        assert_eq!(chat["chat"], true);
        assert_eq!(chat["active"], 17);
        assert_eq!(chat["chatTitle"], client.state.summary(&key).unwrap().title);
        assert!(chat["chatLogo"].as_str().is_some_and(|logo| !logo.is_empty()));
        assert_eq!(chat["chatMarked"], false);
        browsers.set_full_screen(&key, false);
        let split = browser.view(&browsers, &client, Some(&key), &Default::default());
        assert_eq!(split["chat"], false);
        assert_eq!(split["active"], 17);
        assert_eq!(split["ratio"], state["ratio"]);
    }
}
