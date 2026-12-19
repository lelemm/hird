//! Window controller for Android.
//! Its view protocol carries view state and UI input independently of the hub protocol.
//!
//! The controller loop ([`serve`]) does not know its transport: commands arrive on a
//! [`Connection`] (fed by a pipe reader thread, or directly through a channel) and view frames
//! leave through any [`Write`], one JSON object per line. Android uses channels
//! (`crate::view_protocol`); the demo can use standard input and output.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use hird_core::agents::{PanelInput, agents_panel};
use hird_core::attachments::DraftRef;
use hird_core::attention::AttentionMap;
use hird_core::demo::{Scenario, Scene};
use hird_core::settings::Page;
use hird_core::state::Selection;
use hird_core::{ThreadKey, sidebar};
use hird_protocol::{Address, ItemId};

use crate::app::{Action, HirdApp};
use crate::theme::ThemeChoice;

mod agents;
mod browser;
mod composer;
pub(crate) use composer::TextUpdates;
mod dialogs;
mod desktops;
mod files;
mod header;
mod inbox;
mod markdown_view;
mod navigation;
mod pull_requests;
mod schedules;
mod settings;
pub(crate) mod sidebar_view;
mod transcript;
mod terminal;
pub(crate) mod thread_updates;
#[cfg(test)]
mod shell_tests;

/// Settings → Projects' flow edits a folder: what the folder picker writes into (P606).
pub(crate) fn settings_projects_editing_folder(app: &HirdApp) -> bool {
    settings::projects::editing_folder(app)
}

/// The folder picker's choice, into Settings → Projects' flow.
pub(crate) fn settings_projects_use_folder(app: &mut HirdApp, path: &str) {
    settings::projects::use_folder(app, path);
}
#[cfg(test)]
mod background_tests;

fn scenario_name(scenario: Scenario) -> &'static str {
    match scenario {
        Scenario::Fleet => "fleet",
        Scenario::Fresh => "fresh",
        Scenario::ToolShowcase => "tools",
    }
}

