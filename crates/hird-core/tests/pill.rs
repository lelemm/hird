//! D168: the agents pill with many agents — alive agents first, one "more" item, and the
//! docked panel's fold.

use hird_core::agents::{
    AgentRow, AgentsPanel, DOCK_FOLD_MIN, DockEntry, Liveness, PILL_MAX, Rail, RailTotals, Relation, Role, SpawnedBy, card_groups, clusters, docked_entries, more_label, pill, pill_cap, sibling_rows,
};
use hird_core::attention::{Mark, ThreadDisplay};

fn row(title: &str, role: Role, mark: Mark, updated: i64, depth: u8) -> AgentRow {
    AgentRow {
        role,
        kind: Some("claude".into()),
        last_action: String::new(),
        flow: None,
        finished: mark == Mark::Done,
        key: None,
        is_self: false,
        title: title.into(),
        provider: None,
        model: None,
        target: "local".into(),
        display: ThreadDisplay { mark, attention: None, read_only: false, unseen: false, fast: false, ultrafast: false },
        activity: String::new(),
        depth,
        git: None,
        origin: None,
        subagent: false,
        updated,
    }
}

fn panel(parent: Option<AgentRow>, workers: Vec<AgentRow>, contacts: Vec<AgentRow>) -> AgentsPanel {
    let direct_workers = workers.iter().filter(|w| w.depth == 0).count();
    AgentsPanel {
        budget: None,
        root: None,
        siblings: Vec::new(),
        spawned_by: parent.map_or(SpawnedBy::You, |p| SpawnedBy::Agent(Box::new(p))),
        rail: Rail { count: direct_workers + contacts.len() },
        workers,
        direct_workers,
        contacts,
    }
}

fn titles(rows: &[&AgentRow]) -> Vec<String> {
    rows.iter().map(|r| r.title.clone()).collect()
}

/// An orchestrator with 30 workers: 1 needs you, 3 running, 2 waiting, 24 finished or idle.
fn thirty() -> AgentsPanel {
    let mut w = Vec::new();
    for i in 0..24 {
        let mark = if i % 3 == 0 { Mark::Idle } else { Mark::Done };
        w.push(row(&format!("done-{i:02}"), Role::Worker, mark, 1000 + i, 0));
    }
    w.insert(5, row("run-a", Role::Worker, Mark::Running, 10, 0));
    w.insert(9, row("wait-a", Role::Worker, Mark::Waiting, 50, 0));
    w.insert(12, row("run-b", Role::Worker, Mark::Running, 30, 0));
    w.insert(14, row("needs", Role::Worker, Mark::NeedsYou, 5, 0));
    w.insert(20, row("wait-b", Role::Worker, Mark::Waiting, 60, 0));
    w.push(row("run-c", Role::Worker, Mark::Running, 20, 0));
    panel(None, w, Vec::new())
}

#[test]
fn the_pill_orders_needs_you_then_running_then_waiting_then_finished() {
    let p = panel(
        None,
        vec![
            row("old-done", Role::Worker, Mark::Done, 1, 0),
            row("idle", Role::Worker, Mark::Idle, 99, 0),
            row("run-old", Role::Worker, Mark::Running, 2, 0),
            row("waiting", Role::Worker, Mark::Waiting, 3, 0),
            row("new-done", Role::Worker, Mark::Done, 9, 0),
            row("failed", Role::Worker, Mark::Failed, 5, 0),
            row("run-new", Role::Worker, Mark::Running, 8, 0),
            row("needs", Role::Worker, Mark::NeedsYou, 0, 0),
            row("off", Role::Worker, Mark::Offline, 50, 0),
            row("paused", Role::Worker, Mark::Paused, 4, 0),
        ],
        Vec::new(),
    );
    let layout = pill(&p, p.workers.len());
    assert_eq!(titles(&layout.clusters[0].rows), ["paused", "needs", "run-new", "run-old", "waiting", "new-done", "failed", "old-done", "idle", "off"]);
    assert!(Liveness::Waiting.alive() && !Liveness::Finished.alive());
}

