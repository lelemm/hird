//! cross-machine-projects, slice 2: one repository on several machines is one project in the
//! sidebar (Project › Machine › Worktree), the strip, drag-to-move and the new-thread draft.
mod common;

use common::{NOW, boot};
use hird_core::attention::AttentionMap;
use hird_core::demo::threads;
use hird_core::moving::{Drop, drop_on};
use hird_core::sidebar::{
    Grouping, Open, Ordering, Section, SectionKind, desktop_sections, heading_depth, offline_sections, project_fold_key,
    sections, strip_sections,
};
use hird_core::time::Zone;
use hird_protocol::TargetId;
use hird_protocol::attach::ConnectionStatus;

/// The demo fleet's `api`: checked out on local and devbox, the same origin.
const API: &str = "@github.com/acme/api#.";

fn g(project: bool, machine: bool, worktree: bool) -> Grouping {
    Grouping { machine, project, worktree, tag: false, show_dismissed: false, show_older: false }
}

fn list(c: &hird_core::client::Client, grouping: Grouping) -> Vec<Section> {
    let map = AttentionMap::compute(&c.state);
    sections(&c.state, &map, grouping, Ordering::default(), "", Open::default(), NOW, Zone::UTC)
}

/// The fleet with the orchestrator unpinned, so api has threads on local and on devbox.
fn fleet() -> hird_core::client::Client {
    let (mut c, _) = boot();
    c.state.view.entry(threads::orchestrator()).or_default().pinned = false;
    c
}

fn identity(s: &Section) -> Option<&str> {
    s.header.as_ref()?.identity.as_deref()
}

#[test]
fn one_repository_on_two_machines_is_one_project() {
    let c = fleet();
    let regs = c.state.registrations_of_key(API);
    let machines: Vec<_> = regs.iter().map(|p| p.target.as_str()).collect();
    assert_eq!(machines.len(), 2, "{machines:?}");
    assert!(machines.contains(&"local") && machines.contains(&"devbox"));
    // A project without an identity is a project on its own.
    let spike = c.state.projects.iter().find(|p| p.name == "spike").unwrap();
    assert!(spike.identity.is_none());
    assert_eq!(c.state.registrations(spike).len(), 1);

    // Project › Machine: api's two machines are adjacent groups sharing its key.
    let base = list(&c, Grouping::default());
    let api: Vec<usize> = base.iter().enumerate().filter(|(_, s)| identity(s) == Some(API)).map(|(i, _)| i).collect();
    assert_eq!(api.len(), 2, "{:?}", base.iter().map(|s| &s.id).collect::<Vec<_>>());
    assert_eq!(api[1], api[0] + 1, "a project's sections stay together");
    assert!(base[api[0]].id.starts_with(&format!("g|p:{API}|m:")), "{}", base[api[0]].id);
}

#[test]
fn the_desktop_stacks_a_project_heading_over_its_machines() {
    let c = fleet();
    let grouping = Grouping::default();
    let base = list(&c, grouping);
    let before: Vec<_> = base.iter().filter(|s| s.kind == SectionKind::Group).map(|s| (s.id.clone(), s.action_keys())).collect();
    let desktop = desktop_sections(&c.state, grouping, base, None);
    let head = desktop.iter().position(|s| s.kind == SectionKind::Project(API.into())).expect("api's project heading");
    let h = desktop[head].header.as_ref().unwrap();
    assert_eq!(h.left, "api");
    assert!(h.icon.is_some(), "the heading draws the project's icon");
    assert!(h.project.is_none(), "no one registration's items on a project on two machines");
    assert_eq!(heading_depth(grouping, &desktop[head]), 0);
    let machines: Vec<&Section> = desktop[head + 1..].iter().take_while(|s| heading_depth(grouping, s) == 1).collect();
    let names: Vec<_> = machines.iter().map(|s| s.header.as_ref().unwrap().left.clone()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"local".to_owned()) && names.contains(&"devbox".to_owned()), "{names:?}");
    for m in &machines {
        let mh = m.header.as_ref().unwrap();
        assert!(mh.machine.is_none(), "the machine is the group's name, not repeated");
        assert!(mh.project.is_some(), "each machine group is one registration, with its items");
        // Groups keep their ids and action scopes.
        assert!(before.iter().any(|(id, keys)| *id == m.id && *keys == m.action_keys()));
    }
    assert_eq!(desktop[head].count, machines.iter().map(|s| s.count).sum::<usize>());

    // Folding the project heading hides its machines.
    let folded = std::collections::BTreeSet::from([project_fold_key(API)]);
    let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), Some(&folded));
    let head = desktop.iter().position(|s| s.kind == SectionKind::Project(API.into())).unwrap();
    assert!(desktop[head].collapsed);
    assert!(desktop.get(head + 1).is_none_or(|s| heading_depth(grouping, s) == 0));
}

