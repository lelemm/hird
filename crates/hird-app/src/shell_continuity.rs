//! Continuity of the refreshed shell (the UX pass): each control redrawn by the refresh is
//! driven headlessly, by pointer and, where it has one, by keyboard, and does what it did
//! before — the same [`Action`] or the same state change. Controls are found by their anchor
//! (the ids the screenshots record), so a test follows the control wherever it is drawn.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, vec2};
use hird_core::agents::{PanelInput, PanelMode};
use hird_core::demo::{Scene, threads};

use crate::anchors;
use crate::app::tests::{demo_app, window_frame};
use crate::app::{Action, Menu, STORY_NOW, HirdApp};

fn screen() -> Option<Rect> {
    Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0)))
}

fn frame(ctx: &egui::Context, app: &mut HirdApp, events: Vec<Event>) {
    window_frame(ctx, app, RawInput { screen_rect: screen(), events, ..Default::default() });
}

/// A few frames with nothing happening: layout, anchors and popups settle.
fn settle(ctx: &egui::Context, app: &mut HirdApp) {
    for _ in 0..4 {
        frame(ctx, app, Vec::new());
    }
}

/// A fresh app on the demo, recording anchors.
fn app(ctx: &egui::Context) -> HirdApp {
    anchors::enable(true);
    demo_app(ctx)
}

/// Where the control recorded as `id` takes a click.
fn hit(ctx: &egui::Context, id: &str) -> Rect {
    let a = anchors::snapshot(ctx).get(id).cloned().unwrap_or_else(|| panic!("{id} is drawn"));
    a.hit.unwrap_or(a.visual)
}

/// Whether `id` was drawn since the anchors were last cleared.
fn drawn(ctx: &egui::Context, id: &str) -> bool {
    anchors::snapshot(ctx).contains_key(id)
}

fn ids(ctx: &egui::Context, prefix: &str) -> Vec<String> {
    anchors::snapshot(ctx).into_keys().filter(|k| k.starts_with(prefix)).collect()
}

fn click(ctx: &egui::Context, app: &mut HirdApp, at: Pos2, button: PointerButton) {
    frame(ctx, app, vec![Event::PointerMoved(at)]);
    frame(ctx, app, vec![Event::PointerButton { pos: at, button, pressed: true, modifiers: Modifiers::NONE }]);
    frame(ctx, app, vec![Event::PointerButton { pos: at, button, pressed: false, modifiers: Modifiers::NONE }]);
    frame(ctx, app, Vec::new());
}

fn key(ctx: &egui::Context, app: &mut HirdApp, k: Key, m: Modifiers) {
    let ev = |pressed| Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: m };
    frame(ctx, app, vec![ev(true)]);
    frame(ctx, app, vec![ev(false)]);
    frame(ctx, app, Vec::new());
}

/// Tab until the focused widget is the one at `rect`. Moves the pointer away first, so the
/// focus is the keyboard's alone.
fn tab_to(ctx: &egui::Context, app: &mut HirdApp, rect: Rect) {
    frame(ctx, app, vec![Event::PointerGone]);
    for _ in 0..120 {
        let on = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.rect.center().distance(rect.center()) < 1.0);
        if on {
            return;
        }
        key(ctx, app, Key::Tab, Modifiers::NONE);
    }
    panic!("Tab never reaches the control at {rect:?}");
}

/// The actions applied since `n` were.
fn since(app: &HirdApp, n: usize) -> &[Action] {
    &app.ui.applied[n..]
}

/// The search field's clear button (×) and Esc in the field both empty the query; the field
/// keeps the caret.
#[test]
fn search_clears_by_its_button_and_by_esc() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::fix())]);
    app.ui.search = "fix".into();
    settle(&ctx, &mut app);
    click(&ctx, &mut app, hit(&ctx, "sidebar.search.clear").center(), PointerButton::Primary);
    assert!(app.ui.search.is_empty(), "× clears the query");
    frame(&ctx, &mut app, vec![Event::Text("ci".into())]);
    assert_eq!(app.ui.search, "ci", "the field kept the caret");
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.ui.search.is_empty(), "Esc clears the query");
}

/// An offline machine's group offers Retry: by pointer and by keyboard it asks to connect to
/// that machine again.
#[test]
fn an_offline_groups_retry_connects_again() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::fix())]);
    settle(&ctx, &mut app);
    let staging = app.client.state.targets.iter().find(|t| t.entry.name.as_str() == "staging").expect("staging").entry.id.clone();
    let retry = ids(&ctx, "sidebar.group.").into_iter().find(|k| k.ends_with(".retry")).expect("an offline group shows Retry");
    let rect = hit(&ctx, &retry);
    let n = app.ui.applied.len();
    click(&ctx, &mut app, rect.center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Retry(t) if *t == staging)), "{:?}", since(&app, n));
    let n = app.ui.applied.len();
    tab_to(&ctx, &mut app, rect);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Retry(t) if *t == staging)), "{:?}", since(&app, n));
}

/// A group in the strip folds and unfolds in place (pointer and keyboard), and its menu's New
/// Thread starts a thread in that group's checkout.
#[test]
fn a_strip_group_toggles_in_place_and_offers_new_thread() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.sidebar.collapsed = true;
    settle(&ctx, &mut app);
    let anchor = ids(&ctx, "sidebar.group.g|p:").into_iter().next().expect("a project group in the strip");
    let id = anchor.trim_start_matches("sidebar.group.").to_owned();
    let rect = hit(&ctx, &anchor);
    let folded = app.ui.collapsed_groups.contains(&id);
    click(&ctx, &mut app, rect.center(), PointerButton::Primary);
    assert_ne!(app.ui.collapsed_groups.contains(&id), folded, "a click toggles it");
    assert!(app.ui.sidebar.collapsed, "in place: the strip stays");
    tab_to(&ctx, &mut app, rect);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.ui.collapsed_groups.contains(&id), folded, "Enter toggles it back");
    // Its menu: New Thread.
    click(&ctx, &mut app, rect.center(), PointerButton::Secondary);
    assert_eq!(app.ui.menu, Some(Menu::Header(format!("strip:{id}"))));
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "menu.item.section.newThread").center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::NewAt { .. })), "{:?}", since(&app, n));
}

/// The footer: Settings opens Settings (pointer and keyboard); the Usage and hub button opens
/// its popover, whose Play the story opens the story's menu, whose rows play its moments.
#[test]
fn the_footer_opens_settings_and_the_popover_plays_the_story() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::fix())]);
    settle(&ctx, &mut app);
    let settings = hit(&ctx, "sidebar.footer.settings");
    let n = app.ui.applied.len();
    click(&ctx, &mut app, settings.center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Settings(true))) && app.ui.settings);
    app.apply(vec![Action::Settings(false)]);
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    tab_to(&ctx, &mut app, settings);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Settings(true))) && app.ui.settings);
    app.apply(vec![Action::Settings(false)]);
    settle(&ctx, &mut app);
    // The popover, by pointer.
    let status = hit(&ctx, "sidebar.footer.status");
    anchors::clear(&ctx);
    click(&ctx, &mut app, status.center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(drawn(&ctx, "menu.surface.sidebar.usage"), "the popover is open");
    let at = hit(&ctx, "menu.item.shell.story").center();
    click(&ctx, &mut app, at, PointerButton::Primary);
    assert_eq!(app.ui.menu, Some(Menu::Demo), "Play the story opens the story's menu");
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "menu.item.demo.scene.0").center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Scene(s) if *s == Scene::ALL[0])), "{:?}", since(&app, n));
    // The popover, by keyboard.
    settle(&ctx, &mut app);
    anchors::clear(&ctx);
    tab_to(&ctx, &mut app, status);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    settle(&ctx, &mut app);
    assert!(drawn(&ctx, "menu.surface.sidebar.usage"), "Enter opens the popover");
}

/// Related agents: Dock in the pill's card docks the panel; the dock's Undock floats it again.
#[test]
fn related_agents_dock_and_undock() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::orchestrator())]);
    // The card the pill opens on hover holds Dock: open, as after the pointer reached it.
    app.ui.panel = PanelMode::Card;
    app.ui.hover.open();
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "agents.dock-button").center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Panel(PanelInput::Dock))), "{:?}", since(&app, n));
    assert_eq!(app.ui.panel, PanelMode::Docked);
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "agents.undock").center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Panel(PanelInput::Undock))), "{:?}", since(&app, n));
    assert_ne!(app.ui.panel, PanelMode::Docked);
}

/// The dock's fold (`Show 17 inactive agents` ↔ `Show fewer`) opens and closes by pointer
/// and by keyboard.
#[test]
fn the_docks_fold_opens_and_closes() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    if let Some(h) = &app.demo {
        h.play(Scene::ManyAgents);
        h.drain();
    }
    app.pump_demo();
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.panel = PanelMode::Docked;
    app.ui.dock_to_fold = true;
    settle(&ctx, &mut app);
    let fold = ids(&ctx, "agents.fold.").into_iter().next().expect("a fold in the dock");
    let before = app.ui.dock_folds_open;
    click(&ctx, &mut app, hit(&ctx, &fold).center(), PointerButton::Primary);
    assert_ne!(app.ui.dock_folds_open, before, "a click opens it");
    settle(&ctx, &mut app);
    let fold_id = egui::Id::unique(&fold);
    for _ in 0..160 {
        if ctx.memory(|m| m.focused()) == Some(fold_id) {
            // The dock scrolls while revealing a newly focused disclosure.
            // Responses and anchors can describe different settling frames.
            settle(&ctx, &mut app);
            break;
        }
        key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    }
    let focused = focused_control(&ctx);
    assert_eq!(focused.id, fold_id);
    assert!(crate::ux::fully_visible(&focused), "the focused disclosure is fully revealed");
    assert_eq!(focused.rect, hit(&ctx, &fold));
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.ui.dock_folds_open, before, "Enter closes it");
}

#[test]
fn the_docks_siblings_fold_opens_independently_of_workers() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    if let Some(h) = &app.demo {
        h.play(Scene::ManyAgents);
        h.drain();
    }
    app.pump_demo();
    app.apply(vec![Action::Open(threads::billing())]);
    app.ui.panel = PanelMode::Docked;
    app.ui.dock_to_fold = true;
    settle(&ctx, &mut app);
    let workers = app.ui.dock_folds_open;
    assert!(!app.ui.dock_siblings_open);
    click(&ctx, &mut app, hit(&ctx, "agents.fold.siblings").center(), PointerButton::Primary);
    assert!(app.ui.dock_siblings_open);
    assert_eq!(app.ui.dock_folds_open, workers);
}

/// A pull request's link opens the pull request.
#[test]
fn a_pull_request_link_opens_it() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    // The orchestrator, docked: its workers' pull requests in the dock and the sidebar.
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.panel = PanelMode::Docked;
    let keys: Vec<_> = app.client.state.threads.keys().cloned().collect();
    app.client.forge_visible(&keys, STORY_NOW);
    if let Some(h) = app.demo.clone() {
        h.drain();
    }
    app.pump_demo();
    settle(&ctx, &mut app);
    // A row's link (its widget, by the id pr_ui gives it): the sidebar's or the dock's.
    let links: Vec<Rect> = app.client.state.threads.keys().flat_map(|k| ["side", "dock"].map(|salt| ctx.read_response(egui::Id::unique(("pr-link", salt, k.to_string()))))).flatten().map(|r| r.rect).collect();
    let rect = *links.first().expect("a row with a pull request");
    let n = app.ui.applied.len();
    click(&ctx, &mut app, rect.center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::OpenUrl(_) | Action::OpenCreatePr(_))), "{:?}", since(&app, n));
}

/// A mirrored request's origin: the worker's name opens the worker's thread at the request,
/// as the card's Open does.
#[test]
fn a_mirrored_requests_origin_link_opens_the_worker() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let root = threads::orchestrator();
    app.apply(vec![Action::Open(root.clone())]);
    app.client.set_showing(vec![root]);
    app.pump_demo();
    settle(&ctx, &mut app);
    let link = ids(&ctx, "transcript.card.").into_iter().find(|k| k.ends_with(".originLink")).expect("a mirrored request");
    let n = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, &link).center(), PointerButton::Primary);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::OpenAt(k, Some(_)) if *k == threads::index())), "{:?}", since(&app, n));
}

/// Several saved hubs: the badge after the wordmark opens the hub menu, whose row switches
/// hub. Drawn without applying, so no hub is attached.
#[cfg(feature = "hub")]
#[test]
fn the_hub_badge_switches_hub() {
    use crate::app::hubs::{SavedHub, SavedHubs};
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let remote = SavedHub { address: Some("lab:47380".into()), label: Some("Lab".into()), ..Default::default() };
    app.desk_hubs = Some(crate::app::DeskHubs::for_test(SavedHubs::in_memory(vec![SavedHub::default(), remote], 0)));
    let side = Rect::from_min_size(Pos2::ZERO, vec2(280.0, 800.0));
    let sidebar = |app: &mut HirdApp, events: Vec<Event>| {
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(RawInput { screen_rect: screen(), events, ..Default::default() }, |ui| {
            let map = hird_core::attention::AttentionMap::compute(&app.client.state);
            crate::sidebar::show(ui, app, &map, STORY_NOW, side, &mut actions);
        });
        out.textures_delta.clear();
        actions
    };
    for _ in 0..3 {
        sidebar(&mut app, Vec::new());
    }
    let press = |at: Pos2, pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let tap = |app: &mut HirdApp, at: Pos2| {
        let mut got = sidebar(app, vec![Event::PointerMoved(at)]);
        got.extend(sidebar(app, vec![press(at, true)]));
        got.extend(sidebar(app, vec![press(at, false)]));
        got.extend(sidebar(app, Vec::new()));
        got
    };
    let badge = hit(&ctx, "sidebar.bar.hub");
    tap(&mut app, badge.center());
    assert!(app.ui.hubs_menu, "the badge opens the hub menu");
    let row = hit(&ctx, "menu.item.hub.1");
    let got = tap(&mut app, row.center());
    assert!(got.iter().any(|a| matches!(a, Action::SelectHub(1))), "{got:?}");
    // By keyboard: the menu opens on the selected hub; Down, Enter picks the other.
    app.ui.hubs_menu = false;
    sidebar(&mut app, vec![Event::PointerGone]);
    tap(&mut app, badge.center());
    sidebar(&mut app, vec![Event::PointerGone]);
    let k = |key: Key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    sidebar(&mut app, vec![k(Key::ArrowDown)]);
    let got = sidebar(&mut app, vec![k(Key::Enter)]);
    assert!(got.iter().any(|a| matches!(a, Action::SelectHub(1))), "{got:?}");
}

/// An empty draft's Send is the disabled primary (the pressed plate, a muted label: ruling
/// D1) and does nothing on a click or on Enter, as before the refresh.
#[test]
fn an_empty_drafts_send_is_the_disabled_primary() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::parser();
    app.apply(vec![Action::Open(thread.clone())]);
    app.client.state.drafts.entry(thread).or_default().text.clear();
    settle(&ctx, &mut app);
    // Find Send's label and the plate under it in what is painted.
    let mut wf = eframe::Frame::_new_kittest();
    let mut out = ctx.run_ui(RawInput { screen_rect: screen(), ..Default::default() }, |ui| eframe::App::ui(&mut app, ui, &mut wf));
    out.textures_delta.clear();
    let p = app.p;
    let shapes: Vec<egui::Shape> = out.shapes.into_iter().map(|s| s.shape).collect();
    let label = shapes.iter().find_map(|s| match s {
        egui::Shape::Text(t) if t.galley.text() == "Send" => Some((t.pos, t.galley.rect.translate(t.pos.to_vec2()), t.fallback_color)),
        _ => None,
    }).expect("Send is drawn");
    let (_, rect, color) = label;
    let plate = shapes.iter().find_map(|s| match s {
        egui::Shape::Rect(r) if r.rect.contains_rect(rect) && r.rect.height() <= 40.0 => Some(r.fill),
        _ => None,
    });
    assert_eq!(plate, Some(p.pressed), "the disabled primary's plate");
    assert_eq!(color, p.unavailable, "its label muted");
    let n = app.ui.applied.len();
    click(&ctx, &mut app, rect.center(), PointerButton::Primary);
    assert!(!since(&app, n).iter().any(|a| matches!(a, Action::Send(_) | Action::SendNow(_))), "a click on it does nothing: {:?}", since(&app, n));
    // Enter in the empty composer: nothing reaches the hub (an empty draft is not sent).
    let starts = |app: &HirdApp| app.demo.as_ref().unwrap().requests().iter().filter(|(_, m, _)| m == "turn/start").count();
    let before = starts(&app);
    app.ui.focus_composer = true;
    settle(&ctx, &mut app);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    app.pump_demo();
    assert_eq!(starts(&app), before, "Enter sends nothing");
}

/// The keyboard for what the pointer tests drive: the strip group's New Thread (Shift+F10,
/// Enter), the popover's Play the story and the story's first moment (Enter on the cursor
/// row), and Undock (Tab, Enter).
#[test]
fn menus_and_the_dock_by_keyboard() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.sidebar.collapsed = true;
    settle(&ctx, &mut app);
    // The strip group's menu: Shift+F10 on the focused group, Enter on its first row.
    let anchor = ids(&ctx, "sidebar.group.g|p:").into_iter().next().expect("a project group in the strip");
    let id = anchor.trim_start_matches("sidebar.group.").to_owned();
    tab_to(&ctx, &mut app, hit(&ctx, &anchor));
    key(&ctx, &mut app, Key::F10, Modifiers::SHIFT);
    assert_eq!(app.ui.menu, Some(Menu::Header(format!("strip:{id}"))), "Shift+F10 opens the group's menu");
    let n = app.ui.applied.len();
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::NewAt { .. })), "{:?}", since(&app, n));
    // The popover: Enter on the Usage and hub button, Enter on Play the story, Enter on the
    // story's first moment.
    app.ui.menu = None;
    app.ui.sidebar.collapsed = false;
    settle(&ctx, &mut app);
    tab_to(&ctx, &mut app, hit(&ctx, "sidebar.footer.status"));
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    settle(&ctx, &mut app);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.ui.menu, Some(Menu::Demo), "Enter on Play the story");
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Scene(s) if *s == Scene::ALL[0])), "{:?}", since(&app, n));
    // Undock: Tab to it, Enter.
    app.ui.menu = None;
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.panel = PanelMode::Docked;
    settle(&ctx, &mut app);
    let n = app.ui.applied.len();
    tab_to(&ctx, &mut app, hit(&ctx, "agents.undock"));
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Panel(PanelInput::Undock))), "{:?}", since(&app, n));
}

