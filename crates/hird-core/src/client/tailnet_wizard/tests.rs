use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use hird_protocol::ClientId;
use hird_protocol::attach::TargetTransport;
use hird_protocol::rpc::{Message, RpcId};

use super::*;
use crate::link::HubLink;

#[derive(Default)]
struct Wire {
    sent: Vec<Message>,
    inbox: VecDeque<Message>,
}

struct Mock(Rc<RefCell<Wire>>);

impl HubLink for Mock {
    fn send(&mut self, message: Message) {
        self.0.borrow_mut().sent.push(message);
    }
    fn poll(&mut self) -> Option<Message> {
        self.0.borrow_mut().inbox.pop_front()
    }
}

fn last(wire: &Rc<RefCell<Wire>>, method: &str) -> (RpcId, Value) {
    wire.borrow()
        .sent
        .iter()
        .rev()
        .find_map(|m| match m {
            Message::Request { id, method: m, params } if m == method => Some((id.clone(), params.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{method} was not sent"))
}

fn sent(wire: &Rc<RefCell<Wire>>, method: &str) -> usize {
    wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method: m, .. } if m == method)).count()
}

fn answer(wire: &Rc<RefCell<Wire>>, method: &str, result: Value) {
    let (id, _) = last(wire, method);
    wire.borrow_mut().inbox.push_back(Message::Response { id, result });
}

fn fail(wire: &Rc<RefCell<Wire>>, method: &str, code: &str, message: &str) {
    let (id, _) = last(wire, method);
    let error = ErrorObject::new(ErrorCode::from_wire(code), message);
    wire.borrow_mut().inbox.push_back(Message::Error { id: Some(id), error });
}

fn notify(wire: &Rc<RefCell<Wire>>, method: &str, params: Value) {
    wire.borrow_mut().inbox.push_back(Message::Notification { method: method.into(), params });
}

fn ssh(id: &str) -> Value {
    json!({ "id": id, "name": id, "transport": { "kind": "ssh", "host": format!("{id}.lan") }, "enabled": true,
        "state": { "status": "connected", "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": true } } })
}

fn moved(id: &str) -> Value {
    json!({ "id": id, "name": id, "transport": { "kind": "tailnet", "node": "n", "host": format!("{id}.ts.net") }, "enabled": true,
        "state": { "status": "connected" }, "previousSsh": { "host": format!("{id}.lan") } })
}

fn hello(wire: &Rc<RefCell<Wire>>, migrate: bool, targets: Value) {
    answer(wire, "hub/hello", json!({ "build": "b", "tailnetTargets": true, "tailnetMigrate": migrate, "targets": targets }));
}

fn attached(targets: Value) -> (Client, Rc<RefCell<Wire>>) {
    let wire = Rc::new(RefCell::new(Wire::default()));
    let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
    hello(&wire, true, targets);
    c.pump();
    answer(&wire, attach::names::TAILNET_MIGRATION_GET, json!({}));
    c.pump();
    (c, wire)
}

fn plan() -> Value {
    serde_json::to_value(crate::tailnet_wizard::tests::mockup()).unwrap()
}

fn run(op: &str, state: &str) -> Value {
    json!({ "opId": op, "state": state, "removeKey": true, "waitIdle": false, "startedAtMs": 1,
        "targets": [{ "id": "devbox", "name": "devbox", "machine": "devbox", "state": if state == "finished" { "moved" } else { "moving" } }] })
}

#[test]
fn an_older_hub_offers_no_wizard_and_is_never_asked_for_a_run() {
    let wire = Rc::new(RefCell::new(Wire::default()));
    let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
    hello(&wire, false, json!([ssh("devbox")]));
    c.pump();
    assert!(!c.tailnet_migrate_offered());
    assert_eq!(sent(&wire, attach::names::TAILNET_MIGRATION_GET), 0);
    assert!(!c.tailnet_wizard_open(None) && !c.tailnet_plan());
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 0);
}