/// Serve a demo controller over standard input and output.
pub(super) fn stdio_main(scenario: Option<&str>, theme: Option<&str>) -> ExitCode {
    let scenario = match scenario {
        Some("fleet") => Scenario::Fleet,
        Some("fresh") => Scenario::Fresh,
        Some("tools") => Scenario::ToolShowcase,
        _ => {
            eprintln!("HIRD: expected a demo scenario (fleet, fresh or tools)");
            return ExitCode::FAILURE;
        }
    };
    let theme = match theme {
        Some("light") => ThemeChoice::Light,
        Some("system") => ThemeChoice::System,
        _ => ThemeChoice::Dark,
    };
    let launch = demo_launch(scenario, theme);
    let commands = Connection::new(io::BufReader::new(io::stdin()));
    match serve(launch, commands, io::stdout().lock(), false) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("HIRD view controller: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Build a window controller launch on a scripted demo hub.
pub(crate) fn demo_launch(scenario: Scenario, theme: ThemeChoice) -> crate::Launch {
    crate::Launch {
        demo: Some(scenario),
        theme,
        shots: None,
        host_windows: true,
        #[cfg(feature = "hub")]
        attach: None,
        #[cfg(feature = "hub")]
        desk_hubs: None,
        display: crate::display::DisplayState::default(),
        shell: crate::tray::Shell::new(),
        tray: false,
        updater: crate::updater::Updater::off("Offline demo"),
    }
}

pub(crate) enum Input {
    Command(Value),
    Wake,
    BrowserWake,
    Quit,
    Closed,
}

/// Where the controller's input arrives: UI commands from the transport, and its own wakes.
pub(crate) struct Connection {
    sender: mpsc::SyncSender<Input>,
    receiver: mpsc::Receiver<Input>,
    pub(crate) picture: crate::view_protocol::Picture,
    pub(crate) cast_picture: crate::view_protocol::Picture,
}

impl Connection {
    /// Fed directly: the transport sends [`Input::Command`] (and [`Input::Closed`] to end the
    /// loop) through [`Connection::sender`].
    pub(crate) fn channel() -> Self {
        let (sender, receiver) = mpsc::sync_channel(64);
        Self { sender, receiver, picture: Default::default(), cast_picture: Default::default() }
    }

    pub(crate) fn sender(&self) -> mpsc::SyncSender<Input> {
        self.sender.clone()
    }

    /// Fed by a reader thread: one JSON command per line of `input`; its end closes the loop.
    pub(crate) fn new(input: impl BufRead + Send + 'static) -> Self {
        let (sender, receiver) = mpsc::sync_channel(64);
        let stdin_sender = sender.clone();
        std::thread::spawn(move || {
            for line in input.lines() {
                let Ok(line) = line else { break };
                if let Ok(frame) = serde_json::from_str(&line)
                    && stdin_sender.send(Input::Command(frame)).is_err()
                {
                    return;
                }
            }
            let _ = stdin_sender.send(Input::Closed);
        });
        Self { sender, receiver, picture: Default::default(), cast_picture: Default::default() }
    }
}

/// Runs the window controller until the input closes or the window quits. Each view frame is
/// written to `stdout` as one line of JSON and flushed.
pub(crate) fn serve(launch: crate::Launch, commands: Connection, mut stdout: impl Write, startup_cache: bool) -> io::Result<()> {
    let Connection { sender, receiver, picture, cast_picture } = commands;
    let mut area = None;
    let mut drawing = None;
    let mut decoder: Option<(_, crate::desktop_frame::Decoder)> = None;
    let browser_dirty = Arc::new(AtomicBool::new(false));
    let wake_browser = {
        let sender = sender.clone();
        let dirty = browser_dirty.clone();
        move || {
            if !dirty.swap(true, Ordering::AcqRel) {
                let _ = sender.try_send(Input::BrowserWake);
            }
        }
    };
    let ctx = egui::Context::default();
    // An embedder opts in once it can tag a click with its originating startup frame.
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("disable-startup-cache"), !startup_cache));
    let deadline = Arc::new(Mutex::new(None::<Instant>));
    let repaint = deadline.clone();
    ctx.set_request_repaint_callback(move |request| {
        if let Some(at) = Instant::now().checked_add(request.delay)
            && let Ok(mut next) = repaint.lock()
            && next.is_none_or(|pending| at < pending)
        {
            *next = Some(at);
            let _ = sender.try_send(Input::Wake);
        }
    });
    let kind = hird_protocol::MessageClientKind::Android;
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("message-client-kind"), kind));
    let mut app = HirdApp::from_ctx(&ctx, launch);
    let mut pane_focus = std::collections::HashMap::new();
    app.display.first_frame();
    app.images.use_view_frames();
    app.browsers.host_error = Some("This build has no browser host".into());
    let mut previous = Map::new();
    let mut commander_reply = None;
    let mut composer_history: Option<Arc<[String]>> = None;
    let mut composer_history_loading = false;
    let mut selected_settings_target = None;
    let mut once = true;
    // In the background, what the notifications show as of the last frame (P620).
    let mut background_digest: Option<Value> = None;
    let mut paste_for: Option<String> = None;
    let mut insert = None;
    let mut paste_sequence = 0;
    let mut window_shown = false;
    let mut android_visible_thread = None;
    let mut system_theme = None;
    let mut visible_pr_rows = Vec::new();
    let mut agent_rows_visible = false;
    let mut next_pr_check = None;
    let mut selection_epoch = 0;
    // Typing reuses the sidebar (sidebar-typing): see `SidebarKey`.
    let mut typed = Typed::default();
    let mut sidebar_key: Option<SidebarKey> = None;
    let mut markdown = markdown_view::MarkdownView::default();
    let mut preview_markdown = markdown_view::MarkdownView::default();
    let mut browser = browser::BrowserPipe::default();
    browser.cast_slot(cast_picture);
    let mut refresh_browser = true;
    let mut browser_deadline = None;
    let result = (|| loop {
        let due = deadline
            .lock()
            .expect("repaint deadline")
            .is_some_and(|at| at <= Instant::now())
            || sidebar_view::search_deadline(&app).is_some_and(|at| at <= Instant::now())
            || composer::markdown_deadline(&app).is_some_and(|at| at <= Instant::now());
        if once || due {
            let frame_started = Instant::now();
            let by_command = std::mem::take(&mut once);
            let typed_only = std::mem::take(&mut typed) == Typed::Only && !due;
            refresh_browser = true;
            let mut next = deadline.lock().expect("repaint deadline");
            if next.is_some_and(|at| at <= Instant::now()) {
                *next = None;
            }
            drop(next);
            app.client.set_showing(presented_thread(&app, window_shown,
                android_visible_thread.as_ref()).into_iter().collect());
            let mut output = ctx.run_ui(
                egui::RawInput {
                    system_theme,
                    time: Some(app.started.elapsed().as_secs_f64()),
                    ..Default::default()
                },
                |ui| {
                    app.upkeep(ui.ctx());
                    if window_shown && !app.ui.settings && !visible_pr_rows.is_empty() && app.shots.is_none() {
                        app.client.forge_visible(&visible_pr_rows, app.now());
                        // Preserve the wake time across earlier repaints from unrelated work.
                        let now = Instant::now();
                        let at = *next_pr_check.get_or_insert(now);
                        let at = if at <= now {
                            now + Duration::from_secs(u64::try_from(hird_core::pr::VISIBLE_REFRESH_SECS).unwrap_or(300))
                        } else {
                            at
                        };
                        next_pr_check = Some(at);
                        ui.ctx().request_repaint_after(at.saturating_duration_since(now));
                    } else {
                        next_pr_check = None;
                    }
                    if window_shown && !app.ui.settings {
                        let now = app.now();
                        app.client.rate_limits_shown(now);
                        if let Some(key) = selected_thread(&app).cloned() {
                            app.tick_running_commands(ui.ctx(), &key);
                            if app.ui.platform == hird_core::input::Platform::Android
                                && let Some(wake) = hird_core::wake::sticky(&app.client.state, &key)
                                && let Some(seconds) = hird_core::wake::card(wake, now, app.zone).repaint_after
                            {
                                ui.ctx().request_repaint_after(Duration::from_secs(seconds));
                            }
                        }
                        if let Some(secs) = hird_core::limits::next_change(&app.client.state.rate_limits.accounts, now) {
                            ui.ctx().request_repaint_after(Duration::from_secs(u64::try_from(secs).unwrap_or(60)));
                        }
                    }
                },
            );
            if crate::desktop_ui::prepare_session(&mut app) && window_shown {
                desktops::present(&mut app, area, &ctx);
            } else {
                // A backgrounded activity may keep the same measured viewport
                // on resume. Retain that size while its selection survives.
                if app.client.desktops.selected.is_none() { area = None; }
                crate::desktop_ui::suspend(&mut app);
            }
            app.persist_prefs();
            if let Some(image) = app.images.take_viewer_frame() {
                write_frame(&mut stdout, &json!({ "imageViewer": image }))?;
            }
            output.textures_delta.clear();
            let mut window = None;
            for viewport in output.viewport_output.values() {
                for command in &viewport.commands {
                    match command {
                        egui::ViewportCommand::Close => {
                            app.close_thread_views();
                            write_frame(&mut stdout, &json!({ "window": "quit" }))?;
                            return Ok(());
                        }
                        egui::ViewportCommand::Visible(false) => window = Some("hide"),
                        egui::ViewportCommand::Visible(true) | egui::ViewportCommand::Focus => window = Some("show"),
                        _ => {}
                    }
                }
            }
            if let Some(window) = window {
                write_frame(&mut stdout, &json!({ "window": window }))?;
            }
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    write_frame(&mut stdout, &json!({ "copy": text }))?;
                }
            }
            for (_, event) in app.files.paste_events.drain(..) {
                if let egui::Event::Paste(text) = event
                    && let Some(key) = paste_for.take()
                {
                    paste_sequence += 1;
                    insert = Some((
                        key,
                        json!({ "id": paste_sequence.to_string(), "text": text }),
                    ));
                }
            }
            voice_insert(&mut app, &mut insert);
            let composer_key = app.open_composer().map(|draft| draft.store_key());
            if insert
                .as_ref()
                .is_some_and(|(key, _)| Some(key) != composer_key.as_ref())
            {
                insert = None;
            }
            settings::upkeep(&mut app, selected_settings_target.as_ref());
            dialogs::upkeep(&mut app);
            app.pump_demo();
            crate::btw::upkeep(&mut app,window_shown);
            crate::planning::upkeep(&mut app,window_shown);
            app.client.poll_create_pr();
            app.settle_clone_dialog();
            sidebar_view::upkeep_search(&mut app);
            if window_shown {
                composer::upkeep(&mut app);
            }
            crate::agents_ui::poll_dock_hover(&mut app, &ctx);
            if let Some(size) = app.ui.layout_size {
                let one_view = hird_core::shell_layout::one_view(size.x);
                app.browsers.one_view = one_view;
                if let Some(thread) = selected_thread(&app).cloned() {
                    let focused = pane_focus.get(&thread).copied().unwrap_or_default();
                    app.browsers.fit_window(&thread, one_view, focused);
                }
            }
            // Out of sight, a pass that no command asked for skips all view building when what
            // the notifications and the hub's entry show has not changed (P620), and when it
            // has changed builds only `shell` (Android's background observers read only `shell`,
            // never sidebar/transcript/composer/agents/settings) without writing the startup cache.
            // Compute AttentionMap at most once per background pass and reuse it for shell_view.
            let (bg_attention, digest) = if !window_shown && app.shell.hidden
                && app.client.state.hub.request_feed.is_some()
                && app.client.voice_call().is_none()
            {
                let attention = crate::sidebar_cache::attention(&app);
                let digest = notification_digest(&app, &attention);
                (Some(attention), digest)
            } else {
                (None, None)
            };
            let background_only = !by_command && digest.is_some();
            let unchanged = background_only && digest == background_digest;
            background_digest = digest;
            if background_only && !unchanged {
                let live_attention = (!app.startup_frame_pending()).then_some(bg_attention).flatten();
                let shell = app.with_startup(|app| {
                    if let Some(attention) = live_attention.as_ref() {
                        shell_view(app, attention, Some(&ctx))
                    } else {
                        let attention = crate::sidebar_cache::attention(app);
                        shell_view(app, &attention, Some(&ctx))
                    }
                });
                if previous.get("shell") != Some(&shell) {
                    let mut changes = Map::new();
                    changes.insert("shell".into(), shell.clone());
                    let mut frame = json!({ "views": changes });
                    if previous.is_empty() {
                        let mut design = hird_core::design::metrics();
                        design["logoPaints"] = crate::logos::paints_json();
                        frame["designMetrics"] = design;
                    }
                    write_frame(&mut stdout, &frame)?;
                    previous.insert("shell".into(), shell);
                    app.client.observe_frame(frame_started.elapsed());
                }
            } else if !unchanged {
            let key_now = SidebarKey::of(&app, selection_epoch);
            let reuse_sidebar = typed_only && key_now.is_some() && key_now == sidebar_key && previous.contains_key("sidebar");
            let mut current = app.with_startup(|app| {
                let mut current = view_with(
                    app,
                    !reuse_sidebar,
                    selected_settings_target.as_ref(),
                    insert.as_ref().map(|(_, v)| v),
                    selection_epoch,
                    &mut markdown,
                    &mut preview_markdown,
                    (window_shown && !app.ui.settings && agent_rows_visible && !app.startup_stale()).then_some(&ctx),
                );
                if app.ui.platform == hird_core::input::Platform::Android
                    && let Some(shell) = current.get_mut("shell")
                {
                    shell["palette"] = app.palette_for(&ctx).view_colors();
                }
                current
            });
            sidebar_key = key_now;
            app.save_startup(false);
            let mut changes: Map<String, Value> = current
                .iter()
                .filter(|(key, value)| previous.get(*key) != Some(*value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let history_loading = app.ui.composer_history_loading.is_some();
            if composer_history_loading != history_loading
                || composer_history.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &app.ui.composer_history))
            {
                composer_history_loading = history_loading;
                composer_history = Some(app.ui.composer_history.clone());
                let view = if composer_history_loading { Value::Null } else { json!(app.ui.composer_history.as_ref()) };
                changes.insert("composerMessageHistory".into(), view);
            }
            if current.get("shell").is_some_and(|shell| shell["startupStale"] == true)
                && let Some(view) = changes.get_mut("sidebar")
            {
                sidebar_view::startup_compact(view);
            }
            if previous.get("shell").is_some_and(|shell| shell["startupStale"] == true)
                && current.get("shell").is_some_and(|shell| shell["startupStale"] == false)
                && let Some(view) = changes.get_mut("sidebar")
                && let Some(old) = previous.get("sidebar")
            {
                sidebar_view::startup_diff(old, view);
            }
            if let Some(view) = changes.get_mut("transcript")
                && let Some(old) = previous.get("transcript")
            {
                transcript::diff(old, view);
            }
            if let Some(view) = changes.get_mut("transcriptPreview").filter(|view| view.is_object())
                && let Some(old) = previous.get("transcriptPreview")
            {
                transcript::diff(old, view);
            }
            if !changes.is_empty() || commander_reply.is_some() {
                let mut frame = json!({ "views": changes });
                if previous.is_empty() {
                    let mut design = hird_core::design::metrics();
                    design["logoPaints"] = crate::logos::paints_json();
                    frame["designMetrics"] = design;
                }
                if let Some(reply) = commander_reply.take() {
                    frame["commanderReply"] = reply;
                }
                write_frame(&mut stdout, &frame)?;
                if reuse_sidebar && let Some(sidebar) = previous.remove("sidebar") {
                    current.insert("sidebar".into(), sidebar);
                }
                previous = current;
                app.client.observe_frame(frame_started.elapsed());
            }
            }
        }
        let browser_woke = browser_dirty.swap(false, Ordering::AcqRel);
        if std::mem::take(&mut refresh_browser)
            || browser_woke
            || browser_deadline.is_some_and(|at| at <= Instant::now())
        {
            browser_deadline = browser
                .update(&mut app, window_shown, wake_browser.clone(), &mut stdout)?
                .and_then(|delay| Instant::now().checked_add(delay));
        }
        if window_shown && let Some(pointer) = app.client.desktops.take_pointer() {
            write_frame(&mut stdout, &json!({"desktopPointer": pointer}))?;
        }
        // The frame reader decodes all bands into one patch. JNI owns it until
        // the renderer draws and acknowledges the complete picture.
        if decoder.as_ref().is_some_and(|(stream, _)| Some(*stream) != app.client.desktops.stream) {
            decoder = None;
            picture.lock().expect("desktop tile").take();
        }
        if drawing != app.client.desktops.stream { drawing = None; }
        if window_shown && drawing.is_none() && let Some(tile) = app.client.desktops.take_frame() {
            drawing = Some(tile.0);
            let (_, reference) = decoder.get_or_insert_with(|| (tile.0, Default::default()));
            *picture.lock().expect("desktop tile") = Some((tile.0, tile.1, reference.clone()));
            write_frame(&mut stdout, &json!({"desktopTile": true}))?;
        }
        // A demo hub answers in place and has no waker: when the browser's requests (a folder,
        // a file, a diff) were answered just now, take another pass instead of waiting for input.
        if app.demo.is_some() && app.pump_demo() {
            once = true;
            continue;
        }
        let next = (*deadline.lock().expect("repaint deadline"))
            .into_iter()
            .chain(browser_deadline)
            .chain(sidebar_view::search_deadline(&app))
            .chain(composer::markdown_deadline(&app))
            .min();
        let input = match next {
            Some(at) => receiver.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => receiver
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match input {
            Ok(Input::Command(frame)) => {
                let command = string(&frame, "command");
                let payload = &frame["payload"];
                typed.saw(matches!(command, "composer.edit" | "composer.caret"));
                let stale = app.startup_frame_pending() || app.startup_loading() || frame["startupStale"] == true;
                if command == "sidebar.preview" {
                    if frame["startupStale"] == true && frame["startupRevision"].as_u64() == Some(app.startup_revision())
                        && let Some(key) = ThreadKey::from_address(&Address(string(payload, "id").to_owned()))
                    {
                        once |= app.preview_startup_thread(&key);
                    }
                    continue;
                }
                // The debug APK sends this offline-fixture lifecycle command before its
                // first frame (so the renderer quite correctly stamps it startupStale).
                // This exception is strictly local to the in-memory Android demo.
                let demo_fixture = matches!(command,"projectIcon.demoFixture"|"projectIcon.demoBrowser")
                    && app.demo.is_some() && app.ui.platform == hird_core::input::Platform::Android;
                let recovery = (command == "settings.action" && settings::hub_recovery_command_allowed(&app, payload))
                    || (command == "settings.close" && app.hub_recovery_action(&Action::Settings(false)));
                // Call notifications can arrive before the cached thread list is reconciled.
                // Only a live invitation or an exact running peer can bypass the stale UI gate.
                let live_call = crate::voice_call::live_command(&app, command, payload);
                if !demo_fixture && !recovery && !live_call && !hird_core::startup::frame_command_allowed(stale, frame["startupRevision"].as_u64(), app.startup_revision(), command) {
                    continue;
                }
                if command == "shell.threadVisible" {
                    android_visible_thread = optional_string(payload, "id").and_then(|id| key(&app, id));
                    once = true;
                    continue;
                }
                if command == "shell.startupSurface" {
                    app.startup_surface(payload["chat"] == true);
                    once = true;
                    continue;
                }
                if command == "commander.pick" && let Some(request) = payload["request"].as_u64() {
                    let action = navigation::command(&mut app, &ctx, command, payload).map_err(io::Error::other)?;
                    commander_reply = Some(json!({ "request": request, "action": action }));
                    once = true;
                    continue;
                }
                if command == "shell.viewport" {
                    if let (Some(width), Some(height)) = (payload["width"].as_f64(), payload["height"].as_f64())
                        && (0.0..100_000.0).contains(&width) && (0.0..100_000.0).contains(&height)
                    {
                        app.ui.layout_size = Some(egui::vec2(width as f32, height as f32));
                        once = true;
                    }
                    continue;
                }
                if command == "shell.paneFocus" {
                    use crate::preview_controller::ViewFocus;
                    if !app.browsers.one_view && let Some(thread) = selected_thread(&app).cloned() {
                        let focus = match string(payload, "surface") {
                            "pane" => Some(ViewFocus::Pane),
                            "conversation" => Some(ViewFocus::Conversation),
                            "terminal" => app.browsers.terms.panel(&thread).filter(|panel| panel.open)
                                .map(|panel| ViewFocus::TerminalPanel(panel.active)),
                            _ => None,
                        };
                        if let Some(focus) = focus { pane_focus.insert(thread, focus); }
                    }
                    continue;
                }
                if command == "shell.browserInteraction" {
                    let id = optional_string(payload, "threadId");
                    let key = id.and_then(|id| key(&app, id));
                    if id.is_none() || key.is_some() {
                        app.client.browser_interaction(key.as_ref());
                    }
                    continue;
                }
                if command == "shell.systemTheme" {
                    system_theme = Some(if payload["light"] == true { egui::Theme::Light } else { egui::Theme::Dark });
                    once = true;
                    continue;
                }
                if command.starts_with("desktop.") {
                    if window_shown && app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
                        if command == "desktop.ack" && drawing.is_some()
                            && payload["stream"] == json!(drawing) && payload["id"] == json!(app.client.desktops.selected)
                        {
                            if let Some(stream) = drawing.take() { app.client.desktop_ack(stream); }
                        } else {
                            once |= desktops::command(&mut app, command, payload, &mut area);
                        }
                    }
                    continue;
                }
                if command == "browser.castInvalid" {
                    if let Ok(stream) = serde_json::from_value(payload["stream"].clone()) {
                        app.client.target_pictures_failed(stream);
                    }
                    continue;
                }
                if command.starts_with("browser.") || command.starts_with("files.") || command.starts_with("terminal.") {
                    match browser.command(&mut app, window_shown, command, payload) {
                        Ok(changed) => {
                            refresh_browser |= changed;
                            once |= changed && matches!(command, "browser.targetBrowserPair" | "files.add" | "files.mode" | "terminal.add" | "terminal.pasteDecision" | "terminal.panelHeight");
                        }
                        Err(message) => write_frame(&mut stdout, &json!({ "error": hird_core::client::notice_sentence(&message) }))?,
                    }
                    continue;
                }
                if command == "shell.visible" {
                    window_shown = payload["shown"] == true;
                    if !window_shown {
                        visible_pr_rows.clear();
                        agent_rows_visible = false;
                        crate::agents_ui::dock_hover(&mut app, &ctx, false, None);
                    }
                }
                if command == "shell.visibleRequests" {
                    if let Ok(mut cards) = serde_json::from_value::<Vec<hird_protocol::attach::RequestLocation>>(payload["cards"].clone()) {
                        // The inbox dialog over the shell is seen while the window is (P418).
                        if window_shown
                            && let Some((target, request)) = &app.ui.inbox_dialog
                            && app.client.state.inbox.request(target, request).is_some_and(|r| r.state == hird_protocol::RequestState::Pending)
                        {
                            cards.push(hird_protocol::attach::RequestLocation::inbox(target.clone(), request.clone()));
                        }
                        app.client.set_visible_requests(cards);
                    }
                    continue;
                }
                if command == "shell.prVisible" {
                    agent_rows_visible = payload["agentsVisible"] == true;
                    visible_pr_rows = payload["ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter_map(|id| key(&app, id))
                        .collect();
                    once = true;
                    continue;
                }
                if command == "composer.action"
                    && matches!(string(payload, "id"), "paste" | "largeText")
                {
                    paste_for = Some(string(payload, "key").to_owned());
                }
                if command == "composer.edit" {
                    insert = None;
                }
                if command == "sidebar.search" {
                    app.client.browser_interaction(None);
                }
                let had_selection = !app.ui.list_sel.is_empty();
                if let Err(message) = dispatch(
                    &mut app,
                    &ctx,
                    &mut selected_settings_target,
                    command,
                    payload,
                ) {
                    write_frame(&mut stdout, &json!({ "error": hird_core::client::notice_sentence(&message) }))?;
                }
                if command != "sidebar.selection" && had_selection && app.ui.list_sel.is_empty() {
                    selection_epoch += 1;
                }
                // Read the new state before the next command, keeping sends and selection
                // changes in their original order. Dictation audio (ten commands a second)
                // changes no view: it goes to the link at once, and the words come back as
                // link events, which wake the loop themselves (P618).
                if command != "composer.voiceAudio" {
                    once = true;
                }
            }
            Ok(Input::Wake | Input::BrowserWake) | Err(mpsc::RecvTimeoutError::Timeout) => typed.saw(false),
            Ok(Input::Quit) => {
                app.close_thread_views();
                return Ok(());
            }
            Ok(Input::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    })();
    app.client.flush_drafts();
    app.keep_device_drafts(true);
    app.finish_startup();
    result
}

