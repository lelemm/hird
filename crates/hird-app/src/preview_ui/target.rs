//! A tab of the thread's browser on its target (P622, P625, P638): the cast's frames drawn as a
//! texture, and the user's pointer, touch, wheel, keys and text sent back as timed samples. The
//! model and the requests are in `hird_core`; this draws them. Frames are decoded off the UI
//! thread (invariant 7) and acknowledged only once drawn, so one is in flight at a time.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc;

use egui::{Event, Key, PointerButton, Ui};
use hird_core::ThreadKey;
use hird_core::design::{control, row, space};
use hird_core::pane_view;
use hird_protocol::{
    BrowserHistory, TargetBrowserInput, TargetBrowserInputKind, TargetBrowserKey, TargetBrowserMouse, TargetBrowserPointerKind,
    TargetBrowserText, TargetBrowserTouch, TargetBrowserTouchPoint, TargetBrowserViewport,
};

use super::{AddressField, Tool, address_field, tool_at, toolbar};
use crate::app::HirdApp;

/// Words the tab shows (shared with Android through `pane_view` in slice 3).
pub(crate) const CONNECTING: &str = "Waiting for the first picture from the browser on the machine…";
/// Neither frames nor stills come (P634, P732): a covered or minimized window no longer causes it.
pub(crate) const STALLED: &str = "The browser on the machine is not drawing this page right now. The picture resumes as soon as it does.";
pub(crate) const NOT_CONNECTED: &str = "That browser profile is not connected. Open it on the machine, or pair it in Settings.";

struct Decoded {
    cast: String,
    seq: u64,
    image: egui::ColorImage,
}

/// The front end's part of the casts.
pub(crate) struct TargetUi {
    textures: HashMap<String, egui::TextureHandle>,
    /// Casts on the desktop picture path (P748): their decoder and texture.
    tiles: HashMap<String, crate::desktop_ui::Tiles>,
    /// The egui capture clock mapped once onto each cast's clock.
    clocks: HashMap<String, CaptureClock>,
    /// Fingers down, per cast: id → position in CSS pixels.
    touches: HashMap<String, BTreeMap<u32, (f64, f64)>>,
    /// Casts drawn this pass; the others stop at the end of it.
    pub(crate) drawn: HashSet<String>,
    /// Decoding off the UI thread.
    jobs: Option<mpsc::Sender<(String, u64, Vec<u8>, egui::Context)>>,
    done: Option<mpsc::Receiver<Decoded>>,
    /// A frame being decoded, per cast.
    decoding: HashMap<String, u64>,
    /// The last press, for double clicks: when, where and how many.
    last_press: Option<(f64, egui::Pos2, u32)>,
    /// The last pointer was a finger: the page gets touch emulation.
    pub(crate) touch: bool,
    edits: HashMap<u64, String>,
    /// Where the address suggestions were drawn last pass, so a click on them is not taken for
    /// leaving the field (P737).
    suggest_rect: Option<egui::Rect>,
}

impl TargetUi {
    /// Put text in a tab's address field, as if typed (screenshots).
    pub(crate) fn type_address(&mut self, id: u64, text: &str) {
        self.edits.insert(id, text.to_owned());
    }
}

impl Default for TargetUi {
    fn default() -> Self {
        Self { clocks: HashMap::new(), textures: HashMap::new(), tiles: HashMap::new(), touches: HashMap::new(), drawn: HashSet::new(), jobs: None, done: None, decoding: HashMap::new(),
            last_press: None, touch: false, edits: HashMap::new(), suggest_rect: None }
    }
}

struct CaptureClock {
    origin: f64,
    start_ms: f64,
}

impl CaptureClock {
    fn at(&self, seconds: f64) -> f64 {
        self.start_ms + (seconds - self.origin) * 1000.
    }
}

impl TargetUi {
    fn forget(&mut self, cast: &str) {
        self.clocks.remove(cast);
        self.textures.remove(cast);
        self.tiles.remove(cast);
        self.touches.remove(cast);
        self.decoding.remove(cast);
    }