/// Dock by keyboard: Tab onto a pill icon opens its card; Enter (or Down) moves the focus to
/// the card's first control, Dock; Tab walks on to Mark all as read; Esc gives the focus back
/// to the pill's icon and closes the card; then Enter on Dock docks.
#[test]
fn the_pill_hands_the_keyboard_to_its_card() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Open(threads::orchestrator())]);
    app.ui.panel = PanelMode::Pill;
    settle(&ctx, &mut app);
    frame(&ctx, &mut app, vec![Event::PointerGone]);
    let mut tabs = 0;
    while app.ui.panel != PanelMode::Card {
        key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        tabs += 1;
        assert!(tabs < 150, "Tab never reaches the pill");
    }
    settle(&ctx, &mut app);
    assert_eq!(app.ui.panel, PanelMode::Card, "the card stays open while the keyboard is on the pill");
    let focused = |ctx: &egui::Context| ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| r.rect);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    settle(&ctx, &mut app);
    let dock = hit(&ctx, "agents.dock-button");
    assert_eq!(focused(&ctx), Some(dock), "Enter: the focus on Dock");
    // Tab: the card's next control (Mark all as read when something is unseen, else its first
    // row); the card stays open.
    key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    settle(&ctx, &mut app);
    let next = focused(&ctx).expect("a control in the card has the focus");
    assert_ne!(next, dock);
    assert!(next.left() >= dock.left() - 300.0 && next.right() <= 1280.0, "{next:?}");
    assert_eq!(app.ui.panel, PanelMode::Card, "the card stays open while a control in it has the focus");
    // Esc: back to the pill's icon, the card closed (and staying closed).
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    settle(&ctx, &mut app);
    assert_eq!(app.ui.panel, PanelMode::Pill, "Esc closes the card");
    let on = focused(&ctx).expect("a focused widget");
    assert!(on.left() > 1180.0 && on.width() <= hird_core::agents::PILL_WIDTH, "the pill's icon has the focus: {on:?}");
    // Down this time, then Enter on Dock.
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    settle(&ctx, &mut app);
    assert_eq!(focused(&ctx), Some(hit(&ctx, "agents.dock-button")), "Down: the focus on Dock");
    let n = app.ui.applied.len();
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(since(&app, n).iter().any(|a| matches!(a, Action::Panel(PanelInput::Dock))), "{:?}", since(&app, n));
    assert_eq!(app.ui.panel, PanelMode::Docked);
}

/// While a turn runs, an empty draft's Send now is disabled too (muted, no plate of its own as
/// a quiet button): a click dispatches nothing and Ctrl+Enter sends nothing now.
#[test]
fn an_empty_drafts_send_now_is_disabled() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let billing = threads::billing();
    app.apply(vec![Action::Open(billing.clone())]);
    app.pump_demo();
    let hub = app.demo.clone().unwrap();
    hub.play(Scene::QueueWhileRunning);
    app.pump_demo();
    assert!(hird_core::queue::running(&app.client.state, &billing));
    app.client.state.drafts.entry(billing.clone()).or_default().text.clear();
    settle(&ctx, &mut app);
    let mut wf = eframe::Frame::_new_kittest();
    let mut out = ctx.run_ui(RawInput { screen_rect: screen(), ..Default::default() }, |ui| eframe::App::ui(&mut app, ui, &mut wf));
    out.textures_delta.clear();
    // The composer's own (the queued messages above it have one each).
    let composer = hit(&ctx, "composer");
    let label = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == hird_core::queue::SEND_NOW && composer.contains(t.pos) => Some((t.galley.rect.translate(t.pos.to_vec2()), t.fallback_color)),
        _ => None,
    });
    let (rect, color) = label.expect("Send now is offered in the composer while the turn runs");
    assert_eq!(color, app.p.unavailable, "its label muted");
    let n = app.ui.applied.len();
    click(&ctx, &mut app, rect.center(), PointerButton::Primary);
    app.ui.focus_composer = true;
    settle(&ctx, &mut app);
    key(&ctx, &mut app, Key::Enter, Modifiers { ctrl: true, command: true, ..Modifiers::NONE });
    assert!(!since(&app, n).iter().any(|a| matches!(a, Action::SendNow(_))), "{:?}", since(&app, n));
}

#[test]
fn muted_and_archived_headings_reveal_only_their_own_threads() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let muted = threads::billing();
    let archived = threads::notes();
    let current = threads::fix();
    app.open(&current, None);
    for _ in 0..6 { app.pump_demo(); }
    app.client.state.threads.retain(|k, _| [ &muted, &archived, &current ].contains(&k));
    let summary = &mut app.client.state.threads.get_mut(&muted).expect("muted fixture").summary;
    summary.spawned_by = None;
    app.client.set_muted(&muted, true);
    app.client.archive(&archived);
    app.pump_demo();
    app.ui.muted_open = false;
    app.ui.archived_open = false;
    settle(&ctx, &mut app);

    let muted_row = format!("sidebar.row.{muted}");
    let archived_row = format!("sidebar.row.{archived}");
    assert!(!drawn(&ctx, &muted_row) && !drawn(&ctx, &archived_row));
    click(&ctx, &mut app, hit(&ctx, "sidebar.group.muted").center(), PointerButton::Primary);
    assert!(app.ui.muted_open && drawn(&ctx, &muted_row));
    assert!(!app.ui.archived_open && !drawn(&ctx, &archived_row));
    click(&ctx, &mut app, hit(&ctx, "sidebar.group.archived").center(), PointerButton::Primary);
    assert!(app.ui.archived_open && drawn(&ctx, &archived_row));
    click(&ctx, &mut app, hit(&ctx, "sidebar.group.muted").center(), PointerButton::Primary);
    assert!(!app.ui.muted_open && !drawn(&ctx, &muted_row));
    assert!(app.ui.archived_open && drawn(&ctx, &archived_row));
    click(&ctx, &mut app, hit(&ctx, "sidebar.group.archived").center(), PointerButton::Primary);
    assert!(!app.ui.archived_open && !drawn(&ctx, &archived_row));
    assert_eq!(app.client.state.selected_thread(), Some(&current));
}


#[test]
fn transcript_links_open_the_exact_uri_by_pointer_or_keyboard_and_preserve_selection() {
    use hird_core::selection::Unit;

    const URL: &str = "https://example.com/reader?q=frame%20length#output";
    const NEXT: &str = "http://example.com/next";
    let message = format!("Read the [**provider** notes]({URL}) then [continue]({NEXT}). [Unsupported](ftp://example.com/reader) stays text.");
    let expected_text = "Read the provider notes then continue. Unsupported stays text.";
    for keyboard in [false, true] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let thread = threads::fix();
        app.open(&thread, None);
        for _ in 0..6 { app.pump_demo(); }
        let item = serde_json::from_value(serde_json::json!({
            "id":"links-fixture", "turnId":"f-t1", "status":"completed", "kind":"agentMessage", "text":message
        })).unwrap();
        app.client.state.transcripts.get_mut(&thread).unwrap().replace_all(vec![item], 100_000);
        settle(&ctx, &mut app);

        let actions: fn(&HirdApp) -> Vec<&str> = |app| app.ui.applied.iter().filter_map(|a| {
            if let Action::OpenUrl(url) = a { Some(url.as_str()) } else { None }
        }).collect();
        assert!(actions(&app).is_empty());
        let anchors = anchors::snapshot(&ctx);
        let first = anchors["transcript.link.0"];
        let next = anchors["transcript.link.1"];
        let unsupported = anchors["transcript.link.2"];
        assert_eq!(first.hit, first.text);
        assert!(first.hit.unwrap().width() > 40.0, "formatted runs share one link");
        assert!(unsupported.hit.is_none());

        if keyboard {
            tab_to(&ctx, &mut app, first.hit.unwrap());
            key(&ctx, &mut app, Key::Space, Modifiers::NONE);
            assert!(actions(&app).is_empty());
            key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
            assert_eq!(actions(&app), [URL]);
            key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
            let focused = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).unwrap();
            assert_eq!(focused.rect, next.hit.unwrap());
            key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
        } else {
            click(&ctx, &mut app, first.hit.unwrap().center(), PointerButton::Primary);
            assert_eq!(actions(&app), [URL]);
            click(&ctx, &mut app, next.hit.unwrap().center(), PointerButton::Primary);
        }
        assert_eq!(actions(&app), [URL, NEXT]);

        click(&ctx, &mut app, unsupported.text.unwrap().center(), PointerButton::Primary);
        assert_eq!(actions(&app), [URL, NEXT]);
        let text = app.ui.textsel.drawn(Unit::new(0, 0)).unwrap();
        let start = egui::pos2(text.left() + 0.25, text.center().y);
        let end = egui::pos2(text.right() - 0.25, text.center().y);
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for pos in [start, first.hit.unwrap().center()] {
            frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
            frame(&ctx, &mut app, vec![button(pos, true)]);
            frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
            frame(&ctx, &mut app, vec![button(end, false)]);
            assert_eq!(actions(&app), [URL, NEXT]);
        }
        assert!(app.ui.textsel.copy(|_| Vec::new()).contains("notes then continue."));
        frame(&ctx, &mut app, vec![Event::PointerMoved(start), button(start, true)]);
        frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
        frame(&ctx, &mut app, vec![button(end, false)]);
        assert_eq!(app.ui.textsel.copy(|_| Vec::new()), expected_text);
        assert_eq!(actions(&app), [URL, NEXT]);
    }
}

#[test]
fn transcript_worktree_link_opens_the_files_pane_at_its_line() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.apply(vec![Action::Scene(Scene::SidePanes)]);
    app.pump_demo();
    let thread = threads::users();
    app.open(&thread, None);
    for _ in 0..6 { app.pump_demo(); }
    let path = "services/users/src/handlers.rs";
    let item = serde_json::from_value(serde_json::json!({
        "id":"file-link", "turnId":"f-t1", "status":"completed", "kind":"agentMessage",
        "text":format!("[Handler]({path}:3) [outside](/etc/passwd)")
    })).unwrap();
    app.client.state.transcripts.get_mut(&thread).unwrap().replace_all(vec![item], 100_000);
    settle(&ctx, &mut app);
    assert!(anchors::snapshot(&ctx)["transcript.link.1"].hit.is_none());
    let link = hit(&ctx, "transcript.link.0").center();
    click(&ctx, &mut app, link, PointerButton::Secondary);
    assert!(drawn(&ctx, "transcript.link.0.copy"));
    assert!(!drawn(&ctx, "menu.surface.transcript.message"));
    assert!(app.ui.applied.iter().all(|a| !matches!(a, Action::OpenWorktreeLink(..))));
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    click(&ctx, &mut app, link, PointerButton::Primary);
    let area = &app.browsers.areas[&thread];
    assert!(area.tabs.iter().any(|t| t.id == area.active && t.kind == crate::file_pane::TabKind::File(path.into())));
    for _ in 0..100 {
        app.pump_demo();
        app.browsers.tick(&mut app.client, Some(&thread), std::time::Instant::now());
        app.browsers.finish_file_jobs();
        frame(&ctx, &mut app, Vec::new());
        if drawn(&ctx, "pane.file.linked_line") { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let area = &app.browsers.areas[&thread];
    let tab = area.tabs.iter().find(|t| t.id == area.active).unwrap();
    assert!(drawn(&ctx, "pane.file.linked_line"),
        "file loaded={}, loading={}, error={:?}, pending line={:?}",
        tab.document.is_some(), tab.loading, tab.error, tab.file_line_jump);
}

#[test]
fn a_wrapped_transcript_link_has_multiple_hits_and_one_focus_stop() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::fix();
    app.open(&thread, None);
    for _ in 0..6 { app.pump_demo(); }
    let link = "https://example.com/long";
    let label = "A readable wrapped link ".repeat(6);
    let item = serde_json::from_value(serde_json::json!({
        "id":"wrapped-link", "turnId":"f-t1", "status":"completed", "kind":"agentMessage",
        "text":format!("[{}]({link}) [Next](https://example.com/next)", label.trim_end())
    })).unwrap();
    app.client.state.transcripts.get_mut(&thread).unwrap().replace_all(vec![item], 100_000);
    settle(&ctx, &mut app);
    let before = app.ui.applied.len();
    let first = hit(&ctx, "transcript.link.0");
    let second = hit(&ctx, "transcript.link.0.line.1");
    assert!(first.bottom() <= second.center().y);
    click(&ctx, &mut app, second.center(), PointerButton::Primary);
    let opened = since(&app, before).iter().filter(|a| matches!(a, Action::OpenUrl(_))).collect::<Vec<_>>();
    assert!(matches!(opened.as_slice(), [Action::OpenUrl(url)] if url == link));
    let at = || ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| r.rect);
    assert_eq!(at(), Some(first));
    key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    assert_eq!(at(), Some(hit(&ctx, "transcript.link.1")));
}

fn narrow_frame(ctx: &egui::Context, app: &mut HirdApp, events: Vec<Event>) {
    let size = app.ui.layout_size.unwrap_or_else(|| Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE));
    window_frame(ctx, app, RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), events, ..Default::default() });
}

fn narrow_fixture(ctx: &egui::Context, scene: &str) -> HirdApp {
    let mut app = app(ctx);
    crate::screenshot::setup(&mut app, &format!("{scene}@e-pane"));
    for _ in 0..7 {
        app.pump_demo();
        narrow_frame(ctx, &mut app, Vec::new());
    }
    app
}

/// A full hit belongs to its owner and receives the click outside any neighbouring surface.
fn narrow_hit(ctx: &egui::Context, id: &str) -> Rect {
    let hit = anchors::snapshot(ctx).get(id).and_then(|a| a.hit).unwrap_or_else(|| panic!("{id} has no hit"));
    let regions = anchors::regions(ctx);
    let chat = &regions["chat"];
    assert!(chat.contains_rect(hit), "{id} exceeds chat {chat:?}: {hit:?}");
    assert!(!regions["pane"].intersect(hit).is_positive(), "{id} is behind the pane");
    assert!(!regions["sidebar"].intersect(hit).is_positive(), "{id} is behind the sidebar");
    hit
}

fn narrow_click(ctx: &egui::Context, app: &mut HirdApp, at: Pos2) {
    narrow_frame(ctx, app, vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        narrow_frame(ctx, app, vec![Event::PointerButton {
            pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
    for _ in 0..3 {
        narrow_frame(ctx, app, Vec::new());
    }
}

fn narrow_key(ctx: &egui::Context, app: &mut HirdApp, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        narrow_frame(ctx, app, vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
    }
    for _ in 0..3 {
        narrow_frame(ctx, app, vec![]);
    }
}

fn focused_control(ctx: &egui::Context) -> egui::Response {
    let id = ctx.memory(|m| m.focused()).expect("keyboard focus");
    ctx.read_response(id).expect("focused widget drawn")
}

fn narrow_tab_to_anchor(ctx: &egui::Context, app: &mut HirdApp, anchor: &str, reverse: bool) -> egui::Response {
    for _ in 0..160 {
        let response = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id));
        if let (Some(response), Some(target)) = (response, anchors::snapshot(ctx).get(anchor))
            && target.hit.is_some_and(|hit| hit.center().distance(response.rect.center()) < 1.0)
        {
            assert!(crate::ux::fully_visible(&response), "{anchor}: {response:?}");
            return response;
        }
        narrow_key(ctx, app, Key::Tab, if reverse { Modifiers::SHIFT } else { Modifiers::NONE });
    }
    panic!("Tab never reached {anchor}");
}

#[test]
fn shell_keyboard_sweep_keeps_tab_stops_inside_their_clips() {
    // The review runner supplies the full capture index's minimum-size scene IDs. The
    // default matrix also runs in an ordinary checkout without the screenshot archive.
    let default = concat!(
        "01@e-pane,05@choices@e-pane,05@unknown@e-pane,10@e-pane,19@e-pane,19@e-min,20@e-pane,25@budget@e-pane,",
        "38@attachment-scroll@e-pane,74@e-pane,86@e-pane,96@e-pane,141@e-min,143@e-min,",
        "narrow-720x1280-chat,narrow-720x600-chat,narrow-864x600-files,narrow-959x600-browser,",
        "narrow-960x600-browser,narrow-720x600-terminal,narrow-720x600-settings-pages,narrow-720x480-settings-keys,",
        "narrow-720x480-notices,narrow-540x480-attachments,narrow-360x480-attachments,",
        "narrow-360x480-settings-targets,narrow-540x600-question,narrow-720x480-dialog,",
        "narrow-720x600-providers,narrow-540x600-large-paste,narrow-360x600-budget,narrow-540x600-command,",
        "narrow-720x600-drawer,narrow-999-drawer,narrow-1000-inline,",
        "feedback-960-compaction@steps,feedback-960-compaction",
    );
    let scenes = std::env::var("HIRD_KEYBOARD_SWEEP").unwrap_or_else(|_| default.to_owned());
    let mut clipped = Vec::new();
    let mut checked = 0;
    let mut scene_count = 0;
    for scene in scenes.split(',') {
        scene_count += 1;
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, scene);
        for _ in 0..8 {
            app.pump_demo();
            narrow_frame(&ctx, &mut app, vec![]);
        }
        // The screenshot pins 25@actions to a particular crop. Users can scroll from it.
        app.ui.timeline.force_inset = None;
        let mut seen = std::collections::HashSet::new();
        for n in 0..260 {
            narrow_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
            let Some(id) = ctx.memory(|m| m.focused()) else { continue };
            let Some(response) = ctx.read_response(id) else {
                clipped.push(format!("{scene} tab {n} has no drawn response for {id:?}"));
                continue;
            };
            // Composite keyboard stops show their active row within their viewport. Their
            // responses include the surrounding group rather than one actionable row.
            let scrolls_its_own_text = app.open_composer().is_some_and(|draft| id == crate::composer::composer_id(&draft));
            if scrolls_its_own_text {
                // This response measures the whole text, including its own off-screen lines.
                // The visible editor is the actual keyboard stop.
                let snapshot = anchors::snapshot(&ctx);
                if !snapshot.get("composer.editor").and_then(|a| a.hit)
                    .is_some_and(|hit| hit.is_positive() && anchors::regions(&ctx)["composer"].contains_rect(hit))
                {
                    clipped.push(format!("{scene} tab {n} has no visible composer editor"));
                }
                checked += 1;
            } else if response.sense.senses_click() {
                checked += 1;
                if !crate::ux::fully_visible(&response) {
                    let matching: Vec<_> = anchors::snapshot(&ctx).into_iter().filter_map(|(name, anchor)| {
                        (anchor.hit == Some(response.interact_rect)).then_some(name)
                    }).collect();
                    clipped.push(format!("{scene} tab {n} {id:?} {matching:?}: {:?} inside {:?}", response.rect, response.interact_rect));
                }
            }
            if !seen.insert(id) { break; }
        }
    }
    assert!(checked > 50, "{checked} actionable stops visited");
    assert!(clipped.is_empty(), "{checked} stops visited\n{}", clipped.join("\n"));
    eprintln!("Keyboard sweep: {checked} actionable stops in {scene_count} scenes");
}

#[test]
fn narrow_browser_and_files_preserve_the_last_focused_view_and_draft_on_resize() {
    for (scene, pane_control) in [("pane-wide-browser", "pane.browser.address"), ("pane-wide-files", "pane.files.row.src")] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, scene);
        let thread = threads::orchestrator();
        let draft = "Continue after reviewing the project.";
        app.client.state.drafts.entry(thread.clone()).or_default().text = draft.into();
        app.ui.layout_size = Some(vec2(960.0, 600.0));
        for _ in 0..8 {
            app.pump_demo();
            narrow_frame(&ctx, &mut app, vec![]);
        }
        let area = &app.browsers.areas[&thread];
        let active = area.active;
        let tab = format!("pane.tab.{active}");
        let ratio = area.ratio;
        assert!(!drawn(&ctx, "pane.tab.chat"));
        assert!(drawn(&ctx, "shell.divider.pane"));
        let focused = if scene == "pane-wide-browser" {
            narrow_click(&ctx, &mut app, hit(&ctx, pane_control).center());
            focused_control(&ctx).id
        } else {
            narrow_tab_to_anchor(&ctx, &mut app, pane_control, false).id
        };
        app.ui.layout_size = Some(vec2(959.0, 600.0));
        for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
        assert!(!app.browsers.areas[&thread].chat);
        assert_eq!(focused_control(&ctx).id, focused);
        assert_eq!(app.browsers.areas[&thread].active, active);
        assert!(!drawn(&ctx, "composer.editor"));
        assert!(!drawn(&ctx, "shell.divider.pane"));
        narrow_click(&ctx, &mut app, hit(&ctx, "pane.tab.chat").center());
        assert!(app.browsers.areas[&thread].chat);
        assert!(drawn(&ctx, "composer.editor"));
        assert_eq!(app.client.state.drafts[&thread].text, draft);
        narrow_click(&ctx, &mut app, hit(&ctx, &tab).center());
        assert!(!app.browsers.areas[&thread].chat);
        assert_eq!(app.browsers.areas[&thread].active, active);
        app.ui.layout_size = Some(vec2(960.0, 600.0));
        for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
        assert!(drawn(&ctx, "shell.divider.pane"));
        assert!(drawn(&ctx, "composer.editor"));
        assert_eq!(app.browsers.areas[&thread].ratio, ratio);
        assert_eq!(app.client.state.drafts[&thread].text, draft);
    }
}

