//! Attention: precedence, propagation to ancestors across targets, and recomputation.
mod common;

use common::{boot, settle};
use hird_core::agents::{SpawnedBy, agents_panel};
use hird_core::attention::{Attention, AttentionMap, BudgetMark, Mark, budget_mark, display};
use hird_core::demo::{Scene, threads};
use hird_core::header::{ComposerView, Tone, composer, header};
use hird_core::hints::RequestKindWord;
use hird_core::sidebar::needs_you;
use hird_protocol::{ApprovalAnswer, RequestId, RequestResponse, ThreadState};

#[test]
fn a_pending_request_is_the_threads_own_needs_you_and_parents_carry_nothing() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let index = display(&c.state, &map, &threads::index());
    assert_eq!(index.mark, Mark::NeedsYou, "not running while it waits for the user");
    assert_eq!(index.attention, Some(Attention::Request(RequestKindWord::Approval)));
    // Parent on the same target, grandparent on another target: their own state only.
    assert_eq!(display(&c.state, &map, &threads::search()).mark, Mark::Running);
    assert_eq!(display(&c.state, &map, &threads::orchestrator()).mark, Mark::Running);
    let h = header(&c.state, &map, &threads::orchestrator()).unwrap();
    assert_eq!(h.tag, Some(("Running".to_owned(), Tone::Running)));
    let h = header(&c.state, &map, &threads::index()).unwrap();
    assert_eq!(h.tag, Some(("Needs you · approval".to_owned(), Tone::NeedsYou)));
    assert_eq!(display(&c.state, &map, &threads::billing()).mark, Mark::Done);
    assert_eq!(display(&c.state, &map, &threads::ci()).mark, Mark::Waiting);
}

#[test]
fn waiting_for_result_workers_is_shared_across_surfaces_and_targets() {
    let (mut c, _) = boot();
    let parent = threads::orchestrator();
    let local = threads::users();
    let remote = threads::billing();
    assert_eq!(parent.target, local.target);
    assert_ne!(parent.target, remote.target);
    let s = &mut c.state;

    s.threads.get_mut(&parent).unwrap().summary.state = ThreadState::Idle;
    let local_summary = &mut s.threads.get_mut(&local).unwrap().summary;
    local_summary.state = ThreadState::Running;
    local_summary.reports_to_parent = Some(true);
    let map = AttentionMap::compute(s);
    assert_eq!(display(s, &map, &parent).mark, Mark::Waiting);
    assert_eq!(header(s, &map, &parent).unwrap().tag, Some(("Waiting".into(), Tone::Running)));
    let sidebar = hird_core::sidebar::sections(s, &map, Default::default(), Default::default(), "", Default::default(), common::NOW, hird_core::time::Zone::UTC);
    assert_eq!(sidebar.iter().flat_map(|s| &s.rows).find(|r| r.key == parent).unwrap().display.mark, Mark::Waiting);
    let panel = agents_panel(s, &map, &local).unwrap();
    assert!(matches!(panel.spawned_by, SpawnedBy::Agent(row) if row.display.mark == Mark::Waiting));

    s.threads.get_mut(&local).unwrap().summary.reports_to_parent = Some(false);
    assert_eq!(display(s, &AttentionMap::compute(s), &parent).mark, Mark::Idle, "detached");
    let remote_summary = &mut s.threads.get_mut(&remote).unwrap().summary;
    remote_summary.reports_to_parent = Some(true);
    for status in [ThreadState::Running, ThreadState::Waiting, ThreadState::NeedsAttention] {
        s.threads.get_mut(&remote).unwrap().summary.state = status;
        assert_eq!(display(s, &AttentionMap::compute(s), &parent).mark, Mark::Waiting, "remote worker");
    }

    s.threads.get_mut(&parent).unwrap().summary.state = ThreadState::Running;
    assert_eq!(display(s, &AttentionMap::compute(s), &parent).mark, Mark::Running, "the parent's own turn");
    s.threads.get_mut(&parent).unwrap().summary.state = ThreadState::Idle;
    s.threads.get_mut(&local).unwrap().summary.reports_to_parent = Some(true);
    s.threads.get_mut(&remote).unwrap().summary.state = ThreadState::Done;
    assert_eq!(display(s, &AttentionMap::compute(s), &parent).mark, Mark::Waiting, "one worker remains");
    s.threads.get_mut(&local).unwrap().summary.state = ThreadState::Done;
    assert_eq!(display(s, &AttentionMap::compute(s), &parent).mark, Mark::Idle, "the last worker ended");
}

