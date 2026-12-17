//! The mesh relay: store before acknowledging, deduplicate by message id, hold while the
//! destination is offline (across a hub restart), deliver exactly once, hand the receipt
//! back, keep rosters current, and route `mesh/query`.

mod support;

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_protocol::attach::ConnectionStatus;
use hird_protocol::rpc::ErrorObject;
use hird_protocol::{Address, MeshMessage, MeshMessageKind, MessageId, ReceiptStatus, TargetId, ThreadId, Timestamp};

fn message(id: &str, from: &TargetId, to: &TargetId) -> MeshMessage {
    MeshMessage {
        id: MessageId::new(id),
        from: Address::new(from, &ThreadId::new("sender")),
        sender_skips_approvals: None,
        to: Address::new(to, &ThreadId::new("recipient")),
        kind: MeshMessageKind::Message,
        text: "please review the decoder".into(),
        in_reply_to: None,
        sent_at: Timestamp::new("2026-01-01T00:00:00Z"),
        seq: 1,
        root: None,
        delivery: None,
        report_reminder: None,
        sender_project: None,
    }
}

fn answer(fake: &FakeDaemon, id: i64) -> Result<Value, ErrorObject> {
    let mut out = None;
    wait_until("the hub's answer", || {
        out = fake.peer_answer(id);
        out.is_some()
    });
    out.unwrap()
}

fn receipt_status(v: &Value) -> String {
    v["receipt"]["status"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn a_relayed_message_survives_the_destination_being_offline_and_is_delivered_exactly_once() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let (a, b) = {
        let c = hub.client();
        let a = c.add_target("alpha").id;
        let b = c.add_target("beta").id;
        c.wait_status(&a, ConnectionStatus::Connected);
        c.wait_status(&b, ConnectionStatus::Connected);
        beta.set_offline(true);
        c.wait_status(&b, ConnectionStatus::Offline);
        (a, b)
    };
    let m = message("m1", &a, &b);

    // Stored before it is acknowledged; queued because the destination is offline.
    let first = answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    assert_eq!(receipt_status(&first), "queued");
    assert_eq!(first["receipt"]["reason"], "targetOffline");
    // The source's outbox retries until acknowledged: a duplicate is harmless.
    let dup = answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    assert_eq!(receipt_status(&dup), "queued");

    // Once acknowledged, the relay queue is the only copy: it survives the hub restarting.
    hub.shutdown();
    let relay = hird_hub::relay::RelayQueue::open(&home.paths().relay_file()).unwrap();
    assert_eq!(relay.state(&m.id).unwrap(), Some(("queued".to_owned(), false)));
    drop(relay);
    let hub = home.start();
    let c = hub.client();
    c.wait_status(&a, ConnectionStatus::Connected);
    let again = answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    assert_eq!(receipt_status(&again), "queued");
    assert!(beta.deliver_calls().is_empty());

    // The destination comes back: delivered once, and the source gets the receipt.
    beta.set_offline(false);
    c.call(hird_hub::protocol::names::TARGETS_RECONNECT, json!({ "id": b })).unwrap();
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("delivered", || beta.mailbox().len() == 1);
    wait_until("receipt handed back", || alpha.receipts().iter().any(|r| r.message_id == m.id));
    let receipt = alpha.receipts().into_iter().find(|r| r.message_id == m.id).unwrap();
    assert_eq!(receipt.receipt.status, ReceiptStatus::Delivered);
    assert_eq!(beta.mailbox()[0].text, m.text);

    // A late duplicate after delivery is answered from the queue and not delivered again.
    let late = answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    assert_eq!(receipt_status(&late), "delivered");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(beta.deliver_calls().len(), 1, "exactly one mesh/deliver");
    wait_until("nothing in flight", || {
        c.call(hird_hub::protocol::names::STATUS, json!({})).unwrap()["busy"]["messagesInFlight"] == 0
    });
}

#[test]
fn a_final_harness_receipt_can_only_come_from_the_recipient_target() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);

    let m = message("m-peer", &a, &b);
    answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    wait_until("mailbox receipt", || alpha.receipts().iter().any(|r| r.message_id == m.id));
    let terminal = json!({ "messageId": m.id, "receipt": { "status": "outcomeUnknown", "detail": "the reply was lost" } });
    let method = hird_protocol::methods::names::MESH_DELIVERY_RECEIPT;
    answer(&alpha, alpha.originate(method, terminal.clone()).unwrap()).unwrap();
    assert_eq!(receipt_status(&answer(&alpha, alpha.relay(&m).unwrap()).unwrap()), "delivered");

    answer(&beta, beta.originate(method, terminal.clone()).unwrap()).unwrap();
    wait_until("final receipt", || alpha.receipts().iter().any(|r| r.message_id == m.id && r.receipt.status == ReceiptStatus::OutcomeUnknown));
    answer(&beta, beta.originate(method, terminal).unwrap()).unwrap();
    assert_eq!(receipt_status(&answer(&alpha, alpha.relay(&m).unwrap()).unwrap()), "outcomeUnknown");
    assert_eq!(beta.deliver_calls().len(), 1);
}