#[test]
fn narrow_pane_keeps_the_related_agents_card_reachable() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-720x600-browser-update");
    let thread = threads::orchestrator();
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    let trigger = hit(&ctx, "agents.compact");
    assert!(!trigger.intersect(hit(&ctx, "titlebar.update")).is_positive());
    assert!(app.ui.compact_agents_open.is_none());
    assert!(!app.browsers.areas[&thread].chat);
    narrow_click(&ctx, &mut app, trigger.center());
    assert_eq!(app.ui.compact_agents_open.as_ref(), Some(&thread));
    assert!(!ids(&ctx, "agents.row.").is_empty());
    narrow_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.ui.compact_agents_open.is_none());
    assert_eq!(focused_control(&ctx).rect, trigger);
    assert!(!app.browsers.areas[&thread].chat);
}

/// Exact boundary widths and intermediate samples exercise the update's wrapped row, the
/// compact trigger's move from strip to caption and the return to the reserved pill gutter.
const EMERGENCY_WIDTHS: [f32; 18] = [
    135., 136., 160., 171., 172., 192., 239., 240., 241., 255., 256., 257., 320., 360.,
    495., 496., 719., 720.,
];

fn emergency_fixture(ctx: &egui::Context, scene: &str, width: f32, height: f32) -> HirdApp {
    let mut app = app(ctx);
    crate::screenshot::setup(&mut app, scene);
    app.ui.layout_size = Some(vec2(width, height));
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(ctx, &mut app, vec![]);
    }
    app
}

fn emergency_audit_pill(ctx: &egui::Context, case: &str) {
    let foreground = anchors::foreground(ctx);
    if let Some(pill) = foreground.surfaces.get("agents.floating.pill") {
        for (id, anchor) in anchors::snapshot(ctx) {
            if let Some(hit) = anchor.hit && !id.starts_with("agents.pill.") {
                assert!(!pill.rect.shrink(0.05).intersect(hit).is_positive(), "{case} pill covers {id}: {hit:?}");
            }
        }
    }
}

#[test]
fn narrow_emergency_composer_centres_dispatch_only_the_named_action() {
    for width in EMERGENCY_WIDTHS {
        for height in [480.0, 600.0] {
            for (scene, id) in [
                ("narrow-135-caption", "composer.action.stop"),
                ("narrow-135-caption", "composer.action.queue"),
                ("feedback-1280-send-ready", "composer.action.send"),
                ("38", "composer.attachment.3.retry"),
                ("38", "composer.attachment.3.remove"),
            ] {
                let ctx = egui::Context::default();
                let mut app = emergency_fixture(&ctx, scene, width, height);
                let case = format!("{width}×{height} {id}");
                if scene == "38" {
                    // Keep the known failed upload and its live attachment controls in view.
                    app.client.state.drafts.get_mut(&threads::billing()).unwrap().attachments.retain(|a| a.id == 3);
                    for _ in 0..4 { narrow_frame(&ctx, &mut app, vec![]); }
                }
                emergency_audit_pill(&ctx, &case);
                let anchor = anchors::snapshot(&ctx).get(id).and_then(|a| a.hit)
                    .unwrap_or_else(|| panic!("{case} has no hit"));
                let key = app.client.state.selected_thread().unwrap().clone();
                let before = app.ui.applied.len();
                let hub = app.demo.clone().unwrap();
                let emitted_before = hub.requests().len();
                let at = anchor.center();
                narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
                let hovered = ctx.interaction_snapshot(|s| s.hovered.iter().copied().collect::<Vec<_>>());
                let moved = anchors::snapshot(&ctx);
                let moved_hit = moved.get(id).and_then(|a| a.hit);
                for pressed in [true, false] {
                    narrow_frame(&ctx, &mut app, vec![Event::PointerButton {
                        pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                    }]);
                }
                let clicked = ctx.interaction_snapshot(|s| s.clicked);
                for _ in 0..3 { narrow_frame(&ctx, &mut app, vec![]); }
                let operations: Vec<_> = since(&app, before).iter().filter(|action| matches!(action,
                    Action::Stop(_) | Action::Send(_) | Action::SendNow(_) | Action::Respond { .. } |
                    Action::Open(_) | Action::OpenAt(_, _) | Action::RetryAttachment(_, _) | Action::RemoveAttachment(_, _))).collect();
                let draft = hird_core::attachments::DraftRef::Thread(key.clone());
                assert!(match (id, operations.as_slice()) {
                    ("composer.action.stop", [Action::Stop(k)]) => *k == key,
                    ("composer.action.send" | "composer.action.queue", [Action::Send(k)]) => *k == key,
                    ("composer.attachment.3.retry", [Action::RetryAttachment(d, 3)]) => *d == draft,
                    ("composer.attachment.3.remove", [Action::RemoveAttachment(d, 3)]) => *d == draft,
                    _ => false,
                }, "{case} at {at:?}, moved {moved_hit:?}, hovered {hovered:?}, clicked {clicked:?}, all actions {:?}, geometry {:?}", since(&app, before), ["composer", "composer.attachment.3", "composer.attachments.viewport", "thread.transcript"].map(|name| moved.get(name).map(|a| a.visual)));
                if id == "composer.action.stop" {
                    let requests = hub.requests();
                    let interrupts: Vec<_> = requests[emitted_before..].iter().filter(|(_, method, _)| method == "turn/interrupt").collect();
                    assert_eq!(interrupts.len(), 1, "{case}");
                    assert_eq!(interrupts[0].2["threadId"], key.thread.as_str(), "{case}");
                }
            }
        }
    }
}

#[test]
fn narrow_emergency_request_centres_reach_the_exact_decision_after_scroll() {
    for width in EMERGENCY_WIDTHS {
        for height in [480.0, 600.0] {
            for (scene, request, kind, button, decision) in [
                ("01", "r-fix", "approval", "allow", "allow"),
                ("01", "r-fix", "approval", "allow-thread", "allow-thread"),
                ("01", "r-fix", "approval", "deny", "deny"),
                ("25@budget", "r-perm", "permission", "allow", "allow"),
                ("25@budget", "r-perm", "permission", "always", "allow"),
                ("25@budget", "r-perm", "permission", "deny", "deny"),
            ] {
                let ctx = egui::Context::default();
                let mut app = emergency_fixture(&ctx, scene, width, height);
                let id = format!("transcript.card.{request}.{kind}:{button}");
                let case = format!("{width}×{height} {id}");
                let key = match kind {
                    "approval" => threads::fix(),
                    _ => threads::orchestrator(),
                };
                let before = app.ui.applied.len();
                for direction in [-1.0, 1.0] {
                    for _ in 0..900 {
                        let visible = || anchors::snapshot(&ctx).get(&id).and_then(|a| a.hit)
                            .filter(|hit| hit.height() >= 8.0).is_some();
                        if visible() {
                            // A wheel pulse can continue as momentum after the first paint.
                            // Click the hit after the user has stopped scrolling.
                            narrow_frame(&ctx, &mut app, vec![Event::PointerGone]);
                            for _ in 0..12 { narrow_frame(&ctx, &mut app, vec![]); }
                            if visible() { break; }
                        }
                        let view = anchors::snapshot(&ctx).get("thread.transcript")
                            .unwrap_or_else(|| panic!("{case} has no transcript viewport")).visual;
                        let pointer = Pos2::new(view.left() + 16.0, view.center().y);
                        narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(pointer), Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, direction * (view.height() * 0.30).clamp(6.0, 64.0)),
                            modifiers: Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
                        }]);
                    }
                }
                emergency_audit_pill(&ctx, &case);
                let hit = anchors::snapshot(&ctx).get(&id).and_then(|a| a.hit)
                    .unwrap_or_else(|| panic!("{case} not revealed by scrolling, last position {:?}, viewport {:?}, selected {:?}",
                        app.ui.history.current().and_then(|e| e.anchor.as_ref()),
                        anchors::snapshot(&ctx).get("thread.transcript"), app.client.state.selected_thread()));
                narrow_click(&ctx, &mut app, hit.center());
                let actual = since(&app, before);
                assert_eq!(actual.iter().filter(|a| matches!(a, Action::Respond { .. })).count(), 1, "{case}: {actual:?}");
                assert!(actual.iter().any(|a| matches!(a, Action::Respond { key: owner, request: req, response, .. }
                    if *owner == key && req.as_str() == request
                    && {
                        let response = serde_json::to_value(response).unwrap();
                        response["decision"] == decision
                            && (kind != "permission" || response["alwaysAllow"] == (button == "always"))
                    })), "{case}: {actual:?}");
                assert!(!actual.iter().any(|a| matches!(a, Action::Open(_) | Action::OpenAt(_, _) | Action::JumpToEnd(_))), "{case}: {actual:?}");
            }
        }
    }
}

#[test]
fn narrow_emergency_agents_opens_from_the_strip_and_escape_restores_its_focus() {
    let ctx = egui::Context::default();
    let mut app = emergency_fixture(&ctx, "narrow-135-caption", 135.0, 480.0);
    let key = threads::orchestrator();
    let trigger = hit(&ctx, "agents.compact");
    assert_eq!(trigger.size(), Vec2::splat(32.0));
    assert!(anchors::regions(&ctx)["sidebar"].contains_rect(trigger));
    assert!(!drawn(&ctx, "agents.floating.pill"));

    narrow_click(&ctx, &mut app, trigger.center());
    assert_eq!(app.ui.compact_agents_open.as_ref(), Some(&key));
    let card = anchors::snapshot(&ctx)["agents.compact.card"].visual;
    assert!(Rect::from_min_size(Pos2::ZERO, vec2(135.0, 480.0)).contains_rect(card));
    assert!(drawn(&ctx, "agents.dock-button"));
    narrow_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.ui.compact_agents_open.is_none());
    assert_eq!(focused_control(&ctx).id, egui::Id::unique(("agents-compact", &key)));
    assert_eq!(hit(&ctx, "agents.compact"), trigger);
}

#[test]
fn narrow_conversation_remains_clickable_while_other_tabs_scroll() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-720x600-many-tabs");
    let thread = threads::orchestrator();
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    let conversation = hit(&ctx, "pane.tab.chat");
    let pos = conversation.right_center() + vec2(36.0, 0.0);
    let active = format!("pane.tab.{}", app.browsers.areas[&thread].active);
    let before = hit(&ctx, &active);
    assert!(!app.browsers.areas[&thread].chat);
    narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
    for _ in 0..4 {
        narrow_frame(&ctx, &mut app, vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point, delta: vec2(400.0, 0.0), modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
        }]);
    }
    let after = anchors::snapshot(&ctx).get(&active).and_then(|anchor| anchor.hit);
    assert_ne!(Some(before), after, "the file and browser tabs scroll");
    assert_eq!(hit(&ctx, "pane.tab.chat"), conversation);
    narrow_click(&ctx, &mut app, conversation.center());
    assert!(app.browsers.areas[&thread].chat);
    assert!(drawn(&ctx, "composer.editor"));
}

#[test]
fn narrow_transcript_restores_the_exact_reading_offset_after_a_resize_round_trip() {
    for theme in [crate::theme::ThemeChoice::Dark, crate::theme::ThemeChoice::Light] {
        for (start, other) in [(960.0, 960.0), (960.0, 959.0), (999.0, 1000.0)] {
            let ctx = egui::Context::default();
            let mut app = narrow_fixture(&ctx, "25@budget");
            app.ui.theme = theme;
            let settle = |app: &mut HirdApp, width, passes| {
                app.ui.layout_size = Some(vec2(width, 600.0));
                for _ in 0..passes { narrow_frame(&ctx, app, vec![]); }
            };
            let reading = |app: &HirdApp| app.ui.history.current().and_then(|entry| entry.anchor.clone()).expect("reading position");
            app.ui.focus_card = None;
            app.ui.scroll_to = None;
            app.ui.scroll_end = false;
            app.ui.timeline.force_inset = Some(hird_core::history::Anchor { item: "p2".into(), offset: 134.0 });
            settle(&mut app, start, 8);
            app.ui.timeline.force_inset = None;
            settle(&mut app, start, 4);
            let original = reading(&app);
            assert_eq!(original.item.as_str(), "p2");
            assert!((original.offset - 134.0).abs() < 0.05, "{start}: {original:?}");
            settle(&mut app, other, 8);
            settle(&mut app, start, 8);
            let returned = reading(&app);
            assert_eq!(returned.item, original.item, "{start} → {other} → {start}");
            assert!((returned.offset - original.offset).abs() < 0.05,
                "{start} → {other} → {start}: {original:?} became {returned:?}");
        }
    }
}

#[test]
fn narrow_tab_clicks_select_at_the_right_edge_without_closing_any_tab() {
    for width in [720.0, 864.0, 959.0] {
        for count in [4, 8, 20] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, "narrow-720x600-browser-update");
            app.ui.layout_size = Some(vec2(width, 600.0));
            let thread = threads::orchestrator();
            for i in 4..count {
                let added = app.browsers.insert(&thread);
                app.browsers.tab_mut(&thread, added).unwrap().title = format!("Workspace tab {}", i + 1);
            }
            let tab_ids = |app: &HirdApp| app.browsers.areas[&thread].tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
            let expected = tab_ids(&app);
            assert_eq!(expected.len(), count);
            for _ in 0..8 {
                app.pump_demo();
                narrow_frame(&ctx, &mut app, vec![]);
            }
            let pinned = hit(&ctx, "pane.tab.chat");
            narrow_tab_to_anchor(&ctx, &mut app, "pane.tab.chat", false);
            for (i, next) in expected.iter().enumerate() {
                narrow_key(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
                let id = format!("pane.tab.{next}");
                let state = anchors::snapshot(&ctx);
                audit_tab_targets(&ctx, &format!("{width} × {count}"));
                assert_eq!(hit(&ctx, "pane.tab.chat"), pinned);
                let response = focused_control(&ctx);
                let target = state[&id].hit.unwrap();
                assert_eq!(response.rect, target, "{width} × {count}: tab {i} ({next})");
                assert!(app.browsers.areas[&thread].chat || app.browsers.areas[&thread].active != *next);
                assert!(!drawn(&ctx, &format!("{id}.close")));
                let at = Pos2::new(target.right() - 12.0, target.center().y);
                narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
                assert_eq!(hit(&ctx, &id), target, "hover keeps the select hit");
                assert!(!drawn(&ctx, &format!("{id}.close")));
                narrow_click(&ctx, &mut app, at);
                assert_eq!(app.browsers.areas[&thread].active, *next);
                assert!(!app.browsers.areas[&thread].chat);
                assert_eq!(tab_ids(&app), expected, "primary click must select without closing");
                audit_tab_targets(&ctx, &format!("{width} × {count} selected"));
            }

            // The context menu keeps Close available from the keyboard on an inactive tab.
            narrow_key(&ctx, &mut app, Key::ArrowLeft, Modifiers::NONE);
            narrow_key(&ctx, &mut app, Key::F10, Modifiers::SHIFT);
            assert!(drawn(&ctx, "menu.item.pane.tab.close"));
            narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
            let mut remaining = expected;
            remaining.remove(count - 2);
            assert_eq!(tab_ids(&app), remaining);
        }
    }
}

fn audit_tab_targets(ctx: &egui::Context, case: &str) {
    use hird_core::design::{pane, row};
    let state = anchors::snapshot(ctx);
    for (id, tab) in state.iter().filter(|(id, _)| {
        id.strip_prefix("pane.tab.").is_some_and(|suffix| suffix == "chat" || suffix.parse::<u64>().is_ok())
    }) {
        assert!(tab.visual.width() >= pane::TAB_MIN - 0.05, "{case} {id}: {:?}", tab.visual);
        let select = tab.hit.expect("a visible tab has a select hit");
        if let Some(close) = state.get(&format!("{id}.close")).and_then(|anchor| anchor.hit) {
            assert_eq!(close.size(), Vec2::splat(row::ICON_HIT));
            assert!(select.width() > close.width() && !select.intersect(close).is_positive(),
                "{case} {id} has no separate selection hit");
            assert!(tab.visual.contains_rect(close));
        }
    }
}

