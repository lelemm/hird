//! Reducers: replay, deltas, compacted snapshots, resets, and streaming through the client.
mod common;

use common::{boot, settle};
use hird_core::demo::threads;
use hird_core::transcript::Transcript;
use hird_protocol::{
    AgentMessageItem, DeltaField, Epoch, Item, ItemBody, ItemDeltaEvent, ItemEvent, ItemId, ItemStatus, ItemUpdatedEvent,
    JournalPosition, Seq, ThreadEvent, ThreadEventParams, ThreadId, TurnId,
};

fn ev(seq: u64, event: ThreadEvent) -> ThreadEventParams {
    ThreadEventParams { thread_id: ThreadId::new("t"), epoch: Epoch(3), seq: Seq(seq), event }
}

fn agent(id: &str, text: &str, status: ItemStatus) -> Item {
    Item { id: ItemId::new(id), turn_id: TurnId::new("turn"), status, body: ItemBody::AgentMessage(AgentMessageItem { text: text.into() }), started_at: None, completed_at: None }
}

fn text(t: &Transcript, id: &str) -> String {
    match &t.item(&ItemId::new(id)).unwrap().body {
        ItemBody::AgentMessage(a) => a.text.clone(),
        _ => unreachable!(),
    }
}

fn delta(seq: u64, s: &str) -> ThreadEventParams {
    ev(seq, ThreadEvent::ItemDelta(ItemDeltaEvent { item_id: ItemId::new("a"), field: DeltaField::Text, delta: s.into() }))
}

#[test]
fn replay_overlap_is_applied_once() {
    let mut t = Transcript::new();
    assert!(t.apply(&ev(1, ThreadEvent::ItemStarted(ItemEvent { item: agent("a", "", ItemStatus::InProgress) })), 1));
    assert!(t.apply(&delta(2, "Hello"), 2));
    assert!(t.apply(&delta(3, ", world"), 3));
    // A replay after reconnect starts before the position: the overlap is ignored.
    assert!(!t.apply(&delta(2, "Hello"), 4));
    assert!(!t.apply(&delta(3, ", world"), 5));
    assert!(t.apply(&delta(4, "!"), 6));
    assert_eq!(text(&t, "a"), "Hello, world!");
    assert_eq!(t.position, Some(JournalPosition { epoch: Epoch(3), seq: Seq(4) }));
    // Another epoch is not applied (the client re-subscribes for a reset).
    let mut other = delta(9, "x");
    other.epoch = Epoch(4);
    assert!(!t.apply(&other, 7));
}

#[test]
fn item_updated_with_through_seq_replaces_a_range() {
    let mut t = Transcript::new();
    t.apply(&ev(1, ThreadEvent::ItemStarted(ItemEvent { item: agent("a", "", ItemStatus::InProgress) })), 1);
    // seq 2 ..= 6 collapsed into one snapshot.
    let snap = ev(2, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: agent("a", "all of it", ItemStatus::InProgress), through_seq: Some(Seq(6)) }));
    assert!(t.apply(&snap, 2));
    assert_eq!(t.position.unwrap().seq, Seq(6));
    assert_eq!(text(&t, "a"), "all of it");
    // The original events of that range, if they still arrive, are not applied again.
    assert!(!t.apply(&delta(5, " again"), 3));
    assert!(t.apply(&delta(7, "."), 4));
    assert_eq!(text(&t, "a"), "all of it.");
    // A snapshot that starts inside what we have but reaches beyond is applied.
    let snap = ev(6, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: agent("a", "final", ItemStatus::Completed), through_seq: Some(Seq(9)) }));
    assert!(t.apply(&snap, 5));
    assert_eq!(t.position.unwrap().seq, Seq(9));
}

