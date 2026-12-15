//! Schedules for the Android client (P627, docs/14-android.md): the **Threads | Schedules**
//! tabs and the schedule list in the sidebar frame, the schedule part of a draft's composer
//! frame, and their commands. The model is [`hird_core::schedules`], shared with egui.
//!
//! Sidebar frame: `scheduleTabs` (two tabs, one `selected`), `schedulesTab` (the list is
//! shown), and `schedules { sections: [{ id, label, rows }], empty, new }`. A row is
//! `{ id: "schedule.open:<target>\u{1f}<id>", title, right, status, tone, when, branch, note,
//! logo, logoColor, selected }`. Its commands are `sidebar.action` with `action` = `tab.threads`,
//! `tab.schedules`, the row's id, or `schedule.new`.
//!
//! Composer frame of a schedule draft: `schedule { lead, days (a menu), at, hour, minute,
//! clock, zone, runModes, title, titlePlaceholder, status, statusTone, actions, runsLabel,
//! runs, skipped }`; its commands are `composer.action` with `scheduleDays:1,2,3`,
//! `scheduleDay:3`, `scheduleRun:new|same`, `scheduleRunNow`, `schedulePause`,
//! `scheduleDelete`, `scheduleOpenRun:<thread address>`, and `composer.scheduleTime
//! { hour, minute }` (the system time picker), `composer.scheduleTitle { text }`.

use serde_json::{Value, json};

use hird_core::schedules::{self as sched, FormStatus, ScheduleKey, ScheduleMark, SidebarTab};
use hird_protocol::{ScheduleId, ScheduleRunMode, ScheduleRunOutcome, TargetId};

use super::sidebar_view::action;
use crate::app::{Action, HirdApp};

const SEP: char = '\u{1f}';

fn row_id(key: &ScheduleKey) -> String {
    format!("schedule.open:{}{SEP}{}", key.target, key.id)
}

fn parse_row(id: &str) -> Option<ScheduleKey> {
    let (target, schedule) = id.strip_prefix("schedule.open:")?.split_once(SEP)?;
    Some(ScheduleKey { target: TargetId::new(target), id: ScheduleId::new(schedule) })
}

/// The sidebar frame's part: the tabs, and the list while the Schedules tab is chosen.
pub(super) fn sidebar(app: &HirdApp, view: &mut Value) {
    let tab = app.ui.sidebar_tab;
    view["scheduleTabs"] = json!([
        { "id": "tab.threads", "label": sched::THREADS, "selected": tab == SidebarTab::Threads },
        { "id": "tab.schedules", "label": sched::SCHEDULES, "selected": tab == SidebarTab::Schedules },
        { "id": "tab.desktops", "label": "Desktops", "selected": tab == SidebarTab::Desktops },
    ]);
    view["schedulesTab"] = json!(tab == SidebarTab::Schedules);
    if tab != SidebarTab::Schedules {
        return;
    }
    let state = &app.client.state;
    let open = app.client.open_schedule_key();
    let sections: Vec<Value> = sched::sections(state, &app.ui.search, app.now(), open.as_ref()).into_iter().map(|s| {
        let label = if state.targets.len() > 1 { format!("{} · {}", s.left, s.machine) } else { s.left.clone() };
        let rows: Vec<Value> = s.rows.iter().map(|r| {
            let logo = r.kind.as_deref().and_then(crate::logos::for_kind);
            let color = logo.and_then(|(_, c)| c).map(|c| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b()));
            let (status, tone) = match r.mark {
                ScheduleMark::Clock => ("scheduled", ""),
                ScheduleMark::Paused => ("paused", "warning"),
                ScheduleMark::Failed => ("failed", "failed"),
            };
            json!({
                "id": row_id(&r.key), "title": r.title, "right": r.right, "status": status, "tone": tone,
                "when": r.when, "branch": r.branch, "note": r.note, "selected": r.selected,
                "logo": logo.map(|(l, _)| crate::logos::source(l).0), "logoColor": color,
            })
        }).collect();
        json!({ "id": s.id, "label": label, "rows": rows })
    }).collect();
    let can_new = state.targets.iter().any(|t| sched::supported(state, &t.entry.id));
    view["schedules"] = json!({
        "sections": sections,
        "empty": sched::EMPTY,
        "new": action("schedule.new", sched::NEW_SCHEDULE, can_new),
    });
}

/// `sidebar.action` ids of this tab; `None` when `id` is not one.
pub(super) fn sidebar_action(id: &str) -> Option<Action> {
    match id {
        "tab.threads" => Some(Action::SidebarTab(SidebarTab::Threads)),
        "tab.desktops" => Some(Action::SidebarTab(SidebarTab::Desktops)),
        "tab.schedules" => Some(Action::SidebarTab(SidebarTab::Schedules)),
        "schedule.new" => Some(Action::NewSchedule),
        _ => parse_row(id).map(Action::OpenSchedule),
    }
}

