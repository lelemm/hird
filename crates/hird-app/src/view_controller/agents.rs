use super::*;
use hird_core::agents::{self, AgentRow, DockEntry, Flow, PanelMode, Relation};

fn row_id(row: &AgentRow) -> String {
    row.key.as_ref().map_or_else(
        || {
            format!(
                "peer:{}:{}:{}",
                row.target,
                row.provider.as_deref().unwrap_or_default(),
                row.title
            )
        },
        |key| key.address().to_string(),
    )
}

pub(super) fn row(app: &HirdApp, row: &AgentRow, now: i64) -> Value {
    let git = row.git.as_ref().map(|git| {
        let changes = [
            (git.added, "+"), (git.modified, "~"), (git.deleted, "−"),
        ].into_iter().filter(|(n, _)| *n > 0).map(|(n, icon)| format!("{icon}{n}")).collect::<Vec<_>>().join(" ");
        json!({
            "branch": git.branch, "changes": changes,
            "added": git.added, "modified": git.modified, "deleted": git.deleted,
            "ahead": git.ahead, "behind": git.behind,
        })
    });
    let logo = row.kind.as_deref().and_then(crate::logos::for_kind);
    let logo_color = logo
        .and_then(|(_, color)| color)
        .map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
    let link = row.open_key();
    let badge = link.and_then(|key| pull_requests::badge(&app.client.state, key));
    let actions = link.map_or_else(Vec::new, |key| sidebar_view::menu(app, key));
    let pill_corner = agents::pill_corner(row);
    json!({
        "id": row_id(row), "copyId": link.map(|key| hird_core::thread_menu::copy_id(&app.client.state, key)),
        "title": row.title, "canOpen": link.is_some(), "self": row.is_self, "provider": row.provider,
        "model": row.model, "target": row.target, "origin": row.origin, "subagent": row.subagent,
        "lastAction": row.last_action, "activity": row.activity, "age": row.activity_age(now), "mark": sidebar_view::tone(row.display.mark),
        "markGlyph": hird_core::design::icon::mark_glyph(row.display.mark),
        "markLabel": row.display.mark.word(), "attention": row.display.attention.map(|a| a.word()),
        "pillCorner": pill_corner.map(|(icon, _)| icon), "pillCornerAlert": pill_corner.is_some_and(|(_, alert)| alert),
        "markTip": link.filter(|_| row.display.mark == hird_core::attention::Mark::Background).and_then(|key| hird_core::attention::background_tip(&app.client.state, key)),
        "unseen": row.display.unseen, "pillUnseen": agents::pill_unseen(&app.client.state, row), "finished": row.finished, "readOnly": row.display.read_only,
        "fast": row.display.fast, "ultrafast": row.display.ultrafast, "git": git, "actions": actions,
        "logo": logo.map(|(logo, _)| crate::logos::source(logo).0), "logoColor": logo_color, "badge": badge,
        "flowGlyph": row.flow.map(Flow::glyph),
        "flow": row.flow.map(|flow| match flow { Flow::Sending => "sending", Flow::Receiving => "receiving" }),
    })
}

fn docked_section(list: &[&AgentRow], heading: impl Into<String>) -> Value {
    let mut rows = Vec::new();
    let mut folded = Vec::new();
    let mut fold_label = None;
    let mut fold_disclosure = None;
    for entry in agents::docked_entries(list) {
        match entry {
            DockEntry::Row(r) => rows.push(row_id(r)),
            DockEntry::Fold { rows, word } => {
                fold_label = Some(agents::fold_label(rows.len(), word));
                fold_disclosure = Some(json!({
                    "closed": agents::fold_label(rows.len(), "inactive"),
                    "open": agents::SHOW_FEWER,
                }));
                folded.extend(rows.into_iter().map(row_id));
            }
        }
    }
    json!({
        "rowIds": rows, "foldIds": folded, "foldLabel": fold_label,
        "foldDisclosure": fold_disclosure, "heading": heading.into(),
    })
}

