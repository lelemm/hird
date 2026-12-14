//! The browser on the target (P622, P638) as the window sees it, against the demo hub: the
//! browsers and pairings, a thread using a paired profile, its tabs, and a cast with one frame
//! in flight and input flushed once per frame.

mod common;

use common::{boot, settle};
use hird_core::key::ThreadKey;
use hird_protocol::{TargetBrowserInput, TargetBrowserInputKind, TargetBrowserMouse, TargetBrowserPointerKind, TargetBrowserViewport, TargetId};

fn enable(c: &mut hird_core::client::Client, target: &TargetId) {
    let t = c.state.targets.iter_mut().find(|t| &t.entry.id == target).unwrap();
    t.entry.state.daemon = Some(serde_json::from_value(serde_json::json!({
        "build": "demo", "older": false, "schemaHashMatches": true, "targetBrowser": true
    })).unwrap());
}

#[test]
fn a_thread_uses_a_paired_profile_and_shows_its_tab_through_a_cast() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    enable(&mut c, &target);
    let thread = c.state.threads.keys().find(|k| k.target == target).unwrap().thread.clone();
    let key = ThreadKey::new(target.clone(), thread);

    // The target's browsers × profiles, with the paired one ready for the + menu.
    c.target_browser_refresh(&target);
    settle(&mut c, &hub);
    let paired = c.state.target_browser.paired(&target);
    assert_eq!(paired.len(), 1);
    assert_eq!(paired[0].label, "Microsoft Edge · Work");
    assert!(paired[0].connected);

    // A pairing code.
    c.target_browser_pair(&target);
    settle(&mut c, &hub);
    assert!(c.state.target_browser.codes[&target].0.starts_with("hird:"));

    // The thread uses it; the user opens a tab.
    c.target_browser_use(&key, Some(&paired[0].pairing));
    settle(&mut c, &hub);
    assert_eq!(c.state.target_browser.threads[&key].pairing.as_deref(), Some(paired[0].pairing.as_str()));
    c.target_tab_open(&key, "http://localhost:5173/");
    settle(&mut c, &hub);
    let tab = c.state.target_browser.threads[&key].tabs[0].tab.clone();

    // A cast: the frame arrives, is drawn, and only then acknowledged.
    let viewport = TargetBrowserViewport { width: 412, height: 640, scale: 2.625, mobile: true, touch: true };
    let cast = c.target_cast(&key, &tab, viewport.clone());
    assert_eq!(c.target_cast(&key, &tab, viewport), cast, "the same tab keeps its cast");
    settle(&mut c, &hub);
    assert_eq!(c.state.target_browser.casts[&cast].title, "Customers — Contoso CRM");
    let frame = c.target_take_frame(&cast).expect("a frame");
    assert_eq!(&frame.jpeg[..2], &[0xff, 0xd8]);
    assert!(c.target_take_frame(&cast).is_none(), "taken once");
    let acks = |hub: &hird_core::demo::DemoHub| hub.target_browser_seen().iter().filter(|(m, _)| m == "targetBrowser/frameAck").count();
    assert_eq!(acks(&hub), 0, "not acknowledged before it is drawn");
    c.target_frame_drawn(&cast, frame.seq);
    settle(&mut c, &hub);
    assert_eq!(acks(&hub), 1);

    // Input captured during a frame goes out together, once.
    for x in [10.0, 12.0, 14.0] {
        let t = c.state.target_browser.casts[&cast].clock_ms();
        c.target_input(&cast, TargetBrowserInput { kind: TargetBrowserInputKind::Mouse, mouse: Some(TargetBrowserMouse {
            t, kind: TargetBrowserPointerKind::Move, x, y: 20., button: None, buttons: 0, click_count: 0, delta_x: 0., delta_y: 0., modifiers: 0 }),
            touch: None, key: None, text: None });
    }
    c.target_flush_input();
    c.target_flush_input();
    settle(&mut c, &hub);
    let inputs: Vec<_> = hub.target_browser_seen().into_iter().filter(|(m, _)| m == "targetBrowser/input").collect();
    assert_eq!(inputs.len(), 1, "one message per frame");
    assert_eq!(inputs[0].1["samples"].as_array().unwrap().len(), 3);

    // Hiding the tab ends the cast; stopping the target closes its tabs there.
    c.target_uncast(&cast);
    c.target_browser_use(&key, None);
    settle(&mut c, &hub);
    assert!(c.state.target_browser.casts.is_empty());
    assert!(c.state.target_browser.threads[&key].tabs.is_empty());
    assert!(hub.target_browser_seen().iter().any(|(m, p)| m == "targetBrowser/uncast" && p["cast"] == cast));
}