#[test]
fn narrow_search_edits_the_same_text_and_caret_on_the_first_frame_after_each_crossing() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-1000-inline");
    let field = crate::sidebar::search_field_id();
    let saved = app.ui.sidebar;
    assert!(!saved.collapsed);
    ctx.memory_mut(|m| m.request_focus(field));
    app.ui.layout_size = Some(vec2(999.0, 600.0));
    narrow_frame(&ctx, &mut app, vec![]);
    assert!(app.ui.sidebar_drawer.is_none(), "stale focus alone does not open a drawer");
    app.ui.layout_size = Some(vec2(1000.0, 600.0));
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    ctx.memory_mut(|m| m.surrender_focus(field));
    app.ui.layout_size = Some(vec2(999.0, 600.0));
    narrow_frame(&ctx, &mut app, vec![]);
    assert!(app.ui.sidebar_drawer.is_none(), "resizing elsewhere does not open the drawer");
    app.ui.layout_size = Some(vec2(1000.0, 600.0));
    narrow_frame(&ctx, &mut app, vec![]);
    narrow_click(&ctx, &mut app, hit(&ctx, "sidebar.search").center());
    assert_eq!(focused_control(&ctx).id, field);
    narrow_frame(&ctx, &mut app, vec![Event::Text("bilng".into())]);
    assert_eq!(app.ui.search, "bilng");
    for _ in 0..2 { narrow_key(&ctx, &mut app, Key::ArrowLeft, Modifiers::NONE); }
    let caret = || egui::TextEdit::load_state(&ctx, field).unwrap().cursor.char_range().unwrap().primary.index.0;
    assert_eq!(caret(), 3);

    app.ui.layout_size = Some(vec2(999.0, 600.0));
    narrow_frame(&ctx, &mut app, vec![Event::Text("l".into())]);
    assert!(app.ui.sidebar_drawer.is_some());
    assert_eq!(focused_control(&ctx).id, field);
    assert_eq!(app.ui.search, "billng");
    assert_eq!(caret(), 4);

    app.ui.layout_size = Some(vec2(1000.0, 600.0));
    narrow_frame(&ctx, &mut app, vec![Event::Text("i".into())]);
    assert!(app.ui.sidebar_drawer.is_none());
    assert_eq!(focused_control(&ctx).id, field);
    assert_eq!(app.ui.search, "billing");
    assert_eq!(caret(), 5);
    assert_eq!((app.ui.sidebar.width, app.ui.sidebar.collapsed), (saved.width, saved.collapsed));
}

#[test]
fn narrow_panel_terminal_switches_views_without_replacing_the_session() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::terminal(&mut app, "panel-open");
    let thread = threads::orchestrator();
    let session = app.browsers.terms.panel(&thread).unwrap().active;
    app.browsers.terms.focus = Some(session);
    app.ui.layout_size = Some(vec2(1000.0, 720.0));
    for _ in 0..7 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    assert_eq!(crate::preview_ui::on_screen(&app).panel, Some(session));
    assert_eq!(focused_control(&ctx).id, crate::terminal_ui::widget_id(session));
    let cwd = app.browsers.terms.get(session).unwrap().cwd.clone();
    let before = app.demo.as_ref().unwrap().requests().len();

    app.ui.layout_size = Some(vec2(720.0, 600.0));
    for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
    let on_screen = crate::preview_ui::on_screen(&app);
    assert_eq!(on_screen.panel, None);
    assert_eq!(on_screen.tab.and_then(|(_, session)| session), Some(session));
    assert_eq!(focused_control(&ctx).id, crate::terminal_ui::widget_id(session));
    let tab = app.browsers.areas[&thread].active;
    narrow_click(&ctx, &mut app, hit(&ctx, "pane.tab.chat").center());
    assert!(drawn(&ctx, "composer.editor"));
    assert_eq!(crate::preview_ui::on_screen(&app).tab, None);
    narrow_click(&ctx, &mut app, hit(&ctx, &format!("pane.tab.{tab}")).center());
    assert_eq!(crate::preview_ui::on_screen(&app).tab, Some((tab, Some(session))));

    app.ui.layout_size = Some(vec2(1000.0, 720.0));
    for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
    assert_eq!(crate::preview_ui::on_screen(&app).panel, Some(session));
    assert!(!app.browsers.areas.contains_key(&thread));
    assert_eq!(app.browsers.terms.panel(&thread).unwrap().tabs, [session]);
    assert_eq!(app.browsers.terms.get(session).unwrap().cwd, cwd);
    assert!(!app.browsers.terms.closing.contains(&session));
    assert!(!app.demo.as_ref().unwrap().requests().into_iter().skip(before)
        .any(|(_, method, _)| matches!(method.as_str(), "terminal/start" | "terminal/create" | "terminal/close")));
}

#[cfg(feature = "desktop")]
#[test]
fn narrow_request_announces_conversation_without_stealing_pane_focus() {
    use egui::accesskit::{Live, Role};
    use hird_core::attention::AttentionMap;

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-959x600-browser");
    let thread = threads::orchestrator();
    assert_eq!(app.client.state.selected_thread(), Some(&thread));
    for _ in 0..7 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    narrow_click(&ctx, &mut app, hit(&ctx, "pane.browser.address").center());
    let before_focus = focused_control(&ctx).id;
    let hub = app.demo.clone().unwrap();
    let before = hub.requests().len();
    assert!(AttentionMap::compute(&app.client.state).of(&thread).is_none());
    assert!(!app.browsers.areas[&thread].chat);

    hub.play(Scene::Permission);
    for _ in 0..6 { app.pump_demo(); }
    let mut announced = false;
    for _ in 0..4 {
        let size = app.ui.layout_size.unwrap();
        let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
        eframe::App::raw_input_hook(&mut app, &ctx, &mut input);
        let mut frame = eframe::Frame::_new_kittest();
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut frame));
        output.textures_delta.clear();
        announced |= output.platform_output.accesskit_update.is_some_and(|tree| {
            tree.nodes.iter().any(|(_, node)| node.role() == Role::Tab
                && node.label() == Some("Conversation")
                && node.description() == Some("Conversation · Needs you")
                && node.live() == Some(Live::Polite))
        });
    }
    assert!(announced, "the Conversation tab reports the new request");
    assert_eq!(focused_control(&ctx).id, before_focus);
    assert!(!app.browsers.areas[&thread].chat);
    assert!(AttentionMap::compute(&app.client.state).of(&thread).is_some());
    assert!(hub.requests().into_iter().skip(before).all(|(_, method, _)| method != "request/respond"));

    app.apply(vec![Action::OpenRequest(thread.clone())]);
    assert_eq!(app.ui.focus_card.as_ref().map(|id| id.as_str()), Some("p2"));
    for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
    assert!(app.browsers.areas[&thread].chat);
    assert!(ids(&ctx, "transcript.card.r-perm").iter().any(|id| id.ends_with("deny")));
    assert_ne!(focused_control(&ctx).id, before_focus);
}

#[test]
fn narrow_settings_selects_a_different_page_and_escape_restores_the_selector() {
    use hird_core::settings::Page;
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-720x600-settings-pages");
    app.ui.menu = None;
    for _ in 0..6 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    let selector = hit(&ctx, "settings.page-selector");
    assert_eq!(selector.height(), 32.0);
    assert_ne!(app.ui.settings_page, Page::Targets);
    narrow_click(&ctx, &mut app, selector.center());
    assert_eq!(app.ui.menu, Some(Menu::SettingsPages));
    narrow_key(&ctx, &mut app, Key::Home, Modifiers::NONE);
    narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.ui.settings_page, Page::Targets);
    assert_eq!(app.ui.menu, None);
    narrow_click(&ctx, &mut app, selector.center());
    assert_eq!(app.ui.menu, Some(Menu::SettingsPages));
    narrow_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.ui.settings);
    assert_eq!(app.ui.menu, None);
    assert_eq!(focused_control(&ctx).rect, selector);
}

#[test]
fn shell_wrapped_approval_reveals_the_actual_focused_scope_before_enter() {
    const PREFIX: &str = "transcript.card.r-fix.approval:";
    for hold_scroll in [false, true] {
        let ctx = egui::Context::default();
        let mut app = narrow_fixture(&ctx, "19");
        app.ui.focus_card = Some("f5".into());
        for _ in 0..4 {
            narrow_frame(&ctx, &mut app, vec![]);
        }
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        let actions_before = app.ui.applied.len();
        assert_eq!(focused_control(&ctx).rect, hit(&ctx, &format!("{PREFIX}allow")));
        assert!(!drawn(&ctx, &format!("{PREFIX}allow-thread")));
        if hold_scroll {
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("test-hold-transcript-scroll"), true));
            app.ui.timeline.force_inset = app.ui.history.current().and_then(|e| e.anchor.clone());
            assert!(app.ui.timeline.force_inset.is_some());
        }
        narrow_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        let deny = focused_control(&ctx);
        assert_eq!(deny.rect, hit(&ctx, &format!("{PREFIX}deny")));
        if hold_scroll {
            // A platform can deliver both key presses together. Neither Deny nor the
            // concealed thread-wide action may consume Enter from this batch.
            let press = |key| Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
            };
            narrow_frame(&ctx, &mut app, vec![press(Key::Tab), press(Key::Enter)]);
            for _ in 0..4 { narrow_frame(&ctx, &mut app, vec![]); }
        } else {
            narrow_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        }
        let thread_wide = focused_control(&ctx);
        assert_ne!(thread_wide.id, deny.id);
        assert_ne!(thread_wide.rect, deny.rect);
        let read_replies = || hub.requests().into_iter().skip(before)
            .filter(|(_, method, _)| method == "request/respond").collect::<Vec<_>>();
        assert!(read_replies().is_empty(), "focus alone does not answer");
        if hold_scroll {
            assert!(!drawn(&ctx, &format!("{PREFIX}allow-thread")));
            assert!(!crate::ux::fully_visible(&thread_wide));
            narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
            assert!(read_replies().is_empty(), "an invisible action cannot grant approval");
            assert!(!since(&app, actions_before).iter().any(|a| matches!(a, Action::Respond { .. })));
        } else {
            let view = anchors::snapshot(&ctx)["thread.transcript"].visual;
            assert_eq!(thread_wide.rect, hit(&ctx, &format!("{PREFIX}allow-thread")));
            assert!(view.contains_rect(thread_wide.rect) && crate::ux::interaction(&thread_wide).focused,
                "the label and inside focus ring are in view: {:?} in {view:?}", thread_wide.rect);
            narrow_key(&ctx, &mut app, Key::Tab, Modifiers::SHIFT);
            let reverse = focused_control(&ctx);
            assert_eq!(reverse.id, deny.id);
            assert_eq!(reverse.rect, hit(&ctx, &format!("{PREFIX}deny")));
            assert!(crate::ux::interaction(&reverse).focused);
            narrow_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
            assert_eq!(focused_control(&ctx).id, thread_wide.id);
            assert!(crate::ux::fully_visible(&focused_control(&ctx)));
            narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
            let replies = read_replies();
            assert_eq!(replies.len(), 1);
            assert_eq!(replies[0].0.as_ref(), Some(&threads::fix().target));
            assert_eq!(replies[0].2["threadId"], threads::fix().thread.as_str());
            assert_eq!(replies[0].2["requestId"], "r-fix");
            assert_eq!(replies[0].2["response"]["decision"], "allow-thread");
        }
    }
}

#[test]
fn shell_narrow_question_reveals_a_choice_before_applying_it_and_submitting() {
    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "05@choices");
    let thread = threads::fix();
    let hub = app.demo.clone().unwrap();
    let request = (thread.clone(), "r-q1".into());
    let scope = hird_protocol::QuestionId::new("scope");
    let before = hub.requests().len();
    let choice = "transcript.card.r-q1.question.scope.option.0";
    assert!(!app.ui.questions[&request].selected[&scope].contains("hird-protocol"));

    // Begin further down the request, with the top of its Scope list above the clip.
    let top = app.ui.history.current().and_then(|e| e.anchor.clone()).unwrap();
    let viewport = anchors::snapshot(&ctx)["thread.transcript"].visual;
    app.ui.timeline.force_inset = Some(hird_core::history::Anchor {
        item: top.item, offset: top.offset + viewport.height(),
    });
    for _ in 0..4 { narrow_frame(&ctx, &mut app, vec![]); }
    app.ui.timeline.force_inset = None;
    assert!(!drawn(&ctx, choice));

    // Move backwards through the request's real controls.
    ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("transcript-scrollbar", thread.to_string()))));
    narrow_tab_to_anchor(&ctx, &mut app, choice, true);
    narrow_key(&ctx, &mut app, Key::Space, Modifiers::NONE);
    assert!(app.ui.questions[&request].selected[&scope].contains("hird-protocol"));
    assert!(hub.requests()[before..].iter().all(|(_, m, _)| m != "request/respond"));
    narrow_tab_to_anchor(&ctx, &mut app, "transcript.card.r-q1.question.submit", false);
    narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    let replies: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m == "request/respond").collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].2["threadId"], thread.thread.as_str());
    assert_eq!(replies[0].2["requestId"], "r-q1");
    assert_eq!(replies[0].2["response"]["answers"]["scope"]["selected"], serde_json::json!(["hird-protocol","hird-core"]));
}

#[test]
fn narrow_pane_attachments_keep_retry_and_removal_reachable() {
    use hird_core::attachments::{DraftRef, Upload};

    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "38");
    let thread = threads::billing();
    let draft = DraftRef::Thread(thread.clone());
    let attachments = |app: &HirdApp| app.client.state.drafts[&thread].attachments.clone();
    let before = app.ui.applied.len();
    assert!(matches!(attachments(&app)[1].upload, Upload::Failed { .. }));
    let retry = narrow_hit(&ctx, "composer.attachment.3.retry");
    let remove = narrow_hit(&ctx, "composer.attachment.3.remove");
    assert_eq!(retry.height(), hird_core::design::control::HEIGHT);
    assert_eq!(remove.size(), Vec2::splat(hird_core::design::row::ICON_HIT));
    narrow_click(&ctx, &mut app, retry.center());
    assert_eq!(since(&app, before).iter().filter(|action| matches!(action, Action::RetryAttachment(d, 3) if *d == draft)).count(), 1);
    assert!(!matches!(attachments(&app)[1].upload, Upload::Failed { .. }));

    let before = app.ui.applied.len();
    narrow_click(&ctx, &mut app, narrow_hit(&ctx, "composer.attachment.3.remove").center());
    assert_eq!(since(&app, before).iter().filter(|action| matches!(action, Action::RemoveAttachment(d, 3) if *d == draft)).count(), 1);
    let map = hird_core::attention::AttentionMap::compute(&app.client.state);
    assert!(matches!(hird_core::header::composer(&app.client.state, &map, &thread), hird_core::header::ComposerView::Shown { blocked: None, .. }));
    assert_eq!(attachments(&app).iter().map(|a| a.id).collect::<Vec<_>>(), [2]);

    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "19");
    let key = threads::fix();
    assert!(app.client.state.drafts[&key].attachments.iter().any(|a| a.id == 2));
    narrow_click(&ctx, &mut app, narrow_hit(&ctx, "composer.attachment.2.remove").center());
    assert_eq!(app.client.state.drafts[&key].attachments.iter().map(|a| a.id).collect::<Vec<_>>(), [1]);
}

#[test]
fn narrow_attachment_scroll_reaches_the_last_row_without_moving_the_composer_editor() {
    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "38@attachment-scroll");
    let before = anchors::snapshot(&ctx);
    let editor = crate::composer::composer_id(&hird_core::attachments::DraftRef::Thread(threads::billing()));
    let editor_before = ctx.read_response(editor).unwrap().rect;
    let viewport = before["composer.attachments.viewport"].visual;
    let gutter = narrow_hit(&ctx, "composer.attachments.scroll");
    assert!(!before.contains_key("composer.attachment.6.remove"));
    for i in 1..=3 {
        let button = narrow_hit(&ctx, &format!("composer.attachment.{i}.remove"));
        assert!(viewport.contains_rect(button));
    }
    narrow_click(&ctx, &mut app, egui::pos2(gutter.center().x, gutter.bottom() - 1.0));
    let after = anchors::snapshot(&ctx);
    assert_eq!(before["composer"].visual, after["composer"].visual);
    assert_eq!(editor_before, ctx.read_response(editor).unwrap().rect);
    assert_eq!(before["composer.actions"].visual, after["composer.actions"].visual);
    assert_eq!(before["composer.attachments.viewport"].visual, after["composer.attachments.viewport"].visual);
    narrow_click(&ctx, &mut app, narrow_hit(&ctx, "composer.attachment.6.remove").center());
    assert_eq!(app.client.state.drafts[&threads::billing()].attachments.iter().map(|a| a.id).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
}

#[test]
fn shell_inline_agent_names_have_a_logo_at_the_start_of_the_same_hit() {
    let cases: &[(&str, &[&str])] = &[
        ("02", &["transcript.row.o3.agent.0", "transcript.agent.o4.from", "transcript.card.r-index.originLink"]),
        ("03@from", &["transcript.agent.b1.from"]),
        ("25", &["transcript.card.r-index.originLink"]),
        ("86@agent-ref", &["transcript.agent.prose.4.0.0.0.6"]),
        ("90", &["transcript.row.ac3.agent.0", "transcript.row.ac7.agent.0", "transcript.row.ac7.agent.1"]),
        ("91", &["transcript.agent.ac4.call.0", "transcript.agent.ac5.call.0"]),
        ("93", &["transcript.row.ua3.agent.0", "transcript.agent.ua3.call.0"]),
    ];
    for theme in [crate::theme::ThemeChoice::Dark, crate::theme::ThemeChoice::Light] {
        for (scene, required) in cases {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            app.ui.theme = theme;
            for _ in 0..8 {
                app.pump_demo();
                settle(&ctx, &mut app);
            }
            let snapshot = anchors::snapshot(&ctx);
            for id in *required {
                assert!(snapshot.contains_key(*id), "{scene} did not paint {id}");
            }
            for (id, name) in snapshot.iter().filter(|(id, _)| {
                (id.starts_with("transcript.agent.") || id.starts_with("transcript.row.") && id.contains(".agent.") || id.ends_with(".originLink"))
                    && !id.ends_with(".logo")
            }) {
                let logo = snapshot.get(&format!("{id}.logo")).expect("each inline identity has a logo").visual;
                let ink = name.text.expect("text of the agent's name");
                assert_eq!(logo.width(), hird_core::design::text::UI.size);
                assert!(ink.left() - logo.right() >= hird_core::design::space::XS - 0.05, "{scene} {id}");
                assert!(name.visual.contains_rect(logo), "{id} logo outside the name plate");
                if let Some(hit) = name.hit {
                    assert!(hit.contains_rect(logo), "{id} logo outside its link");
                }
            }
        }
    }
}

