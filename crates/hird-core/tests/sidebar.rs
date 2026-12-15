//! The sidebar: a flat list under sticky headers, for every grouping combination.
mod common;

use common::{NOW, boot, render, render_open};
use hird_core::attention::{Attention, AttentionMap};
use hird_core::demo::{DemoHub, threads};
use hird_core::hints::RequestKindWord;
use hird_core::sidebar::{Grouping, Open, Ordering, SectionKind, hub_footer, needs_you, sections};
use hird_core::time::Zone;

fn g(machine: bool, project: bool, worktree: bool) -> Grouping {
    Grouping { machine, project, worktree, show_dismissed: false, show_older: false }
}

#[test]
fn the_default_matches_the_brief() {
    let (c, _) = boot();
    let want = [
        "# Pinned · 1",
        "Migrate auth module · orchestrator (running) now / main ~4 3w",
        "# api · devbox",
        "CI integration (waiting) 1m / main v2",
        "# hird · devbox",
        "Fix frame decoder (needs you) 2m / feature/protocol +1 ~6 ^2",
        "Explain the handshake () 2h / feature/protocol",
        "# docs · staging (offline · last seen 3h ago)",
        "Release notes (offline) 3h / main",
        "# _~/scratch/spike-7_ · devbox",
        "Try the new parser () 1d",
        "# Muted · 4",
        "# Archived · 3",
    ];
    assert_eq!(render(&c, Grouping::default()), want);
}

#[test]
fn every_combination_yields_flat_sections_holding_each_thread_once() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    for machine in [true, false] {
        for project in [true, false] {
            for worktree in [true, false] {
                let grouping = g(machine, project, worktree);
                let secs = sections(&c.state, &map, grouping, Ordering::default(), "", Open { muted: true, archived: true }, NOW, Zone::UTC);
                let groups: Vec<_> = secs.iter().filter(|s| s.kind == SectionKind::Group).collect();
                let rows: usize = groups.iter().map(|s| s.rows.len()).sum();
                let muted: usize = secs.iter().filter(|s| s.kind == SectionKind::Muted).map(|s| s.rows.len()).sum();
                let pinned: usize = secs.iter().filter(|s| s.kind == SectionKind::Pinned).map(|s| s.rows.len()).sum();
                let archived: usize = secs.iter().filter(|s| s.kind == SectionKind::Archived).map(|s| s.rows.len()).sum();
                assert_eq!(pinned, 1);
                assert_eq!(archived, 3);
                assert_eq!(rows + muted + pinned + archived, c.state.threads.len() - 4, "{grouping:?}");
                assert_eq!(muted, 4);
                let any = machine || project || worktree;
                assert!(groups.iter().all(|s| s.header.is_some() == any), "{grouping:?}");
                // Muted rows are one line; others have a second line in git.
                assert!(secs.iter().filter(|s| matches!(s.kind, SectionKind::Muted)).all(|s| s.rows.iter().all(|r| r.line2.is_none())));
                if !any {
                    assert_eq!(groups.len(), 1, "no headers: one list");
                }
                // Rows within a section are newest first, after the ones that need the user.
                for s in &groups {
                    let t: Vec<i64> = s
                        .rows
                        .iter()
                        .filter(|r| r.display.attention.is_none())
                        .map(|r| hird_core::time::secs(&c.state.summary(&r.key).unwrap().updated_at).unwrap())
                        .collect();
                    assert!(t.windows(2).all(|w| w[0] >= w[1]), "{grouping:?}");
                }
                assert!(secs.iter().all(|s| s.kind != SectionKind::Muted || s.rows.iter().all(|r| r.display.attention.is_none())));
                assert_eq!(secs[secs.len() - 2].kind, SectionKind::Muted);
                assert_eq!(secs.last().unwrap().kind, SectionKind::Archived, "Archived is the last section");
            }
        }
    }
}