#[test]
fn unseen_finished_come_before_seen_ones() {
    let seen = row("seen", Role::Worker, Mark::Done, 9, 0);
    let mut unseen = row("unseen", Role::Worker, Mark::Done, 1, 0);
    unseen.display.unseen = true;
    let p = panel(None, vec![seen, unseen], Vec::new());
    assert_eq!(titles(&pill(&p, PILL_MAX).clusters[0].rows), ["unseen", "seen"]);
}

#[test]
fn a_small_fleet_draws_everyone() {
    let p = panel(None, (0..PILL_MAX as i64).map(|i| row(&format!("d{i}"), Role::Worker, Mark::Done, i, 0)).collect(), Vec::new());
    let pl = pill(&p, PILL_MAX);
    assert_eq!((pl.icons(), pl.more.hidden), (PILL_MAX, 0));
}

#[test]
fn thirty_agents_draw_the_alive_ones_and_count_the_rest_in_more() {
    let p = thirty();
    let pl = pill(&p, PILL_MAX);
    // Every alive agent (6 of a cap of 7) and nothing finished; the 24 others in "more".
    let shown: Vec<_> = pl.clusters.iter().flat_map(|c| titles(&c.rows)).collect();
    assert_eq!(shown, ["needs", "run-b", "run-c", "run-a", "wait-b", "wait-a"]);
    assert_eq!((pl.more.hidden, pl.more.alive, pl.more.needs_you), (24, 0, 0));
    assert_eq!(more_label(&pl.more), "more (24)");
    assert!(pl.shows(pl.clusters[0].rows[0]));
}

#[test]
fn when_alive_agents_alone_pass_the_cap_more_says_how_many_of_the_hidden_are_alive() {
    let p = thirty();
    let pl = pill(&p, 4);
    let shown: Vec<_> = pl.clusters.iter().flat_map(|c| titles(&c.rows)).collect();
    // The most urgent first: needs you, then running.
    assert_eq!(shown, ["needs", "run-b", "run-c", "run-a"]);
    assert_eq!((pl.more.hidden, pl.more.alive), (26, 2));
    assert_eq!(more_label(&pl.more), "more (26 · 2 alive)");
}

#[test]
fn the_parent_keeps_its_icon_and_clusters_stay_in_order() {
    let mut p = thirty();
    p.spawned_by = SpawnedBy::Agent(Box::new(row("parent", Role::Parent, Mark::Done, 0, 0)));
    p.contacts = vec![row("contact-done", Role::Contact, Mark::Done, 1, 0), row("contact-run", Role::Contact, Mark::Running, 100, 0)];
    let pl = pill(&p, PILL_MAX);
    let rel: Vec<_> = pl.clusters.iter().map(|c| c.relation).collect();
    assert_eq!(rel, [Relation::SpawnedBy, Relation::Workers, Relation::InContact]);
    assert_eq!(titles(&pl.clusters[0].rows), ["parent"]);
    // Seven icons: the parent, then the six most urgent across relations (the running contact
    // is more recent than every running worker, so it is in; the older waiting worker is not).
    assert_eq!(pl.icons(), PILL_MAX);
    assert_eq!(titles(&pl.clusters[2].rows), ["contact-run"]);
    assert_eq!(titles(&pl.clusters[1].rows), ["needs", "run-b", "run-c", "run-a", "wait-b"]);
    assert_eq!((pl.more.hidden, pl.more.alive), (26, 1));
    // Nothing alive but the parent: only the parent, and "more".
    let q = panel(Some(row("parent", Role::Parent, Mark::Done, 0, 0)), (0..12).map(|i| row(&format!("d{i}"), Role::Worker, Mark::Done, i, 0)).collect(), Vec::new());
    let pl = pill(&q, PILL_MAX);
    assert_eq!((pl.icons(), pl.more.hidden), (1, 12));
}

#[test]
fn the_cap_scales_with_the_room() {
    assert_eq!(pill_cap(1000.0, 32.0, 150.0), PILL_MAX);
    assert_eq!(pill_cap(150.0 + 32.0 * 4.5, 32.0, 150.0), 4);
    assert_eq!(pill_cap(10.0, 32.0, 150.0), 2);
}