#[test]
fn narrow_pane_cards_notices_and_attachments_stay_in_their_own_regions() {
    const SCENES: &[&str] = &[
        "01", "01e", "02", "02f", "04", "05", "05@answered", "05@choices", "05@elsewhere",
        "05@expired", "05@pending", "05@submitted", "05@unknown", "10", "19", "20", "23",
        "25", "25@actions", "25@budget", "26", "31", "34", "37", "38", "38@attachment-scroll",
        "39", "39@large-paste", "40", "44", "46", "47", "48", "50", "60", "61", "62", "63",
        "73", "74", "75", "80", "81", "82", "95", "96", "110", "111", "112", "120", "130",
        "131", "133", "141", "150", "151", "152", "153", "154", "155", "156",
    ];
    let mut violations = Vec::new();
    for theme in [crate::theme::ThemeChoice::Dark, crate::theme::ThemeChoice::Light] {
        for scene in SCENES {
            let ctx = egui::Context::default();
            let mut app = narrow_fixture(&ctx, scene);
            app.ui.theme = theme;
            for _ in 0..4 { narrow_frame(&ctx, &mut app, Vec::new()); }
            let regions = anchors::regions(&ctx);
            assert!(regions.contains_key("pane"), "{scene} does not paint a pane");
            audit_regions_and_overlays(&ctx, scene, &mut violations);
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

fn audit_regions_and_overlays(ctx: &egui::Context, scene: &str, violations: &mut Vec<String>) {
    let regions = anchors::regions(ctx);
    let snapshot = anchors::snapshot(ctx);
    let foreground = anchors::foreground(ctx);
    violations.extend(foreground.unregistered.iter().map(|(layer, rect)| {
        format!("{scene} has an unregistered foreground layer {layer} over chat at {rect:?}")
    }));
    for (id, anchor) in &snapshot {
        if foreground.surfaces.get(id).is_some_and(|surface| {
            surface.policy == anchors::OverlayPolicy::PaintOnly && anchor.hit.is_some()
        }) {
            violations.push(format!("{scene} {id} registers a hit"));
        }
        if anchors::chat_control(id) && anchor.hit.is_some() && !foreground.surfaces.contains_key(id) {
            for (overlay, surface) in &foreground.surfaces {
                if surface.policy == anchors::OverlayPolicy::Clear
                    && [anchor.hit, anchor.text].into_iter().flatten().any(|rect| surface.rect.shrink(0.05).intersect(rect).is_positive())
                {
                    violations.push(format!("{scene} {id} is covered by {overlay}"));
                }
            }
        }
        let Some(owner) = anchors::owner(id, &regions) else { continue };
        for (part, rect) in [("visual", Some(anchor.visual)), ("hit", anchor.hit), ("text", anchor.text)] {
            let Some(rect) = rect else { continue };
            if !regions[owner].expand(0.05).contains_rect(rect) {
                violations.push(format!("{scene} {id}.{part} {rect:?} exceeds {owner} {:?}", regions[owner]));
            }
            if part == "hit" && matches!(owner, "composer" | "chat") {
                for other in ["pane", "sidebar"] {
                    if regions.get(other).is_some_and(|r| r.shrink(0.05).intersect(rect).is_positive()) {
                        violations.push(format!("{scene} {id}.{part} {rect:?} is under {other}"));
                    }
                }
            }
        }
    }
}

#[test]
fn narrow_short_attachment_retry_and_last_remove_are_reachable_after_scrolling() {
    for scene in ["narrow-360x480-attachments", "narrow-540x480-attachments"] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, scene);
        for _ in 0..8 {
            app.pump_demo();
            narrow_frame(&ctx, &mut app, vec![]);
        }
        let thread = threads::billing();
        let draft = hird_core::attachments::DraftRef::Thread(thread.clone());
        let editor = hit(&ctx, "composer.editor");
        let retry = "composer.attachment.3.retry";
        assert!(!drawn(&ctx, retry));
        assert!(matches!(app.client.state.drafts[&thread].attachments[2].upload,
            hird_core::attachments::Upload::Failed { .. }));
        let before = app.ui.applied.len();
        narrow_tab_to_anchor(&ctx, &mut app, retry, false);
        narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
        assert_eq!(since(&app, before).iter().filter(|action| {
            matches!(action, Action::RetryAttachment(target, 3) if target == &draft)
        }).count(), 1);
        narrow_tab_to_anchor(&ctx, &mut app, "composer.attachment.6.remove", false);
        narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
        assert_eq!(app.client.state.drafts[&thread].attachments.iter().map(|attachment| attachment.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]);
        assert_eq!(hit(&ctx, "composer.editor"), editor);
    }
}

#[test]
fn narrow_native_scale_and_user_zoom_keep_the_caption_inside_the_client() {
    for native_scale in [1.0, 1.25, 1.5, 2.0] {
        for zoom in [1.0, 1.25, 2.0] {
            let ctx = egui::Context::default();
            crate::titlebar::set_compositor_managed(&ctx, false);
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, "narrow-720-update");
            app.ui.layout_size = None;
            app.ui.font_size = crate::theme::size::UI * zoom;
            let physical = vec2(720.0, 600.0) * native_scale;
            let client = Rect::from_min_size(Pos2::ZERO, physical / (native_scale * zoom));
            for _ in 0..6 {
                app.pump_demo();
                let mut raw = RawInput { screen_rect: Some(client), ..Default::default() };
                raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(native_scale);
                window_frame(&ctx, &mut app, raw);
            }
            assert_eq!(ctx.zoom_factor(), zoom);
            let mut prior: Vec<Rect> = Vec::new();
            for id in ["titlebar.close", "titlebar.maximize", "titlebar.minimize", "titlebar.update"] {
                let hit = hit(&ctx, id);
                assert!(client.contains_rect(hit), "{native_scale} × {zoom}: {id} at {hit:?}");
                assert_eq!(hit.size(), Vec2::splat(32.0));
                assert!(!prior.iter().any(|rect| rect.intersect(hit).is_positive()));
                prior.push(hit);
            }
        }
    }
}

#[test]
fn narrow_workspace_matrix_keeps_required_hits_in_their_visible_regions() {
    const CASES: &[(&str, &[&str])] = &[
        ("narrow-720x1280-chat", &["pane.tab.chat", "composer.editor", "sidebar.bar.search"]),
        ("narrow-720x600-chat", &["pane.tab.chat", "composer.editor", "sidebar.bar.search"]),
        ("narrow-864x600-files", &["pane.tab.chat", "pane.files.row.src"]),
        ("narrow-959x600-browser", &["pane.tab.chat", "pane.browser.address"]),
        ("narrow-720x600-browser-update", &["pane.tab.chat", "pane.browser.address", "titlebar.update"]),
        ("narrow-720x600-many-tabs", &["pane.tab.chat", "pane.browser.address"]),
        ("narrow-720x600-settings-update", &["settings.page-selector", "settings.needs", "titlebar.update"]),
        ("narrow-360x600-budget", &["composer.editor", "transcript.jump"]),
        ("narrow-960x600-browser", &["pane.browser.address", "composer.editor", "shell.divider.pane"]),
        ("narrow-720x600-terminal", &["pane.tab.chat", "terminal.search.open"]),
        ("narrow-720x600-settings-pages", &["settings.page-selector", "settings.back", "menu.surface.settings.pages"]),
        ("narrow-720x480-settings-keys", &["settings.page-selector", "settings.back"]),
        ("narrow-720x480-notices", &["thread.transcript", "composer.action.stop", "composer.controls.fork", "wsl.notice.wsl-ubuntu.start"]),
        ("narrow-540x480-attachments", &["composer.attachments.viewport", "composer.attachment.1.retry", "composer.editor"]),
        ("narrow-360x480-attachments", &["composer.attachments.viewport", "composer.attachment.1.remove", "composer.editor"]),
        ("narrow-360x480-settings-targets", &["settings.page-selector", "settings.back"]),
        ("narrow-540x600-question", &["transcript.card.r-q1.question.submit", "composer.editor"]),
    ];
    let mut violations = Vec::new();
    for theme in [crate::theme::ThemeChoice::Dark, crate::theme::ThemeChoice::Light] {
        for (scene, required) in CASES {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            app.ui.theme = theme;
            for _ in 0..8 {
                app.pump_demo();
                narrow_frame(&ctx, &mut app, vec![]);
            }
            let found = anchors::snapshot(&ctx);
            for anchor in *required {
                if !found.contains_key(*anchor) {
                    violations.push(format!("{scene} lost {anchor}"));
                }
            }
            audit_regions_and_overlays(&ctx, scene, &mut violations);
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn narrow_header_details_keep_budget_continue_reachable() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "narrow-360x600-budget");
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    let thread = threads::orchestrator();
    let root = thread.address();
    assert!(app.client.state.budgets[&root].exhausted);
    app.client.state.budgets.get_mut(&root).unwrap().held = Some(0);
    narrow_frame(&ctx, &mut app, vec![]);
    assert!(!drawn(&ctx, "thread.details.value.0"));
    let details = hit(&ctx, "thread.details");
    narrow_click(&ctx, &mut app, details.center());
    assert!(drawn(&ctx, "thread.details.value.2"));
    narrow_key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(!drawn(&ctx, "thread.details.value.0"));
    let before = app.ui.applied.len();
    narrow_click(&ctx, &mut app, hit(&ctx, "thread.header.budget.continue").center());
    assert_eq!(since(&app, before).iter().filter(|action| {
        matches!(action, Action::ContinueBudget(address) if address == &root)
    }).count(), 1);
}

#[test]
fn shell_compaction_boundaries_are_passive_and_status_rows_have_no_tab_stop() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "feedback-960-compaction@steps");
    for _ in 0..8 { narrow_frame(&ctx, &mut app, vec![]); }
    let passive = ["transcript.row.c-status", "transcript.row.c-empty", "transcript.compaction.compact-between"];
    let snapshot = anchors::snapshot(&ctx);
    let rects: Vec<Rect> = passive.iter().map(|id| {
        let anchor = &snapshot[*id];
        assert!(anchor.hit.is_none(), "{id} offers a hit");
        anchor.visual
    }).collect();
    let divider = &snapshot[passive[2]];
    let caption = divider.text.expect("divider caption");
    assert_eq!(divider.visual.height(), 48.0);
    assert!((caption.center().x - divider.visual.center().x).abs() < 0.05);
    assert!((caption.center().y - divider.visual.center().y).abs() < 0.05);
    assert!(snapshot.contains_key("timeline.compaction.compact-between"));
    let mut seen = std::collections::HashSet::new();
    for _ in 0..160 {
        narrow_key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        let Some(id) = ctx.memory(|m| m.focused()) else { continue };
        if !seen.insert(id) { break; }
        let response = ctx.read_response(id).expect("the focused control");
        assert!(rects.iter().all(|rect| rect.center().distance(response.rect.center()) > 1.0),
            "keyboard focused a passive row: {response:?}");
    }
    assert!(seen.len() > 6);
}

#[test]
fn shell_compaction_markers_show_the_boundary_tooltip_and_jump_to_the_exact_item() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "feedback-960-compaction");
    let key = threads::billing();
    let t = app.client.state.transcripts.get_mut(&key).unwrap();
    let mut last = t.item(&"c-answer-2".into()).unwrap().clone();
    let hird_protocol::ItemBody::AgentMessage(message) = &mut last.body else { unreachable!() };
    message.text = (1..=30).map(|i| format!("Paragraph {i} beneath the compaction.\n\n")).collect::<String>();
    t.upsert(last, t.revision + 1);
    for _ in 0..12 { narrow_frame(&ctx, &mut app, vec![]); }
    let target = "transcript.compaction.compact-between";
    let marker = "timeline.compaction.compact-between";
    let snapshot = anchors::snapshot(&ctx);
    assert!(!snapshot.contains_key(target), "boundary starts above the viewport");
    assert!(!snapshot.contains_key("timeline.tooltip"));
    assert_eq!(snapshot[marker].visual.size(), vec2(5.0, 3.0));
    let at = snapshot[marker].visual.center();
    let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, crate::DESKTOP_SPLIT_FIXTURE_SIZE.into())),
        events: vec![Event::PointerMoved(at)], ..Default::default() };
    eframe::App::raw_input_hook(&mut app, &ctx, &mut input);
    let mut frame = eframe::Frame::_new_kittest();
    let mut hovered = ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut frame));
    hovered.textures_delta.clear();
    let hover = anchors::snapshot(&ctx);
    let tooltip = hover["timeline.tooltip"].visual;
    assert!(hovered.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(text)
        if text.galley.text() == "Context compacted" && tooltip.contains(text.visual_bounding_rect().center()))));
    assert!(hover["timeline.tooltip"].hit.is_none());
    assert!(anchors::foreground(&ctx).unregistered.is_empty());

    narrow_click(&ctx, &mut app, at);
    let option = "menu.item.timeline.prompt.compact-between";
    if drawn(&ctx, option) {
        assert!(!drawn(&ctx, target), "opening a dense cell does not navigate");
        narrow_click(&ctx, &mut app, hit(&ctx, option).center());
    }
    for _ in 0..10 { narrow_frame(&ctx, &mut app, vec![]); }
    let after = anchors::snapshot(&ctx);
    let boundary = after[target].visual;
    assert_eq!(boundary.height(), 48.0, "the entire boundary was revealed");
    let caption = after[target].text.expect("the boundary's caption");
    assert_eq!(boundary.center(), caption.center());
    assert!(anchors::regions(&ctx)["chat"].contains_rect(boundary));
    assert!(after["timeline.compaction.compact-mid"].visual.top() > after[marker].visual.top());

    // Alt+PageDown continues to the next prompt; boundaries do not enter the turn index.
    crate::timeline::go(&mut app, &key, true);
    assert_eq!(app.ui.timeline.go_to, Some("c-prompt-2".into()));
}

#[test]
fn shell_budget_header_continue_resumes_exactly_the_open_root() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "20");
    settle(&ctx, &mut app);
    let root = threads::orchestrator().address();
    assert!(app.client.state.budgets[&root].exhausted);
    // Scene 20 normally has held messages, so it shows the separate Paused card.
    // An exhausted budget with nothing held is the branch with a header Continue.
    app.client.state.budgets.get_mut(&root).unwrap().held = Some(0);
    settle(&ctx, &mut app);
    let before = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "thread.header.budget.continue").center(), PointerButton::Primary);
    let continued: Vec<_> = since(&app, before).iter().filter_map(|a| match a {
        Action::ContinueBudget(root) => Some(root),
        _ => None,
    }).collect();
    assert_eq!(continued, [&root]);
    app.pump_demo();
    assert!(!app.client.state.budgets[&root].exhausted);
}

#[test]
fn shell_unknown_request_check_latest_refreshes_the_thread_without_answering() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "05@unknown");
    settle(&ctx, &mut app);
    let thread = threads::fix();
    let before = app.ui.applied.len();
    let requests = app.demo.as_ref().unwrap().requests().len();
    click(&ctx, &mut app, hit(&ctx, "transcript.card.r-q5.latest").center(), PointerButton::Primary);
    let refreshed: Vec<_> = since(&app, before).iter().filter_map(|a| match a {
        Action::CheckLatest(thread) => Some(thread),
        _ => None,
    }).collect();
    assert_eq!(refreshed, [&thread]);
    app.pump_demo();
    let calls = app.demo.as_ref().unwrap().requests();
    let calls = &calls[requests..];
    assert_eq!(calls.iter().filter(|(target, method, params)| {
        method == "thread/subscribe" && target.as_ref() == Some(&thread.target)
            && params["threadId"] == thread.thread.as_str()
    }).count(), 1);
    assert!(calls.iter().all(|(_, method, _)| method != "request/respond"));
}

#[test]
fn shell_queue_edit_loads_the_clicked_item_in_its_own_thread() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "141");
    settle(&ctx, &mut app);
    let thread = threads::billing();
    assert!(app.client.state.queue_edits.is_empty());
    click(&ctx, &mut app, hit(&ctx, "composer.queue.bang-q.edit").center(), PointerButton::Primary);
    assert_eq!(app.client.state.queue_edits.len(), 1);
    let edit = &app.client.state.queue_edits[&thread];
    assert_eq!(edit.queue_id, "bang-q");
    assert_eq!(edit.text, "!cargo clippy -p billing");
    assert_eq!(app.client.state.drafts[&thread].text, "!git status --short");
}

#[test]
fn shell_composer_editor_click_and_binding_focus_the_open_draft() {
    use hird_core::attachments::DraftRef;
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::billing();
    app.open(&thread, None);
    let editor = crate::composer::composer_id(&DraftRef::Thread(thread.clone()));
    settle(&ctx, &mut app);
    for (by_key, text) in [(false, "First editor entry."), (true, "Next editor entry.")] {
        click(&ctx, &mut app, hit(&ctx, "sidebar.search").center(), PointerButton::Primary);
        assert!(!ctx.memory(|m| m.has_focus(editor)));
        assert!(app.client.state.drafts.get(&thread).is_none_or(|draft| !draft.text.contains(text)));
        if by_key {
            key(&ctx, &mut app, Key::L, Modifiers::CTRL);
        } else {
            click(&ctx, &mut app, hit(&ctx, "composer.editor").center(), PointerButton::Primary);
        }
        assert!(ctx.memory(|m| m.has_focus(editor)));
        frame(&ctx, &mut app, vec![Event::Text(text.into())]);
        assert!(app.client.state.drafts[&thread].text.contains(text));
    }
}

#[test]
fn shell_mesh_spawn_uses_the_requested_worker_instance_through_completion() {
    use hird_protocol::{AgentCallOutcome, AgentRef, ItemBody, ItemStatus};

    for (scene, parent, child, expected) in [
        ("feedback-1280-spawn-from-claude", threads::billing(), threads::fix(), "codex"),
        ("feedback-1280-spawn-from-codex", threads::orchestrator(), threads::billing(), "claude"),
    ] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, scene);
        let id = "feedback-spawn".into();
        for _ in 0..3 { narrow_frame(&ctx, &mut app, vec![]); }
        assert!(drawn(&ctx, "transcript.row.feedback-spawn.agent.0.logo"), "{scene}");
        let state = &mut app.client.state;
        assert_ne!(state.provider_of(&parent).unwrap().kind.as_str(), expected);
        assert_eq!(state.provider_of(&child).unwrap().kind.as_str(), expected);
        let mut item = state.transcripts[&parent].item(&id).unwrap().clone();
        let project = |state: &hird_core::state::AppState, item: &hird_protocol::Item| {
            let map = hird_core::attention::AttentionMap::compute(state);
            let (_, call) = hird_core::agentcall::of(item).unwrap();
            hird_core::agentcall::line(state, &map, &parent, state.transcripts.get(&parent), item, call)
        };
        let pending = project(state, &item);
        assert_eq!(pending.lead, "Starting");
        assert_eq!(pending.pills[0].kind.as_deref(), Some(expected));
        assert!(pending.pills[0].key.is_none());
        assert!(!pending.pills[0].starting);

        item.status = ItemStatus::Completed;
        let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
        let call = tool.agent_call.as_mut().unwrap();
        call.outcome = Some(AgentCallOutcome::Started);
        call.peers = vec![AgentRef { address: Some(child.address()), ..Default::default() }];
        let child_record = state.threads.remove(&child).unwrap();
        let started = project(state, &item);
        assert_eq!(started.lead, "Started");
        assert_eq!(started.pills[0].kind.as_deref(), Some(expected), "the result can precede the index update");
        assert!(started.pills[0].key.is_none());
        assert!(state.threads.insert(child.clone(), child_record).is_none());
        state.threads.get_mut(&child).unwrap().summary.spawned_by = Some(parent.address());
        let indexed = project(state, &item);
        assert_eq!(indexed.pills[0].kind.as_deref(), Some(expected));
        assert_eq!(indexed.pills[0].key.as_ref(), Some(&child));
        let map = hird_core::attention::AttentionMap::compute(state);
        let panel = hird_core::agents::agents_panel(state, &map, &parent).unwrap();
        let worker = panel.workers.iter().find(|r| r.key.as_ref() == Some(&child)).unwrap();
        assert_eq!(worker.kind.as_deref(), Some(expected));
        let transcript = state.transcripts.get_mut(&parent).unwrap();
        transcript.upsert(item, transcript.revision + 1);
        for _ in 0..3 { narrow_frame(&ctx, &mut app, vec![]); }
        assert!(anchors::snapshot(&ctx)["transcript.row.feedback-spawn.agent.0"].hit.is_some());
    }
}

