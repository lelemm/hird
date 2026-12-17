//! WP14: the thread menu (D109), Delete (D110), Archive (D111), the date field (D112), the
//! unseen mark (D114), narrow rows (D115), ordering (D116), and the Needs-you button (D117).
mod common;

use common::{NOW, boot, settle};
use hird_core::demo::threads;
use hird_core::thread_menu::{ArchiveDialog, DeleteDialog, MenuAction, MenuEntry, thread_menu};

fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| match e {
            MenuEntry::Separator => " · ".to_owned(),
            MenuEntry::Item(i) => {
                let mut s = i.label.to_owned();
                if i.danger {
                    s.push_str(" [danger]");
                }
                if !i.enabled {
                    s.push_str(" [off]");
                }
                s
            }
        })
        .collect()
}

#[test]
fn the_thread_menu_has_the_owners_order() {
    let (c, _) = boot();
    // An idle thread in a project, not pinned, not muted.
    let k = threads::billing();
    assert_eq!(
        labels(&thread_menu(&c.state, &k, NOW)),
        ["Copy thread ID", "Rename", " · ", "Fork", "Move…", "Settle", "Pin", "Tags…", "Mute…", "Archive…", " · ", "Delete… [danger]"]
    );
    // The pinned orchestrator: Unpin where Pin was; it is running, so Delete waits.
    let o = threads::orchestrator();
    assert_eq!(
        labels(&thread_menu(&c.state, &o, NOW)),
        ["Copy thread ID", "Rename", " · ", "Fork", "Move…", "Settle", "Unpin", "Tags…", "Mute…", "Archive…", " · ", "Delete… [danger] [off]"]
    );
    let del = thread_menu(&c.state, &o, NOW).into_iter().filter_map(|e| e.item().cloned()).find(|i| i.action == MenuAction::Delete).unwrap();
    assert_eq!(del.reason, Some("Stop the running turn first"));
}

#[test]
fn muted_archived_and_capability_less_threads() {
    let (mut c, hub) = boot();
    let k = threads::billing();
    c.set_muted(&k, true);
    assert_eq!(
        labels(&thread_menu(&c.state, &k, NOW)),
        ["Copy thread ID", "Rename", " · ", "Fork", "Move…", "Settle", "Pin", "Tags…", "Unmute", "Change mute…", "Archive…", " · ", "Delete… [danger]"]
    );
    c.archive(&k);
    assert!(!c.state.summary(&k).unwrap().archived);
    settle(&mut c, &hub);
    assert_eq!(labels(&thread_menu(&c.state, &k, NOW)), ["Copy thread ID", "Rename", " · ", "Fork", "Unarchive", " · ", "Delete… [danger]"]);
    // A harness that cannot rename or archive: the entries are there, unavailable, with why.
    let b = threads::users();
    let inst = c.state.summary(&b).unwrap().instance.clone();
    for t in &mut c.state.targets {
        for p in &mut t.providers {
            if p.instance == inst {
                p.capabilities.retain(|x| !matches!(x, hird_protocol::Capability::ThreadRename | hird_protocol::Capability::ThreadArchive));
            }
        }
    }
    c.state.transcripts.remove(&b);
    let menu = thread_menu(&c.state, &b, NOW);
    let rename = menu.iter().filter_map(MenuEntry::item).find(|i| i.action == MenuAction::Rename).unwrap();
    assert!(!rename.enabled && rename.reason.is_some());
    let archive = menu.iter().filter_map(MenuEntry::item).find(|i| i.action == MenuAction::Archive).unwrap();
    assert!(!archive.enabled);
}

