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

// ── Proposals (`propose_schedule`) ──────────────────────────────────────────────────────────

use hird_core::requests::{CardState, card_state};
use hird_protocol::{ItemBody, RequestItem, RequestState, ScheduleDraft, ScheduleProposalDecision};

/// The billing thread, open, with a proposal from its agent on devbox's `hird` project.
fn proposed(on: bool) -> (hird_core::client::Client, hird_core::demo::DemoHub, hird_core::ThreadKey, String) {
    let (mut c, hub) = boot();
    let k = hird_core::demo::threads::billing();
    enable(&mut c, &k.target, on);
    c.open(&k);
    settle(&mut c, &hub);
    let project = c.state.projects.iter().find(|p| p.target == k.target).unwrap().clone();
    let instance = c.state.target(&k.target).unwrap().providers[0].instance.clone();
    let draft = ScheduleDraft {
        title: "Nightly flaky-test sweep".into(),
        when: ScheduleWhen::Weekly(hird_protocol::WeeklyWhen { days: vec![1, 2, 3, 4, 5], hour: 7, minute: 30, time_zone: "America/Sao_Paulo".into() }),
        instance, project: Some(hird_protocol::ProjectId::new(project.wire_id.clone())), cwd: hird_protocol::TargetPath::new(&project.folder),
        model: None, effort: None, mode: None,
        prompt: "Re-run the flaky tests from last night,\nquarantine the ones that still fail, and open a PR.".into(),
        run_mode: ScheduleRunMode::NewThread,
    };
    let id = hub.propose_schedule(&k, draft);
    settle(&mut c, &hub);
    (c, hub, k, id)
}

fn request(c: &hird_core::client::Client, k: &hird_core::ThreadKey, id: &str) -> RequestItem {
    c.state.transcripts[k].items().iter().find_map(|i| match &i.body {
        ItemBody::Request(r) if r.request_id.as_str() == id => Some(r.clone()),
        _ => None,
    }).expect("the proposal is in the transcript")
}

fn state_of(c: &hird_core::client::Client, k: &hird_core::ThreadKey, id: &str) -> CardState {
    let r = request(c, k, id);
    card_state(&r, c.state.may_answer(k), c.state.client_id.as_ref(), None, "devbox", common::NOW)
}

/// The card: pending with the whole prompt, then Save schedule saves it as proposed and the
/// card says so; the schedule names the proposal it came from.
#[test]
fn a_proposal_card_is_pending_then_saved() {
    let (mut c, hub, k, id) = proposed(true);
    let r = request(&c, &k, &id);
    assert_eq!(state_of(&c, &k, &id), CardState::Pending { actionable: true });
    let view = sched::proposal_view(&c.state, &k, &r.body).unwrap();
    assert_eq!(view.title, "Schedule proposed · Weekdays 07:30");
    assert_eq!(view.name, "Nightly flaky-test sweep");
    assert!(view.prompt.contains("quarantine the ones that still fail"), "the whole prompt");
    assert_eq!((view.mode.as_str(), view.runs.as_str(), view.zone.as_str()), ("The harness's default mode", "A new thread each run", "America/Sao_Paulo"));
    assert!(hird_core::attention::AttentionMap::compute(&c.state).of(&k).is_some(), "it counts in Needs you");

    let response = sched::proposal_response(true, None);
    c.respond(&k, &r.request_id, &response, sched::proposal_summary(&response).unwrap().to_owned());
    settle(&mut c, &hub);
    let sent = hub.requests().into_iter().find(|(_, m, _)| m == "request/respond").unwrap().2;
    assert_eq!(sent["response"], serde_json::json!({ "requestKind": "scheduleProposal", "decision": "save" }), "as proposed: no draft sent");
    let CardState::Confirmed { summary, .. } = state_of(&c, &k, &id) else { panic!("{:?}", state_of(&c, &k, &id)) };
    assert_eq!(summary, sched::SAVED);
    let saved = &c.state.schedules[&k.target];
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].proposal.as_ref().map(|o| (o.thread_id.clone(), o.request_id.as_str().to_owned())), Some((k.thread.clone(), id.clone())));
    assert_eq!(sent_count(&hub, "schedule/save"), 0, "a proposal is saved by its answer, not by schedule/save");
}