#[test]
fn restarting_a_worker_updates_its_spawn_row_without_bringing_it_to_the_live_end() {
    let spawn: Item = serde_json::from_value(serde_json::json!({
        "id": "spawn:original", "turnId": "original", "status": "completed", "kind": "meshSpawn",
        "threads": [{ "peer": { "address": "local/worker", "title": "Worker" }, "state": "done" }],
    })).unwrap();
    let latest = agent("later-reply", "A later reply", ItemStatus::Completed);
    let mut full = Transcript::new();
    full.replace_all(vec![spawn.clone(), latest.clone()], 1);
    let mut recent = Transcript::new();
    recent.replace_all(vec![latest], 1);
    recent.older_cursor = Some("history:later-reply".into());

    let mut running = spawn.clone();
    let ItemBody::MeshSpawn(card) = &mut running.body else { unreachable!() };
    card.threads[0].state = hird_protocol::ThreadState::Running;
    let update = ev(2, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: running.clone(), through_seq: None }));
    for transcript in [&mut full, &mut recent] {
        assert!(transcript.apply(&update, 2));
        assert_eq!(transcript.position.unwrap().seq, Seq(2));
        let reply = agent("live-reply", "Another reply", ItemStatus::Completed);
        transcript.apply(&ev(3, ThreadEvent::ItemCompleted(ItemEvent { item: reply })), 3);
    }

    let ids = |t: &Transcript| t.items().iter().map(|item| item.id.to_string()).collect::<Vec<_>>();
    assert_eq!(ids(&full), ["spawn:original", "later-reply", "live-reply"]);
    assert_eq!(ids(&recent), ["later-reply", "live-reply"]);
    assert_eq!(full.item(&spawn.id), Some(&running));

    // A page requested before the update still gets the newest version in the right spot.
    recent.prepend_history(vec![spawn], Seq(1), 4);
    assert_eq!(recent.items(), full.items());
}

#[test]
fn an_out_of_turn_notice_can_leave_the_spawn_outside_its_loaded_turn() {
    let spawn: Item = serde_json::from_value(serde_json::json!({
        "id": "spawn", "turnId": "turn", "status": "completed", "kind": "meshSpawn",
        "threads": [{ "peer": { "address": "local/worker", "title": "Worker" }, "state": "done" }],
    })).unwrap();
    let notice: Item = serde_json::from_value(serde_json::json!({
        "id": "notice", "turnId": "", "status": "completed", "kind": "notice",
        "noticeKind": "info", "text": "An independently journaled notice",
    })).unwrap();
    let reply = agent("reply", "The rest of the same turn", ItemStatus::Completed);
    let mut t = Transcript::new();
    t.replace_all(vec![reply.clone()], 1);
    t.active_turn = Some(reply.turn_id.clone());
    t.older_cursor = Some("history:reply".into());

    let mut updated = spawn.clone();
    let ItemBody::MeshSpawn(card) = &mut updated.body else { unreachable!() };
    card.threads[0].state = hird_protocol::ThreadState::Running;
    t.apply(&ev(2, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: updated.clone(), through_seq: None })), 2);
    assert_eq!(t.items(), std::slice::from_ref(&reply));

    t.prepend_history(vec![notice.clone(), spawn], Seq(1), 3);
    assert_eq!(t.items(), &[updated, notice, reply]);
}

#[test]
fn old_tool_updates_keep_their_place_and_merge_into_an_older_page() {
    let tool: Item = serde_json::from_value(serde_json::json!({
        "id": "old-command", "turnId": "old-turn", "kind": "toolCall",
        "status": "completed", "tool": "command", "title": "cargo test", "output": "first",
    })).unwrap();
    let mut updated = tool.clone();
    let ItemBody::ToolCall(command) = &mut updated.body else { unreachable!() };
    command.output = "updated".into();
    let event = ev(2, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: updated.clone(), through_seq: None }));
    let latest = agent("latest", "A later reply", ItemStatus::Completed);
    let mut t = Transcript::new();
    t.replace_all(vec![latest.clone()], 1);
    t.older_cursor = Some("history:latest".into());
    t.apply(&event, 2);
    assert_eq!(t.items(), &[latest.clone()]);

    // An older in-flight page must use the update. A newer page has its own current version
    // and must also ignore any older updates replayed after the page arrives.
    let mut newer = t.clone();
    t.prepend_history(vec![tool.clone()], Seq(1), 3);
    assert_eq!(t.items(), &[updated.clone(), latest.clone()]);
    newer.prepend_history(vec![tool.clone()], Seq(4), 3);
    newer.apply(&ev(3, event.event.clone()), 4);
    assert_eq!(newer.items(), &[tool.clone(), latest.clone()]);

    let prompt: Item = serde_json::from_value(serde_json::json!({
        "id": "old-prompt", "turnId": "old-turn", "kind": "userMessage",
        "status": "completed", "parts": [{ "type": "text", "text": "Run the tests" }],
    })).unwrap();
    let key = threads::orchestrator();
    let mut state = hird_core::state::AppState::default();
    let mut folded = Transcript::new();
    folded.replace_all(vec![prompt.clone(), tool, latest.clone()], 1);
    folded.apply(&event, 2);
    state.transcripts.insert(key.clone(), folded);
    let map = hird_core::attention::AttentionMap::compute(&state);
    let expansion = hird_core::activity::Expansion::default();
    let blocks = hird_core::activity::blocks(&state, &map, &key, &expansion);
    let folded = &state.transcripts[&key];
    let shown = hird_core::turns::collapse(folded, &key, &blocks, &hird_core::turns::Opened::default(), &expansion, None);
    assert!(matches!(shown[1], hird_core::activity::Block::Worked { expanded: false, .. }));
    assert_eq!(folded.items(), &[prompt, updated, latest]);
}