/// Dictated words (docs/plan/voice.md): into the open composer at its caret, through the same
/// one-shot `insert` as a paste (one at a time: the next waits until the renderer has taken
/// this one); a composer that is not open gets them at the end of its draft.
fn voice_insert(app: &mut HirdApp, insert: &mut Option<(String, Value)>) {
    let open = app.open_composer();
    for key in crate::voice::settle_elsewhere(app, open.as_ref()) {
        app.apply(vec![Action::DraftEdited(key)]);
    }
    if insert.is_none() && let Some(key) = &open {
        let store = key.store_key();
        let text = app.client.draft(key).map(|d| d.text.clone()).unwrap_or_default();
        let before = app.ui.view_skills.before_caret(&store, &text).to_owned();
        if let Some(words) = crate::voice::take_for(app, key, &before) {
            let id = crate::voice::insert_id(app);
            *insert = Some((store, json!({ "id": id, "text": words })));
        }
    }
}

/// What a controller in the background shows outside its views (P620): the request
/// notifications, the "N need you" count, an incoming agent call, the voice call, and the hub's
/// entry in the hub list. `None` when it cannot be told this way — no request list from the
/// hub (the notifications then read the list's rows), or a voice call going on — and every
/// pass builds the views as in the foreground.
fn notification_digest(app: &HirdApp, attention: &AttentionMap) -> Option<Value> {
    let state = &app.client.state;
    let feed = state.hub.request_feed.as_ref()?;
    // A call going on changes its view on every word. A finished or refused one only keeps
    // its last view for the composer: part of the digest, not a reason to build every pass.
    if app.client.voice_call().is_some() {
        return None;
    }
    let call = crate::voice_call::shell_view(app);
    Some(json!([
        call, feed.revision, state.hub.activity, app.needs_count(attention, app.now()), app.client.incoming_agent_call, app.ui.tray_on_close,
        state.hub.attached, state.hub.build, state.hub.hub_id, state.hub.host_name, state.hub.last_error,
        state.hub.diagnostic_telemetry, state.hub.diagnostic_request, app.diagnostic_events().last(),
        state.hub.offer_recovery, app.hub_unreachable(), state.hub.moved_from, state.hub.moved.as_ref().map(|m| (&m.hub_id, &m.address)),
        app.client.finished.back().map(|n| (n.id, n.at_ms)),
        // The phone's Updates merges every hub's, hidden ones too (updates-gist).
        thread_updates::view(app, &attention),
    ]))
}