#[test]
fn shell_unresolved_mesh_spawn_uses_a_neutral_starting_mark() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "feedback-1280-spawn-unresolved");
    let parent = threads::billing();
    let state = &app.client.state;
    let transcript = &state.transcripts[&parent];
    let item = transcript.item(&"feedback-spawn".into()).unwrap();
    let (_, call) = hird_core::agentcall::of(item).unwrap();
    let map = hird_core::attention::AttentionMap::compute(state);
    let pending = hird_core::agentcall::line(state, &map, &parent, Some(transcript), item, call);
    assert_eq!(pending.lead, "Starting");
    assert!(pending.pills[0].kind.is_none());
    assert!(pending.pills[0].starting);
}

#[test]
fn shell_composer_editor_uses_the_full_card_height_and_accepts_clicks_near_the_bottom() {
    use hird_core::design::{scroll, space, text};

    for width in [720, 960, 1280] {
        for (draft, rows, scrolls) in [
            ("", 3.0, false),
            ("```\n\nisso pode ficar para outra entrega", 3.0, false),
            ("```txt\nOne\nTwo\nThree", 4.0, false),
            ("```txt\nOne\nTwo\nThree\nFour", 5.0, false),
            ("```txt\nOne\nTwo\nThree\nFour\nFive\nSix\nSeven\n```", 5.0, true),
        ] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, &format!("feedback-{width}-composer-fence"));
            let thread = threads::billing();
            let id = crate::composer::composer_id(&hird_core::attachments::DraftRef::Thread(thread.clone()));
            app.client.state.drafts.entry(thread.clone()).or_default().text = draft.into();
            for _ in 0..4 { narrow_frame(&ctx, &mut app, vec![]); }
            let map = anchors::snapshot(&ctx);
            let card = map["composer"].visual;
            let editor = map["composer.editor"].hit.unwrap();
            let actions = map["composer.actions"].visual;
            let equal = |actual: f32, expected: f32| {
                assert!((actual - expected).abs() < 0.6,
                    "{width}, {rows} rows, scrolls {scrolls}: {actual} != {expected}, editor {editor:?}");
            };
            equal(editor.top(), card.top() + space::M);
            equal(editor.left(), card.left() + space::M);
            equal(editor.right(), card.right() - space::M - if scrolls { scroll::GUTTER } else { 0.0 });
            equal(editor.bottom() + space::S, actions.top());
            equal(editor.height(), rows * text::MESSAGE.line);
            assert_eq!(map.contains_key("composer.editor.scroll"), scrolls);

            ctx.memory_mut(|m| m.surrender_focus(id));
            narrow_click(&ctx, &mut app, editor.right_bottom() - vec2(4.0, 3.0));
            assert!(ctx.memory(|m| m.has_focus(id)), "{width}: bottom of {editor:?} must focus editor");
            narrow_frame(&ctx, &mut app, vec![Event::Text("ê".into())]);
            let after = &app.client.state.drafts[&thread].text;
            assert_eq!(after.matches('ê').count(), 1, "{width}: {after:?}");
            assert_eq!(after.replace('ê', ""), draft);
        }
    }
}

#[test]
fn shell_composer_send_run_and_stop_dispatch_from_their_own_buttons() {
    for (scene, control, method) in [
        ("02", "send", "turn/start"),
        ("140", "run", "turn/shellCommand"),
        ("141", "stop", "turn/interrupt"),
    ] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, scene);
        let thread = match scene {
            "02" => threads::billing(),
            "140" => threads::users(),
            _ => threads::billing(),
        };
        if control == "send" {
            app.open(&thread, None);
            app.client.state.drafts.entry(thread.clone()).or_default().text = "Send this from the shell.".into();
        }
        settle(&ctx, &mut app);
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        click(&ctx, &mut app, hit(&ctx, &format!("composer.action.{control}")).center(), PointerButton::Primary);
        let calls: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m == method).collect();
        assert_eq!(calls.len(), 1, "{control}");
        assert_eq!(calls[0].2["threadId"], thread.thread.as_str());
        match control {
            "send" => assert_eq!(calls[0].2["input"][0]["text"], "Send this from the shell."),
            "run" => assert_eq!(calls[0].2["command"], "cargo test -p users -- --nocapture"),
            _ => assert_eq!(calls[0].2["turnId"], "b-run"),
        }
    }
}

#[cfg(feature = "desktop")]
#[test]
fn shell_stopped_wsl_notice_leaves_stop_picker_and_fork_reachable() {
    use hird_core::attachments::{DraftRef, Source};
    use hird_protocol::TargetId;

    let target = TargetId::new("wsl-ubuntu");
    let thread = threads::fix();
    let path = "/home/dev/hird/stopped-wsl-regression.txt";
    for (scene, minimum) in [
        ("19", false), ("19@e-min", true), ("19@e-pane", true), ("19@e-wide-pane", false),
        ("narrow-720x480-notices", true),
    ] {
        for id in ["composer.action.stop", "composer.attach.pick", "composer.controls.fork", "wsl.notice.wsl-ubuntu.start"] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            crate::screenshot::setup(&mut app, scene);
            let advance = if minimum { narrow_frame } else { frame };
            for _ in 0..7 {
                app.pump_demo();
                advance(&ctx, &mut app, vec![]);
            }
            assert_eq!(app.client.state.selected_thread(), Some(&thread));
            assert_eq!(app.client.state.stopped_distro(&target).as_deref(), Some("Ubuntu"));
            assert_eq!(app.client.state.transcripts[&thread].active_turn.as_ref().map(|id| id.as_str()), Some("f-t1"));
            assert!(app.ui.fork.is_none());
            assert!(!app.client.state.drafts[&thread].attachments.iter().any(|a| a.name == "stopped-wsl-regression.txt"));

            let layers = anchors::foreground(&ctx);
            assert!(layers.unregistered.is_empty(), "{:?}", layers.unregistered);
            let notice = &layers.surfaces["wsl.notices"];
            assert_eq!(notice.policy, anchors::OverlayPolicy::Clear);
            let regions = anchors::regions(&ctx);
            assert!(regions["window-notices"].contains_rect(notice.rect));
            assert!(!regions["chat"].intersect(notice.rect).is_positive());
            if let Some(pane) = regions.get("pane") {
                assert!(!pane.intersect(notice.rect).is_positive());
            }
            let at = hit(&ctx, id).center();
            if id.starts_with("composer.") {
                assert!(!hit(&ctx, id).intersect(notice.rect).is_positive(), "{id} is covered");
            } else {
                assert!(notice.rect.contains(at));
            }
            if id == "composer.attach.pick" {
                app.files.test_pick_paths = Some(vec![path.into()]);
            }
            let hub = app.demo.clone().unwrap();
            let before_requests = hub.requests().len();
            let before_actions = app.ui.applied.len();
            if minimum {
                narrow_click(&ctx, &mut app, at);
            } else {
                click(&ctx, &mut app, at, PointerButton::Primary);
            }
            let actions = since(&app, before_actions);
            let requests = hub.requests();
            let relevant: Vec<_> = requests.iter().skip(before_requests).filter(|(_, method, _)| {
                matches!(method.as_str(), "turn/interrupt" | "hub/targets/start")
            }).collect();
            match id {
                "composer.action.stop" => {
                    assert_eq!(actions.iter().filter(|a| matches!(a, Action::Stop(k) if k == &thread)).count(), 1);
                    assert!(matches!(relevant.as_slice(), [(Some(actual), method, params)]
                        if actual == &thread.target && method == "turn/interrupt"
                            && params["threadId"] == thread.thread.as_str() && params["turnId"] == "f-t1"), "{relevant:?}");
                }
                "composer.attach.pick" => {
                    assert_eq!(actions.iter().filter(|a| matches!(a, Action::AttachPick(DraftRef::Thread(k)) if k == &thread)).count(), 1);
                    assert!(relevant.is_empty());
                    app.upkeep(&ctx);
                    assert_eq!(app.client.state.drafts[&thread].attachments.iter().filter(|a| {
                        matches!(&a.source, Some(Source::Path { path: source }) if source == path)
                    }).count(), 1);
                }
                "composer.controls.fork" => {
                    assert_eq!(actions.iter().filter(|a| matches!(a, Action::OpenFork(k) if k == &thread)).count(), 1);
                    assert_eq!(app.ui.fork.as_ref().map(|dialog| &dialog.key), Some(&thread));
                    assert!(relevant.is_empty());
                }
                _ => assert!(matches!(relevant.as_slice(), [(None, method, params)]
                    if method == "hub/targets/start" && params["id"] == "wsl-ubuntu"), "{relevant:?}"),
            }
            if id.starts_with("composer.") {
                assert_eq!(app.client.state.stopped_distro(&target).as_deref(), Some("Ubuntu"));
                assert!(drawn(&ctx, "wsl.notice.wsl-ubuntu.start"), "the notice remains while acting on {id}");
            }
        }
    }
}

#[test]
fn shell_two_stopped_wsl_notices_offer_separate_target_actions() {
    use hird_protocol::{TargetId, attach::{ConnectionStatus, TargetTransport}};

    // Use a real second demo WSL target so the request can be inspected at the hub boundary.
    for selected in ["wsl-ubuntu", "wsl-ubuntu-deploy"] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, "19@e-min");
        let hub = app.demo.clone().unwrap();
        hub.play(Scene::WslConnections);
        hub.drain();
        for _ in 0..6 { app.pump_demo(); }
        for id in ["wsl-ubuntu", "wsl-ubuntu-deploy"] {
            let target = app.client.state.targets.iter_mut().find(|t| t.entry.id.as_str() == id).unwrap();
            assert!(matches!(target.entry.transport, TargetTransport::Wsl(_)) && target.entry.enabled);
            target.entry.state.status = ConnectionStatus::Stopped;
        }
        for _ in 0..5 { narrow_frame(&ctx, &mut app, vec![]); }
        let ubuntu = hit(&ctx, "wsl.notice.wsl-ubuntu.start");
        let deploy = hit(&ctx, "wsl.notice.wsl-ubuntu-deploy.start");
        let notice = anchors::foreground(&ctx).surfaces["wsl.notices"].rect;
        assert!(notice.contains_rect(ubuntu) && notice.contains_rect(deploy));
        assert!(!ubuntu.intersect(deploy).is_positive());
        assert!(!notice.intersect(hit(&ctx, "composer.action.stop")).is_positive());
        let before = hub.requests().len();
        narrow_click(&ctx, &mut app, if selected == "wsl-ubuntu" { ubuntu.center() } else { deploy.center() });
        let starts: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m == "hub/targets/start").collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].2["id"], selected);
        let other = if selected == "wsl-ubuntu" { "wsl-ubuntu-deploy" } else { "wsl-ubuntu" };
        assert!(app.client.state.stopped_distro(&TargetId::new(other)).is_some());
        assert!(drawn(&ctx, &format!("wsl.notice.{other}.start")));
    }
}

#[test]
fn shell_composer_paste_delivers_clipboard_image_and_text_to_the_focused_draft() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.open(&threads::billing(), None);
    app.files.test_clipboard_image = Some((2, 2, vec![127; 2 * 2 * 4]));
    settle(&ctx, &mut app);
    let thread = threads::billing();
    assert!(app.client.state.drafts.get(&thread).is_none_or(|d| d.attachments.is_empty()));
    click(&ctx, &mut app, hit(&ctx, "composer.editor").center(), PointerButton::Primary);
    key(&ctx, &mut app, Key::V, Modifiers::COMMAND);
    app.upkeep(&ctx);
    settle(&ctx, &mut app);
    assert_eq!(app.client.state.drafts[&thread].attachments.len(), 1);
    let text = "Pasted into this composer.";
    assert_ne!(app.client.state.drafts[&thread].text, text);
    frame(&ctx, &mut app, vec![Event::Paste(text.into())]);
    assert_eq!(app.client.state.drafts[&thread].text, text);
}

#[test]
fn shell_composer_request_notice_opens_the_thread_that_needs_an_answer() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "05@pending");
    app.open(&threads::billing(), None);
    let waiting = threads::fix();
    app.client.state.arrivals.push(hird_core::state::Arrival { key: waiting.clone(), kind: hird_core::hints::RequestKindWord::Question });
    settle(&ctx, &mut app);
    assert_eq!(app.client.state.selected_thread(), Some(&threads::billing()));
    let before = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "composer.request.open").center(), PointerButton::Primary);
    assert!(since(&app, before).iter().any(|a| matches!(a, Action::OpenRequest(k) if k == &waiting)));
    assert_eq!(app.client.state.selected_thread(), Some(&waiting));
    assert!(drawn(&ctx, "transcript.card.r-q1.question.approach.option.0"));
}

#[test]
fn shell_queue_save_and_cancel_act_on_the_exact_edit() {
    for save in [false, true] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        crate::screenshot::setup(&mut app, "141");
        settle(&ctx, &mut app);
        let thread = threads::billing();
        click(&ctx, &mut app, hit(&ctx, "composer.queue.bq-1.edit").center(), PointerButton::Primary);
        assert_eq!(app.client.state.queue_edits[&thread].queue_id, "bq-1");
        let changed = "Use info-level logging for each retry.";
        app.client.state.queue_edits.get_mut(&thread).unwrap().text = changed.into();
        settle(&ctx, &mut app);
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        let id = if save { "composer.queue.save" } else { "composer.queue.cancelEdit" };
        click(&ctx, &mut app, hit(&ctx, id).center(), PointerButton::Primary);
        assert!(!app.client.state.queue_edits.contains_key(&thread));
        let calls: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m.starts_with("turn/")).collect();
        if save {
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].1, "turn/queueEdit");
            assert_eq!(calls[0].2["threadId"], thread.thread.as_str());
            assert_eq!(calls[0].2["queueId"], "bq-1");
            assert_eq!(calls[0].2["input"][0]["text"], changed);
        } else {
            assert!(calls.is_empty(), "{calls:?}");
            let queued = &app.client.state.transcripts[&thread].queued;
            assert_eq!(queued.iter().find(|q| q.queue_id == "bq-1").unwrap().input, [hird_protocol::InputPart::text("Also log each retry at debug level, with the attempt number.")]);
        }
    }
}

#[test]
fn shell_back_history_menu_opens_its_second_previous_entry() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    for thread in [threads::users(), threads::billing(), threads::fix()] {
        app.open(&thread, None);
    }
    // Back drawn in the bar: with a thread waiting, the envelope and Needs you take its room
    // and it folds into `⋯` (tested by the narrow-bar test).
    no_one_waits(&mut app);
    settle(&ctx, &mut app);
    assert_eq!(app.client.state.selected_thread(), Some(&threads::fix()));
    click(&ctx, &mut app, hit(&ctx, "sidebar.bar.back").center(), PointerButton::Secondary);
    assert_eq!(app.ui.nav_menu, Some(false));
    click(&ctx, &mut app, hit(&ctx, "menu.item.history.1").center(), PointerButton::Primary);
    assert_eq!(app.client.state.selected_thread(), Some(&threads::users()));
}

#[test]
fn shell_header_parent_and_blocked_takeover_fork_open_exact_source_threads() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.open(&threads::users(), None);
    settle(&ctx, &mut app);
    let parent = threads::orchestrator();
    assert_eq!(app.client.state.selected_thread(), Some(&threads::users()));
    click(&ctx, &mut app, hit(&ctx, &format!("thread.parent.{parent}")).center(), PointerButton::Primary);
    assert_eq!(app.client.state.selected_thread(), Some(&parent));

    crate::screenshot::setup(&mut app, "74");
    settle(&ctx, &mut app);
    assert!(app.ui.fork.is_none());
    let before = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "thread.banner.held.fork").center(), PointerButton::Primary);
    assert!(since(&app, before).iter().any(|a| matches!(a, Action::OpenFork(k) if k == &threads::handshake())));
    assert!(app.ui.fork.is_some());
}

#[test]
fn shell_settings_selectors_apply_a_different_model_effort_and_mode() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::orchestrator();
    app.open(&thread, None);
    settle(&ctx, &mut app);
    for (selector, choice) in [
        ("model", "model:[codex,gpt-6.2-astra]"),
        ("effort", "effort:low"),
        ("mode", "mode:auto"),
    ] {
        assert!(app.client.state.next_settings.get(&thread).is_none_or(|s| match selector {
            "model" => s.model.as_ref().is_none_or(|id| id.as_str() != "gpt-6.2-astra"),
            "effort" => s.effort.as_ref().is_none_or(|id| id.as_str() != "low"),
            _ => s.mode.as_ref().is_none_or(|id| id.as_str() != "auto"),
        }));
        assert!(drawn(&ctx, &format!("composer.controls.{selector}")), "missing {selector} in the started thread");
        click(&ctx, &mut app, hit(&ctx, &format!("composer.controls.{selector}")).center(), PointerButton::Primary);
        let before = app.ui.applied.len();
        click(&ctx, &mut app, hit(&ctx, &format!("menu.item.{choice}")).center(), PointerButton::Primary);
        let actions = since(&app, before);
        assert_eq!(actions.iter().filter(|a| match a {
            Action::SetModel(k, id) if selector == "model" => k == &thread && id.as_str() == "gpt-6.2-astra",
            Action::SetEffort(k, id) if selector == "effort" => k == &thread && id.as_str() == "low",
            Action::ChooseMode(hird_core::mode_confirm::ModeTarget::Thread(k), id) if selector == "mode" => k == &thread && id.as_str() == "auto",
            _ => false,
        }).count(), 1, "{selector}: {actions:?}");
    }

    let ctx = egui::Context::default();
    let mut app = self::app(&ctx);
    app.start_first_thread();
    settle(&ctx, &mut app);
    let id = app.client.state.new_threads.last().unwrap().id;
    let before = app.ui.applied.len();
    click(&ctx, &mut app, hit(&ctx, "composer.controls.model").center(), PointerButton::Primary);
    // Another harness's models are in its submenu: hovering its row opens it.
    frame(&ctx, &mut app, vec![Event::PointerMoved(hit(&ctx, "menu.item.composer.model.claude").center())]);
    settle(&ctx, &mut app);
    click(&ctx, &mut app, hit(&ctx, "menu.item.model:[claude,haiku-5]").center(), PointerButton::Primary);
    assert!(since(&app, before).iter().any(|a| matches!(a, Action::DraftModel(draft, instance, model)
        if *draft == id && instance.as_str() == "claude" && model.as_str() == "haiku-5")));
}