pub(super) fn view(app: &HirdApp, map: &AttentionMap, ctx: Option<&egui::Context>) -> Value {
    let Some(thread) = selected_thread(app) else {
        return json!({ "visible": false });
    };
    let Some(panel) = agents::context_panel(&app.client.state, map, thread) else {
        return json!({ "visible": false, "threadId": thread.address() });
    };
    let now = app.now();
    let docked = app.ui.panel == PanelMode::Docked;
    let card_groups = agents::card_groups(&panel);
    if let Some(ctx) = ctx {
        if docked {
            crate::agents_ui::schedule_activity_ages(ctx, app, panel.all().chain(&panel.siblings), now);
        } else {
            crate::agents_ui::schedule_activity_ages(ctx, app, card_groups.iter().flat_map(|(_, rows)| rows.iter().copied()), now);
        }
    }
    let docked_clusters = agents::docked_clusters(&panel);
    let groups: Vec<_> = agents::clusters(&panel)
        .iter()
        .map(|cluster| {
            let (id, count) = match cluster.relation {
                Relation::SpawnedBy => ("spawnedBy", cluster.rows.len()),
                Relation::Workers => ("workers", panel.direct_workers),
                Relation::InContact => ("contacts", cluster.rows.len()),
            };
            let docked_rows = docked_clusters.iter().find(|c| c.relation == cluster.relation)
                .map_or(&[][..], |c| c.rows.as_slice());
            let docked_count = if cluster.relation == Relation::Workers { count } else { docked_rows.len() };
            json!({
                "id": id, "label": cluster.relation.heading(), "glyph": cluster.relation.glyph(), "count": count,
                "rows": cluster.rows.iter().map(|r| row(app, r, now)).collect::<Vec<_>>(),
                "docked": docked_section(docked_rows, agents::section_heading(cluster.relation, docked_count)),
            })
        })
        .collect();
    let pills: Vec<_> = (agents::PILL_LIMIT_MIN..=app.ui.pill_limit).map(|cap| {
        let pill = agents::pill(&panel, cap);
        let height = agents::pill_height(&pill) + agents::budget_extra(&panel).0;
        let first_hidden = agents::clusters(&panel)
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| !pill.shows(r))
            .map(row_id);
        let more = (pill.more.hidden > 0).then(|| json!({
            "title": agents::MORE_TITLE, "count": agents::more_count(&pill.more),
            "activity": agents::more_activity(&pill.more), "label": agents::more_label(&pill.more),
            "height": agents::more_height(&pill.more),
            "attention": pill.more.needs_you > 0,
        }));
        json!({
            "fromHeight": agents::pill_min_viewport(cap), "height": height,
            "fitHeight": height + hird_core::design::space::S,
            "rowIds": pill.clusters.iter().flat_map(|g| g.rows.iter()).map(|r| row_id(r)).collect::<Vec<_>>(),
            "more": more, "firstHiddenId": first_hidden,
        })
    }).collect();
    let totals = agents::RailTotals::new(&panel);
    let android_pills: Vec<_> = if app.ui.platform == hird_core::input::Platform::Android {
        (agents::PILL_LIMIT_MIN..=app.ui.pill_limit).map(|cap| {
        let pill = agents::activity_pill(&panel, cap);
        let first_hidden = agents::clusters(&panel).into_iter().flat_map(|group| group.rows)
            .find(|row| agents::activity_pill_row(row) && !pill.shows(row))
            .map(row_id);
        json!({
            "rowIds": pill.clusters.iter().flat_map(|group| group.rows.iter()).map(|row| row_id(row)).collect::<Vec<_>>(),
            // Keep Android's activity filter for shortcuts. An existing overflow
            // represents everyone without an icon, including read completions.
            "cap": cap, "hidden": if pill.more.hidden > 0 { totals.total - pill.icons() } else { 0 },
            "running": pill.more.running, "summary": totals.description(pill.more.alive),
            "alive": pill.more.alive, "needsYou": pill.more.needs_you, "unseen": pill.more.unseen,
            "firstHiddenId": first_hidden,
        })
        }).collect()
    } else { Vec::new() };
    let android_pill = android_pills.last();
    let compact = agents::compact_trigger(&panel);
    let spawned_by = hird_core::row_view::spawned_by(&panel);
    let budget = panel.budget.as_ref().map(|b| {
        if let (Some(ctx), Some(secs)) = (ctx, b.next_change(now)) {
            ctx.request_repaint_after(std::time::Duration::from_secs(secs));
        }
        // Both limits (P352); the duration's right-click menu sets or extends the time limit.
        let menu = b.time_menu(now);
        json!({
            "id": b.root, "text": b.text(now), "turns": b.turns_text(), "time": b.time_text(now),
            "exhausted": b.exhausted, "reached": b.reached(),
            "ranOut": b.ran_out().map(|r| match r { agents::RanOut::Turns => "turns", agents::RanOut::Time => "time", agents::RanOut::Unknown => "unknown" }),
            "action": b.exhausted.then(|| sidebar_view::action("continueBudget", "Continue", true)),
            "timeMenu": {
                "title": menu.title, "unavailable": menu.unavailable,
                "choices": menu.choices.iter().enumerate().map(|(i, c)| json!({
                    "index": i, "label": c.label, "detail": c.detail, "remove": c.wall_clock_secs.is_none(),
                })).collect::<Vec<_>>(),
                "customDefault": 2,
            },
        })
    });
    let can_mark_read_card = card_groups.iter().flat_map(|(_, rows)| rows).any(|r| r.display.unseen && r.key.is_some());
    let card_groups: Vec<_> = card_groups.into_iter().map(|(label, rows)| {
        json!({ "label": label, "rowIds": rows.into_iter().map(row_id).collect::<Vec<_>>() })
    }).collect();
    let siblings = agents::sibling_rows(&panel);
    json!({
        "visible": true,
        "telemetry": crate::agents_ui::telemetry_view(app,thread),
        "planning": crate::planning::composer(app,thread),
        "threadId": thread.address(), "mode": match app.ui.panel {
            PanelMode::Docked => "docked", PanelMode::Card => "card", PanelMode::Pill => "pill",
        },
        "openAtOverflow": app.ui.card_to_hidden,
        "pillPosition": app.ui.pill_position,
        "canDock": !docked, "canUndock": docked, "canMarkRead": panel.all().chain(&panel.siblings).any(|r| r.display.unseen && r.key.is_some()),
        "groups": groups, "budget": budget,
        "spawnedBy": { "text": spawned_by.text, "link": spawned_by.link, "id": spawned_by.key.as_ref().map(ThreadKey::address), "root": spawned_by.root },
        "root": panel.root.as_ref().map(|(title, key)| json!({
            "title": title, "id": key.as_ref().map(ThreadKey::address), "canOpen": key.is_some(),
        })),
        "labels": { "dock": agents::DOCK, "undock": agents::UNDOCK, "undockTip": agents::UNDOCK_TIP,
            "move": agents::MOVE, "markRead": agents::MARK_READ, "siblings": agents::SIBLINGS,
            "showFewer": agents::SHOW_FEWER },
        "cardGroups": card_groups, "canMarkReadCard": can_mark_read_card,
        "siblings": siblings.iter().map(|r| row(app, r, now)).collect::<Vec<_>>(),
        "siblingsDocked": docked_section(&siblings, agents::SIBLINGS),
        "aliveTotal": totals.alive, "runningTotal": totals.running, "railTotal": totals.total,
        "condensedSummary": totals.description(totals.alive),
        "pills": pills, "pill": android_pill, "activityPills": android_pills, "pillLimit": app.ui.pill_limit, "compact": compact, "title": agents::RELATED_AGENTS,
        "budgetPill": panel.budget.as_ref().is_some_and(|b| b.exhausted).then_some(json!({
            "glyph": hird_core::design::icon::PAUSED, "tip": agents::BUDGET_PILL_TIP,
        })),
    })
}