#[test]
fn an_update_that_arrives_before_a_live_item_started_survives_the_start() {
    let mut t = Transcript::new();
    t.replace_all(vec![agent("previous", "previous", ItemStatus::Completed)], 1);
    t.older_cursor = Some("history:previous".into());
    let start = Item { turn_id: "current".into(), ..agent("live", "", ItemStatus::InProgress) };
    let updated = Item { turn_id: start.turn_id.clone(), ..agent("live", "partial", ItemStatus::InProgress) };
    let event = ev(2, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: updated, through_seq: None }));
    let mut known_turn = t.clone();
    known_turn.active_turn = Some(start.turn_id.clone());
    t.apply(&event, 2);
    known_turn.apply(&event, 2);
    assert!(t.item(&start.id).is_none());
    assert_eq!(text(&known_turn, "live"), "partial", "active recovery restores a running row immediately");
    for transcript in [&mut t, &mut known_turn] {
        transcript.apply(&ev(3, ThreadEvent::ItemStarted(ItemEvent { item: start.clone() })), 3);
        assert_eq!(text(transcript, "live"), "partial");
        assert_eq!(transcript.index_of(&start.id), Some(1));
    }
}

#[test]
fn a_live_recovery_update_places_the_running_item_and_accepts_deltas() {
    let mut t = Transcript::new();
    let prior = Item {
        started_at: Some(hird_core::time::timestamp(100)),
        ..agent("prior", "Earlier reply", ItemStatus::Completed)
    };
    t.replace_all(vec![prior], 1);
    t.older_cursor = Some("history:prior".into());
    t.active_turn = Some("running".into());
    let recovered = Item {
        turn_id: "running".into(),
        ..agent("a", "recovered", ItemStatus::InProgress)
    };
    let update = |seq, item| ev(seq, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item, through_seq: None }));
    t.apply(&update(2, recovered), 2);
    assert_eq!(t.index_of(&"a".into()), Some(1));
    t.apply(&delta(3, " text"), 3);
    assert_eq!(text(&t, "a"), "recovered text");

    // A creation time after the window is evidence of live placement even before the
    // subscription has identified the active turn. A completion time by itself is not.
    let recently_started = Item {
        started_at: Some(hird_core::time::timestamp(101)),
        ..agent("new", "A new item", ItemStatus::Completed)
    };
    let historical = Item {
        started_at: Some(hird_core::time::timestamp(90)),
        completed_at: Some(hird_core::time::timestamp(102)),
        turn_id: "running".into(),
        ..agent("off-page", "Off-page item from the active turn", ItemStatus::InProgress)
    };
    t.apply(&update(4, recently_started), 4);
    t.apply(&update(5, historical), 5);
    assert_eq!(t.index_of(&"new".into()), Some(2));
    assert!(t.item(&"off-page".into()).is_none());
}

#[test]
fn a_replayed_start_keeps_the_held_bodys_sequence_floor() {
    let mut t = Transcript::new();
    let update = |seq, body| ev(seq, ThreadEvent::ItemUpdated(ItemUpdatedEvent {
        item: agent("a", body, ItemStatus::InProgress), through_seq: None,
    }));
    t.apply(&update(9, "at nine"), 9);
    t.begin_reset();
    t.finish_reset(JournalPosition { epoch: Epoch(3), seq: Seq(3) }, 10);
    t.apply(&ev(4, ThreadEvent::ItemStarted(ItemEvent { item: agent("a", "", ItemStatus::InProgress) })), 11);
    assert_eq!(text(&t, "a"), "at nine");
    assert!(!t.apply(&update(5, "stale update"), 12));
    assert!(!t.apply(&delta(9, "stale delta"), 13));
    assert_eq!(text(&t, "a"), "at nine");
    assert!(t.apply(&delta(10, " plus fresh delta"), 14));
    assert_eq!(text(&t, "a"), "at nine plus fresh delta");
}

