//! Desktops in the existing sidebar and shell. Session state lives in hird-core.
mod chat;
mod input;
#[cfg(feature = "wgpu")]
pub(crate) mod native_video;
mod picture;
pub(crate) use picture::Tiles;
use crate::{
    app::{Action, HirdApp, Surface},
    ux, ux_side,
};
use egui::{self, Rect, Sense, Ui, pos2, vec2};
use hird_core::{
    attention::AttentionMap,
    design::{row, space, text},
    desktops::{self, Size},
    schedules::SidebarTab,
};
use hird_protocol::{TargetId, attach::*};
use std::sync::mpsc;
#[cfg(feature = "desktop")]
pub(crate) use picture::finish_video_workers;

#[derive(Default)]
pub(crate) struct View {
    #[cfg(feature = "wgpu")]
    pub(crate) video_gpu: Option<std::sync::Arc<native_video::Gpu>>,
    active: bool,
    pub(crate) layout: desktops::Layout,
    pub(crate) next_need: usize,
    pub(crate) chat_shown: bool,
    pub(crate) new: bool,
    address: String,
    target: Option<TargetId>,
    password: String,
    user: Option<String>,
    query: String,
    picture: picture::Picture,
    input: input::Input,
    time_zone: Option<(u64, mpsc::Receiver<DesktopTimeZone>)>,
}
impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Desktop view")
    }
}