    fn decoder(&mut self) -> &mpsc::Sender<(String, u64, Vec<u8>, egui::Context)> {
        if self.jobs.is_none() {
            let (tx, rx) = mpsc::channel::<(String, u64, Vec<u8>, egui::Context)>();
            let (done_tx, done_rx) = mpsc::channel();
            let _ = std::thread::Builder::new().name("target-cast-decode".into()).spawn(move || {
                for (cast, seq, jpeg, ctx) in rx {
                    // A JPEG, or the PNG of a settled page the hub forwards when the cast leaves
                    // the picture path (decision `cast-lossless-at-rest`).
                    let format = match image::guess_format(&jpeg) {
                        Ok(f @ (image::ImageFormat::Jpeg | image::ImageFormat::Png)) => f,
                        _ => continue,
                    };
                    let Ok(img) = image::load_from_memory_with_format(&jpeg, format) else { continue };
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    if done_tx.send(Decoded { cast, seq, image }).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
            self.jobs = Some(tx);
            self.done = Some(done_rx);
        }
        self.jobs.as_ref().expect("just made")
    }
}

/// The end of a pass: send this pass's input, stop casts no longer drawn, and mirror the
/// visible thread's tabs.
pub(crate) fn upkeep(app: &mut HirdApp, visible: Option<&ThreadKey>) {
    // Suggestions belong to a field on screen: another thread, or none, drops them.
    if app.client.state.target_browser.suggest.as_ref().is_some_and(|s| Some(&s.key) != visible) {
        app.client.target_suggest_close();
        app.preview_ui.target.suggest_rect = None;
    }
    if let Some(key) = visible {
        app.client.target_browser_thread(key);
        let state = app.client.state.target_browser.threads.get(key).cloned();
        app.browsers.sync_target(key, state.as_ref());
    }
    for (key, tab) in std::mem::take(&mut app.browsers.closed_target) {
        app.client.target_tab_close(&key, &tab);
    }
    if let Some(wait) = super::pump_links(app, std::time::Instant::now()) {
        app.ctx.request_repaint_after(wait);
    }
    app.client.target_flush_input();
    let drawn = std::mem::take(&mut app.preview_ui.target.drawn);
    let stale: Vec<String> = app.client.state.target_browser.casts.keys().filter(|c| !drawn.contains(*c)).cloned().collect();
    for cast in stale {
        app.client.target_uncast(&cast);
        app.preview_ui.target.forget(&cast);
    }
}

pub(super) fn draw(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, id: u64, name: &str) {
    let p = app.p;
    let state = app.client.state.target_browser.threads.get(key).cloned();
    let connected = state.as_ref().is_some_and(|s| {
        s.connected_tabs.as_ref().map_or(s.connected, |tabs| tabs.iter().any(|t| t == name))
    });
    let tab = state.as_ref().and_then(|s| s.tabs.iter().find(|t| t.tab == name).cloned());
    let address_id = ui.scope_id().with(("target-address", id));
    let editing = ui.memory(|m| m.has_focus(address_id));
    let edit = app.preview_ui.target.edits.entry(id).or_default();
    // A field about to take focus keeps what it holds (a screenshot's typed text).
    if !editing && app.preview_ui.focus_address != Some(id) {
        edit.clear();
        edit.push_str(tab.as_ref().map_or("", |t| t.url.as_str()));
    }
    let (mut submit, mut back, mut forward, mut reload) = (false, false, false, false);
    let ours = |client: &hird_core::client::Client| client.state.target_browser.suggest.as_ref().filter(|s| &s.key == key && s.tab == name).cloned();
    // The rows under the field (P737): the arrows move through them, Escape closes them, and
    // Enter opens the highlighted one. The field keeps the keys only while rows are shown.
    let rows_shown = editing && ours(&app.client).is_some_and(|s| !s.visible().is_empty());
    let mut chosen = None;
    if editing {
        ui.input_mut(|i| submit = i.consume_key(egui::Modifiers::NONE, Key::Enter));
        if rows_shown {
            let (down, up, escape) = ui.input_mut(|i| (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            ));
            if let Some(s) = app.client.state.target_browser.suggest.as_mut() {
                if down { s.step(1); }
                if up { s.step(-1); }
                if submit { chosen = s.chosen().map(str::to_owned); }
            }
            if escape { app.client.target_suggest_close(); }
        }
    }
    let new_tab = name.is_empty();
    let loading = tab.as_ref().is_some_and(|t| t.loading);
    let field = AddressField { loading, read_only: false, invalid: false };
    let mut field_rect = egui::Rect::NOTHING;
    let mut changed = false;
    let (_, rest) = if new_tab {
        let mut rest = ui.max_rect();
        let rect = egui::Rect::from_min_size(rest.min + egui::Vec2::splat(space::L), egui::vec2(rest.width() - space::L * 2., control::HEIGHT));
        rest.min.y = rect.bottom();
        changed = address_field(ui, &p, edit, address_id, rect, field).changed();
        field_rect = rect;
        if app.preview_ui.focus_address == Some(id) {
            app.preview_ui.focus_address = None;
            ui.memory_mut(|m| m.request_focus(address_id));
        }
        ((), rest)
    } else {
        toolbar(ui, &p, |ui| {
            let row = ui.max_rect();
            let hit = |x| egui::Rect::from_min_size(egui::pos2(x, row.center().y - row::ICON_HIT / 2.), egui::Vec2::splat(row::ICON_HIT));
            let stride = row::ICON_HIT + space::XS;
            let [back_tool, forward_tool, reload_tool] = pane_view::BROWSER_LEADING_TOOLS;
            back = tool_at(ui, &p, hit(row.left()), back_tool, None, connected).clicked();
            forward = tool_at(ui, &p, hit(row.left() + stride), forward_tool, None, connected).clicked();
            reload = tool_at(ui, &p, hit(row.left() + stride * 2.), if loading { Tool::StopPage } else { reload_tool }, None, connected).clicked();
            let left = row.left() + stride * 3.;
            let rect = egui::Rect::from_min_max(egui::pos2(left, row.center().y - control::HEIGHT / 2.), egui::pos2(row.right(), row.center().y + control::HEIGHT / 2.));
            changed = address_field(ui, &p, edit, address_id, rect, field).changed();
            field_rect = rect;
        })
    };
    let now = std::time::Instant::now();
    if changed {
        app.client.target_suggest_edit(key, name, edit, now);
    }
    if let Some(at) = app.client.target_suggest_poll(now) {
        ui.ctx().request_repaint_after(at.saturating_duration_since(now));
    }
    // A press on the rows takes focus from the field; the rows stay until the click lands.
    let on_rows = app.preview_ui.target.suggest_rect.is_some_and(|r| ui.input(|i| i.pointer.interact_pos().is_some_and(|at| r.contains(at)) && (i.pointer.any_down() || i.pointer.any_released())));
    let still_editing = ui.memory(|m| m.has_focus(address_id));
    if ours(&app.client).is_some() && !still_editing && !on_rows {
        app.client.target_suggest_close();
    }
    app.preview_ui.target.suggest_rect = None;
    if let Some(s) = ours(&app.client).filter(|_| still_editing || on_rows) {
        let (url, drawn) = suggestions(ui, &p, field_rect, &s);
        app.preview_ui.target.suggest_rect = drawn;
        if let Some(url) = url {
            chosen = Some(url);
            submit = true;
        }
    }
    if submit {
        app.client.target_suggest_close();
    }
    let text = chosen.unwrap_or_else(|| edit.trim().to_owned());
    if submit && !text.is_empty() {
        if new_tab { app.client.target_tab_open(key, &text); } else { app.client.target_tab_navigate(key, name, &text); }
        ui.memory_mut(|m| m.surrender_focus(address_id));
    }
    if !new_tab {
        if back { app.client.target_tab_history(key, name, BrowserHistory::Back); }
        if forward { app.client.target_tab_history(key, name, BrowserHistory::Forward); }
        if reload { app.client.target_tab_history(key, name, if loading { BrowserHistory::Stop } else { BrowserHistory::Reload }); }
    }
    if new_tab {
        return;
    }
    if !connected && !app.client.state.target_browser.cast_of(key, name).is_some_and(|(_, c)| c.ended.is_some()) {
        notice(ui, rest, NOT_CONNECTED, &p);
        return;
    }
    cast(ui, app, key, name, rest);
}

/// The address suggestions under the field (P737), a row each: the title, then the address.
/// Returns the address clicked, and where the rows were drawn.
fn suggestions(ui: &mut Ui, p: &crate::theme::Palette, field: egui::Rect, s: &hird_core::target_browser::AddressSuggest) -> (Option<String>, Option<egui::Rect>) {
    use hird_core::design::{line, menu, radius};
    let rows = s.visible();
    if rows.is_empty() || !field.is_positive() {
        return (None, None);
    }
    let width = field.width().max(menu::SELECTOR_MIN);
    let size = egui::vec2(width, row::TWO * rows.len() as f32 + menu::PAD * 2.);
    let at = egui::pos2(field.left(), field.bottom() + space::XS);
    let mut picked = None;
    let area = egui::Area::new(ui.scope_id().with("target-address-suggestions")).order(egui::Order::Foreground).fixed_pos(at).show(ui.ctx(), |ui| {
        let (frame, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let painter = ui.painter();
        painter.rect(frame, radius::CARD, p.raised, egui::Stroke::new(line::HAIRLINE, p.border), egui::StrokeKind::Inside);
        for (i, item) in rows.iter().enumerate() {
            let r = egui::Rect::from_min_size(frame.min + egui::vec2(menu::PAD, menu::PAD + row::TWO * i as f32), egui::vec2(width - menu::PAD * 2., row::TWO));
            let response = ui.interact(r, ui.scope_id().with(("suggestion", i)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, item.url.as_str()));
            let lit = s.highlight == Some(i) || response.hovered();
            if lit {
                ui.painter().rect_filled(r, radius::CONTROL, if s.highlight == Some(i) { p.selected } else { p.hover });
            }
            let left = r.left() + row::PAD_X;
            let clip = ui.painter().with_clip_rect(r.shrink2(egui::vec2(row::PAD_X, 0.)));
            let title = if item.title.is_empty() { item.url.as_str() } else { item.title.as_str() };
            clip.text(egui::pos2(left, r.top() + row::PAD_Y), egui::Align2::LEFT_TOP, title, egui::FontId::proportional(13.), p.text);
            clip.text(egui::pos2(left, r.bottom() - row::PAD_Y), egui::Align2::LEFT_BOTTOM, item.url.as_str(), egui::FontId::proportional(12.), p.text2);
            if response.clicked() {
                picked = Some(item.url.clone());
            }
        }
    });
    crate::anchors::surface(ui.ctx(), area.response.layer_id, "target.addressSuggestions", "pane", area.response.rect, crate::anchors::OverlayPolicy::Transient);
    (picked, Some(area.response.rect))
}

fn notice(ui: &Ui, rect: egui::Rect, text: &str, p: &crate::theme::Palette) {
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.), p.text2);
}

fn cast(ui: &mut Ui, app: &mut HirdApp, key: &ThreadKey, name: &str, rect: egui::Rect) {
    let p = app.p;
    if rect.width() < 8. || rect.height() < 8. {
        return;
    }
    let viewport = TargetBrowserViewport {
        width: rect.width().round() as u32,
        height: rect.height().round() as u32,
        scale: f64::from(ui.ctx().pixels_per_point()),
        mobile: false,
        touch: app.preview_ui.target.touch,
    };
    // This pane draws tile pictures (P748); the phone's native pane does not yet.
    app.client.state.target_browser.tile_pictures = true;
    let cast_id = app.client.target_cast(key, name, viewport.clone());
    let tu = &mut app.preview_ui.target;
    tu.drawn.insert(cast_id.clone());
    // A decoded frame becomes the texture; then the next may come.
    if let Some(done) = tu.done.as_ref() {
        let ready: Vec<Decoded> = done.try_iter().collect();
        for d in ready {
            if tu.decoding.remove(&d.cast).is_none() { continue; }
            match tu.textures.get_mut(&d.cast) {
                Some(t) => t.set(d.image, egui::TextureOptions::LINEAR),
                None => {
                    let t = ui.ctx().load_texture(format!("target-cast-{}", d.cast), d.image, egui::TextureOptions::LINEAR);
                    tu.textures.insert(d.cast.clone(), t);
                }
            }
            app.client.target_frame_drawn(&d.cast, d.seq);
        }
    }
    // On the desktop picture path (P748): decoded on the desktop pane's worker, only the changed
    // tiles; acknowledged once on screen.
    // A picture it cannot decode or show (a texture too large, say) returns the cast to JPEG
    // frames, as on Android; so does the hub leaving the path. The tiles go with it.
    if let Some(stream) = app.client.state.target_browser.casts.get(&cast_id).and_then(|c| c.pictures) {
        let picture = app.client.target_take_picture(&cast_id);
        let tiles = app.preview_ui.target.tiles.entry(cast_id.clone()).or_default();
        let fed = picture.is_none_or(|(_, pieces)| tiles.feed(ui.ctx(), pieces));
        let (drawn, invalid) = tiles.poll(ui.ctx());
        if drawn > 0 || invalid || !fed {
            app.client.target_picture_drawn(&cast_id);
            // The next picture may already be waiting, with nothing left to wake this window:
            // without a pass it would sit there, and the hub would wait for its acknowledgement.
            let waiting = app.client.state.target_browser.casts.get(&cast_id).is_some_and(|c| {
                c.picture_pieces.iter().any(|p| p.first() == Some(&hird_protocol::attach::DesktopFrame::TILES_END))
            });
            if waiting {
                ui.ctx().request_repaint();
            }
        }
        if invalid || !fed {
            app.client.target_pictures_failed(stream);
            app.preview_ui.target.tiles.remove(&cast_id);
        }
    } else {
        app.preview_ui.target.tiles.remove(&cast_id);
    }
    let tu = &mut app.preview_ui.target;
    if !tu.decoding.contains_key(&cast_id) && let Some(frame) = app.client.target_take_frame(&cast_id) {
        tu.decoding.insert(cast_id.clone(), frame.seq);
        let _ = tu.decoder().send((cast_id.clone(), frame.seq, frame.jpeg, ui.ctx().clone()));
    }
    let Some(c) = app.client.state.target_browser.casts.get(&cast_id) else { return };
    let (stalled, ended) = (c.stalled, c.ended.clone());
    // During catch-up, two passes drawn together may carry events captured far apart.
    let now = ui.input(|i| i.time);
    let clock = tu.clocks.entry(cast_id.clone()).or_insert_with(|| CaptureClock { origin: now, start_ms: c.clock_ms() }).at(now);
    // The picture at the top left, at its CSS size (letterboxed when another client set it).
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0., p.bg);
    let tex = app.preview_ui.target.tiles.get(&cast_id).and_then(crate::desktop_ui::Tiles::texture)
        .or_else(|| app.preview_ui.target.textures.get(&cast_id));
    let shown = tex.map(|t| picture_rect(rect, t.size()));
    match (tex, shown) {
        (Some(t), Some(r)) => {
            painter.image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)), egui::Color32::WHITE);
        }
        _ => notice(ui, rect, CONNECTING, &p),
    }
    if let Some(reason) = &ended {
        painter.rect_filled(rect, 0., p.bg.gamma_multiply(0.85));
        notice(ui, rect, reason, &p);
        let button = egui::Rect::from_center_size(rect.center() + egui::vec2(0., 28.), egui::vec2(120., control::HEIGHT));
        if ui.put(button, egui::Button::new("Show again")).clicked() {
            app.client.target_uncast(&cast_id);
            app.preview_ui.target.forget(&cast_id);
        }
        return;
    }
    if let Some(status) = if stalled { Some(STALLED) } else { c.notice.as_deref() } {
        let galley = painter.layout(status.to_owned(), egui::FontId::proportional(12.), p.text, (rect.width() - 16.).max(1.));
        let band = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), galley.size().y + 12.));
        painter.rect_filled(band, 0., p.bg.gamma_multiply(0.9));
        painter.galley(band.center() - galley.size() / 2., galley, p.text);
    }
    // An agent using the tab (P735): its cursor when the frames do not carry it, and a band
    // with Take control or Hand back.
    let agent_controls = c.agent_controls();
    let agent_cursor = c.agent.as_ref().and_then(|a| a.cursor);
    let band = agent_controls.map(|_| egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 30.), rect.max));
    // Input: CSS pixels of the page from points on screen.
    let area = shown.unwrap_or(rect);
    if let Some(cur) = agent_cursor {
        let sx = area.width().max(1.) / viewport.width.max(1) as f32;
        let sy = area.height().max(1.) / viewport.height.max(1) as f32;
        // Glide to each new position; egui repaints only while the value moves.
        let x = ui.ctx().animate_value_with_time(ui.id().with(("agent-cursor-x", &cast_id)), cur.x as f32, 0.12);
        let y = ui.ctx().animate_value_with_time(ui.id().with(("agent-cursor-y", &cast_id)), cur.y as f32, 0.12);
        agent_arrow(&painter, egui::pos2(area.left() + x * sx, area.top() + y * sy), cur.pressed);
    }
    let css = |pos: egui::Pos2| -> (f64, f64) {
        let sx = f64::from(viewport.width) / f64::from(area.width().max(1.));
        let sy = f64::from(viewport.height) / f64::from(area.height().max(1.));
        (f64::from(pos.x - area.left()) * sx, f64::from(pos.y - area.top()) * sy)
    };
    let id = ui.scope_id().with(("target-cast", &cast_id));
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    if response.clicked() || response.drag_started() {
        response.request_focus();
    }
    let focused = cast_focus(&response);
    let hovered = response.hovered() || response.is_pointer_button_down_on();
    let events = ui.input(|i| page_events(&i.events));
    let modifiers = ui.input(|i| i.modifiers);
    let mods = modifier_mask(modifiers);
    let mut samples = Vec::new();
    let mut space_sent = false;
    for event in events {
        match event {
            // The agent band's button is not the page.
            Event::PointerMoved(pos) | Event::PointerButton { pos, .. } if band.is_some_and(|b| b.contains(pos)) => {}
            Event::PointerMoved(pos) if hovered && area.contains(pos) => {
                let (x, y) = css(pos);
                samples.push(mouse(clock, TargetBrowserPointerKind::Move, x, y, None, buttons(ui), 0, 0., 0., mods));
            }
            Event::PointerButton { pos, button, pressed, modifiers } if hovered || !pressed => {
                if !area.contains(pos) && pressed {
                    continue;
                }
                let (x, y) = css(pos);
                let count = if pressed {
                    let tu = &mut app.preview_ui.target;
                    let n = match tu.last_press {
                        Some((t, at, n)) if now - t < 0.4 && at.distance(pos) < 6. => n + 1,
                        _ => 1,
                    };
                    tu.last_press = Some((now, pos, n));
                    n
                } else {
                    app.preview_ui.target.last_press.map_or(1, |(_, _, n)| n)
                };
                let name = match button { PointerButton::Secondary => "right", PointerButton::Middle => "middle", _ => "left" };
                let kind = if pressed { TargetBrowserPointerKind::Down } else { TargetBrowserPointerKind::Up };
                app.preview_ui.target.touch = false;
                samples.push(mouse(clock, kind, x, y, Some(name.to_owned()), buttons(ui), count, 0., 0., modifier_mask(modifiers)));
            }
            Event::MouseWheel { unit, delta, modifiers, .. } if hovered => {
                let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(area.center());
                let (x, y) = css(pos);
                let step = match unit { egui::MouseWheelUnit::Line => 40., egui::MouseWheelUnit::Page => f64::from(viewport.height), egui::MouseWheelUnit::Point => 1. };
                samples.push(mouse(clock, TargetBrowserPointerKind::Wheel, x, y, None, 0, 0, -f64::from(delta.x) * step, -f64::from(delta.y) * step, modifier_mask(modifiers)));
            }
            Event::Touch { id: finger, phase, pos, .. } if hovered || matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel) => {
                app.preview_ui.target.touch = true;
                let fingers = app.preview_ui.target.touches.entry(cast_id.clone()).or_default();
                let fid = (finger.0 & 0xffff_ffff) as u32;
                let kind = match phase {
                    egui::TouchPhase::Start => { fingers.insert(fid, css(pos)); TargetBrowserPointerKind::Down }
                    egui::TouchPhase::Move => { fingers.insert(fid, css(pos)); TargetBrowserPointerKind::Move }
                    egui::TouchPhase::End => { fingers.remove(&fid); TargetBrowserPointerKind::Up }
                    egui::TouchPhase::Cancel => { fingers.remove(&fid); TargetBrowserPointerKind::Cancel }
                };
                let points = fingers.iter().map(|(&id, &(x, y))| TargetBrowserTouchPoint { id, x, y }).collect();
                samples.push(TargetBrowserInput { kind: TargetBrowserInputKind::Touch, touch: Some(TargetBrowserTouch { t: clock, kind, points, modifiers: mods }), mouse: None, key: None, text: None });
            }
            Event::Key { key, pressed, modifiers, .. } if focused => {
                // Printable text comes as Text; keys bring their own meaning (Enter, arrows, shortcuts).
                if key == Key::Space && pressed { space_sent = true; }
                if let Some((dom, code, vk)) = dom_key(key, modifiers) {
                    samples.push(TargetBrowserInput { kind: TargetBrowserInputKind::Key, key: Some(TargetBrowserKey {
                        t: clock as i64, down: pressed, key: dom, code, key_code: vk, modifiers: modifier_mask(modifiers) }), mouse: None, touch: None, text: None });
                }
            }
            // The Space key already typed its space (see `dom_key`).
            Event::Text(text) if focused && space_sent && text == " " => space_sent = false,
            Event::Text(text) | Event::Paste(text) if focused => {
                samples.push(text_sample(clock, text, false));
            }
            Event::Ime(egui::ImeEvent::Preedit { text, .. }) if focused => samples.push(text_sample(clock, text, true)),
            Event::Ime(egui::ImeEvent::Commit(text)) if focused => samples.push(text_sample(clock, text, false)),
            _ => {}
        }
    }
    for s in samples {
        app.client.target_input(&cast_id, s);
    }
    if let (Some(user_control), Some(band)) = (agent_controls, band) {
        painter.rect_filled(band, 0., p.bg.gamma_multiply(0.92));
        let (text, label) = if user_control { (YOU_CONTROL, "Hand back") } else { (AGENT_USING, "Take control") };
        let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.), p.text);
        painter.galley(egui::pos2(band.left() + 10., band.center().y - galley.size().y / 2.), galley, p.text);
        let button = egui::Rect::from_min_size(egui::pos2(band.right() - 110., band.top() + 4.), egui::vec2(100., band.height() - 8.));
        if ui.put(button, egui::Button::new(label)).clicked() {
            app.client.target_agent_control(&cast_id, !user_control);
        }
    }
}