#[test]
fn the_delete_dialog_offers_the_harness_only_when_it_can_delete() {
    let (mut c, _) = boot();
    let k = threads::billing();
    let d = DeleteDialog::new(&c.state, &k).unwrap();
    assert_eq!(d.title, "Delete “billing-service”?");
    let name = c.state.provider_of(&k).unwrap().display_name.clone();
    assert_eq!(d.harness_label.as_deref(), Some(format!("Also delete the session from {name}").as_str()));
    assert!(d.also_in_harness, "checked by default");
    assert!(d.also_in_harness());
    let mut off = d;
    off.also_in_harness = false;
    assert!(!off.also_in_harness());
    assert!(off.body().contains("keeps its session"));
    // Without `threadDelete`, no checkbox: HIRD removes only its own record.
    let inst = c.state.summary(&k).unwrap().instance.clone();
    for t in &mut c.state.targets {
        for p in &mut t.providers {
            if p.instance == inst {
                p.capabilities.retain(|x| *x != hird_protocol::Capability::ThreadDelete);
            }
        }
    }
    c.state.transcripts.remove(&k);
    let d = DeleteDialog::new(&c.state, &k).unwrap();
    assert_eq!(d.harness_label, None);
    assert!(!d.also_in_harness());
    assert!(d.body().contains("cannot delete its own sessions"));
}

#[test]
fn archive_asks_first() {
    let (c, _) = boot();
    let d = ArchiveDialog::new(&c.state, &threads::billing()).unwrap();
    assert_eq!(d.title, "Archive “billing-service”?");
    assert!(d.body.contains("Unarchive"));
}

// ── D114: the unseen mark ────────────────────────────────────────────────────────────────

use hird_core::attention::AttentionMap;
use hird_core::sidebar::{Grouping, NeedsCycle, Open, Order, Ordering, SectionKind, Steady, natural_cmp, needs_you, sections, title_width};
use hird_core::state::ViewPatch;
use hird_core::time::Zone;

fn unseen(c: &mut hird_core::client::Client, k: &hird_core::ThreadKey) {
    c.set_view(k, ViewPatch { unseen: Some(true), ..Default::default() });
}

#[test]
fn the_unseen_mark_lives_in_the_hub_clears_on_open_and_yields_to_louder_marks() {
    let (mut c, hub) = boot();
    let billing = threads::billing();
    unseen(&mut c, &billing);
    common::settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    assert!(hird_core::attention::display(&c.state, &map, &billing).unseen);
    // Needs you, running and paused win: the mark is kept, but not drawn.
    for (k, why) in [(threads::fix(), "needs you"), (threads::orchestrator(), "running")] {
        unseen(&mut c, &k);
        assert!(c.state.is_unseen(&k));
        assert!(!hird_core::attention::display(&c.state, &map, &k).unseen, "{why}");
    }
    // A restart: a new window reads it back from the hub (`hub/view/get`).
    let mut again = hird_core::client::Client::new(Box::new(hub.clone()), "test", hird_protocol::ClientId::new(hird_core::demo::DEMO_CLIENT));
    common::settle(&mut again, &hub);
    assert!(again.state.is_unseen(&billing));
    // Opening it clears it, here and in the hub.
    again.open(&billing);
    common::settle(&mut again, &hub);
    assert!(!again.state.is_unseen(&billing));
    let mut third = hird_core::client::Client::new(Box::new(hub.clone()), "test", hird_protocol::ClientId::new(hird_core::demo::DEMO_CLIENT));
    common::settle(&mut third, &hub);
    assert!(!third.state.is_unseen(&billing));
    // A thread shown on screen is seen even when the mark arrives later.
    third.set_showing(vec![threads::ci()]);
    unseen(&mut c, &threads::ci());
    common::settle(&mut c, &hub);
    third.state.apply_view(&serde_json::json!({ "views": [{ "target": "devbox", "threadId": threads::ci().thread, "unseen": true }] }));
    third.set_showing(vec![threads::ci(), threads::billing()]);
    assert!(!third.state.is_unseen(&threads::ci()));
}

