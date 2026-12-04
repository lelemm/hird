//! The background mark in the WPF and Android frames (P439): a thread whose turn ended while
//! processes it started still run shows `background`, with the processes in its detail.

use super::*;
use yaac_core::demo::threads;
use yaac_protocol::{RunningCommand, ThreadState, Timestamp};

fn frame(app: &YaacApp) -> Value {
    let mut markdown = markdown_view::MarkdownView::default();
    let mut preview = markdown_view::MarkdownView::default();
    Value::Object(view(app, None, None, 0, &mut markdown, &mut preview, None))
}

/// Every object in the frame whose `id` is this thread's address and that has `field`.
fn rows<'a>(v: &'a Value, id: &str, field: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(m) => {
            if m.get("id").and_then(Value::as_str) == Some(id) && m.contains_key(field) {
                out.push(v);
            }
            m.values().for_each(|x| rows(x, id, field, out));
        }
        Value::Array(a) => a.iter().for_each(|x| rows(x, id, field, out)),
        _ => {}
    }
}

fn set(app: &mut YaacApp, key: &ThreadKey, state: ThreadState, commands: Option<Vec<RunningCommand>>) {
    let s = &mut app.client.state;
    s.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap().commands_current = true;
    let summary = &mut s.threads.get_mut(key).unwrap().summary;
    summary.turn_active = Some(state == ThreadState::Running);
    summary.state = state;
    summary.running_commands = commands;
}

#[test]
fn the_background_mark_reaches_the_sidebar_header_and_agents_rows() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = threads::orchestrator();
    let worker = threads::users();
    app.apply(vec![Action::Open(key.clone())]);
    app.client.pump();
    let process = RunningCommand {
        id: "p1".into(), command: "npm run dev".into(), observed_at: Timestamp::new("2026-11-23T12:00:00Z"), can_stop: true, controller: None,
    };
    set(&mut app, &key, ThreadState::Idle, Some(vec![process.clone()]));
    set(&mut app, &worker, ThreadState::Done, Some(vec![process.clone(), RunningCommand { id: "p2".into(), ..process.clone() }]));

    let f = frame(&app);
    assert_eq!(f["shell"]["mark"], "background");
    assert_eq!(f["shell"]["tag"], "Waiting on 1 background process");
    assert_eq!(f["shell"]["tagTone"], "idle");
    assert_eq!(f["shell"]["markTip"], "Waiting on 1 background process: npm run dev");
    let mut sidebar = Vec::new();
    rows(&f["sidebar"], &key.address().to_string(), "tone", &mut sidebar);
    assert!(!sidebar.is_empty(), "the thread is listed");
    for row in sidebar {
        assert_eq!(row["tone"], "background");
        assert_eq!(row["status"], "background");
        assert_eq!(row["detail"], "Waiting on 1 background process: npm run dev");
    }
    let mut agents = Vec::new();
    rows(&f["agents"], &worker.address().to_string(), "mark", &mut agents);
    assert!(!agents.is_empty(), "the worker is in Related agents");
    for row in agents {
        assert_eq!(row["mark"], "background");
        assert_eq!(row["markLabel"], "background");
        assert_eq!(row["markTip"], "Waiting on 2 background processes");
    }

    // The next turn: running, whatever still runs in the background.
    set(&mut app, &key, ThreadState::Running, Some(vec![process]));
    let f = frame(&app);
    assert_eq!(f["shell"]["mark"], "running");
    assert!(f["shell"]["markTip"].is_null());
    // The processes ended: no mark, as before.
    set(&mut app, &key, ThreadState::Idle, None);
    let f = frame(&app);
    assert_eq!(f["shell"]["mark"], "idle");
    let mut sidebar = Vec::new();
    rows(&f["sidebar"], &key.address().to_string(), "tone", &mut sidebar);
    assert!(sidebar.iter().all(|r| r["tone"] == "idle" && r["detail"].is_null()));
}