pub(crate) const AGENT_USING: &str = "An agent is using this tab";
pub(crate) const YOU_CONTROL: &str = "You have control; the agent waits";

/// HIRD's agent cursor (as `hirdd` draws it in the tab, P735): a dark arrow with a light edge,
/// grey while a button is held. `tip` is in screen points.
fn agent_arrow(painter: &egui::Painter, tip: egui::Pos2, pressed: bool) {
    let p = |x: f32, y: f32| tip + egui::vec2(x, y);
    let (left, notch, right) = (p(0., 20.), p(5.5, 15.5), p(14.5, 16.));
    let fill = if pressed { egui::Color32::from_rgb(120, 120, 128) } else { egui::Color32::from_rgb(28, 28, 32) };
    // Concave: two triangles, then the outline.
    painter.add(egui::Shape::convex_polygon(vec![tip, left, notch], fill, egui::Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(vec![tip, notch, right], fill, egui::Stroke::NONE));
    painter.add(egui::Shape::closed_line(vec![tip, left, notch, right], egui::Stroke::new(1.5, egui::Color32::WHITE)));
}

// Edge can send one JPEG pixel per CSS pixel even on a high-DPI display. Fit the
// viewport in egui points, so a 2x screen does not halve the picture a second time.
fn picture_rect(rect: egui::Rect, [w, h]: [usize; 2]) -> egui::Rect {
    let size = egui::vec2(w as f32, h as f32);
    let scale = (rect.width() / size.x).min(rect.height() / size.y).min(1.);
    egui::Rect::from_min_size(rect.min, size * scale)
}

fn cast_focus(response: &egui::Response) -> bool {
    if !response.has_focus() {
        return false;
    }
    response.ctx.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter {
        tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true,
    }));
    true
}