/// Both renderers open with their local time. Look up the OS zone off the UI thread.
pub(crate) fn open(app: &mut HirdApp, size: Size) {
    let pending = &mut app.ui.desktop.time_zone;
    if !app.client.desktop_can_open() {
        *pending = None;
        return;
    }
    if !app.client.desktop_time_zone_supported() {
        *pending = None;
        app.client.desktop_open(size, None);
        return;
    }
    let generation = app.client.desktops.generation();
    if let Some((g, receiver)) = pending.as_ref()
        && *g == generation
    {
        let zone = match receiver.try_recv() {
            Ok(zone) => Some(zone),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        *pending = None;
        app.client.desktop_open(size, zone);
        return;
    }
    let (sender, receiver) = mpsc::channel();
    let ctx = app.ctx.clone();
    let lookup = std::thread::Builder::new()
        .name("desktop-time-zone".into())
        .spawn(move || {
            // Chrono honors TZ on Unix. Only offer names from the IANA database.
            let iana = cfg!(unix)
                .then(|| std::env::var("TZ").ok())
                .flatten()
                .filter(|zone| !zone.is_empty())
                .or_else(|| iana_time_zone::get_timezone().ok())
                .map(|zone| zone.strip_prefix(':').unwrap_or(&zone).to_owned())
                .filter(|zone| hird_core::time::Zone::named(zone).is_some());
            let offset = chrono::Local::now().offset().local_minus_utc();
            if let Ok(offset_minutes) = i16::try_from(offset / 60) {
                let _ = sender.send(DesktopTimeZone { iana, offset_minutes });
            }
            drop(sender);
            ctx.request_repaint();
        });
    if lookup.is_ok() {
        *pending = Some((generation, receiver));
    } else {
        *pending = None;
        app.client.desktop_open(size, None);
    }
}

pub(crate) fn select(app: &mut HirdApp, key: Option<DesktopRef>) {
    app.ui.sidebar_tab = SidebarTab::Desktops;
    let view = &mut app.ui.desktop;
    view.new = key.is_none();
    view.password = String::new();
    view.user = None;
    view.picture = Default::default();
    view.input = Default::default();
    view.layout.expanded = false;
    if let Some(key) = key {
        app.client.desktop_select(key);
        if view.layout.panel
            && let Some(thread) = app.client.desktops.thread().cloned()
        {
            app.open(&thread, None);
        }
    } else {
        view.layout.panel = false;
        app.client.desktop_hide();
    }
}

/// Hidden windows get logic passes only. Let the hub suppress output while we are away.
/// Keep the selection so the next visible pass can rejoin the existing session.
pub(crate) fn suspend(app: &mut HirdApp) {
    if app.ui.desktop.active {
        app.client.set_showing(Vec::new());
        app.ui.desktop.password = String::new();
        app.ui.desktop.input = input::Input::default();
        if app.client.desktops.stream.is_some() {
            app.ui.desktop.picture = picture::Picture::default();
            if let Some(key) = app.client.desktops.selected.clone() {
                app.client.desktop_select(key);
            }
        }
    }
}

pub(crate) fn prepare(app: &mut HirdApp, ctx: &egui::Context) {
    if prepare_session(app) {
        let blocked = app.ui.sidebar_drawer.is_some()
            || app.ui.commander.is_some()
            || !app.requested_dialogs().is_empty()
            || app.images.is_open()
            || !ctx.input(|i| i.focused)
            || app.shell.hidden;
        input::keys(app, ctx, blocked);
    }
}

pub(crate) fn prepare_session(app: &mut HirdApp) -> bool {
    let active = app.surface() == Surface::Shell
        && app.ui.sidebar_tab == SidebarTab::Desktops
        && !app.client.state.hub.reconnecting;
    if active && !app.ui.desktop.active {
        app.client.desktop_list();
    }
    if !active && app.ui.desktop.active {
        app.client.desktop_hide();
        let v = &mut app.ui.desktop;
        v.picture = Default::default();
        v.input = Default::default();
        v.user = None;
        v.password = String::new();
        v.layout.expanded = false;
        v.layout.panel = false;
        v.new = false;
        v.layout.full = false;
    }
    app.ui.desktop.active = active;
    if !active {
        return false;
    }
    if !app
        .client
        .desktops
        .current()
        .is_some_and(|e| e.state == DesktopState::NeedsPassword)
    {
        app.ui.desktop.user = None;
        app.ui.desktop.password = String::new();
    }
    if app.client.desktops.selected.is_some()
        && app.client.desktops.current().is_none()
        && app.client.desktops.stream.is_some()
    {
        app.client.desktop_hide();
    }
    true
}

pub(crate) fn list(ui: &mut Ui, app: &HirdApp, rect: Rect, actions: &mut Vec<Action>) {
    let rows = app.client.desktops.rows(&app.client.state, &app.ui.search);
    let rect = rect.shrink2(vec2(row::INSET, 0.));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("desktops")
            .show(ui, |ui| {
                if rows.is_empty() {
                    ui.weak(if app.ui.search.is_empty() {
                        "No desktops yet. Choose New to add one."
                    } else {
                        "No matching desktops."
                    });
                }
                let mut last = None;
                for (key, row) in rows {
                    if last.as_ref() != Some(&key.target) {
                        let (head, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), row::ONE),
                            Sense::hover(),
                        );
                        ui.painter().text(
                            head.left_center() + vec2(row::PAD_X, 0.),
                            egui::Align2::LEFT_CENTER,
                            app.client.state.target_name(&key.target),
                            ux::font(text::CAPTION),
                            app.p.text2,
                        );
                        last = Some(key.target.clone());
                    }
                    let (rect, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), row::TWO), Sense::hover());
                    let anchor =
                        format!("sidebar.desktop.{}.{}.{}", key.target, key.host, key.port);
                    let resp = ux::interact(ui, rect, egui::Id::unique(&anchor), Sense::click());
                    let mut st = ux_side::state(&resp, &anchor);
                    st.selected = app.client.desktops.selected.as_ref() == Some(&key);
                    let painted = ux_side::view_row(ui, &app.p, rect, st, &row, 0);
                    ux_side::record_visible(ui, anchor, painted.row);
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            st.selected,
                            &row.title,
                        )
                    });
                    if resp
                        .on_hover_text(format!(
                            "{} · {}:{} · {}",
                            app.client
                                .desktops
                                .routes(&key, &app.client.state)
                                .join(" / "),
                            key.host,
                            key.port,
                            row.trailing
                        ))
                        .clicked()
                    {
                        actions.push(Action::Desktop(Some(key)));
                    }
                }
            });
    });
}