#[test]
fn delete_removes_the_thread_from_the_list_and_its_view_preferences() {
    let (mut c, hub) = boot();
    let k = threads::billing();
    c.set_pinned(&k, true);
    c.open(&k);
    common::settle(&mut c, &hub);
    c.delete(&k, true);
    common::settle(&mut c, &hub);
    assert!(c.state.summary(&k).is_none());
    assert!(!c.state.view.contains_key(&k));
    assert_ne!(c.state.selection, hird_core::state::Selection::Thread(k.clone()));
    assert!(c.errors.is_empty(), "{:?}", c.errors);
}

#[test]
fn deleting_a_tagged_thread_takes_its_tags_off_in_the_hub_too() {
    let (mut c, hub) = boot();
    let k = threads::billing();
    c.put_tag(None, "Review", "#3e63dd", "");
    common::settle(&mut c, &hub);
    let tag = c.state.tags[0].id.clone();
    c.set_thread_tags(&k, vec![tag]);
    common::settle(&mut c, &hub);
    c.delete(&k, true);
    common::settle(&mut c, &hub);
    // The hub is told the thread wears nothing any more, so its entry can go.
    let cleared = hub.requests().into_iter().any(|(_, m, p)| m == "hub/view/set"
        && p["threadId"] == k.thread.as_str() && p["tags"] == serde_json::json!([]));
    assert!(cleared, "tags: [] was sent for the deleted thread");
    assert!(!c.state.view.contains_key(&k));
    assert_eq!(hird_core::tags::uses(&c.state, &c.state.tags[0].id), 0);
}

// ── D115: narrow rows ────────────────────────────────────────────────────────────────────

#[test]
fn a_narrow_row_shortens_its_title_and_keeps_every_mark() {
    let marks = [16.0, 15.0, 40.0, 30.0, 24.0];
    assert_eq!(title_width(300.0, &marks, 20.0), 155.0);
    // Narrower: the title gives way, the marks keep their room.
    assert_eq!(title_width(140.0, &marks, 20.0), 0.0);
    assert!(title_width(160.0, &marks, 20.0) < title_width(200.0, &marks, 20.0));
}

// ── D116: ordering ───────────────────────────────────────────────────────────────────────

fn group_titles(c: &hird_core::client::Client, o: Ordering, id_part: &str) -> Vec<String> {
    let map = AttentionMap::compute(&c.state);
    sections(&c.state, &map, Grouping::default(), o, "", Open::default(), NOW, Zone::UTC)
        .into_iter()
        .find(|s| s.kind == SectionKind::Group && s.header.as_ref().is_some_and(|h| h.left == id_part && h.machine.as_deref() == Some("devbox")))
        .map(|s| s.rows.into_iter().map(|r| r.title).collect())
        .unwrap_or_default()
}

#[test]
fn ordering_table() {
    let (mut c, hub) = common::boot_with_independent_threads();
    // "api — devbox": CI integration (1m), billing-service (9m).
    let on = Ordering::default();
    assert_eq!(group_titles(&c, on, "api"), ["CI integration", "billing-service"]);
    assert_eq!(group_titles(&c, Ordering { order: Order::AToZ, ..on }, "api"), ["billing-service", "CI integration"]);
    assert_eq!(group_titles(&c, Ordering { order: Order::ZToA, ..on }, "api"), ["CI integration", "billing-service"]);
    // "hird — devbox": Fix frame decoder needs the user, Explain the handshake is older.
    let hird = |c: &hird_core::client::Client, o| group_titles(c, o, "hird");
    assert_eq!(hird(&c, Ordering { order: Order::ZToA, ..on }), ["Fix frame decoder", "Explain the handshake"], "floated");
    assert_eq!(hird(&c, Ordering { order: Order::AToZ, needs_first: false, ..on }), ["Explain the handshake", "Fix frame decoder"]);
    // Unseen floats below needs you, above the rest; off, it falls back into the order.
    unseen(&mut c, &threads::billing());
    common::settle(&mut c, &hub);
    let az = Ordering { order: Order::ZToA, ..on };
    assert_eq!(group_titles(&c, az, "api"), ["billing-service", "CI integration"]);
    assert_eq!(group_titles(&c, Ordering { unseen_first: false, ..az }, "api"), ["CI integration", "billing-service"]);
    // Seen: it drops back.
    c.open(&threads::billing());
    common::settle(&mut c, &hub);
    assert_eq!(group_titles(&c, az, "api"), ["CI integration", "billing-service"]);
    // Natural, case-insensitive titles.
    let mut t = vec!["task 10", "Task 2", "alpha", "Beta", "task 1"];
    t.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(t, ["alpha", "Beta", "task 1", "Task 2", "task 10"]);
    // There is no Needs-you section any more.
    let map = AttentionMap::compute(&c.state);
    let secs = sections(&c.state, &map, Grouping::default(), on, "", Open::default(), NOW, Zone::UTC);
    assert!(secs.iter().all(|s| s.header.as_ref().is_none_or(|h| !h.left.starts_with("Needs you"))));
}