fn write_frame(stdout: &mut impl Write, frame: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *stdout, frame)?;
    writeln!(stdout)?;
    stdout.flush()
}

fn presented_thread(app: &HirdApp, shown: bool, android_visible: Option<&ThreadKey>) -> Option<ThreadKey> {
    if !shown || app.ui.settings || app.startup_frame_pending() || app.startup_loading() { return None; }
    selected_thread(app).filter(|key| {
        app.browsers.chat_visible(key) && (app.ui.platform != hird_core::input::Platform::Android
            || android_visible == Some(*key))
    }).cloned()
}

#[cfg(test)]
#[test]
fn android_marks_the_thread_showing_only_after_the_fresh_chat_is_presented() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let selected = selected_thread(&app).unwrap().clone();
    assert!(presented_thread(&app, true, None).is_none(), "compact list");
    assert!(presented_thread(&app, false, Some(&selected)).is_none(), "background activity");
    assert_eq!(presented_thread(&app, true, Some(&selected)), Some(selected.clone()));
    app.ui.settings = true;
    assert!(presented_thread(&app, true, Some(&selected)).is_none(), "settings over chat");
}

#[cfg(test)]
#[test]
fn android_navigation_does_not_carry_composer_focus_to_a_thread() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let selected = selected_thread(&app).unwrap().clone();
    app.ui.focus_composer = true;
    app.apply(vec![Action::Open(selected), Action::TypeHere]);
    assert!(!app.ui.focus_composer, "navigation discards the old focus request and does not create another");
}

fn shell_view(app: &HirdApp, attention: &AttentionMap, palette_ctx: Option<&egui::Context>) -> Value {
    let state = &app.client.state;
    let footer = sidebar::hub_footer(state);
    let fresh =
        hird_core::first_run::is_first_run(state) && matches!(state.selection, Selection::None);
    // Where the hub runs (P435): the first-run page, before any connection.
    #[cfg(feature = "hub")]
    let choosing_hub = app.choosing_hub() && !app.ui.settings;
    #[cfg(not(feature = "hub"))]
    let choosing_hub = false;
    let back = navigation::places(app, false);
    let forward = navigation::places(app, true);
    let needs = app.needs_count(attention, app.now());
    let sidebar_navigation: Vec<_> = hird_core::sidebar::navigation_entries(!back.is_empty(), !forward.is_empty(), needs)
        .into_iter().map(|entry| json!({
            "id": entry.id, "label": entry.label,
            "disabled": (!entry.enabled).then_some(""),
            "trailing": app.ui.bindings.label(entry.command),
        })).collect();
    let offers = app.update_offers();
    let daemons = hird_core::update::daemon_offers(state);
    let mut shell = json!({
        "settings": app.ui.settings,
        "startupStale": app.startup_stale(),
        "startupChat": app.startup_chat(),
        "startupLoading": app.startup_loading(),
        "startupReady": app.startup_ready(),
        "startupRevision": app.startup_revision(),
        "focusSearch": app.ui.focus_search,
        "demo": app.demo.is_some(), "trayOnClose": app.ui.tray_on_close,
        "scenes": Scene::ALL.into_iter().enumerate().map(|(id, s)| json!({ "id": id, "label": s.label() })).collect::<Vec<_>>(),
        "firstRun": fresh || choosing_hub || app.hub_recovery().is_some() || matches!(state.hub.outcome, hird_core::state::HelloOutcome::WindowOutdated { .. } | hird_core::state::HelloOutcome::HubOutdated { .. }),
        "scenario": scenario_name(app.scenario),
        // `build` is this controller's; `hub.build` the hub's, once its hello answered or refused,
        // and `hub.mismatch` says they differ (the phone offers the hub's app, docs/14-android.md).
        "build": crate::BUILD,
        "updates": { "ui": offers.ui, "hubs": offers.hubs, "daemons": daemons },
        "hub": {
            "reachable": footer.reachable, "up": footer.up, "down": footer.down,
            "attached": state.hub.attached, "unreachable": app.hub_unreachable(),
            "offerRecovery": state.hub.offer_recovery || matches!(state.hub.outcome, hird_core::state::HelloOutcome::Rejected(_)),
            "diagnosticTelemetry": state.hub.diagnostic_telemetry,
            "diagnosticRequest": state.hub.diagnostic_request,
            "diagnosticEvents": app.diagnostic_events(),
            "error": state.hub.last_error,
            "movedFrom": state.hub.moved_from,
            "hubKind": state.hub.hub_kind,
            "build": state.hub.build,
            // Which hub this is (docs/14-android.md#several-hubs): its stable id and machine
            // name from `hub/hello` (null from an older hub), and the address dialled.
            "id": state.hub.hub_id, "name": state.hub.host_name, "address": app.hub_address(),
            "mismatch": matches!(state.hub.outcome, hird_core::state::HelloOutcome::HubOutdated { .. } | hird_core::state::HelloOutcome::WindowOutdated { .. }),
            // A phone newer than the PC: Update HIRD on <pc>, and how it stands (P403).
            "pcUpdate": settings::host_update_row(app),
            // The hub moved (`hub/moved`, docs/15-hub-transfer.md): where it is now; null until
            // then. The phone restarts that hub's controller there; the desktop follows itself.
            // No address (no Tailscale where the hub went): null, the phone cannot follow yet.
            "movedTo": state.hub.moved.as_ref().filter(|m| !m.address.is_empty()).map(|m| json!({ "hubId": m.hub_id, "address": m.address, "hostName": m.host_name })),
        },
        // The desktop's saved hubs (P412): the badge (only with more than one), the drop-down's
        // rows, and Start the hub here again. Absent on the phone, which keeps its own list.
        "hubs": hubs_view(app),
        "dialog": dialogs::view(app),
        // External dialogs without a thread (P418): Needs you's rows, and the one shown.
        "inbox": inbox::rows(app),
        "inboxDialog": inbox::view(app),
        "canBack": !back.is_empty(), "canForward": !forward.is_empty(),
        "back": back, "forward": forward, "sidebarNavigation": sidebar_navigation,
        "incomingAgentCall": app.client.incoming_agent_call,
        "voiceCall": crate::voice_call::shell_view(app),
        "activity": state.hub.activity.map(|counts| {
            if app.client.background() { counts } else { sidebar::activity_counts(state, attention) }
        }),
        "needs": needs, "trayTooltip": hird_core::display::tray_tooltip(needs),
        "dismissStatusLabel": hird_core::shell_layout::DISMISS_NOTICE,
        "status": app.client.window_notice().map(|e| json!({ "id": e.id, "text": e.text, "tone": e.tone.as_str() })),
        "stoppedWsl": if app.ui.settings { vec![] } else {
            let composer_target = selected_thread(app).filter(|key| app.browsers.chat_visible(key)).map(|key| &key.target);
            let android = app.ui.platform == hird_core::input::Platform::Android;
            app.client.floating_stopped_wsl_notices(if android { None } else { composer_target })
                .map(|(target, notice)| json!({
                    "id": target, "label": notice, "start": hird_core::header::START_STOPPED_TARGET,
                    "inComposer": android && composer_target == Some(&target),
                })).collect::<Vec<_>>()
        },
        "theme": app.ui.theme.id(),
        "customPalette": (app.ui.theme == ThemeChoice::Custom).then(|| app.ui.themes.current()).flatten()
            .map(|t| crate::theme::Palette::custom(t).view_colors()),
        "fontScale": app.ui.font_size / crate::theme::size::UI,
        "fonts": app.fonts.native,
        "commander": navigation::command_view(app),
    });
    if app.ui.platform == hird_core::input::Platform::Android {
        shell["touchCommands"] = json!(navigation::android_touch_commands(app));
        shell["publicNotices"] = json!(app.client.window_notice().into_iter().map(|notice| json!({
            "id": format!("status:{}", notice.id),
            "fallback": { "summary": notice.text, "state": "" },
            "tone": notice.tone.as_str(),
            "actions": [sidebar_view::action(&public_notice_action(notice), hird_core::shell_layout::DISMISS_NOTICE, true)],
        })).collect::<Vec<_>>());
        if let Some(ctx) = palette_ctx {
            shell["palette"] = app.palette_for(ctx).view_colors();
        }
    }
    // Request feeds are opt-in (`shell.requestFeed`).
    if let Some(feed) = &state.hub.request_feed {
        shell["requests"] = requests_view(feed);
    }
    // "Tell me when it finishes" (P629): only a client on the request feed receives them.
    if !app.client.finished.is_empty() {
        shell["finished"] = finished_view(&app.client.finished);
    }
    // Move to Tailscale's run (the phone follows it, owner 2026-12-18): one notification when a
    // run ends while the app is attached (Notifier.kt).
    if let Some(run) = &state.tailnet.run {
        let over = hird_core::tailnet_wizard::end_notice(run);
        shell["tailnetMove"] = json!({
            "key": run.op_id, "over": over.is_some(),
            "title": over.as_ref().map(|o| &o.1), "text": over.as_ref().map(|o| &o.2),
        });
    }
    if let (Some(shell), Value::Object(header)) =
        (shell.as_object_mut(), header::fields(app, attention))
    {
        shell.extend(header);
    }
    shell
}

/// What the sidebar view was built from, for a pass that only typing asked for
/// (sidebar-typing): typing changes a draft through `mutate_non_sidebar`, so the state's
/// sidebar revision stays; ages are shown to the minute. Any other command, a hub event
/// (a wake), or a timer builds the sidebar again. `None` while the startup mirror is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SidebarKey {
    revision: (u64, u64),
    minute: i64,
    selection_epoch: u64,
}

