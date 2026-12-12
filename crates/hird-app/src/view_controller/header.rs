use super::*;
use hird_core::header::{self, Banner, LinkLine, LinkPart, Tone};

fn link(part: &LinkPart) -> Value {
    json!({ "label": part.title, "id": part.key.as_ref().map(ThreadKey::address) })
}

fn label(text: &str) -> Value {
    json!({ "label": text })
}

pub(super) fn fields(app: &HirdApp, map: &AttentionMap) -> Value {
    let state = &app.client.state;
    let Some(key) = selected_thread(app) else {
        let (title, location) = if let Selection::NewThread(id) = state.selection {
            let draft = state.new_threads.iter().find(|d| d.id == id);
            let location = draft.and_then(|d| {
                let target = d.target.as_ref()?;
                let project = state
                    .projects
                    .iter()
                    .find(|p| Some(&p.id) == d.project.as_ref());
                let name = project.map_or("No project yet", |p| p.name.as_str());
                Some(format!("{} · {name}", state.target_name(target)))
            });
            (draft.and_then(hird_core::schedules::draft_title).unwrap_or_else(|| "New thread".to_owned()), location)
        } else {
            (String::new(), None)
        };
        let project = if app.ui.platform == hird_core::input::Platform::Android {
            match state.selection {
                Selection::NewThread(id) => state.new_threads.iter().find(|d|d.id == id).and_then(|d|d.project.as_deref()).and_then(|id|super::settings::projects::icon(app,id,12)),
                _ => None,
            }
        } else { None };
        let location_parts = if project.is_some() {
            if let Selection::NewThread(id) = state.selection {
                state.new_threads.iter().find(|d| d.id == id).and_then(|d| Some(vec![state.target_name(d.target.as_ref()?), state.project(d.project.as_deref()?)?.name.clone()]))
            } else { None }
        } else { None };
        return json!({ "title": title, "location": location, "locationParts": location_parts, "projectIcon":project, "links": [], "banners": [] });
    };
    let Some(h) = header::header(state, map, key) else {
        return json!({});
    };
    let (tag, tone) = h.tag.as_ref().map_or(("", "idle"), |(tag, tone)| {
        let tone = match tone {
            Tone::NeedsYou => "needsYou",
            Tone::Running => "running",
            Tone::Failed => "failed",
            Tone::Neutral => "idle",
        };
        (tag.as_str(), tone)
    });
    let state_line = h.state_line();
    let palette = app.palette_for(&app.ctx);
    let tag_color = state_line.state.as_ref().map(|(_, tone)| {
        let color = match tone {
            Tone::NeedsYou => palette.needs,
            Tone::Running => palette.running,
            Tone::Failed => palette.failed,
            Tone::Neutral => palette.text2,
        };
        format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
    });
    let links = match h.links {
        LinkLine::None => vec![],
        LinkLine::SpawnedBy { parent, target } => vec![
            label("Spawned by"),
            link(&parent),
            label(&format!("on {target}")),
        ],
        LinkLine::Ancestry(parts) => parts
            .iter()
            .enumerate()
            .flat_map(|(i, part)| {
                (i > 0)
                    .then(|| label("/"))
                    .into_iter()
                    .chain(std::iter::once(link(part)))
            })
            .collect(),
        LinkLine::ForkedFrom { source, detail } => {
            vec![label("Forked from"), link(&source), label(&detail)]
        }
    };
    let related = if h.related.is_empty() {
        Vec::new()
    } else {
        std::iter::once(label("Related")).chain(h.related.iter().map(link)).collect()
    };
    let banners = h.banners.iter().map(|banner| match banner {
        Banner::InUseElsewhere { text, take_over } => {
            let fork = json!({ "id": "fork", "label": "Fork to continue here", "enabled": true, "primary": take_over.is_none() });
            let mut actions = vec![fork];
            if let Some(t) = take_over {
                actions.push(json!({ "id": "takeOver", "label": if t.busy { "Taking over…" } else { "Take over" },
                    "enabled": t.enabled, "primary": true, "detail": t.tooltip, "busy": t.busy }));
            }
            let detail = take_over.as_ref().and_then(|t| {
                t.failure.as_ref().map(|why| format!("Not taken over: {why}"))
                    .or_else(|| (!t.enabled && !t.busy).then(|| t.tooltip.clone()))
            });
            let failed = take_over.as_ref().is_some_and(|t| t.failure.is_some());
            json!({ "label": text, "detail": detail, "failed": failed,
                "tone": if failed { "error" } else { "warning" }, "icon": "lock", "actions": actions })
        }
        Banner::Subagent { text, reason, parent } => {
            let actions = parent.as_ref().and_then(|p| p.key.as_ref()).map(|k| {
                sidebar_view::action(&format!("open:{}", k.address()), "Open parent", true)
            }).into_iter().collect::<Vec<_>>();
            json!({ "label": text, "detail": reason, "icon": "info", "tone": "info", "actions": actions })
        }
        Banner::OlderDaemon { text, update_now } => {
            let actions = update_now.as_ref().map(|_| sidebar_view::action("update", "Update now", true)).into_iter().collect::<Vec<_>>();
            json!({ "label": text, "icon": "warning", "tone": "warning", "actions": actions })
        }
        Banner::WorkerFamily(text) => json!({ "label": text, "icon": "info", "tone": "info", "actions": [] }),
        Banner::StoreAway { text } => json!({ "label": text, "icon": "warning", "tone": "warning", "actions": [] }),
    }).collect::<Vec<_>>();
    let mut breadcrumb = h.breadcrumb.clone();
    let project_icon = if app.ui.platform == hird_core::input::Platform::Android {
        state.project_of(key).and_then(|project| {
            // Older target summaries can omit ProjectRef but still resolve by folder.
            // Keep the icon in front of the project, never in front of the branch.
            if state.summary(key).is_some_and(|summary| summary.project.is_none()) {
                breadcrumb.insert(1, project.name.clone());
            }
            super::settings::projects::icon(app, &project.id, 12)
        })
    } else { None };
    json!({
        "title": h.title, "locationParts": breadcrumb, "projectIcon": project_icon, "location": breadcrumb.join(" · "), "hasThread": true, "threadId": key.address(),
        "stateLineRest": state_line.rest,
        "stateLineColor": tag_color,
        "budgetNote": format!(" · {} · ", header::BUDGET_REACHED),
        "budgetContinue": header::BUDGET_CONTINUE,
        "budgetHelp": header::BUDGET_HELP,
        "showEditor": !h.display.read_only, "readOnly": h.display.read_only, "mark": sidebar_view::tone(h.display.mark),
        "fast": h.display.fast, "ultrafast": h.display.ultrafast, "tag": tag, "tagTone": tone, "markTip": h.mark_tip, "links": links, "related": related, "banners": banners, "budget": h.budget.is_some(),
        // Which limit ran out, in words, beside Continue (so it stays readable when the title
        // is cut short); null without an exhausted budget.
        "budgetReason": agents_panel(state, map, key).and_then(|p| p.budget).filter(|b| b.exhausted).and_then(|b| b.reached()),
    })
}