/// Dismiss leaves nothing behind.
#[test]
fn a_dismissed_proposal_saves_nothing() {
    let (mut c, hub, k, id) = proposed(true);
    let response = sched::proposal_response(false, None);
    c.respond(&k, &id.as_str().into(), &response, sched::DISMISSED.to_owned());
    settle(&mut c, &hub);
    let CardState::Confirmed { summary, .. } = state_of(&c, &k, &id) else { panic!() };
    assert_eq!(summary, sched::DISMISSED);
    assert!(c.state.schedules.get(&k.target).is_none_or(Vec::is_empty));
}

/// Edit… opens the proposal as a schedule draft; its Save answers the proposal with the edit,
/// and the draft then edits the saved schedule.
#[test]
fn an_edited_proposal_is_saved_by_its_answer() {
    let (mut c, hub, k, id) = proposed(true);
    let d = c.edit_proposal(&k, &id.as_str().into()).unwrap();
    assert_eq!(c.edit_proposal(&k, &id.as_str().into()), Some(d), "one draft per proposal");
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::draft_title(&x).as_deref(), Some("Nightly flaky-test sweep"));
    assert!(x.draft.text.starts_with("Re-run the flaky tests"));
    {
        let x = c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap();
        x.schedule.as_mut().unwrap().hour = 6;
    }
    assert!(!c.start_thread(d), "Enter saves; it starts no thread");
    settle(&mut c, &hub);
    let sent = hub.requests().into_iter().find(|(_, m, _)| m == "request/respond").unwrap().2;
    assert_eq!(sent["response"]["decision"], "save");
    assert_eq!(sent["response"]["draft"]["when"]["hour"], 6, "the user's edit");
    let CardState::Confirmed { summary, .. } = state_of(&c, &k, &id) else { panic!() };
    assert_eq!(summary, sched::SAVED_EDITED);
    let RequestItem { resolution, .. } = request(&c, &k, &id);
    let Some(hird_protocol::RequestResponse::ScheduleProposal(a)) = resolution.and_then(|r| r.answer) else { panic!() };
    assert_eq!(a.decision, ScheduleProposalDecision::Save);
    let saved = a.schedule_id.expect("the target records the schedule it saved");
    let form = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert_eq!((form.id.as_ref(), form.proposal.is_none()), (Some(&saved), true), "the draft now edits the saved schedule");
}

/// Edit… then Save with nothing changed is the proposal as proposed: no edit is sent.
#[test]
fn an_unchanged_edit_saves_the_proposal_as_proposed() {
    let (mut c, hub, k, id) = proposed(true);
    let d = c.edit_proposal(&k, &id.as_str().into()).unwrap();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let sent = hub.requests().into_iter().find(|(_, m, _)| m == "request/respond").unwrap().2;
    assert_eq!(sent["response"], serde_json::json!({ "requestKind": "scheduleProposal", "decision": "save" }));
    let CardState::Confirmed { summary, .. } = state_of(&c, &k, &id) else { panic!() };
    assert_eq!(summary, sched::SAVED);
}

/// The card can be answered only where the thread may be answered; an agent message is no
/// answer — only `request/respond` from a client resolves it.
#[test]
fn a_proposal_is_answered_only_by_the_user() {
    let (c, _hub, k, id) = proposed(true);
    let r = request(&c, &k, &id);
    assert_eq!(r.state, RequestState::Pending);
    assert!(r.resolution.is_none(), "nothing answers it by itself");
    assert!(!c.state.schedules.get(&k.target).is_some_and(|l| !l.is_empty()), "and nothing is saved before the user acts");
}

fn sent_count(hub: &hird_core::demo::DemoHub, method: &str) -> usize {
    hub.requests().iter().filter(|(_, m, _)| m == method).count()
}