impl SidebarKey {
    fn of(app: &HirdApp, selection_epoch: u64) -> Option<Self> {
        if app.startup_frame_pending() || app.startup_loading() || app.startup_stale() {
            return None;
        }
        Some(Self { revision: app.client.state.sidebar_revision(), minute: app.now().div_euclid(60), selection_epoch })
    }
}

/// The inputs since the last pass: none, only typing in a composer, or anything else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Typed {
    #[default]
    None,
    Only,
    Other,
}

impl Typed {
    fn saw(&mut self, typing: bool) {
        *self = match (*self, typing) {
            (Typed::Other, _) | (_, false) => Typed::Other,
            _ => Typed::Only,
        };
    }
}

fn view(
    app: &HirdApp,
    settings_target: Option<&hird_protocol::TargetId>,
    insert: Option<&Value>,
    selection_epoch: u64,
    markdown: &mut markdown_view::MarkdownView,
    preview_markdown: &mut markdown_view::MarkdownView,
    agent_ages_ctx: Option<&egui::Context>,
) -> Map<String, Value> {
    view_with(app, true, settings_target, insert, selection_epoch, markdown, preview_markdown, agent_ages_ctx)
}

/// [`view`], leaving out `sidebar` when `build_sidebar` is false (the last one still holds).
#[allow(clippy::too_many_arguments)]
fn view_with(
    app: &HirdApp,
    build_sidebar: bool,
    settings_target: Option<&hird_protocol::TargetId>,
    insert: Option<&Value>,
    selection_epoch: u64,
    markdown: &mut markdown_view::MarkdownView,
    preview_markdown: &mut markdown_view::MarkdownView,
    agent_ages_ctx: Option<&egui::Context>,
) -> Map<String, Value> {
    let attention = crate::sidebar_cache::attention(app);
    let shell = shell_view(app, &attention, None);
    let mut views = Map::from_iter([
        ("shell".into(), shell),
        ("paneSizing".into(), json!({
            "sidebarCollapsed": app.ui.sidebar.collapsed,
            "sidebarWidth": app.ui.sidebar.width,
            "dockWidth": app.ui.agents_width,
            "chatAlignment": app.ui.chat_alignment.id(),
            "chatWidth": match app.ui.chat_width {
                hird_core::shell_layout::ChatWidth::Points(width) => Some(width),
                hird_core::shell_layout::ChatWidth::Full => None,
            },
        })),
        ("captionUpdate".into(), caption_update(app.updater.caption())),
        ("captionLayout".into(), json!(app.ui.layout_size.map(|size| hird_core::shell_layout::caption(
            size.x, true, app.updater.caption().is_some(), !app.ui.settings && selected_thread(app).is_some(),
        )))),
        ("shortcuts".into(), json!(navigation::shortcuts(app))),
        ("transcript".into(), transcript::view(app, &attention, markdown)),
        ("transcriptPreview".into(), transcript::preview(app, &attention, preview_markdown)),
        ("composer".into(), composer::view(app, &attention, insert)),
        ("agents".into(), agents::view(app, &attention, agent_ages_ctx)),
        ("threadUpdates".into(), thread_updates::view(app, &attention)),
        ("settings".into(), settings::view(app, settings_target)),
    ]);
    if build_sidebar {
        views.insert("sidebar".into(), sidebar_view::view(app, &attention, selection_epoch));
    }
    views
}

/// The threads the user asked about that finished (`shell.finished`, P629), newest last: each
/// shown once by its `key`. It names the thread and its state only.
fn finished_view(notices: &std::collections::VecDeque<hird_protocol::attach::FinishedNotice>) -> Value {
    json!(notices.iter().map(|n| json!({
        "key": format!("{}-{}", n.at_ms, n.id),
        "threadId": ThreadKey::new(n.target.clone(), n.thread_id.clone()).address(),
        "title": n.title,
        "state": finished_state_word(&n.state),
        "target": n.target_name,
        "at": n.at_ms,
    })).collect::<Vec<_>>())
}

/// The state a finished thread ended in, as its notification reads it.
fn finished_state_word(state: &hird_protocol::ThreadState) -> &'static str {
    match state {
        hird_protocol::ThreadState::Failed => "Failed",
        hird_protocol::ThreadState::Stopped => "Stopped",
        _ => "Done",
    }
}

/// The hub's request reminder as a list (`shell.requests`): exactly the unseen requests the
/// desktop reminder counts, oldest first, with Allow once and Deny only where the toast offers
/// them. `threadId` is the thread's address (`target/thread`), as everywhere in the frames.
fn requests_view(feed: &hird_protocol::attach::RequestFeed) -> Value {
    let items: Vec<Value> = feed.items.iter().map(|i| {
        let address = ThreadKey::new(i.location.target.clone(), i.location.thread_id.clone()).address();
        let decisions = if i.decisions.is_some() {
            json!([{ "id": "allow", "label": "Allow once" }, { "id": "deny", "label": "Deny" }])
        } else {
            json!([])
        };
        let mut actions = vec![sidebar_view::action("open", "Open", true)];
        if i.decisions.is_some() {
            actions.extend([
                sidebar_view::action("allow", "Allow once", true),
                sidebar_view::action("deny", "Deny", true),
            ]);
        }
        json!({
            "id": format!("{address}:{}", i.location.request_id),
            "fallback": { "summary": i.title, "state": "Waiting for you" },
            "actions": actions,
            "threadId": address.as_str(), "requestId": i.location.request_id, "itemId": i.item_id,
            "workerTitle": i.worker, "kind": i.kind, "title": i.title,
            "detail": format!("{} · {} · {}", i.worker, i.kind, i.title),
            "decisions": decisions, "createdAt": i.created_ms,
        })
    }).collect();
    json!({ "revision": feed.revision, "items": items })
}

/// The feed entry a `shell.requestAction` / `shell.requestOpen` names.
fn feed_location(payload: &Value) -> Option<hird_protocol::attach::RequestLocation> {
    let key = ThreadKey::from_address(&Address(string(payload, "threadId").to_owned()))?;
    let request = string(payload, "requestId");
    (!request.is_empty()).then(|| hird_protocol::attach::RequestLocation {
        target: key.target, thread_id: key.thread, request_id: request.into(),
    })
}

fn caption_update(caption: Option<crate::updater::Caption>) -> Value {
    use crate::updater::CaptionAction;
    let Some(caption) = caption else { return Value::Null };
    let action = match caption.action {
        Some(CaptionAction::Download) => Some("download"),
        Some(CaptionAction::Install) => Some("install"),
        None => None,
    };
    json!({ "tooltip": caption.tooltip, "action": action, "progress": caption.progress })
}

#[cfg(test)]
#[test]
fn caption_update_tracks_the_shared_update_phases() {
    use crate::updater::{Found, Phase};
    use hird_core::update::{Manifest, Pending};

    let manifest = Manifest::parse(include_str!("../../../scripts/testdata/manifest.sample.json")).unwrap();
    let found = Found { installer_url: manifest.installer().unwrap().url.clone(), manifest };
    assert!(caption_update(Phase::Idle.caption()).is_null());
    assert_eq!(caption_update(Phase::Available(found.clone()).caption())["action"], "download");

    let progress = caption_update(Phase::Downloading { source: crate::updater::DownloadSource::Latest(found.clone()), done: 3, total: 4 }.caption());
    assert!(progress["action"].is_null());
    assert_eq!(progress["progress"], 0.75);
    assert_eq!(progress["tooltip"], "Downloading HIRD 0.1.0+1005 · 75%");

    let failed = caption_update(Phase::Failed { source: crate::updater::DownloadSource::Latest(found), message: "connection closed".into() }.caption());
    assert_eq!(failed["action"], "download");
    assert!(failed["tooltip"].as_str().unwrap().contains("Try again"));

    let pending = Pending {
        build: 1005, version: "0.1.0+1005".into(), path: "setup.exe".into(), sha256: String::new(), size: 0, attempted: false,
    };
    let ready = caption_update(Phase::Ready(pending).caption());
    assert_eq!(ready["action"], "install");
    assert!(ready["tooltip"].as_str().unwrap().contains("Restart to update"));
}

#[cfg(test)]
#[test]
fn a_pill_move_updates_the_window_preference_and_agents_view() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    for (input, expected) in [(-1.0, 0.0), (0.25, 0.25), (2.0, 1.0)] {
        dispatch(&mut app, &ctx, &mut None, "agents.movePill", &json!({ "fraction": input })).unwrap();
        assert_eq!(app.ui.prefs().pill_position, expected);
        let map = AttentionMap::compute(&app.client.state);
        assert_eq!(agents::view(&app, &map, None)["pillPosition"], json!(expected));
    }
}

#[cfg(test)]
#[test]
fn a_generic_dismiss_button_cannot_dismiss_an_updated_notice() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    app.client.notice("Update is in progress.");
    let frame = |app: &HirdApp| {
        let mut md = markdown_view::MarkdownView::default();
        let mut preview = markdown_view::MarkdownView::default();
        view(app, None, None, 0, &mut md, &mut preview, None)["shell"]["publicNotices"][0].clone()
    };
    let click = |app: &mut HirdApp, notice: &Value| dispatch(app, &ctx, &mut None, "shell.noticeAction", &json!({
        "id": notice["id"], "action": notice["actions"][0]["id"],
    }));
    let earlier = frame(&app);
    app.client.errors.last_mut().unwrap().text = "Update failed.".into();
    let current = frame(&app);
    assert_eq!(earlier["id"], current["id"]);
    assert_ne!(earlier["actions"][0]["id"], current["actions"][0]["id"]);
    assert!(click(&mut app, &earlier).is_err());
    assert_eq!(app.client.window_notice().unwrap().text, "Update failed.");
    click(&mut app, &current).unwrap();
    assert_ne!(frame(&app)["id"], current["id"]);
}