/// The schedule part of a schedule draft's composer frame.
pub(super) fn draft(app: &HirdApp, id: u64, v: &mut Value) {
    let state = &app.client.state;
    let Some(d) = state.new_threads.iter().find(|d| d.id == id) else { return };
    let Some(form) = d.schedule.as_ref() else { return };
    // The zone its hour is in: the saved schedule's, else the hub's (a new one).
    let zone_name = sched::form_zone(state, form).unwrap_or_default();
    let zone = state.hub.effective_time_zone.as_deref().and_then(hird_core::time::Zone::named).unwrap_or_else(crate::app::host_zone);
    let header = sched::header(state, d, zone);
    let days = {
        let mut children: Vec<Value> = sched::DAY_SETS.iter().map(|(label, set)| {
            let ids = set.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            json!({ "id": format!("scheduleDays:{ids}"), "label": label, "enabled": true, "checked": form.days == *set })
        }).collect();
        children.extend((1..=7u8).map(|day| json!({
            "id": format!("scheduleDay:{day}"), "label": sched::day_name(day), "enabled": true, "checked": form.days.contains(&day),
        })));
        json!({ "id": "scheduleDays", "label": sched::days_selector(&form.days), "enabled": true, "children": children })
    };
    let run_modes: Vec<Value> = sched::RUN_MODES.iter().map(|(mode, label)| json!({
        "id": format!("scheduleRun:{}", if *mode == ScheduleRunMode::SameThread { "same" } else { "new" }),
        "label": label, "enabled": true, "checked": form.run_mode == *mode,
    })).collect();
    let (status, tone) = match &form.status {
        FormStatus::Failed(why) => (Some(why.clone()), "failed"),
        FormStatus::Saving => (Some("Saving…".to_owned()), ""),
        FormStatus::Editing => (header.next.clone(), ""),
    };
    let mut actions = Vec::new();
    if header.run_now {
        actions.push(action("scheduleRunNow", "Run now", true));
    }
    if let Some(word) = header.pause {
        actions.push(action("schedulePause", word, true));
    }
    if header.delete {
        let mut delete = action("scheduleDelete", "Delete", true);
        delete["danger"] = json!(true);
        actions.push(delete);
    }
    let key = sched::key_of(d);
    let now = app.now();
    let runs: Vec<Value> = key.as_ref().map(|k| sched::runs(state, k)).unwrap_or_default().into_iter().take(20).map(|k| {
        let s = state.summary(&k);
        json!({
            "id": format!("scheduleOpenRun:{}", k.address()),
            "label": s.map_or_else(String::new, |s| s.title.clone()),
            "detail": s.and_then(|s| hird_core::time::secs(&s.updated_at)).map(|t| hird_core::time::short_age(now - t)),
            "enabled": true,
        })
    }).collect();
    let skipped: Vec<String> = key.as_ref().and_then(|k| sched::find(state, k)).map(|s| s.runs.iter().take(5)
        .filter(|r| r.outcome != ScheduleRunOutcome::Started)
        .map(|r| {
            let at = hird_core::time::secs(&r.at).map_or_else(|| r.at.to_string(), |t| hird_core::time::moment_in(t, zone));
            let what = if r.outcome == ScheduleRunOutcome::Skipped { "skipped" } else { "failed" };
            r.message.as_ref().map_or_else(|| format!("{at} · {what}"), |m| format!("{at} · {what}: {m}"))
        }).collect()).unwrap_or_default();
    // The *when* kind (P627): days and an hour, or a forge event where the target reads them.
    let kinds = sched::when_kinds(state, d.target.as_ref());
    let kind_id = form.forge.as_ref().map_or_else(|| "weekly".to_owned(), ToString::to_string);
    let lead = match &form.forge {
        None => "Every".to_owned(),
        Some(e) => sched::FORGE_EVENTS.iter().find(|(x, _)| x == e).map_or_else(|| e.to_string(), |(_, w)| (*w).to_owned()),
    };
    let kind = (kinds.len() > 1).then(|| json!({
        "id": "scheduleKind", "label": lead, "enabled": true,
        "children": kinds.iter().map(|(id, label)| json!({ "id": format!("scheduleKind:{id}"), "label": label, "enabled": true, "checked": *id == kind_id })).collect::<Vec<_>>(),
    }));
    v["schedule"] = json!({
        "lead": lead, "kind": kind, "forge": form.forge.as_ref().map(ToString::to_string),
        "branch": (form.forge == Some(hird_protocol::ForgeEventKind::ChecksFailed)).then(|| form.branch.clone()),
        "branchPlaceholder": "branch",
        "days": days, "at": "at",
        "hour": form.hour, "minute": form.minute, "clock": form.clock(), "zone": zone_name,
        "runModes": run_modes,
        "title": form.title, "titlePlaceholder": "Title (the prompt's first line when empty)",
        "status": status, "statusTone": tone,
        "actions": actions,
        "runsLabel": key.as_ref().map(|_| format!("Runs · {}", runs.len())),
        "runs": runs, "skipped": skipped,
    });
    v["sentence"]["lead"] = json!(sched::LEAD);
    let blocked = sched::blocked(state, d);
    let saving = form.status == FormStatus::Saving;
    v["hint"] = json!(blocked);
    v["submitReady"] = json!(blocked.is_none() && !saving);
    v["send"] = action("send", if saving { "Saving…" } else { sched::SAVE }, blocked.is_none() && !saving);
    v["sendNow"] = Value::Null;
    v["placeholder"] = json!("The prompt each run sends…");
}