// input_queue::segment_len keeps egui-winit's touch and its emulated pointer together.
// Preserve any real mouse events after the packet, even when a finger is still down.
fn page_events(events: &[Event]) -> Vec<Event> {
    let mut out = Vec::new();
    let mut iter = events.iter().peekable();
    while let Some(event) = iter.next() {
        out.push(event.clone());
        if let Event::Touch { phase, pos, .. } = event {
            use egui::TouchPhase::{End, Move, Start};
            if matches!(phase, Start | Move) {
                iter.next_if(|e| matches!(e, Event::PointerMoved(at) if at == pos));
            }
            if matches!(phase, Start | End) {
                // On release winit uses the last pointer position, not the final touch position.
                iter.next_if(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed, .. } if *pressed == (*phase == Start)));
            }
        }
    }
    out
}

fn buttons(ui: &Ui) -> u32 {
    ui.input(|i| {
        u32::from(i.pointer.primary_down()) | (u32::from(i.pointer.secondary_down()) << 1) | (u32::from(i.pointer.middle_down()) << 2)
    })
}

fn modifier_mask(m: egui::Modifiers) -> u32 {
    u32::from(m.alt) | (u32::from(m.ctrl) << 1) | (u32::from(m.mac_cmd) << 2) | (u32::from(m.shift) << 3)
}