/// The owner's bug (docs/17-updates.md rule 3): a phone older than its hub was refused, kept a
/// detached client without the hub's build, and its shell said only "a different build" with
/// no way to update. The refused client keeps the build, so the phone's card offers it.
#[cfg(test)]
#[test]
fn a_refused_older_client_still_reports_the_hubs_build() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.client = crate::app::refused_client("The hub on desk is a different HIRD build.".into(), Some("0.1.0+1100".into()), true);
    let mut md = markdown_view::MarkdownView::default();
    let mut preview = markdown_view::MarkdownView::default();
    let frame = view(&app, None, None, 0, &mut md, &mut preview, None);
    let shell = &frame["shell"];
    assert_eq!(shell["hub"]["build"], "0.1.0+1100");
    assert_eq!(shell["hub"]["mismatch"], true);
    assert_eq!(shell["firstRun"], true, "the update page covers the window");
}

#[cfg(test)]
#[test]
fn incoming_actions_require_a_live_invite_and_identical_refusals_have_distinct_attempts() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let mut offer = json!({"key":"thread:box/thread", "sdpOffer":"offer", "incomingCallId":"invite"});
    let start = "shell.voiceCallStart";
    app.client.incoming_agent_call = Some(json!({"id":"invite","threadId":"box/thread"}));
    assert!(crate::voice_call::live_command(&app, start, &offer));
    assert!(!crate::voice_call::live_command(&app, start, &json!({"key":"thread:box/thread"})));
    assert!(!crate::voice_call::live_command(&app, "shell.answerAgentCall", &json!({"id":"old"})));
    app.client.incoming_agent_call = None;
    assert!(!crate::voice_call::live_command(&app, start, &offer));
    for id in ["first", "second"] {
        offer["attemptId"] = json!(id);
        dispatch(&mut app, &ctx, &mut None, start, &offer).unwrap();
        let frame = crate::voice_call::shell_view(&app).unwrap();
        assert_eq!(frame["attemptId"], id);
        assert_eq!(frame["state"], "error");
        assert!(frame["error"].as_str().unwrap().contains("expired"));
    }
}

#[cfg(test)]
#[test]
fn shell_descriptor_withdraws_the_recovered_target_notice() {
    use hird_protocol::attach::ConnectionStatus;
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let hub = app.demo.clone().unwrap();
    let status = |app: &HirdApp| {
        let mut md = markdown_view::MarkdownView::default();
        let mut preview = markdown_view::MarkdownView::default();
        view(app, None, None, 0, &mut md, &mut preview, None)["shell"]["status"].clone()
    };
    hub.set_target_connection("staging", ConnectionStatus::Connected);
    app.pump_demo();
    hub.set_target_connection("staging", ConnectionStatus::Offline);
    app.pump_demo();
    let offline = status(&app);
    assert!(offline["text"].as_str().unwrap().starts_with("Target "));
    assert_eq!(offline["tone"], "warning");

    hub.set_target_connection("staging", ConnectionStatus::Connected);
    app.pump_demo();
    assert!(status(&app).is_null());

    hub.set_target_connection("staging", ConnectionStatus::Offline);
    app.pump_demo();
    assert_ne!(status(&app)["id"], offline["id"]);
}

#[cfg(test)]
#[test]
fn stopped_wsl_composer_owns_the_start_action_until_the_distro_recovers() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    crate::screenshot::setup(&mut app, "34");
    let target = selected_thread(&app).unwrap().target.clone();
    let views = |app: &HirdApp| {
        let mut md = markdown_view::MarkdownView::default();
        let mut preview = markdown_view::MarkdownView::default();
        view(app, None, None, 0, &mut md, &mut preview, None)
    };
    let connection = |frame: &Map<String, Value>| frame["composer"]["notices"].as_array()
        .and_then(|notices| notices.iter().find(|notice| notice["id"] == "targetConnection")).cloned();

    let stopped = views(&app);
    assert_eq!(stopped["shell"]["stoppedWsl"], json!([]));
    assert_eq!(connection(&stopped).unwrap()["actions"][0]["enabled"], true);
    app.ui.platform = hird_core::input::Platform::Android;
    let android = views(&app);
    let notice = &android["shell"]["stoppedWsl"][0];
    assert_eq!(notice["id"], json!(target));
    assert_eq!(notice["inComposer"], true);
    assert_eq!(notice["start"], hird_core::header::START_STOPPED_TARGET);

    app.client.start_target(&target);
    let pending = views(&app);
    assert_eq!(pending["shell"]["stoppedWsl"], json!([]));
    assert_eq!(connection(&pending).unwrap()["actions"][0]["enabled"], false);

    app.pump_demo();
    let recovered = views(&app);
    assert!(connection(&recovered).is_none());
    assert_eq!(recovered["shell"]["stoppedWsl"], json!([]));
    assert!(recovered["shell"]["status"].is_null());
}

