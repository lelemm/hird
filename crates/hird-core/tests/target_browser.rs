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
    assert!(paired[0].connected && paired[0].agents);

    // A pairing code.
    c.target_browser_pair(&target, true);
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