#[test]
fn related_agent_rows_use_activity_order_and_fold_only_the_inactive_tail() {
    let p = panel(
        None,
        vec![
            row("older running", Role::Worker, Mark::Running, 6, 1),
            row("oldest finished", Role::Worker, Mark::Done, 1, 0),
            row("recent finished", Role::Worker, Mark::Done, 9, 0),
            row("older finished", Role::Worker, Mark::Done, 2, 0),
            row("recent running", Role::Worker, Mark::Running, 8, 0),
            row("finished", Role::Worker, Mark::Done, 3, 1),
            row("inactive", Role::Worker, Mark::Idle, 4, 0),
        ],
        Vec::new(),
    );
    let cl = clusters(&p);
    assert_eq!(titles(&cl[0].rows), [
        "recent running", "older running", "recent finished", "inactive",
        "finished", "older finished", "oldest finished",
    ]);
    assert_eq!(cl[0].rows[2].activity_age(70).as_deref(), Some("1m"));
    assert_eq!(cl[0].rows[0].activity_age(8).as_deref(), Some("now"));
    let mut rows = Vec::new();
    let mut fold = None;
    for entry in docked_entries(&cl[0].rows) {
        match entry {
            DockEntry::Row(row) => rows.push(row.title.as_str()),
            DockEntry::Fold { rows, word } => fold = Some((titles(&rows), word)),
        }
    }
    assert_eq!(rows, ["recent running", "older running"]);
    assert_eq!(fold, Some((vec!["recent finished".to_owned(), "inactive".into(), "finished".into(), "older finished".into(), "oldest finished".into()], "inactive")));
    assert_eq!(DOCK_FOLD_MIN, 4);
}

#[test]
fn expanded_groups_move_a_completed_agent_to_the_read_tier_without_changing_recency() {
    let mut older_unread = row("older unread", Role::Worker, Mark::Done, 10, 0);
    let mut newer_unread = row("newer unread", Role::Worker, Mark::Done, 80, 0);
    older_unread.display.unseen = true;
    newer_unread.display.unseen = true;
    let mut p = panel(
        None,
        vec![
            newer_unread,
            row("read", Role::Worker, Mark::Done, 50, 0),
            row("running", Role::Worker, Mark::Running, 95, 0),
            older_unread,
            row("idle", Role::Worker, Mark::Idle, 85, 0),
            row("needs attention", Role::Worker, Mark::NeedsYou, 90, 0),
        ],
        Vec::new(),
    );
    p.siblings = p.workers.clone();
    let expected = ["needs attention", "running", "newer unread", "older unread", "idle", "read"];
    assert_eq!(titles(&clusters(&p)[0].rows), expected);
    assert_eq!(card_groups(&p)[0].0, "Siblings");
    assert_eq!(titles(&card_groups(&p)[0].1), expected);

    p.workers[0].display.unseen = false;
    p.siblings[0].display.unseen = false;
    let expected = ["needs attention", "running", "older unread", "idle", "newer unread", "read"];
    assert_eq!(titles(&clusters(&p)[0].rows), expected);
    assert_eq!(titles(&card_groups(&p)[0].1), expected);
    assert_eq!(titles(&pill(&p, PILL_MAX).clusters[0].rows), [
        "needs attention", "running", "older unread", "newer unread", "read", "idle",
    ]);
}

mod common;

#[test]
fn the_demo_orchestrator_with_thirty_agents() {
    use hird_core::agents::agents_panel;
    use hird_core::attention::AttentionMap;
    use hird_core::demo::{Scene, threads};
    let (mut c, hub) = common::boot();
    hub.play(Scene::ManyAgents);
    common::settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let p = agents_panel(&c.state, &map, &threads::orchestrator()).unwrap();
    assert_eq!(p.all().count(), 30);
    let pl = pill(&p, PILL_MAX);
    // Seven of the eight alive agents fill the cap; the 23 others are "more", one of them
    // alive (users-service, waiting on its subagents, D188).
    assert_eq!((pl.icons(), pl.more.hidden, pl.more.alive), (7, 23, 1));
    assert!(pl.clusters.iter().flat_map(|c| c.rows.iter()).all(|r| Liveness::of(r).alive()));
    assert_eq!(pl.clusters[0].rows[0].title, "index-rebuild", "needs you first");
    let clusters = clusters(&p);
    let workers = clusters.iter().find(|c| c.relation == Relation::Workers).unwrap();
    let docked: Vec<_> = docked_entries(&workers.rows).into_iter().flat_map(|entry| match entry {
        DockEntry::Row(row) => vec![row],
        DockEntry::Fold { rows, .. } => rows,
    }).collect();
    assert_eq!(docked, workers.rows);
    // Alive first (needs you, running, waiting), then completed unread, then the rest; newest
    // first within each tier, even when a quiet row is newer than an alive one.
    let tier = |row: &AgentRow| {
        let l = Liveness::of(row);
        if l.alive() { (0, l) } else if row.display.unseen { (1, Liveness::Finished) } else { (2, Liveness::Finished) }
    };
    assert!(docked.windows(2).all(|pair| (tier(pair[0]), std::cmp::Reverse(pair[0].updated)) <= (tier(pair[1]), std::cmp::Reverse(pair[1].updated))));
    assert!(Liveness::of(docked[0]).alive());
}

