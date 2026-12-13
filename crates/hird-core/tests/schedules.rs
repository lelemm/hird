//! Schedules (P627) against the demo hub: the Schedules tab's list, a schedule draft that
//! saves instead of starting a thread, the never-ask refusal (N37), and Run now / Pause /
//! Delete.

mod common;

use common::{boot, settle};
use hird_core::schedules::{self as sched, FormStatus, ScheduleKey, ScheduleMark};
use hird_protocol::{ScheduleRunMode, ScheduleWhen, TargetId};

fn enable(c: &mut hird_core::client::Client, target: &TargetId, on: bool) {
    let t = c.state.targets.iter_mut().find(|t| &t.entry.id == target).unwrap();
    t.entry.state.daemon = Some(serde_json::from_value(serde_json::json!({
        "build": "demo", "older": false, "schemaHashMatches": true, "worktrees": true, "schedules": on
    })).unwrap());
    c.state.hub.effective_time_zone = Some("America/Sao_Paulo".into());
}

/// A schedule draft on devbox's `hird` project with a prompt.
fn draft(c: &mut hird_core::client::Client, hub: &hird_core::demo::DemoHub) -> u64 {
    let devbox = TargetId::new("devbox");
    let project = c.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
    let d = c.new_schedule();
    c.set_draft_project(d, &project);
    settle(c, hub);
    let x = c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap();
    x.draft.text = "Triage the failing checks on main\nand open a fix.".into();
    d
}

fn sent(hub: &hird_core::demo::DemoHub, method: &str) -> usize {
    hub.requests().iter().filter(|(_, m, _)| m == method).count()
}

#[test]
fn a_schedule_draft_saves_a_schedule_and_starts_no_thread() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), None);
    let threads = c.state.threads.len();

    // Enter, or the primary button, goes through the ordinary path: it saves.
    assert!(!c.start_thread(d), "no thread is started");
    assert_eq!(c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.as_ref().unwrap().status, FormStatus::Saving);
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "thread/start"), 0);
    assert_eq!(sent(&hub, "schedule/save"), 1);
    let saved = hub.requests().into_iter().find(|(_, m, _)| m == "schedule/save").unwrap().2;
    let wire = &saved["draft"];
    assert_eq!(wire["when"], serde_json::json!({ "type": "weekly", "days": [1, 2, 3, 4, 5], "hour": 8, "minute": 0, "timeZone": "America/Sao_Paulo" }));
    assert_eq!(wire["prompt"], "Triage the failing checks on main\nand open a fix.");
    assert_eq!(wire["title"], "Triage the failing checks on main", "the first line when untitled");
    assert_eq!(wire["runMode"], "newThread");
    assert_eq!(c.state.threads.len(), threads);

    let form = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert_eq!(form.status, FormStatus::Editing);
    let key = ScheduleKey { target: devbox.clone(), id: form.id.clone().expect("saved: the draft now edits it") };
    assert_eq!(c.open_schedule_key(), Some(key.clone()));

    // The list: grouped under the project, drawn like a thread row.
    let secs = sched::sections(&c.state, "", common::NOW, Some(&key));
    assert_eq!(secs.len(), 1);
    assert_eq!(secs[0].left, "hird");
    let row = &secs[0].rows[0];
    assert_eq!((row.title.as_str(), row.when.as_str(), row.right.as_str(), row.mark, row.selected),
        ("Triage the failing checks on main", "Weekdays 08:00", "in 1h", ScheduleMark::Clock, true));
    assert!(sched::sections(&c.state, "nothing like it", common::NOW, None).is_empty(), "search filters it");
    assert_eq!(sched::sections(&c.state, "weekdays", common::NOW, None).len(), 1);

    // Saved again with another *when* and the same thread each run: replaced, not added.
    {
        let f = c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().schedule.as_mut().unwrap();
        f.days = vec![6, 7];
        f.run_mode = ScheduleRunMode::SameThread;
    }
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(c.state.schedules[&devbox].len(), 1);
    let s = sched::find(&c.state, &key).unwrap();
    assert_eq!(s.draft.run_mode, ScheduleRunMode::SameThread);
    assert!(matches!(&s.draft.when, ScheduleWhen::Weekly(w) if w.days == [6, 7]));
}

