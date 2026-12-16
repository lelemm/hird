//! The sidebar cache (docs/07-ui.md, "Rendering and memory"): what a frame draws from it is
//! what a fresh projection gives. In a debug build every cache hit is also checked against a
//! fresh projection (`crate::sidebar_cache`), so every test that draws a frame checks it too.

use super::*;

struct Window {
    ctx: egui::Context,
    app: HirdApp,
    t: f64,
}

impl Window {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let app = demo_app(&ctx);
        Self { ctx, app, t: 10.0 }
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.t += 1.0 / 60.0;
        let mut raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), time: Some(self.t), events, ..Default::default() };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut raw);
        let mut frame = eframe::Frame::_new_kittest();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| eframe::App::ui(app, ui, &mut frame));
        out.textures_delta.clear();
    }

    fn settle(&mut self) {
        for _ in 0..30 {
            self.frame(vec![]);
        }
    }
}

#[test]
fn an_idle_frame_leaves_the_state_alone() {
    let mut w = Window::new();
    w.app.apply(vec![Action::Open(threads::fix())]);
    w.settle();
    let before = w.app.client.state.revision();
    for _ in 0..20 {
        w.frame(vec![]);
    }
    assert_eq!(w.app.client.state.revision(), before, "an idle frame borrowed the state mutably");
}

#[test]
fn pointing_at_the_list_leaves_the_state_alone() {
    let mut w = Window::new();
    w.app.apply(vec![Action::Open(threads::fix())]);
    w.settle();
    let over = w.app.ui.list_rect.map(|r| r.center()).expect("the sidebar list");
    w.frame(vec![egui::Event::PointerMoved(over)]);
    w.settle();
    let before = w.app.client.state.revision();
    for _ in 0..20 {
        w.frame(vec![]);
    }
    assert_eq!(w.app.client.state.revision(), before, "a frame with the pointer on the list borrowed the state mutably");
}

/// The sections a frame draws from, and a fresh projection, are the same; and the list shows
/// them in their order unless the pointer holds it.
fn check(w: &Window, step: &str) {
    let app = &w.app;
    let now = app.now();
    let fresh = crate::sidebar::window_sections(app, &hird_core::attention::AttentionMap::compute(&app.client.state), now);
    let map = crate::sidebar_cache::attention(app);
    let cached = crate::sidebar_cache::window_sections(app, &map, now);
    assert!(*cached == fresh, "{step}: the cached sidebar differs from a fresh projection");
    let held = w.app.ui.list_rect.zip(w.ctx.pointer_hover_pos()).is_some_and(|(r, p)| r.contains(p));
    // The hub's search results (`state.find`) replace the list: it is not drawn, and keeps
    // the order it was last drawn in.
    let drawn = app.client.state.find.is_none() && app.ui.sidebar_tab == hird_core::schedules::SidebarTab::default();
    if !held && drawn {
        let order: Vec<_> = fresh.iter()
            .flat_map(|s| s.visible_rows().iter().chain(s.settled_rows.iter().filter(|_| crate::sidebar::settled_visible(app, s, &app.ui.search))).map(|r| r.key.clone()))
            .collect();
        assert_eq!(app.ui.list_order, order, "{step}: the list is not in the fresh order");
    }
}

