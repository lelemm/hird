//! The budget line in the real widget (P352), on a headless egui context with the demo fleet:
//! both limits, which one ran out, and the duration's right-click menu.

use egui::{self, Event, Pos2, RawInput, Rect, pos2, vec2};
use hird_core::agents::{PanelMode, agents_panel};
use hird_core::attention::AttentionMap;
use hird_core::demo::{Scene, threads};

use crate::app::{Action, HirdApp};

fn app(ctx: &egui::Context, scene: Option<Scene>) -> HirdApp {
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
fn frame(ctx: &egui::Context, app: &mut HirdApp, events: Vec<Event>, t: f64) -> (Vec<(String, Rect)>, Vec<Action>) {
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

#[test]
fn custom_hours_and_remove_change_the_limit_without_resetting_the_clock() {
    use egui::{Key, Modifiers, PointerButton};
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Some(Scene::BudgetOutOfTime));
    app.ui.panel = PanelMode::Docked;
    crate::anchors::enable(true);
    let root = threads::orchestrator().address();
    let hit = |id: &str| crate::anchors::snapshot(&ctx)[id].hit.unwrap().center();
    let click_control = |app: &mut HirdApp, id, time| frame(&ctx, app, click(hit(id), PointerButton::Primary), time).1;
    frame(&ctx, &mut app, vec![], 0.1);
    frame(&ctx, &mut app, vec![], 0.2);
    let old = &app.client.state.budgets[&root];
    assert_eq!(old.allowance.wall_clock_secs, 12 * 3600);
    assert!(old.exhausted);
    let acted = old.acted_at.clone();

    assert!(click_control(&mut app, "agents.budget.time", 0.3).is_empty());
    frame(&ctx, &mut app, vec![], 0.4);
    click_control(&mut app, "agents.budget.hours", 0.5);
    let select = Event::Key {
        key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND,
    };
    frame(&ctx, &mut app, vec![select, Event::Text("7".into())], 0.6);
    frame(&ctx, &mut app, vec![], 0.7);
    let actions = click_control(&mut app, "agents.budget.add", 0.8);
    assert!(matches!(actions.as_slice(), [Action::SetTimeLimit(r, Some(75_600))] if *r == root), "{actions:?}");
    app.apply(actions);
    app.pump_demo();
    let state = &app.client.state.budgets[&root];
    assert_eq!(state.allowance.wall_clock_secs, 75_600);
    assert_eq!(state.acted_at, acted);

    frame(&ctx, &mut app, vec![], 0.9);
    click_control(&mut app, "agents.budget.time", 1.0);
    frame(&ctx, &mut app, vec![], 1.1);
    let actions = click_control(&mut app, "menu.item.agents.budget.choice.4", 1.2);
    assert!(matches!(actions.as_slice(), [Action::SetTimeLimit(r, None)] if *r == root), "{actions:?}");
    app.apply(actions);
    app.pump_demo();
    let state = &app.client.state.budgets[&root];
    assert!(!state.allowance.time_limited());
    assert_eq!(state.acted_at, acted);
    let calls = app.demo.as_ref().unwrap().requests();
    assert!(!calls.iter().any(|(_, method, p)| method == "mesh/budget" && p["action"] == "continue"));
}

#[test]
fn continue_after_the_turn_limit_requests_another_allowance() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Some(Scene::BudgetReached));
    app.ui.panel = PanelMode::Docked;
    crate::anchors::enable(true);
    let root = threads::orchestrator().address();
    assert!(app.client.state.budgets[&root].exhausted);
    frame(&ctx, &mut app, vec![], 0.1);
    frame(&ctx, &mut app, vec![], 0.2);
    let resume = crate::anchors::snapshot(&ctx)["agents.budget.continue"].hit.unwrap().center();
    let (_, actions) = frame(&ctx, &mut app, click(resume, egui::PointerButton::Primary), 0.3);
    assert!(matches!(actions.as_slice(), [Action::ContinueBudget(r)] if *r == root), "{actions:?}");
    app.apply(actions);
    app.pump_demo();
    assert!(!app.client.state.budgets[&root].exhausted);
}