pub(crate) fn targets(state: &hird_core::state::AppState) -> Vec<TargetId> {
    state
        .targets
        .iter()
        .filter(|t| {
            t.connected()
                && t.entry
                    .state
                    .daemon
                    .as_ref()
                    .is_some_and(|d| d.remote_desktop)
        })
        .map(|t| t.entry.id.clone())
        .collect()
}

fn add(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let view = &mut app.ui.desktop;
    if !view.new {
        ui.heading("Desktops");
        ui.label("Choose a desktop in the sidebar or add an address reachable from a target.");
        if ui.button("New desktop").clicked() {
            actions.push(Action::Desktop(None));
        }
        return;
    }
    ui.heading("New desktop");
    ui.label("Connect from");
    let state = &app.client.state;
    let targets = targets(state);
    if view.target.as_ref().is_none_or(|t| !targets.contains(t)) {
        view.target = targets.first().cloned();
    }
    if targets.is_empty() {
        ui.label("Connect a target with remote desktop support first.");
    } else {
        egui::ComboBox::from_id_salt("desktop-target")
            .selected_text(
                view.target
                    .as_ref()
                    .map(|t| state.target_name(t))
                    .unwrap_or_default(),
            )
            .show_ui(ui, |ui| {
                for id in targets {
                    let label = state.target_name(&id);
                    ui.selectable_value(&mut view.target, Some(id), label);
                }
            });
    }
    ui.label("Address");
    ui.add(
        egui::TextEdit::singleline(&mut view.address)
            .hint_text("host or host:port")
            .desired_width(f32::INFINITY),
    );
    let key = view
        .target
        .clone()
        .and_then(|t| desktops::address(t, &view.address));
    if ui
        .add_enabled(key.is_some(), egui::Button::new("Add desktop"))
        .clicked()
        && let Some(key) = key
    {
        view.address.clear();
        view.new = false;
        app.client.desktop_add(&key);
    }
}

fn options(ui: &mut Ui, app: &mut HirdApp, e: &DesktopEntry) {
    if e.state == DesktopState::Connected {
        ui.label("Changing method disconnects everyone on this desktop.");
    }
    for method in desktops::methods(e) {
        if ui.button(desktops::method_label(Some(&method))).clicked() {
            app.client.desktop_answer(DesktopAnswer::Method { method });
            ui.close();
        }
    }
}