/// Rule 2 end to end (docs/17-updates.md): a `hirdd` waiting for idle is in
/// `shell.updates.daemons`, and the phone's confirmed **Update now** (`updates.daemonNow`)
/// asks the hub to update that target's daemon at once.
#[cfg(test)]
#[test]
fn update_now_from_the_phone_asks_the_hub_to_update_that_daemon() {
    #[derive(Clone, Default)]
    struct Recording(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl hird_core::link::HubLink for Recording {
        fn send(&mut self, message: hird_protocol::rpc::Message) {
            self.0.lock().unwrap().push(serde_json::to_string(&message).unwrap());
        }
        fn poll(&mut self) -> Option<hird_protocol::rpc::Message> { None }
    }
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let sent = Recording::default();
    let mut client = hird_core::client::Client::new(Box::new(sent.clone()), crate::BUILD, hird_protocol::ClientId::new("window"));
    client.state.hub.outcome = hird_core::state::HelloOutcome::Attached;
    client.state.set_targets(serde_json::from_value(json!([{ "id": "devbox", "name": "devbox", "transport": { "kind": "local" }, "enabled": true,
        "state": { "status": "connected", "daemon": { "build": "0.1.0+40", "older": true, "canUpdate": true, "schemaHashMatches": true } } }])).unwrap());
    app.client = client;
    let mut md = markdown_view::MarkdownView::default();
    let mut preview = markdown_view::MarkdownView::default();
    let frame = view(&app, None, None, 0, &mut md, &mut preview, None);
    let daemon = &frame["shell"]["updates"]["daemons"][0];
    assert_eq!(daemon["id"], "devbox");
    assert_eq!(daemon["status"], "hirdd on devbox will update when idle.");
    assert_eq!(daemon["canUpdateNow"], true);
    assert_eq!(daemon["requiresConfirmation"], false, "no turn runs there");

    sent.0.lock().unwrap().clear();
    dispatch(&mut app, &ctx, &mut None, "updates.daemonNow", &json!({ "id": "devbox" })).unwrap();
    let sent = sent.0.lock().unwrap();
    assert!(sent.iter().any(|m| m.contains(hird_protocol::attach::names::TARGETS_UPDATE_DAEMON) && m.contains("devbox")), "{sent:?}");
}

fn hubs_view(app: &HirdApp) -> Value {
    #[cfg(feature = "hub")]
    if app.desk_hubs.is_some() {
        let rows: Vec<Value> = app.hub_rows().into_iter().map(|h| json!({
            "index": h.index, "name": h.name, "initial": h.initial, "address": h.detail,
            "status": h.status, "selected": h.selected, "retry": h.retry,
        })).collect();
        return json!({ "badge": app.hub_badge(), "list": rows, "reclaim": app.reclaim_line() });
    }
    let _ = app;
    Value::Null
}

fn public_notice_action(notice: &hird_core::client::ClientError) -> String {
    use sha2::{Digest, Sha256};
    let content = Sha256::new().chain_update(notice.tone.as_str()).chain_update(b"\0")
        .chain_update(&notice.text).finalize();
    format!("dismissStatus:{content:x}")
}

fn dispatch(
    app: &mut HirdApp,
    ctx: &egui::Context,
    settings_target: &mut Option<hird_protocol::TargetId>,
    command: &str,
    payload: &Value,
) -> Result<(), String> {
    let action = match command {
        "image.close" => {
            app.images.close();
            None
        }
        "sidebar.open" => key(app, string(payload, "id")).map(|k| {
            if AttentionMap::compute(&app.client.state).of(&k).is_some() { Action::OpenRequest(k) } else { Action::Open(k) }
        }),
        "agents.open" => key(app, string(payload, "id")).map(Action::Open),
        "threadUpdates.markRead" => thread_updates::mark_read(app, payload),
        "pr.action" => pull_requests::action(app, ctx, payload),
        "header.action" => {
            header::command(app, payload);
            None
        }
        // In the Schedules tab New starts a schedule (P627).
        "sidebar.new" if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Schedules => Some(Action::NewSchedule),
        "sidebar.new" | "shell.new" => Some(Action::NewThread),
        "settings.start" => Some(Action::StartFirstThread),
        "shell.settings" => Some(Action::Settings(true)),
        "shell.noticeAction" => {
            let notice = app.client.window_notice().filter(|notice|
                string(payload, "id") == format!("status:{}", notice.id)
                    && string(payload, "action") == public_notice_action(notice))
                .ok_or("This notice changed. Review it before dismissing.")?;
            Some(Action::DismissError(notice.id, None))
        }
        "shell.dismissStatus" => payload["id"].as_u64().map(|id| Action::DismissError(id, None)),
        "shell.startWsl" => {
            let id = hird_protocol::TargetId::from(string(payload, "id"));
            if app.client.state.stopped_distro(&id).is_some() {
                Some(Action::StartTarget(id))
            } else {
                None
            }
        }
        "settings.close" => Some(Action::Settings(false)),
        "hubs.select" => payload["index"].as_u64().and_then(|i| usize::try_from(i).ok()).map(Action::SelectHub),
        "hubs.open" => Some(Action::SettingsPage(Page::Hubs)),
        "settings.page" => Page::ALL
            .into_iter()
            .find(|page| page.label().eq_ignore_ascii_case(string(payload, "id")))
            .map(Action::SettingsPage),
        "shell.back" => Some(Action::Nav(-1)),
        "shell.forward" => Some(Action::Nav(1)),
        "shell.history" => payload["steps"]
            .as_i64()
            .and_then(|steps| isize::try_from(steps).ok())
            .map(Action::Nav),
        "shell.focusSearch" => {
            app.ui.focus_search = true;
            None
        }
        cmd if cmd.starts_with("commander.") => return navigation::command(app, ctx, cmd, payload).map(|_| ()),
        "shell.needs" => Some(Action::NeedsNext),
        "shell.stream" => Some(Action::StreamReply),
        "updates.daemonNow" => {
            let id = hird_protocol::TargetId::from(string(payload, "id"));
            hird_core::update::daemon_offers(&app.client.state).into_iter()
                .find(|offer| offer.id == id && offer.can_update_now)
                .map(|offer| Action::ConfirmUpdateDaemon(offer.id))
        }
        "shell.update" => match string(payload, "action") {
            "download" => {
                app.updater.download();
                None
            }
            "install" => {
                if let Err(error) = app.install_update() {
                    app.updater.notice = Some(error);
                }
                None
            }
            _ => None,
        },
        "shell.visible" => {
            app.shell.hidden = payload["hidden"] == true;
            // Out of sight, the hub sends only what notifications need (P619).
            app.client.set_background(app.shell.hidden);
            if payload["shown"] == true {
                app.check_hub_link(false);
            }
            None
        }
        // The device's network came up or changed (Android's network callback, P618).
        "shell.wake" => {
            #[cfg(feature = "hub")]
            app.screen_woke();
            None
        }
        "shell.networkState" => {
            #[cfg(feature = "hub")]
            if let Some(h) = &mut app.hub {
                h.mobile_vpn = payload["mobileVpn"] == true;
                if let Some(online) = payload["online"].as_bool() {
                    h.network_offline = !online;
                }
            }
            None
        }
        "shell.diagnostics" => {
            app.client.report_diagnostics(payload);
            None
        }
        "shell.network" => {
            app.check_hub_link(true);
            None
        }
        // Android has one UI above multiple hub controllers. It sends its current
        // disclosure to each controller so the projected rows and log polling agree.
        "shell.runningCommandsExpanded" => {
            if let Some(expanded) = payload["expanded"].as_bool() {
                app.ui.commands_expanded = expanded;
            }
            None
        }
        "shell.ready" => {
            app.shell.external_tray = payload["tray"] == true;
            None
        }
        // The Android client says it is a touch screen (and back to pointer when a mouse is
        // attached): only texts that name an input mechanic change.
        // The embedder runs its own browser host (Android WebViews, P380).
        "shell.browserHost" => {
            app.browsers.enable_external_host();
            if payload["isolatedHtml"] == true && let Some(host) = app.browsers.external.as_mut() {
                host.isolated_html = true;
            }
            None
        }
        "shell.platform" => {
            if let Some(platform) = hird_core::input::Platform::from_id(string(payload, "platform")) {
                app.ui.platform = platform;
            }
            None
        }
        // The embedder draws only with its own fonts (P445): list the hub's, never copy them.
        "shell.customFonts" => {
            app.fonts.set_renders(payload.get("render").and_then(Value::as_bool).unwrap_or(true));
            None
        }
        "shell.inputMode" => {
            if let Some(mode) = hird_core::input::InputMode::from_id(string(payload, "mode")) {
                app.ui.input = mode;
            }
            None
        }
        // The request feed (Android notifications, P355): subscribe; answer as the toast's
        // Allow once / Deny (refused by the hub when `revision` is stale); Open.
        "shell.requestFeed" => {
            app.client.subscribe_request_feed();
            None
        }
        "shell.voiceCallStart" => {
            if let Some(address) = string(payload, "key").strip_prefix("thread:")
                && let Some(key) = ThreadKey::from_address(&Address(address.to_owned()))
            {
                app.voice_call.attempt = optional_string(payload, "attemptId").map(|id| (key.clone(), id.to_owned()));
                if let Some(invite) = optional_string(payload, "incomingCallId") {
                    crate::voice_call::invited(app, &key, string(payload, "sdpOffer").to_owned(), optional_string(payload, "language"), invite);
                } else if !app.client.state.may_act(&key) {
                    app.voice_call.refused = Some((key, "This thread is not available for a call right now.".into()));
                } else if let Err(why) = crate::voice_call::start(app, &key, string(payload, "sdpOffer").to_owned(), optional_string(payload, "language")) {
                    app.voice_call.refused = Some((key, why));
                }
            }
            None
        }
        "shell.voiceCallEnd" | "shell.voiceCallPause" | "shell.voiceCallReady" => {
            if app.client.voice_call().is_some_and(|c| format!("thread:{}", c.key) == string(payload, "key"))
                && (payload.get("attemptId").is_none() || crate::voice_call::live_command(app, command, payload))
            {
                match command {
                    "shell.voiceCallEnd" => app.client.voice_call_end(),
                    "shell.voiceCallPause" => app.client.voice_call_pause(),
                    _ => app.client.voice_call_media(payload["connected"].as_bool().unwrap_or(true)),
                }
            }
            None
        }
        "shell.answerAgentCall" => {
            app.client.answer_agent_call(string(payload, "id"));
            None
        }
        "shell.dismissAgentCall" => {
            let response: hird_protocol::attach::AgentCallDismissParams =
                serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
            app.client.dismiss_agent_call(&response.id, response.action);
            None
        }
        "shell.requestAction" | "shell.requestOpen" => {
            let location = feed_location(payload).ok_or("No such request")?;
            let decision = (command == "shell.requestAction").then(|| string(payload, "decision"));
            if decision.is_some_and(|d| !matches!(d, "allow" | "deny")) {
                return Err("A notification answers only allow or deny".into());
            }
            // An answer names the revision the user saw (a changed list refuses it); Open is
            // harmless and goes with the current one.
            let current = app.client.state.hub.request_feed.as_ref().map(|f| f.revision);
            let revision = if decision.is_some() { payload["revision"].as_u64() } else { current }
                .ok_or("No request list from the hub, or no revision")?;
            if decision.is_some() && !location.is_inbox() {
                let key = ThreadKey::new(location.target.clone(), location.thread_id.clone());
                app.client.browser_interaction(Some(&key));
            }
            app.client.respond_request_feed(&location, revision, decision)?;
            None
        }
        "shell.focusSearchDone" => {
            app.ui.focus_search = false;
            None
        }
        "shell.focusComposerDone" => {
            app.ui.focus_composer = false;
            None
        }
        "shell.touchCommand" => {
            navigation::android_touch_command(app, ctx, payload);
            None
        }
        "shell.shortcut" => {
            navigation::shortcut(app, ctx, payload);
            None
        }
        "shell.sidebar" => {
            app.ui.sidebar.toggle();
            None
        }
        "shell.resizeChat" => {
            use hird_core::shell_layout::ChatWidth;
            if let (Some(width), Some(viewport)) = (payload["width"].as_f64(), payload["viewport"].as_f64())
                && (0.0..100_000.0).contains(&width) && (0.0..100_000.0).contains(&viewport)
            {
                app.ui.chat_width = ChatWidth::drag_to(width as f32, viewport as f32, hird_core::design::space::CHAT_GUTTER);
            }
            None
        }
        "shell.toggleChatWidth" => {
            app.ui.chat_width = app.ui.chat_width.toggle();
            None
        }
        "shell.resizeSidebar" => {
            if let Some(width) = payload["width"].as_f64() {
                #[allow(clippy::cast_possible_truncation, reason = "a width in points")]
                app.ui.sidebar.drag_to(width as f32);
            }
            None
        }
        "shell.scene" => payload["id"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| Scene::ALL.get(i).copied())
            .map(Action::Scene),
        "shell.unreadDemo" => {
            use hird_core::attention::Mark;
            use hird_core::state::ViewPatch;
            let map = AttentionMap::compute(&app.client.state);
            let changes = selected_thread(app)
                .and_then(|k| agents_panel(&app.client.state, &map, k))
                .map_or_else(Vec::new, |panel| {
                    panel
                        .all()
                        .filter(|row| row.display.mark == Mark::Done)
                        .filter_map(|row| row.key.clone())
                        .map(|key| {
                            (
                                key,
                                ViewPatch {
                                    unseen: Some(true),
                                    ..Default::default()
                                },
                            )
                        })
                        .collect()
                });
            app.client.set_view_many(&changes);
            None
        }
        "shell.reset" => Some(Action::DemoReset),
        "agents.dock" => Some(Action::Panel(PanelInput::Dock)),
        "agents.undock" => Some(Action::Panel(PanelInput::Undock)),
        "agents.resizeDock" => {
            if let Some(width) = payload["width"].as_f64() {
                #[allow(clippy::cast_possible_truncation, reason = "a width in points")]
                let width = width as f32;
                app.ui.agents_width = hird_core::prefs::agents_width(width);
            }
            None
        }
        "agents.movePill" => {
            if let Some(fraction) = payload["fraction"].as_f64() {
                app.ui.pill_position = fraction.clamp(0.0, 1.0) as f32;
            }
            None
        }
        "agents.hover" => {
            if let Some(owner) = selected_thread(app)
                && owner.address().as_str() == string(payload, "owner")
            {
                let hovered = key(app, string(payload, "id"));
                crate::agents_ui::dock_hover_at(app, ctx, payload["inside"] == true, hovered, payload["now"] == true);
            }
            None
        }
        "agents.markRead" => {
            let rows = selected_thread(app).and_then(|key| {
                agents_panel(
                    &app.client.state,
                    &AttentionMap::compute(&app.client.state),
                    key,
                )
            });
            rows.map(|panel| {
                let unseen = |row: &hird_core::agents::AgentRow| row.display.unseen.then(|| row.key.clone()).flatten();
                let keys = if payload["floating"] == true {
                    hird_core::agents::card_groups(&panel).into_iter().flat_map(|(_, rows)| rows).filter_map(unseen).collect()
                } else {
                    panel.all().chain(&panel.siblings).filter_map(unseen).collect()
                };
                Action::MarkRead(keys)
            })
        }
        // The budget line's time-limit menu (P352): a listed choice, or any number of hours.
        "agents.timeLimit" => {
            let now = app.now();
            selected_thread(app)
                .and_then(|key| agents_panel(&app.client.state, &AttentionMap::compute(&app.client.state), key))
                .and_then(|panel| panel.budget)
                .filter(|budget| budget.can_set_time_limit && budget.root.as_str() == string(payload, "id"))
                .and_then(|budget| {
                    let secs = match payload.get("hours").and_then(serde_json::Value::as_u64) {
                        Some(hours) => Some(budget.added(now, u32::try_from(hours).ok().filter(|h| (1..=10_000).contains(h))?)),
                        None => {
                            let index = usize::try_from(payload.get("choice")?.as_u64()?).ok()?;
                            budget.time_menu(now).choices.into_iter().nth(index)?.wall_clock_secs
                        }
                    };
                    Some(Action::SetTimeLimit(budget.root, secs))
                })
        }
        "agents.continue" | "agents.action"
            if command == "agents.continue" || string(payload, "action") == "continueBudget" =>
        {
            let budget = selected_thread(app)
                .and_then(|key| {
                    agents_panel(
                        &app.client.state,
                        &AttentionMap::compute(&app.client.state),
                        key,
                    )
                })
                .and_then(|panel| panel.budget);
            budget
                .filter(|budget| budget.exhausted)
                .map(|budget| Action::ContinueBudget(budget.root))
        }
        cmd if cmd.starts_with("sidebar.") || cmd == "agents.action" => {
            return sidebar_view::command(app, ctx, cmd, payload);
        }
        cmd if cmd.starts_with("dialog.") => return dialogs::command(app, cmd, payload),
        cmd if cmd.starts_with("inbox.") => return inbox::command(app, cmd, payload),
        "composer.loadHistory" => {
            app.load_composer_history();
            None
        }
        cmd if cmd.starts_with("btw.") => {
            if let Some(k)=selected_thread(app).cloned(){crate::btw::command(app,&k,cmd,payload);}
            None
        }
        cmd if cmd.starts_with("planning.") => {
            if let Some(k) = selected_thread(app).cloned() {
                crate::planning::command(app, &k, cmd, payload);
            } else if cmd == "planning.toggle"
                && let hird_core::state::Selection::NewThread(id) = app.client.state.selection
            {
                app.pin_draft_instance(id);
                app.client.toggle_draft_plan(id);
            }
            None
        }
        cmd if cmd.starts_with("composer.") => return composer::command(app, cmd, payload),
        cmd if cmd.starts_with("transcript.") => return transcript::command(app, cmd, payload),
        "projectIcon.visible" => return settings::projects::visible(app, payload),
        "projectIcon.demoBrowser" => {
            if app.demo.is_none() || app.ui.platform != hird_core::input::Platform::Android {return Err("Offline demo only".into());}
            app.ctx.data_mut(|data| data.insert_temp(egui::Id::new("android.project-icons.fixture"), true));
            crate::project_icons::demo_fixture(app);
            settings::projects::demo_browser(app);
            None
        }
        "projectIcon.demoFixture" => {
            if app.demo.is_none() || app.ui.platform != hird_core::input::Platform::Android {
                return Err("This fixture is only available in the Android offline demo.".into());
            }
            app.ctx.data_mut(|data| data.insert_temp(egui::Id::new("android.project-icons.fixture"), true));
            crate::project_icons::demo_fixture(app);
            None
        }
        cmd if cmd.starts_with("settings.") => {
            return settings::command(app, settings_target, cmd, payload);
        }
        _ => return Err(format!("Unknown preview command {command}")),
    };
    if let Some(action) = action {
        app.apply(vec![action]);
    }
    Ok(())
}

fn string<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

/// `field` when it is a non-empty string.
fn optional_string<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value[field].as_str().filter(|s| !s.is_empty())
}