#[test]
fn three_levels_nest_project_machine_and_worktree() {
    let c = fleet();
    let grouping = g(true, true, true);
    let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), None);
    let head = desktop.iter().position(|s| s.kind == SectionKind::Project(API.into())).unwrap();
    let mut depths = Vec::new();
    for s in &desktop[head + 1..] {
        let d = heading_depth(grouping, s);
        if d == 0 {
            break;
        }
        match (&s.kind, d) {
            (SectionKind::Machine(t), 1) => {
                let h = s.header.as_ref().unwrap();
                assert_eq!(h.left, c.state.target_name(t));
                assert_eq!(h.identity.as_deref(), Some(API));
                assert!(h.project.is_some(), "the sub-heading carries its registration's items");
            }
            (SectionKind::Group, 2) => {
                let h = s.header.as_ref().unwrap();
                assert!(!h.left.contains(" · "), "a worktree group is named by its worktree: {}", h.left);
                assert!(h.connection.is_none(), "the machine sub-heading says it");
            }
            other => panic!("unexpected {other:?}"),
        }
        depths.push(d);
    }
    assert_eq!(depths.iter().filter(|d| **d == 1).count(), 2, "{depths:?}");
}

fn set_status(c: &mut hird_core::client::Client, target: &str, status: ConnectionStatus) {
    let t = c.state.targets.iter_mut().find(|t| t.entry.id.as_str() == target).unwrap();
    t.entry.state.status = status;
}

#[test]
fn a_project_goes_offline_only_when_every_machine_is() {
    let mut c = fleet();
    let grouping = Grouping::default();
    let offline = |c: &hird_core::client::Client| {
        let desktop = desktop_sections(&c.state, grouping, list(c, grouping), None);
        let out = offline_sections(&c.state, grouping, desktop, false);
        let at = out.iter().position(|s| s.kind == SectionKind::Offline);
        let under: Vec<String> = at.map(|at| out[at + 1..].iter()
            .take_while(|s| matches!(s.kind, SectionKind::Project(_) | SectionKind::Group | SectionKind::Machine(_)))
            .filter_map(|s| s.header.as_ref().map(|h| h.left.clone())).collect()).unwrap_or_default();
        (out, under)
    };
    // docs is only on staging, which is offline.
    let (_, under) = offline(&c);
    assert!(under.contains(&"docs".to_owned()), "{under:?}");
    assert!(!under.contains(&"api".to_owned()));

    // local goes down: api is still on devbox, so only local's sub-heading says so.
    set_status(&mut c, "local", ConnectionStatus::Offline);
    let (out, under) = offline(&c);
    assert!(!under.contains(&"api".to_owned()), "{under:?}");
    let local = out.iter().find(|s| identity(s) == Some(API) && s.header.as_ref().unwrap().left == "local").unwrap();
    assert!(local.header.as_ref().unwrap().connection.is_some(), "the machine says it is offline");

    // devbox too: every machine of api is down, it moves under Offline.
    set_status(&mut c, "devbox", ConnectionStatus::Offline);
    let (_, under) = offline(&c);
    assert!(under.contains(&"api".to_owned()), "{under:?}");
}

#[test]
fn the_strip_has_one_button_per_project() {
    let c = fleet();
    let map = AttentionMap::compute(&c.state);
    let grouping = Grouping::default();
    let strip = strip_sections(&c.state, &map, grouping, Ordering::default(), list(&c, grouping), &Default::default());
    let api: Vec<_> = strip.iter().filter(|s| s.kind == SectionKind::Project(API.into())).collect();
    assert_eq!(api.len(), 1);
    let targets: std::collections::BTreeSet<_> = api[0].rows.iter().map(|r| r.key.target.as_str()).collect();
    assert!(targets.contains("local") && targets.contains("devbox"), "{targets:?}");
    assert_eq!(hird_core::sidebar::project_machines(&c.state, API).split(", ").count(), 2);
}