#[test]
fn header_text_follows_the_ticks() {
    let (c, _) = common::boot_with_independent_threads();
    // Projects are per machine: two "api" projects stay two sections.
    let r = render(&c, g(false, true, false));
    assert_eq!(r.iter().filter(|l| *l == "# api").count(), 2, "{r:#?}");
    let r = render(&c, g(true, true, true));
    assert!(r.contains(&"# hird · feature/protocol · devbox".to_owned()), "{r:#?}");
    assert!(r.contains(&"# api · auth/billing · devbox".to_owned()));
    let r = render(&c, g(true, false, false));
    assert!(r.contains(&"# devbox".to_owned()));
    let r = render(&c, g(false, false, true));
    assert!(r.contains(&"# main".to_owned()) && r.contains(&"# feature/protocol".to_owned()));
    let flat = render(&c, g(false, false, false));
    // No headers: Pinned, then one list, the threads that need the user first.
    assert!(flat[2].starts_with("Fix frame decoder (needs you)") && flat[3].starts_with("index-rebuild (needs you)"), "{flat:#?}");
    assert!(flat[4].starts_with("search-service (running) now"), "{flat:#?}");
    assert!(!flat[2..].iter().any(|l| l.starts_with('#') && !l.starts_with("# Muted") && !l.starts_with("# Archived")));
}