#[test]
fn android_siblings_fold_preserves_the_card_and_pill() {
    use hird_core::demo::{Scene, threads};

    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    if let Some(hub) = &app.demo {
        hub.play(Scene::ManyAgents);
        hub.drain();
    }
    app.pump_demo();
    app.open(&threads::billing(), None);
    app.client.state.apply_view(&json!({ "threads": [
        { "target": "local", "threadId": "t-many-cx01", "unseen": true },
    ] }));
    let data = view(&app, &AttentionMap::compute(&app.client.state), None);
    let ids = |value: &Value| value.as_array().unwrap().clone();
    let card = ids(&data["cardGroups"][0]["rowIds"]);
    let visible = ids(&data["siblingsDocked"]["rowIds"]);
    let folded = ids(&data["siblingsDocked"]["foldIds"]);
    let running = json!("local/t-many-cx00");
    let unseen = json!("local/t-many-cx01");
    assert_eq!(data["cardGroups"][0]["label"], agents::SIBLINGS);
    assert!(visible.contains(&running));
    assert!(visible.contains(&unseen));
    assert!(folded.len() >= agents::DOCK_FOLD_MIN);
    assert_eq!(data["siblingsDocked"]["foldDisclosure"], json!({
        "closed": format!("Show {} inactive agents", folded.len()), "open": agents::SHOW_FEWER,
    }));
    assert_eq!(card, [visible, folded].concat(), "the fold keeps the card's order");
    assert!(!ids(&data["pill"]["rowIds"]).contains(&running), "siblings are not pill rows");
}