fn certificate(ui: &mut Ui, e: &DesktopEntry) {
    ui.set_max_width(360.);
    if let Some(cert) = desktops::asked_certificate(e) {
        ui.label(cert.name.as_deref().unwrap_or(&e.desktop.host));
        if let Some(old) = &e.pinned
            && !old.eq_ignore_ascii_case(&cert.sha256)
        {
            ui.strong(if e.presented.is_some() {
                "The server presented another certificate when signing in. Verify the fingerprint before continuing."
            } else {
                "Certificate changed. Verify the new fingerprint before continuing."
            });
            ui.label("Previous SHA-256");
            ui.monospace(old);
        }
        ui.label("SHA-256");
        ui.monospace(&cert.sha256);
        if let Some(expires) = &cert.not_after {
            ui.weak(format!("Expires {expires}"));
        }
    } else {
        ui.label("No certificate available.");
    }
}
fn step(ui: &mut Ui, app: &mut HirdApp, e: &DesktopEntry, actions: &mut Vec<Action>) {
    use DesktopState::*;
    ui.heading(desktops::name(e));
    ui.weak(format!(
        "{} · {}:{}",
        app.client.state.target_name(&e.desktop.target),
        e.desktop.host,
        e.desktop.port
    ));
    ui.add_space(space::S);
    if let Some(f) = &e.failure {
        ui.colored_label(app.p.failed, desktops::failure(f));
        if let Some(seen) = &f.seen_certificate {
            ui.label(f.seen_name.as_deref().unwrap_or(&e.desktop.host));
            ui.label("Presented SHA-256");
            ui.monospace(seen);
        }
    }
    match e.state {
        NeedsCertificate => {
            ui.strong("Trust this server?");
            certificate(ui, e);
            if let Some(cert) = desktops::asked_certificate(e) {
                ui.horizontal(|ui| {
                    for (label, accept) in [("Accept", true), ("Reject", false)] {
                        if ui.button(label).clicked() {
                            app.client.desktop_answer(DesktopAnswer::Certificate {
                                sha256: cert.sha256.clone(),
                                accept,
                            });
                        }
                    }
                });
            }
        }
        NeedsPassword => {
            let v = &mut app.ui.desktop;
            let user = v
                .user
                .get_or_insert_with(|| e.user_name.clone().unwrap_or_default());
            ui.label("User name");
            ui.add(egui::TextEdit::singleline(user).desired_width(f32::INFINITY));
            ui.label("Password");
            let pass = ui.add(
                egui::TextEdit::singleline(&mut v.password)
                    .password(true)
                    .desired_width(f32::INFINITY),
            );
            // A password must not survive submission or be recoverable by undo on a later prompt.
            if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), pass.id) {
                state.clear_undoer();
                state.store(ui.ctx(), pass.id);
            }
            ui.weak(
                "Your password is used once. Signing in may disconnect this account elsewhere.",
            );
            let valid = !user.trim().is_empty() && !v.password.is_empty();
            if ui
                .add_enabled(valid, egui::Button::new("Sign in"))
                .clicked()
                || (valid && pass.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                app.client.desktop_answer(DesktopAnswer::Password {
                    user_name: user.clone(),
                    password: std::mem::take(&mut v.password),
                });
            }
        }
        NeedsMethod => options(ui, app, e),
        NeedsEntra => {
            ui.label("Waiting for Microsoft Entra ID sign-in…");
        }
        Connecting => {
            ui.label("Connecting…");
        }
        Connected => {
            ui.label("Waiting for the first picture…");
        }
        _ => {
            // The reason is often the failure itself, already shown above.
            let shown = e.failure.as_ref().map(desktops::failure);
            if let Some(reason) = e.probe.as_ref().and_then(|p| p.reason.as_ref())
                && shown.as_ref() != Some(reason)
            {
                ui.label(reason);
            }
            if ui.button("Reconnect").clicked() {
                actions.push(Action::Desktop(Some(e.desktop.clone())));
            }
            if e.saved && ui.button("Forget address and certificate").clicked() {
                app.client.desktop_remove(&e.desktop);
            }
        }
    }
    if matches!(
        e.state,
        NeedsMethod | NeedsEntra | NeedsPassword | Connecting
    ) && ui.button("Cancel").clicked()
    {
        app.ui.desktop.password = String::new();
        app.client.desktop_answer(DesktopAnswer::Cancel);
    }
}