/// The card and dock order with one agent in each state: alive first in the pill's order, then
/// completed unread, then completed read, idle and stopped by recency; the fold takes that tail.
#[test]
fn the_card_and_dock_put_alive_agents_first_with_one_of_each_state() {
    let mut unread = row("done unread", Role::Worker, Mark::Done, 20, 0);
    unread.display.unseen = true;
    let mut p = panel(
        None,
        vec![
            row("offline", Role::Worker, Mark::Offline, 95, 0),
            row("done read", Role::Worker, Mark::Done, 90, 0),
            unread,
            row("waiting", Role::Worker, Mark::Waiting, 10, 0),
            row("idle", Role::Worker, Mark::Idle, 80, 0),
            row("running", Role::Worker, Mark::Running, 5, 0),
            row("failed", Role::Worker, Mark::Failed, 70, 0),
            row("needs you", Role::Worker, Mark::NeedsYou, 1, 0),
        ],
        Vec::new(),
    );
    // The open thread keeps its place among siblings by the same tiers (P341).
    p.siblings = p.workers.clone();
    p.siblings[5].is_self = true;
    let expected = ["needs you", "running", "waiting", "done unread", "offline", "done read", "idle", "failed"];
    assert_eq!(titles(&clusters(&p)[0].rows), expected);
    let entries = docked_entries(&clusters(&p)[0].rows);
    let shown: Vec<_> = entries.iter().filter_map(|e| match e { DockEntry::Row(r) => Some(r.title.as_str()), _ => None }).collect();
    assert_eq!(shown, ["needs you", "running", "waiting", "done unread"]);
    assert!(matches!(entries.last(), Some(DockEntry::Fold { rows, word: "inactive" }) if titles(rows) == ["offline", "done read", "idle", "failed"]));
    assert_eq!(titles(&card_groups(&p)[0].1), expected);
    assert!(card_groups(&p)[0].1[1].is_self);
    let siblings = sibling_rows(&p);
    let folded = docked_entries(&siblings);
    assert!(matches!(&folded[1], DockEntry::Row(row) if row.is_self));
    assert_eq!(folded.len(), entries.len());
    for (worker, sibling) in entries.iter().zip(&folded) {
        match (worker, sibling) {
            (DockEntry::Row(a), DockEntry::Row(b)) => assert_eq!(a.title, b.title),
            (DockEntry::Fold { rows: a, word: w }, DockEntry::Fold { rows: b, word: v }) => {
                assert_eq!(titles(a), titles(b));
                assert_eq!(w, v);
            }
            _ => panic!("siblings and workers disagree on which rows fold"),
        }
    }
    // Another unread completion leaves only three inactive rows, so the tail
    // now stays fully visible in both sections.
    p.siblings.iter_mut().find(|r| r.title == "done read").unwrap().display.unseen = true;
    p.workers.iter_mut().find(|r| r.title == "done read").unwrap().display.unseen = true;
    for ordered in [sibling_rows(&p), clusters(&p).remove(0).rows] {
        assert_eq!(docked_entries(&ordered), ordered.iter().copied().map(DockEntry::Row).collect::<Vec<_>>());
    }
}

