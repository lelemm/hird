use super::*;
use serde_json::json;

/// The design's mockup: Ready, a linger fix, a PC with a distro through it, a machine with two
/// users, another login, and an offline one.
pub(crate) fn mockup() -> HubTailnetPlanResult {
    serde_json::from_value(json!({
        "hub": { "node": "nHub", "name": "hub" },
        "login": "leandro@",
        "machines": [
            { "key": "node:n1", "name": "devbox", "os": "linux", "node": "n1", "host": "devbox.tail1234.ts.net",
              "rows": [{ "id": "devbox", "name": "devbox", "kind": "host", "state": "ready", "user": "leandro", "runningTurns": 2 }] },
            { "key": "node:n2", "name": "buildsrv", "os": "linux",
              "rows": [{ "id": "buildsrv", "name": "buildsrv", "kind": "host", "state": "needsFix", "user": "ci",
                "fixes": [{ "text": "Without linger, HIRD's service on buildsrv stops when the SSH session ends.", "command": "sudo loginctl enable-linger ci" }] }] },
            { "key": "pc:gaming-pc", "name": "gaming-pc", "os": "windows",
              "rows": [
                { "id": "gaming", "name": "gaming-pc", "kind": "host", "state": "ready", "user": "leandro",
                  "warnings": ["HIRD's service on gaming-pc starts when you sign in to Windows."] },
                { "id": "ubuntu", "name": "Ubuntu on gaming-pc", "kind": "distroThroughPc", "state": "through", "through": "gaming-pc" }
              ] },
            { "key": "node:n4", "name": "nas", "os": "linux",
              "rows": [
                { "id": "nas-admin", "name": "nas", "kind": "host", "state": "chooseOne", "user": "admin",
                  "fixes": [{ "text": "Only one user per machine can use Tailscale." }] },
                { "id": "nas-backup", "name": "nas-backup", "kind": "host", "state": "chooseOne", "user": "backup",
                  "fixes": [{ "text": "Only one user per machine can use Tailscale." }] }
              ] },
            { "key": "host:vps", "name": "vps-frankfurt",
              "rows": [{ "id": "vps", "name": "vps-frankfurt", "kind": "host", "state": "cannotMove", "user": "root",
                "fixes": [{ "text": "vps-frankfurt is signed in to Tailscale as work@, the hub as leandro@." }] }] },
            { "key": "host:old", "name": "old-laptop",
              "rows": [{ "id": "old", "name": "old-laptop", "kind": "unknown", "state": "offline",
                "fixes": [{ "text": "Connect it first.", "action": "connect" }] }] },
            { "key": "node:n7", "name": "stale",
              "rows": [{ "id": "stale", "name": "stale", "kind": "host", "state": "needsFix",
                "fixes": [{ "text": "Update HIRD on stale first.", "action": "updateDaemon" }] }] }
        ]
    }))
    .unwrap()
}

pub(crate) fn plan() -> Plan {
    Plan { result: Some(Ok(mockup())), asking: false, asked_at: None, again: false }
}

fn id(s: &str) -> TargetId {
    TargetId::new(s)
}

fn row<'a>(v: &'a WizardView, target: &str) -> &'a RowView {
    v.groups.iter().flat_map(|g| &g.rows).chain(&v.rows).find(|r| r.target.as_str() == target).unwrap()
}

fn button<'a>(v: &'a WizardView, act: &Act) -> &'a Button {
    v.buttons.iter().find(|b| &b.act == act).unwrap_or_else(|| panic!("no {act:?} in {:?}", v.buttons))
}

fn run(state: &str, targets: serde_json::Value) -> HubTailnetMigration {
    serde_json::from_value(json!({ "opId": "op-9", "state": state, "removeKey": true, "waitIdle": false, "targets": targets, "startedAtMs": 1 })).unwrap()
}

