use std::collections::BTreeSet;

use serde_json::json;
use hird_core::{
    ThreadKey,
    attention::AttentionMap,
    sidebar::{self, Grouping, Open, Ordering, Section},
    sidebar_discovery::{self, PROJECTS, Prefs, SESSIONS},
    state::{AppState, Selection, ViewPref},
    time,
};
use hird_protocol::{TargetId, ThreadSummary};

fn state() -> AppState {
    let mut s = AppState::new();
    let target = TargetId::new("lab");
    s.set_targets(
        serde_json::from_value(json!([{
            "id": "lab", "name": "Lab", "enabled": true,
            "transport": {"kind":"local"}, "state":{"status":"connected"}
        }]))
        .unwrap(),
    );
    s.set_projects(&target, serde_json::from_value(json!([
        {"id":"api","name":"API","folder":"/api","createdAt":"2026-12-03T10:00:00Z","discovery":"enabled"},
        {"id":"paused","name":"Paused","folder":"/paused","createdAt":"2026-12-03T10:00:00Z","discovery":"disabled"},
        {"id":"legacy","name":"Legacy","folder":"/legacy","createdAt":"2026-12-03T10:00:00Z"}
    ])).unwrap());
    for (id, folder, origin, status) in [
        ("api-own", "/api", "hird", "idle"),
        ("api-external", "/api", "interactive", "idle"),
        ("api-wait", "/api", "interactive", "waiting"),
        ("api-pinned", "/api", "interactive", "idle"),
        ("api-muted", "/api", "interactive", "running"),
        ("paused-idle", "/paused", "interactive", "idle"),
        ("paused-needs", "/paused", "interactive", "needsAttention"),
        ("legacy-idle", "/legacy", "interactive", "idle"),
        ("urgent", "/tmp/urgent", "interactive", "needsAttention"),
        ("scratch", "/tmp/urgent", "interactive", "idle"),
        ("dormant", "/tmp/dormant", "interactive", "idle"),
    ] {
        let thread: ThreadSummary = serde_json::from_value(json!({
            "id":id, "title":id, "instance":"test", "cwd":folder,
            "state":status, "control":"mine", "originKind":origin,
            "createdAt":"2026-12-03T10:00:00Z", "updatedAt":"2026-12-03T10:00:00Z"
        }))
        .unwrap();
        s.upsert_summary(&target, thread);
    }
    s.view.insert(
        ThreadKey::new("lab", "api-pinned"),
        ViewPref {
            pinned: true,
            ..Default::default()
        },
    );
    s.view.insert(
        ThreadKey::new("lab", "api-muted"),
        ViewPref {
            muted: true,
            ..Default::default()
        },
    );
    s
}

fn draw(
    s: &AppState,
    grouping: Grouping,
    prefs: &Prefs,
    folded: &BTreeSet<String>,
) -> Vec<Section> {
    let map = AttentionMap::compute(s);
    let base = sidebar::sections(
        s,
        &map,
        grouping,
        Ordering::default(),
        "",
        Open::default(),
        0,
        time::Zone::UTC,
    );
    sidebar_discovery::project(
        base,
        s,
        &map,
        grouping,
        Ordering::default(),
        prefs,
        folded,
        false,
    )
}

fn shown(sections: &[Section]) -> Vec<&str> {
    sections
        .iter()
        .flat_map(|section| section.visible_rows())
        .map(|row| row.key.thread.as_str())
        .collect()
}