#[test]
fn a_never_ask_mode_cannot_be_saved_in_a_schedule() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    let instance = sched::instance_of(&c.state, &x).unwrap();
    let never = c.state.target(&devbox).unwrap().provider(&instance).unwrap().modes.iter()
        .find(|m| m.never_asks()).expect("the demo's instance has a never-ask mode").id.clone();
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().mode = Some(never.clone());
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::NEVER_ASK));
    assert!(!c.save_schedule(d), "refused before anything is sent");
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save"), 0);
    assert_eq!(c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.as_ref().unwrap().status,
        FormStatus::Failed(sched::NEVER_ASK.to_owned()));
}

#[test]
fn run_now_pause_and_delete_act_on_the_target() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    c.save_schedule(d);
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();

    c.run_schedule_now(&key);
    settle(&mut c, &hub);
    assert!(sched::find(&c.state, &key).unwrap().runs[0].manual);

    c.pause_schedule(&key, true);
    settle(&mut c, &hub);
    let s = sched::find(&c.state, &key).unwrap();
    assert!(s.paused);
    let row = &sched::sections(&c.state, "", common::NOW, None)[0].rows[0];
    assert_eq!((row.mark, row.right.as_str()), (ScheduleMark::Paused, "Paused"));
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::header(&c.state, &x, hird_core::time::Zone::new(0)).pause, Some("Resume"));

    c.delete_schedule(&key);
    settle(&mut c, &hub);
    assert!(sched::find(&c.state, &key).is_none());
    assert!(c.state.new_threads.iter().all(|x| x.id != d), "its open draft closes");
}

#[test]
fn an_older_hirdd_offers_no_schedules_and_is_not_asked() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, false);
    let d = draft(&mut c, &hub);
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::UNSUPPORTED));
    assert!(!c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save") + sent(&hub, "schedule/list"), 0);
}

#[test]
fn a_saved_schedule_opens_as_its_draft_and_a_notification_updates_the_list() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    c.save_schedule(d);
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();
    // Closed, then opened from the list: the same sentence, prompt and *when*.
    c.state.new_threads.retain(|x| x.id != d);
    let again = c.open_schedule(&key).unwrap();
    let x = c.state.new_threads.iter().find(|x| x.id == again).unwrap().clone();
    assert_eq!(x.draft.text, "Triage the failing checks on main\nand open a fix.");
    assert_eq!(x.target.as_ref(), Some(&devbox));
    assert_eq!(c.state.project(x.project.as_deref().unwrap()).unwrap().name, "hird");
    assert_eq!(x.schedule.as_ref().unwrap().days, vec![1, 2, 3, 4, 5]);
    assert_eq!(c.open_schedule(&key), Some(again), "opening it again reuses the draft");
}

/// Only the prompt's text is saved: a draft with attachments says so and sends nothing.
#[test]
fn attachments_cannot_be_saved_in_a_schedule() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().draft.attachments.push(hird_core::demo::DemoHub::chip(1, "log.txt", Some("text/plain"), true));
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::NO_ATTACHMENTS));
    assert!(!c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save"), 0);
}