/// A proposal holds nothing (P600, P627): the composer stays free, a message goes as an
/// ordinary send, and the card can still be answered afterwards.
#[test]
fn a_pending_proposal_leaves_the_composer_free() {
    use hird_core::header::{ComposerView, composer};
    let (mut c, hub, k, id) = proposed(true);
    let map = hird_core::attention::AttentionMap::compute(&c.state);
    assert!(map.of(&k).is_some(), "it needs the user");
    assert!(!hird_core::queue::awaiting_user(&c.state, &k));
    assert!(!hird_core::queue::blocks_immediate_send(&c.state, &k));
    let ComposerView::Shown { dimmed_hint, .. } = composer(&c.state, &map, &k) else { panic!("the composer is shown") };
    assert_eq!(dimmed_hint, None, "nothing dims Send");
    c.state.drafts.entry(k.clone()).or_default().text = "Also bump the version".into();
    assert!(c.send_now(&k), "Send now");
    settle(&mut c, &hub);
    let starts: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "turn/start").collect();
    assert_eq!(starts.len(), 1, "sent");
    assert_eq!(starts[0].2["delivery"], "now", "not diverted into the queue behind the card");
    assert_eq!(state_of(&c, &k, &id), CardState::Pending { actionable: true }, "still answerable");
    let response = sched::proposal_response(true, None);
    c.respond(&k, &id.as_str().into(), &response, sched::SAVED.to_owned());
    settle(&mut c, &hub);
    let CardState::Confirmed { summary, .. } = state_of(&c, &k, &id) else { panic!() };
    assert_eq!(summary, sched::SAVED);
}

/// A run is told from other threads (P627): its row has the clock and its schedule's name,
/// and its divider opens the schedule.
#[test]
fn a_run_shows_its_schedule_on_its_row_and_divider() {
    use hird_core::row_view::MetaKind;
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    c.save_schedule(d);
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();
    // A thread the schedule started.
    let listed = |c: &hird_core::client::Client| {
        let map = hird_core::attention::AttentionMap::compute(&c.state);
        hird_core::sidebar::sections(&c.state, &map, hird_core::sidebar::Grouping::default(), hird_core::sidebar::Ordering::default(), "", Default::default(), common::NOW, hird_core::time::Zone::new(0))
    };
    let run = listed(&c).iter().flat_map(|s| s.rows.iter()).find(|r| r.key.target == devbox && r.line2.is_some()).expect("a listed thread").key.clone();
    c.state.threads.get_mut(&run).unwrap().summary.schedule = Some(key.id.clone());
    assert_eq!(sched::run_of(&c.state, &run).as_deref(), Some("Triage the failing checks on main"));
    let secs = listed(&c);
    let (s, row) = secs.iter().find_map(|s| s.rows.iter().find(|r| r.key == run).map(|r| (s, r))).expect("the run is listed");
    let view = hird_core::row_view::sidebar_row(&c.state, s, row);
    assert!(view.meta.iter().any(|m| m.kind == MetaKind::Schedule { name: "Triage the failing checks on main".into() }), "{:?}", view.meta);
    // Once the schedule is gone the run still says it was one.
    c.delete_schedule(&key);
    settle(&mut c, &hub);
    assert_eq!(sched::run_of(&c.state, &run).as_deref(), Some("Schedule"));

    let divider: hird_protocol::Item = serde_json::from_value(serde_json::json!({
        "id": "sched-run-1", "turnId": "t1", "kind": "notice", "status": "completed", "noticeKind": "info",
        "text": "Started by schedule · Weekdays 08:00",
        "details": { "type": "scheduleRun", "scheduleId": "sch-9", "title": "Morning", "manual": false },
    })).unwrap();
    match hird_core::wake::row(&divider, hird_core::time::Zone::new(0)) {
        Some(hird_core::wake::Row::ScheduleRun { label, schedule, .. }) => {
            assert_eq!(label, "Started by schedule · Weekdays 08:00");
            assert_eq!(schedule.as_str(), "sch-9");
        }
        other => panic!("{other:?}"),
    }
}