#[test]
fn answers_are_kept_not_asked_again_every_pass_and_an_ended_cast_waits_for_the_user() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    enable(&mut c, &target);
    let thread = c.state.threads.keys().find(|k| k.target == target).unwrap().thread.clone();
    let key = ThreadKey::new(target.clone(), thread);
    let asked = |hub: &hird_core::demo::DemoHub, m: &str| hub.target_browser_seen().iter().filter(|(x, _)| x == m).count();

    // Every pass asks, but only the first one goes out (no request/repaint loop).
    for _ in 0..5 {
        c.target_browser_refresh(&target);
        c.target_browser_thread(&key);
        settle(&mut c, &hub);
    }
    assert_eq!(asked(&hub, "targetBrowser/list"), 1);
    assert_eq!(asked(&hub, "targetBrowser/tabs"), 1);

    // Choosing a profile is assumed at once, so a pass before the answer keeps the new tab.
    c.target_browser_use(&key, Some("p-demo-work"));
    assert_eq!(c.state.target_browser.threads[&key].pairing.as_deref(), Some("p-demo-work"));
    settle(&mut c, &hub);
    c.target_tab_open(&key, "http://localhost:5173/");
    settle(&mut c, &hub);
    let tab = c.state.target_browser.threads[&key].tabs[0].tab.clone();

    // An ended cast keeps its reason; it is not replaced until the user shows the tab again.
    let viewport = TargetBrowserViewport { width: 800, height: 600, scale: 1., mobile: false, touch: false };
    let cast = c.target_cast(&key, &tab, viewport.clone());
    settle(&mut c, &hub);
    c.state.target_browser.casts.get_mut(&cast).unwrap().ended = Some("The tab is shown on another device.".into());
    assert_eq!(c.target_cast(&key, &tab, viewport.clone()), cast, "not restarted by itself");
    assert_eq!(asked(&hub, "targetBrowser/cast"), 1);
    c.target_uncast(&cast);
    assert_ne!(c.target_cast(&key, &tab, viewport), cast, "Show again starts a new one");
}

#[test]
fn a_lost_hub_ends_casts_until_show_again() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    enable(&mut c, &target);
    let key = c.state.threads.keys().find(|k| k.target == target).unwrap().clone();
    let viewport = TargetBrowserViewport { width: 800, height: 600, scale: 1., mobile: false, touch: false };
    let id = c.target_cast(&key, "tab", viewport.clone());
    settle(&mut c, &hub);
    let frame = c.target_take_frame(&id).unwrap();
    c.target_cast(&key, "tab", TargetBrowserViewport { width: 600, ..viewport.clone() });
    c.connection_lost();
    c.rebind(Box::new(hub.clone()));
    settle(&mut c, &hub);
    assert_eq!(c.state.target_browser.casts[&id].ended.as_deref(), Some("The connection to the hub was lost."));
    assert_eq!(c.target_cast(&key, "tab", viewport.clone()), id);
    c.target_flush_input();
    c.target_frame_drawn(&id, frame.seq);
    settle(&mut c, &hub);
    assert!(!hub.target_browser_seen().iter().any(|(m, _)| matches!(m.as_str(), "targetBrowser/frameAck" | "targetBrowser/input")));
    c.target_uncast(&id);
    assert_ne!(c.target_cast(&key, "tab", viewport), id);
}

