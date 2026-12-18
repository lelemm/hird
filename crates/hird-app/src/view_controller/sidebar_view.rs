use super::*;
use hird_core::attention::Mark;
use hird_core::bulk::{self, BulkKind, Click};
use hird_core::moving::{self, Drop};
use hird_core::sidebar::{Order, RowRight, Section, SectionKind};
use hird_core::sidebar_discovery::{self as discovery, OlderLine};
use hird_core::thread_menu::{self, MenuAction};
use hird_protocol::TargetId;

const MENU_ACTIONS: &[(MenuAction, &str)] = &[
    (MenuAction::CopyId, "copyId"),
    (MenuAction::Rename, "rename"),
    (MenuAction::Fork, "fork"),
    (MenuAction::TakeOver, "takeOver"),
    (MenuAction::Move, "move"),
    (MenuAction::Pin, "pin"),
    (MenuAction::Settle, "settle"),
    (MenuAction::Unsettle, "unsettle"),
    (MenuAction::Unpin, "unpin"),
    (MenuAction::Tags, "tags"),
    (MenuAction::Mute, "mute"),
    (MenuAction::Unmute, "unmute"),
    (MenuAction::ChangeMute, "changeMute"),
    (MenuAction::Dismiss, "dismiss"),
    (MenuAction::ShowAgain, "showAgain"),
    (MenuAction::Archive, "archive"),
    (MenuAction::Unarchive, "unarchive"),
    (MenuAction::Delete, "delete"),
    (MenuAction::Forget, "forgetThread"),
    (MenuAction::KeepOrphan, "keepOrphan"),
    (MenuAction::UndoKeepOrphan, "undoKeepOrphan"),
    (MenuAction::CreatePr, "createPr"),
    (MenuAction::FinishNotice, "finishNotice"),
    (MenuAction::FinishNotify, "finishNotify"),
    (MenuAction::FinishCall, "finishCall"),
    (MenuAction::FinishOff, "finishOff"),
];

pub(super) fn tone(mark: Mark) -> &'static str {
    match mark {
        Mark::NeedsYou => "needsYou",
        Mark::Idle => "idle",
        _ => mark.word(),
    }
}

/// A row's hover detail: why it needs the user, or what its background mark waits on (P439).
pub(super) fn detail(state: &hird_core::state::AppState, key: &ThreadKey, display: &hird_core::attention::ThreadDisplay) -> Option<String> {
    match display.attention {
        Some(a) => Some(a.word().to_owned()),
        None if display.mark == Mark::Background => hird_core::attention::background_tip(state, key),
        None => None,
    }
}

pub(super) fn action(id: &str, label: &str, enabled: bool) -> Value {
    json!({ "id": id, "label": label, "enabled": enabled })
}

fn check(id: &str, label: &str, checked: bool) -> Value {
    json!({ "id": id, "label": label, "enabled": true, "checked": checked })
}

pub(super) fn menu(app: &HirdApp, key: &ThreadKey) -> Vec<Value> {
    thread_menu::thread_menu(&app.client.state, key, app.now()).iter().map(|entry| {
        let Some(item) = entry.item() else { return action("", "", false) };
        menu_item(item)
    }).collect()
}

fn menu_item(item: &thread_menu::MenuItem) -> Value {
    let id = MENU_ACTIONS.iter().find(|(a, _)| *a == item.action).map_or("", |(_, id)| *id);
    let mut v = json!({ "id": id, "label": item.label, "enabled": item.enabled, "detail": item.reason, "danger": item.danger });
    if let Some(on) = item.checked {
        v["checked"] = json!(on);
    }
    if !item.children.is_empty() {
        v["children"] = json!(item.children.iter().map(menu_item).collect::<Vec<_>>());
    }
    v
}

/// The New button's menu (P607): **Thread**, **Dashboard** (docs/19), then **Project** with a
/// child per target.
/// Android displays the children as a group under the Project header.
fn new_menu(app: &HirdApp, stale: bool) -> Vec<Value> {
    use hird_core::sidebar as side;
    let targets = side::new_project_targets(&app.client.state);
    let children: Vec<Value> = targets.iter().map(|t| {
        json!({ "id": t.id(), "label": t.label, "enabled": !stale && t.reason.is_none(), "detail": t.reason })
    }).collect();
    let mut thread = action(side::NEW_THREAD_ID, side::NEW_THREAD_LABEL, !stale && !targets.is_empty());
    thread["trailing"] = json!(app.ui.bindings.label(hird_core::commands::Cmd::NewThread));
    let mut project = json!({ "id": side::NEW_PROJECT_ID, "label": side::NEW_PROJECT_LABEL,
        "enabled": !stale && !targets.is_empty(), "children": children });
    if targets.is_empty() {
        project["detail"] = json!(side::NO_TARGETS);
    }
    let why = crate::dashboard::new_unavailable(&app.client.state);
    let mut dashboard = action(crate::dashboard::NEW_DASHBOARD_ID, crate::dashboard::NEW_DASHBOARD_LABEL, !stale && why.is_none());
    if let Some(why) = why {
        dashboard["detail"] = json!(why);
    }
    vec![thread, dashboard, project]
}

fn sections(app: &HirdApp, map: &AttentionMap) -> std::rc::Rc<Vec<Section>> {
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
        // The desktop search box filters desktops. The chat picker has its own query.
        return std::rc::Rc::new(crate::sidebar::sections_for_query(app, map, app.now(), ""));
    }
    crate::sidebar_cache::window_sections(app, map, app.now())
}

fn search_enabled(app: &HirdApp) -> bool {
    app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops || !hird_core::first_run::is_first_run(&app.client.state)
}

fn hub_find(app: &HirdApp) -> Option<&hird_core::state::FindState> {
    app.client.state.find.as_ref().filter(|f| {
        search_enabled(app) && app.uses_hub_search() && f.query == app.ui.search.trim()
    })
}

pub(crate) mod conversations;

/// Next/previous step through displayed threads once, even if a title also matched.
pub(crate) fn search_order(app: &HirdApp) -> Option<Vec<ThreadKey>> {
    let mut order = hub_find(app)?.results.clone();
    if let Some(section) = conversations::section(app) {
        let mut seen: std::collections::BTreeSet<_> = order.iter().cloned().collect();
        order.extend(section.rows.into_iter().map(|row| row.key).filter(|key| seen.insert(key.clone())));
    }
    Some(order)
}

pub(crate) fn search_deadline(app: &HirdApp) -> Option<Instant> {
    app.client.state.text_find.as_ref()?.deadline
}

pub(crate) fn upkeep_search(app: &mut HirdApp) {
    if app.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops && search_enabled(app) && app.uses_hub_search() {
        app.client.find(&app.ui.search);
        app.client.find_text(&app.ui.search);
        if app.demo.is_some() && (app.client.state.find.as_ref().is_some_and(|f| f.loading)
            || app.client.state.text_find.as_ref().is_some_and(|s| s.targets.values().any(|t| t.loading()))) {
            app.pump_demo();
        }
        if app.client.state.find.is_some() {
            app.ui.list_sel.clear();
        }
    } else if app.client.state.find.is_some() || app.client.state.text_find.is_some() {
        // Every frame comes here: the state is borrowed mutably only to change it (`Tracked`).
        app.client.state.find = None;
        app.client.state.text_find = None;
    }
}

fn search_rows(app: &HirdApp, map: &AttentionMap, find: &hird_core::state::FindState) -> Vec<Value> {
    let state = &app.client.state;
    find.results.iter().filter_map(|key| {
        let summary = state.summary(key)?;
        let display = hird_core::attention::display(state, map, key);
        Some(json!({
            "id": key.address(), "title": summary.title, "right": state.target_name(&key.target),
            "selected": state.selected_thread() == Some(key), "unseen": display.unseen,
            "status": display.mark.word(), "tone": tone(display.mark), "readOnly": display.read_only,
            "detail": detail(state, key, &display), "actions": menu(app, key),
            "copyId": hird_core::thread_menu::copy_id(state, key),
            "badge": pull_requests::badge(state, key),
            "schedule": hird_core::schedules::run_of(state, key),
        }))
    }).collect()
}