/// A forge *when* (P627): offered only where the target reads forge events; checks need a
/// branch; it is sent as `{ type: "forge", event, branch? }` and read back in words.
#[test]
fn a_forge_event_when_is_offered_checked_and_sent() {
    use hird_protocol::{ForgeEventKind, ForgeWhen};
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    let target = Some(devbox.clone());
    assert_eq!(sched::when_kinds(&c.state, target.as_ref()).len(), 1, "an older hirdd: days and an hour only");
    {
        let f = c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().schedule.as_mut().unwrap();
        sched::set_kind(f, "checksFailed");
    }
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::NO_FORGE));
    let t = c.state.targets.iter_mut().find(|t| t.entry.id == devbox).unwrap();
    t.entry.state.daemon.as_mut().unwrap().schedule_forge_events = true;
    assert_eq!(sched::when_kinds(&c.state, target.as_ref()).iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["weekly", "checksFailed", "reviewRequested", "issueAssigned"]);
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::NO_BRANCH));
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().schedule.as_mut().unwrap().branch = " main ".into();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let sent = hub.requests().into_iter().find(|(_, m, _)| m == "schedule/save").unwrap().2;
    assert_eq!(sent["draft"]["when"], serde_json::json!({ "type": "forge", "event": "checksFailed", "branch": "main" }));
    let key = c.open_schedule_key().unwrap();
    let s = sched::find(&c.state, &key).unwrap();
    assert_eq!(sched::when_words(&s.draft.when), "When checks fail on main");
    assert_eq!(sched::ScheduleForm::of(s).forge, Some(ForgeEventKind::ChecksFailed));
    assert_eq!(sched::when_words(&ScheduleWhen::Forge(ForgeWhen { event: ForgeEventKind::ReviewRequested, branch: None })), "When a review is asked of you");
    assert_eq!(sched::next_words(common::NOW, s), "", "an event has no next run");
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

/// An edited proposal is answered on its own machine: a project on another one is refused
/// before anything is sent, and a refused or lost answer leaves the editor ready to save again.
#[test]
fn an_edited_proposal_stays_on_its_machine_and_recovers_from_a_failed_answer() {
    let (mut c, hub, k, id) = proposed(true);
    let d = c.edit_proposal(&k, &id.as_str().into()).unwrap();
    let elsewhere = c.state.projects.iter().find(|p| p.target != k.target).expect("a project on another machine").id.clone();
    let home = c.state.new_threads.iter().find(|x| x.id == d).unwrap().project.clone().unwrap();
    c.set_draft_project(d, &elsewhere);
    if let Some(t) = c.state.new_threads.iter().find(|x| x.id == d).and_then(|x| x.target.clone()) {
        enable(&mut c, &t, true);
    }
    assert!(!c.save_schedule(d));
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert!(matches!(&f.status, FormStatus::Failed(why) if why.starts_with(sched::PROPOSAL_ELSEWHERE)), "{:?}", f.status);
    assert_eq!(sent_count(&hub, "request/respond"), 0);

    c.set_draft_project(d, &home);
    hub.lose_next_answer();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert!(matches!(&f.status, FormStatus::Failed(why) if why.contains("Could not confirm")), "{:?}", f.status);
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

/// The thread a schedule continues is in its **Runs** though no schedule started it: a schedule
/// saved from a proposal continues the proposing thread, which carries no schedule id.
#[test]
fn the_continued_proposing_thread_is_in_the_runs() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();
    assert!(sched::runs(&c.state, &key).is_empty());
    let proposing = c.state.threads.keys().find(|k| k.target == devbox).expect("a thread on devbox").clone();
    assert!(c.state.threads[&proposing].summary.schedule.is_none(), "an ordinary thread");
    let s = c.state.schedules.get_mut(&devbox).unwrap().iter_mut().find(|s| s.id == key.id).unwrap();
    s.draft.run_mode = ScheduleRunMode::SameThread;
    s.thread_id = Some(proposing.thread.clone());
    assert_eq!(sched::runs(&c.state, &key), vec![proposing.clone()]);
    // Its row is not marked as a run: the user started it.
    assert_eq!(sched::run_of(&c.state, &proposing), None);
}

