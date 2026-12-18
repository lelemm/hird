//! egui presentation of a dashboard thread (docs/19-dashboards.md#the-view): the header's
//! **Dashboard | Chat** switch, the needs-you and access bars over the dashboard, the Access
//! and Activity lists, and the renderer page drawn by the isolated CEF view.
use crate::app::{Action, HirdApp};
use crate::dashboard::{self, Mode, Panel};
use crate::theme::Palette;
use crate::{ux, ux_side};
use egui::{Rect, Ui, pos2, vec2};
use hird_core::ThreadKey;
use hird_core::attention::AttentionMap;
use hird_core::design::{radius, row, sheet::ButtonVariant, space, text};

/// The renderer page while a dashboard is visible. Dropping it closes the browser.
#[cfg(feature = "preview")]
pub(crate) struct Page {
    pub(crate) key: ThreadKey,
    pub(crate) view: hird_preview::Preview,
    pub(crate) sent: dashboard::Sent,
    /// The page reported its first size: it has loaded and listens.
    pub(crate) ready: bool,
    /// The last pass that drew it; it is hidden after a pass without, closed later.
    pub(crate) drawn: u64,
    pub(crate) hidden_at: Option<std::time::Instant>,
}

fn segment_width(ui: &Ui, label: &str) -> f32 {
    ux_side::width(ui, label, ux::font(text::CAPTION)) + space::S * 2.
}

/// The header's two-way switch, and in Dashboard view the **Access** and **Activity** lists.
pub(crate) fn switch_row(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, actions: &mut Vec<Action>) {
    if !hird_core::dashboards::is_dashboard(&app.client.state, key) {
        return;
    }
    let p = app.p;
    let mode = app.dashboards.mode(&app.client.state, key);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::XS;
        for (choice, label, anchor) in dashboard::SWITCH {
            let (hit, _) = ui.allocate_exact_size(vec2(segment_width(ui, label), row::ONE), egui::Sense::hover());
            let resp = ux::interact(ui, hit, ui.scope_id().with(anchor), egui::Sense::click());
            let mut st = ux::interaction(&resp);
            st.focused &= ux_side::last_input_was_key(ui.ctx());
            st.selected = mode == choice;
            let st = ux_side::or(st, ux_side::forced(anchor));
            if let Some(fill) = if st.selected { Some(p.selected) } else if st.hovered { Some(p.hover) } else { None } {
                ui.painter().rect_filled(hit, radius::CONTROL, fill);
            }
            if st.focused {
                ux::focus_ring(ui.painter(), hit, p.focus);
            }
            let ink = if st.selected || st.hovered { p.text } else { p.text2 };
            let g = ux_side::galley(ui, label, ux::font(text::CAPTION), ink);
            let label_rect = ux_side::put(ui.painter(), g.clone(), hit.center().x - g.size().x / 2., hit.top(), row::ONE, ink);
            ux_side::record_visible(ui, anchor, ux::Painted { visual: hit, hit, text: Some(label_rect) });
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, mode == choice, label));
            if resp.clicked() && mode != choice {
                actions.push(Action::DashboardMode(key.clone(), choice));
            }
        }
        if mode == Mode::Dashboard {
            ui.add_space(space::M);
            let open = app.dashboards.panel;
            for (panel, label, anchor) in [(Panel::Access, "Access", "thread.dashboard.access"), (Panel::Activity, "Activity", "thread.dashboard.activity")] {
                ui.add_space(space::S);
                let r = crate::widgets::link(ui, &p, label, ux::font(text::CAPTION));
                ux_side::record_visible(ui, anchor, ux::Painted::same(r.rect));
                if r.clicked() {
                    app.dashboards.panel = (open != Some(panel)).then_some(panel);
                    if app.dashboards.panel == Some(Panel::Activity) {
                        app.client.dashboard_activity();
                    }
                }
            }
        }
    });
}