#[test]
fn the_wizard_checks_then_moves_the_chosen_targets_with_one_operation_id_and_never_sends_it_twice() {
    let (mut c, wire) = attached(json!([ssh("devbox"), ssh("gaming"), ssh("ubuntu")]));
    assert!(c.tailnet_migrate_offered());
    assert!(c.tailnet_wizard_open(None));
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 1);
    assert!(!c.tailnet_plan(), "one check at a time");
    assert!(!c.tailnet_wizard_page(Page::Review), "nothing to review before the check answers");
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    assert_eq!(c.state.tailnet.plan.ready(), 2);
    c.tailnet_wizard_tick(&TargetId::new("gaming"));
    let w = c.state.tailnet.wizard.as_ref().unwrap();
    assert_eq!(w.chosen(c.state.tailnet.plan.ok().unwrap()), [TargetId::new("devbox")], "the distro goes with its PC");
    c.tailnet_wizard_tick(&TargetId::new("gaming"));
    // A linger fix is ticked only after Move anyway?.
    c.tailnet_wizard_tick(&TargetId::new("buildsrv"));
    assert_eq!(c.state.tailnet.wizard.as_ref().unwrap().asking_anyway, Some(TargetId::new("buildsrv")));
    c.tailnet_wizard_anyway(&TargetId::new("buildsrv"), true);
    c.tailnet_wizard_pick("node:n4", &TargetId::new("nas-admin"));
    assert!(c.tailnet_wizard_page(Page::Review));
    c.tailnet_wizard_options(None, Some(true));
    assert!(!c.tailnet_run(RunCallKind::Stop), "no run yet");
    assert!(c.tailnet_migrate());
    assert!(!c.tailnet_migrate(), "Move is pressed once");
    let (_, params) = last(&wire, attach::names::TAILNET_MIGRATE);
    assert_eq!(params["targets"], json!(["devbox", "buildsrv", "gaming", "ubuntu", "nas-admin"]));
    assert_eq!(params["anyway"], json!(["buildsrv"]));
    assert_eq!((params["removeKey"].as_bool(), params["waitIdle"].as_bool()), (Some(true), Some(true)));
    let op = params["opId"].as_str().unwrap().to_owned();
    assert!(!op.is_empty());
    answer(&wire, attach::names::TAILNET_MIGRATE, run(&op, "running"));
    c.pump();
    assert_eq!(c.state.tailnet.wizard.as_ref().unwrap().page, Page::Run);
    assert_eq!(c.state.tailnet.run.as_ref().unwrap().op_id.as_str(), op);
    let mut done = run(&op, "finished");
    done["targets"][0]["needs"] = json!([{ "kind": "linger", "message": "Linger is off.", "command": "sudo loginctl enable-linger me" }]);
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": done }));
    c.pump();
    assert!(crate::tailnet_wizard::over(c.state.tailnet.run.as_ref().unwrap()));
    assert_eq!(c.state.tailnet.warnings[&TargetId::new("devbox")][0].message, "Linger is off.", "kept on the moved row");
    assert_eq!(sent(&wire, attach::names::TAILNET_MIGRATE), 1);
}

#[test]
fn a_lost_answer_to_the_move_is_not_known_and_the_hubs_run_is_found_after_reattaching() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    c.tailnet_wizard_open(None);
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    c.tailnet_wizard_page(Page::Review);
    c.tailnet_migrate();
    let op = last(&wire, attach::names::TAILNET_MIGRATE).1["opId"].as_str().unwrap().to_owned();
    c.connection_lost();
    let w = c.state.tailnet.wizard.as_ref().unwrap();
    assert!(matches!(&w.start, Some(Start::Failed { uncertain: true, .. })));
    assert!(!c.tailnet_migrate(), "never sent again");
    // Attach again: the hub says what it is running.
    let wire2 = Rc::new(RefCell::new(Wire::default()));
    c.rebind(Box::new(Mock(wire2.clone())));
    hello(&wire2, true, json!([ssh("devbox")]));
    c.pump();
    answer(&wire2, attach::names::TAILNET_MIGRATION_GET, json!({ "migration": run(&op, "running") }));
    c.pump();
    assert_eq!(sent(&wire2, attach::names::TAILNET_MIGRATE), 0);
    let w = c.state.tailnet.wizard.as_ref().unwrap();
    assert_eq!((w.page, &w.start), (Page::Run, &None), "the run shows; nothing was sent again");
}