#[allow(clippy::too_many_arguments)]
fn mouse(t: f64, kind: TargetBrowserPointerKind, x: f64, y: f64, button: Option<String>, buttons: u32, click_count: u32, dx: f64, dy: f64, modifiers: u32) -> TargetBrowserInput {
    TargetBrowserInput {
        kind: TargetBrowserInputKind::Mouse,
        mouse: Some(TargetBrowserMouse { t, kind, x, y, button, buttons, click_count, delta_x: dx, delta_y: dy, modifiers }),
        touch: None, key: None, text: None,
    }
}

fn text_sample(t: f64, text: String, composing: bool) -> TargetBrowserInput {
    TargetBrowserInput { kind: TargetBrowserInputKind::Text, text: Some(TargetBrowserText { t: t as i64, text, composing }), mouse: None, touch: None, key: None }
}

/// DOM `key`, `code` and the Windows virtual-key code for keys the page needs as keys: named keys
/// always, letters and digits only with a command modifier (their text comes as Text).
pub(crate) fn dom_key(key: Key, m: egui::Modifiers) -> Option<(String, String, u32)> {
    let named = |k: &str, vk: u32| Some((k.to_owned(), k.to_owned(), vk));
    match key {
        Key::Enter => named("Enter", 13),
        Key::Tab => named("Tab", 9),
        // A key, so it activates a focused button or checkbox; hirdd gives it its text.
        Key::Space => Some((" ".to_owned(), "Space".to_owned(), 32)),
        Key::Backspace => named("Backspace", 8),
        Key::Escape => named("Escape", 27),
        Key::Delete => named("Delete", 46),
        Key::Insert => named("Insert", 45),
        Key::Home => named("Home", 36),
        Key::End => named("End", 35),
        Key::PageUp => named("PageUp", 33),
        Key::PageDown => named("PageDown", 34),
        Key::ArrowLeft => named("ArrowLeft", 37),
        Key::ArrowUp => named("ArrowUp", 38),
        Key::ArrowRight => named("ArrowRight", 39),
        Key::ArrowDown => named("ArrowDown", 40),
        k if (Key::F1..=Key::F12).contains(&k) => {
            let n = k as u32 - Key::F1 as u32 + 1;
            Some((format!("F{n}"), format!("F{n}"), 111 + n))
        }
        k if (m.ctrl || m.alt || m.mac_cmd) && (Key::A..=Key::Z).contains(&k) => {
            let c = (b'a' + (k as u32 - Key::A as u32) as u8) as char;
            Some((c.to_string(), format!("Key{}", c.to_ascii_uppercase()), c.to_ascii_uppercase() as u32))
        }
        k if (m.ctrl || m.alt || m.mac_cmd) && (Key::Num0..=Key::Num9).contains(&k) => {
            let c = (b'0' + (k as u32 - Key::Num0 as u32) as u8) as char;
            Some((c.to_string(), format!("Digit{c}"), c as u32))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_and_device_pixel_frames_fill_the_same_pane() {
        let pane = egui::Rect::from_min_size(egui::pos2(12., 15.), egui::vec2(950., 800.));
        assert_eq!(picture_rect(pane, [950, 800]), pane);
        assert_eq!(picture_rect(pane, [1900, 1600]), pane);
    }

    #[test]
    fn catch_up_passes_keep_capture_spacing() {
        let clock = CaptureClock { origin: 10., start_ms: 2. };
        assert_eq!(clock.at(10.125) - clock.at(10.0625), 62.5);
    }

    #[test]
    fn touch_packets_leave_only_the_real_mouse() {
        let pos = egui::pos2(20., 10.);
        let touch = |phase| Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(1), phase, pos, force: None };
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        use egui::TouchPhase::{End, Move, Start};
        let events = [touch(Start), Event::PointerMoved(pos), button(true), touch(Move), Event::PointerMoved(pos),
            touch(End), button(false), Event::PointerGone, button(true), button(false)];
        assert_eq!(page_events(&events), [touch(Start), touch(Move), touch(End), Event::PointerGone, button(true), button(false)]);
    }

    #[test]
    fn focused_cast_keeps_navigation_keys() {
        let ctx = egui::Context::default();
        for (pass, key) in [None, None, Some(Key::Tab), Some(Key::ArrowLeft), Some(Key::ArrowDown), Some(Key::Escape)].into_iter().enumerate() {
            let events = key.into_iter().map(|key| Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }).collect();
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                let response = ui.interact(ui.max_rect(), egui::Id::unique("cast"), egui::Sense::click_and_drag());
                if pass == 0 { response.request_focus(); }
                assert!(cast_focus(&response), "{key:?}");
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn keys_the_page_needs_as_keys() {
        assert_eq!(dom_key(Key::Enter, egui::Modifiers::NONE), Some(("Enter".into(), "Enter".into(), 13)));
        assert_eq!(dom_key(Key::F5, egui::Modifiers::NONE), Some(("F5".into(), "F5".into(), 116)));
        assert_eq!(dom_key(Key::A, egui::Modifiers::NONE), None, "a letter's text comes as Text");
        assert_eq!(dom_key(Key::Space, egui::Modifiers::NONE), Some((" ".into(), "Space".into(), 32)), "Space activates controls");
        assert_eq!(dom_key(Key::A, egui::Modifiers::CTRL), Some(("a".into(), "KeyA".into(), 65)));
        assert_eq!(modifier_mask(egui::Modifiers::CTRL | egui::Modifiers::SHIFT), 10);
    }
}