/// D188: a thread whose turn ended while its harness subagents still work shows as waiting
/// (the hourglass and "Waiting"), not idle with no mark, wherever it is drawn.
#[test]
fn a_parent_waiting_on_its_harness_subagents_shows_as_waiting() {
    use hird_core::attention::{AttentionMap, display};
    use hird_core::demo::{Scene, threads};
    use hird_core::header::header;
    let (mut c, hub) = common::boot();
    hub.play(Scene::ManyAgents);
    common::settle(&mut c, &hub);
    let users = threads::users();
    let running = c.state.threads.keys().filter(|k| c.state.summary(k).is_some_and(|s| {
        s.subagent.as_ref().is_some_and(|a| a.status == hird_protocol::SubagentStatus::Running) && s.spawned_by.as_ref() == Some(&users.address())
    })).count();
    assert!(running > 0, "users-service has running subagents");
    let map = AttentionMap::compute(&c.state);
    assert_eq!(display(&c.state, &map, &users).mark, Mark::Waiting);
    assert_eq!(header(&c.state, &map, &users).unwrap().tag.map(|t| t.0).as_deref(), Some("Waiting"));
    let p = hird_core::agents::agents_panel(&c.state, &map, &threads::orchestrator()).unwrap();
    let row = p.all().find(|r| r.key.as_ref() == Some(&users)).unwrap();
    assert_eq!(Liveness::of(row), Liveness::Waiting);
}

#[test]
fn unread_failure_stays_visible_in_both_folds_until_read() {
    let mut failed = row("failed", Role::Worker, Mark::Failed, 1, 0);
    failed.display.unseen = true;
    let mut p = panel(None, vec![failed, row("a", Role::Worker, Mark::Done, 2, 0),
        row("b", Role::Worker, Mark::Done, 3, 0), row("c", Role::Worker, Mark::Done, 4, 0),
        row("d", Role::Worker, Mark::Done, 5, 0)], Vec::new());
    p.siblings = p.workers.clone();
    for read in [false, true, false] {
        p.workers[0].display.unseen = !read;
        p.siblings[0].display.unseen = !read;
        for rows in [sibling_rows(&p), clusters(&p).remove(0).rows] {
            let entries = docked_entries(&rows);
            assert_eq!(entries.len(), if read { 1 } else { 2 });
            assert!(matches!(entries.last(), Some(DockEntry::Fold { rows, .. }) if rows.len() == if read { 5 } else { 4 }));
            if !read {
                assert!(matches!(entries[0], DockEntry::Row(r) if r.display.mark == Mark::Failed));
            }
        }
    }
}


#[test]
fn contextual_rail_reserves_room_for_resources() {
    use hird_core::agents::{pill_cap_for, DEFAULT_PILL_LIMIT, PILL_MAX};
    assert_eq!(pill_cap_for(2000.0, DEFAULT_PILL_LIMIT), DEFAULT_PILL_LIMIT);
    assert!(pill_cap_for(200.0, DEFAULT_PILL_LIMIT) < DEFAULT_PILL_LIMIT);
    assert_eq!(pill_cap_for(2000.0, PILL_MAX), PILL_MAX);
    assert_eq!(pill_cap_for(2000.0, 1), 1);
}

#[test]
fn rail_counts_hidden_activity_and_the_whole_orchestration() {
    let workers = (0..33).map(|i| row("agent", Role::Worker, if i < 11 { Mark::Running } else { Mark::Done }, i, 0)).collect();
    let p = panel(None, workers, Vec::new());
    let counts = RailTotals::new(&p);
    let more = pill(&p, 3).more;
    assert_eq!((counts.alive, more.alive, more.running, more.hidden), (11, 8, 8, 30));
    assert_eq!(counts.description(more.alive), "11 running · 8 not shown · 22 finished");

    let mixed = thirty();
    let counts = RailTotals::new(&mixed);
    let more = pill(&mixed, 4).more;
    assert_eq!((counts.alive, counts.running, more.alive, more.running), (6, 3, 2, 0));
}

#[test]
fn rail_counts_with_no_live_workers_and_with_everyone_shown() {
    let mut p = panel(None, vec![row("a", Role::Worker, Mark::Done, 0, 0), row("b", Role::Worker, Mark::Done, 1, 0)], Vec::new());
    let more = pill(&p, 1).more;
    assert_eq!((RailTotals::new(&p).alive, more.alive, more.hidden), (0, 0, 2));
    p.workers[0].display.mark = Mark::Running;
    let more = pill(&p, 2).more;
    assert_eq!((RailTotals::new(&p).alive, more.alive, more.hidden), (1, 0, 0));
}