#[test]
fn an_answered_thread_drops_back_into_the_order() {
    let (mut c, hub) = boot();
    let o = Ordering { order: Order::AToZ, ..Ordering::default() };
    let hird = |c: &hird_core::client::Client| group_titles(c, o, "hird");
    assert_eq!(hird(&c), ["Fix frame decoder", "Explain the handshake"]);
    // Answer the approval that keeps it on top.
    let fix = threads::fix();
    c.open(&fix);
    common::settle(&mut c, &hub);
    let answer = hird_protocol::RequestResponse::Approval(hird_protocol::ApprovalAnswer { decision: "allow".into(), reason: None });
    c.respond(&fix, &hird_protocol::RequestId::new("r-fix"), &answer, "Allow once".into());
    common::settle(&mut c, &hub);
    assert_eq!(hird(&c), ["Explain the handshake", "Fix frame decoder"]);
}

#[test]
fn a_reorder_waits_while_the_pointer_is_over_the_list() {
    let (mut c, hub) = common::boot_with_independent_threads();
    let o = Ordering { order: Order::ZToA, ..Ordering::default() };
    let map = AttentionMap::compute(&c.state);
    let mut steady = Steady::default();
    let api = |secs: &[hird_core::sidebar::Section]| -> Vec<String> {
        secs.iter().find(|s| s.header.as_ref().is_some_and(|h| h.left == "api" && h.machine.as_deref() == Some("devbox"))).unwrap().rows.iter().map(|r| r.title.clone()).collect()
    };
    let first = steady.apply(sections(&c.state, &map, Grouping::default(), o, "", Open::default(), NOW, Zone::UTC), false);
    assert_eq!(api(&first), ["CI integration", "billing-service"]);
    unseen(&mut c, &threads::billing());
    common::settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let fresh = || sections(&c.state, &map, Grouping::default(), o, "", Open::default(), NOW, Zone::UTC);
    // Hovered: the rows stay where they are.
    assert_eq!(api(&steady.apply(fresh(), true)), ["CI integration", "billing-service"]);
    assert_eq!(api(&steady.apply(fresh(), true)), ["CI integration", "billing-service"]);
    // The pointer left: the chosen order comes back.
    assert_eq!(api(&steady.apply(fresh(), false)), ["billing-service", "CI integration"]);
}

// ── D117: the Needs-you button ───────────────────────────────────────────────────────────

#[test]
fn the_needs_you_button_cycles_drops_resolved_threads_and_disappears() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let mut list = needs_you(&c.state, &map, NOW);
    assert_eq!(list.len(), 2);
    let mut cycle = NeedsCycle::default();
    let a = cycle.next(&list).unwrap();
    let b = cycle.next(&list).unwrap();
    assert_ne!(a, b);
    assert_eq!(cycle.next(&list).unwrap(), a, "it wraps");
    // `a` is answered: it leaves the cycle.
    list.retain(|e| e.key != a);
    assert_eq!(cycle.next(&list).unwrap(), b);
    assert_eq!(cycle.next(&list).unwrap(), b);
    list.clear();
    assert_eq!(cycle.next(&list), None, "no button");
    assert_eq!(NeedsCycle::tooltip(2), "Next thread that needs you (2)");
}

