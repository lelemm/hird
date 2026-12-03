//! The budget line in the real widget (P352), on a headless egui context with the demo fleet:
//! both limits, which one ran out, and the duration's right-click menu.

use egui::{self, Event, Pos2, RawInput, Rect, pos2, vec2};
use yaac_core::agents::{PanelMode, agents_panel};
use yaac_core::attention::AttentionMap;
use yaac_core::demo::{Scene, threads};

use crate::app::{Action, YaacApp};

fn app(ctx: &egui::Context, scene: Option<Scene>) -> YaacApp {
    let mut app = crate::app::tests::demo_app(ctx);
    app.clock = crate::app::Clock::Story { base: app.now(), frozen: true };
    app.open(&threads::orchestrator(), None);
    if let (Some(scene), Some(hub)) = (scene, app.demo.clone()) {
        hub.play(scene);
        hub.drain();
    }
    app.pump_demo();
    app
}

/// One frame of the card or the docked panel; what it said (AccessKit labels and their
/// rectangles) and what it asked for.
fn frame(ctx: &egui::Context, app: &mut YaacApp, events: Vec<Event>, t: f64) -> (Vec<(String, Rect)>, Vec<Action>) {
    ctx.enable_accesskit();
    crate::anchors::clear(ctx);
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, time: Some(t), ..Default::default() };
    let mut actions = Vec::new();
    let thread = Rect::from_min_max(pos2(280.0, 40.0), pos2(1600.0, 900.0));
    let mut out = ctx.run_ui(input, |ui| {
        let map = AttentionMap::compute(&app.client.state);
        let key = app.client.state.selected_thread().cloned().unwrap();
        let panel = agents_panel(&app.client.state, &map, &key).unwrap();
        if app.ui.panel == PanelMode::Docked {
            egui::CentralPanel::default().show(ui, |ui| super::docked(ui, app, &panel, &mut actions));
        } else {
            super::floating(ui.ctx(), app, thread, &panel, &mut actions);
        }
    });
    out.textures_delta.clear();
    let nodes = out.platform_output.accesskit_update.take().map(|u| u.nodes).unwrap_or_default();
    let said = nodes
        .iter()
        .filter_map(|(_, n)| {
            let text = n.label().or(n.value())?.to_owned();
            let b = n.bounds()?;
            #[allow(clippy::cast_possible_truncation, reason = "points on a test screen")]
            let r = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
            Some((text, r))
        })
        .collect();
    (said, actions)
}

fn find<'a>(said: &'a [(String, Rect)], text: &str) -> Option<&'a Rect> {
    said.iter().find(|(t, _)| t == text).map(|(_, r)| r)
}

fn texts(said: &[(String, Rect)]) -> Vec<&str> {
    said.iter().map(|(t, _)| t.as_str()).collect()
}

fn click(at: Pos2, button: egui::PointerButton) -> Vec<Event> {
    let b = |pressed| Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::default() };
    vec![Event::PointerMoved(at), b(true), b(false)]
}

#[test]
fn the_card_shows_both_limits_and_which_ran_out() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Some(Scene::BudgetOutOfTime));
    app.ui.panel = PanelMode::Card;
    let mut said = Vec::new();
    for i in 0..3 {
        said = frame(&ctx, &mut app, vec![], f64::from(i) / 10.0).0;
    }
    for line in ["41 of 100 agent turns", "14 h since you acted (limit 12 h)", "Paused: 12 h without you ·", "Continue"] {
        assert!(find(&said, line).is_some(), "{line:?} in {:?}", texts(&said));
    }
}

#[test]
fn out_of_turns_says_so_in_the_docked_panel() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Some(Scene::BudgetReached));
    app.ui.panel = PanelMode::Docked;
    let mut said = Vec::new();
    for i in 0..3 {
        said = frame(&ctx, &mut app, vec![], f64::from(i) / 10.0).0;
    }
    for line in ["100 of 100 agent turns", "1 h since you acted · no time limit", "100 of 100 turns used ·"] {
        assert!(find(&said, line).is_some(), "{line:?} in {:?}", texts(&said));
    }
}

#[test]
fn the_time_limit_menu_extends_the_allowance_without_resuming_by_pointer_or_keyboard() {
    use egui::{Key, Modifiers, PointerButton};
    let key = |key, modifiers| [true, false].into_iter().map(|pressed| Event::Key {
        key, physical_key: None, pressed, repeat: false, modifiers,
    }).collect::<Vec<_>>();

    for opener in [0, 1, 2, 3, 4] {
        let ctx = egui::Context::default();
        let mut app = app(&ctx, Some(Scene::BudgetOutOfTime));
        app.ui.panel = PanelMode::Docked;
        crate::anchors::enable(true);
        let root = threads::orchestrator().address();
        assert_eq!(app.client.state.budgets[&root].allowance.wall_clock_secs, 12 * 3600);
        let expect = 18 * 3600;
        for i in 0..3 {
            frame(&ctx, &mut app, vec![], f64::from(i) / 10.0);
        }
        let anchors = || crate::anchors::snapshot(&ctx);
        let trigger = anchors()["agents.budget.time"].hit.unwrap();
        assert!(!anchors().contains_key("menu.surface.agents.budget.time"));
        if opener >= 2 {
            // The duration is the only clickable budget caption. Pointer focus on it uses
            // the same control as Tab, then Escape returns to that control.
            frame(&ctx, &mut app, click(trigger.center(), PointerButton::Primary), 0.21);
            frame(&ctx, &mut app, key(Key::Escape, Modifiers::NONE), 0.25);
            assert!(!anchors().contains_key("menu.item.agents.budget.choice.1"));
            assert!(ctx.memory(|m| m.focused()).is_some());
        }
        let open = match opener {
            0 => click(trigger.center(), PointerButton::Primary),
            1 => click(trigger.center(), PointerButton::Secondary),
            2 => key(Key::F10, Modifiers::SHIFT),
            3 => key(Key::Enter, Modifiers::NONE),
            _ => key(Key::Space, Modifiers::NONE),
        };
        let (_, actions) = frame(&ctx, &mut app, open, 0.4);
        assert!(!actions.iter().any(|a| matches!(a, Action::SetTimeLimit(..))), "opening the menu must not change the limit");
        frame(&ctx, &mut app, vec![], 0.5);
        let add = anchors()["menu.item.agents.budget.choice.1"].hit.unwrap();
        let (_, actions) = if opener <= 1 {
            frame(&ctx, &mut app, click(add.center(), PointerButton::Primary), 0.6)
        } else {
            frame(&ctx, &mut app, key(Key::ArrowDown, Modifiers::NONE), 0.6);
            frame(&ctx, &mut app, key(Key::Enter, Modifiers::NONE), 0.7)
        };
        assert!(matches!(actions.as_slice(), [Action::SetTimeLimit(r, Some(secs))] if *r == root && *secs == expect), "opener {opener}: {actions:?}");
    }
}