pub(super) fn command(app: &mut HirdApp, p: &Value) {
    let Some(thread) = selected_thread(app)
        .cloned()
        .filter(|k| k.address().as_str() == string(p, "threadId"))
    else {
        return;
    };
    let state = &app.client.state;
    let Some(h) = header::header(state, &AttentionMap::compute(state), &thread) else {
        return;
    };
    let action = match string(p, "id") {
        // `continueBudget` is the agents panel's id for the same action.
        "continue" | "continueBudget" => h.budget.map(Action::ContinueBudget),
        "takeOver" => hird_core::thread_menu::take_over(state, &thread)
            .filter(|t| t.enabled)
            .map(|_| Action::TakeOver(thread)),
        "fork" => Some(Action::OpenFork(thread)),
        "update" => h.banners.into_iter().find_map(|banner| match banner {
            Banner::OlderDaemon { update_now, .. } => update_now.map(Action::UpdateDaemon),
            _ => None,
        }),
        id if id.starts_with("open:") => key(app, &id["open:".len()..]).map(Action::Open),
        _ => None,
    };
    if let Some(action) = action {
        app.apply(vec![action]);
    }
}

#[cfg(test)]
#[test]
fn android_legacy_project_breadcrumb_has_a_slot_before_the_branch() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    let key = app.client.state.threads.keys()
        .find(|key| app.client.state.project_of(key).is_some())
        .expect("demo thread with a project").clone();
    app.client.state.selection = Selection::Thread(key.clone());
    let summary = &mut app.client.state.threads.get_mut(&key).unwrap().summary;
    summary.project = None;
    summary.branch = Some("legacy-branch".into());
    summary.worktree = None;
    let project = app.client.state.project_of(&key).expect("project resolved by folder");
    let name = project.name.clone();
    let map = AttentionMap::compute(&app.client.state);
    let projected = fields(&app, &map);
    assert_eq!(projected["locationParts"][1], json!(name));
    assert_eq!(projected["locationParts"][2], json!("legacy-branch"));
    assert_eq!(projected["projectIcon"]["name"], json!(name));
}