#[test]
fn a_message_to_an_online_destination_is_delivered_at_once_and_failures_are_receipted() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);

    let m = message("m2", &a, &b);
    let r = answer(&alpha, alpha.relay(&m).unwrap()).unwrap();
    assert_eq!(receipt_status(&r), "queued");
    assert!(r["receipt"].get("reason").is_none(), "the destination is online");
    wait_until("delivered", || beta.mailbox().iter().any(|x| x.id == m.id));
    wait_until("receipt", || alpha.receipts().iter().any(|x| x.message_id == m.id));

    // An unknown destination fails at once, in the answer itself.
    let unknown = message("m3", &a, &TargetId::new("tnowhere"));
    let r = answer(&alpha, alpha.relay(&unknown).unwrap()).unwrap();
    assert_eq!(receipt_status(&r), "failed");
    assert_eq!(r["receipt"]["reason"], "unknownAddress");

    // A sender address on another target is refused: the hub only relays a target's own.
    let forged = message("m4", &b, &a);
    let e = answer(&alpha, alpha.relay(&forged).unwrap()).unwrap_err();
    assert_eq!(e.code.as_str(), "policy_denied");

    // A transient delivery failure keeps the message queued; it is delivered on reconnect.
    beta.set_deliver_fails(true);
    let m5 = message("m5", &a, &b);
    answer(&alpha, alpha.relay(&m5).unwrap()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!beta.mailbox().iter().any(|x| x.id == m5.id));
    beta.set_deliver_fails(false);
    beta.kill_connections();
    wait_until("delivered after reconnect", || beta.mailbox().iter().any(|x| x.id == m5.id));
}

#[test]
fn rosters_are_kept_current_and_queries_are_routed() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    wait_until("first roster", || alpha.rosters().last().is_some_and(|r| r.self_id == a && r.targets.len() == 1));
    let b = c.add_target("beta").id;
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("roster lists beta reachable", || {
        alpha.rosters().last().is_some_and(|r| r.targets.iter().any(|t| t.id == b && t.reachable))
    });
    assert!(beta.rosters().last().is_some_and(|r| r.self_id == b && r.self_name.as_str() == "beta"));

    // mesh/query from alpha, answered by beta.
    let caller = Address::new(&a, &ThreadId::new("sender"));
    let q = json!({ "caller": caller, "target": b, "query": { "tool": "listThreads" } });
    let r = answer(&alpha, alpha.originate("mesh/query", q.clone()).unwrap()).unwrap();
    assert_eq!(r["tool"], "listThreads");
    assert_eq!(beta.queries(), 1);

    // beta goes offline: the roster says so, and queries fail clearly.
    beta.set_offline(true);
    c.wait_status(&b, ConnectionStatus::Offline);
    wait_until("roster marks beta unreachable", || {
        alpha.rosters().last().is_some_and(|r| r.targets.iter().any(|t| t.id == b && !t.reachable))
    });
    let e = answer(&alpha, alpha.originate("mesh/query", q).unwrap()).unwrap_err();
    assert_eq!(e.code.as_str(), "target_offline");
}

/// Removing a target leaves no receipt nobody can collect: one owed to the removed target, or
/// to the hub's own notices. Otherwise the relay counts it in flight for good and the hub
/// never exits for idleness.
#[test]
fn removing_a_target_leaves_no_receipt_owed_to_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let mut q = hird_hub::relay::RelayQueue::open(&dir.path().join("relay.db")).unwrap();
    let (s, d, other) = (TargetId::new("s"), TargetId::new("d"), TargetId::new("o"));
    // S's message waits for D; a hub notice for S waits too; D's message waits for O.
    q.accept(&s, Some(&d), &message("m1", &s, &d), false).unwrap();
    q.accept(&hird_hub::relay::system_source(), Some(&s), &message("n1", &d, &s), false).unwrap();
    q.accept(&d, Some(&other), &message("m2", &d, &other), false).unwrap();

    // D is removed: S is owed m1's failure receipt, which it can still collect.
    let owed = q.fail_for_removed(&d).unwrap();
    assert_eq!(owed.iter().map(|(t, m, _)| (t.as_str(), m.as_str())).collect::<Vec<_>>(), vec![("s", "m1")]);
    // S is removed too: nothing is owed to it, nor to the hub's notice.
    q.fail_for_removed(&s).unwrap();
    // m2 still waits for O; delivered, it owes the removed D nothing.
    assert_eq!(q.in_flight().unwrap(), 1);
    let delivered = hird_hub::relay::receipt(ReceiptStatus::Delivered, None, None);
    assert_eq!(q.finish(&MessageId::new("m2"), &delivered).unwrap(), None);
    assert_eq!(q.in_flight().unwrap(), 0);
}