#[test]
fn muted_and_archived() {
    let (mut c, hub) = common::boot_with_independent_threads();
    let (mute, unmute) = DemoHub::mute_scene();
    for k in &mute {
        c.set_muted(k, true);
    }
    for k in &unmute {
        c.set_muted(k, false);
    }
    let r = render_open(&c, Grouping::default(), true);
    // A muted, blocked thread stays in its group (at the top) until answered, and nowhere else.
    assert!(r.contains(&"index-rebuild (needs you) 41m / auth/search ~3".to_owned()), "{r:#?}");
    assert_eq!(r.iter().filter(|l| l.starts_with("index-rebuild")).count(), 1);
    let muted_at = r.iter().position(|l| l == "# Muted · 4").unwrap();
    let archived_at = r.iter().position(|l| l == "# Archived · 3").unwrap();
    let names: Vec<_> = r[muted_at + 1..archived_at].iter().map(|l| l.split(" (").next().unwrap()).collect();
    assert_eq!(names, ["search-service", "users-service", "Lint pass", "Old spike"]);
    assert!(r[muted_at + 1..archived_at].iter().all(|l| !l.contains(" / ")), "muted rows are one line");
    // A timed mute shows when it ends, in the host's time.
    assert!(r.contains(&"Lint pass (done) until 20:30".to_owned()), "{r:#?}");
    // Archived is the last section, under Muted.
    assert_eq!(r[archived_at + 1..].iter().map(|l| l.split(" (").next().unwrap()).collect::<Vec<_>>(), ["Spike: protobuf codec", "Old CI flake hunt", "Rename the crates"]);
    // Archiving lists a thread only under Archived, and clears its pin and mute; unarchiving
    // does not restore them.
    let spike = hird_core::ThreadKey::new("local", "t-spike");
    c.set_pinned(&spike, true);
    c.archive(&spike);
    assert!(c.state.is_pinned(&spike) && c.state.is_muted(&spike, NOW));
    common::settle(&mut c, &hub);
    assert!(!c.state.is_pinned(&spike) && !c.state.is_muted(&spike, NOW));
    let map = AttentionMap::compute(&c.state);
    let secs = sections(&c.state, &map, Grouping::default(), Ordering::default(), "", Open { muted: true, archived: true }, NOW, Zone::UTC);
    let holding: Vec<_> = secs.iter().filter(|s| s.rows.iter().any(|r| r.key == spike)).map(|s| s.kind.clone()).collect();
    assert_eq!(holding, [SectionKind::Archived]);
    c.unarchive(&spike);
    common::settle(&mut c, &hub);
    assert!(!c.state.is_pinned(&spike) && !c.state.is_muted(&spike, NOW));
    // Collapsed: the header and its count only.
    let secs = sections(&c.state, &map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let a = secs.last().unwrap();
    assert_eq!((a.kind.clone(), a.collapsed, a.rows.len(), a.count), (SectionKind::Archived, true, 0, 3), "Old spike is back in its section");
}

#[test]
fn a_timed_mute_ends_by_itself_and_dismissed_threads_hide() {
    let (mut c, _) = boot();
    let fix = threads::fix();
    let ci = threads::ci();
    c.mute_until(&ci, Some(NOW + 600));
    assert!(c.state.is_muted(&ci, NOW));
    assert!(!c.state.is_muted(&ci, NOW + 600), "no timer: it simply stops applying");
    assert_eq!(c.state.next_unmute(NOW), Some(NOW + 600).min(c.state.next_unmute(NOW)));
    c.set_muted(&ci, false);
    // Dismiss hides a thread in the window only; "Show dismissed" lists it.
    c.set_dismissed(&ci, true);
    let map = AttentionMap::compute(&c.state);
    let has = |g: Grouping| sections(&c.state, &map, g, Ordering::default(), "", Open::default(), NOW, Zone::UTC).iter().flat_map(|x| x.rows.iter()).any(|r| r.key == ci);
    assert!(!has(Grouping::default()));
    assert!(has(Grouping { show_dismissed: true, ..Grouping::default() }));
    // A blocked thread is never hidden from Needs you, dismissed or muted.
    c.set_dismissed(&fix, true);
    c.set_muted(&fix, true);
    assert!(hird_core::sidebar::needs_you(&c.state, &map, NOW).iter().any(|e| e.key == fix));
}

#[test]
fn search_filters_title_and_preview() {
    let (c, _) = common::boot_with_independent_threads();
    let map = AttentionMap::compute(&c.state);
    let found: Vec<_> = sections(&c.state, &map, Grouping::default(), Ordering::default(), "REBUILD", Open::default(), NOW, Zone::UTC)
        .into_iter()
        .filter(|s| s.kind == SectionKind::Group)
        .flat_map(|s| s.rows)
        .map(|r| r.title)
        .collect();
    assert_eq!(found, ["index-rebuild", "search-service", "Fix frame decoder"], "matches titles and previews across projects");
}

#[test]
fn needs_you_lists_every_machine_most_recent_first() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let got: Vec<_> = needs_you(&c.state, &map, NOW).into_iter().map(|e| (e.title, e.attention, e.target_name)).collect();
    let a = Attention::Request(RequestKindWord::Approval);
    assert_eq!(
        got,
        [("Fix frame decoder".to_owned(), a, "devbox".to_owned()), ("index-rebuild".to_owned(), a, "gpu-box".to_owned())]
    );
    assert_eq!(hub_footer(&c.state), hird_core::sidebar::HubFooter { reachable: true, up: 3, down: 1 });
}

#[test]
fn pinned_threads_leave_their_project_and_projects_take_new_threads() {
    let (mut c, hub) = boot();
    c.set_pinned(&threads::fix(), true);
    let r = render(&c, Grouping::default());
    assert!(r.contains(&"# Pinned · 2".to_owned()));
    assert_eq!(r.iter().filter(|l| l.starts_with("Fix frame decoder")).count(), 1, "only under Pinned: {r:#?}");
    // Creating a project from a temporary one moves its threads in.
    c.create_project(&"devbox".into(), "~/scratch/spike-7", "Parser spike", None);
    common::settle(&mut c, &hub);
    let r = render(&c, Grouping::default());
    assert!(r.contains(&"# Parser spike · devbox".to_owned()), "{r:#?}");
    assert!(!r.iter().any(|l| l.contains("_~/scratch")));
}