#[test]
fn reattaching_refreshes_browser_snapshots_once_even_after_an_unanswered_query() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    let key = c.state.threads.keys().find(|k| k.target == target).unwrap().clone();
    for round in 1..=3 {
        enable(&mut c, &target);
        for _ in 0..2 {
            c.target_browser_refresh(&target);
            c.target_browser_thread(&key);
            if round != 2 { settle(&mut c, &hub); }
        }
        if round == 3 { break; }
        c.connection_lost();
        c.target_browser_refresh(&target);
        c.target_browser_thread(&key);
        c.rebind(Box::new(hub.clone()));
        settle(&mut c, &hub);
    }
    for method in ["targetBrowser/list", "targetBrowser/tabs"] {
        assert_eq!(hub.target_browser_seen().iter().filter(|(m, _)| m == method).count(), 3, "{method}");
    }
}

/// Address suggestions (P737): asked once typing pauses, only of a `hirdd` that offers them,
/// kept for the field only, and an answer for older text never replaces newer rows.
#[test]
fn the_address_field_asks_for_suggestions_once_typing_pauses() {
    use hird_core::target_browser::SUGGEST_DEBOUNCE;
    use std::time::Instant;
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    let thread = c.state.threads.keys().find(|k| k.target == target).unwrap().thread.clone();
    let key = ThreadKey::new(target.clone(), thread);
    let asked = |hub: &hird_core::demo::DemoHub| hub.target_browser_seen().into_iter().filter(|(m, _)| m == "targetBrowser/suggest").collect::<Vec<_>>();

    // An older hirdd: nothing is asked and nothing is shown.
    enable(&mut c, &target);
    let t0 = Instant::now();
    c.target_suggest_edit(&key, "", "dev", t0);
    assert!(c.target_suggest_poll(t0 + SUGGEST_DEBOUNCE * 2).is_none());
    settle(&mut c, &hub);
    assert!(asked(&hub).is_empty());
    assert!(c.state.target_browser.suggest.is_none());

    let t = c.state.targets.iter_mut().find(|t| t.entry.id == target).unwrap();
    t.entry.state.daemon.as_mut().unwrap().target_browser_suggest = true;
    // Typing: one question after the pause, for the last text.
    c.target_suggest_edit(&key, "", "d", t0);
    c.target_suggest_edit(&key, "", "de", t0 + SUGGEST_DEBOUNCE / 2);
    c.target_suggest_edit(&key, "", "dev", t0 + SUGGEST_DEBOUNCE);
    assert_eq!(c.target_suggest_poll(t0 + SUGGEST_DEBOUNCE), Some(t0 + SUGGEST_DEBOUNCE * 2), "still typing: wake later");
    assert!(c.target_suggest_poll(t0 + SUGGEST_DEBOUNCE * 2).is_none());
    assert!(c.target_suggest_poll(t0 + SUGGEST_DEBOUNCE * 3).is_none(), "asked once");
    settle(&mut c, &hub);
    let q = asked(&hub);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].1["text"], "dev");
    assert!(q[0].1.get("tab").is_none(), "a new tab names no tab");
    let s = c.state.target_browser.suggest.as_ref().unwrap();
    let urls: Vec<_> = s.visible().iter().map(|x| x.url.clone()).collect();
    assert_eq!(urls[0], "https://dev.azure.com/contoso/crm");
    assert!(urls.len() >= 3);

    // Typing on: the earlier rows that still match stay until the new answer.
    c.target_suggest_edit(&key, "", "dev.azure", t0 + SUGGEST_DEBOUNCE * 4);
    let s = c.state.target_browser.suggest.as_ref().unwrap();
    assert!(s.visible().iter().all(|x| x.url.contains("dev.azure")));
    // Arrow keys move through the rows and back to the text.
    let s = c.state.target_browser.suggest.as_mut().unwrap();
    s.step(1);
    assert_eq!(s.chosen(), Some("https://dev.azure.com/contoso/crm"));
    s.step(1);
    s.step(1);
    assert_eq!(s.chosen(), None, "past the last row: the text again");
    s.step(-1);
    assert!(s.chosen().is_some());

    // An empty field asks nothing; leaving the field drops everything.
    c.target_suggest_edit(&key, "", "  ", t0 + SUGGEST_DEBOUNCE * 5);
    assert!(c.target_suggest_poll(t0 + SUGGEST_DEBOUNCE * 9).is_none());
    assert!(c.state.target_browser.suggest.as_ref().unwrap().visible().is_empty());
    c.target_suggest_close();
    assert!(c.state.target_browser.suggest.is_none());
    settle(&mut c, &hub);
    assert_eq!(asked(&hub).len(), 1);
}