fn key(app: &HirdApp, id: &str) -> Option<ThreadKey> {
    ThreadKey::from_address(&Address(id.to_owned()))
        .filter(|key| app.client.state.summary(key).is_some())
}

fn selected_thread(app: &HirdApp) -> Option<&ThreadKey> {
    match &app.client.state.selection {
        Selection::Thread(key) => Some(key),
        _ => None,
    }
}

fn selected_item(app: &HirdApp, id: &str) -> Option<ItemId> {
    let id = ItemId::from(id);
    let thread = selected_thread(app)?;
    app.client.state.transcripts.get(thread)?.item(&id)?;
    Some(id)
}

#[cfg(test)]
#[test]
fn early_android_offline_icon_fixture_survives_startup_stale_stamp() {
    use crate::view_protocol::{Mode, Options, ViewController};
    let controller = ViewController::start(Options {
        mode: Mode::Demo(Scenario::Fleet), theme: "dark".into(), input: "touch".into(),
        requests: false, platform: "android".into(), browser_host: false, custom_fonts: false,
    }).unwrap();
    controller.command(&json!({"command":"projectIcon.demoFixture","startupStale":true,"payload":null}).to_string()).unwrap();
    fn actual_icon(value: &Value) -> bool {
        match value {
            Value::Object(obj) => obj.get("projectIcon").is_some_and(|icon| {
                icon["revision"].is_string() && icon["variants"].as_object().is_some_and(|variants|!variants.is_empty())
            }) || obj.values().any(actual_icon),
            Value::Array(values) => values.iter().any(actual_icon),
            _ => false,
        }
    }
    let saw_fixture = std::iter::from_fn(|| controller.wait_frame(std::time::Duration::from_secs(30)))
        .any(|frame| serde_json::from_str::<Value>(&frame).is_ok_and(|value|actual_icon(&value)));
    controller.stop();
    assert!(saw_fixture, "Android's first-frame stale stamp must not drop the explicit offline fixture");
}

#[cfg(test)]
#[test]
fn shell_view_matches_full_view_shell() {
    let ctx = egui::Context::default();
    let app = crate::app::tests::demo_app(&ctx);
    let attention = crate::sidebar_cache::attention(&app);
    let mut md = markdown_view::MarkdownView::default();
    let mut preview_md = markdown_view::MarkdownView::default();
    let full = view(&app, None, None, 0, &mut md, &mut preview_md, None);
    let shell_only = shell_view(&app, &attention, None);
    assert_eq!(shell_only, full["shell"]);
}

#[cfg(test)]
#[test]
fn only_typing_since_the_last_pass_lets_it_reuse_the_sidebar() {
    let mut t = Typed::default();
    assert_eq!(t, Typed::None, "a pass nothing asked for (a timer) builds the sidebar");
    t.saw(true);
    t.saw(true);
    assert_eq!(t, Typed::Only);
    t.saw(false);
    t.saw(true);
    assert_eq!(t, Typed::Other, "a hub wake or another command among the keystrokes builds it");
}

#[cfg(test)]
#[test]
#[ignore = "a measurement: one keystroke's controller pass with 5 000 threads (--ignored --nocapture)"]
fn keystroke_pass_with_5000_threads() {
    use hird_core::demo::threads;
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let key = threads::fix();
    app.apply(vec![Action::Open(key.clone())]);
    let template = app.client.state.summary(&key).unwrap().clone();
    let now = app.now();
    for index in 0..5000usize {
        let mut t = template.clone();
        t.id = ThreadKey::new(key.target.clone(), format!("probe-{index:04}").as_str()).thread;
        t.title = format!("Probe thread {index}");
        t.spawned_by = None; t.root = None; t.archived = false; t.turn_active = None; t.children = 0;
        t.state = hird_protocol::ThreadState::Idle;
        t.updated_at = hird_core::time::timestamp(now - 3_600 - ((index as i64 * 7_919) % 900_000));
        app.client.state.upsert_summary(&key.target, t);
    }
    let draft = DraftRef::Thread(key.clone()).store_key();
    let (mut md, mut pmd) = (markdown_view::MarkdownView::default(), markdown_view::MarkdownView::default());
    let _ = view(&app, None, None, 0, &mut md, &mut pmd, None);
    let mut text = String::new();
    let (mut full, mut typed) = (Vec::new(), Vec::new());
    for i in 0..20u8 {
        text.push(char::from(b'a' + i));
        let before = SidebarKey::of(&app, 0);
        composer::command(&mut app, "composer.edit", &json!({ "key": draft, "text": text, "caret": text.len() })).unwrap();
        assert_eq!(SidebarKey::of(&app, 0), before, "typing kept the sidebar key");
        let t = Instant::now();
        let _ = serde_json::to_string(&view_with(&app, false, None, None, 0, &mut md, &mut pmd, None)).unwrap();
        typed.push(t.elapsed());
        let t = Instant::now();
        let _ = serde_json::to_string(&view(&app, None, None, 0, &mut md, &mut pmd, None)).unwrap();
        full.push(t.elapsed());
    }
    full.sort();
    typed.sort();
    eprintln!("keystroke pass: rebuilding the sidebar {:?}, reusing it {:?} (medians)", full[10], typed[10]);
}