#[test]
fn floating_worker_limit_projects_adaptive_android_variants() {
    use hird_core::demo::{Scene, threads};
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    if let Some(hub) = &app.demo {
        hub.play(Scene::ManyAgents);
        hub.drain();
    }
    app.pump_demo();
    app.open(&threads::orchestrator(), None);
    app.ui.pill_limit = 6;
    let data = view(&app, &AttentionMap::compute(&app.client.state), None);
    let variants = data["activityPills"].as_array().unwrap();
    assert_eq!(variants.len(), 6);
    assert_eq!(data["railTotal"], 30);
    assert_eq!(variants[2]["hidden"], 27);
    assert_eq!(variants[2]["alive"].as_u64().unwrap() + 3, data["aliveTotal"].as_u64().unwrap());
    assert!(variants[2]["running"].as_u64().unwrap() > 0);
    for (i, variant) in variants.iter().enumerate() {
        assert_eq!(variant["cap"], i + 1);
        assert!(variant["rowIds"].as_array().unwrap().len() <= i + 1);
    }
    assert_eq!(&data["pill"], variants.last().unwrap());
    app.ui.pill_limit = 1;
    let data = view(&app, &AttentionMap::compute(&app.client.state), None);
    assert_eq!(data["activityPills"].as_array().unwrap().len(), 1);
    assert!(data["pill"]["rowIds"].as_array().unwrap().len() <= 1);
}

#[test]
fn android_failed_agent_read_state_changes_the_serialized_rail() {
    use hird_core::demo::threads;
    use hird_core::state::ViewPatch;
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    app.open(&threads::orchestrator(), None);
    let key = threads::billing();
    // Exercise the read-state rule independently of the configurable shortcut cap.
    app.ui.pill_limit = agents::PILL_MAX;
    let id = json!(key.address().to_string());
    app.client.state.threads.get_mut(&key).unwrap().summary.state = hird_protocol::ThreadState::Failed;
    for unread in [true, false, true] {
        app.client.set_view(&key, ViewPatch { unseen: Some(unread), ..Default::default() });
        let data = view(&app, &AttentionMap::compute(&app.client.state), None);
        assert_eq!(data["pill"]["rowIds"].as_array().unwrap().contains(&id), unread);
        let worker = data["groups"].as_array().unwrap().iter()
            .flat_map(|group| group["rows"].as_array().unwrap())
            .find(|row| row["id"] == id).unwrap();
        assert_eq!(worker["mark"], "failed");
        assert_eq!(worker["unseen"], unread);
    }
}

#[cfg(test)]
mod budget_tests {
    //! The budget line in the Android view (P352): both limits, which ran out, the time-limit menu.
    use super::*;
    use hird_core::demo::{Scene, threads};

    fn app(ctx: &egui::Context, scene: Scene) -> HirdApp {
        let mut app = crate::app::tests::demo_app(ctx);
        app.clock = crate::app::Clock::Story { base: app.now(), frozen: true };
        app.open(&threads::orchestrator(), None);
        if let Some(hub) = app.demo.clone() {
            hub.play(scene);
            hub.drain();
        }
        app.pump_demo();
        app
    }