#[cfg(test)]
#[test]
fn settled_disclosure_is_folded_searchable_and_has_scoped_actions() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = hird_core::demo::threads::fix();
    app.client.state.view.entry(key.clone()).or_default().settled = true;
    let group_id = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    let snapshot = |app: &HirdApp| {
        view(app, &AttentionMap::compute(&app.client.state), 0)["sections"].as_array().unwrap().iter()
            .find(|s| s["id"] == group_id).unwrap().clone()
    };
    let folded = snapshot(&app);
    assert_eq!(folded["settled"]["open"], false);
    assert!(folded["rows"].as_array().unwrap().iter().all(|r| r["id"].as_str() != Some(key.address().as_str())));
    let archive = folded["settled"]["actions"].as_array().unwrap().iter()
        .find(|a| a["id"].as_str().unwrap().starts_with("section.settledArchive@")).unwrap();
    assert!(matches!(section_action(&mut app, "section.settledArchive", &json!({"sectionId":group_id,"action":archive["id"]})),
        Some(Action::OpenBulkArchive(keys)) if keys == vec![key.clone()]));
    command(&mut app, &ctx, "sidebar.action", &json!({"action":"section.settledToggle","sectionId":group_id})).unwrap();
    let expanded = snapshot(&app);
    assert_eq!(expanded["settled"]["open"], true);
    let row = expanded["rows"].as_array().unwrap().iter().find(|r| r["id"].as_str() == Some(key.address().as_str())).unwrap();
    assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "unsettle"));
    command(&mut app, &ctx, "sidebar.action", &json!({"action":"section.settledToggle","sectionId":group_id})).unwrap();
    let title = app.client.state.summary(&key).unwrap().title.clone();
    command(&mut app, &ctx, "sidebar.search", &json!({"text": title})).unwrap();
    let searched = snapshot(&app);
    assert_eq!(searched["settled"]["open"], true);
    assert!(searched["rows"].as_array().unwrap().iter().any(|r| r["id"].as_str() == Some(key.address().as_str())));
    assert!(!app.ui.settled_open.contains(&group_id));
    command(&mut app, &ctx, "sidebar.action", &json!({"action":"unsettle","ids":[key.address()]})).unwrap();
    assert!(!app.client.state.is_settled(&key));
}

#[cfg(test)]
#[test]
fn bulk_archive_requires_family_capability() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let keys = [hird_core::demo::threads::users(), hird_core::demo::threads::billing()];
    for key in &keys {
        app.client.state.threads.get_mut(key).unwrap().summary.spawned_by = None;
    }
    let ids = keys.iter().map(ThreadKey::address).collect::<Vec<_>>();
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "bulk.archive", "ids": ids })).unwrap();
    let review = app.client.family_archive_review.as_ref().unwrap().dialog(|_| String::new());
    assert_eq!(review.title, "Cannot archive the selected threads");
    assert_eq!(review.confirm, None);
    assert!(review.body().contains("Update the hub"));
    super::dialogs::command(&mut app, "dialog.submit", &json!({ "id": "familyArchiveBlocked" })).unwrap();
    assert!(app.client.family_archive_review.is_none());
    assert!(app.demo.as_ref().unwrap().requests().iter().all(|(_, method, _)|
        method != hird_protocol::methods::names::THREAD_ARCHIVE));
    assert!(keys.iter().all(|key| !app.client.state.summary(key).unwrap().archived));
}

#[cfg(test)]
#[test]
fn project_headings_pin_above_their_machines_and_can_collapse() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = hird_core::demo::threads::fix();
    let snapshot = |app: &HirdApp| view(app, &AttentionMap::compute(&app.client.state), 0);
    let grouped = snapshot(&app);
    let sections = grouped["sections"].as_array().unwrap();
    let project_id = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    let project = sections.iter().position(|s| s["id"] == project_id).unwrap();
    // Project › Machine (cross-machine-projects): the project heading, its machine's group under it.
    let machine_id = hird_core::sidebar::project_fold_key(&app.client.state.project_of(&key).unwrap().key());
    let machine = sections.iter().position(|s| s["id"] == machine_id).unwrap();
    assert!(machine < project);
    assert_eq!(sections[machine]["header"]["label"], "hird");
    assert_eq!(sections[machine]["header"]["projectHeading"], true);
    assert_eq!(sections[machine]["header"]["machineChild"], false);
    assert_eq!(sections[project]["header"]["machineChild"], true);
    assert_eq!(sections[project]["header"]["label"], app.client.state.target_name(&key.target));
    assert!(sections[project]["header"]["machine"].is_null());

    let toggle = |app: &mut HirdApp| command(app, &ctx, "sidebar.action",
        &json!({ "action": "section.toggle", "sectionId": machine_id })).unwrap();
    assert_eq!(sections[machine]["header"]["toggle"]["id"], "section.toggle");
    toggle(&mut app);
    let folded = snapshot(&app);
    let groups = folded["sections"].as_array().unwrap();
    assert!(groups.iter().all(|s| s["id"] != project_id));
    assert_eq!(groups.iter().find(|s| s["id"] == machine_id).unwrap()["collapsed"], true);
    toggle(&mut app);
    assert!(snapshot(&app)["sections"].as_array().unwrap().iter().any(|s| s["id"] == project_id));


    app.ui.grouping.machine = false;
    let ungrouped = snapshot(&app);
    let sections = ungrouped["sections"].as_array().unwrap();
    let project_id = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    assert!(sections.iter().all(|s| s["id"] != machine_id));
    let header = &sections.iter().find(|s| s["id"] == project_id).unwrap()["header"];
    assert_eq!(header["machineChild"], false);
    assert_eq!(header["label"], "hird", "one level: the project alone, its machines together");
}

#[cfg(test)]
#[test]
fn mark_all_read_works_globally_and_per_section_header() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let fix = hird_core::demo::threads::fix();
    let notes = hird_core::demo::threads::notes();
    let worker = hird_core::demo::threads::users();
    let remote_worker = hird_core::demo::threads::billing();
    let snapshot = |app: &HirdApp| view(app, &AttentionMap::compute(&app.client.state), 0);

    // Nothing unread initially.
    assert_eq!(snapshot(&app)["markAllRead"]["enabled"], false);
    assert_eq!(snapshot(&app)["markAllRead"]["count"], 0);

    for key in [&fix, &notes, &worker, &remote_worker] {
        app.client.state.view.entry(key.clone()).or_default().unseen = true;
    }
    let before = snapshot(&app);
    assert_eq!(before["markAllRead"]["enabled"], true);
    assert_eq!(before["markAllRead"]["count"], 4);

    // Pinned holds orchestrator (itself read), whose workers are unread: Pinned's header marks those workers read too.
    let pinned = before["sections"].as_array().unwrap().iter().find(|s| s["id"] == "pinned").unwrap();
    assert!(pinned["header"]["actions"].as_array().unwrap().iter().any(|a| a["id"] == "section.markAllRead"));
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.markAllRead", "sectionId": "pinned" })).unwrap();
    assert!(!app.client.state.is_unseen(&worker), "Pinned header cleared its thread's local unread worker");
    assert!(!app.client.state.is_unseen(&remote_worker), "Pinned header cleared its thread's cross-machine unread worker");
    assert!(app.client.state.is_unseen(&fix), "other sections stay unread");
    assert!(app.client.state.is_unseen(&notes), "other sections stay unread");

    // A collapsed project heading offers Mark all as read and clears only that project's threads.
    let machine_id = hird_core::sidebar::project_fold_key(&app.client.state.project_of(&fix).unwrap().key());
    app.ui.collapsed_groups.insert(machine_id.clone());
    let folded = snapshot(&app);
    let machine = folded["sections"].as_array().unwrap().iter().find(|s| s["id"] == machine_id).unwrap();
    assert!(machine["header"]["actions"].as_array().unwrap().iter().any(|a| a["id"] == "section.markAllRead"));
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.markAllRead", "sectionId": machine_id })).unwrap();
    assert!(!app.client.state.is_unseen(&fix));
    assert!(app.client.state.is_unseen(&notes), "other machine stays unread");

    // Re-mark a worker and clear everything remaining via global Mark all as read.
    app.client.state.view.entry(worker.clone()).or_default().unseen = true;
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "markAllRead" })).unwrap();
    assert!(!app.client.state.is_unseen(&notes));
    assert!(!app.client.state.is_unseen(&worker));
    assert_eq!(snapshot(&app)["markAllRead"]["enabled"], false);
}

#[cfg(test)]
#[test]
fn a_blocked_review_whose_history_is_lost_opens_remove_from_hird() {
    use hird_core::family_archive::{FamilyArchiveReview, FORGET_ACTION, HISTORY_MISSING};
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = hird_core::demo::threads::users();
    let title = app.client.state.summary(&key).unwrap().title.clone();
    let lost = |app: &mut HirdApp| {
        let selection = hird_protocol::ThreadFamilyForecastParams {
            root: key.address(), action: hird_protocol::ThreadFamilyAction::Archive,
        };
        app.client.family_archive_review = Some(FamilyArchiveReview {
            request_id: 1, selection: selection.clone(), root_title: title.clone(), bulk: false,
            result: Some(Ok(hird_protocol::attach::HubThreadFamilyForecastResult {
                selection, members: vec![], digest: None, windows_host_disk_unmeasured: None, legacy_write: None,
                blockers: vec![hird_protocol::ThreadFamilyBlocker {
                    address: key.address(), code: HISTORY_MISSING.into(),
                    detail: "Codex no longer has this conversation's saved history. You can remove it from HIRD.".into(),
                }],
            })),
        });
    };
    // Desktop view projection: a quiet action beside Close.
    lost(&mut app);
    let frame = super::dialogs::view(&app);
    assert_eq!(frame["id"], "familyArchiveBlocked");
    assert!(frame["presentation"]["actions"].as_array().unwrap().iter().any(|a| a["name"] == FORGET_ACTION));
    super::dialogs::command(&mut app, "dialog.action", &json!({ "id": "familyArchiveBlocked", "action": FORGET_ACTION })).unwrap();
    assert!(app.client.family_archive_review.is_none());
    let remove = app.ui.delete.take().expect("the Remove from HIRD confirmation");
    assert_eq!(remove.key, key);
    assert_eq!(remove.title, format!("Remove “{title}” from HIRD?"));
    assert!(remove.harness_label.is_none() && !remove.also_in_harness);
    // Plain Close only closes.
    lost(&mut app);
    super::dialogs::command(&mut app, "dialog.submit", &json!({ "id": "familyArchiveBlocked" })).unwrap();
    assert!(app.client.family_archive_review.is_none() && app.ui.delete.is_none());
    // Android: the form's submit is Remove from HIRD.
    app.ui.platform = hird_core::input::Platform::Android;
    lost(&mut app);
    assert_eq!(super::dialogs::view(&app)["submit"], "Remove from HIRD…");
    super::dialogs::command(&mut app, "dialog.submit", &json!({ "id": "familyArchiveBlocked" })).unwrap();
    assert_eq!(app.ui.delete.as_ref().map(|d| &d.key), Some(&key));
    assert!(app.demo.as_ref().unwrap().requests().iter().all(|(_, method, _)|
        method != hird_protocol::methods::names::THREAD_DELETE));
}