/// Every step changes something the sidebar shows, through the client, an action, a window
/// preference or the clock, then draws frames; every frame that hits the cache also compares
/// it with a fresh projection (debug builds, `crate::sidebar_cache`).
#[test]
fn the_cached_sidebar_is_a_fresh_projection_throughout() {
    let mut w = Window::new();
    let base = w.app.now();
    w.app.clock = Clock::Story { base, frozen: true };
    w.app.apply(vec![Action::Open(threads::fix())]);
    w.settle();
    let hits = w.app.sidebar_cache.hits();
    let step = |w: &mut Window, name: &str, change: &dyn Fn(&mut Window)| {
        change(w);
        for _ in 0..3 {
            w.frame(vec![]);
        }
        check(w, name);
    };
    step(&mut w, "idle", &|_| {});
    let key = w.app.client.state.threads.keys().find(|k| **k != threads::fix()).expect("another thread").clone();
    step(&mut w, "a summary changes", &|w| {
        let mut summary = w.app.client.state.summary(&key).expect("the thread").clone();
        summary.title = "Renamed while drawn".into();
        summary.updated_at = hird_core::time::timestamp(w.app.now());
        w.app.client.state.upsert_summary(&key.target, summary);
    });
    step(&mut w, "pinned through the client", &|w| w.app.client.set_pinned(&key, true));
    step(&mut w, "unpinned through the client", &|w| w.app.client.set_pinned(&key, false));
    step(&mut w, "muted for a minute", &|w| w.app.apply(vec![Action::MuteUntil(key.clone(), Some(base + 60))]));
    step(&mut w, "a second passes", &|w| w.app.clock = Clock::Story { base: base + 1, frozen: true });
    step(&mut w, "the mute ends", &|w| w.app.clock = Clock::Story { base: base + 61, frozen: true });
    step(&mut w, "an hour passes", &|w| w.app.clock = Clock::Story { base: base + 3_661, frozen: true });
    step(&mut w, "muted", &|w| w.app.apply(vec![Action::SetMuted(key.clone(), true)]));
    step(&mut w, "the muted section opens", &|w| w.app.ui.muted_open = true);
    step(&mut w, "the archived section opens", &|w| w.app.ui.archived_open = true);
    step(&mut w, "grouped by machine", &|w| w.app.ui.grouping.machine = !w.app.ui.grouping.machine);
    step(&mut w, "grouped by project", &|w| w.app.ui.grouping.project = !w.app.ui.grouping.project);
    step(&mut w, "grouped by worktree", &|w| w.app.ui.grouping.worktree = !w.app.ui.grouping.worktree);
    step(&mut w, "older shown", &|w| w.app.ui.grouping.show_older = !w.app.ui.grouping.show_older);
    for order in hird_core::sidebar::Order::ALL {
        step(&mut w, "ordered", &|w| w.app.ui.ordering.order = order);
    }
    step(&mut w, "unseen first", &|w| w.app.ui.ordering.unseen_first = !w.app.ui.ordering.unseen_first);
    step(&mut w, "needs first", &|w| w.app.ui.ordering.needs_first = !w.app.ui.ordering.needs_first);
    step(&mut w, "running only", &|w| w.app.ui.ordering.running_only = !w.app.ui.ordering.running_only);
    step(&mut w, "running only off", &|w| w.app.ui.ordering.running_only = !w.app.ui.ordering.running_only);
    step(&mut w, "pinned always visible", &|w| w.app.ui.ordering.pinned_visible = !w.app.ui.ordering.pinned_visible);
    step(&mut w, "a search", &|w| w.app.ui.search = "fix".into());
    step(&mut w, "a longer search", &|w| w.app.ui.search = "fix the".into());
    step(&mut w, "no search", &|w| w.app.ui.search.clear());
    let group = w.app.ui.list_heads.first().map(|_| ()).and(crate::sidebar_cache::window_sections(&w.app, &crate::sidebar_cache::attention(&w.app), w.app.now())
        .iter().find(|s| s.header.is_some()).map(|s| s.id.clone()));
    if let Some(group) = group {
        step(&mut w, "a group folds", &|w| { w.app.ui.collapsed_groups.insert(group.clone()); });
        step(&mut w, "the group opens", &|w| { w.app.ui.collapsed_groups.remove(&group); });
    }
    step(&mut w, "discovered projects open", &|w| w.app.ui.sidebar_discovery.projects_open = !w.app.ui.sidebar_discovery.projects_open);
    step(&mut w, "an Android window", &|w| w.app.ui.platform = hird_core::input::Platform::Android);
    step(&mut w, "a desktop window", &|w| w.app.ui.platform = hird_core::input::Platform::default());
    step(&mut w, "another time zone", &|w| w.app.zone = hird_core::time::Zone::default());
    // The pointer on the list holds the order (D116) while the state changes under it.
    let over = w.app.ui.list_rect.map(|r| r.center()).expect("the sidebar list");
    w.frame(vec![egui::Event::PointerMoved(over)]);
    step(&mut w, "held, a thread moves up", &|w| {
        let mut summary = w.app.client.state.summary(&key).expect("the thread").clone();
        summary.updated_at = hird_core::time::timestamp(w.app.now() + 5);
        w.app.client.state.upsert_summary(&key.target, summary);
    });
    step(&mut w, "held, idle", &|_| {});
    w.frame(vec![egui::Event::PointerGone]);
    step(&mut w, "released", &|_| {});
    step(&mut w, "a new client", &|w| {
        let state = std::mem::take(&mut *w.app.client.state);
        w.app.client.state = hird_core::tracked::Tracked::new(state);
    });
    assert!(w.app.sidebar_cache.hits() > hits + 40, "the frames drew from the cache");
}