/// The dashboard in place of the transcript, in `room`.
pub(crate) fn area(ui: &mut Ui, app: &mut HirdApp, map: &AttentionMap, key: &ThreadKey, room: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    ui.painter().rect_filled(room, 0.0, p.bg);
    let mut top = room.top();
    // Needs-you items show as a bar over the dashboard; pressing it switches to Chat.
    let requests = dashboard::access_requests(&app.client.state, key);
    // An access request has its own bar with Allow and Deny below; the generic bar would repeat it.
    let only_access = matches!(map.of(key), Some(hird_core::attention::Attention::Request(hird_core::hints::RequestKindWord::DashboardAccess)))
        && !requests.is_empty();
    if let Some(attention) = map.of(key).filter(|_| !only_access) {
        let bar = Rect::from_min_size(pos2(room.left(), top), vec2(room.width(), row::ONE + space::S * 2.));
        let label = format!("Needs you: {} — open the chat to answer", attention.word());
        if needs_bar(ui, &p, bar, &label, "thread.dashboard.needs").clicked() {
            actions.push(Action::DashboardMode(key.clone(), Mode::Chat));
        }
        top = bar.bottom();
    }
    for (i, (request, body)) in requests.iter().enumerate() {
        let bar = Rect::from_min_size(pos2(room.left(), top), vec2(room.width(), row::ONE + space::S * 2.));
        access_bar(ui, &p, bar, key, request, body, i, actions);
        top = bar.bottom();
    }
    let page = Rect::from_min_max(pos2(room.left(), top), room.max);
    if let Some(panel) = app.dashboards.panel {
        lists(ui, app, key, panel, page, actions);
        return;
    }
    page_area(ui, app, key, page, actions);
}

fn needs_bar(ui: &mut Ui, p: &Palette, bar: Rect, label: &str, anchor: &str) -> egui::Response {
    let resp = ux::interact(ui, bar, ui.scope_id().with(anchor), egui::Sense::click());
    let fill = if resp.hovered() { p.needs.gamma_multiply(0.24) } else { p.needs.gamma_multiply(0.16) };
    ui.painter().rect_filled(bar, 0.0, fill);
    let g = ux_side::galley(ui, label, ux::font(text::UI), p.text);
    let r = ux_side::put(ui.painter(), g, bar.left() + space::L, bar.top() + space::S, row::ONE, p.text);
    ux_side::record_visible(ui, anchor, ux::Painted { visual: bar, hit: bar, text: Some(r) });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// *"build-bot" in project "infra" on devbox wants to update this dashboard: <reason>* with
/// **Allow** and **Deny** (docs/19, Who may write). Only the user answers it.
#[allow(clippy::too_many_arguments)]
fn access_bar(ui: &mut Ui, p: &Palette, bar: Rect, key: &ThreadKey, request: &hird_protocol::RequestId,
    r: &hird_protocol::DashboardAccessRequest, i: usize, actions: &mut Vec<Action>) {
    ui.painter().rect_filled(bar, 0.0, p.needs.gamma_multiply(0.10));
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, p.border));
    let label = hird_core::requests::dashboard_access_text(r, false);
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(space::L, space::XS))), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            let buttons = 2.0 * 72.0 + space::S * 2.0;
            ui.add_sized(vec2((ui.available_width() - buttons).max(40.0), row::ONE),
                egui::Label::new(egui::RichText::new(&label).font(ux::font(text::UI)).color(p.text)).truncate().selectable(false))
                .on_hover_text(&label);
            let allow = ux::button(ui, p, &ux::ButtonText { variant: ButtonVariant::Primary, label: "Allow", hint: None }, true);
            ux_side::record_visible(ui, format!("thread.dashboard.request.{i}.allow"), ux::Painted::same(allow.rect));
            let deny = ux::button(ui, p, &ux::ButtonText { variant: ButtonVariant::Quiet, label: "Deny", hint: None }, true);
            ux_side::record_visible(ui, format!("thread.dashboard.request.{i}.deny"), ux::Painted::same(deny.rect));
            if allow.clicked() || deny.clicked() {
                let allow = allow.clicked();
                let response = hird_protocol::RequestResponse::DashboardAccess(hird_protocol::DashboardAccessAnswer { allow });
                let summary = if allow { "Allowed" } else { "Denied" }.to_owned();
                actions.push(Action::Respond { viewing: key.clone(), key: key.clone(), request: request.clone(), response, summary });
            }
        });
    });
}