#[test]
fn the_check_page_says_it_is_checking_until_the_hub_answers() {
    let v = view(&Wizard::new(None), &Plan::new(), None, None, &Facts::default());
    assert_eq!(v.step, 0);
    assert_eq!(v.steps[0], ("1 Check".to_owned(), StepMark::Current));
    assert!(v.busy && v.groups.is_empty());
    let next = button(&v, &Act::Next);
    assert!(!next.enabled && next.label == "Next: 0 targets");
}

#[test]
fn choose_groups_by_machine_ticks_ready_rows_and_says_each_state_in_the_designs_words() {
    let w = Wizard::new(None);
    let v = view(&w, &plan(), None, None, &Facts::default());
    assert_eq!(v.step, 1);
    assert_eq!(v.intro.as_deref(), Some("HIRD will reach these machines over Tailscale (signed in as leandro@) instead of SSH. Nothing changes until you press Move."));
    assert_eq!(v.groups[0].heading, "devbox · Linux · devbox.tail1234.ts.net");
    assert_eq!(v.groups.len(), 7);
    let devbox = row(&v, "devbox");
    assert_eq!((devbox.label.as_str(), devbox.state.as_str(), devbox.tick), ("devbox (leandro)", "Ready", Some(Tick::Box(true))));
    let build = row(&v, "buildsrv");
    assert_eq!((build.state.as_str(), build.tick), ("Needs a fix", Some(Tick::Box(false))));
    assert_eq!(build.lines[0].code.as_deref(), Some("sudo loginctl enable-linger ci"));
    let labels: Vec<_> = build.lines[0].buttons.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Copy", "Check again"], "the command is copied, never run");
    assert_eq!(row(&v, "ubuntu").state, "Through gaming-pc");
    assert_eq!(row(&v, "ubuntu").tick, Some(Tick::Box(true)), "ticked with its PC");
    assert_eq!(row(&v, "gaming").lines.last().unwrap().text, "HIRD's service on gaming-pc starts when you sign in to Windows.");
    assert_eq!(row(&v, "nas-admin").tick, Some(Tick::Radio(false)));
    assert_eq!(row(&v, "nas-admin").state, "Choose one");
    assert_eq!((row(&v, "vps").state.as_str(), row(&v, "vps").tick), ("Cannot move", Some(Tick::Locked)));
    assert_eq!((row(&v, "old").state.as_str(), row(&v, "old").tick), ("Offline · connect it first", Some(Tick::Locked)));
    assert_eq!(row(&v, "old").lines[0].buttons[0].act, Act::Connect(id("old")));
    let stale = row(&v, "stale");
    assert_eq!(stale.tick, Some(Tick::Locked), "an update first cannot be skipped");
    assert_eq!(stale.lines[0].buttons[0].act, Act::UpdateNow(id("stale")));
    assert_eq!(v.summary.as_deref(), Some("Checked 8 of 9 · 1 offline"));
    let next = button(&v, &Act::Next);
    assert!(next.enabled && next.primary);
    assert_eq!(next.label, "Next: 3 targets");
    assert_eq!(v.tools.len(), 2, "Select all ready and Clear above a long list");
    assert!(v.groups.iter().all(|g| !g.heading.contains(['▸', '▾', '›', '⌄'])), "no chevrons");
}

#[test]
fn unticking_the_pc_unticks_its_distro_and_says_why() {
    let p = plan();
    let mut w = Wizard::new(None);
    w.ticks.insert(id("gaming"), false);
    let v = view(&w, &p, None, None, &Facts::default());
    let ubuntu = row(&v, "ubuntu");
    assert_eq!(ubuntu.tick, Some(Tick::Box(false)));
    assert_eq!(ubuntu.lines.last().unwrap().text, "It moves only with gaming-pc.");
    assert_eq!(w.chosen(p.ok().unwrap()), [id("devbox")]);
}

#[test]
fn a_row_opened_from_use_tailscale_is_ticked_alone() {
    let p = plan();
    let w = Wizard::new(Some([id("gaming")].into()));
    assert_eq!(w.chosen(p.ok().unwrap()), [id("gaming")]);
    let v = view(&w, &p, None, None, &Facts::default());
    assert_eq!(button(&v, &Act::Next).label, "Next: 1 target");
}