/// A frame that changes the state after taking its attention map (an action handled before the
/// list is drawn) projects the changed state, with that map, as it did uncached.
#[test]
fn a_change_within_a_frame_is_projected() {
    let mut w = Window::new();
    w.app.apply(vec![Action::Open(threads::fix())]);
    w.settle();
    let now = w.app.now();
    let map = crate::sidebar_cache::attention(&w.app);
    let before = crate::sidebar_cache::window_sections(&w.app, &map, now);
    let key = before.iter().flat_map(|s| &s.rows).map(|r| r.key.clone()).find(|k| *k != threads::fix()).expect("another row");
    let mut summary = w.app.client.state.summary(&key).expect("the thread").clone();
    summary.title = "Renamed within the frame".into();
    w.app.client.state.upsert_summary(&key.target, summary);
    let after = crate::sidebar_cache::window_sections(&w.app, &map, now);
    assert!(*after != *before, "the new title shows");
    assert!(*after == crate::sidebar::window_sections(&w.app, &map, now));
}

#[test]
fn streaming_a_single_summary_hits_the_incremental_sidebar_cache() {
    let mut w = Window::new();
    let base = w.app.now();
    w.app.clock = Clock::Story { base, frozen: true };
    w.app.apply(vec![Action::Open(threads::fix())]);
    let template = w.app.client.state.summary(&threads::fix()).unwrap().clone();
    let target = threads::fix().target;
    let key = hird_core::ThreadKey::new(target.clone(), "stream-probe-0000");
    let mut thread = template;
    thread.id = key.thread.clone();
    thread.title = "Streaming probe".into();
    thread.spawned_by = None;
    thread.root = None;
    thread.state = hird_protocol::ThreadState::Idle;
    thread.archived = false;
    thread.turn_active = None;
    thread.children = 0;
    thread.updated_at = hird_core::time::timestamp(base - 10);
    w.app.client.state.upsert_summary(&target, thread);
    w.settle();
    let hits_before = w.app.sidebar_cache.hits();
    for i in 0..10 {
        let mut summary = w.app.client.state.summary(&key).unwrap().clone();
        summary.preview = format!("Streaming delta {i}");
        summary.updated_at = hird_core::time::timestamp(base);
        w.app.client.state.upsert_summary(&target, summary);
        w.frame(vec![]);
    }
    assert!(w.app.sidebar_cache.hits() >= hits_before + 8, "expected incremental cache hits, got {}", w.app.sidebar_cache.hits() - hits_before);
}

#[test]
fn typing_in_composer_keeps_the_sidebar_cache_hot() {
    let mut w = Window::new();
    let base = w.app.now();
    w.app.clock = Clock::Story { base, frozen: true };
    w.app.apply(vec![Action::Open(threads::fix())]);
    w.settle();
    let at = w.ctx.read_response(crate::composer::composer_id(&DraftRef::Thread(threads::fix()))).map(|r| r.rect.center()).expect("the composer");
    w.frame(vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
    w.frame(vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
    w.settle();
    let before_sidebar_rev = w.app.client.state.sidebar_revision();
    let hits_before = w.app.sidebar_cache.hits();
    let key = |pressed| egui::Event::Key { key: egui::Key::A, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
    for _ in 0..10 {
        w.frame(vec![key(true), egui::Event::Text("a".into()), key(false)]);
    }
    assert_eq!(w.app.client.state.sidebar_revision(), before_sidebar_rev, "typing moved sidebar_revision");
    assert!(w.app.sidebar_cache.hits() >= hits_before + 10, "expected 10 cache hits while typing, got {}", w.app.sidebar_cache.hits() - hits_before);
}