/// The **Access** and **Activity** lists, in the dashboard's place while open.
fn lists(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, panel: Panel, room: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(view) = app.client.state.dashboard.as_ref().filter(|d| &d.key == key) else { return };
    let (access, activity) = (view.access.clone(), view.activity.clone());
    let now = app.now();
    let column = crate::thread::column(room, app.ui.chat_width, app.ui.chat_alignment);
    ui.scope_builder(egui::UiBuilder::new().max_rect(column.shrink2(vec2(0.0, space::L))), |ui| {
        ui.spacing_mut().item_spacing.y = space::S;
        let (title, note) = match panel {
            Panel::Access => ("Access", "Threads of other projects you allowed to update this dashboard. Threads of its own project write without asking."),
            Panel::Activity => ("Activity", "The last 200 updates: who, when, which metrics."),
        };
        ui.label(egui::RichText::new(title).font(crate::theme::bold(text::UI.size + 2.0)).color(p.text));
        ui.label(egui::RichText::new(note).font(ux::font(text::UI)).color(p.text2));
        ui.add_space(space::S);
        let caption = |s: String| egui::RichText::new(s).font(ux::font(text::CAPTION)).color(p.text2);
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| match panel {
            Panel::Access if access.is_empty() => {
                ui.label(egui::RichText::new("No thread of another project may write.").color(p.text2));
            }
            Panel::Access => {
                for (i, g) in access.iter().enumerate() {
                    // Revoke first, at the right; the rest truncates into what is left.
                    let row = vec2(ui.available_width(), row::ONE + space::S);
                    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b = ux::button(ui, &p, &ux::ButtonText { variant: ButtonVariant::Danger, label: "Revoke", hint: None }, true);
                        ux_side::record_visible(ui, format!("thread.dashboard.access.{i}.revoke"), ux::Painted::same(b.rect));
                        if b.clicked() {
                            actions.push(Action::DashboardRevoke(g.caller.clone()));
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let project = g.project.as_ref().map_or_else(String::new, |p| format!(" · project {p}"));
                            let when = hird_core::time::duration((now - g.granted_at / 1000).max(0));
                            ui.add(egui::Label::new(egui::RichText::new(&g.label).font(ux::font(text::UI)).color(p.text)).truncate().selectable(false));
                            ui.label(caption(format!("{project} · allowed {when} ago")));
                        });
                    });
                }
            }
            Panel::Activity => match &activity {
                None => { ui.label(egui::RichText::new("Loading…").color(p.text2)); }
                Some(list) if list.is_empty() => { ui.label(egui::RichText::new("No updates yet.").color(p.text2)); }
                Some(list) => {
                    for a in list {
                        ui.horizontal_wrapped(|ui| {
                            let who = a.by_label.clone().unwrap_or_else(|| a.by.to_string());
                            ui.label(egui::RichText::new(who).font(ux::font(text::UI)).color(p.text));
                            ui.label(caption(format!("{} ago", hird_core::time::duration((now - a.at / 1000).max(0)))));
                            let what = if a.define { "defined the dashboard".to_owned() } else { a.metrics.join(", ") };
                            ui.label(egui::RichText::new(what).font(crate::theme::mono(text::CAPTION.size)).color(p.text2));
                        });
                    }
                }
            },
        });
    });
}

/// The renderer page, or why it cannot be shown.
fn page_area(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, room: Rect, actions: &mut Vec<Action>) {
    #[cfg(feature = "preview")]
    if let Err(reason) = page(ui, app, key, room) {
        unavailable(ui, app, key, room, &reason, actions);
    }
    #[cfg(not(feature = "preview"))]
    unavailable(ui, app, key, room, dashboard::NO_CEF, actions);
}

/// Without a CEF adapter the area says so and offers **Open chat**; nothing else changes.
fn unavailable(ui: &mut Ui, app: &HirdApp, key: &ThreadKey, room: Rect, reason: &str, actions: &mut Vec<Action>) {
    let p = app.p;
    let inner = Rect::from_center_size(room.center(), vec2(room.width().min(460.0), 120.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(reason).font(ux::font(text::UI)).color(p.text2));
            ui.add_space(space::M);
            let b = ux::button(ui, &p, &ux::ButtonText { variant: ButtonVariant::Quiet, label: "Open chat", hint: None }, true);
            ux_side::record_visible(ui, "thread.dashboard.open-chat", ux::Painted::same(b.rect));
            if b.clicked() {
                actions.push(Action::DashboardMode(key.clone(), Mode::Chat));
            }
        });
    });
}