#[test]
fn a_row_names_its_machine_on_line_two_unless_a_heading_does() {
    let c = fleet();
    let named = |grouping: Grouping, want: bool| {
        for s in list(&c, grouping).iter().filter(|s| s.kind == SectionKind::Group) {
            for r in &s.rows {
                let view = hird_core::row_view::sidebar_row(&c.state, s, r);
                let has = view.meta.iter().any(|m| matches!(m.kind, hird_core::row_view::MetaKind::Target { .. }));
                assert_eq!(has, want, "{} under {}", r.title, s.id);
                if want {
                    let machine = c.state.target_name(&r.key.target);
                    assert!(view.meta.iter().any(|m| m.kind == hird_core::row_view::MetaKind::Target { name: machine.clone() } && m.drop.is_none()),
                        "{} names {machine}", r.title);
                }
            }
        }
    };
    // Grouped by machine: the machine's heading names it; the rows do not repeat it.
    named(Grouping::default(), false);
    // Without the machine level, every row names its machine.
    named(Grouping { machine: false, ..Grouping::default() }, true);
}

#[test]
fn a_drop_lands_on_the_threads_own_machine_or_is_refused() {
    let c = fleet();
    let grouping = Grouping::default();
    let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), None);
    let api = desktop.iter().find(|s| s.kind == SectionKind::Project(API.into())).unwrap();
    // A gpu-box thread: api is not there.
    let search = threads::search();
    match drop_on(&c.state, grouping, api, std::slice::from_ref(&search)) {
        Drop::Refused(why) => assert!(why.contains("api is not on gpu-box"), "{why}"),
        other => panic!("{other:?}"),
    }
    // A devbox thread of another project, dropped on api's local group: it lands in devbox's api.
    let fix = threads::fix();
    let local_api = desktop.iter().find(|s| s.kind == SectionKind::Group && identity(s) == Some(API) && s.header.as_ref().unwrap().left == "local").unwrap();
    match drop_on(&c.state, grouping, local_api, std::slice::from_ref(&fix)) {
        Drop::Move { to, .. } => {
            let devbox_api = c.state.projects.iter().find(|p| p.target.as_str() == "devbox" && p.name == "api").unwrap();
            assert_eq!(to.project, devbox_api.wire_id);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_draft_chooses_a_machine_of_its_project() {
    let mut c = fleet();
    let devbox = TargetId::new("devbox");
    let local = TargetId::new("local");
    // From a machine: that machine.
    let p = hird_core::worktrees::default_registration(&c.state, API, Some(&devbox)).unwrap();
    assert_eq!(p.target, devbox);
    // Otherwise the machine of the project's latest thread.
    let latest = hird_core::worktrees::default_registration(&c.state, API, None).unwrap().target.clone();
    assert!(latest == local || latest == devbox);

    // The project menu lists projects, not machines: api once.
    let menu = hird_core::worktrees::projects(&c.state, None, None);
    assert_eq!(menu.iter().filter(|p| p.name == "api").count(), 1);
    assert!(menu.iter().find(|p| p.name == "api").unwrap().machines.contains(", "));

    let id = c.new_thread(local.clone(), None);
    let local_api = c.state.projects.iter().find(|p| p.target == local && p.name == "api").unwrap().id.clone();
    c.set_draft_project(id, &local_api);
    let draft = |c: &hird_core::client::Client| c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    let s = hird_core::worktrees::sentence(&c.state, &draft(&c));
    assert_eq!(s.machine.as_deref(), Some(c.state.target_name(&local).as_str()));
    assert_eq!(s.machines.len(), 2);
    assert!(s.machines.iter().any(|m| m.target == local && m.selected));

    // Choosing a model there, then moving to devbox: the same instance and model are kept when
    // devbox has them, otherwise its default (none chosen).
    let pick = c.state.target(&local).and_then(|t| t.providers.iter().find_map(|p| Some((p.instance.clone(), p.models.first()?.id.clone()))));
    if let Some((instance, model)) = pick.clone() {
        c.set_draft_model(id, instance, model);
    }
    c.set_draft_machine(id, &devbox);
    let d = draft(&c);
    assert_eq!(d.target.as_ref(), Some(&devbox));
    assert_eq!(c.state.project(d.project.as_deref().unwrap()).unwrap().target, devbox);
    if let Some((instance, model)) = pick {
        let there = c.state.target(&devbox).and_then(|t| t.provider(&instance)).is_some_and(|p| p.models.iter().any(|m| m.id == model));
        assert_eq!(d.model.as_ref() == Some(&model), there);
        assert_eq!(d.instance.as_ref() == Some(&instance), there);
    }

    // A disconnected machine is listed but disabled, with its reason.
    set_status(&mut c, "local", ConnectionStatus::Offline);
    let s = hird_core::worktrees::sentence(&c.state, &draft(&c));
    let m = s.machines.iter().find(|m| m.target == local).unwrap();
    assert!(m.disabled.as_deref().is_some_and(|why| why.contains("not connected")), "{m:?}");
}

#[test]
fn a_thread_already_in_the_project_stays_in_its_checkout_when_dropped_on_a_heading() {
    let c = fleet();
    let fix = threads::fix();
    let hird = c.state.project_of(&fix).unwrap().key();
    for grouping in [Grouping::default(), g(true, true, true)] {
        let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), None);
        // Its project heading and its machine's heading name only the project it is in:
        // nothing happens, whichever checkout it is in.
        for s in desktop.iter().filter(|s| matches!(&s.kind, SectionKind::Project(k) if *k == hird)
            || matches!(s.kind, SectionKind::Machine(_)) && identity(s) == Some(hird.as_str()))
        {
            assert_eq!(drop_on(&c.state, grouping, s, std::slice::from_ref(&fix)), Drop::Nothing, "{} {grouping:?}", s.id);
        }
    }
    // Another machine's worktree group is not one of its checkouts: refused, in words.
    let grouping = g(true, true, true);
    let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), None);
    let local_api = desktop.iter().find(|s| s.kind == SectionKind::Group && identity(s) == Some(API)
        && s.action_keys().iter().all(|k| k.target.as_str() == "local")).expect("api's worktree group on local");
    match drop_on(&c.state, grouping, local_api, std::slice::from_ref(&fix)) {
        Drop::Refused(why) => assert!(why.contains("on another machine"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_folded_machine_still_counts_in_its_project_heading() {
    let c = fleet();
    let grouping = g(true, true, true);
    let open = desktop_sections(&c.state, grouping, list(&c, grouping), None);
    let total = |secs: &[Section]| secs.iter().find(|s| s.kind == SectionKind::Project(API.into())).unwrap().count;
    let all = total(&open);
    assert!(all >= 2);
    let unseen = |secs: &[Section]| secs.iter().find(|s| s.kind == SectionKind::Project(API.into())).unwrap().unseen_keys.clone();
    let folded = std::collections::BTreeSet::from([hird_core::sidebar::project_machine_fold_key(API, &TargetId::new("local"))]);
    let closed = desktop_sections(&c.state, grouping, list(&c, grouping), Some(&folded));
    assert_eq!(total(&closed), all, "a folded machine's threads still count");
    let keys = unseen(&closed);
    let mut deduped = keys.clone();
    deduped.sort();
    deduped.dedup();
    assert_eq!(keys.len(), deduped.len(), "no thread counted twice");
}

#[test]
fn a_no_worktree_group_names_no_checkout_so_a_thread_keeps_its_own() {
    let mut c = fleet();
    let (fix, other) = (threads::fix(), threads::handshake());
    let machine = fix.target.clone();
    assert_eq!(other.target, machine, "both on the same machine");
    // hird is a git project here; fix works in a linked worktree of it.
    let pid = c.state.project_of(&fix).unwrap().id.clone();
    let p = c.state.projects.iter_mut().find(|p| p.id == pid).unwrap();
    p.repo = Some(hird_core::projects::RepoLocation {
        repo: "/home/dev/hird/.git".into(), relative: ".".into(), checkout: None, root: "/home/dev/hird".into(),
    });
    let s = &mut c.state.threads.get_mut(&fix).unwrap().summary;
    s.repo = Some(hird_protocol::RepoLocation {
        repo: hird_protocol::TargetPath::new("/home/dev/hird/.git"), relative: ".".into(),
        root: hird_protocol::TargetPath::new("/home/dev/hird/.wt/feat"), worktree_name: Some("feat".into()),
    });
    // The other thread reports no git at all: it is listed under "No worktree".
    let s = &mut c.state.threads.get_mut(&other).unwrap().summary;
    s.worktree = None;
    s.git = None;
    s.branch = None;
    s.repo = None;
    let grouping = g(true, true, true);
    let desktop = desktop_sections(&c.state, grouping, list(&c, grouping), None);
    let none = desktop.iter()
        .find(|s| s.kind == SectionKind::Group && !s.id.contains("|b:") && s.action_keys().contains(&other))
        .expect("hird's No worktree group on that machine");
    assert_eq!(drop_on(&c.state, grouping, none, std::slice::from_ref(&fix)), Drop::Nothing, "{}", none.id);
}