#[test]
fn the_strip_follows_the_list() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let secs = sections(&c.state, &map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let e = hird_core::strip::entries(&secs);
    use hird_core::strip::StripEntry as S;
    // No Needs-you section: each section's name and its threads, in the list's order, a
    // hairline between sections; Pinned is marked as such; the collapsed sections as names.
    assert!(matches!(&e[0], S::Label { text, pinned: true, .. } if text == "Pinned"), "{:?}", e[0]);
    let labels: Vec<_> = e.iter().filter_map(|x| if let S::Label { text, .. } = x { Some(text.as_str()) } else { None }).collect();
    assert_eq!(&labels[labels.len() - 2..], ["Muted", "Archived"]);
    for w in e.windows(2) {
        if let [S::Thread { .. }, S::Label { .. }] = w {
            panic!("no hairline between sections: {w:?}");
        }
    }
    assert!(e.iter().any(|x| matches!(x, S::Thread { key, needs_you: true, .. } if *key == threads::fix())), "the exclamation where it is listed");
    let list_order: Vec<_> = secs.iter().flat_map(|s| s.rows.iter().map(|r| r.key.clone())).collect();
    let strip_order: Vec<_> = e.iter().filter_map(|x| if let S::Thread { key, .. } = x { Some(key.clone()) } else { None }).collect();
    assert_eq!(strip_order, list_order);
    assert!(e.iter().any(|x| matches!(x, S::Label { text, collapsed: true, .. } if text == "Muted")));
}

