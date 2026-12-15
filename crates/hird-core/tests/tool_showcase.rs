//! The "Tool layouts showcase" demo thread: every tool-call layout, as the transcript model
//! (blocks, expandability) reads it.
mod common;

use common::boot_with;
use hird_core::activity::{Block, Expansion, LineMark, blocks, holds_with_cwd};
use hird_core::attention::AttentionMap;
use hird_core::demo::{Scenario, threads};
use hird_protocol::ItemBody;

/// Every block of the showcase as one string: lines with what they hold.
fn showcase() -> Vec<String> {
    showcase_with(false)
}

/// As [`showcase`], with every script group opened (a lone command is a group of one), so
/// its lines show.
fn showcase_with(open_scripts: bool) -> Vec<String> {
    let (c, _) = boot_with(Scenario::ToolShowcase);
    let key = threads::tool_showcase();
    let map = AttentionMap::compute(&c.state);
    let t = c.state.transcripts.get(&key).expect("showcase transcript");
    let cwd = c.state.summary(&key).map(|s| s.cwd.as_str());
    let mut e = Expansion::default();
    if open_scripts {
        for b in blocks(&c.state, &map, &key, &e) {
            if let Block::Folded { first, script: Some(_), .. } = b {
                e.toggle_run(&key, &first);
            }
        }
    }
    blocks(&c.state, &map, &key, &e).into_iter().map(|b| match b {
        Block::Run { lines } => format!("run[{}]", lines.iter().map(|l| {
            let holds = holds_with_cwd(Some(t), cwd, &t.items()[l.index], l);
            format!("{}{}{}{}", if l.failed { "!" } else { "" }, if l.in_progress { "~" } else { "" }, l.text, holds.map(|h| format!(" ‹{h}›")).unwrap_or_default())
        }).collect::<Vec<_>>().join(" | ")),
        Block::Folded { text, .. } => format!("folded[{text}]"),
        Block::Prose { .. } => "prose".to_owned(),
        Block::User { .. } => "user".to_owned(),
        Block::TurnChanges { totals, .. } => format!("changes[{}]", totals.text()),
        _ => "other".to_owned(),
    }).collect()
}

/// The showcase's lines in order, between its captions.
fn lines() -> Vec<String> {
    showcase().into_iter().filter(|b| b != "prose" && b != "user").collect()
}

#[test]
fn the_fleet_scenario_has_no_showcase() {
    let (c, _) = boot_with(Scenario::Fleet);
    assert!(c.state.summary(&threads::tool_showcase()).is_none());
    let (c, _) = boot_with(Scenario::ToolShowcase);
    assert_eq!(c.state.summary(&threads::tool_showcase()).map(|s| s.title.as_str()), Some("Tool layouts showcase"));
    assert!(c.state.summary(&threads::orchestrator()).is_some(), "the standard fleet is still there");
}

#[test]
fn commands_are_expandable_only_with_something_to_show() {
    // Each lone command folds into its script group of one; opened, it shows its line.
    assert!(lines().contains(&"folded[Ran 1 bash script]".to_owned()));
    let l: Vec<String> = showcase_with(true).into_iter().filter(|b| b != "prose" && b != "user").collect();
    // Empty output in the thread's own folder: nothing to open. One line: a hover only.
    assert!(l.contains(&"run[Ran cargo fmt --check]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[Ran git rev-parse --short HEAD ‹Details›]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[Inspect memory pressure ‹8 lines›]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[!Ran cargo test -p hird-core · failed (exit 2) ‹6 lines›]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[Ran rm -rf target · declined]".to_owned()), "{l:#?}");
    // Still running: the spinner and the running tense.
    assert!(l.contains(&"run[~Running cargo check -p hird-core]".to_owned()), "{l:#?}");
}