/// An uncertain save keeps its operation id only for what it sent: a draft edited since is
/// not sent under it (the target would answer the old save), but after it settles, as a new
/// operation on the schedule it saved.
#[test]
fn an_edit_after_an_uncertain_save_is_not_sent_under_its_operation_id() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    hub.lose_next_answer();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert!(matches!(&f.status, FormStatus::Failed(why) if why.starts_with("Could not confirm")), "{:?}", f.status);
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().draft.text = "Triage the failing checks on release".into();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let saves: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "schedule/save").map(|(_, _, p)| p).collect();
    assert_eq!(saves.len(), 3, "{saves:?}");
    assert_eq!(saves[1]["opId"], saves[0]["opId"], "the uncertain save is settled under its own id");
    assert_eq!(saves[1]["draft"], saves[0]["draft"], "with exactly what it sent");
    assert_ne!(saves[2]["opId"], saves[0]["opId"], "the edit is a new operation");
    assert_eq!(saves[2]["draft"]["prompt"], "Triage the failing checks on release");
    let key = c.open_schedule_key().unwrap();
    assert_eq!(saves[2]["id"], serde_json::json!(key.id), "on the schedule the first save made");
    assert_eq!(sched::find(&c.state, &key).unwrap().draft.prompt, "Triage the failing checks on release");
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert_eq!(f.status, FormStatus::Editing);
    assert!(f.op.is_none() && f.sent.is_none());
}

/// Plan Mode is not saved in a schedule: a schedule draft does not offer it, and one with it on
/// says so and sends nothing.
#[test]
fn plan_mode_is_not_offered_or_saved_in_a_schedule() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    assert!(!c.draft_plan_supported(d), "a schedule draft does not offer Plan");
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().plan_mode = true;
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::NO_PLAN));
    assert!(!c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save"), 0);
    // It can still be turned off.
    c.toggle_draft_plan(d);
    assert!(!c.state.new_threads.iter().find(|x| x.id == d).unwrap().plan_mode);
}

/// With no mode chosen, a schedule saves the mode the draft shows: its project's default tier's
/// (P628), as an ordinary start sends it, not the harness default.
#[test]
fn a_schedule_saves_its_projects_default_tier_mode() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    let project = c.state.new_threads.iter().find(|x| x.id == d).unwrap().project.clone().unwrap();
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().mode = None;
    for tier in [hird_protocol::ProjectDefaultTier::Ask, hird_protocol::ProjectDefaultTier::Auto] {
        c.state.projects.iter_mut().find(|p| p.id == project).unwrap().default_tier = Some(tier.clone());
        let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
        let shown = hird_core::project_defaults::draft_mode(&c.state, &x);
        assert!(shown.is_some(), "the demo's provider has a mode of the tier {tier:?}");
        assert_eq!(sched::wire_draft(&c.state, &x).unwrap().mode, shown, "{tier:?}");
    }
}

/// A schedule's hour stays in the zone it was saved with: after the hub's zone changes, an
/// edit of its prompt saves the same zone, not the hub's new one.
#[test]
fn an_edit_keeps_the_saved_time_zone() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();
    c.state.hub.effective_time_zone = Some("America/New_York".into());
    // Reopened from the list after the hub's zone changed.
    c.state.new_threads.retain(|x| x.id != d);
    let again = c.open_schedule(&key).unwrap();
    let form = c.state.new_threads.iter().find(|x| x.id == again).unwrap().schedule.clone().unwrap();
    assert_eq!(sched::form_zone(&c.state, &form).as_deref(), Some("America/Sao_Paulo"), "shown in its own zone");
    c.state.new_threads.iter_mut().find(|x| x.id == again).unwrap().draft.text = "Triage the failing checks on release".into();
    assert!(c.save_schedule(again));
    settle(&mut c, &hub);
    let saves: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "schedule/save").map(|(_, _, p)| p).collect();
    assert_eq!(saves.last().unwrap()["draft"]["when"]["timeZone"], "America/Sao_Paulo");
    // A new schedule takes the hub's zone.
    let fresh = draft(&mut c, &hub);
    let form = c.state.new_threads.iter().find(|x| x.id == fresh).unwrap().schedule.clone().unwrap();
    assert_eq!(sched::form_zone(&c.state, &form).as_deref(), Some("America/New_York"));
}