#[cfg(test)]
#[test]
fn project_header_turns_discovery_off_and_on_again() {
    use hird_core::projects::{DISABLE_DISCOVERY, RESUME_DISCOVERY};
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = hird_core::demo::threads::fix();
    let project = app.client.state.project_of(&key).unwrap().id.clone();
    let group = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    let item = |app: &HirdApp| {
        let snapshot = view(app, &AttentionMap::compute(&app.client.state), 0);
        let section = snapshot["sections"].as_array().unwrap().iter().find(|s| s["id"] == group).cloned()?;
        section["header"]["actions"].as_array().unwrap().iter().find(|a| a["id"].as_str().is_some_and(|id| id.starts_with("section.discovery."))).map(|a| a["label"].as_str().unwrap().to_owned())
    };
    assert_eq!(item(&app).as_deref(), Some(DISABLE_DISCOVERY));
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.discovery.disable", "sectionId": group })).unwrap();
    let sent = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter()
        .filter(|(_, method, _)| method == hird_protocol::methods::names::PROJECT_SET_DISCOVERY)
        .map(|(_, _, params)| params["enabled"].as_bool().unwrap()).collect::<Vec<_>>();
    assert_eq!(sent(&app), [false]);
    app.pump_demo();
    assert_eq!(app.client.state.project(&project).unwrap().discovery, Some(false), "project/updated brought the state");
    // The header stays, even if every thread left it, and now offers to resume.
    assert_eq!(item(&app).as_deref(), Some(RESUME_DISCOVERY));
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.discovery.enable", "sectionId": group })).unwrap();
    assert_eq!(sent(&app), [false, true]);
    app.pump_demo();
    assert_eq!(item(&app).as_deref(), Some(DISABLE_DISCOVERY));
    // A hirdd that cannot change it: no item.
    app.client.state.projects.iter_mut().for_each(|p| p.discovery = None);
    assert_eq!(item(&app), None);
}

/// P607: Android gets New's menu — Thread, then Project whose children are the targets
/// (an offline one disabled with why) — and choosing a target opens Create project on it.
#[cfg(test)]
#[test]
fn new_menu_offers_thread_and_project_on_each_target() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let targets = hird_core::sidebar::new_project_targets(&app.client.state);
    let snapshot = view(&app, &AttentionMap::compute(&app.client.state), 0);
    let menu = snapshot["newMenu"].as_array().unwrap();
    assert_eq!((menu[0]["id"].as_str(), menu[0]["label"].as_str()), (Some("new.thread"), Some("Thread")));
    assert_eq!((menu[1]["id"].as_str(), menu[1]["label"].as_str()), (Some("new.dashboard"), Some("Dashboard")));
    assert_eq!((menu[2]["id"].as_str(), menu[2]["label"].as_str()), (Some("new.project"), Some("Project")));
    let children = menu[2]["children"].as_array().unwrap();
    assert_eq!(children.len(), targets.len());
    for (child, t) in children.iter().zip(&targets) {
        assert_eq!(child["id"], t.id());
        assert_eq!(child["label"], t.label);
        assert_eq!(child["enabled"], t.reason.is_none());
        assert_eq!(child["detail"].as_str(), t.reason.as_deref());
    }
    assert_eq!(snapshot["newThread"]["detail"], hird_core::sidebar::NEW_TIP);

    if let Some(off) = targets.iter().find(|t| t.reason.is_some()) {
        command(&mut app, &ctx, "sidebar.action", &json!({ "action": off.id(), "ids": [] })).unwrap();
        assert!(app.ui.create_project.is_none(), "an offline target is not chosen");
    }
    let on = targets.iter().find(|t| t.reason.is_none()).unwrap();
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": on.id(), "ids": [] })).unwrap();
    let d = app.ui.create_project.as_ref().expect("Create project opened");
    assert_eq!((&d.target, d.folder.as_str()), (&on.target, "~"));
    app.ui.create_project = None;
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "new.thread", "ids": [] })).unwrap();
    assert!(matches!(app.client.state.selection, Selection::NewThread(_)));
    // New ▸ Dashboard opens the same composer with the dashboard surface chosen.
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "new.dashboard", "ids": [] })).unwrap();
    let Selection::NewThread(id) = app.client.state.selection else { panic!("a draft") };
    let d = app.client.state.new_threads.iter().find(|d| d.id == id).unwrap();
    assert_eq!(d.surface, Some(hird_protocol::ThreadSurface::Dashboard));
}

#[cfg(test)]
#[test]
fn collapsed_groups_keep_header_actions_and_start_drafts_in_their_checkout() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let key = hird_core::demo::threads::fix();
    let project = app.client.state.project_of(&key).unwrap().id.clone();
    let repo = "/home/dev/hird/.git";
    let main = "/home/dev/hird";
    let linked = "/home/dev/hird-wt/protocol";
    let p = app.client.state.projects.iter_mut().find(|p| p.id == project).unwrap();
    p.repo = Some(hird_core::projects::RepoLocation {
        repo: repo.into(), relative: "src".into(), root: main.into(), checkout: None,
    });
    p.folder = format!("{main}/src");
    app.client.state.threads.get_mut(&key).unwrap().summary.repo = Some(hird_protocol::RepoLocation {
        repo: repo.into(), relative: "src".into(), root: linked.into(), worktree_name: Some("protocol".into()),
    });
    app.ui.grouping.worktree = true;
    let group = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.toggle", "sectionId": group })).unwrap();
    let snapshot = view(&app, &AttentionMap::compute(&app.client.state), 0);
    let section = snapshot["sections"].as_array().unwrap().iter().find(|s| s["id"] == group).unwrap();
    assert_eq!(section["collapsed"], true);
    assert_eq!(section["header"]["toggle"]["id"], "section.toggle");
    assert!(section["header"]["actions"].as_array().unwrap().iter().any(|action| action["id"] == "section.archiveAll"));
    assert!(section["header"]["actions"].as_array().unwrap().iter().any(|action| action["id"] == "section.newThread"));
    app.open(&hird_core::demo::threads::users(), None);
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.newThread", "sectionId": group })).unwrap();
    let Selection::NewThread(id) = app.client.state.selection else { panic!("expected a new draft") };
    let draft_key = DraftRef::New(id).store_key();
    let draft = &app.client.state.new_threads[0];
    assert_eq!(draft.target.as_ref(), Some(&key.target));
    assert_eq!(draft.project.as_deref(), Some(project.as_str()));
    assert_eq!(draft.cwd.as_ref().unwrap().as_str(), format!("{linked}/src"));
    let composer = super::composer::view(&app, &AttentionMap::compute(&app.client.state), None);
    assert_eq!(composer["worktree"]["label"], "protocol", "the sentence says \"in the worktree\" (P608)");
    assert_eq!(composer["sentence"]["join"], "in the worktree");
    for root in [main, linked] {
        super::composer::command(&mut app, "composer.action", &json!({ "key": draft_key, "id": format!("worktree:{root}") })).unwrap();
        assert_eq!(app.client.state.new_threads[0].cwd.as_ref().unwrap().as_str(), format!("{root}/src"));
    }
    app.client.state.new_threads[0].draft.text = "Start from the linked checkout".to_owned();
    super::composer::command(&mut app, "composer.send", &json!({ "key": draft_key })).unwrap();
    let demo = app.demo.as_ref().unwrap();
    let (target, _, params) = demo.requests().into_iter().find(|(_, method, _)| method == "thread/start").unwrap();
    assert_eq!(target.as_ref(), Some(&key.target));
    assert_eq!(params["cwd"], format!("{linked}/src"));
    assert!(params.get("project").is_none());

    let title = app.client.state.summary(&key).unwrap().title.clone();
    command(&mut app, &ctx, "sidebar.search", &json!({ "text": title })).unwrap();
    upkeep_search(&mut app);
    let snapshot = view(&app, &AttentionMap::compute(&app.client.state), 0);
    assert_eq!(snapshot["search"], title);
    assert_eq!(snapshot["searchResults"], true);
    let rail = snapshot["railSections"].as_array().unwrap().iter().find(|s| s["id"] == group).unwrap();
    assert_eq!(rail["collapsed"], true);
    let sections = sections(&app, &AttentionMap::compute(&app.client.state));
    let section = sections.iter().find(|s| s.id == group).unwrap();
    assert!(section.visible_rows().iter().any(|row| row.key == key));
    assert!(app.ui.prefs().collapsed_groups.contains(&group));
    command(&mut app, &ctx, "sidebar.railToggle", &json!({ "sectionId": group })).unwrap();
    assert!(!app.ui.prefs().collapsed_groups.contains(&group));
    assert_eq!(app.ui.search, title);
    app.open(&key, None);
    super::dispatch(&mut app, &ctx, &mut None, "sidebar.new", &Value::Null).unwrap();
    let Selection::NewThread(blank) = app.client.state.selection else { panic!("expected a blank draft") };
    let draft = app.client.state.new_threads.iter().find(|d| d.id == blank).unwrap();
    assert_eq!((&draft.target, &draft.project, &draft.cwd), (&None, &None, &None));
    let composer = super::composer::view(&app, &AttentionMap::compute(&app.client.state), None);
    assert_eq!(composer["project"]["label"], "Choose a project");
    assert!(composer["worktree"].is_null());
    let draft_key = DraftRef::New(blank).store_key();
    super::composer::command(&mut app, "composer.action", &json!({ "key": draft_key, "id": format!("project:{project}") })).unwrap();
    let composer = super::composer::view(&app, &AttentionMap::compute(&app.client.state), None);
    assert_eq!(composer["worktree"]["children"].as_array().unwrap().len(), 2);
}