/// Off / observe / calls (P725), the device-local consent (P726), the honest status and the
/// trace the owner can copy.
fn teams(ui: &mut Ui, app: &mut HirdApp, e: &DesktopEntry) {
    use hird_protocol::attach::DesktopTeamsMode as M;
    let current = desktops::teams_mode(e);
    let unavailable = desktops::teams_calls_unavailable(e);
    let mut chosen = current;
    ui.radio_value(&mut chosen, M::Off, desktops::TEAMS_OFF);
    ui.radio_value(&mut chosen, M::Observe, desktops::TEAMS_OBSERVE);
    ui.add_enabled_ui(unavailable.is_none() || current == M::Calls, |ui| {
        ui.radio_value(&mut chosen, M::Calls, desktops::TEAMS_CALLS)
    })
    .response
    .on_disabled_hover_text(unavailable.unwrap_or_default());
    if chosen != current && (chosen != M::Calls || unavailable.is_none()) {
        app.client.desktop_teams_mode(chosen);
    }
    ui.weak(desktops::TEAMS_APPLIES);
    if current == M::Calls {
        ui.weak(desktops::TEAMS_CALLS_NOTE);
        if let Some(why) = unavailable {
            ui.weak(why);
        } else {
            let mut consent = app.client.desktops.teams_consent();
            if ui.checkbox(&mut consent, desktops::TEAMS_CONSENT).changed() {
                app.client.desktop_teams_consent(consent);
            }
        }
    }
    if let Some(status) = app.client.desktops.teams_status() {
        ui.label(status);
    }
    if let Some(trace) = app.client.teams_trace()
        && ui.button("Copy trace").on_hover_text("Message kinds, sizes and timings only: no content, names, addresses or keys").clicked()
    {
        ui.ctx().copy_text(trace);
    }
}

fn toolbar(ui: &mut Ui, app: &mut HirdApp, e: &DesktopEntry) {
    ui.horizontal_wrapped(|ui| {
        ui.weak(desktops::method_label(desktops::preferred(e).as_ref()));
        ui.menu_button("Sign-in options", |ui| {
            ui.set_max_width(360.);
            options(ui, app, e);
            ui.separator();
            teams(ui, app, e);
        });
        if ui
            .add_enabled(
                e.state == DesktopState::Connected,
                egui::Button::new("Ctrl+Alt+Del"),
            )
            .clicked()
        {
            app.client.desktop_input(input::cad());
        }
        let direct = app.client.desktops.direct_touch;
        let toggle = ui
            .add_enabled(e.touch, egui::Button::new("Touch").selected(direct))
            .on_hover_text("Send fingers to Windows instead of using a virtual pointer")
            .on_disabled_hover_text(
                "This connection does not offer Windows touch. Use pointer gestures instead.",
            );
        if toggle.clicked() || (direct && !e.touch) {
            app.client.desktop_release();
            app.ui.desktop.input.switch_mode();
            app.client.desktops.direct_touch = e.touch && !direct;
        }
        let v = &mut app.ui.desktop;
        ui.menu_button(if v.layout.actual { "100%" } else { "Fit" }, |ui| {
            ui.selectable_value(&mut v.layout.actual, false, "Fit");
            ui.selectable_value(&mut v.layout.actual, true, "100%");
            if !e.resizable {
                ui.label("This server does not resize. Fit scales the picture.");
            } else {
                ui.label("Fit scales while resizing or when another viewer controls the size.");
            }
        });
        if ui
            .button(if v.layout.full {
                "Exit full screen"
            } else {
                "Full screen"
            })
            .clicked()
        {
            v.layout.full = !v.layout.full;
        }
        ui.menu_button("Certificate", |ui| certificate(ui, e));
        if ui.selectable_label(v.layout.panel, "Thread").clicked() {
            v.layout.panel = !v.layout.panel;
            v.layout.expanded = false;
            if v.layout.panel
                && let Some(key) = app.client.desktops.thread().cloned()
            {
                app.open(&key, None);
            }
        }
        if ui
            .button("Disconnect")
            .on_hover_text("Disconnect all viewers")
            .clicked()
        {
            if matches!(
                e.state,
                DesktopState::NeedsMethod
                    | DesktopState::NeedsCertificate
                    | DesktopState::NeedsPassword
                    | DesktopState::NeedsEntra
                    | DesktopState::Connecting
            ) {
                app.client.desktop_answer(DesktopAnswer::Cancel);
                app.client.desktop_hide();
            } else {
                app.client.desktop_disconnect();
            }
        }
    });
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "Device coordinates are clamped to RDP's pixel range and rounded down to whole pixels"
)]
fn pixel(value: f32) -> u16 {
    value as u16
}