#[test]
fn a_reset_holds_live_events_until_the_snapshot_is_complete() {
    let mut t = Transcript::new();
    t.begin_reset();
    assert!(!t.apply(&delta(11, " more"), 1), "held while paging");
    t.loading.as_mut().unwrap().pages.push(agent("a", "snapshot", ItemStatus::InProgress));
    t.finish_reset(JournalPosition { epoch: Epoch(3), seq: Seq(10) }, 2);
    assert_eq!(text(&t, "a"), "snapshot more");
    assert_eq!(t.position.unwrap().seq, Seq(11));
}

#[test]
fn older_pages_slide_the_window_without_losing_live_items() {
    let mut t = Transcript::new();
    t.prompts = Some(vec![]);
    let item = |i: usize| Item {
        turn_id: TurnId::new(format!("turn-{i}")),
        ..agent(&format!("row-{i}"), "", ItemStatus::Completed)
    };
    t.replace_all((400..520).map(item).chain([agent("live", "", ItemStatus::InProgress)]).collect(), 1);
    t.prepend_history((280..400).rev().map(item).collect(), Seq(0), 2);
    t.prepend_history((160..280).rev().map(item).collect(), Seq(0), 3);
    t.prepend_history((40..160).rev().map(item).collect(), Seq(0), 4);
    assert_eq!(t.items().len(), 360);
    assert!(t.history_away);
    assert_eq!(t.items()[0].id.as_str(), "row-40");
    assert!(t.item(&"live".into()).is_some());
    assert!(t.item(&"row-519".into()).is_none());
    assert_eq!(t.newer_cursor.as_deref(), Some("history-newer:row-398"));

    t.history_away = false;
    t.newer_cursor = None;
    t.append_history(&"row-398".into(), (399..520).rev().map(item).collect(), Seq(0), 5);
    assert_eq!(t.items().len(), 360);
    assert!(t.items()[..359].iter().map(|item| item.id.as_str()).eq((161..520).map(|i| format!("row-{i}"))));
    assert_eq!(t.items()[359].id.as_str(), "live");
    assert_eq!(t.older_cursor.as_deref(), Some("history:row-161"));
}

#[test]
fn trimming_history_keeps_boundary_turns_whole() {
    let mut t = Transcript::new();
    t.prompts = Some(vec![]);
    let item = |i: usize| Item {
        turn_id: TurnId::new(format!("turn-{}", i / 100)),
        ..agent(&format!("row-{i}"), "", ItemStatus::Completed)
    };
    t.replace_all((200..500).map(item).collect(), 1);
    t.prepend_history((0..200).rev().map(item).collect(), Seq(0), 2);
    assert_eq!(t.items().len(), 400);
    assert_eq!(t.items().last().unwrap().id.as_str(), "row-399");
    assert_eq!(t.newer_cursor.as_deref(), Some("history-newer:row-399"));

    t.append_history(&"row-399".into(), (400..500).rev().map(item).collect(), Seq(0), 3);
    assert_eq!(t.items().len(), 400);
    assert_eq!(t.items()[0].id.as_str(), "row-100");
    assert_eq!(t.older_cursor.as_deref(), Some("history:row-100"));
}

#[test]
fn trimming_history_skips_pending_sends_when_choosing_cursors() {
    for newer in [false, true] {
        let mut t = Transcript::new();
        t.prompts = Some(vec![]);
        t.history_away = newer;
        let boundary = if newer { 359 } else { 1 };
        for i in 0..360 {
            if i == boundary {
                t.add_pending(hird_core::sending::Pending::new(
                    "send".into(), vec![], Default::default(), "turn/start", serde_json::Value::Null,
                ), 1);
            }
            let id = format!("row-{i}");
            t.upsert(Item { turn_id: TurnId::new(&id), ..agent(&id, "", ItemStatus::Completed) }, 1);
        }
        t.trim_history();
        assert_eq!(t.items().len(), 360);
        assert_eq!(t.pending().len(), 1);
        if newer {
            assert_eq!(t.newer_cursor.as_deref(), Some("history-newer:row-358"));
        } else {
            assert_eq!(t.older_cursor.as_deref(), Some("history:row-1"));
        }
    }
}

#[test]
fn events_outside_a_historical_window_do_not_double_count_arrivals() {
    let mut t = Transcript::new();
    t.history_away = true;
    t.newer_cursor = Some("history-newer:old".into());
    t.apply(&ev(1, ThreadEvent::ItemStarted(ItemEvent { item: agent("new", "", ItemStatus::InProgress) })), 1);
    t.apply(&ev(2, ThreadEvent::ItemCompleted(ItemEvent { item: agent("new", "text", ItemStatus::Completed) })), 2);
    assert_eq!(t.message_arrivals, 0);
    assert!(t.items().is_empty());
}