#[cfg(test)]
#[test]
fn android_sidebar_labels_count_closed_groups_and_keep_their_actions() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let header = |app: &HirdApp, id: &str| {
        view(app, &AttentionMap::compute(&app.client.state), 0)["sections"]
            .as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["header"].clone()
    };

    for (id, label) in [("muted", "Muted"), ("archived", "Archived"), ("pinned", "Pinned")] {
        let map = AttentionMap::compute(&app.client.state);
        let count = sections(&app, &map).iter().find(|s| s.id == id).unwrap().count;
        let toggle = |app: &mut HirdApp| {
            command(app, &ctx, "sidebar.action", &json!({ "action": "section.toggle", "sectionId": id })).unwrap()
        };
        if id == "pinned" {
            assert_eq!(header(&app, id)["label"], label);
            toggle(&mut app);
        }
        let closed = header(&app, id);
        assert_eq!(closed["label"], format!("{label} · {count}"));
        assert_eq!(closed["toggle"]["label"], format!("Expand {label}"));
        if id == "pinned" {
            assert!(closed["actions"].as_array().unwrap().iter()
                .any(|a| a["id"].as_str().is_some_and(|id| id.starts_with("section.archiveAll@"))));
        }
        toggle(&mut app);
        assert_eq!(header(&app, id)["label"], label);
    }

    // A folded project group shows its count once.
    let map = AttentionMap::compute(&app.client.state);
    let group = sections(&app, &map).iter().find(|s| s.kind == SectionKind::Group && s.count > 0 && s.header.is_some()).unwrap().clone();
    let name = group.header.as_ref().unwrap().left.clone();
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.toggle", "sectionId": group.id })).unwrap();
    assert_eq!(header(&app, &group.id)["label"], format!("{name} · {}", group.count));
}

#[cfg(test)]
#[test]
fn android_offline_targets_fold_under_one_heading() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    app.ui.grouping = hird_core::sidebar::Grouping { machine: false, project: true, worktree: false, ..app.ui.grouping };
    let ids = |app: &HirdApp| view(app, &AttentionMap::compute(&app.client.state), 0)["sections"]
        .as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let open = ids(&app);
    let at = open.iter().position(|id| id == hird_core::sidebar::OFFLINE_ID).expect("an Offline heading");
    let offline = view(&app, &AttentionMap::compute(&app.client.state), 0)["sections"][at]["header"].clone();
    assert_eq!(offline["label"], "Offline");
    assert_eq!(offline["plainHeading"], true);
    command(&mut app, &ctx, "sidebar.action", &json!({ "action": "section.toggle", "sectionId": hird_core::sidebar::OFFLINE_ID })).unwrap();
    let folded = ids(&app);
    assert!(folded.len() < open.len(), "its groups fold away");
    let header = &view(&app, &AttentionMap::compute(&app.client.state), 0)["sections"][at]["header"];
    assert!(header["label"].as_str().unwrap().starts_with("Offline · "), "{header}");
}

#[cfg(test)]
#[test]
fn first_run_disables_sidebar_search() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.client.state.threads.clear();
    app.client.state.projects.clear();
    let snapshot = view(&app, &AttentionMap::compute(&app.client.state), 0);
    assert_eq!(snapshot["searchEnabled"], false);
    command(&mut app, &ctx, "sidebar.search", &json!({ "text": "thread" })).unwrap();
    assert!(app.ui.search.is_empty());
}

fn footer(app: &HirdApp, now: i64) -> Value {
    use hird_core::design::usage;
    use hird_core::limits::{self, Segment};
    let palette = app.palette_for(&app.ctx);
    let state = &app.client.state;
    let names = |target: &TargetId| state.target(target).map_or_else(|| target.to_string(), |r| r.entry.name.to_string());
    let panel = limits::panel(&state.rate_limits.accounts, &names, now, app.zone);
    let hex = |c: egui::Color32| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b());
    let mut percentages = Vec::with_capacity(panel.groups.len());
    let accounts: Vec<_> = panel.groups.iter().filter_map(|group| {
        let tightest = group.tightest_bar()?;
        percentages.push(tightest.percent);
        let logo = crate::logos::for_kind(group.kind.as_str());
        let bar_view = |bar: &limits::Bar| json!({
            "label": bar.label, "text": bar.text, "near": bar.near, "percent": bar.percent,
            "segments": bar.segments.map(|segment| match segment {
                Segment::Full => 1.0,
                Segment::Partial => usage::PARTIAL,
                Segment::Empty => 0.0,
            }),
        });
        let colour = crate::limits_ui::colour(group.kind.as_str(), &palette);
        Some(json!({
            "key":group.key, "account":group.account, "sources":group.sources,
            "windows":group.windows.iter().map(|(b,reset)| { let mut v = bar_view(b); v["reset"] = json!(reset); v }).collect::<Vec<_>>(),
            "label": group.kind, "tooltip": group.tooltip, "opacity": if group.stale { usage::STALE } else { 1.0 },
            "bars": group.bars.iter().map(bar_view).collect::<Vec<_>>(), "tightest": bar_view(tightest), "color": hex(colour),
            "logo": logo.map(|(logo, _)| crate::logos::source(logo).0),
            "logoColor": hex(if group.stale { palette.unavailable } else {
                logo.and_then(|(_, colour)| colour).unwrap_or(palette.text)
            }),
        }))
    }).collect();
    let hub = sidebar::hub_footer(state);
    let outdated = hird_core::components::outdated(state, crate::BUILD);
    let actions: Vec<_> = sidebar::footer_actions(outdated, app.demo.is_some()).map(|(action, label, reason)| {
        json!({ "id": action.id(), "label": label, "detail": reason, "opensStory": action == sidebar::FooterAction::Demo })
    }).collect();
    let story = app.demo.as_ref().map(|_| {
        let mut entries = vec![json!({ "type": "header", "label": sidebar::STORY_HEADING })];
        entries.extend(hird_core::demo::Scene::ALL.iter().enumerate().map(|(id, scene)| {
            json!({ "id": format!("demo.scene.{id}"), "label": scene.label(), "command": "shell.scene", "payload": { "id": id } })
        }));
        entries.extend([
            json!({ "type": "gap" }),
            json!({ "id": "demo.stream", "label": sidebar::STORY_STREAM, "command": "shell.stream" }),
            json!({ "id": "demo.unread", "label": sidebar::STORY_UNREAD, "command": "shell.unreadDemo" }),
            json!({ "id": "demo.reset", "label": sidebar::STORY_RESET, "command": "shell.reset" }),
        ]);
        entries
    });
    json!({
        "settings": sidebar::SETTINGS_LABEL,
        "settingsHelp": crate::commander::tip(app, sidebar::SETTINGS_LABEL, hird_core::commands::Cmd::Settings),
        "label": sidebar::STATUS_LABEL,
        "railHelp": hub.rail_help(),
        "pressedColor": hex(palette.pressed),
        "raisedPressedColor": hex(palette.on_raised().pressed),
        "accounts": accounts,
        "priority": limits::footer_parts(&percentages),
        "usageHeading": sidebar::USAGE_HEADING,
        "hubHeading": sidebar::HUB_HEADING,
        "reachable": hub.reachable,
        "hubLabel": hub.label(),
        "counts": hub.counts(),
        "compactCounts": hub.compact_counts().collect::<Vec<_>>(),
        "targets": sidebar::footer_targets(state).collect::<Vec<_>>(),
        "actions": actions, "story": story,
        "captureOpen": app.ui.limits_tip_force.is_some(),
    })
}

