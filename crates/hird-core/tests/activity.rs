//! The transcript view model: prose at full size, everything else as muted activity lines;
//! runs; folding; expansion; the task of a spawned thread; cards only for what needs the user.
mod common;

use common::{boot, settle};
use hird_core::activity::{Block, Expansion, FOLD_AFTER, LineMark, blocks};
use hird_core::attention::AttentionMap;
use hird_core::demo::{Scene, threads};
use hird_core::ThreadKey;

fn shape(c: &hird_core::client::Client, key: &ThreadKey, e: &Expansion) -> Vec<String> {
    let map = AttentionMap::compute(&c.state);
    blocks(&c.state, &map, key, e)
        .into_iter()
        .map(|b| match b {
            Block::User { .. } => "user".to_owned(),
            Block::Task { .. } => "task".to_owned(),
            Block::Prose { .. } => "prose".to_owned(),
            Block::Card { .. } => "card".to_owned(),
            Block::Handoff { .. } => "handoff".to_owned(),
            Block::Run { lines } => format!(
                "run[{}]",
                lines
                    .iter()
                    .map(|l| {
                        let counts = l.diff.map(|d| format!(" +{} −{}", d.added, d.removed)).unwrap_or_default();
                        format!("{}{}{}{counts}", if l.failed { "!" } else { "" }, if l.expanded { "+" } else { "" }, l.text)
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            Block::Folded { text, failed, .. } => format!("folded[{text}{}]", if failed { " !" } else { "" }),
            Block::TurnChanges { totals, expanded, .. } => {
                format!("changes[{} +{} −{}{}]", totals.text(), totals.added, totals.removed, if expanded { " open" } else { "" })
            }
            Block::Copy { worker, item } => format!("copy[{worker}/{item}]"),
            Block::Compaction { .. } => "compaction".to_owned(),
            Block::Wake { index } => format!("wake[{index}]"),
            Block::Worked { text, .. } => format!("worked[{text}]"),
        })
        .collect()
}

#[test]
fn the_orchestrator_reads_as_a_conversation_with_one_quiet_run() {
    let (c, _) = boot();
    let s = shape(&c, &threads::orchestrator(), &Expansion::default());
    assert_eq!(
        s,
        [
            "user",
            "prose",
            "run[Started 3 workers · 2 of 3 finished | billing-service · Migration merged. 14 tests pass. One flaky test skipped: tes… | CI integration · delivered | Release notes · queued, staging is offline | search-service · sending… | Waiting for search-service…]",
            "prose",
        ]
    );
}

#[test]
fn a_spawned_thread_shows_its_task_in_full_and_cards_are_never_collapsed() {
    let (c, _) = boot();
    assert_eq!(
        shape(&c, &threads::billing(), &Expansion::default()),
        [
            "task",
            "run[+Thought for 9s]",
            "run[Edited services/billing/src/client.rs +4 −9 | Edited services/billing/Cargo.toml +1 −1 | Deleted services/billing/src/session.rs +0 −6 | Created services/billing/tests/auth.rs +9 −0]",
            // A lone script is its group of one.
            "folded[Ran 1 bash script]",
            "prose",
            "run[Migrate auth module · orchestrator · delivered]",
            "changes[Changed 4 files +14 −16]",
        ]
    );
    assert_eq!(shape(&c, &threads::index(), &Expansion::default())[2], "card");
}

#[test]
fn clicking_expands_in_place_and_a_failure_is_never_muted() {
    let (mut c, hub) = boot();
    hub.play(Scene::StagingReconnects);
    settle(&mut c, &hub);
    let orch = threads::orchestrator();
    let mut e = Expansion::default();
    let s = shape(&c, &orch, &e);
    let last_run = s.iter().rev().find(|b| b.starts_with("run[")).unwrap();
    assert!(last_run.contains("!Old changelog bot · failed · that thread was deleted on staging"), "{last_run}");
    e.toggle_line(&orch, &"o9".into());
    assert!(shape(&c, &orch, &e).iter().any(|b| b.contains("!+Old changelog bot")));
    e.toggle_line(&orch, &"o9".into());
    assert!(!shape(&c, &orch, &e).iter().any(|b| b.contains("+Old changelog bot")));
    // The delivered receipt is updated in place.
    assert!(s.iter().any(|b| b.contains("Release notes · delivered, after 3h 12m queued")));
}

#[test]
fn a_failed_command_splits_two_independently_folded_runs() {
    let (mut c, hub) = boot();
    let key = threads::billing();
    // Make a long run: duplicate the tool line many times. They are not shell commands, which
    // would fold as one script group (P752); the failed one is the only command.
    let mut t = c.state.transcripts.get(&key).unwrap().clone();
    let tool = t.items()[3].clone();
    let mut items: Vec<_> = t.items()[..3].to_vec();
    for i in 0..9 {
        let mut x = tool.clone();
        x.id = format!("extra-{i}").into();
        if let hird_protocol::ItemBody::ToolCall(tc) = &mut x.body {
            if i == 4 {
                tc.exit_code = Some(1);
                tc.title = "Ran `cargo clippy`".into();
                x.status = hird_protocol::ItemStatus::Failed;
            } else {
                tc.tool = hird_protocol::ToolKind::Other;
            }
        }
        items.push(x);
    }
    items.extend(t.items()[3..].iter().cloned());
    t.replace_all(items, 99);
    c.state.transcripts.insert(key.clone(), t);
    settle(&mut c, &hub);
    let e = Expansion::default();
    let s = shape(&c, &key, &e);
    const { assert!(4 < FOLD_AFTER) };
    assert_eq!(s[1], "run[+Thought for 9s]", "a thought is a run of its own: {s:#?}");
    assert_eq!(s[2], "folded[8 steps · 8 tools]", "{s:#?}");
    assert_eq!(s[3], "run[!Ran cargo clippy · failed (exit 1)]");
    // The turn's last command is a script group of one after the other four steps.
    assert_eq!(s[4], "folded[4 steps · 4 tools]");
    assert_eq!(s[5], "folded[Ran 1 bash script]");
    let map = AttentionMap::compute(&c.state);
    let transcript = c.state.transcripts.get(&key).unwrap();
    let blocks = blocks(&c.state, &map, &key, &e);
    let completed = hird_core::turns::collapse(transcript, &key, &blocks, &Default::default(), &e, None);
    assert!(completed.iter().any(|block| matches!(block, Block::Run { lines } if lines.len() == 1 && lines[0].failed)));
    let mut e = e;
    let Block::Folded { first, text, failed, last_index, .. } = &blocks[2] else {
        panic!("expected the run before the failed command");
    };
    e.toggle_run(&key, first);
    let opened = hird_core::activity::open_runs(&c.state, &map, &key, &e);
    assert_eq!(opened.get(first), Some(&(text.clone(), *failed, *last_index, None)));
    assert_eq!(opened.len(), 1);
    e.toggle_run(&key, first);
    assert!(hird_core::activity::open_runs(&c.state, &map, &key, &e).is_empty());
    e.toggle_line(&key, &"extra-4".into());
    assert_eq!(shape(&c, &key, &e)[3], "run[!+Ran cargo clippy · failed (exit 1)]");
    let first = match &blocks[2] {
        Block::Folded { first, .. } => first.clone(),
        _ => unreachable!(),
    };
    e.toggle_run(&key, &first);
    let opened = shape(&c, &key, &e);
    assert!(opened[1].starts_with("run[+Thought"));
    assert_eq!(opened[4], s[4]);
}

#[test]
fn the_item_navigated_to_is_expanded_and_highlighted() {
    let (mut c, hub) = boot();
    hub.play(Scene::StagingReconnects);
    settle(&mut c, &hub);
    let notes = threads::notes();
    c.state.focus_item = Some((notes.clone(), "n1".into()));
    let map = AttentionMap::compute(&c.state);
    let b = blocks(&c.state, &map, &notes, &Expansion::default());
    let line = b
        .iter()
        .find_map(|b| match b {
            Block::Run { lines } => lines.iter().find(|l| l.id.as_str() == "n1").cloned(),
            _ => None,
        })
        .unwrap();
    assert!(line.highlighted && line.expanded);
    assert_eq!(line.mark, LineMark::Received);
    assert!(matches!(b[0], Block::User { .. }), "a thread a person started opens with the user");
}

#[test]
fn a_file_change_is_one_line_per_file_and_show_all_expands_the_turn() {
    let (c, _) = boot();
    let key = threads::billing();
    let mut e = Expansion::default();
    // One file opened by itself.
    e.toggle_file(&key, &"b3".into(), 1);
    let s = shape(&c, &key, &e);
    // The thought is a run of its own: it splits the activity.
    assert!(s[2].contains("+Edited services/billing/Cargo.toml +1 −1"), "{}", s[2]);
    assert!(!s[2].contains("+Edited services/billing/src/client.rs"), "{}", s[2]);
    // "show all" opens every diff of the turn.
    e.toggle_turn(&key, &"b-t1".into(), &["b3".into()]);
    let s = shape(&c, &key, &e);
    assert_eq!(s[2].matches("| +").count() + usize::from(s[2].starts_with("run[+")), 4, "{}", s[2]);
    assert_eq!(s.last().unwrap(), "changes[Changed 4 files +14 −16 open]");
    // While it shows all, one file's Hide closes that file only, and toggling it again reopens it.
    e.toggle_file(&key, &"b3".into(), 1);
    let s = shape(&c, &key, &e);
    assert!(!s[2].contains("+Edited services/billing/Cargo.toml"), "{}", s[2]);
    assert_eq!(s[2].matches("| +").count() + usize::from(s[2].starts_with("run[+")), 3, "{}", s[2]);
    e.toggle_file(&key, &"b3".into(), 1);
    let s = shape(&c, &key, &e);
    assert_eq!(s[2].matches("| +").count() + usize::from(s[2].starts_with("run[+")), 4, "{}", s[2]);
    e.toggle_file(&key, &"b3".into(), 1);
    // Closing it returns the turn to its collapsed form, including the file opened alone.
    e.toggle_turn(&key, &"b-t1".into(), &["b3".into()]);
    let s = shape(&c, &key, &e);
    assert_eq!(s[2].matches("| +").count(), 0, "{}", s[2]);
    // A turn that changed one file has no summary line; a non-diff output stays one plain line.
    let search = shape(&c, &threads::search(), &Expansion::default());
    assert!(search.iter().any(|b| b.starts_with("changes[Changed 2 files")), "{search:#?}");
}

#[test]
fn a_codex_turn_shows_no_line_for_hidden_reasoning() {
    // Codex sends a reasoning item with an empty summary between almost every command
    // (D148): none is a line, except the one that took 6 s and the one with text.
    // Every visible thought splits the groups of shell scripts (P752): the 6 s pause ends
    // the first group, and the script after it is a group of its own.
    let (c, _) = boot();
    let key = threads::parser();
    let mut e = Expansion::default();
    assert_eq!(
        shape(&c, &key, &e),
        ["user", "folded[Ran 4 bash scripts]", "run[Thought for 6s]", "folded[Ran 1 bash script]", "run[+Thought for 3s]", "prose"]
    );
    e.toggle_run(&key, &"parser-3".into());
    assert_eq!(
        shape(&c, &key, &e),
        [
            "user",
            "run[Ran ls samples/ | Ran cargo build -p parser | Ran ./target/debug/parser samples/a.frm | Ran ./target/debug/parser samples/b.frm]",
            "run[Thought for 6s]",
            "folded[Ran 1 bash script]",
            "run[+Thought for 3s]",
            "prose",
        ]
    );

    let map = AttentionMap::compute(&c.state);
    hird_core::activity::collapse_all(&c.state, &key, &mut e);
    e.toggle_run(&key, &"parser-3".into());
    assert_eq!(shape(&c, &key, &e)[4], "run[+Thought for 3s]");
    hird_core::activity::expand_all(&c.state, &map, &key, &mut e);
    let expanded = shape(&c, &key, &e);
    assert_eq!(expanded[4], "run[+Thought for 3s]");
    assert_eq!(expanded[2], "run[Thought for 6s]");
}

/// Consecutive scripts of one language fold into "Ran N python scripts", failures counted
/// apart; a visible thought between them splits the group; another language starts its own
/// group, and a lone script stays a line (P752).
#[test]
fn consecutive_scripts_of_one_language_fold_into_one_line() {
    use hird_protocol::{Item, ItemBody, ItemId, ItemStatus, ReasoningItem, ToolCallItem, ToolKind};
    let (mut c, hub) = boot();
    let key = threads::billing();
    let mut t = c.state.transcripts.get(&key).unwrap().clone();
    let turn = t.items()[3].turn_id.clone();
    let mk = |id: &str, status: ItemStatus, body: ItemBody| Item {
        id: ItemId::new(id), turn_id: turn.clone(), status, started_at: None, completed_at: None, body,
    };
    let cmd = |id: &str, command: &str, exit: Option<i32>, status: ItemStatus| mk(id, status, ItemBody::ToolCall(ToolCallItem {
        tool: ToolKind::Command, title: command.into(), input: Some(serde_json::json!({ "command": command })),
        output: String::new(), output_truncated: false, output_bytes: None, exit_code: exit, cwd: None, agent_call: None,
        workflow: None, skill: None, images: vec![], source: None, duration_ms: None,
        active_title: None, name: None, holds_label: None, quiet: false, output_format: None, output_redundant: false, wake_schedule_id: None,
    }));
    let thought = mk("th", ItemStatus::Completed, ItemBody::Reasoning(ReasoningItem { reasoning: "Hmm.".into(), summary: false }));
    let mut items: Vec<_> = t.items()[..3].to_vec();
    items.extend([
        cmd("p1", "cd /tmp && python3 -c 'print(1)'", Some(0), ItemStatus::Completed),
        thought,
        cmd("p2", "python3 x.py", Some(1), ItemStatus::Failed),
        cmd("p3", "/bin/bash -lc 'uv run python y.py'", Some(0), ItemStatus::Completed),
        cmd("b1", "ls | head", Some(0), ItemStatus::Completed),
        cmd("n1", "node a.mjs", Some(0), ItemStatus::Completed),
        cmd("n2", "npx tsx b.ts", None, ItemStatus::InProgress),
    ]);
    items.extend(t.items()[3..].iter().cloned());
    t.replace_all(items, 99);
    c.state.transcripts.insert(key.clone(), t);
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let e = Expansion::default();
    let all = blocks(&c.state, &map, &key, &e);
    let groups: Vec<_> = all.iter().filter_map(|b| match b {
        Block::Folded { script: Some(s), count, .. } => Some((s.plain(), *count, s.running)),
        _ => None,
    }).collect();
    // A lone script is a group of one; the thought splits the python scripts.
    assert_eq!(groups, [
        ("Ran 1 python script".to_owned(), 1, false),
        ("Ran 2 python scripts · 1 failed".to_owned(), 2, false),
        ("Ran 1 bash script".to_owned(), 1, false),
        ("Running 2 node scripts".to_owned(), 2, true),
        ("Ran 1 bash script".to_owned(), 1, false),
    ], "{:#?}", shape(&c, &key, &e));
    // Opened, the group shows its lines (the failed one too) under its header.
    let Some(Block::Folded { first, .. }) = all.iter().find(|b| matches!(b, Block::Folded { script: Some(s), .. } if s.scripts == 2 && s.failed == 1)) else { unreachable!() };
    let mut e = e;
    e.toggle_run(&key, first);
    let opened = hird_core::activity::open_runs(&c.state, &map, &key, &e);
    assert_eq!(opened.get(first).and_then(|o| o.3.as_ref()).map(|s| s.plain()).as_deref(), Some("Ran 2 python scripts · 1 failed"));
    let s = shape(&c, &key, &e);
    assert!(s.iter().any(|l| l.starts_with("run[!python3 x.py")), "{s:#?}");
    // The thought stands between the scripts as a run of its own.
    assert!(s.iter().any(|l| l == "run[+Thought]"), "{s:#?}");
}