// ── D118: the agents panel's relations ───────────────────────────────────────────────────

#[test]
fn docked_and_pill_share_one_grouping_by_relation() {
    use hird_core::agents::{Relation, SpawnedBy, agents_panel, clusters, pill};
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    for k in [threads::orchestrator(), threads::search(), threads::index(), threads::ci()] {
        let Some(panel) = agents_panel(&c.state, &map, &k) else { continue };
        let cl = clusters(&panel);
        // In order, and only the relations that have someone.
        let want: Vec<Relation> = [
            (Relation::SpawnedBy, matches!(panel.spawned_by, SpawnedBy::Agent(_))),
            (Relation::Workers, !panel.workers.is_empty()),
            (Relation::InContact, !panel.contacts.is_empty()),
        ]
        .into_iter()
        .filter_map(|(r, has)| has.then_some(r))
        .collect();
        assert_eq!(cl.iter().map(|c| c.relation).collect::<Vec<_>>(), want, "{k:?}");
        // Every row once: the same rows the docked panel lists (D168 orders them within each).
        let mut flat: Vec<_> = cl.iter().flat_map(|c| c.rows.iter().map(|r| r.title.clone())).collect();
        let mut all: Vec<_> = panel.all().map(|r| r.title.clone()).collect();
        flat.sort();
        all.sort();
        assert_eq!(flat, all);
        // The pill's cap trims, counting the rest in its one "more" item.
        let capped = pill(&panel, 3);
        assert!(capped.icons() <= 3);
        assert_eq!(capped.icons() + capped.more.hidden, all.len());
        assert!(capped.clusters.iter().all(|c| !c.rows.is_empty()));
    }
    // The orchestrator was started by the user: no "Spawned by" cluster in the pill.
    let panel = agents_panel(&c.state, &map, &threads::orchestrator()).unwrap();
    assert!(clusters(&panel).iter().all(|c| c.relation != Relation::SpawnedBy));
}

#[test]
fn floating_card_groups_cross_target_siblings_even_when_the_parent_is_missing() {
    use hird_core::ThreadKey;
    use hird_core::agents::{Relation, agents_panel, card_groups, clusters, pill};

    let (mut c, _) = common::boot_with_independent_threads();
    let selected = threads::users();
    let billing = threads::billing();
    let search = threads::search();
    assert_ne!(selected.target, billing.target);
    let parent = ThreadKey::new("remote", "unindexed-parent");
    for member in [&selected, &billing, &search] {
        c.state.threads.get_mut(member).unwrap().summary.spawned_by = Some(parent.address());
    }
    let map = AttentionMap::compute(&c.state);
    let mut panel = agents_panel(&c.state, &map, &selected).unwrap();
    assert_eq!(panel.siblings.len(), 3);
    let billing_row = panel.siblings.iter().find(|row| row.key.as_ref() == Some(&billing)).unwrap().clone();
    panel.contacts.retain(|row| row.key.as_ref() != Some(&billing));
    panel.contacts.push(billing_row);

    let card = card_groups(&panel);
    assert_eq!(card[0].0, "Siblings");
    assert_eq!(card[1].0, "Spawned by");
    assert!(card[1].1[0].key.is_none(), "the unindexed parent retains its placeholder");
    assert_eq!(card[0].1.iter().filter_map(|row| row.key.as_ref()).collect::<Vec<_>>(), [&search, &billing, &selected]);
    assert_eq!(card.iter().flat_map(|(_, rows)| rows).filter(|row| row.key.as_ref() == Some(&billing)).count(), 1);
    assert!(clusters(&panel).iter().any(|group| group.relation == Relation::InContact
        && group.rows.iter().any(|row| row.key.as_ref() == Some(&billing))));
    assert!(pill(&panel, usize::MAX).clusters.iter().flat_map(|group| &group.rows)
        .all(|row| row.key.as_ref() != Some(&search)));
}