#[test]
fn a_refused_move_is_shown_and_may_be_pressed_again_as_a_new_operation() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    c.tailnet_wizard_open(None);
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    c.tailnet_wizard_page(Page::Review);
    c.tailnet_migrate();
    let first = last(&wire, attach::names::TAILNET_MIGRATE).1["opId"].clone();
    fail(&wire, attach::names::TAILNET_MIGRATE, "tailnet_unavailable", "Another move is under way.");
    c.pump();
    assert!(matches!(&c.state.tailnet.wizard.as_ref().unwrap().start, Some(Start::Failed { uncertain: false, .. })));
    c.tailnet_wizard_page(Page::Choose);
    c.tailnet_wizard_page(Page::Review);
    assert!(c.tailnet_migrate(), "the user pressed Move again");
    assert_ne!(last(&wire, attach::names::TAILNET_MIGRATE).1["opId"], first, "each press is its own operation");
}

#[test]
fn stop_continue_and_close_name_the_run_once_each_and_a_lost_one_is_shown() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": run("op-7", "paused") }));
    c.pump();
    assert!(c.tailnet_wizard_open(None));
    assert_eq!(c.state.tailnet.wizard.as_ref().unwrap().page, Page::Run, "opens on the run");
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 0);
    assert!(c.tailnet_run(RunCallKind::Continue));
    assert!(!c.tailnet_run(RunCallKind::Stop), "one at a time");
    assert_eq!(last(&wire, attach::names::TAILNET_MIGRATE_CONTINUE).1, json!({ "opId": "op-7" }));
    c.connection_lost();
    assert_eq!(c.state.tailnet.run_call.as_ref().unwrap().failed.as_ref().map(|f| f.1), Some(true));
    assert_eq!(sent(&wire, attach::names::TAILNET_MIGRATE_CONTINUE), 1, "not re-sent");

    let (mut c, wire) = attached(json!([ssh("devbox")]));
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": run("op-8", "finished") }));
    c.pump();
    c.tailnet_wizard_open(None);
    assert!(c.tailnet_run(RunCallKind::Close));
    answer(&wire, attach::names::TAILNET_MIGRATION_CLOSE, json!({}));
    c.pump();
    assert!(c.state.tailnet.run.is_none() && c.state.tailnet.wizard.is_none());
}

#[test]
fn a_run_closed_in_another_window_closes_its_done_page_here() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": run("op-8", "finished") }));
    c.pump();
    c.tailnet_wizard_open(None);
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({}));
    c.pump();
    assert!(c.state.tailnet.run.is_none() && c.state.tailnet.wizard.is_none());
}

#[test]
fn move_the_rest_ticks_only_what_the_run_did_not_start() {
    let (mut c, wire) = attached(json!([ssh("devbox"), ssh("gaming")]));
    let r = json!({ "opId": "op-1", "state": "interrupted", "removeKey": true, "waitIdle": false, "startedAtMs": 1, "targets": [
        { "id": "devbox", "name": "devbox", "machine": "devbox", "state": "notKnown" },
        { "id": "gaming", "name": "gaming", "machine": "gaming", "state": "notStarted" }] });
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": r }));
    c.pump();
    c.tailnet_wizard_open(None);
    c.tailnet_wizard_again(true);
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    let w = c.state.tailnet.wizard.as_ref().unwrap();
    assert_eq!(w.chosen(c.state.tailnet.plan.ok().unwrap()), [TargetId::new("gaming")]);
}

#[test]
fn the_quiet_check_runs_at_most_once_an_hour_and_not_when_dismissed() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    c.tailnet_quiet_check(true);
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 0);
    c.tailnet_quiet_check(false);
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    c.tailnet_quiet_check(false);
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 1, "not again within the hour");
    c.state.tailnet.plan.asked_at = std::time::Instant::now().checked_sub(crate::tailnet_wizard::QUIET_CHECK_EVERY);
    c.tailnet_quiet_check(false);
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 2);
}