#[test]
fn desktop_machine_headings_keep_projects_together_and_label_ungrouped_projects() {
    use hird_core::sidebar::desktop_sections;
    let (c, _) = boot();
    let state = &c.state;
    let map = AttentionMap::compute(state);
    let make = |grouping| sections(state, &map, grouping, Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let grouping = g(true, true, false);
    let original = make(grouping);
    // Simulate activity interleaving projects across machines.
    let mut interleaved = original.clone();
    let staging = interleaved.iter().position(|s| s.id.ends_with("|m:staging")).unwrap();
    let section = interleaved.remove(staging);
    interleaved.insert(2, section);
    let projected = desktop_sections(state, grouping, interleaved, None);
    let mut active = None;
    let mut machines = std::collections::BTreeSet::new();
    for s in &projected {
        match &s.kind {
            SectionKind::Machine(target) => {
                assert!(machines.insert(target));
                assert_eq!(s.header.as_ref().unwrap().left, state.target_name(target));
                assert!(s.header.as_ref().unwrap().machine.is_none());
                active = Some(target);
            }
            SectionKind::Group => {
                let before = original.iter().find(|candidate| candidate.id == s.id).unwrap();
                assert_eq!(s.action_keys(), before.action_keys());
                assert_eq!(s.action_keys().first().map(|key| &key.target), active);
                assert!(s.header.as_ref().unwrap().machine.is_none());
                assert!(s.header.as_ref().unwrap().connection.is_none());
            }
            _ => active = None,
        }
    }
    assert!(machines.len() > 1);

    let grouping = g(false, true, false);
    let projected = desktop_sections(state, grouping, make(grouping), None);
    assert!(projected.iter().all(|s| !matches!(s.kind, SectionKind::Machine(_))));
    for s in projected.iter().filter(|s| s.kind == SectionKind::Group) {
        let keys = s.action_keys();
        let target = &keys[0].target;
        assert!(s.header.as_ref().unwrap().left.ends_with(&format!(" · {}", state.target_name(target))));
    }
}

#[test]
fn resource_coordinators_stay_above_pinned_until_done_and_read() {
    use hird_protocol::ThreadState;

    let (mut c, _) = boot();
    let key = threads::parser();
    let mut summary = c.state.summary(&key).unwrap().clone();
    summary.resource_incident = Some("incident-1".into());
    summary.state = ThreadState::Running;
    c.state.upsert_summary(&key.target, summary.clone());
    let list = |client: &hird_core::client::Client| sections(
        &client.state, &AttentionMap::compute(&client.state), Grouping::default(),
        Ordering::default(), "", Open::default(), NOW, Zone::UTC,
    );
    c.open(&key);
    assert!(!c.state.is_settled(&key), "reading a running coordinator does not settle it");
    let running = list(&c);
    assert_eq!(running[0].kind, SectionKind::ResourceCoordinators);
    assert_eq!(running[0].rows[0].key, key);
    assert_eq!(running[1].kind, SectionKind::Pinned);

    summary.state = ThreadState::Done;
    c.state.upsert_summary(&key.target, summary);
    c.set_view(&key, hird_core::state::ViewPatch { unseen: Some(true), ..Default::default() });
    assert_eq!(list(&c)[0].kind, SectionKind::ResourceCoordinators);

    c.open(&key);
    assert!(!c.state.is_unseen(&key));
    assert!(c.state.is_settled(&key));
    let read = list(&c);
    assert_eq!(read[0].kind, SectionKind::Pinned);
    assert!(read.iter().any(|s| s.kind == SectionKind::Settled && s.settled_rows.iter().any(|r| r.key == key)));
}

#[test]
fn offline_targets_groups_gather_under_one_offline_heading() {
    use hird_core::sidebar::{OFFLINE_ID, offline_sections};
    let (c, _) = boot();
    let state = &c.state;
    let map = AttentionMap::compute(state);
    let make = |grouping| sections(state, &map, grouping, Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let offline = |key: &hird_core::key::ThreadKey| state.target(&key.target).is_some_and(|t| !t.connected());

    let grouping = g(false, true, false);
    let open = offline_sections(state, grouping, make(grouping), false);
    let heading = open.iter().position(|s| s.kind == SectionKind::Offline).expect("an Offline heading");
    assert_eq!(open[heading].id, OFFLINE_ID);
    assert_eq!(open[heading].header.as_ref().unwrap().left, "Offline");
    let moved: Vec<_> = open[heading + 1..].iter().take_while(|s| s.kind == SectionKind::Group).collect();
    assert_eq!(open[heading].count, moved.len());
    assert!(!moved.is_empty());
    assert!(moved.iter().all(|s| s.action_keys().iter().all(offline)));
    assert_eq!(moved[0].header.as_ref().unwrap().left, "docs", "named after its project");
    // The groups before the heading are all on connected targets.
    assert!(open[..heading].iter().filter(|s| s.kind == SectionKind::Group)
        .all(|s| !s.action_keys().iter().any(offline)));

    let folded = offline_sections(state, grouping, make(grouping), true);
    assert_eq!(folded.len(), open.len() - moved.len(), "folded to its heading");
    assert!(folded.iter().all(|s| s.kind != SectionKind::Group || !s.action_keys().iter().any(offline)));

    // Machine headings already say a machine is offline: nothing moves.
    let grouping = g(true, true, false);
    let machines = offline_sections(state, grouping, make(grouping), false);
    assert!(machines.iter().all(|s| s.kind != SectionKind::Offline));
}

#[test]
fn a_user_project_whose_record_is_missing_keeps_its_name() {
    let (mut c, _) = boot();
    let staging = hird_protocol::TargetId::new("staging");
    // The target is offline and its projects were never listed in this window.
    c.state.projects.retain(|p| p.target != staging);
    let key = c.state.threads.iter().find(|(k, t)| k.target == staging && t.summary.title == "Release notes").map(|(k, _)| k.clone()).unwrap();
    let project = c.state.threads.get_mut(&key).unwrap().summary.project.as_mut().unwrap();
    project.kind = Some(hird_protocol::ProjectKind::User);
    project.id = Some(hird_protocol::ProjectId::new("docs-id"));
    project.display_name = "docs".into();
    let rows = render(&c, g(false, true, false));
    assert!(rows.iter().any(|r| r == "# docs"), "{rows:#?}");
    assert!(!rows.iter().any(|r| r.starts_with("# _")  && r.contains("docs")), "{rows:#?}");
}

#[test]
fn section_and_global_unseen_keys_cover_groups_machines_offline_and_workers() {
    use hird_core::sidebar::{OFFLINE_ID, all_unseen_keys, desktop_sections, machine_fold_key, offline_sections};
    use std::collections::BTreeSet;

    let (mut c, _) = boot();
    let fix = threads::fix();
    let notes = threads::notes(); // on offline staging target
    let worker = threads::users(); // spawned worker of pinned orchestrator (same target)
    let remote_worker = threads::billing(); // spawned worker of pinned orchestrator (cross-machine on devbox)
    let parser = threads::parser();
    for key in [&fix, &notes, &worker, &remote_worker, &parser] {
        c.state.view.entry(key.clone()).or_default().unseen = true;
    }
    c.state.view.entry(parser.clone()).or_default().muted = true;

    let all = all_unseen_keys(&c.state);
    for key in [&fix, &notes, &worker, &remote_worker, &parser] {
        assert!(all.contains(key), "global unseen includes {key}");
    }

    let map = AttentionMap::compute(&c.state);
    let base = sections(&c.state, &map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    // Pinned holds orchestrator (itself read), whose local and cross-machine workers are unread.
    let pinned = base.iter().find(|s| s.kind == SectionKind::Pinned).expect("pinned section");
    assert!(pinned.unseen_keys.contains(&worker), "section includes local unread worker of its thread");
    assert!(pinned.unseen_keys.contains(&remote_worker), "section includes cross-machine unread worker of its thread");
    assert!(!pinned.unseen_keys.contains(&fix), "unrelated thread stays out");

    let muted = base.iter().find(|s| s.kind == SectionKind::Muted).expect("muted section");
    assert!(muted.collapsed);
    assert_eq!(muted.unseen_keys, vec![parser], "collapsed Muted keeps unseen_keys");

    let mut folded = BTreeSet::new();
    let fix_machine = machine_fold_key(&fix.target);
    folded.insert(fix_machine.clone());
    let desktop = desktop_sections(&c.state, Grouping::default(), base, Some(&folded));
    let machine = desktop.iter().find(|s| s.id == fix_machine).expect("collapsed machine header");
    assert!(machine.collapsed);
    assert!(machine.unseen_keys.contains(&fix), "collapsed machine header aggregates child group unseen keys");
    assert!(!machine.unseen_keys.contains(&notes), "other target stays out");

    // Unpinning orchestrator moves it into its normal project/machine group, which then inherits its unread workers.
    let orch = threads::orchestrator();
    c.state.view.entry(orch.clone()).or_default().pinned = false;
    let unpinned_base = sections(&c.state, &map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let orch_machine = machine_fold_key(&orch.target);
    let mut orch_folded = BTreeSet::new();
    orch_folded.insert(orch_machine.clone());
    let unpinned_desktop = desktop_sections(&c.state, Grouping::default(), unpinned_base, Some(&orch_folded));
    let local_head = unpinned_desktop.iter().find(|s| s.id == orch_machine).expect("local machine header");
    assert!(local_head.unseen_keys.contains(&worker), "machine header includes unread worker of its child group's thread");
    assert!(local_head.unseen_keys.contains(&remote_worker), "machine header includes cross-machine unread worker of its child group's thread");

    let no_machine = g(false, true, false);
    let base_no_machine = sections(&c.state, &map, no_machine, Ordering::default(), "", Open::default(), NOW, Zone::UTC);
    let offline = offline_sections(&c.state, no_machine, base_no_machine, true);
    let offline_head = offline.iter().find(|s| s.id == OFFLINE_ID).expect("collapsed Offline header");
    assert!(offline_head.collapsed);
    assert_eq!(offline_head.unseen_keys, vec![notes], "collapsed Offline header aggregates offline unseen keys");
}