pub(crate) fn show(
    ui: &mut Ui,
    app: &mut HirdApp,
    mut area: Rect,
    map: &AttentionMap,
    now: i64,
    actions: &mut Vec<Action>,
) -> bool {
    if !area.is_positive() || app.shell.hidden || ui.input(|i| i.viewport().minimized == Some(true))
    {
        return false;
    }
    let entry = app.client.desktops.current().cloned();
    let connected = entry
        .as_ref()
        .is_some_and(|e| e.state == DesktopState::Connected);
    let v = &mut app.ui.desktop;
    if entry.is_none() {
        v.layout.full = false;
        v.layout.panel = false;
    }

    let width = v
        .layout
        .width
        .unwrap_or(388.)
        .clamp(320., (area.width() * 0.7).max(320.))
        .min(area.width());
    let panel = area.with_min_x(area.right() - width);
    let chat = v.layout.chat(area.width() >= width + 180., connected);
    let dock = chat == desktops::Chat::Dock;
    if dock {
        area.max.x = (panel.left() - 4.).max(area.left());
    }
    let builder = egui::UiBuilder::new()
        .max_rect(area.shrink(6.))
        .id_salt("desktop-tools");
    let top = ui
        .scope_builder(builder, |ui| {
            ui.set_clip_rect(area);
            if let Some(e) = entry.as_ref() {
                toolbar(ui, app, e);
            }
            if let Some(error) = app.client.desktops.error.clone() {
                ui.colored_label(app.p.failed, error);
                if ui.button("Dismiss").clicked() {
                    app.client.desktop_hide();
                }
            }
        })
        .response
        .rect
        .bottom()
        + 6.;
    area.min.y = top.min(area.bottom());
    let size = Size {
        width: pixel((area.width() * ui.ctx().pixels_per_point()).clamp(320., 8192.)) & !1,
        height: pixel((area.height() * ui.ctx().pixels_per_point()).clamp(200., 8192.)),
        scale: None,
    };
    open(app, size);
    let (request, delay) = app.client.desktops.resize.update(
        size,
        std::time::Instant::now(),
        connected && entry.as_ref().is_some_and(|e| e.resizable),
    );
    if let Some(size) = request {
        app.client.desktop_resize(size);
    }
    if let Some(wait) = delay {
        ui.ctx().request_repaint_after(wait);
    }
    let overlay = matches!(chat, desktops::Chat::Floating | desktops::Chat::Bubble);
    let bubble = chat::bubble_rect(
        area,
        app.ui.desktop.layout.bubble.map(Into::into),
        !connected,
    );
    let panel = if overlay && bubble.center().x < area.center().x {
        panel
            .with_min_x(area.left())
            .with_max_x(area.left() + width)
    } else {
        panel
    };
    let panel = if overlay {
        panel.with_min_y(area.top())
    } else {
        panel
    };
    let block = overlay.then_some(if app.ui.desktop.layout.expanded {
        panel
    } else {
        bubble
    });
    if area.is_positive() && !picture::draw(ui, app, area, connected, block) {
        let room = if overlay && !connected {
            area.with_max_y(bubble.top())
        } else {
            area
        };
        let card =
            Rect::from_center_size(room.center(), room.size().min(vec2(396., 384.))).shrink(12.);
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(card)
                .id_salt("desktop-card"),
            |ui| {
                ui.set_clip_rect(card);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(e) = entry.as_ref() {
                        step(ui, app, e, actions);
                    } else {
                        add(ui, app, actions);
                    }
                });
            },
        );
    }
    if overlay && !app.ui.desktop.layout.expanded {
        chat::bubble(ui, app, map, area, bubble);
    }
    app.ui.desktop.chat_shown = dock || (connected && overlay && app.ui.desktop.layout.expanded);
    if app.ui.desktop.chat_shown {
        chat::panel(ui, app, panel, map, now, actions)
    } else {
        app.client.set_showing(Vec::new());
        false
    }
}