#[test]
fn accepting_a_local_message_counts_one_live_arrival() {
    let mut t = Transcript::new();
    t.add_pending(hird_core::sending::Pending::new(
        "send".into(), vec![], Default::default(), "turn/start", serde_json::Value::Null,
    ), 1);
    assert_eq!(t.message_arrivals, 0);
    let item: Item = serde_json::from_value(serde_json::json!({
        "id": "accepted", "turnId": "turn", "status": "completed", "kind": "userMessage",
        "opId": "send", "parts": [],
    })).unwrap();
    t.apply(&ev(1, ThreadEvent::ItemStarted(ItemEvent { item: item.clone() })), 2);
    t.apply(&ev(2, ThreadEvent::ItemCompleted(ItemEvent { item })), 3);
    assert!(t.pending().is_empty());
    assert_eq!(t.message_arrivals, 1);
}

#[test]
fn reset_pages_then_replay_after_reconnect_through_the_client() {
    let (mut c, hub) = boot();
    let key = threads::billing();
    let t = c.state.transcripts.get(&key).unwrap();
    assert!(t.is_loaded(), "warm thread loaded by reset + paged thread/read");
    let n = t.items().len();
    assert_eq!(n, 6, "every page arrived, oldest first");
    assert!(matches!(t.items()[0].body, ItemBody::MeshReceived(_)));
    // Reconnect: subscribe from the position — replay, no duplicates.
    c.check_latest(&key);
    settle(&mut c, &hub);
    assert_eq!(c.state.transcripts.get(&key).unwrap().items().len(), n);
}

#[test]
fn a_streamed_reply_grows_by_deltas_and_completes() {
    let (mut c, hub) = boot();
    let key = threads::billing();
    c.open(&key);
    settle(&mut c, &hub);
    c.state.drafts.entry(key.clone()).or_default().text = "Please add a test for the refund race.".into();
    assert!(c.send(&key));
    assert!(!c.state.drafts.contains_key(&key), "the draft is cleared once sent");
    let mut lengths = Vec::new();
    for _ in 0..400 {
        c.pump();
        let t = c.state.transcripts.get(&key).unwrap();
        if let Some(ItemBody::AgentMessage(a)) = t.items().last().map(|i| &i.body) {
            lengths.push(a.text.len());
        }
        if !hub.tick() {
            break;
        }
    }
    c.pump();
    assert!(lengths.windows(2).all(|w| w[0] <= w[1]));
    assert!(lengths.iter().filter(|&&l| l > 0).count() > 10, "it streamed");
    let t = c.state.transcripts.get(&key).unwrap();
    let last = t.items().last().unwrap();
    assert_eq!(last.status, ItemStatus::Completed);
    assert!(t.active_turn.is_none());
}

#[test]
fn long_turns_with_questions_do_not_evict_the_live_end() {
    // Older snapshots can still mark answered questions as in progress.
    for state in ["resolved", "pending"] {
        let mut t = Transcript::new();
        let mut rows = Vec::new();
        for (turn, count) in [("first", 652), ("second", 107)] {
            rows.push(serde_json::from_value(serde_json::json!({
                "id": turn, "turnId": turn, "status": "inProgress", "kind": "request",
                "requestId": turn, "requestKind": "question", "state": state,
                "questions": [{"id": "q", "text": "Continue?"}]
            })).unwrap());
            rows.extend((1..count).map(|i| Item {
                turn_id: turn.into(),
                ..agent(&format!("{turn}-{i}"), "", ItemStatus::Completed)
            }));
        }
        t.replace_all(rows, 1);
        for i in 0..400 {
            let item = Item {
                turn_id: TurnId::new(format!("turn-{i}")),
                ..agent(&format!("live-{i}"), "", ItemStatus::Completed)
            };
            t.apply(&ev(i + 1, ThreadEvent::ItemCompleted(ItemEvent { item })), i + 2);
            assert_eq!(t.items().last().unwrap().id.as_str(), format!("live-{i}"));
        }
        assert_eq!(t.item(&"first".into()).is_some(), state == "pending");
        assert_eq!(t.item(&"second".into()).is_some(), state == "pending");
        assert_eq!(t.older_cursor.as_deref(), Some("history:live-40"));
        assert_eq!(t.items().len(), 360 + if state == "pending" { 759 } else { 0 });
    }
}