#[test]
fn choose_one_moves_only_the_picked_user_and_a_needs_a_fix_row_moves_only_after_move_anyway() {
    let p = plan();
    let mut w = Wizard::new(Some(BTreeSet::new()));
    w.picked.insert("node:n4".into(), id("nas-backup"));
    assert_eq!(w.chosen(p.ok().unwrap()), [id("nas-backup")]);
    w.asking_anyway = Some(id("buildsrv"));
    let v = view(&w, &p, None, None, &Facts::default());
    let (question, buttons) = v.question.as_ref().unwrap();
    assert_eq!(question, "Move buildsrv anyway? buildsrv may be offline until someone signs in there.");
    assert_eq!(buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Move anyway", "Keep on SSH"]);
    assert!(anyway_allowed(p.row(&id("buildsrv")).unwrap().1));
    assert!(!anyway_allowed(p.row(&id("stale")).unwrap().1));
    w.asking_anyway = None;
    w.anyway.insert(id("buildsrv"));
    assert_eq!(w.chosen(p.ok().unwrap()), [id("buildsrv"), id("nas-backup")]);
}

#[test]
fn review_counts_turns_names_the_servers_with_hirds_key_and_ticks_key_removal_but_not_waiting() {
    let p = plan();
    let mut w = Wizard::new(None);
    w.page = Page::Review;
    let facts = Facts { hird_key: [id("devbox"), id("gaming")].into(), ..Facts::default() };
    let v = view(&w, &p, None, None, &facts);
    assert_eq!(v.step, 2);
    assert_eq!(v.intro.as_deref(), Some(REVIEW_INTRO));
    assert_eq!(row(&v, "devbox").state, "2 turns running: they keep running and show again when it reconnects, a few seconds later.");
    assert_eq!(row(&v, "gaming").state, "idle");
    assert_eq!(v.options[0], (Act::RemoveKey(false), KEY_OPTION.to_owned(), true), "removal is ticked by default");
    assert_eq!(v.options[1], (Act::WaitIdle(true), WAIT_OPTION.to_owned(), false), "waiting is offered unticked");
    assert_eq!(v.option_note.as_deref(), Some("devbox and gaming-pc have a key HIRD installed. Your own keys are never touched. You can still go back to SSH by signing in once."));
    assert_eq!(button(&v, &Act::Move).label, "Move 3 targets");
    // Without HIRD's key anywhere, the key line is not shown.
    let v = view(&w, &p, None, None, &Facts::default());
    assert_eq!(v.options.len(), 1);
}

#[test]
fn a_lost_start_answer_is_shown_and_move_cannot_be_pressed_again() {
    let p = plan();
    let mut w = Wizard::new(None);
    w.page = Page::Review;
    w.start = Some(Start::Failed { message: "connection lost".into(), uncertain: true });
    let v = view(&w, &p, None, None, &Facts::default());
    assert!(v.problem.as_ref().unwrap().text.contains("whether the move started is not known"));
    assert!(!button(&v, &Act::Move).enabled);
    w.start = Some(Start::Failed { message: "Another move is under way.".into(), uncertain: false });
    let v = view(&w, &p, None, None, &Facts::default());
    assert_eq!(v.problem.as_ref().unwrap().text, "Another move is under way.");
    assert!(button(&v, &Act::Move).enabled, "a refusal changed nothing");
}

#[test]
fn the_move_page_follows_the_run_and_offers_stop_after_this_one() {
    let r = run("running", json!([
        { "id": "gaming", "name": "gaming-pc", "machine": "gaming-pc", "state": "moved", "key": { "kind": "revoked" } },
        { "id": "devbox", "name": "devbox", "machine": "devbox", "state": "moving", "step": "verify", "text": "Checking it answers over Tailscale…" },
        { "id": "build", "name": "buildsrv", "machine": "buildsrv", "state": "notStarted", "runningTurns": 2 }
    ]));
    let mut w = Wizard::new(None);
    w.page = Page::Run;
    let v = view(&w, &Plan::new(), Some(&r), None, &Facts::default());
    assert_eq!(v.step, 3);
    assert_eq!(row(&v, "gaming").state, "Moved · Ready over Tailscale · HIRD's key removed");
    assert_eq!(row(&v, "devbox").state, "Checking it answers over Tailscale…");
    assert_eq!(row(&v, "build").state, "Not started");
    assert_eq!(row(&v, "build").lines[0].text, "2 turns running.");
    assert_eq!(v.summary.as_deref(), Some("Moving to Tailscale · 1 of 3"));
    assert!(v.notes.contains(&MOVE_NOTE.to_owned()));
    assert!(button(&v, &Act::StopAfterThis).enabled);
    let pending = RunCall { kind: RunCallKind::Stop, failed: None };
    let v = view(&w, &Plan::new(), Some(&r), Some(&pending), &Facts::default());
    assert!(!button(&v, &Act::StopAfterThis).enabled, "one call at a time");
}

#[test]
fn a_paused_run_asks_continue_or_stop_here() {
    let mut r = run("paused", json!([{ "id": "devbox", "name": "devbox", "machine": "devbox", "state": "stayed", "text": "Tailscale on devbox is signed in as work@." }]));
    r.question = Some("devbox did not move: Tailscale on devbox is signed in as work@. Move the others anyway?".into());
    let mut w = Wizard::new(None);
    w.page = Page::Run;
    let v = view(&w, &Plan::new(), Some(&r), None, &Facts::default());
    assert_eq!(v.summary, r.question);
    assert!(button(&v, &Act::Continue).primary);
    assert!(button(&v, &Act::StopHere).enabled);
}

#[test]
fn done_lists_every_outcome_with_back_to_ssh_check_and_copy_where_they_apply() {
    let r = run("finished", json!([
        { "id": "gaming", "name": "gaming-pc", "machine": "gaming-pc", "state": "moved", "key": { "kind": "revoked" },
          "needs": [{ "kind": "windows", "message": "HIRD's service starts when you sign in to Windows." }] },
        { "id": "ubuntu", "name": "Ubuntu on gaming-pc", "machine": "gaming-pc", "state": "moved", "reroute": true },
        { "id": "late", "name": "late", "machine": "late", "state": "notConnected" },
        { "id": "devbox", "name": "devbox", "machine": "devbox", "state": "stayed", "text": "Tailscale on devbox is signed in as work@." },
        { "id": "lost", "name": "lost", "machine": "lost", "state": "notKnown" },
        { "id": "hand", "name": "hand", "machine": "hand", "state": "moved", "key": { "kind": "removeByHand", "line": "ssh-ed25519 AAAA hird:h:1", "reason": "The line was not found exactly once." } },
        { "id": "rest", "name": "rest", "machine": "rest", "state": "notStarted" }
    ]));
    let mut w = Wizard::new(None);
    w.page = Page::Run;
    let facts = Facts { previous_ssh: [id("late")].into(), ..Facts::default() };
    let v = view(&w, &Plan::new(), Some(&r), None, &facts);
    assert_eq!(v.step, 4);
    assert_eq!(v.steps[4], ("5 Done".to_owned(), StepMark::Current));
    assert_eq!(v.summary.as_deref(), Some("3 moved, 1 not connected yet, 1 stayed on SSH, 1 not known, 1 not started."));
    assert_eq!(row(&v, "ubuntu").state, "Moved · Ready over Tailscale");
    assert_eq!(row(&v, "gaming").lines[0].text, "Still to do on gaming-pc: HIRD's service starts when you sign in to Windows.");
    let late = &row(&v, "late").lines[0];
    assert_eq!(late.text, "late does not answer over Tailscale yet.");
    assert_eq!(late.buttons.iter().map(|b| &b.act).collect::<Vec<_>>(), [&Act::BackToSsh(id("late")), &Act::Wait(id("late"))]);
    let devbox = row(&v, "devbox");
    assert_eq!(devbox.state, "Stayed on SSH");
    assert_eq!(devbox.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Tailscale on devbox is signed in as work@.", "Nothing was changed."]);
    let lost = &row(&v, "lost").lines[0];
    assert_eq!(lost.text, "The connection to lost dropped before it answered. lost may serve this hub over Tailscale now. Nothing was switched.");
    assert_eq!(lost.buttons[0].act, Act::Check(id("lost")));
    let hand = row(&v, "hand");
    assert_eq!(hand.state, "Moved · Ready over Tailscale · remove HIRD's key by hand");
    assert_eq!(hand.lines[0].code.as_deref(), Some("ssh-ed25519 AAAA hird:h:1"));
    assert_eq!(hand.lines[0].buttons[0].act, Act::Copy("ssh-ed25519 AAAA hird:h:1".into()));
    assert!(v.buttons.iter().any(|b| b.act == Act::MoveRest));
    assert!(v.buttons.iter().any(|b| b.act == Act::CheckAgain));
    assert!(button(&v, &Act::CloseRun).primary);
    // Waiting hides the buttons; a not-known target found on Tailscale says so.
    let mut w2 = w.clone();
    w2.waiting.insert(id("late"));
    let facts = Facts { previous_ssh: [id("late")].into(), on_tailnet: [id("lost")].into(), ..Facts::default() };
    let v = view(&w2, &Plan::new(), Some(&r), None, &facts);
    assert!(row(&v, "late").lines[0].buttons.is_empty());
    assert_eq!(row(&v, "lost").lines[1].text, "lost is reached over Tailscale now.");
}

#[test]
fn an_interrupted_run_says_so_and_nothing_continues_by_itself() {
    let r = run("interrupted", json!([
        { "id": "a", "name": "a", "machine": "a", "state": "moved" },
        { "id": "b", "name": "b", "machine": "b", "state": "notKnown" },
        { "id": "c", "name": "c", "machine": "c", "state": "notStarted" }
    ]));
    let card = desktop_card(&plan(), Some(&r), false, &[]).unwrap();
    assert_eq!(card.text, "The move to Tailscale stopped when the hub restarted. 1 moved, 1 not known, 1 not started.");
    assert_eq!(card.buttons[0].act, CardAct::Open);
    let mut w = Wizard::new(None);
    w.page = Page::Run;
    let v = view(&w, &Plan::new(), Some(&r), None, &Facts::default());
    assert!(v.summary.as_ref().unwrap().starts_with("The move to Tailscale stopped when the hub restarted."));
    assert!(v.buttons.iter().any(|b| b.act == Act::MoveRest));
}

#[test]
fn the_card_counts_ready_targets_and_not_now_hides_it_until_a_new_ssh_target() {
    let p = plan();
    let ssh = [id("devbox"), id("gaming")];
    let card = desktop_card(&p, None, false, &ssh).unwrap();
    assert_eq!(card.text, "2 SSH targets can use Tailscale instead. HIRD then reaches them without SSH keys.");
    assert_eq!(card.buttons.iter().map(|b| (b.act, b.label)).collect::<Vec<_>>(), [(CardAct::Start, BUTTON), (CardAct::NotNow, "Not now")]);
    assert!(desktop_card(&p, None, true, &ssh).is_none());
    let after = desktop_card(&p, None, false, &[id("gaming")]).unwrap();
    assert_eq!(after.text, "1 SSH target can use Tailscale instead. HIRD then reaches it without SSH keys.", "a target the run moved is no longer counted");
    assert!(desktop_card(&p, None, false, &[]).is_none(), "every Ready target has moved");
    let dismissed: BTreeSet<String> = ["devbox".to_owned(), "gaming".to_owned()].into();
    assert!(card_dismissed(&dismissed, &[id("devbox"), id("gaming")]));
    assert!(!card_dismissed(&dismissed, &[id("devbox"), id("gaming"), id("new")]), "a new SSH target brings it back");
    assert!(!card_dismissed(&BTreeSet::new(), &[id("devbox")]));
    assert!(desktop_card(&Plan::new(), None, false, &ssh).is_none(), "no card before the quiet check");
}

#[test]
fn the_phone_page_is_read_only_and_its_notice_comes_once_at_the_end() {
    let running = run("running", json!([
        { "id": "a", "name": "gaming-pc", "machine": "gaming-pc", "state": "moved", "key": { "kind": "revoked" } },
        { "id": "b", "name": "devbox", "machine": "devbox", "state": "moving", "text": "Checking it answers over Tailscale…" },
        { "id": "c", "name": "late", "machine": "late", "state": "notConnected" },
        { "id": "d", "name": "lost", "machine": "lost", "state": "notKnown" }
    ]));
    let v = phone_view(&running);
    assert!(v.buttons.is_empty() && v.tools.is_empty() && v.options.is_empty());
    assert!(v.rows.iter().flat_map(|r| &r.lines).all(|l| l.buttons.is_empty()), "no Back to SSH, Wait, Check or Copy on the phone");
    assert_eq!(v.notes, [PHONE_FOLLOW]);
    assert_eq!(run_card(&running, true).text, "Moving to Tailscale · 3 of 4");
    assert_eq!(run_card(&running, true).detail.as_deref(), Some("devbox: Checking it answers over Tailscale…"));
    assert!(end_notice(&running).is_none());
    let done = run("finished", json!([
        { "id": "a", "name": "a", "machine": "a", "state": "moved" },
        { "id": "b", "name": "b", "machine": "b", "state": "moved" },
        { "id": "c", "name": "c", "machine": "c", "state": "stayed" }
    ]));
    assert_eq!(phone_view(&done).notes, [PHONE_CHANGE]);
    let (key, title, text) = end_notice(&done).unwrap();
    assert_eq!((key.as_str(), title.as_str(), text.as_str()), ("op-9", "Move to Tailscale finished", "2 moved, 1 stayed on SSH."));
}

#[test]
fn check_on_a_not_known_row_says_whether_the_machine_serves_this_hub_and_offers_move() {
    let r = run("interrupted", json!([
        { "id": "devbox", "name": "devbox", "machine": "devbox", "state": "notKnown" },
        { "id": "gaming", "name": "gaming-pc", "machine": "gaming-pc", "state": "notKnown" }
    ]));
    let mut w = Wizard::new(None);
    w.page = Page::Run;
    w.checked.insert(id("devbox"));
    let mut p = plan();
    p.asking = true;
    let v = view(&w, &p, Some(&r), None, &Facts::default());
    let devbox = row(&v, "devbox");
    assert_eq!(devbox.lines[1].text, "Checking devbox…");
    assert!(!devbox.lines[0].buttons[0].enabled, "Check is out");
    assert_eq!(row(&v, "gaming").lines[0].buttons[0].act, Act::Check(id("gaming")), "not checked yet");

    p.asking = false;
    let mut result = mockup();
    result.machines[0].rows[0].serves_hub = true;
    p.result = Some(Ok(result));
    let v = view(&w, &p, Some(&r), None, &Facts::default());
    let line = &row(&v, "devbox").lines[1];
    assert_eq!(line.text, "devbox serves this hub but was not switched. It still uses SSH.");
    assert_eq!(line.buttons[0].act, Act::MoveOne(id("devbox")));
    assert_eq!(line.buttons[0].label, "Move devbox");
    assert!(row(&v, "devbox").lines[0].buttons.is_empty(), "the check has answered");

    let v = view(&w, &plan(), Some(&r), None, &Facts::default());
    assert_eq!(row(&v, "devbox").lines[1].text, "devbox does not serve this hub: nothing was enrolled. It still uses SSH. Checked now: Ready.");
    w.checked.insert(id("gone"));
    let r2 = run("finished", json!([{ "id": "gone", "name": "gone", "machine": "gone", "state": "notKnown" }]));
    let v = view(&w, &plan(), Some(&r2), None, &Facts::default());
    assert_eq!(row(&v, "gone").lines[1].text, "gone is no longer an SSH target of this hub.");
    assert!(row(&v, "gone").lines[1].buttons.is_empty());
}