#[test]
fn back_to_ssh_has_its_own_operation_id_and_a_lost_answer_is_not_sent_again() {
    let (mut c, wire) = attached(json!([moved("box"), ssh("other")]));
    let b = TargetId::new("box");
    assert!(!c.tailnet_revert(&TargetId::new("other")), "only a target with a kept SSH route");
    assert!(c.tailnet_revert(&b));
    assert!(!c.tailnet_revert(&b), "one operation at a time");
    let (_, params) = last(&wire, attach::names::TAILNET_REVERT);
    assert_eq!(params["id"], "box");
    assert!(params["opId"].as_str().is_some_and(|o| !o.is_empty()));
    c.connection_lost();
    let op = c.state.tailnet.op.as_ref().unwrap();
    assert!(matches!(&op.outcome, Some(crate::tailnet_targets::TailnetOutcome::Failed { uncertain: true, message }) if message.contains("switched back to SSH") && message.contains("not known")));
    assert_eq!(sent(&wire, attach::names::TAILNET_REVERT), 1);

    let (mut c, wire) = attached(json!([moved("box")]));
    c.tailnet_revert(&b);
    answer(&wire, attach::names::TAILNET_REVERT, json!({ "target": ssh("box"), "setupNeeded": true, "note": "box still lists this hub." }));
    c.pump();
    assert!(matches!(c.state.target(&b).unwrap().entry.transport, TargetTransport::Ssh(_)));
    assert!(matches!(&c.state.tailnet.op.as_ref().unwrap().outcome, Some(crate::tailnet_targets::TailnetOutcome::Reverted { setup_needed: true, .. })));
}

#[test]
fn forget_ssh_route_drops_it_from_the_row() {
    let (mut c, wire) = attached(json!([moved("box")]));
    let b = TargetId::new("box");
    assert!(c.tailnet_forget_ssh(&b));
    let mut entry = moved("box");
    entry.as_object_mut().unwrap().remove("previousSsh");
    answer(&wire, attach::names::TAILNET_FORGET_SSH, json!({ "target": entry }));
    c.pump();
    assert!(c.state.target(&b).unwrap().entry.previous_ssh.is_none());
    assert!(!c.tailnet_forget_ssh(&b), "nothing left to forget");
}

#[test]
fn a_node_side_chosen_while_the_check_is_out_drops_that_answer_and_asks_again() {
    let (mut c, wire) = attached(json!([ssh("devbox")]));
    c.tailnet_wizard_open(None);
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 1);
    c.tailnet_wizard_side("pc:gaming-pc", HubTailnetNodeSide::Distro { distro: "Ubuntu".into() });
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 1, "one check at a time");
    assert!(c.state.tailnet.plan.again);
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    assert!(c.state.tailnet.plan.result.is_none(), "the answer for the old side is not shown");
    assert!(c.state.tailnet.plan.asking);
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 2);
    let (_, params) = last(&wire, attach::names::TAILNET_PLAN);
    assert_eq!(params["choices"][0]["machine"], "pc:gaming-pc");
    assert_eq!(params["choices"][0]["side"]["distro"], "Ubuntu");
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    assert!(c.state.tailnet.plan.ok().is_some() && !c.state.tailnet.plan.again);
}

#[test]
fn check_on_a_not_known_row_asks_the_read_only_check_and_move_one_ticks_it_alone() {
    let (mut c, wire) = attached(json!([ssh("devbox"), ssh("gaming")]));
    let r = json!({ "opId": "op-1", "state": "interrupted", "removeKey": true, "waitIdle": false, "startedAtMs": 1, "targets": [
        { "id": "devbox", "name": "devbox", "machine": "devbox", "state": "notKnown" }] });
    notify(&wire, attach::names::TAILNET_MIGRATION, json!({ "migration": r }));
    c.pump();
    c.tailnet_wizard_open(None);
    c.tailnet_wizard_check(&TargetId::new("devbox"));
    assert_eq!(sent(&wire, attach::names::TAILNET_PLAN), 1);
    assert_eq!(sent(&wire, attach::names::TAILNET_MIGRATE), 0, "nothing is sent again");
    assert!(c.state.tailnet.wizard.as_ref().unwrap().checked.contains(&TargetId::new("devbox")));
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    c.tailnet_wizard_move_one(&TargetId::new("devbox"));
    answer(&wire, attach::names::TAILNET_PLAN, plan());
    c.pump();
    let w = c.state.tailnet.wizard.as_ref().unwrap();
    assert_eq!(w.page, Page::Choose);
    assert_eq!(w.chosen(c.state.tailnet.plan.ok().unwrap()), [TargetId::new("devbox")]);
}