#[test]
fn a_thought_splits_the_script_groups_and_the_fold() {
    let l = lines();
    let at = l.iter().position(|b| b == "folded[Ran 4 bash scripts]").expect("the first group");
    assert!(l[at + 1].starts_with("run[The status is clean"), "{l:#?}");
    assert_eq!(l[at + 2], "folded[Ran 4 bash scripts]");
    assert_eq!(l[at + 3], "folded[4 steps · 4 tools]");
    assert!(l[at + 4].starts_with("run[The manifests agree"), "{l:#?}");
    assert_eq!(l[at + 5], "folded[7 steps · 7 tools]");
}

#[test]
fn reads_searches_waits_and_acknowledgements_hold_what_they_say() {
    let l = lines();
    for want in [
        "run[Read crates/hird-app/src/thread.rs:2640–2720 ‹80 lines›]",
        "run[Edited src/thread.rs ‹diff› | Created src/presentation.rs ‹diff›]",
        "run[Searched \"line_row\" in crates/ ‹14 matches› | Searched \"missing_sym\" · no matches | Found files matching **/*.rs ‹8 files›]",
        "run[Waited 30s | Watched cargo test · expired ‹5 lines› | Stopped cargo watch]",
        "run[Checked CI on #25 · 12 passed ‹Details› | Checked comments on #25 · 4 threads ‹Details› | Created PR #25 · Fix layouts ‹Details›]",
        "run[Settled thread | Skill loaded · babysit-pr | Called you · \"Quick check\" · answered ‹Details›]",
        "run[GitHub · Fetch issue comments #42 ‹4 lines›]",
    ] {
        assert!(l.contains(&want.to_owned()), "{want}\n{l:#?}");
    }
    assert!(l.contains(&"changes[Changed 2 files]".to_owned()));
}

#[test]
fn agent_calls_open_only_when_they_hold_more_than_the_line() {
    let calls = lines().into_iter().find(|b| b.starts_with("run[Started users-service")).expect("the agent calls");
    let parts: Vec<_> = calls.trim_start_matches("run[").trim_end_matches(']').split(" | ").collect();
    assert!(parts[0].ends_with("‹Details›"), "a spawn with its task and model opens: {calls}");
    assert!(parts[1].ends_with("‹Details›"), "a long message opens: {calls}");
    assert!(parts[2].starts_with("Will tell") && !parts[2].contains('‹'), "a notification is complete: {calls}");
    assert!(parts[3].starts_with("Approved plan for") && !parts[3].contains('‹'), "an approval is complete: {calls}");
}

#[test]
fn browser_images_split_a_run_only_when_meant() {
    let l = lines();
    assert!(l.contains(&"run[Opened 127.0.0.1:44749/ in browser ‹Details› | Clicked in browser | Clicked in browser ‹Details›]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[Captured screenshot in browser ‹Details›]".to_owned()), "{l:#?}");
    assert!(l.contains(&"run[Viewed login.png ‹Details›]".to_owned()), "{l:#?}");
}

#[test]
fn a_quiet_call_shows_only_when_it_failed() {
    let all = showcase().join("\n");
    assert!(!all.contains("select:Read,Edit"), "{all}");
    assert!(all.contains("run[!ToolSearch select:Nope · failed"), "{all}");
}

#[test]
fn the_showcase_thread_is_running_and_its_thoughts_are_lines() {
    let (c, _) = boot_with(Scenario::ToolShowcase);
    let key = threads::tool_showcase();
    let map = AttentionMap::compute(&c.state);
    let thoughts = blocks(&c.state, &map, &key, &Expansion::default()).into_iter()
        .filter(|b| matches!(b, Block::Run { lines } if lines.iter().all(|l| l.mark == LineMark::Thought))).count();
    assert_eq!(thoughts, 3, "one earlier, and two in the showcase turn");
    let t = c.state.transcripts.get(&key).unwrap();
    assert!(t.items().iter().any(|i| matches!(&i.body, ItemBody::ToolCall(tc) if tc.active_title.is_some())));
}