// ── D129: show only running ──────────────────────────────────────────────────────────────

#[test]
fn running_only_keeps_running_and_floated_threads() {
    let (mut c, hub) = common::boot_with_independent_threads();
    let only = Ordering { running_only: true, ..Ordering::default() };
    // "api — devbox": CI integration is waiting on another agent (at work); billing-service is done.
    assert_eq!(group_titles(&c, only, "api"), ["CI integration"]);
    // "hird — devbox": Fix frame decoder needs the user, so it stays while that float is on.
    let hird = |c: &hird_core::client::Client, o| group_titles(c, o, "hird");
    assert_eq!(hird(&c, only), ["Fix frame decoder"]);
    if c.state.selected_thread().is_none_or(|k| k.thread.as_str() != "t-fix") {
        assert!(hird(&c, Ordering { needs_first: false, ..only }).is_empty(), "without the float it is hidden");
    }
    // An unseen finished thread is kept while its float is on, hidden when it is off.
    unseen(&mut c, &threads::billing());
    common::settle(&mut c, &hub);
    assert_eq!(group_titles(&c, only, "api"), ["billing-service", "CI integration"]);
    assert_eq!(group_titles(&c, Ordering { unseen_first: false, ..only }, "api"), ["CI integration"]);
    // Off again: everything is back.
    assert_eq!(group_titles(&c, Ordering::default(), "api").len(), 2);
}

#[test]
fn a_failed_turn_has_the_same_unseen_display_and_read_actions_as_done() {
    use hird_core::attention::{display, Mark};
    let (mut c, hub) = boot();
    let key = threads::billing();
    c.state.threads.get_mut(&key).unwrap().summary.state = hird_protocol::ThreadState::Failed;
    unseen(&mut c, &key);
    let d = display(&c.state, &AttentionMap::compute(&c.state), &key);
    assert_eq!(d.mark, Mark::Failed);
    assert!(d.unseen);
    c.set_view(&key, ViewPatch { unseen: Some(false), ..Default::default() });
    assert!(!display(&c.state, &AttentionMap::compute(&c.state), &key).unseen);
    unseen(&mut c, &key);
    assert!(display(&c.state, &AttentionMap::compute(&c.state), &key).unseen);
    c.open(&key);
    common::settle(&mut c, &hub);
    assert!(!c.state.is_unseen(&key));
}

#[test]
fn settling_is_a_view_patch_and_does_not_clear_existing_flags() {
    let (mut c, hub) = boot();
    let key = threads::orchestrator();
    c.set_muted(&key, true);
    c.set_settled(&key, true);
    settle(&mut c, &hub);
    assert!(c.state.is_settled(&key));
    assert!(c.state.is_pinned(&key));
    assert!(c.state.is_muted(&key, NOW));
    assert!(labels(&thread_menu(&c.state, &key, NOW)).iter().any(|label| label == "Unsettle"));
    c.set_settled(&key, false);
    settle(&mut c, &hub);
    assert!(!c.state.is_settled(&key));
    assert!(c.state.is_pinned(&key) && c.state.is_muted(&key, NOW));
    assert!(!c.state.hub.auto_settle_on_pr_merge);
    c.set_auto_settle_on_pr_merge(true);
    settle(&mut c, &hub);
    assert!(c.state.hub.auto_settle_on_pr_merge);

    // Native archive changes placement but does not reset the independent flag.
    let idle = threads::billing();
    c.set_settled(&idle, true);
    settle(&mut c, &hub);
    c.archive(&idle);
    settle(&mut c, &hub);
    assert!(c.state.summary(&idle).unwrap().archived && c.state.is_settled(&idle));
    assert!(!labels(&thread_menu(&c.state, &idle, NOW)).iter().any(|label| label == "Unsettle"));
}