#[test]
fn answering_recomputes_from_the_requests_still_open() {
    let (mut c, hub) = boot();
    let index = threads::index();
    c.open(&index);
    settle(&mut c, &hub);
    let resp = RequestResponse::Approval(ApprovalAnswer { decision: "allow".into(), reason: None });
    c.respond(&index, &RequestId::new("r-index"), &resp, "Allow once".into());
    // Submitted: still open until the agent acknowledges.
    c.pump();
    let map = AttentionMap::compute(&c.state);
    assert!(map.of(&index).is_some(), "submitted still holds the agent");
    assert!(matches!(composer(&c.state, &map, &index), ComposerView::Shown { dimmed_hint: Some(_), .. }));
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    assert_eq!(map.of(&index), None);
    let list: Vec<_> = needs_you(&c.state, &map, common::NOW).into_iter().map(|e| e.title).collect();
    assert_eq!(list, ["Fix frame decoder"]);
    assert!(matches!(composer(&c.state, &map, &index), ComposerView::Shown { dimmed_hint: None, .. }));
}

#[test]
fn a_thread_held_elsewhere_is_never_needs_you_here() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let hs = threads::handshake();
    let d = display(&c.state, &map, &hs);
    assert!(d.read_only);
    assert_eq!(d.attention, None);
    assert_eq!(d.mark, Mark::Idle);
    assert!(matches!(composer(&c.state, &map, &hs), ComposerView::Absent { .. }));
    assert_eq!(header(&c.state, &map, &hs).unwrap().tag.unwrap().0, "Read-only");
}

#[test]
fn budget_reached_pauses_the_root_and_a_request_still_outranks_it() {
    let (mut c, hub) = boot();
    hub.play(Scene::BudgetReached);
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let orch = threads::orchestrator();
    assert_eq!(map.of(&orch), Some(Attention::BudgetReached));
    assert_eq!(display(&c.state, &map, &orch).mark, Mark::Paused);
    let list: Vec<_> = needs_you(&c.state, &map, common::NOW).into_iter().map(|e| (e.title, e.attention)).collect();
    assert!(list.contains(&("Migrate auth module · orchestrator".to_owned(), Attention::BudgetReached)));
    assert_eq!(list.len(), 3);
    assert_eq!(header(&c.state, &map, &orch).unwrap().tag.unwrap().0, "Paused · budget reached");
    // A request on the root outranks the budget.
    let fix = threads::fix();
    let mut s = c.state.clone();
    s.budgets.insert(fix.address(), s.budgets.values().next().unwrap().clone());
    let map = AttentionMap::compute(&s);
    assert_eq!(map.of(&fix), Some(Attention::Request(RequestKindWord::Approval)));
}

/// D164: a budget only stops mesh actions; it never hides what the thread itself does.
#[test]
fn a_used_up_budget_never_hides_a_running_turn_and_its_freeing_clears_it() {
    let (mut c, hub) = boot();
    hub.play(Scene::BudgetReached);
    settle(&mut c, &hub);
    let orch = threads::orchestrator();
    assert_eq!(budget_mark(&c.state, &orch), Some(BudgetMark::Paused), "idle, with agent turns held back");
    assert!(header(&c.state, &AttentionMap::compute(&c.state), &orch).unwrap().budget.is_none(), "the tag says it already");

    // The thread's own turn runs: its spinner and "Running", with the quiet note and Continue.
    let mut s = c.state.clone();
    s.threads.get_mut(&orch).unwrap().summary.state = ThreadState::Running;
    let map = AttentionMap::compute(&s);
    assert_eq!(map.of(&orch), None);
    assert_eq!(display(&s, &map, &orch).mark, Mark::Running);
    assert_eq!(budget_mark(&s, &orch), Some(BudgetMark::Reached));
    let h = header(&s, &map, &orch).unwrap();
    assert_eq!(h.tag, Some(("Running".to_owned(), Tone::Running)));
    assert_eq!(h.budget, Some(orch.address()), "Agent budget reached · Continue");
    assert!(!needs_you(&s, &map, common::NOW).iter().any(|e| e.attention == Attention::BudgetReached));

    // Idle, but nothing an agent started is held back: the quiet note, not ❚❚.
    let mut s = c.state.clone();
    s.budgets.get_mut(&orch.address()).unwrap().held = Some(0);
    let map = AttentionMap::compute(&s);
    assert_eq!(map.of(&orch), None);
    assert_eq!(budget_mark(&s, &orch), Some(BudgetMark::Reached));
    // An older target does not say what it holds: the budget alone pauses an idle root.
    s.budgets.get_mut(&orch.address()).unwrap().held = None;
    assert_eq!(AttentionMap::compute(&s).of(&orch), Some(Attention::BudgetReached));

    // Freed (`mesh/budget/changed`, relayed by the hub): cleared everywhere.
    hub.free_budget(&orch.address());
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    assert_eq!(map.of(&orch), None);
    assert_eq!(budget_mark(&c.state, &orch), None);
    assert!(header(&c.state, &map, &orch).unwrap().budget.is_none());
}

