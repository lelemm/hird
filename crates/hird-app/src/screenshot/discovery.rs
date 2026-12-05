//! Discovery-heavy baseline and review scenes.

use hird_core::attention::AttentionMap;
use hird_core::demo::threads;
use hird_core::design::{Interaction, row, space};
use hird_core::state::{AppState, ViewPref};
use hird_core::{ThreadKey, time};
use hird_protocol::{
    OriginKind, Project, ProjectDiscovery, ProjectKind, ProjectRef, TargetId, ThreadState,
    ThreadSummary,
};

use crate::app::{Menu, STORY_NOW, HirdApp};

pub(super) fn at_min(id: &str) -> bool {
    matches!(
        id,
        "discovery-baseline@control-min"
            | "discovery-baseline@min"
            | "discovery-baseline@min-no-project"
            | "discovery@min"
            | "discovery@min-aggregate-focus"
            | "discovery@min-no-project"
    )
}

pub(super) fn setup(app: &mut HirdApp, id: &str) {
    let focused = threads::fix();
    app.open(&focused, None);
    app.pump_demo();
    app.ui.focus_card = None;
    let state = &mut app.client.state;
    let removed: Vec<_> = state
        .threads
        .keys()
        .filter(|key| **key != focused)
        .cloned()
        .collect();
    for key in removed {
        state.remove_thread(&key);
    }
    state.projects.clear();
    state.view.clear();
    let mut api = project(
        "portal-api",
        "Portal API",
        "/work/portal/api",
        Some(ProjectDiscovery::Enabled),
    );
    if id.starts_with("discovery@long") {
        api.name = "Portal API integration, observability and deployment".into();
    }
    if id == "discovery@long-min-sidebar" {
        app.ui.sidebar.width = hird_core::strip::MIN_WIDTH;
    }
    let paused = project(
        "warehouse",
        "Data warehouse integration and provenance",
        "/work/data/warehouse",
        Some(ProjectDiscovery::Disabled),
    );
    let legacy = project("sdk", "SDK maintenance", "/work/tools/sdk", None);
    let other_target = TargetId::new("gpu-box");
    state.set_projects(&focused.target, vec![api.clone(), paused.clone()]);
    state.set_projects(&other_target, vec![legacy.clone()]);

    let mut own = state.summary(&focused).unwrap().clone();
    own.project = Some(project_ref(&api));
    own.cwd = api.folder.clone();
    own.updated_at = time::timestamp(STORY_NOW - 35);
    state.upsert_summary(&focused.target, own);
    for (n, title) in ["Review API error contracts", "Plan the v2 rollout"]
        .into_iter()
        .enumerate()
    {
        let mut thread = session(
            state,
            &focused.target,
            format!("portal-own-{n}"),
            title,
            api.folder.as_str(),
            85 + n as i64 * 180,
        );
        thread.origin_kind = OriginKind::Hird;
        thread.project = Some(project_ref(&api));
        state.upsert_summary(&focused.target, thread);
    }

    for (n, title) in [
        "Trace a flaky webhook",
        "Record slow endpoint calls",
        "Review retry logs",
        "Check older pagination",
        "Inspect request IDs",
        "Compare auth headers",
        "Collect error responses",
        "Try the replay script",
        "Follow a CI failure",
        "Inspect a local cache",
        "Read the staging logs",
        "Verify a test token",
    ]
    .into_iter()
    .enumerate()
    {
        let key = ThreadKey::new(focused.target.clone(), format!("portal-external-{n}"));
        let mut thread = session(
            state,
            &key.target,
            key.thread.to_string(),
            title,
            api.folder.as_str(),
            12 + n as i64 * 45,
        );
        thread.project = Some(project_ref(&api));
        if n == 1 {
            thread.state = ThreadState::Running;
        }
        if n == 2 {
            state.view.insert(
                key.clone(),
                ViewPref {
                    pinned: true,
                    ..Default::default()
                },
            );
        }
        state.upsert_summary(&key.target, thread);
    }

    let temp_folder = "/work/integration/experiments";
    for (n, title) in [
        "Waiting for migration approval",
        "Check a prototype",
        "Measure file indexing",
        "Compare a scratch patch",
        "Read a test transcript",
    ]
    .into_iter()
    .enumerate()
    {
        let mut thread = session(
            state,
            &focused.target,
            format!("scratch-active-{n}"),
            title,
            temp_folder,
            650 + n as i64 * 110,
        );
        if n == 0 {
            thread.state = ThreadState::NeedsAttention;
        }
        state.upsert_summary(&focused.target, thread);
    }
    if id == "discovery@one-of-forty" {
        for n in 5..40 {
            let thread = session(
                state,
                &focused.target,
                format!("scratch-active-{n}"),
                &format!("Review experiment {n}"),
                temp_folder,
                650 + n * 40,
            );
            state.upsert_summary(&focused.target, thread);
        }
    }
    for (n, (folder, title)) in [
        ("/scratch/indexer", "Read a search trace"),
        ("/scratch/indexer", "Try indexing a fixture"),
        ("/tmp/cli-traces", "Review a CLI trace"),
        ("/work/schemas/samples", "Compare sample schemas"),
    ]
    .into_iter()
    .enumerate()
    {
        let thread = session(
            state,
            &focused.target,
            format!("scratch-idle-{n}"),
            title,
            folder,
            1800 + n as i64 * 300,
        );
        state.upsert_summary(&focused.target, thread);
    }
    for (n, title) in ["Inspect the old SDK index", "Compare SDK exports"]
        .into_iter()
        .enumerate()
    {
        let mut thread = session(
            state,
            &other_target,
            format!("sdk-external-{n}"),
            title,
            legacy.folder.as_str(),
            3600 + n as i64 * 300,
        );
        thread.project = Some(project_ref(&legacy));
        state.upsert_summary(&other_target, thread);
    }
    let mut archived = session(
        state,
        &focused.target,
        "portal-archived".into(),
        "Archived API notes",
        api.folder.as_str(),
        4_000,
    );
    archived.project = Some(project_ref(&api));
    archived.archived = true;
    state.upsert_summary(&focused.target, archived);
    let mut muted = session(
        state,
        &focused.target,
        "portal-muted".into(),
        "Muted API experiment",
        api.folder.as_str(),
        4_100,
    );
    muted.project = Some(project_ref(&api));
    state.view.insert(
        ThreadKey::new(focused.target.clone(), muted.id.clone()),
        ViewPref {
            muted: true,
            ..Default::default()
        },
    );
    state.upsert_summary(&focused.target, muted);

    if matches!(id, "discovery@older" | "discovery@older-error") {
        use hird_core::sidebar_discovery::{Older, OlderScope};
        let older = if id.ends_with("-error") {
            state
                .targets
                .iter_mut()
                .find(|target| target.entry.id == focused.target)
                .unwrap()
                .older_sessions_unsupported = true;
            Older::default()
        } else {
            Older {
                rows: vec![session(
                    state,
                    &focused.target,
                    "old-warehouse-run".into(),
                    "Validate the original import",
                    paused.folder.as_str(),
                    9_000,
                )],
                cursor: Some("next-older-page".into()),
                loaded: true,
                ..Default::default()
            }
        };
        state.sidebar_older.insert(
            OlderScope {
                target: focused.target.clone(),
                folder: paused.folder.to_string(),
            },
            older,
        );
    }
    if id.starts_with("discovery-baseline@control") {
        for record in state.threads.values_mut() {
            record.summary.origin_kind = OriginKind::Hird;
        }
        for project in &mut state.projects {
            project.discovery = None;
        }
    }
    app.ui.sidebar.collapsed = id.ends_with("@strip");
    if id == "discovery-baseline@control-strip" {
        app.ui.sidebar.collapsed = true;
    }
    app.ui.grouping.project = !id.ends_with("no-project");
    match id {
        "discovery@projects" => {
            app.ui.sidebar_discovery.projects_open = true;
            app.ui.sidebar_to_end = true;
        }
        "discovery@strip" => crate::ux_side::request_scroll(&app.ctx, "strip.scroll", 420.0),
        "discovery@min-aggregate-focus" => {
            // The compact project buttons changed the old fixed scroll offset. Let the
            // focused aggregate reveal itself via the normal keyboard-focus scroll path.
            app.ctx.memory_mut(|m|m.request_focus(egui::Id::unique("sidebar.group.discovered-projects")));
            crate::ux_side::set_forced(vec![(
                "sidebar.group.discovered-projects".into(),
                Interaction {
                    focused: true,
                    ..Default::default()
                },
            )]);
        }
        "discovery@ungrouped" => {
            app.ui.grouping.project = false;
            app.ui.grouping.machine = false;
            app.ui.grouping.worktree = false;
        }
        "discovery@paused-menu" => show_section(app, true, |header| header.left == paused.name),
        "discovery@sessions" | "discovery@hover" | "discovery@focus" | "discovery@pressed"
        | "discovery@more" => {
            let attention = AttentionMap::compute(&app.client.state);
            let sections = crate::sidebar::sections_for_query(app, &attention, STORY_NOW, "");
            let section = sections
                .iter()
                .find(|section| {
                    section
                        .header
                        .as_ref()
                        .is_some_and(|header| header.left == api.name)
                })
                .expect("the API fixture has a sidebar section");
            if id.ends_with("@sessions") {
                app.ui
                    .sidebar_discovery
                    .revealed_sections
                    .insert(hird_core::sidebar_discovery::session_key(section));
            } else {
                let state = Interaction {
                    hovered: id.ends_with("@hover") || id.ends_with("@more"),
                    focused: id.ends_with("@focus"),
                    pressed: id.ends_with("@pressed"),
                    ..Default::default()
                };
                let anchor = if id.ends_with("@more") {
                    format!("sidebar.group.{}", section.id)
                } else {
                    format!("sidebar.group.{}.discovered", section.id)
                };
                crate::ux_side::set_forced(vec![(anchor, state)]);
            }
        }
        "discovery-baseline@folders" => show_section(app, false, |header| header.temporary),
        "discovery-baseline@temp-actions" => show_section(app, true, |header| header.temporary),
        "discovery-baseline@paused" => show_section(app, true, |header| header.left == paused.name),
        "discovery-baseline@legacy" => show_section(app, true, |header| header.left == legacy.name),
        _ => {}
    }
}