#[test]
fn opening_a_settled_unread_thread_moves_it_into_the_settled_group() {
    use hird_core::attention::Mark;
    let (mut c, hub) = common::boot_with_independent_threads();
    let key = threads::billing();
    c.state.threads.get_mut(&key).unwrap().summary.state = hird_protocol::ThreadState::Done;
    c.set_view(&key, ViewPatch { settled: Some(true), unseen: Some(true), ..Default::default() });
    settle(&mut c, &hub);
    let groups = |c: &hird_core::client::Client| sections(
        &c.state, &AttentionMap::compute(&c.state), Grouping::default(), Ordering::default(),
        "", Open::default(), NOW, Zone::UTC,
    );
    let before = groups(&c);
    let row = before.iter().flat_map(|s| &s.rows).find(|r| r.key == key).unwrap();
    assert_eq!(row.display.mark, Mark::Done);
    assert!(row.display.unseen);
    assert!(!before.iter().any(|s| s.settled_rows.iter().any(|r| r.key == key)));
    c.open(&key);
    settle(&mut c, &hub);
    assert!(!c.state.is_unseen(&key) && c.state.is_settled(&key));
    let after = groups(&c);
    assert!(!after.iter().any(|s| s.rows.iter().any(|r| r.key == key)));
    assert!(after.iter().any(|s| s.settled_rows.iter().any(|r| r.key == key)));
}

// ── P610: pinned always visible ──────────────────────────────────────────────────────────

fn pinned_titles(c: &hird_core::client::Client, o: Ordering, filter: &str) -> Vec<String> {
    let map = AttentionMap::compute(&c.state);
    sections(&c.state, &map, Grouping::default(), o, filter, Open { muted: true, ..Open::default() }, NOW, Zone::UTC)
        .into_iter()
        .filter(|s| s.kind == SectionKind::Pinned)
        .flat_map(|s| s.rows.into_iter().map(|r| r.title))
        .collect()
}

#[test]
fn pinned_always_visible_overrides_running_only_but_not_search_or_mute() {
    let (mut c, hub) = common::boot_with_independent_threads();
    // billing-service is done: Show only running hides it, pinned or not.
    let billing = threads::billing();
    c.set_view(&billing, ViewPatch { pinned: Some(true), ..Default::default() });
    settle(&mut c, &hub);
    if c.state.selected_thread() == Some(&billing) {
        return;
    }
    let only = Ordering { running_only: true, unseen_first: false, needs_first: false, ..Ordering::default() };
    assert!(pinned_titles(&c, Ordering::default(), "").contains(&"billing-service".to_owned()));
    assert!(!pinned_titles(&c, only, "").contains(&"billing-service".to_owned()), "off: the view filter hides it");
    let always = Ordering { pinned_visible: true, ..only };
    assert!(pinned_titles(&c, always, "").contains(&"billing-service".to_owned()), "on: pinned is listed anyway");
    // The unpinned threads are still filtered.
    assert!(group_titles(&c, always, "api").iter().all(|t| t != "billing-service"));
    // An explicit search still filters the pinned rows.
    assert!(pinned_titles(&c, always, "no such title").is_empty());
    assert!(pinned_titles(&c, always, "billing").contains(&"billing-service".to_owned()));
    // Muted wins: a muted pinned thread is in Muted, never in Pinned, and Show only running
    // still hides it.
    c.set_muted(&billing, true);
    settle(&mut c, &hub);
    assert!(!pinned_titles(&c, always, "").contains(&"billing-service".to_owned()));
    let muted = |o| {
        let map = AttentionMap::compute(&c.state);
        sections(&c.state, &map, Grouping::default(), o, "", Open { muted: true, ..Open::default() }, NOW, Zone::UTC)
            .into_iter().filter(|s| s.kind == SectionKind::Muted).flat_map(|s| s.rows).any(|r| r.key == billing)
    };
    assert!(muted(Ordering { pinned_visible: true, ..Ordering::default() }), "listed in Muted, not Pinned");
    assert!(!muted(always), "running only still hides a muted thread");
}