    fn budget(app: &HirdApp) -> Value {
        view(app, &AttentionMap::compute(&app.client.state), None)["budget"].clone()
    }

    #[test]
    fn the_view_says_both_limits_and_which_ran_out() {
        let ctx = egui::Context::default();
        let app = app(&ctx, Scene::BudgetOutOfTime);
        let b = budget(&app);
        assert_eq!(b["turns"], "41 of 100 agent turns");
        assert_eq!(b["time"], "14 h since you acted (limit 12 h)");
        assert_eq!(b["reached"], "Paused: 12 h without you");
        assert_eq!(b["ranOut"], "time");
        assert_eq!(b["action"]["id"], "continueBudget");
        assert_eq!(b["timeMenu"]["title"], "Extend time limit…");
        assert_eq!(b["timeMenu"]["unavailable"], Value::Null);
        let labels: Vec<_> = b["timeMenu"]["choices"].as_array().unwrap().iter().map(|c| c["label"].as_str().unwrap().to_owned()).collect();
        assert_eq!(labels, ["+1 h", "+4 h", "+12 h", "+24 h", "Remove time limit"]);

        let app = self::app(&ctx, Scene::BudgetReached);
        let b = budget(&app);
        assert_eq!(b["reached"], "100 of 100 turns used");
        assert_eq!(b["ranOut"], "turns");
        assert_eq!(b["time"], "1 h since you acted · no time limit");
        assert_eq!(b["timeMenu"]["title"], "Set time limit…");
        assert!(b["timeMenu"]["unavailable"].is_string(), "this target's hirdd does not advertise budgetTimeLimit");
    }

    #[test]
    fn the_header_says_why_the_budget_stopped() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx, Scene::BudgetOutOfTime);
        let header = super::super::header::fields(&app, &AttentionMap::compute(&app.client.state));
        assert_eq!(header["budgetReason"], "Paused: 12 h without you");
        let root = threads::orchestrator().address().to_string();
        crate::view_controller::dispatch(&mut app, &ctx, &mut None, "agents.continue", &json!({ "id": root })).unwrap();
        app.pump_demo();
        let header = super::super::header::fields(&app, &AttentionMap::compute(&app.client.state));
        assert!(header["budgetReason"].is_null(), "nothing ran out any more");
    }

    #[test]
    fn the_menu_sets_extends_and_removes_the_limit() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx, Scene::BudgetOutOfTime);
        let root = threads::orchestrator().address().to_string();
        // +4 h from the 14 h already passed frees it.
        crate::view_controller::dispatch(&mut app, &ctx, &mut None, "agents.timeLimit", &json!({ "id": root, "choice": 1 })).unwrap();
        app.pump_demo();
        let b = budget(&app);
        assert_eq!(b["time"], "14 h since you acted (limit 18 h)");
        assert_eq!(b["exhausted"], false);
        // Any number of hours.
        crate::view_controller::dispatch(&mut app, &ctx, &mut None, "agents.timeLimit", &json!({ "id": root, "hours": 7 })).unwrap();
        app.pump_demo();
        assert_eq!(budget(&app)["time"], "14 h since you acted (limit 25 h)");
        // Nonsense is ignored: another root, no hours, too many.
        for payload in [json!({ "id": "local/other", "choice": 0 }), json!({ "id": root, "hours": 0 }), json!({ "id": root, "hours": 1_000_000 }), json!({ "id": root })] {
            crate::view_controller::dispatch(&mut app, &ctx, &mut None, "agents.timeLimit", &payload).unwrap();
            app.pump_demo();
            assert_eq!(budget(&app)["time"], "14 h since you acted (limit 25 h)", "{payload}");
        }
        // Remove (the last choice).
        crate::view_controller::dispatch(&mut app, &ctx, &mut None, "agents.timeLimit", &json!({ "id": root, "choice": 4 })).unwrap();
        app.pump_demo();
        assert_eq!(budget(&app)["time"], "14 h since you acted · no time limit");
    }
}