#[test]
fn a_discovered_thread_needing_the_user_is_visible_under_every_fold_and_grouping() {
    let s = state();
    for machine in [false, true] {
        for project in [false, true] {
            for worktree in [false, true] {
                let grouping = Grouping {
                    machine,
                    project,
                    worktree,
                    tag: false,
                    show_dismissed: false,
                    show_older: false,
                };
                let mut ids = BTreeSet::from([SESSIONS.into(), "pinned".into()]);
                ids.extend(
                    s.threads
                        .keys()
                        .filter_map(|key| sidebar::section_of(&s, grouping, key)),
                );
                let mut reveal_keys = ids.clone();
                reveal_keys.extend(s.projects.iter().map(|project| format!("g|p:{}", project.id)));
                for close_sections in [false, true] {
                    for projects_open in [false, true] {
                        for reveal in [false, true] {
                            let prefs = Prefs {
                                projects_open,
                                revealed_sections: if reveal {
                                    reveal_keys.clone()
                                } else {
                                    BTreeSet::new()
                                },
                            };
                            let folded = if close_sections {
                                ids.clone()
                            } else {
                                BTreeSet::new()
                            };
                            let sections = draw(&s, grouping, &prefs, &folded);
                            let keys = shown(&sections);
                            for wanted in ["urgent", "paused-needs", "api-pinned", "api-wait"] {
                                assert_eq!(
                                    keys.iter().filter(|&&key| key == wanted).count(),
                                    1,
                                    "{wanted} {grouping:?} {prefs:?} {folded:?}"
                                );
                            }
                            assert!(!keys.contains(&"api-muted"));
                            assert!(!keys.contains(&"paused-idle"));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn counts_and_actions_use_independent_partitions_and_opening_is_temporary() {
    let mut s = state();
    let grouping = Grouping::default();
    let mut prefs = Prefs::default();
    let folded = BTreeSet::new();
    let api_id = "g|p:lab/api|m:lab";
    let temp_id = "g|t:lab:/tmp/urgent|m:lab";
    let sections = draw(&s, grouping, &prefs, &folded);
    let api = sections
        .iter()
        .find(|section| section.id == api_id)
        .unwrap();
    assert_eq!(api.count, 2);
    assert_eq!(api.discovery.as_ref().unwrap().count, 1);
    assert_eq!(
        api.action_keys()
            .iter()
            .map(|key| key.thread.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["api-own", "api-wait", "api-external"])
    );
    let temp = sections
        .iter()
        .find(|section| section.id == temp_id)
        .unwrap();
    assert_eq!(temp.rows.len(), 1);
    assert_eq!(temp.rows[0].key.thread.as_str(), "urgent");
    assert_eq!(temp.discovery.as_ref().unwrap().count, 1);
    assert_eq!(
        sections
            .iter()
            .find(|section| section.id == PROJECTS)
            .unwrap()
            .count,
        1
    );
    assert!(!shown(&sections).contains(&"dormant"));
    assert!(!shown(&sections).contains(&"api-external"));

    let found = ThreadKey::new("lab", "api-external");
    s.selection = Selection::Thread(found.clone());
    assert!(shown(&draw(&s, grouping, &prefs, &folded)).contains(&"api-external"));
    s.selection = Selection::Thread(ThreadKey::new("lab", "api-own"));
    assert!(!shown(&draw(&s, grouping, &prefs, &folded)).contains(&"api-external"));
    assert!(prefs.revealed_sections.is_empty());

    prefs.projects_open = true;
    assert!(prefs.toggle_sessions("g|p:lab/api"));
    let sections = draw(&s, grouping, &prefs, &folded);
    let api = sections
        .iter()
        .find(|section| section.id == api_id)
        .unwrap();
    assert_eq!(api.discovery.as_ref().unwrap().caption_at, Some(2));
    assert_eq!(api.discovery.as_ref().unwrap().count, 1);
    assert_eq!(api.rows[2].key, found);
    assert!(shown(&sections).contains(&"dormant"));
    assert!(!shown(&sections).contains(&"legacy-idle"));
}

#[test]
fn a_user_lookup_protects_only_its_exact_match_for_the_lookup_lifetime() {
    use hird_core::state::FindState;

    let mut s = state();
    let key = ThreadKey::new("lab", "api-external");
    s.threads.get_mut(&key).unwrap().summary.native_id = Some("harness-id-42".into());
    let grouping = Grouping::default();
    let prefs = Prefs::default();
    let folded = BTreeSet::from(["g|p:lab/api|m:lab".into()]);
    let visible =
        |state: &AppState| shown(&draw(state, grouping, &prefs, &folded)).contains(&"api-external");
    assert!(
        !visible(&s),
        "a cached summary alone does not promote a thread"
    );
    s.find = Some(FindState {
        query: "api".into(),
        results: vec![key.clone()],
        ..Default::default()
    });
    assert!(!visible(&s), "a title search does not promote a thread");
    s.find.as_mut().unwrap().query = "harness-id-42".into();
    assert!(
        visible(&s),
        "the exact native ID promotes it through the closed G1"
    );
    s.find = None;
    assert!(
        !visible(&s),
        "ending the lookup restores the saved disclosures"
    );
}

#[test]
fn a_project_with_only_discovery_rows_has_no_regular_count_or_caption() {
    let s = state();
    let grouping = Grouping::default();
    let id = "g|p:lab/legacy|m:lab";
    let mut prefs = Prefs::default();
    let folded = BTreeSet::from([id.into()]);
    let closed = draw(&s, grouping, &prefs, &folded);
    let section = closed.iter().find(|section| section.id == id).unwrap();
    let header = hird_core::row_view::header(section, true).unwrap();
    assert_eq!(header.name, "Legacy");
    assert_eq!(header.count, 0);
    assert_eq!(header.sessions.unwrap().count, 1);
    assert!(section.visible_rows().is_empty());

    prefs.toggle_sessions("g|p:lab/legacy");
    let open = draw(&s, grouping, &prefs, &BTreeSet::new());
    let section = open.iter().find(|section| section.id == id).unwrap();
    assert_eq!(section.visible_rows()[0].key.thread.as_str(), "legacy-idle");
    assert_eq!(section.discovery.as_ref().unwrap().caption_at, None);
}

#[test]
fn sidebar_discovery_preferences_round_trip_through_ui_state() {
    use hird_core::prefs::{UiPrefs, keys};

    let mut prefs = UiPrefs::default();
    assert!(!prefs.sidebar_discovery.projects_open);
    assert!(prefs.sidebar_discovery.revealed_sections.is_empty());
    prefs.load(
        keys::SIDEBAR_DISCOVERY,
        &json!({
            "projectsOpen":true, "revealedSections":["g|p:lab/api|m:lab"]
        }),
    );
    assert!(prefs.sidebar_discovery.projects_open);
    assert!(
        prefs
            .sidebar_discovery
            .revealed_sections
            .contains("g|p:lab/api")
    );
    assert_eq!(
        prefs.changed(&UiPrefs::default()),
        vec![keys::SIDEBAR_DISCOVERY]
    );
    assert_eq!(
        prefs.value(keys::SIDEBAR_DISCOVERY),
        json!({
            "projectsOpen":true, "revealedSections":["g|p:lab/api"]
        })
    );
}

#[test]
fn settled_unread_thread_stays_visible_until_read() {
    let mut s = state();
    let key = ThreadKey::new("lab", "api-external");
    s.threads.get_mut(&key).unwrap().summary.state = hird_protocol::ThreadState::Done;
    let pref = s.view.entry(key.clone()).or_default();
    pref.settled = true;
    pref.unseen = true;
    let sections = draw(&s, Grouping::default(), &Prefs::default(), &BTreeSet::new());
    let row = sections.iter().flat_map(|sec| &sec.rows).find(|r| r.key == key).unwrap();
    assert_eq!(row.display.mark, hird_core::attention::Mark::Done);
    assert!(row.display.unseen);
    assert!(!sections.iter().any(|sec| sec.settled_rows.iter().any(|r| r.key == key)));

    s.view.get_mut(&key).unwrap().unseen = false;
    let sections = draw(&s, Grouping::default(), &Prefs::default(), &BTreeSet::new());
    assert!(!sections.iter().any(|sec| sec.rows.iter().any(|r| r.key == key)));
    assert!(sections.iter().any(|sec| sec.settled_rows.iter().any(|r| r.key == key)));
    assert!(s.is_settled(&key));
}

#[test]
fn settled_rows_share_one_global_group_and_override_pin_and_mute() {
    let mut s = state();
    let pin = ThreadKey::new("lab", "api-pinned");
    let mute = ThreadKey::new("lab", "api-muted");
    let only = ThreadKey::new("lab", "legacy-idle");
    for key in [&pin, &mute, &only] {
        s.view.entry(key.clone()).or_default().settled = true;
    }
    s.threads.get_mut(&pin).unwrap().summary.repo = Some(serde_json::from_value(json!({
        "repo":"/api/.git", "relative":".", "root":"/worktrees/feature", "worktreeName":"feature"
    })).unwrap());
    let sections = draw(&s, Grouping::default(), &Prefs::default(), &BTreeSet::new());
    let api = sections.iter().find(|sec| sec.settled_rows.iter().any(|r| r.key == pin)).unwrap();
    assert_eq!(sidebar::history_location(&s, &pin, api).as_deref(), Some("API · feature"));
    assert!(api.settled_rows.iter().all(|r| r.line2.is_some()));
    assert!(api.settled_rows.iter().any(|r| r.key == mute));
    assert!(api.action_keys().contains(&pin));
    assert!(api.action_keys().contains(&mute));
    let legacy = sections.iter().find(|sec| sec.settled_rows.iter().any(|r| r.key == only)).unwrap();
    assert!(legacy.rows.is_empty());
    assert_eq!(legacy.id, "settled");
    assert_eq!(api.id, legacy.id);
    assert_eq!(sections.iter().filter(|sec| !sec.settled_rows.is_empty()).count(), 1);
    assert_eq!(api.settled_rows.len(), 3);
    assert!(s.is_pinned(&pin) && s.is_muted(&mute, 0));
    assert!(!shown(&sections).contains(&"api-pinned"));
    let map = AttentionMap::compute(&s);
    let search = sidebar::sections(&s, &map, Grouping::default(), Ordering::default(), "api-muted", Open::default(), 0, time::Zone::UTC);
    assert_eq!(search.iter().flat_map(|sec| &sec.settled_rows).map(|r| &r.key).collect::<Vec<_>>(), vec![&mute]);
    s.view.get_mut(&pin).unwrap().settled = false;
    assert!(draw(&s, Grouping::default(), &Prefs::default(), &BTreeSet::new()).iter().any(|sec| sec.kind == sidebar::SectionKind::Pinned && sec.rows.iter().any(|r| r.key == pin)));
    s.threads.get_mut(&only).unwrap().summary.archived = true;
    let archived = sidebar::sections(&s, &AttentionMap::compute(&s), Grouping::default(), Ordering::default(), "", Open { archived: true, ..Default::default() }, 0, time::Zone::UTC);
    let history = archived.iter().find(|sec| sec.kind == sidebar::SectionKind::Archived).unwrap();
    assert!(history.rows.iter().any(|r| r.key == only && r.line2.is_some()));
    assert_eq!(sidebar::history_location(&s, &only, history).as_deref(), Some("Legacy"));
    assert!(!archived.iter().any(|sec| sec.settled_rows.iter().any(|r| r.key == only)));
}