#[test]
fn shell_ask_agent_button_requests_and_fills_the_billing_pr_draft() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::billing();
    app.open(&thread, None);
    app.client.open_create_pr(&thread);
    app.pump_demo();
    settle(&ctx, &mut app);
    let title = "Fix the frame decoder's off-by-one on the last frame";
    let dialog = app.client.state.create_pr.as_ref().unwrap();
    assert_ne!(dialog.title, title);
    assert!(dialog.agent.is_none());
    let hub = app.demo.clone().unwrap();
    let before = hub.requests().len();
    click(&ctx, &mut app, hit(&ctx, "dialog.create-pr.field.ask").center(), PointerButton::Primary);
    let calls: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, method, _)| method == "turn/start").collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2["threadId"], thread.thread.as_str());
    assert!(calls[0].2["input"][0]["text"].as_str().unwrap().contains("Write a title and a description"));
    for _ in 0..200 {
        hub.drain();
        app.pump_demo();
        app.client.poll_create_pr();
        if app.client.state.create_pr.as_ref().unwrap().agent.is_none() { break; }
    }
    let dialog = app.client.state.create_pr.as_ref().unwrap();
    assert_eq!(dialog.title, title);
    assert!(dialog.body.starts_with("The length prefix already counts the kind byte"));
}

#[test]
fn shell_failed_send_buttons_retry_edit_or_dismiss_the_exact_echo() {
    use serde_json::json;
    use hird_core::sending::{Pending, SendState};
    use hird_core::state::Draft;
    use hird_protocol::{InputPart, OpId};

    for action in ["retry", "edit", "dismiss"] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let thread = threads::billing();
        app.open(&thread, None);
        let text = "Send this echo only when I ask.";
        let parts = vec![InputPart::text(text)];
        let op = OpId::new("send-shell-fixture");
        let draft = Draft { text: text.into(), ..Default::default() };
        let params = json!({"threadId": thread.thread, "opId": op, "input": parts});
        let mut pending = Pending::new(op.clone(), parts, draft, "turn/start", params);
        pending.state = if action == "dismiss" { SendState::Unknown } else { SendState::Failed("Refused by the fixture".into()) };
        let echo = pending.item.clone();
        assert_eq!(echo.as_str(), "pending:send-shell-fixture");
        app.client.state.transcripts.get_mut(&thread).unwrap().add_pending(pending, 1_000_000);
        settle(&ctx, &mut app);
        assert!(app.client.state.transcripts[&thread].pending_of(&echo).is_some());
        assert!(app.client.state.drafts.get(&thread).is_none_or(|d| d.text.is_empty()));
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        click(&ctx, &mut app, hit(&ctx, &format!("transcript.send.pending:send-shell-fixture.{action}")).center(), PointerButton::Primary);
        let calls: Vec<_> = hub.requests().into_iter().skip(before).filter(|(_, m, _)| m == "turn/start").collect();
        match action {
            "retry" => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].2["threadId"], thread.thread.as_str());
                assert_eq!(calls[0].2["input"][0]["text"], text);
                assert_ne!(calls[0].2["opId"], "send-shell-fixture");
            }
            "edit" => assert_eq!(app.client.state.drafts[&thread].text, text),
            _ => assert!(app.client.state.transcripts[&thread].pending_of(&echo).is_none()),
        }
        if action != "retry" { assert!(calls.is_empty()); }
    }
}

#[test]
fn shell_transcript_activity_keeps_the_thought_open_and_toggles_tool_file_and_turn() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let thread = threads::billing();
    app.open(&thread, None);
    app.ui.worked.toggle(&thread, &"b-t1".into());
    // The lone command is its script group of one: open it so its row is drawn.
    app.ui.expansion.toggle_run(&thread, &"b4".into());
    settle(&ctx, &mut app);
    let thought = (thread.clone(), "b2".into());
    let tool = (thread.clone(), "b4".into());
    let file = (thread.clone(), "b3".into(), 1);
    let turn = (thread.clone(), "b-t1".into());
    let thought_open = |app: &HirdApp| {
        use hird_core::activity::{Block, blocks};
        let state = &app.client.state;
        let map = hird_core::attention::AttentionMap::compute(state);
        blocks(state, &map, &thread, &app.ui.expansion).iter().any(|block| {
            matches!(block, Block::Run { lines } if lines.iter().any(|line| line.id == thought.1 && line.expanded))
        })
    };
    assert!(thought_open(&app));
    let thought_row = anchors::snapshot(&ctx)["transcript.row.b2"].clone();
    assert!(thought_row.hit.is_none(), "readable thoughts have no disclosure");
    click(&ctx, &mut app, thought_row.visual.center(), PointerButton::Primary);
    assert!(thought_open(&app), "a readable thought stays open when clicked");
    assert!(!app.ui.expansion.lines.contains(&thought));
    assert!(!app.ui.expansion.lines.contains(&tool));
    assert!(!app.ui.expansion.files.contains(&file));
    assert!(!app.ui.expansion.turns.contains(&turn));
    for id in ["b4", "b3#1", "~changes:b-t1"] {
        click(&ctx, &mut app, hit(&ctx, &format!("transcript.row.{id}")).center(), PointerButton::Primary);
        match id {
            "b4" => assert!(app.ui.expansion.lines.contains(&tool)),
            "b3#1" => assert!(app.ui.expansion.files.contains(&file)),
            _ => {
                assert!(app.ui.expansion.turns.contains(&turn));
                use hird_core::activity::{Block, blocks};
                let state = &app.client.state;
                let map = hird_core::attention::AttentionMap::compute(state);
                let expanded: Vec<_> = blocks(state, &map, &thread, &app.ui.expansion).into_iter().flat_map(|block| {
                    if let Block::Run { lines } = block { lines } else { Vec::new() }
                }).filter(|line| line.id.as_str() == "b3" && line.expanded).filter_map(|line| line.diff.map(|diff| diff.file)).collect();
                assert_eq!(expanded, [0, 1, 2, 3]);
            }
        }
    }
}

#[test]
fn shell_tool_raw_payload_opens_only_from_the_row_context_menu() {
    use hird_core::activity::{RAW_ACTION, RAW_MENU};

    for (scene, thread, id, keyboard) in [
        ("90", threads::orchestrator(), "ac3", false),
        ("91", threads::orchestrator(), "ac4", true),
        ("03", threads::billing(), "b4", false),
        ("143", threads::users(), "bang-c", false),
    ] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        app.ui.layout_size = Some(vec2(1280.0, 800.0));
        if scene == "03" {
            app.open(&thread, None);
            app.ui.worked.toggle(&thread, &"b-t1".into());
            app.ui.expansion.toggle_run(&thread, &"b4".into());
        } else {
            crate::screenshot::setup(&mut app, scene);
        }
        settle(&ctx, &mut app);
        let row = if scene == "143" { "transcript.command.bang-u.context".to_owned() } else { format!("transcript.row.{id}") };
        let raw = format!("transcript.row.{id}.raw");
        let surface = format!("menu.surface.{RAW_MENU}");
        let action = format!("menu.item.{RAW_ACTION}");
        let selected = (thread, id.into());
        let details = app.ui.expansion.lines.contains(&selected);
        assert!(!drawn(&ctx, &action) && !drawn(&ctx, &raw));
        assert!(!app.ui.expansion.raw.contains(&selected));
        if keyboard {
            let row_focus = narrow_tab_to_anchor(&ctx, &mut app, &row, false).id;
            key(&ctx, &mut app, Key::F10, Modifiers::SHIFT);
            assert!(drawn(&ctx, &surface) && drawn(&ctx, &action));
            key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
            assert!(!drawn(&ctx, &surface));
            assert_eq!(focused_control(&ctx).id, row_focus);
            key(&ctx, &mut app, Key::F10, Modifiers::SHIFT);
            key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
        } else {
            click(&ctx, &mut app, hit(&ctx, &row).right_center() - vec2(10.0, 0.0), PointerButton::Secondary);
            assert!(drawn(&ctx, &surface) && drawn(&ctx, &action));
            click(&ctx, &mut app, hit(&ctx, &action).center(), PointerButton::Primary);
        }
        settle(&ctx, &mut app);
        assert!(app.ui.expansion.raw.contains(&selected));
        assert_eq!(app.ui.expansion.lines.contains(&selected), details);
        assert!(drawn(&ctx, &raw) && !drawn(&ctx, &action));
        click(&ctx, &mut app, hit(&ctx, &row).center(), PointerButton::Secondary);
        assert!(drawn(&ctx, &action), "{scene}: reopen on {:?}; focused {:?}; interaction {:?}",
            anchors::snapshot(&ctx).get(&row), ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)),
            ctx.interaction_snapshot(|s| (s.clicked, s.hovered.clone())));
        click(&ctx, &mut app, hit(&ctx, &action).center(), PointerButton::Primary);
        settle(&ctx, &mut app);
        assert!(!app.ui.expansion.raw.contains(&selected) && !drawn(&ctx, &raw));
    }
}

#[test]
fn shell_focused_question_choice_clears_the_jump_button_in_the_narrow_split() {
    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "05@choices");
    let choice = "transcript.card.r-q1.question.approach.option.2";
    let fully_visible = || {
        let snapshot = anchors::snapshot(&ctx);
        let viewport = snapshot["thread.transcript"].visual;
        snapshot.get(choice).and_then(|option| option.hit).is_some_and(|hit| {
            hit.height() >= hird_core::design::row::ONE
                && hit.top() > viewport.top() && hit.bottom() < viewport.bottom()
                && hit.bottom() <= snapshot["composer.editor"].visual.top()
                && snapshot.get("transcript.jump").is_none_or(|jump| hit.bottom() <= jump.visual.top())
        })
    };
    // The focused fixture can open above or below a given choice as its card is
    // measured. Browse both ways as with a normal wheel, without a forced offset.
    let mut wheeled = false;
    for direction in [1.0, -1.0] {
        for _ in 0..64 {
            if wheeled && fully_visible() {
                narrow_frame(&ctx, &mut app, vec![Event::PointerGone]);
                for _ in 0..12 { narrow_frame(&ctx, &mut app, vec![]); }
                if fully_visible() { break; }
            }
            wheeled = true;
            let view = anchors::snapshot(&ctx)["thread.transcript"].visual;
            let pos = Pos2::new(view.left() + 16.0, view.center().y);
            narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(pos), Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, direction * 24.0), modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
            }]);
        }
        if fully_visible() { break; }
    }
    assert!(fully_visible(), "wheel cannot reveal {choice}; final anchor {:?}, present choices {:?}",
        app.ui.history.current().and_then(|entry| entry.anchor.as_ref()),
        anchors::snapshot(&ctx).keys().filter(|key| key.contains("r-q1.question.approach")).collect::<Vec<_>>());
    let snapshot = anchors::snapshot(&ctx);
    let option = snapshot[choice];
    if let Some(jump) = snapshot.get("transcript.jump") {
        assert!(!jump.visual.intersect(option.hit.unwrap()).is_positive());
        assert!(!jump.visual.intersect(option.text.unwrap()).is_positive());
    }
    let draft = (threads::fix(), "r-q1".into());
    assert_eq!(app.ui.questions[&draft].selected["approach"], ["Rewrite the reader".to_owned()].into_iter().collect());
    narrow_click(&ctx, &mut app, option.hit.unwrap().center());
    assert_eq!(app.ui.questions[&draft].selected["approach"], ["Add a compatibility shim".to_owned()].into_iter().collect());
}

#[test]
fn shell_usage_popover_opens_from_the_strip_and_exports_both_headings() {
    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "110");
    let status = hit(&ctx, "sidebar.footer.status").center();
    assert!(!drawn(&ctx, "menu.surface.sidebar.usage"));
    narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(status)]);
    for pressed in [true, false] {
        narrow_frame(&ctx, &mut app, vec![Event::PointerButton {
            pos: status, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
    narrow_frame(&ctx, &mut app, vec![]);
    let snapshot = anchors::snapshot(&ctx);
    let surface = snapshot["menu.surface.sidebar.usage"].visual;
    assert_eq!(surface.width(), 316.0);
    for section in ["usage", "hub"] {
        let heading = snapshot[&format!("menu.header.sidebar.usage.{section}")];
        assert!(surface.contains_rect(heading.visual));
        assert!(heading.text.is_some());
    }
    let editor = narrow_hit(&ctx, "composer.editor");
    let outside = egui::pos2(editor.right() - hird_core::design::space::S, editor.center().y);
    assert!(!surface.contains(outside));
    narrow_click(&ctx, &mut app, outside);
    assert!(!drawn(&ctx, "menu.surface.sidebar.usage"), "an outside click closes the transient popover");
    narrow_click(&ctx, &mut app, editor.center());
    let draft = hird_core::attachments::DraftRef::Thread(threads::orchestrator());
    assert!(ctx.memory(|m| m.has_focus(crate::composer::composer_id(&draft))));
}

#[test]
fn narrow_usage_surface_fits_below_the_caption_at_short_height() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "110");
    let client = vec2(720.0, 480.0);
    app.ui.layout_size = Some(client);
    for _ in 0..8 {
        app.pump_demo();
        narrow_frame(&ctx, &mut app, vec![]);
    }
    assert!(!drawn(&ctx, "menu.surface.sidebar.usage"));
    narrow_click(&ctx, &mut app, hit(&ctx, "sidebar.footer.status").center());
    let surface = hit(&ctx, "menu.surface.sidebar.usage");
    assert_eq!(surface.width(), 316.0);
    assert!(surface.top() >= anchors::regions(&ctx)["titlebar"].bottom());
    assert!(Rect::from_min_size(Pos2::ZERO, client).contains_rect(surface));
    for heading in ["usage", "hub"] {
        assert!(surface.contains_rect(hit(&ctx, &format!("menu.header.sidebar.usage.{heading}"))));
    }
}

#[test]
fn extra_layout_passes_keep_a_navigated_request_in_view() {
    let ctx = egui::Context::default();
    let app = narrow_fixture(&ctx, "25@budget");
    let thread = threads::orchestrator();

    assert_eq!(ctx.options(|options| options.max_passes.get()), 4);
    assert_eq!(app.client.state.selected_thread(), Some(&thread));
    assert_ne!(app.ui.at_end.as_ref(), Some(&thread));
    assert_eq!(
        narrow_hit(&ctx, "transcript.card.r-perm.permission:allow").height(),
        hird_core::design::control::HEIGHT,
    );
}

#[test]
fn shell_permission_actions_take_their_own_centres_in_the_split() {
    for (scene, button, decision, always) in [
        ("25@budget", "deny", "deny", false),
        ("25@budget", "allow", "allow", false),
        ("25@budget", "always", "allow", true),
        ("25", "always", "allow", true),
    ] {
        let ctx = egui::Context::default();
        let mut app = narrow_fixture(&ctx, scene);
        let hub = app.demo.clone().unwrap();
        let before = hub.requests().len();
        let action_count = app.ui.applied.len();
        let target = format!("transcript.card.r-perm.permission:{button}");
        let hit = narrow_hit(&ctx, &target);
        assert_eq!(hit.height(), hird_core::design::control::HEIGHT, "{scene}: {button}");
        assert!(!hit.intersect(crate::anchors::snapshot(&ctx)["transcript.jump"].visual).is_positive());
        narrow_click(&ctx, &mut app, hit.center());
        let responses: Vec<_> = hub.requests().into_iter().skip(before)
            .filter(|(_, method, _)| method == "request/respond").collect();
        assert_eq!(responses.len(), 1, "{scene}: {button}");
        let reply = &responses[0].2;
        assert_eq!(reply["threadId"], threads::orchestrator().thread.as_str());
        assert_eq!(reply["requestId"], "r-perm");
        assert_eq!(reply["response"]["decision"], decision);
        assert_eq!(reply["response"]["alwaysAllow"], always);
        assert!(!since(&app, action_count).iter().any(|action| matches!(action, Action::JumpToEnd(_) | Action::LatestHistory(_))));
    }
}

#[test]
fn shell_wide_split_permission_origin_link_opens_its_exact_worker_item() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    crate::screenshot::setup(&mut app, "25@e-wide-pane");
    for _ in 0..16 {
        app.pump_demo();
        frame(&ctx, &mut app, Vec::new());
    }
    let worker = threads::index();
    assert_eq!(app.client.state.selected_thread(), Some(&threads::orchestrator()));
    // Leave the end with ordinary scrolling and keep the origin link actionable.
    app.apply(vec![Action::JumpToEnd(threads::orchestrator())]);
    settle(&ctx, &mut app);
    let viewport = anchors::snapshot(&ctx)["thread.transcript"].visual;
    frame(&ctx, &mut app, vec![Event::PointerMoved(viewport.center())]);
    frame(&ctx, &mut app, vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 96.0), modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
    }]);
    // The queued press and release use the current hit, so let wheel inertia finish.
    for _ in 0..36 {
        frame(&ctx, &mut app, vec![]);
    }
    let snapshot = anchors::snapshot(&ctx);
    let origin = snapshot["transcript.card.r-index.originLink"].hit.unwrap();
    assert_ne!(app.ui.at_end.as_ref(), Some(&threads::orchestrator()));
    assert!(snapshot.get("transcript.jump").is_none_or(|jump| !origin.intersect(jump.visual).is_positive()));
    let before = app.ui.applied.len();
    click(&ctx, &mut app, origin.center(), PointerButton::Primary);
    assert_eq!(app.client.state.selected_thread(), Some(&worker));
    assert!(since(&app, before).iter().any(|action| matches!(action, Action::OpenAt(key, Some(item))
        if key == &worker && item.as_str() == "i3")));
}