/// P746: a thread with no chosen profile learns again where its agents go when the target's
/// profiles change (`targetBrowser/changed`), since `hirdd` sends it no `tabsChanged`.
#[test]
fn a_profile_change_asks_again_for_threads_without_a_chosen_profile() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    enable(&mut c, &target);
    let thread = c.state.threads.keys().find(|k| k.target == target).unwrap().thread.clone();
    let key = ThreadKey::new(target.clone(), thread);
    let asked = |hub: &hird_core::demo::DemoHub| hub.target_browser_seen().iter().filter(|(m, _)| m == "targetBrowser/tabs").count();
    c.target_browser_thread(&key);
    settle(&mut c, &hub);
    c.target_browser_thread(&key);
    settle(&mut c, &hub);
    assert_eq!(asked(&hub), 1, "once per attachment");
    assert!(c.state.target_browser.threads[&key].pairing.is_none());
    // Opening a profile there makes the demo hub send `targetBrowser/changed`.
    c.target_browser_open_profile(&target, "edge", "Default");
    settle(&mut c, &hub);
    c.target_browser_thread(&key);
    settle(&mut c, &hub);
    assert_eq!(asked(&hub), 2, "asked again after the profiles changed");
}

/// P735: a cast of a tab an agent is using offers Take control; taking it reaches `hirdd`,
/// and Hand back is offered until the user presses it.
#[test]
fn the_user_takes_an_agents_tab_and_hands_it_back() {
    let (mut c, hub) = boot();
    let target = c.state.targets.iter().find(|t| t.connected()).unwrap().entry.id.clone();
    enable(&mut c, &target);
    let thread = c.state.threads.keys().find(|k| k.target == target).unwrap().thread.clone();
    let key = ThreadKey::new(target.clone(), thread);
    c.target_browser_refresh(&target);
    settle(&mut c, &hub);
    let pairing = c.state.target_browser.paired(&target)[0].pairing.clone();
    c.target_browser_use(&key, Some(&pairing));
    settle(&mut c, &hub);
    c.target_tab_open(&key, "http://localhost:5173/?agent=1");
    settle(&mut c, &hub);
    let tab = c.state.target_browser.threads[&key].tabs[0].tab.clone();
    let viewport = TargetBrowserViewport { width: 412, height: 640, scale: 1., mobile: false, touch: false };
    let cast = c.target_cast(&key, &tab, viewport);
    settle(&mut c, &hub);
    assert_eq!(c.state.target_browser.casts[&cast].agent_controls(), Some(false), "Take control is offered");
    assert!(c.state.target_browser.casts[&cast].agent.as_ref().unwrap().cursor.is_some(), "the cursor to draw");
    c.target_agent_control(&cast, true);
    settle(&mut c, &hub);
    let sent: Vec<_> = hub.target_browser_seen().into_iter().filter(|(m, _)| m == "targetBrowser/agentControl").collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["take"], true);
    assert_eq!(c.state.target_browser.casts[&cast].agent_controls(), Some(true), "Hand back is offered");
    c.target_agent_control(&cast, false);
    settle(&mut c, &hub);
    assert_eq!(c.state.target_browser.casts[&cast].agent_controls(), Some(false));
}