#[test]
fn an_arriving_request_is_announced_not_focused() {
    let (mut c, hub) = boot();
    c.open(&threads::orchestrator());
    settle(&mut c, &hub);
    assert!(c.state.arrivals.is_empty(), "replayed requests are not news");
    hub.play(Scene::RequestStates);
    settle(&mut c, &hub);
    assert_eq!(c.state.arrivals.len(), 1);
    assert_eq!(c.state.arrivals[0].key, threads::fix());
    assert_eq!(c.state.selected_thread(), Some(&threads::orchestrator()), "selection did not move");
    c.open(&threads::fix());
    assert!(c.state.arrivals.is_empty());
}

#[test]
fn a_permission_prompt_needs_you() {
    let (mut c, hub) = boot();
    hub.play(Scene::Permission);
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let orch = threads::orchestrator();
    assert_eq!(map.of(&orch), Some(Attention::Request(RequestKindWord::Permission)));
    assert_eq!(header(&c.state, &map, &orch).unwrap().tag.unwrap().0, "Needs you · permission");
    assert!(matches!(composer(&c.state, &map, &orch), ComposerView::Shown { dimmed_hint: Some(ref h), .. } if h == "Answer above to continue · a message sent now waits in the queue"),
        "its turn runs, so a message can still be queued behind the answer (D166)");
    assert_eq!(needs_you(&c.state, &map, common::NOW).len(), 3);
}

#[test]
fn a_thread_whose_turn_ended_shows_its_background_processes() {
    use hird_core::attention::{background_commands, background_tip};
    use hird_protocol::{RunningCommand, Timestamp};
    let (mut c, _) = boot();
    let key = threads::users();
    let command = |id: &str, command: &str| RunningCommand {
        id: id.into(), command: command.into(), observed_at: Timestamp::new("2026-11-23T12:00:00Z"), can_stop: true, controller: None,
    };
    let current = |s: &mut hird_core::state::AppState, key: &hird_core::ThreadKey, on: bool| {
        s.targets.iter_mut().find(|t| t.entry.id == key.target).unwrap().commands_current = on;
    };
    let s = &mut c.state;
    current(s, &key, true);
    let summary = &mut s.threads.get_mut(&key).unwrap().summary;
    summary.state = ThreadState::Idle;
    summary.turn_active = Some(false);
    summary.running_commands = Some(vec![command("a", "npm run dev\n# watch")]);
    let map = AttentionMap::compute(s);
    let d = display(s, &map, &key);
    assert_eq!(d.mark, Mark::Background);
    assert_eq!(d.mark.word(), "background");
    assert_eq!(background_tip(s, &key).as_deref(), Some("Waiting on 1 background process: npm run dev"));
    let h = header(s, &map, &key).unwrap();
    assert_eq!(h.tag, Some(("Waiting on 1 background process".to_owned(), Tone::Neutral)));
    assert_eq!(h.mark_tip.as_deref(), Some("Waiting on 1 background process: npm run dev"));
    let panel = agents_panel(s, &map, &threads::orchestrator()).unwrap();
    let row = panel.workers.iter().find(|r| r.key.as_ref() == Some(&key)).unwrap();
    assert_eq!(row.display.mark, Mark::Background);
    assert_eq!(hird_core::agents::Liveness::of(row), hird_core::agents::Liveness::Waiting, "alive: it will be woken");

    // A finished worker is not done while its processes run; two of them are counted.
    let summary = &mut s.threads.get_mut(&key).unwrap().summary;
    summary.state = ThreadState::Done;
    summary.running_commands = Some(vec![command("a", "npm run dev"), command("b", "cargo watch")]);
    let map = AttentionMap::compute(s);
    assert_eq!(display(s, &map, &key).mark, Mark::Background);
    assert_eq!(background_tip(s, &key).as_deref(), Some("Waiting on 2 background processes"));

    // Its next turn: running again, whatever still runs in the background.
    let summary = &mut s.threads.get_mut(&key).unwrap().summary;
    summary.state = ThreadState::Running;
    summary.turn_active = Some(true);
    let map = AttentionMap::compute(s);
    assert_eq!(display(s, &map, &key).mark, Mark::Running);
    assert!(background_commands(s, &key).is_empty());
    assert_eq!(header(s, &map, &key).unwrap().mark_tip, None);

    // A failure still says so; a list not refreshed since connecting is not trusted.
    let summary = &mut s.threads.get_mut(&key).unwrap().summary;
    summary.state = ThreadState::Failed;
    summary.turn_active = Some(false);
    assert_eq!(display(s, &AttentionMap::compute(s), &key).mark, Mark::Failed);
    s.threads.get_mut(&key).unwrap().summary.state = ThreadState::Done;
    current(s, &key, false);
    assert_eq!(display(s, &AttentionMap::compute(s), &key).mark, Mark::Done);

    // The processes ended: the mark clears.
    current(s, &key, true);
    s.threads.get_mut(&key).unwrap().summary.running_commands = None;
    assert_eq!(display(s, &AttentionMap::compute(s), &key).mark, Mark::Done);
    assert_eq!(background_tip(s, &key), None);
}