fn form(app: &mut HirdApp, id: u64) -> Option<&mut sched::ScheduleForm> {
    let f = app.client.state.new_threads.iter_mut().find(|d| d.id == id)?.schedule.as_mut()?;
    if matches!(f.status, FormStatus::Failed(_)) {
        f.status = FormStatus::Editing;
    }
    Some(f)
}

/// A schedule draft's own composer commands. `None`: not one of them.
pub(super) fn command(app: &mut HirdApp, draft: u64, name: &str, p: &Value) -> Option<Result<(), String>> {
    app.client.state.new_threads.iter().find(|d| d.id == draft)?.schedule.as_ref()?;
    let id = p["id"].as_str().unwrap_or("");
    match name {
        "composer.scheduleTime" => {
            let (h, m) = (p["hour"].as_u64(), p["minute"].as_u64());
            let (Some(h), Some(m)) = (h.and_then(|h| u8::try_from(h).ok()), m.and_then(|m| u8::try_from(m).ok())) else {
                return Some(Err("hour and minute are required".into()));
            };
            if h > 23 || m > 59 {
                return Some(Err("not a time of day".into()));
            }
            if let Some(f) = form(app, draft) {
                f.hour = h;
                f.minute = m;
            }
            Some(Ok(()))
        }
        "composer.scheduleBranch" => {
            let text: String = p["text"].as_str().unwrap_or("").chars().take(200).collect();
            if let Some(f) = form(app, draft) {
                f.branch = text;
            }
            Some(Ok(()))
        }
        "composer.scheduleTitle" => {
            let text: String = p["text"].as_str().unwrap_or("").chars().take(120).collect();
            if let Some(f) = form(app, draft) {
                f.title = text;
            }
            Some(Ok(()))
        }
        "composer.action" if id.starts_with("schedule") => {
            let key = app.client.state.new_threads.iter().find(|d| d.id == draft).and_then(sched::key_of);
            if let Some(kind) = id.strip_prefix("scheduleKind:") {
                if let Some(f) = form(app, draft) {
                    sched::set_kind(f, kind);
                }
            } else if let Some(days) = id.strip_prefix("scheduleDays:") {
                let set: Vec<u8> = days.split(',').filter_map(|d| d.parse().ok()).filter(|d| (1..=7).contains(d)).collect();
                if let Some(f) = form(app, draft) && !set.is_empty() {
                    f.days = set;
                }
            } else if let Some(day) = id.strip_prefix("scheduleDay:").and_then(|d| d.parse::<u8>().ok()) {
                if let Some(f) = form(app, draft) {
                    f.toggle_day(day);
                }
            } else if let Some(mode) = id.strip_prefix("scheduleRun:") {
                if let Some(f) = form(app, draft) {
                    f.run_mode = if mode == "same" { ScheduleRunMode::SameThread } else { ScheduleRunMode::NewThread };
                }
            } else if let Some(thread) = id.strip_prefix("scheduleOpenRun:") {
                if let Some(k) = super::key(app, thread) {
                    app.apply(vec![Action::Open(k)]);
                }
            } else if let Some(key) = key {
                let paused = sched::find(&app.client.state, &key).is_some_and(|s| s.paused);
                let action = match id {
                    "scheduleRunNow" => Action::RunScheduleNow(key),
                    "schedulePause" => Action::PauseSchedule(key, !paused),
                    "scheduleDelete" => Action::DeleteSchedule(key),
                    _ => return Some(Err(format!("Unavailable schedule action {id}"))),
                };
                app.apply(vec![action]);
            }
            Some(Ok(()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Android frames (P627): the tabs, New in the Schedules tab, the draft's *when* with
    /// the system time picker's command, Save, and the saved schedule in the list.
    #[test]
    fn the_android_frames_switch_tabs_and_save_a_schedule() {
        use hird_core::attention::AttentionMap;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let devbox = TargetId::new("devbox");
        if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == devbox) {
            t.entry.state.daemon = serde_json::from_value(json!({ "build": "demo", "older": false, "schemaHashMatches": true, "schedules": true })).ok();
        }
        app.client.state.hub.effective_time_zone = Some("America/Sao_Paulo".into());
        let sidebar = |app: &HirdApp| super::super::sidebar_view::view(app, &AttentionMap::compute(&app.client.state), 0);
        let v = sidebar(&app);
        assert_eq!(v["scheduleTabs"][0]["selected"], true);
        assert_eq!(v["schedulesTab"], false);
        assert!(v["schedules"].is_null(), "the list only in its tab");
        super::super::sidebar_view::command(&mut app, &ctx, "sidebar.action", &json!({ "action": "tab.schedules" })).unwrap();
        let v = sidebar(&app);
        assert_eq!((v["schedulesTab"].clone(), v["scheduleTabs"][1]["selected"].clone()), (json!(true), json!(true)));
        assert_eq!(v["schedules"]["empty"], sched::EMPTY);
        assert_eq!(v["schedules"]["new"]["enabled"], true);
        // New in this tab starts a schedule draft.
        super::super::dispatch(&mut app, &ctx, &mut None, "sidebar.new", &Value::Null).unwrap();
        let id = match app.client.state.selection { hird_core::state::Selection::NewThread(id) => id, _ => panic!("a draft") };
        assert!(app.client.state.new_threads.iter().find(|d| d.id == id).unwrap().schedule.is_some());
        let project = app.client.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
        app.client.set_draft_project(id, &project);
        app.client.state.new_threads.iter_mut().find(|d| d.id == id).unwrap().draft.text = "Check the nightly build".into();
        let key = hird_core::attachments::DraftRef::New(id).store_key();
        let composer = |app: &HirdApp| super::super::composer::view(app, &AttentionMap::compute(&app.client.state), None);
        let v = composer(&app);
        assert_eq!(v["schedule"]["days"]["label"], "weekday");
        assert_eq!(v["schedule"]["clock"], "08:00");
        assert_eq!(v["schedule"]["zone"], "America/Sao_Paulo");
        assert_eq!(v["sentence"]["lead"], sched::LEAD);
        assert_eq!(v["send"]["label"], sched::SAVE);
        assert!(v["sendNow"].is_null());
        // The system time picker answers with the hour and minute; a day is ticked.
        let cmd = |app: &mut HirdApp, name: &str, p: Value| super::super::composer::command(app, name, &p).unwrap();
        cmd(&mut app, "composer.scheduleTime", json!({ "key": key, "hour": 7, "minute": 45 }));
        cmd(&mut app, "composer.action", json!({ "key": key, "id": "scheduleDays:6,7" }));
        cmd(&mut app, "composer.action", json!({ "key": key, "id": "scheduleDay:1" }));
        cmd(&mut app, "composer.action", json!({ "key": key, "id": "scheduleRun:same" }));
        let v = composer(&app);
        assert_eq!(v["schedule"]["clock"], "07:45");
        assert_eq!(v["schedule"]["days"]["label"], "Mon, Sat, Sun");
        assert_eq!(v["schedule"]["runModes"][1]["checked"], true);
        assert!(super::super::composer::command(&mut app, "composer.scheduleTime", &json!({ "key": key, "hour": 24, "minute": 0 })).is_err());
        // Save.
        cmd(&mut app, "composer.send", json!({ "key": key }));
        app.pump_demo();
        let saved = app.client.state.schedules.get(&devbox).and_then(|l| l.first()).cloned().expect("saved");
        assert!(matches!(&saved.draft.when, hird_protocol::ScheduleWhen::Weekly(w) if w.days == [1, 6, 7] && (w.hour, w.minute) == (7, 45)));
        let v = composer(&app);
        assert_eq!(v["schedule"]["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect::<Vec<_>>(),
            ["scheduleRunNow", "schedulePause", "scheduleDelete"]);
        let list = sidebar(&app);
        let row = &list["schedules"]["sections"][0]["rows"][0];
        assert_eq!((row["title"].clone(), row["when"].clone(), row["selected"].clone()), (json!("Check the nightly build"), json!("Mon, Sat, Sun 07:45"), json!(true)));
        // Opening a row opens its draft.
        super::super::sidebar_view::command(&mut app, &ctx, "sidebar.action", &json!({ "action": row["id"] })).unwrap();
        assert_eq!(app.client.open_schedule_key().map(|k| k.id), Some(saved.id));
    }

    #[test]
    fn a_row_id_round_trips() {
        let key = ScheduleKey { target: TargetId::new("devbox"), id: ScheduleId::new("sch-1") };
        assert_eq!(parse_row(&row_id(&key)), Some(key));
        assert_eq!(parse_row("schedule.open:devbox"), None);
    }
}