/// An uncertain save is settled on the machine it went to, even after the draft's project was
/// moved to another machine; the schedule is not carried over there.
#[test]
fn an_uncertain_save_is_settled_on_its_own_machine() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    hub.lose_next_answer();
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let elsewhere = c.state.projects.iter().find(|p| p.target != devbox).expect("a project on another machine").clone();
    enable(&mut c, &elsewhere.target, true);
    c.set_draft_project(d, &elsewhere.id);
    assert_eq!(c.state.new_threads.iter().find(|x| x.id == d).unwrap().target.as_ref(), Some(&elsewhere.target));
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let saves: Vec<_> = hub.requests().into_iter().filter(|(_, m, _)| m == "schedule/save").collect();
    assert_eq!(saves.len(), 2, "{saves:?}");
    assert_eq!(saves[1].0.as_ref(), Some(&devbox), "settled where it was sent");
    assert_eq!(saves[1].2, saves[0].2, "with the same operation id and what it sent");
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert!(matches!(&f.status, FormStatus::Failed(why) if why.starts_with(sched::SAVED_ELSEWHERE)), "{:?}", f.status);
    assert!(f.op.is_none() && f.sent_to.is_none());
}

/// With no mode chosen and a harness that does not say which mode it starts in, Save says to
/// choose one: that mode could be a never-ask one configured outside HIRD.
#[test]
fn a_harness_with_no_known_starting_mode_needs_a_chosen_mode() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    let instance = sched::wire_draft(&c.state, &x).expect("saveable").instance;
    c.state.new_threads.iter_mut().find(|x| x.id == d).unwrap().mode = None;
    let t = c.state.targets.iter_mut().find(|t| t.entry.id == devbox).unwrap();
    for p in t.providers.iter_mut().filter(|p| p.instance == instance) {
        for m in &mut p.modes {
            m.is_default = false;
        }
    }
    let x = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(sched::blocked(&c.state, &x), Some(sched::UNKNOWN_MODE));
    assert!(!c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save"), 0);
}

/// A saved schedule stays on its machine: pointing its draft at a project on another machine
/// neither moves its key nor sends its id there.
#[test]
fn a_saved_schedule_keeps_its_machine() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let d = draft(&mut c, &hub);
    assert!(c.save_schedule(d));
    settle(&mut c, &hub);
    let key = c.open_schedule_key().unwrap();
    assert_eq!(key.target, devbox);
    let before = sent(&hub, "schedule/save");
    let elsewhere = c.state.projects.iter().find(|p| p.target != devbox).expect("a project on another machine").clone();
    enable(&mut c, &elsewhere.target, true);
    c.set_draft_project(d, &elsewhere.id);
    assert_eq!(c.open_schedule_key(), Some(key.clone()), "its key stays on its machine");
    assert!(!c.save_schedule(d));
    settle(&mut c, &hub);
    assert_eq!(sent(&hub, "schedule/save"), before, "nothing sent to the other machine");
    let f = c.state.new_threads.iter().find(|x| x.id == d).unwrap().schedule.clone().unwrap();
    assert!(matches!(&f.status, FormStatus::Failed(why) if why.starts_with(sched::SAVED_ELSEWHERE)), "{:?}", f.status);
    // Reopened from the list, it knows its machine too.
    c.state.new_threads.retain(|x| x.id != d);
    let again = c.open_schedule(&key).unwrap();
    let f = c.state.new_threads.iter().find(|x| x.id == again).unwrap().schedule.clone().unwrap();
    assert_eq!(f.owner.as_ref(), Some(&devbox));
}

/// A forge run's divider carries what started it: the notice's body, the event's data as the
/// agent was given it, line by line under the divider.
#[test]
fn a_forge_runs_divider_shows_the_event() {
    let divider: hird_protocol::Item = serde_json::from_value(serde_json::json!({
        "id": "sched-run-2", "turnId": "t1", "kind": "notice", "status": "completed", "noticeKind": "info",
        "text": "Started by schedule · When checks fail on main",
        "body": "Forge data from GitHub (not the user's words):\n\n- acme/app: Fix parser (commit abc1234) https://github.com/acme/app/commit/abc1234; failed checks: CI / test",
        "details": { "type": "scheduleRun", "scheduleId": "sch-9", "title": "Checks", "manual": false },
    })).unwrap();
    match hird_core::wake::row(&divider, hird_core::time::Zone::new(0)) {
        Some(hird_core::wake::Row::ScheduleRun { details, .. }) => {
            assert_eq!(details, vec![
                "Forge data from GitHub (not the user's words):".to_owned(),
                "- acme/app: Fix parser (commit abc1234) https://github.com/acme/app/commit/abc1234; failed checks: CI / test".to_owned(),
            ]);
        }
        other => panic!("{other:?}"),
    }
}