#[cfg(test)]
#[test]
fn sidebar_footer_keeps_the_hub_and_projects_each_accounts_tightest_bar() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let now = app.now();
    app.client.rate_limits_shown(now);
    app.pump_demo();

    let snapshot = footer(&app, now);
    assert_eq!(snapshot["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["accounts"][0]["tightest"]["percent"], 100);
    assert_eq!(snapshot["accounts"][0]["bars"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["priority"], json!([
        { "kind": "account", "index": 0 },
        { "kind": "accountText", "index": 0 },
        { "kind": "account", "index": 1 },
        { "kind": "syncCounts" },
    ]));

    app.client.state.rate_limits.accounts.truncate(1);
    let snapshot = footer(&app, now);
    assert_eq!(snapshot["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["priority"].as_array().unwrap().len(), 3);
    assert_eq!(snapshot["reachable"], true);

    app.client.state.rate_limits.accounts.clear();
    app.client.state.hub.attached = false;
    let snapshot = footer(&app, now);
    assert_eq!(snapshot["accounts"], json!([]));
    assert_eq!(snapshot["priority"], json!([{ "kind": "syncCounts" }]));
    assert_eq!(snapshot["label"], sidebar::STATUS_LABEL);
    assert_eq!(snapshot["reachable"], false);
    assert_eq!(snapshot["hubLabel"], "The hub cannot be reached");
    assert!(!snapshot["targets"].as_array().unwrap().is_empty());
}

#[cfg(test)]
#[test]
fn sidebar_footer_update_action_requires_outdated_components() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    let params = json!({ "id": sidebar::FooterAction::Updates.id() });

    command(&mut app, &ctx, "sidebar.footerAction", &params).unwrap();
    assert!(!app.ui.settings);
    app.client.state.hub.outcome = hird_core::state::HelloOutcome::HubOutdated { hub_build: "older".into() };
    let snapshot = footer(&app, app.now());
    assert_eq!(snapshot["actions"][0]["id"], sidebar::FooterAction::Updates.id());
    assert_eq!(snapshot["actions"][1]["id"], sidebar::FooterAction::Demo.id());

    command(&mut app, &ctx, "sidebar.footerAction", &params).unwrap();
    assert!(app.ui.settings);
    assert_eq!(app.ui.settings_page, hird_core::settings::Page::About);
}

#[cfg(test)]
#[test]
fn android_section_menu_cannot_act_on_new_rows_or_invert_a_changed_setting() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let key = hird_core::demo::threads::fix();
    let project = app.client.state.project_of(&key).unwrap().id.clone();
    let group = sidebar::section_of(&app.client.state, app.ui.grouping, &key).unwrap();
    let menu = |app: &HirdApp, id: &str| {
        let view = view(app, &AttentionMap::compute(&app.client.state), 0);
        let section = view["sections"].as_array().unwrap().iter().find(|s| s["id"] == group).unwrap();
        section["header"]["actions"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str())
            .find(|action| action.starts_with(id)).unwrap().to_owned()
    };
    let archive = menu(&app, "section.archiveAll@");
    let discover = menu(&app, "section.discovery.disable@");
    let mut extra = app.client.state.summary(&key).unwrap().clone();
    extra.id = "new-startup-test-row".into();
    app.client.state.upsert_summary(&key.target, extra);
    assert!(section_action(&mut app, "section.archiveAll", &json!({"sectionId": group, "action": archive})).is_none());

    app.client.state.projects.iter_mut().find(|p| p.id == project).unwrap().discovery = Some(false);
    assert!(section_action(&mut app, "section.discovery.disable", &json!({"sectionId": group, "action": discover})).is_none());
    let enable = menu(&app, "section.discovery.enable@");
    assert!(matches!(section_action(&mut app, "section.discovery.enable", &json!({"sectionId": group, "action": enable})),
        Some(Action::ProjectDiscovery(id, true)) if id == project));
}

fn section_revision(state: &hird_core::state::AppState, section: &Section) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    section.id.hash(&mut hash);
    let mut keys = section.action_keys();
    keys.sort_unstable();
    keys.hash(&mut hash);
    let mut settled = section.settled_rows.iter().map(|r| &r.key).collect::<Vec<_>>();
    settled.sort_unstable();
    settled.hash(&mut hash);
    section.header.as_ref().and_then(|h| state.header_discovery(h))
        .map(|(_, enabled, project)| (enabled, project)).hash(&mut hash);
    format!("{:016x}", hash.finish())
}

fn section_action_needs_revision(id: &str) -> bool {
    matches!(id, "section.dismissAll" | "section.archiveAll" | "section.deleteAll" | "section.keepAll"
        | "section.settledArchive" | "section.settledDelete" | "section.muteAll" | "section.discovery.enable" | "section.discovery.disable")
}

pub(super) fn view(app: &HirdApp, map: &AttentionMap, selection_epoch: u64) -> Value {
    let grouping = app.ui.grouping;
    let ordering = app.ui.ordering;
    let state = &app.client.state;
    let now = app.now();
    let find = hub_find(app);
    let sections = sections(app, map);
    let order: Vec<_> = sections
        .iter()
        .flat_map(|s| s.visible_rows().iter().chain(s.settled_rows.iter().filter(|_| crate::sidebar::settled_visible(app,s,&app.ui.search))).map(|r| r.key.clone()))
        .collect();
    let picked = app.ui.list_sel.in_order(&order);
    let stale = app.startup_stale();
    let desktop = app.ui.platform != hird_core::input::Platform::Android;
    let group = |s: &Section, rail: bool| {
        let header = s.header.as_ref().map(|h| {
            let can_toggle = crate::sidebar::can_toggle_section(app, s);
            let metrics = hird_core::row_view::header(s, can_toggle).expect("section header");
            // A folded group's `left` already ends in its count; the name is without it.
            let android_name = &metrics.name;
            let toggle = (rail || metrics.toggles).then(|| {
                let label = match s.kind {
                    SectionKind::DiscoveredProjects => discovery::projects_label(s.count, !s.collapsed),
                    SectionKind::DiscoveredSessions => discovery::session_label(s.count, !s.collapsed),
                    _ => format!("{} {}", if s.collapsed { "Expand" } else { "Collapse" },
                        if desktop || rail { &h.left } else { android_name }),
                };
                json!({ "id": "section.toggle", "label": label, "detail": label, "enabled": !stale })
            });
            let target = crate::sidebar::header_retry_target(state, s);
            let retry = (!stale && h.retry).then(|| target.map(|t| action(&format!("target.retry:{t}"), "Retry", true))).flatten();
            let mut actions = Vec::new();
            if crate::sidebar::offers_new_thread(app, s) {
                actions.push(action("section.newThread", "New Thread", true));
            }
            if h.temporary {
                actions.push(action("section.createProject", "Create project…", h.folder.is_some()));
                actions.push(action("section.dismissAll", "Dismiss all", !s.rows.is_empty()));
                if !s.unseen_keys.is_empty() || !s.rows.is_empty() {
                    actions.push(action("", "", false));
                }
            }
            if !s.unseen_keys.is_empty() {
                actions.push(action("section.markAllRead", hird_core::sidebar::MARK_ALL_READ, true));
            }
            if s.kind == SectionKind::UnplacedWorkers && state.hub.thread_family_delete && !s.rows.is_empty() {
                actions.push(action("section.deleteAll", &format!("Delete all ({})…", s.rows.len()), true));
                actions.push(action("section.keepAll", "Keep all as threads", true));
            }
            let relevant = s.action_keys();
            if matches!(s.kind, SectionKind::Group | SectionKind::Pinned) && !relevant.is_empty() {
                actions.push(action("section.archiveAll", &format!("Archive all ({})…", relevant.len()), true));
                actions.push(action("section.muteAll", "Mute all…", true));
            }
            if desktop {
                if let Some(sessions) = &metrics.sessions {
                    actions.push(action("section.discovered", &sessions.accessible_name, !stale));
                }
            }
            if grouping.show_older && (desktop || !rail) && let Some(scope) = discovery::OlderScope::from_header(state, h) {
                if discovery::older_unsupported(state, &scope) {
                    actions.push(action("section.olderUnsupported", discovery::OLDER_UNSUPPORTED, false));
                } else if let Some(label) = discovery::older_menu_label(state, &scope) {
                    let reason = discovery::older_unavailable(state, &scope);
                    let mut entry = action("section.showOlder", label, reason.is_none());
                    entry["detail"] = json!(reason);
                    actions.push(entry);
                }
            }
            // A user project's thread discovery (P428), last.
            if let Some((label, enabled, _)) = state.header_discovery(h) {
                if !actions.is_empty() {
                    actions.push(action("", "", false));
                }
                let id = if enabled { "section.discovery.enable" } else { "section.discovery.disable" };
                actions.push(action(id, label, true));
            }
            let session_toggle = s.discovery.as_ref().filter(|session| session.count > 0)
                .map(|session| action("section.sessions", &discovery::session_label(session.count, session.revealed), !stale));
            if !desktop {
                actions.extend(session_toggle);
            }
            let label = match s.kind {
                SectionKind::DiscoveredProjects if rail => discovery::STRIP_PROJECTS_LABEL.to_owned(),
                SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions if rail => toggle.as_ref()
                    .and_then(|toggle| toggle["label"].as_str()).unwrap_or(&h.left).to_owned(),
                _ if rail => h.left.clone(),
                _ if !desktop => {
                    if s.collapsed && s.count > 0 { format!("{android_name} · {}", s.count) }
                    else { android_name.clone() }
                }
                _ if metrics.toggles && metrics.folded && metrics.count > 0 => format!("{} · {}", metrics.name, metrics.count),
                _ => metrics.name.clone(),
            };
            let session_toggle = metrics.sessions.map(|sessions| json!({
                "action": action("section.discovered", &sessions.accessible_name, !stale),
                "count": sessions.count, "revealed": sessions.revealed,
            }));
            if stale {
                actions.clear();
            } else if !desktop {
                let revision = section_revision(state, s);
                for action in &mut actions {
                    if let Some(id) = action["id"].as_str().filter(|id| section_action_needs_revision(id)) {
                        action["id"] = json!(format!("{id}@{revision}"));
                    }
                }
            }
            json!({
                "label": label, "projectIcon": (!desktop).then(|| h.icon.as_deref().or(h.project.as_deref()).and_then(|id| super::settings::projects::icon(app, id, 20))).flatten(), "machine": h.machine, "plainHeading": matches!(s.kind, SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions | SectionKind::Offline), "connection": h.connection.as_ref().map(|(_, s)| s),
                "tone": h.connection.as_ref().map(|(mark, _)| tone(*mark)), "temporary": h.temporary,
                "olderDaemon": h.older_daemon, "toggle": toggle, "primary": retry, "actions": actions,
                "inlineHeader": desktop && !rail, "targetLabel": metrics.target, "sessionToggle": session_toggle,
                "machineHeading": matches!(s.kind, SectionKind::Machine(_)),
                "machineChild": desktop && !rail && crate::sidebar::head_depth(app, s) > 0,
                "depth": if desktop && !rail { crate::sidebar::head_depth(app, s) } else { 0 },
                "projectHeading": matches!(s.kind, SectionKind::Project(_)),
                // Grouped by tag: the tag's colour mark and its description.
                "tag": h.tag.as_deref().and_then(|id| state.tag(id)).map(|t| json!({
                    "id": t.id, "color": t.color, "description": t.description,
                })),
            })
        });
        let rows: Vec<_> = s.visible_rows().iter().chain(s.settled_rows.iter().filter(|_| crate::sidebar::settled_visible(app,s,if rail { "" } else { &app.ui.search }))).map(|r| {
            let right = match &r.right {
                RowRight::Age(s) | RowRight::Until(s) => s.clone(),
                RowRight::WorkerFlags(flags) => (*flags).to_owned(),
                RowRight::Machine { name, muted } => if *muted { format!("{name} · muted") } else { name.clone() },
            };
            let line2 = r.line2.as_ref().map(|l| {
                let logo = l.kind.as_deref().and_then(crate::logos::for_kind);
                let color = logo.and_then(|(_, color)| color)
                    .map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
                json!({
                    "provider": l.kind, "logo": logo.map(|(logo, _)| crate::logos::source(logo).0), "logoColor": color,
                    "branch": l.branch, "location": sidebar::history_location(state, &r.key, s), "added": l.added, "modified": l.modified,
                    "deleted": l.deleted, "ahead": l.ahead, "behind": l.behind, "workers": l.workers,
                    "schedule": hird_core::schedules::run_of(state, &r.key),
                    "machine": state.target_name(&r.key.target),
                })
            });
            let display = r.display;
            let provider = state.provider_of(&r.key);
            let logo = if line2.as_ref().is_some_and(|line| line["logo"].is_string()) {
                None
            } else {
                provider.and_then(|p| crate::logos::for_kind(p.kind.as_str()))
            };
            let color = logo.and_then(|(_, color)| color)
                .map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
            let badge = pull_requests::badge(state, &r.key);
            json!({
                "id": r.key.address(), "copyId": (!stale).then(|| hird_core::thread_menu::copy_id(state, &r.key)),
                "title": r.title, "right": right, "status": display.mark.word(),
                "tone": tone(display.mark), "detail": detail(state, &r.key, &display),
                "selected": r.selected, "unseen": display.unseen, "readOnly": display.read_only,
                "muted": r.muted, "settled": state.is_settled(&r.key), "fast": display.fast, "ultrafast": display.ultrafast,
                "finishNotice": state.finish_notice(&r.key).map(|n| n.as_str()),
                "draggable": !stale && moving::can_drag(grouping) && moving::blocked(state, &r.key).is_none(),
                "actions": (!stale).then(|| menu(app, &r.key)), "line2": line2, "badge": badge,
                "providerName": provider.map(|p| &p.display_name),
                // A schedule's run (P627), with or without a git line.
                "schedule": hird_core::schedules::run_of(state, &r.key),
                "logo": logo.map(|(logo, _)| crate::logos::source(logo).0), "logoColor": color,
                // The thread's tags, as dots of their colours (names for the screen reader).
                "tags": state.thread_tags(&r.key).iter().map(|t| json!({ "name": t.name, "color": t.color })).collect::<Vec<_>>(),
            })
        }).collect();
        let drop = if !stale && moving::can_drag(grouping) && s.kind == SectionKind::Group {
            let result = moving::drop_on(state, grouping, s, &picked);
            let allowed = picked.is_empty() || matches!(result, Drop::Move { .. });
            let detail = match result { Drop::Refused(reason) => Some(reason), _ => None };
            Some(json!({ "action": action("section.drop", "Move here", allowed), "detail": detail }))
        } else {
            None
        };
        let sessions = s.discovery.as_ref().filter(|session| session.count > 0).map(|session| json!({
            "action": action("section.sessions", &discovery::session_label(session.count, session.revealed), !stale),
            "captionAt": session.caption_at,
            "caption": discovery::DISCOVERED_CAPTION,
        }));
        let older = (!stale && grouping.show_older).then(|| discovery::older_lines(state, s, if rail { "" } else { &app.ui.search })).flatten()
            .map(|(scope, lines)| lines.into_iter().map(|line| match line {
                OlderLine::Fetch => {
                    let reason = discovery::older_unavailable(state, &scope);
                    json!({"id": "section.olderFetch", "label": discovery::older_fetch_label(state, &scope),
                        "enabled": !stale && reason.is_none(), "detail": reason})
                }
                OlderLine::Status(label, failed) => json!({"id": "status", "title": label,
                    "tone": if failed { "failed" } else { "" }}),
                OlderLine::Result(key, title) => json!({
                    "id": format!("section.olderOpen:{}", key.address()), "label": title, "enabled": true,
                    "secondary": action(&format!("section.olderPin:{}", key.address()), "Pin thread", true),
                }),
            }).collect::<Vec<_>>()).unwrap_or_default();
        let empty_group = !desktop && s.kind == SectionKind::Group && s.count == 0 && !s.collapsed
            && s.discovery.is_none() && older.is_empty()
            && s.header.as_ref().is_some_and(|h| !h.temporary && h.connection.is_none() && !h.retry && !h.older_daemon);
        let settled = (!s.collapsed && !s.settled_rows.is_empty()).then(|| {
            let revision = section_revision(state, s);
            let bulk_id = |id: &str| format!("{id}@{revision}");
            json!({"label": format!("Settled · {}", s.settled_rows.len()),
                "captionAt": s.visible_rows().len(), "open": crate::sidebar::settled_open(app,s, if rail { "" } else { &app.ui.search }),
                "toggle": action("section.settledToggle", "Settled", !stale && app.ui.search.trim().is_empty()),
                "actions": [action(&bulk_id("section.settledArchive"), &format!("Archive all ({})…", s.settled_rows.len()), !stale),
                    json!({"id": bulk_id("section.settledDelete"), "label": format!("Delete all ({})…", s.settled_rows.len()), "enabled": !stale, "danger": true})]})
        });
        json!({ "id": s.id, "header": header, "rows": rows, "collapsed": s.collapsed, "drop": drop,
            "sessions": sessions, "settled": settled, "older": older, "emptyGroup": empty_group })
    };
    let groups: Vec<_> = sections.iter().map(|s| group(s, false)).collect();
    let rail_groups = crate::sidebar::sections_for_query(app, map, now, "").iter()
        .map(|s| group(s, true)).collect::<Vec<_>>();
    let mut bulk = [
        ("bulk.archive", "Archive…", BulkKind::Archive),
        ("bulk.mute", "Mute…", BulkKind::Mute),
        ("bulk.unmute", "Unmute", BulkKind::Unmute),
    ]
    .into_iter()
    .map(|(id, label, kind)| {
        let enabled =
            picked.is_empty() || !bulk::plan(state, &picked, kind, now).eligible.is_empty();
        action(id, label, enabled)
    })
    .collect::<Vec<_>>();
    bulk.push(action("bulk.tags", "Tags…", true));
    if state.hub.thread_family_delete && !picked.is_empty() && picked.iter().all(|key|
        hird_core::worker_family::is_orphan(state, key) && !hird_core::worker_family::kept(state, key))
    {
        bulk.insert(0, action("bulk.delete", "Delete…", true));
        bulk.insert(1, action("bulk.keep", "Keep as threads", true));
    }
    // First in the selection's ⋯ sheet: a new thread to coordinate the picked ones.
    bulk.insert(0, action("bulk.orchestrate", "Orchestrate these agents…", true));
    let mut new_button = action("new", "New", !stale && !state.targets.is_empty());
    new_button["detail"] = json!(hird_core::sidebar::NEW_TIP);
    let unread = hird_core::sidebar::unseen_count(state);
    let mut mark_all_read = action("markAllRead", hird_core::sidebar::MARK_ALL_READ, !stale && unread > 0);
    mark_all_read["count"] = json!(unread);
    let mut view = json!({
        "search": app.ui.search, "searchEnabled": search_enabled(app), "sections": groups, "selectionReset": selection_epoch.to_string(),
        "railSections": rail_groups,
        // Pinned always visible (P610): the first section is drawn as a band above the list.
        "pinnedSticky": ordering.pinned_visible && find.is_none() && sections.first().is_some_and(|s| s.kind == SectionKind::Pinned),
        "conversations": conversations::section(app),
        "searchResults": find.is_some(), "searchRows": find.map(|f| search_rows(app, map, f)),
        "searchStatus": find.map(|f| {
            if f.loading && f.results.is_empty() { "Searching…".to_owned() } else { format!("Title or ID · {}", f.total) }
        }),
        "searchError": find.and_then(|f| f.error.as_deref()),
        "searchMore": find.filter(|f| f.cursor.is_some() && !f.loading).map(|_| action("search.more", "More results", true)),
        "newThread": new_button,
        "markAllRead": mark_all_read,
        "newMenu": new_menu(app, stale),
        "grouping": [
            check("group.project", "Group by project", grouping.project),
            check("group.machine", "Group by machine", grouping.machine),
            check("group.worktree", "Group by worktree", grouping.worktree),
            check("group.tag", "Group by tag", grouping.tag),
            check("group.dismissed", "Show dismissed", grouping.show_dismissed),
            check("group.older", "Show older", grouping.show_older),
        ],
        "ordering": [
            check("order.last", Order::LastMessage.label(), ordering.order == Order::LastMessage),
            check("order.az", Order::AToZ.label(), ordering.order == Order::AToZ),
            check("order.za", Order::ZToA.label(), ordering.order == Order::ZToA),
            check("order.unseen", "Unseen first", ordering.unseen_first),
            check("order.needs", "Needs you first", ordering.needs_first),
            check("order.running", "Show only running", ordering.running_only),
            check("order.pinned", "Pinned always visible", ordering.pinned_visible),
        ],
        "bulkActions": bulk, "footer": footer(app, now),
        "notice": app.client.move_notice.as_ref().map(|n| json!({
            "label": n.text, "actions": [action("move.undo", "Undo", true), action("move.dismiss", "Dismiss", true)],
        })),
    });
    // Threads | Schedules (P627).
    super::schedules::sidebar(app, &mut view);
    super::desktops::sidebar(app, map, &mut view);
    view
}

fn selection(app: &HirdApp, p: &Value) -> Vec<ThreadKey> {
    let ids: std::collections::BTreeSet<_> = p["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if let Some(find) = hub_find(app) {
        return find.results.iter().filter(|key| ids.contains(key.address().as_str())).cloned().collect();
    }
    hird_core::bulk::listed_once(sections(app, &crate::sidebar_cache::attention(app))
        .iter()
        .filter(|section| !section.collapsed)
        .flat_map(|section| { let open = crate::sidebar::settled_visible(app, section, &app.ui.search); section.rows.iter().chain(section.settled_rows.iter().filter(move |_| open)) })
        .filter(|row| ids.contains(row.key.address().as_str()))
        .map(|row| row.key.clone()))
}

pub(super) fn command(
    app: &mut HirdApp,
    ctx: &egui::Context,
    name: &str,
    p: &Value,
) -> Result<(), String> {
    match name {
        "sidebar.footerAction" => {
            if string(p, "id") == sidebar::FooterAction::Updates.id()
                && hird_core::components::outdated(&app.client.state, crate::BUILD) > 0
            {
                app.apply(vec![Action::Settings(true), Action::SettingsPage(hird_core::settings::Page::About)]);
            }
            return Ok(());
        }
        "sidebar.search" => {
            if search_enabled(app) {
                app.ui.search = string(p, "text").to_owned();
            }
            return Ok(());
        }
        "sidebar.conversationsMore" => {
            if hub_find(app).is_some() && app.ui.search == string(p, "query") {
                app.client.find_text_more();
            }
            return Ok(());
        }
        "sidebar.searchMore" => {
            if hub_find(app).is_some_and(|f| !f.loading && f.query == string(p, "query").trim()) {
                app.client.find_more();
            }
            return Ok(());
        }
        "sidebar.railToggle" => {
            let map = AttentionMap::compute(&app.client.state);
            if let Some(section) = crate::sidebar::sections_for_query(app, &map, app.now(), "").into_iter()
                .find(|s| s.id == string(p, "sectionId"))
            {
                crate::sidebar::toggle_section(app, &section);
            }
            return Ok(());
        }
        "sidebar.selection" => {
            app.ui.list_sel.clear();
            if hub_find(app).is_some() {
                return Ok(());
            }
            let rows = selection(app, p);
            for k in &rows {
                app.ui.list_sel.click(&rows, k, Click::Toggle, None);
            }
            return Ok(());
        }
        _ => {}
    }
    if let Some(action) = super::schedules::sidebar_action(string(p, "action")) {
        app.apply(vec![action]);
        return Ok(());
    }
    let offered = string(p, "action");
    let id = offered.split_once('@').map(|(id, _)| id)
        .filter(|id| section_action_needs_revision(id)).unwrap_or(offered);
    let grouping = &mut app.ui.grouping;
    let ordering = &mut app.ui.ordering;
    let action = match id {
        "group.machine" => {
            grouping.toggle(hird_core::sidebar::Level::Machine);
            None
        }
        "group.project" => {
            grouping.toggle(hird_core::sidebar::Level::Project);
            None
        }
        "group.worktree" => {
            grouping.toggle(hird_core::sidebar::Level::Worktree);
            None
        }
        "group.tag" => {
            grouping.toggle(hird_core::sidebar::Level::Tag);
            None
        }
        "group.dismissed" => {
            grouping.show_dismissed = !grouping.show_dismissed;
            None
        }
        "group.older" => {
            grouping.show_older = !grouping.show_older;
            None
        }
        "order.last" => {
            ordering.order = Order::LastMessage;
            None
        }
        "order.az" => {
            ordering.order = Order::AToZ;
            None
        }
        "order.za" => {
            ordering.order = Order::ZToA;
            None
        }
        "order.unseen" => {
            ordering.unseen_first = !ordering.unseen_first;
            None
        }
        "order.needs" => {
            ordering.needs_first = !ordering.needs_first;
            None
        }
        "order.running" => {
            ordering.running_only = !ordering.running_only;
            None
        }
        "order.pinned" => {
            ordering.pinned_visible = !ordering.pinned_visible;
            None
        }
        "bulk.archive" => Some(Action::OpenBulkArchive(selection(app, p))),
        "bulk.orchestrate" => Some(Action::Orchestrate(selection(app, p))),
        "bulk.delete" => Some(Action::OpenBulkDelete(selection(app, p))),
        "bulk.keep" => Some(Action::KeepOrphans(selection(app, p), true)),
        "bulk.mute" => Some(Action::OpenBulkMute(selection(app, p))),
        "bulk.tags" => Some(Action::OpenTags(selection(app, p))),
        "bulk.unmute" => Some(Action::UnmuteMany(selection(app, p))),
        "move.undo" => Some(Action::UndoMove),
        "move.dismiss" => Some(Action::DismissMoveNotice),
        "markAllRead" => {
            let unread = hird_core::sidebar::all_unseen_keys(&app.client.state);
            (!unread.is_empty()).then_some(Action::MarkRead(unread))
        }
        hird_core::sidebar::NEW_THREAD_ID => Some(Action::NewThread),
        crate::dashboard::NEW_DASHBOARD_ID => Some(Action::NewDashboard),
        s if s.starts_with(hird_core::sidebar::NEW_PROJECT_ID) => {
            hird_core::sidebar::new_project_choice(&app.client.state, s).map(Action::NewProject)
        }
        s if s.starts_with("target.retry:") => {
            Some(Action::Retry(TargetId::from(&s["target.retry:".len()..])))
        }
        s if s.starts_with("section.olderOpen:") || s.starts_with("section.olderPin:") =>
            section_action(app, s, p),
        "section.settledToggle" | "section.settledArchive" | "section.settledDelete" | "section.toggle"
        | "section.sessions"
        | "section.olderFetch" | "section.showOlder"
        | "section.drop"
        | "section.newThread"
        | "section.markAllRead"
        | "section.createProject"
        | "section.dismissAll"
        | "section.archiveAll"
        | "section.deleteAll"
        | "section.keepAll"
        | "section.muteAll"
        | "section.discovery.enable" | "section.discovery.disable" => section_action(app, id, p),
        _ => {
            let Some(&(op, _)) = MENU_ACTIONS.iter().find(|(_, menu_id)| *menu_id == id) else {
                return Err(format!("Unavailable preview menu action {id}"));
            };
            let key = if matches!(name, "agents.action" | "sidebar.railAction") {
                key(app, string(p, "id"))
            } else {
                selection(app, p).into_iter().next()
            };
            if let Some(k) = key
                && thread_menu::thread_menu(&app.client.state, &k, app.now())
                    .iter()
                    .flat_map(|entry| entry.choices())
                    .any(|item| item.action == op && item.enabled)
            {
                let mut actions = Vec::new();
                crate::sidebar::run_menu_action(app, ctx, &k, op, &mut actions);
                app.apply(actions);
            }
            None
        }
    };
    if let Some(action) = action {
        app.apply(vec![action]);
    }
    Ok(())
}

fn section_action(app: &mut HirdApp, id: &str, p: &Value) -> Option<Action> {
    if !app.ui.grouping.show_older && (id.starts_with("section.older") || id == "section.showOlder") {
        return None;
    }
    let state = &app.client.state;
    let attention = AttentionMap::compute(state);
    let from_rail = p["rail"] == true;
    let query = if from_rail { "" } else { &app.ui.search };
    let sections = if from_rail {
        crate::sidebar::sections_for_query(app, &attention, app.now(), query)
    } else {
        crate::sidebar::window_sections(app, &attention, app.now())
    };
    let section = sections.into_iter()
        .find(|s| s.id == string(p, "sectionId"))?;
    if app.ui.platform == hird_core::input::Platform::Android && section_action_needs_revision(id)
        && string(p, "action").split_once('@').map(|(_, revision)| revision) != Some(section_revision(state, &section).as_str())
    {
        app.client.notice("This section changed. Open its menu again.");
        return None;
    }
    match id {
        "section.settledToggle" if !section.settled_rows.is_empty() && query.trim().is_empty() => {
            crate::sidebar::toggle_settled(app, &section);
        }
        "section.settledArchive" | "section.settledDelete" if !section.settled_rows.is_empty() => {
            let keys = section.settled_rows.into_iter().map(|r| r.key).collect();
            return Some(if id == "section.settledArchive" { Action::OpenBulkArchive(keys) } else { Action::OpenBulkDelete(keys) });
        }
        "section.sessions" | "section.discovered" if section.discovery.as_ref().is_some_and(|d| d.count > 0) => {
            crate::sidebar::toggle_discovered_sessions(app, &section);
        }
        "section.olderFetch" => {
            let (scope, lines) = discovery::older_lines(state, &section, query)?;
            if lines.iter().any(|line| matches!(line, OlderLine::Fetch)) && discovery::older_unavailable(state, &scope).is_none() {
                app.client.fetch_sidebar_older(scope);
            }
        }
        "section.showOlder" => {
            let scope = discovery::OlderScope::from_header(state, section.header.as_ref()?)?;
            if discovery::older_menu_label(state, &scope).is_some() && discovery::older_unavailable(state, &scope).is_none() {
                app.client.fetch_sidebar_older(scope);
            }
        }
        id if id.starts_with("section.olderOpen:") || id.starts_with("section.olderPin:") => {
            let (command, address) = id.split_once(':')?;
            let (scope, lines) = discovery::older_lines(state, &section, query)?;
            let key = lines.into_iter().find_map(|line| match line {
                OlderLine::Result(key, _) if key.address().as_str() == address => Some(key),
                _ => None,
            })?;
            if app.client.admit_sidebar_older(&scope, &key) {
                if command == "section.olderPin" { app.client.set_pinned(&key, true); }
                else { return Some(Action::Open(key)); }
            }
        }
        "section.newThread" => return crate::sidebar::new_thread_in_section(app, &section),
        "section.markAllRead" if !section.unseen_keys.is_empty() => {
            return Some(Action::MarkRead(section.unseen_keys));
        }
        "section.createProject" => {
            let (target, folder) = section.header?.folder?;
            app.ui.create_project = Some(crate::sidebar::create_project_for(app, &target, &folder));
        }
        "section.dismissAll" if section.header.as_ref().is_some_and(|h| h.temporary) => {
            app.apply(
                section
                    .rows
                    .into_iter()
                    .map(|r| Action::Dismiss(r.key, true))
                    .collect(),
            );
        }
        "section.deleteAll" | "section.keepAll" if section.kind == SectionKind::UnplacedWorkers
            && state.hub.thread_family_delete && !section.rows.is_empty() =>
        {
            let keys = section.rows.into_iter().map(|r| r.key).collect();
            return Some(if id == "section.deleteAll" { Action::OpenBulkDelete(keys) } else { Action::KeepOrphans(keys, true) });
        }
        "section.archiveAll" | "section.muteAll"
            if matches!(section.kind, SectionKind::Group | SectionKind::Pinned)
                && !section.action_keys().is_empty() =>
        {
            let keys = section.action_keys();
            return Some(if id == "section.archiveAll" {
                Action::OpenBulkArchive(keys)
            } else {
                Action::OpenBulkMute(keys)
            });
        }
        "section.discovery.enable" | "section.discovery.disable" => {
            let (_, offered, project) = state.header_discovery(section.header.as_ref()?)?;
            let enabled = id == "section.discovery.enable";
            return (offered == enabled).then_some(Action::ProjectDiscovery(project, enabled));
        }
        "section.toggle" if crate::sidebar::can_toggle_section(app, &section) => {
            crate::sidebar::toggle_section(app, &section);
        }
        "section.drop" => {
            let rows = selection(app, p);
            if let Drop::Move {
                keys,
                to,
                label,
                confirm,
            } = moving::drop_on(state, app.ui.grouping, &section, &rows)
            {
                if confirm {
                    return Some(Action::OpenMove(keys, Some(to)));
                }
                let notice = moving::notice(state, &keys, &label);
                let moves = keys.into_iter().map(|k| (k, to.clone())).collect();
                return Some(Action::Move(moves, Some(notice)));
            }
        }
        _ => {}
    }
    None
}

/// The initial saved view may include hundreds of rows. Refer to each inline provider
/// logo once when crossing JNI; the renderer expands the references before publishing.
pub(super) fn startup_compact(view: &mut Value) {
    let mut sources = Vec::<String>::new();
    let mut intern = |logo: &mut Value| {
        let Value::String(source) = logo else { return };
        let index = sources.iter().position(|candidate| candidate == source).unwrap_or_else(|| {
            sources.push(std::mem::take(source));
            sources.len() - 1
        });
        *logo = json!(index);
    };
    for field in ["sections", "railSections"] {
        for section in view[field].as_array_mut().into_iter().flatten() {
            for row in section["rows"].as_array_mut().into_iter().flatten() {
                if let Some(logo) = row.get_mut("logo") { intern(logo); }
                if let Some(logo) = row.get_mut("line2").and_then(|line| line.get_mut("logo")) {
                    intern(logo);
                }
            }
        }
    }
    if !sources.is_empty() { view["startupLogos"] = json!(sources); }
}

/// Reuse unchanged section objects at the startup handoff. Ordinary frames and older
/// embedders retain the whole sidebar view contract.
pub(super) fn startup_diff(previous: &Value, current: &mut Value) {
    let Some(view) = current.as_object_mut() else { return };
    let mut changes = serde_json::Map::new();
    for field in ["sections", "railSections"] {
        let (Some(old), Some(new)) = (previous[field].as_array(), view.get(field).and_then(Value::as_array)) else { continue };
        let old_ids: Vec<_> = old.iter().map(|s| s["id"].as_str()).collect();
        let new_ids: Vec<_> = new.iter().map(|s| s["id"].as_str()).collect();
        if old_ids.iter().chain(&new_ids).any(Option::is_none) { continue; }
        let old_by_id: std::collections::HashMap<_, _> = old_ids.iter().copied().zip(old).collect();
        let changed: Vec<_> = new.iter().zip(&new_ids)
            .filter(|(section, id)| old_by_id.get(id).copied() != Some(*section))
            .collect();
        let mut patch = json!({ "changed": changed.into_iter().map(|(section, _)| section).collect::<Vec<_>>() });
        if old_ids != new_ids { patch["order"] = json!(new_ids); }
        changes.insert(field.to_owned(), patch);
        view.remove(field);
    }
    if !changes.is_empty() { view.insert("sectionChanges".into(), Value::Object(changes)); }
}