#[test]
fn shell_narrow_request_cards_leave_their_first_actions_reachable() {
    for (scene, id) in [
        ("01", "transcript.card.r-fix.approval:allow"),
        ("25@budget", "transcript.card.r-perm.permission:allow"),
        ("20", "transcript.budget.o-budget.continue"),
        ("05@unknown", "transcript.card.r-q5.latest"),
        ("10", "thread.banner.held.takeOver"),
        ("74", "thread.banner.held.fork"),
        ("96", "thread.banner.subagent.parent"),
    ] {
        for keyboard in [false, true] {
            let ctx = egui::Context::default();
            let mut app = narrow_fixture(&ctx, scene);
            for _ in 0..12 {
                app.pump_demo();
                narrow_frame(&ctx, &mut app, Vec::new());
            }
            let hub = app.demo.clone().unwrap();
            let request_count = hub.requests().len();
            let before = app.ui.applied.len();
            if keyboard {
                if matches!(scene, "20" | "05@unknown") {
                    let key = app.client.state.selected_thread().unwrap();
                    let first = app.client.state.transcripts[key].items().first().unwrap();
                    let view = anchors::snapshot(&ctx)["thread.transcript"].visual;
                    let (item, offset) = match scene {
                        "05@unknown" => ("q5".into(), -view.height()),
                        _ => (first.id.clone(), 0.0),
                    };
                    app.ui.timeline.force_inset = Some(hird_core::history::Anchor { item, offset });
                    for _ in 0..4 {
                        narrow_frame(&ctx, &mut app, vec![]);
                    }
                    app.ui.timeline.force_inset = None;
                    assert!(!drawn(&ctx, id), "{scene} starts with its action scrolled out");
                }
                let backwards = scene == "05@unknown";
                if backwards {
                    // The reply-status card is the last action in this slice of history.
                    // Start at the scrollbar, the next keyboard stop in reading order.
                    let thread = app.client.state.selected_thread().unwrap();
                    ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("transcript-scrollbar", thread.to_string()))));
                    narrow_frame(&ctx, &mut app, vec![]);
                    assert!(!drawn(&ctx, id));
                }
                narrow_tab_to_anchor(&ctx, &mut app, id, backwards);
                narrow_key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
            } else {
                let at = narrow_hit(&ctx, id).center();
                narrow_click(&ctx, &mut app, at);
            }
            let sent = &hub.requests()[request_count..];
            let actions = since(&app, before);
            match scene {
                "01" => {
                    let replies: Vec<_> = sent.iter().filter(|(_, method, _)| method == "request/respond").collect();
                    assert_eq!(replies.len(), 1);
                    assert_eq!(replies[0].2["requestId"], "r-fix");
                    assert_eq!(replies[0].2["response"]["decision"], "allow");
                    assert_eq!(replies[0].2["threadId"], threads::fix().thread.as_str());
                }
                "25@budget" => {
                    let replies: Vec<_> = sent.iter().filter(|(_, method, _)| method == "request/respond").collect();
                    assert_eq!(replies.len(), 1);
                    assert_eq!(replies[0].2["requestId"], "r-perm");
                    assert_eq!(replies[0].2["threadId"], threads::orchestrator().thread.as_str());
                    assert_eq!(replies[0].2["response"]["decision"], "allow");
                    assert_eq!(replies[0].2["response"]["alwaysAllow"], false);
                }
                "20" => {
                    let root = threads::orchestrator().address();
                    assert_eq!(actions.iter().filter(|a| matches!(a, Action::ContinueBudget(k) if k == &root)).count(), 1);
                    app.pump_demo();
                    assert!(!app.client.state.budgets[&root].exhausted);
                }
                "05@unknown" => assert_eq!(sent.iter().filter(|(_, method, params)| {
                    method == "thread/subscribe" && params["threadId"] == threads::fix().thread.as_str()
                }).count(), 1),
                "10" => assert_eq!(sent.iter().filter(|(_, method, params)| {
                    method == "thread/takeOver" && params["threadId"] == threads::handshake().thread.as_str()
                }).count(), 1),
                "74" => assert!(actions.iter().any(|a| matches!(a, Action::OpenFork(k) if k == &threads::handshake())) && app.ui.fork.is_some()),
                _ => assert_eq!(app.client.state.selected_thread(), Some(&threads::search())),
            }
        }
    }
}

#[test]
fn shell_strip_move_and_archive_notices_leave_the_editors_centre_reachable() {
    use hird_core::attachments::DraftRef;
    for scene in ["73", "82"] {
        let ctx = egui::Context::default();
        let mut app = narrow_fixture(&ctx, scene);
        let draft = DraftRef::Thread(app.client.state.selected_thread().unwrap().clone());
        let id = crate::composer::composer_id(&draft);
        let editor = narrow_hit(&ctx, "composer.editor");
        let notice = anchors::snapshot(&ctx)["sidebar.notice"].visual;
        assert!(!notice.intersect(editor).is_positive());
        assert!(!ctx.memory(|m| m.has_focus(id)));
        narrow_click(&ctx, &mut app, editor.center());
        assert!(ctx.memory(|m| m.has_focus(id)));
        let marker = "Composer input while a sidebar notice is visible.";
        assert!(!app.client.draft(&draft).is_some_and(|d| d.text.contains(marker)));
        narrow_frame(&ctx, &mut app, vec![Event::Text(marker.into())]);
        assert!(app.client.draft(&draft).unwrap().text.contains(marker));
        let action = if scene == "82" { "sidebar.move.undo" } else { "sidebar.report.dismiss" };
        let before = app.ui.applied.len();
        narrow_click(&ctx, &mut app, hit(&ctx, action).center());
        assert!(!drawn(&ctx, "sidebar.notice"));
        assert_eq!(since(&app, before).iter().filter(|a| matches!(a, Action::UndoMove)).count(), usize::from(scene == "82"));
        assert!(app.client.draft(&draft).unwrap().text.contains(marker));
    }
}

#[test]
fn shell_jump_button_keeps_the_transcript_and_rail_stable_after_a_user_scroll() {
    let ctx = egui::Context::default();
    let mut app = narrow_fixture(&ctx, "25@budget");
    app.client.state.transcripts.get_mut(&threads::orchestrator()).unwrap().prompts = Some(
        (0..10).map(|i| hird_protocol::TimelinePrompt {
            item_id: hird_protocol::ItemId::new(format!("earlier-prompt-{i}")),
            title: format!("Earlier prompt {i}"), at: None,
        }).collect(),
    );
    narrow_frame(&ctx, &mut app, vec![]);
    let initial = anchors::snapshot(&ctx);
    let band = initial["transcript.jump"].hit.unwrap();
    assert!(initial["thread.transcript"].visual.contains_rect(band));
    assert!(!app.ui.at_end.as_ref().is_some_and(|key| key == &threads::orchestrator()));
    let hub = app.demo.clone().unwrap();
    let before = hub.requests().len();
    narrow_click(&ctx, &mut app, band.center());
    assert_eq!(app.ui.at_end.as_ref(), Some(&threads::orchestrator()));
    assert!(!drawn(&ctx, "transcript.jump"));
    let bottom = anchors::snapshot(&ctx);
    let viewport = bottom["thread.transcript"].visual;
    let rail = bottom["timeline"].visual;
    let dashes = app.ui.timeline.dashes.clone();
    let fixed: Vec<_> = ["thread.title", "composer", "agents.floating.pill", "wsl.notices", "sidebar.notice"]
        .into_iter().filter_map(|id| bottom.get(id).map(|anchor| (id, anchor.visual))).collect();
    let wheel = |delta| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, delta), modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel,
    };
    narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(viewport.center())]);
    for delta in [192.0, -192.0] {
        let events = [vec![wheel(delta)]].into_iter().chain((0..12).map(|_| vec![]));
        for events in events {
            narrow_frame(&ctx, &mut app, events);
            let frame = anchors::snapshot(&ctx);
            assert_eq!(frame["timeline"].visual, rail, "wheel {delta}: timeline rail");
            assert_eq!(app.ui.timeline.dashes, dashes, "wheel {delta}: dash positions");
            for (id, bounds) in &fixed {
                assert_eq!(frame[*id].visual, *bounds, "wheel {delta}: {id}");
            }
        }
        let frame = anchors::snapshot(&ctx);
        if delta > 0.0 {
            assert_eq!(frame["thread.transcript"].visual, viewport);
            assert!(viewport.contains_rect(frame["transcript.jump"].visual));
            assert!(!rail.intersects(frame["transcript.jump"].hit.unwrap()));
        } else {
            assert!(!frame.contains_key("transcript.jump"));
        }
    }
    assert!(hub.requests()[before..].iter().all(|(_, method, _)| method != "request/respond"));
}

#[test]
fn shell_jump_paints_transcript_on_both_sides_of_the_button() {
    for width in [720, 960, 1280] {
        for running in [false, true] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            let case = if running { "running" } else { "reading" };
            crate::screenshot::setup(&mut app, &format!("feedback-{width}-jump-{case}"));
            let thread = app.client.state.selected_thread().unwrap().clone();
            let transcript = app.client.state.transcripts.get_mut(&thread).unwrap();
            let mut item = transcript.item(&"jump-prose".into()).unwrap().clone();
            let hird_protocol::ItemBody::AgentMessage(message) = &mut item.body else { unreachable!() };
            // Make the text dense at all three widths so every test has ink beside the pill.
            message.text = "Read the current integration notes before adding the next change. ".repeat(160);
            transcript.upsert(item, transcript.revision + 1);
            for _ in 0..6 { narrow_frame(&ctx, &mut app, vec![]); }
            let size = app.ui.layout_size.unwrap();
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
            let mut frame = eframe::Frame::_new_kittest();
            let mut output = ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut frame));
            output.textures_delta.clear();
            let controls = anchors::snapshot(&ctx);
            let jump = controls["transcript.jump"].hit.unwrap();
            let viewport = controls["thread.transcript"].visual;
            assert!(viewport.contains_rect(jump), "{width} {case}");
            let sides = [
                Rect::from_min_max(Pos2::new(viewport.left(), jump.top()), jump.left_bottom()),
                Rect::from_min_max(jump.right_top(), Pos2::new(viewport.right(), jump.bottom())),
            ];
            for side in sides {
                assert!(output.shapes.iter().any(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else { return false };
                    text.galley.text().contains("Read the current integration notes")
                        && text.visual_bounding_rect().intersect(shape.clip_rect).intersect(side).is_positive()
                }), "{width} {case}: the transcript must paint behind the pill in {side:?}");
            }
            if running {
                assert!(controls["composer.commands.toggle"].visual.top() >= jump.bottom(), "{width}");
            }
        }
    }
}

/// No thread waits for the user: the demo's requests and needs-you states are cleared, so the
/// envelope depends on the unread marks alone.
fn no_one_waits(app: &mut HirdApp) {
    let waiting: Vec<_> = hird_core::attention::AttentionMap::compute(&app.client.state).own.into_keys().collect();
    for key in &waiting {
        app.client.state.hints.remove(key);
        if let Some(r) = app.client.state.threads.get_mut(key)
            && r.summary.state == hird_protocol::ThreadState::NeedsAttention
        {
            r.summary.state = hird_protocol::ThreadState::Idle;
        }
    }
    assert!(hird_core::attention::AttentionMap::compute(&app.client.state).own.is_empty(), "nothing waits for the user");
}

/// The envelope shows only while Updates has a card: an unread thread with no parent, or a
/// thread waiting for the user. An unread worker alone (its parent consolidates) shows nothing.
#[test]
fn shell_envelope_shows_only_while_updates_has_a_card() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    // Threads wait for the user in the demo: Updates has their cards.
    settle(&ctx, &mut app);
    assert!(anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "shown while a thread waits, nothing unread");
    no_one_waits(&mut app);
    settle(&ctx, &mut app);
    assert!(!anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "hidden with nothing unread and nothing waiting");
    // An unread worker alone: still nothing to show.
    app.client.state.view.entry(threads::users()).or_default().unseen = true;
    settle(&ctx, &mut app);
    assert!(!anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "an idle worker has no card");
    // An unread thread with no parent brings it back.
    app.client.state.view.entry(threads::notes()).or_default().unseen = true;
    settle(&ctx, &mut app);
    assert!(anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "back with an unread thread");
}

#[test]
fn shell_mark_all_read_top_bar_and_header_context_menu() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    no_one_waits(&mut app);
    let fix = threads::fix();
    let notes = threads::notes();
    let worker = threads::users();
    let remote_worker = threads::billing();
    settle(&ctx, &mut app);
    assert!(!anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "hidden when nothing is unread");

    for key in [&fix, &notes, &worker, &remote_worker] {
        app.client.state.view.entry(key.clone()).or_default().unseen = true;
    }
    settle(&ctx, &mut app);
    let mark_btn = hit(&ctx, "sidebar.bar.markRead");
    let new_btn = hit(&ctx, "sidebar.bar.new");
    assert!(mark_btn.right() <= new_btn.left() + 0.5, "open-envelope icon sits beside New in the top bar");

    // Right-click Pinned (which holds orchestrator, itself read, with unread workers) -> marks its workers read too.
    click(&ctx, &mut app, hit(&ctx, "sidebar.group.pinned").center(), PointerButton::Secondary);
    click(&ctx, &mut app, hit(&ctx, "menu.item.section.markAllRead").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(!app.client.state.is_unseen(&worker), "Pinned header cleared its thread's local unread worker");
    assert!(!app.client.state.is_unseen(&remote_worker), "Pinned header cleared its thread's cross-machine unread worker");
    assert!(app.client.state.is_unseen(&fix), "other group stays unread");
    assert!(app.client.state.is_unseen(&notes), "other group stays unread");

    // Right-click the project group header containing `fix` and choose Mark all as read.
    let group_id = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, &fix).unwrap();
    click(&ctx, &mut app, hit(&ctx, &format!("sidebar.group.{group_id}")).center(), PointerButton::Secondary);
    click(&ctx, &mut app, hit(&ctx, "menu.item.section.markAllRead").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(!app.client.state.is_unseen(&fix), "group header cleared its own unread thread");
    assert!(app.client.state.is_unseen(&notes), "other group stays unread");

    // Re-mark `fix`, then right-click its project heading to clear the whole project.
    app.client.state.view.entry(fix.clone()).or_default().unseen = true;
    settle(&ctx, &mut app);
    let machine_id = hird_core::sidebar::project_fold_key(&app.client.state.project_of(&fix).unwrap().key());
    click(&ctx, &mut app, hit(&ctx, &format!("sidebar.group.{machine_id}")).center(), PointerButton::Secondary);
    click(&ctx, &mut app, hit(&ctx, "menu.item.section.markAllRead").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(!app.client.state.is_unseen(&fix), "machine header cleared its unread thread");
    assert!(app.client.state.is_unseen(&notes), "other machine stays unread");

    // Re-mark a worker, then the top-bar envelope opens Updates, whose Mark all as read marks
    // everything as read and closes it.
    app.client.state.view.entry(worker.clone()).or_default().unseen = true;
    settle(&ctx, &mut app);
    click(&ctx, &mut app, hit(&ctx, "sidebar.bar.markRead").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(app.ui.updates.is_some(), "the envelope opens Updates");
    assert!(app.client.state.is_unseen(&worker), "opening Updates marks nothing");
    click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.mark-all").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(app.ui.updates.is_none(), "Mark all as read closes Updates");
    assert!(!app.client.state.is_unseen(&notes));
    assert!(!app.client.state.is_unseen(&worker));
    assert!(!anchors::snapshot(&ctx).contains_key("sidebar.bar.markRead"), "button disappears once everything is read");
}

/// In a narrow sidebar the envelope never overlaps the `⋯`: from the minimum width up, it is
/// either drawn clear of it or listed in the `⋯` menu, where it still opens Updates.
#[test]
fn shell_mark_all_read_never_overlaps_the_overflow_in_a_narrow_sidebar() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let fix = threads::fix();
    app.client.state.view.entry(fix.clone()).or_default().unseen = true;
    let mut folded = false;
    let mut width = hird_core::strip::MIN_WIDTH;
    while width <= hird_core::strip::DEFAULT_WIDTH {
        app.ui.sidebar.width = width;
        settle(&ctx, &mut app);
        let snap = anchors::snapshot(&ctx);
        let mark = snap.contains_key("sidebar.bar.markRead").then(|| hit(&ctx, "sidebar.bar.markRead"));
        match mark {
            Some(mark) => {
                if snap.contains_key("sidebar.bar.overflow") {
                    let over = hit(&ctx, "sidebar.bar.overflow");
                    assert!(over.right() <= mark.left() + 0.5, "at {width}: ⋯ {over:?} overlaps envelope {mark:?}");
                }
            }
            None => {
                assert!(snap.contains_key("sidebar.bar.overflow"), "at {width}: envelope folded, so ⋯ is shown");
                folded = true;
            }
        }
        width += 5.0;
    }
    assert!(folded, "the minimum width folds the envelope into ⋯");
    app.ui.sidebar.width = hird_core::strip::MIN_WIDTH;
    settle(&ctx, &mut app);
    click(&ctx, &mut app, hit(&ctx, "sidebar.bar.overflow").center(), PointerButton::Primary);
    click(&ctx, &mut app, hit(&ctx, "menu.item.nav.updates").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(app.ui.updates.is_some(), "Updates in ⋯ opens Updates");
    click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.mark-all").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(!app.client.state.is_unseen(&fix), "its Mark all as read clears everything");
}

/// Updates walks the unread threads one card at a time: Keep unread moves on, Mark as read
/// clears that thread only, Previous steps back to a card already read, and the end says so.
#[test]
fn shell_updates_walks_unread_threads_one_card_at_a_time() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    let orch = threads::orchestrator();
    let notes = threads::notes();
    // The window shows the orchestrator at first, and a shown thread is never unread.
    app.open(&threads::fix(), None);
    for key in hird_core::sidebar::all_unseen_keys(&app.client.state) {
        app.client.state.view.entry(key).or_default().unseen = false;
    }
    for key in [&orch, &notes] {
        app.client.state.view.entry(key.clone()).or_default().unseen = true;
    }
    settle(&ctx, &mut app);
    click(&ctx, &mut app, hit(&ctx, "sidebar.bar.markRead").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(app.ui.updates.is_some());
    // Waiting threads come first, then the unread ones; Keep unread moves past every card
    // until notes, which Mark as read clears — that thread only.
    let current = |app: &HirdApp| app.ui.updates.as_ref().and_then(|s| s.current().cloned());
    let mut kept = Vec::new();
    while current(&app).is_some_and(|k| k != notes) {
        kept.push(current(&app).unwrap());
        click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.keep").center(), PointerButton::Primary);
        settle(&ctx, &mut app);
    }
    assert_eq!(current(&app), Some(notes.clone()), "notes has a card");
    assert!(kept.contains(&orch), "the orchestrator came before it (more recent)");
    assert!(app.client.state.is_unseen(&orch), "Keep unread leaves it unread");
    click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.next").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(!app.client.state.is_unseen(&notes), "Mark as read clears that thread");
    assert!(app.client.state.is_unseen(&orch), "and only that one");
    // Previous steps back to the card just read.
    click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.previous").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert_eq!(current(&app), Some(notes.clone()), "Previous finds the card read meanwhile");
    click(&ctx, &mut app, hit(&ctx, "dialog.updates.action.close").center(), PointerButton::Primary);
    settle(&ctx, &mut app);
    assert!(app.ui.updates.is_none(), "Close closes it");
}