#[cfg(feature = "preview")]
fn page(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, room: Rect) -> Result<(), String> {
    if let Some(reason) = app.browsers.dashboard_reason() {
        return Err(format!("{} {reason}", dashboard::NO_CEF));
    }
    if app.dashboards.page.as_ref().is_some_and(|page| &page.key != key || page.view.host_exit.is_some()) {
        // One page at a time; another dashboard starts its own.
        app.dashboards.page = None;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    if app.dashboards.page.is_none() {
        let tab = app.browsers.open_dashboard();
        let mut view = hird_preview::Preview::from_tab(tab, hird_preview::wire::DASHBOARD_URL, ui.ctx());
        view.devtools_title = "DevTools — Dashboard".into();
        app.dashboards.page = Some(Page { key: key.clone(), view, sent: Default::default(), ready: false, drawn: pass, hidden_at: None });
    }
    let theme = theme(app);
    let page = app.dashboards.page.as_mut().expect("opened above");
    page.drawn = pass;
    page.hidden_at = None;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(room));
    page.view.ui(&mut child);
    let mut chat = false;
    for event in std::mem::take(&mut page.view.dashboard_events) {
        match event {
            hird_preview::wire::DashboardEvent::OpenChat => chat = true,
            hird_preview::wire::DashboardEvent::Copy(text) => ui.ctx().copy_text(text),
            hird_preview::wire::DashboardEvent::Size(_) => page.ready = true,
        }
    }
    let links = std::mem::take(&mut page.view.external_links);
    let view = app.client.state.dashboard.as_mut().filter(|d| &d.key == key);
    if let Some(error) = view.as_ref().and_then(|v| v.error.clone()) {
        return Err(error);
    }
    if page.ready && let Some(view) = view {
        match page.sent.next(view, &theme, std::time::Instant::now()) {
            dashboard::Push::Now(message) => {
                page.view.tab.send(hird_preview::wire::Action::DashboardPush(message.to_string()));
                // Another pass sees whether more is waiting (a theme, then the values).
                ui.ctx().request_repaint();
            }
            dashboard::Push::After(wait) => ui.ctx().request_repaint_after(wait),
            dashboard::Push::Nothing => {}
        }
    }
    if let Some(error) = page.view.state.error.clone() {
        return Err(error);
    }
    for link in links {
        app.browsers.request_dashboard_link(key, &link);
    }
    if chat {
        app.dashboards.set_mode(&app.client.state, key, Mode::Chat);
    }
    Ok(())
}

/// The variables for the active palette and fonts.
pub(crate) fn theme(app: &HirdApp) -> serde_json::Map<String, serde_json::Value> {
    let [normal, code] = &app.fonts.native;
    dashboard::theme_variables(&app.p, &normal.name, &code.name)
}

/// Each pass: a page not drawn this pass is hidden, and closed [`dashboard::CLOSE_AFTER`]
/// later (a repaint is asked for then, and not before).
pub(crate) fn upkeep(app: &mut HirdApp, ctx: &egui::Context, visible: Option<&ThreadKey>) {
    // The window watches only the dashboard it shows: the selected dashboard thread's.
    match visible.filter(|k| hird_core::dashboards::is_dashboard(&app.client.state, k)) {
        Some(key) => app.client.dashboard_watch(key),
        None if app.client.state.dashboard.is_some() => app.client.dashboard_unwatch(),
        None => {}
    }
    #[cfg(feature = "preview")]
    {
        let pass = ctx.cumulative_pass_nr();
        let Some(page) = app.dashboards.page.as_mut() else { return };
        if page.drawn + 1 >= pass {
            return;
        }
        let now = std::time::Instant::now();
        match page.hidden_at {
            None => {
                page.view.set_hidden(true);
                page.hidden_at = Some(now);
                ctx.request_repaint_after(dashboard::CLOSE_AFTER);
            }
            Some(at) if now.duration_since(at) >= dashboard::CLOSE_AFTER => app.dashboards.page = None,
            Some(at) => ctx.request_repaint_after(dashboard::CLOSE_AFTER - now.duration_since(at)),
        }
    }
    #[cfg(not(feature = "preview"))]
    let _ = ctx;
}

/// Whether the dashboard page has drawn its first frame (screenshots wait for it).
pub(crate) fn painted(app: &HirdApp) -> bool {
    #[cfg(feature = "preview")]
    if app.browsers.dashboard_reason().is_some() || app.dashboards.page.as_ref().is_some_and(|p| p.view.state.error.is_some()) {
        return true; // nothing will paint: the "unavailable" message is the picture
    }
    #[cfg(feature = "preview")]
    return app.dashboards.page.as_ref().is_some_and(|p| p.ready
        && p.sent.at.is_some_and(|at| at.elapsed() > std::time::Duration::from_millis(1500)));
    #[cfg(not(feature = "preview"))]
    {
        let _ = app;
        true
    }
}