fn project(id: &str, name: &str, folder: &str, discovery: Option<ProjectDiscovery>) -> Project {
    Project {
        id: id.into(),
        name: name.into(),
        folder: folder.into(),
        repo: None,
        cross_target_key: None,
        created_at: time::timestamp(STORY_NOW - 86_400),
        discovery,
        icon_repo_identity: None,
        folder_missing: None,
    }
}

fn project_ref(project: &Project) -> ProjectRef {
    ProjectRef {
        path: project.folder.clone(),
        display_name: project.name.clone(),
        cross_target_key: None,
        kind: Some(ProjectKind::User),
        id: Some(project.id.clone()),
        repo: None,
    }
}

fn session(
    state: &AppState,
    target: &TargetId,
    id: String,
    title: &str,
    folder: &str,
    age: i64,
) -> ThreadSummary {
    let instance = &state
        .target(target)
        .unwrap()
        .providers
        .first()
        .unwrap()
        .instance;
    serde_json::from_value(serde_json::json!({
        "id": id, "instance": instance, "title": title, "cwd": folder,
        "state": "idle", "control": "mine", "originKind": "interactive",
        "createdAt": time::timestamp(STORY_NOW - age - 900),
        "updatedAt": time::timestamp(STORY_NOW - age)
    }))
    .unwrap()
}

fn show_section(
    app: &mut HirdApp,
    menu: bool,
    matches: impl Fn(&hird_core::sidebar::Header) -> bool,
) {
    let attention = AttentionMap::compute(&app.client.state);
    let sections = crate::sidebar::sections_for_query(app, &attention, STORY_NOW, "");
    let mut y = 0.0;
    for (index, section) in sections.iter().enumerate() {
        if let Some(header) = &section.header {
            if index > 0 {
                y += space::S;
            }
            if matches(header) {
                crate::ux_side::request_scroll(&app.ctx, "sidebar.scroll", y);
                if menu {
                    app.ui.menu = Some(Menu::Header(section.id.clone()));
                }
                return;
            }
            y += row::ONE;
        }
        y += section
            .visible_rows()
            .iter()
            .map(|row| {
                if row.line2.is_some() {
                    row::TWO
                } else {
                    row::ONE
                }
            })
            .sum::<f32>();
    }
    panic!("discovery fixture has no section for this scene");
}
