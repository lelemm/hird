//! Negotiation (overlap, no overlap both ways, frozen-core behaviour), the client session
//! driven by a scripted daemon, and the flows.

// Test code: small index casts and by-value helpers keep the tests readable.
#![allow(clippy::cast_possible_truncation, clippy::needless_pass_by_value, clippy::type_complexity)]

use serde_json::{Value, json};
use hird_protocol::dialect::{self, OlderSide, SUPPORTED, negotiate, testing::range};
use hird_protocol::flows::{self, FlowStep, OpenThread, OpenThreadFlow, StartThread};
use hird_protocol::frame::{Frame, FrameDecoder, encode_data_frame, encode_message_frame};
use hird_protocol::methods::{self, Method};
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};
use hird_protocol::session::{ClientSession, SessionError, SessionEvent};
use hird_protocol::*;

fn answer_json(n: &dialect::Negotiated) -> Value {
    serde_json::to_value(n.answer()).unwrap()
}

#[test]
fn overlap_agrees_on_the_lower_maximum() {
    // The example in docs/09: UI 5–8, daemon 3–6 → 6.
    let daemon = negotiate(range(3, 6), range(5, 8)).unwrap();
    assert_eq!(answer_json(&daemon), json!({ "min": 3, "max": 6, "agreed": 6 }));
    assert!(daemon.local_is_older() && !daemon.peer_is_older());
    let ui = dialect::confirm(range(5, 8), &serde_json::from_value(answer_json(&daemon)).unwrap()).unwrap();
    assert!(ui.peer_is_older(), "the UI adapts to the older daemon");
    // Touching ranges.
    assert!(negotiate(range(1, 3), range(3, 9)).is_ok());
    // Identical.
    assert!(!negotiate(SUPPORTED, SUPPORTED).unwrap().peer_is_older());
}

#[test]
fn no_overlap_in_either_direction_says_which_side_is_too_old() {
    // The daemon is too old for the UI.
    let err = negotiate(range(1, 2), range(5, 8)).unwrap_err();
    assert_eq!(err.older_side(), OlderSide::Local);
    let object = err.to_error_object();
    assert_eq!(object.code, ErrorCode::ProtocolUnsupported);
    assert_eq!(object.data.as_ref().unwrap()["tooOld"], "daemon");
    assert_eq!(object.data.as_ref().unwrap()["daemon"], json!({ "min": 1, "max": 2 }));
    assert_eq!(object.data.as_ref().unwrap()["client"], json!({ "min": 5, "max": 8 }));
    assert_eq!(dialect::describe_unsupported(&object), Some(OlderSide::Remote), "seen from the client");
    // The UI is too old for the daemon.
    let err = negotiate(range(7, 9), range(1, 4)).unwrap_err();
    assert_eq!(err.older_side(), OlderSide::Remote);
    assert_eq!(err.to_error_object().data.unwrap()["tooOld"], "client");
    assert!(err.message().contains("7–9") && err.message().contains("1–4"));
    // Inverted ranges never agree.
    assert!(negotiate(range(3, 1), range(1, 3)).is_err());
    // Not a protocol_unsupported error.
    assert_eq!(dialect::describe_unsupported(&ErrorObject::new(ErrorCode::ThreadInUse, "x")), None);
}

#[test]
fn a_daemon_that_agrees_the_wrong_version_is_refused() {
    let wrong: dialect::AgreedProtocol = serde_json::from_value(json!({ "min": 1, "max": 5, "agreed": 2 })).unwrap();
    assert!(dialect::confirm(range(1, 5), &wrong).is_err());
}

#[test]
fn the_supported_range_selects_the_current_dialect() {
    let n = negotiate(SUPPORTED, SUPPORTED).unwrap();
    let selected = dialect::select(&n).expect("current dialect");
    assert_eq!(selected.schema_hash(), dialect::CURRENT.schema_hash());
    assert_eq!(selected.schema_hash(), codegen::SCHEMA_HASH_V1);
    // A version with no dialect selects nothing.
    let future = negotiate(range(40, 41), range(40, 41)).unwrap();
    assert!(dialect::select(&future).is_none());
}

// ── A scripted daemon ─────────────────────────────────────────────────────────────────────

struct Daemon {
    decoder: FrameDecoder,
}

impl Daemon {
    fn new() -> Self {
        Self { decoder: FrameDecoder::new() }
    }

    /// Everything the session wants to send, as messages (data frames as `(stream, bytes)`).
    fn take(&mut self, session: &mut ClientSession) -> (Vec<Message>, Vec<(StreamId, Vec<u8>)>) {
        let mut messages = Vec::new();
        let mut data = Vec::new();
        while let Some(bytes) = session.poll_transmit() {
            for frame in self.decoder.decode(&bytes).unwrap() {
                match frame {
                    Frame::Message(payload) => messages.push(Message::from_json(&payload).unwrap()),
                    Frame::Data { stream, bytes } => data.push((stream, bytes)),
                }
            }
        }
        (messages, data)
    }
}

fn send(session: &mut ClientSession, message: &Message) -> Vec<SessionEvent> {
    let mut bytes = Vec::new();
    encode_message_frame(&message.to_json(), &mut bytes).unwrap();
    // Deliver in two pieces to exercise the session's incremental decoding.
    let split = bytes.len() / 2;
    let mut events = session.receive(&bytes[..split]).unwrap();
    events.extend(session.receive(&bytes[split..]).unwrap());
    events
}

fn client() -> ClientInfo {
    ClientInfo { name: "hird".into(), version: "0.1.0".into(), host: Some("laptop".into()), id: Some(ClientId::new("c1")) }
}

fn initialize_result(agreed: Value, hash: &str) -> Value {
    json!({
        "protocol": agreed, "schemaHash": hash,
        "daemon": { "build": "0.1.0+test", "stateFormat": 1 },
        "target": { "os": "linux", "arch": "x86_64", "hostname": "devbox", "user": "me", "home": "/home/me" }
    })
}

fn ready_session() -> (ClientSession, Daemon) {
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, method, params } = &messages[0] else { panic!() };
    assert_eq!(method, "initialize", "initialize is the first message");
    let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
    let n = negotiate(SUPPORTED, params.protocol).unwrap();
    let events = send(
        &mut session,
        &Message::Response { id: id.clone(), result: initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1) },
    );
    let [SessionEvent::Ready(info)] = events.as_slice() else { panic!("{events:?}") };
    assert!(info.schema_hash_matches && !info.daemon_is_older);
    assert_eq!(info.target.hostname, "devbox");
    (session, daemon)
}

#[test]
fn nothing_but_the_frozen_calls_is_sent_before_the_handshake() {
    let mut session = ClientSession::new(client());
    let params = TurnInterruptParams { thread_id: ThreadId::new("t"), turn_id: TurnId::new("u"), hold: None };
    assert!(matches!(session.request::<methods::TurnInterrupt>(&params), Err(SessionError::NotReady(_))));
    assert!(session.request::<methods::DaemonStatus>(&Empty {}).is_ok(), "daemon/status is always allowed");
    assert!(session.request::<methods::Initialize>(&InitializeParams { protocol: SUPPORTED, client: client(), message_chunks: None, workflow_cards: None, client_features: None, compression: None }).is_err());
}

#[test]
fn only_a_daemon_that_accepts_chunks_gets_large_requests() {
    let large = "💬\n".repeat(250_000);
    let (mut legacy, _) = ready_session();
    assert!(matches!(legacy.request_value("ping", json!({ "large": large })), Err(SessionError::Frame(_))));
    assert!(legacy.poll_transmit().is_none());

    let mut session = ClientSession::new(client());
    let (messages, _) = Daemon::new().take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    assert_eq!(params["messageChunks"], true);
    let negotiated = negotiate(SUPPORTED, SUPPORTED).unwrap();
    let mut init = initialize_result(answer_json(&negotiated), codegen::SCHEMA_HASH_V1);
    init["messageChunks"] = json!(true);
    send(&mut session, &Message::Response { id: id.clone(), result: init });
    let id = session.request_value("ping", json!({ "large": large })).unwrap();
    let mut decoder = hird_protocol::message_chunks::Decoder::new(true);
    let mut count = 0;
    while let Some(bytes) = session.poll_transmit() {
        count += 1;
        assert!(bytes.len() <= 17 * 1024);
        decoder.push(&bytes);
    }
    assert!(count > 1);
    let Some(Frame::Message(payload)) = decoder.next_frame().unwrap() else { panic!() };
    assert_eq!(Message::from_json(&payload).unwrap(), Message::request(id, "ping", json!({ "large": large })));
}

#[test]
fn after_a_failed_negotiation_only_status_and_handover_work() {
    let mut session = ClientSession::with_range(range(7, 9), client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, .. } = &messages[0] else { panic!() };
    let error = negotiate(SUPPORTED, range(7, 9)).unwrap_err().to_error_object();
    let events = send(&mut session, &Message::Error { id: Some(id.clone()), error });
    let [SessionEvent::NegotiationFailed { older, error }] = events.as_slice() else { panic!("{events:?}") };
    assert_eq!(*older, Some(OlderSide::Remote), "the daemon is the side that is too old");
    assert_eq!(error.code, ErrorCode::ProtocolUnsupported);
    assert!(!session.is_ready());
    // The frozen calls still work …
    let status = session.request::<methods::DaemonStatus>(&Empty {}).unwrap();
    let handover = session
        .request::<methods::DaemonHandover>(&DaemonHandoverParams { when: HandoverWhen::Idle })
        .unwrap();
    // … and nothing else does.
    assert!(matches!(session.request::<methods::Ping>(&Empty {}), Err(SessionError::NotReady(_))));
    let (messages, _) = daemon.take(&mut session);
    assert_eq!(messages.iter().filter_map(Message::method).collect::<Vec<_>>(), ["daemon/status", "daemon/handover"]);
    // Their answers decode without a dialect.
    let events = send(
        &mut session,
        &Message::Response {
            id: status,
            result: json!({ "build": "0.0.1", "protocol": { "min": 1, "max": 1 }, "stateFormat": 1,
                             "busy": { "runningTurns": 1, "pendingRequests": 0, "attachedClients": 2 } }),
        },
    );
    let [SessionEvent::Response { outcome: Ok(result), method, .. }] = events.as_slice() else { panic!() };
    assert_eq!(*method, "daemon/status");
    let status: DaemonStatusResult = session.decode::<methods::DaemonStatus>(result.clone()).unwrap();
    assert_eq!(status.busy.running_turns, 1);
    let events = send(&mut session, &Message::Response { id: handover, result: json!({ "state": "scheduled" }) });
    let [SessionEvent::Response { outcome: Ok(result), .. }] = events.as_slice() else { panic!() };
    assert_eq!(session.decode::<methods::DaemonHandover>(result.clone()).unwrap().state, HandoverState::Scheduled);
}

#[test]
fn a_daemon_reporting_an_inconsistent_agreement_fails_the_handshake() {
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, .. } = &messages[0] else { panic!() };
    let events = send(
        &mut session,
        &Message::Response { id: id.clone(), result: initialize_result(json!({ "min": 1, "max": 9, "agreed": 9 }), "x") },
    );
    assert!(matches!(events.as_slice(), [SessionEvent::NegotiationFailed { .. }]));
}

#[test]
fn a_mismatched_schema_hash_is_reported_not_fatal() {
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, .. } = &messages[0] else { panic!() };
    let n = negotiate(SUPPORTED, SUPPORTED).unwrap();
    let events = send(&mut session, &Message::Response { id: id.clone(), result: initialize_result(answer_json(&n), "0000") });
    let [SessionEvent::Ready(info)] = events.as_slice() else { panic!() };
    assert!(!info.schema_hash_matches);
    assert!(session.is_ready());
}

#[test]
fn requests_notifications_peer_requests_and_data_after_the_handshake() {
    let (mut session, mut daemon) = ready_session();

    // A typed request goes out through the dialect, and its typed result comes back.
    let params = TurnStartParams {
        message_device: None,
        op_id: OpId::new("op-1"),
        thread_id: ThreadId::new("codex:1"),
        input: vec![InputPart::text("hello")],
        model: None,
        effort: None,
        delivery: None,
        mode: None,
        fast: Some(true),
        ultrafast: None,
    };
    let id = session.request::<methods::TurnStart>(&params).unwrap();
    let (messages, _) = daemon.take(&mut session);
    let [Message::Request { method, params: wire, .. }] = messages.as_slice() else { panic!() };
    assert_eq!(method, methods::TurnStart::NAME);
    assert_eq!(wire["input"][0], json!({ "type": "text", "text": "hello" }));
    assert_eq!(wire["fast"], json!(true), "fast mode goes with the turn (D125)");
    let events = send(&mut session, &Message::Response { id, result: json!({ "turnId": "u1" }) });
    let [SessionEvent::Response { outcome: Ok(result), .. }] = events.as_slice() else { panic!() };
    assert_eq!(session.decode::<methods::TurnStart>(result.clone()).unwrap().turn_id, TurnId::new("u1"));

    // Errors pass through with their code.
    let id = session.request::<methods::Ping>(&Empty {}).unwrap();
    let events = send(
        &mut session,
        &Message::Error { id: Some(id), error: ErrorObject::new(ErrorCode::ThreadInUse, "in use on laptop-2") },
    );
    assert!(matches!(&events[..], [SessionEvent::Response { outcome: Err(e), .. }] if e.code == ErrorCode::ThreadInUse));

    // Notifications are decoded by the dialect.
    let events = send(
        &mut session,
        &Message::notification(
            "thread/event",
            json!({ "threadId": "codex:1", "epoch": 1, "seq": 5, "event": { "type": "controlChanged", "control": "mine" } }),
        ),
    );
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::ThreadEvent(e))] if e.seq == Seq(5)));
    let events = send(&mut session, &Message::notification("zz/future", json!({ "a": 1 })));
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::Other { .. })]));

    // An upload: data goes out under credit; `stream/credit` from the daemon releases more.
    session.open_stream(StreamId(3), 10).unwrap();
    session.send_data(StreamId(3), vec![7; 25]).unwrap();
    let (_, data) = daemon.take(&mut session);
    assert_eq!(data.iter().map(|(_, b)| b.len()).sum::<usize>(), 10);
    let _ = send(&mut session, &Message::notification("stream/credit", json!({ "stream": 3, "bytes": 100 })));
    let (_, data) = daemon.take(&mut session);
    assert_eq!(data.iter().map(|(_, b)| b.len()).sum::<usize>(), 15);

    // Inbound data frames are surfaced.
    let mut bytes = Vec::new();
    encode_data_frame(StreamId(8), b"thumb", &mut bytes).unwrap();
    assert!(matches!(&session.receive(&bytes).unwrap()[..], [SessionEvent::Data { stream: StreamId(8), .. }]));

    // A daemon-originated mesh request is surfaced and answered; an unknown one is refused.
    let relay = json!({ "message": { "id": "m1", "from": "a/codex:1", "to": "b/claude:2", "kind": "message",
                                      "text": "done", "sentAt": "2026-11-20T00:00:00Z", "seq": 1 } });
    let events = send(&mut session, &Message::request(RpcId::Number(1), "mesh/relay", relay));
    let [SessionEvent::PeerRequest { id, method, request: dialect::PeerRequest::MeshRelay(params) }] = events.as_slice()
    else {
        panic!("{events:?}")
    };
    assert_eq!(params.message.text, "done");
    session
        .respond(id.clone(), method, Ok(serde_json::to_value(MeshReceiptResult { receipt: Receipt { status: ReceiptStatus::Queued, reason: Some(ReceiptReason::TargetOffline), detail: None, handling: None } }).unwrap()))
        .unwrap();
    let events = send(&mut session, &Message::request(RpcId::Number(2), "zz/whatever", json!({})));
    assert!(events.is_empty());
    let (messages, _) = daemon.take(&mut session);
    assert!(matches!(&messages[0], Message::Response { id: RpcId::Number(1), result } if result["receipt"]["status"] == "queued"));
    assert!(matches!(&messages[1], Message::Error { id: Some(RpcId::Number(2)), error } if error.code == ErrorCode::MethodNotFound));

    // A response to nothing we sent is an error.
    let mut bytes = Vec::new();
    encode_message_frame(&Message::Response { id: RpcId::Number(999), result: json!({}) }.to_json(), &mut bytes).unwrap();
    assert!(matches!(session.receive(&bytes), Err(SessionError::UnknownResponse(_))));
}

#[test]
fn capabilities_are_folded_through_the_dialect_features() {
    let (session, _) = ready_session();
    let mut caps = vec![Capability::Steer, Capability::MeshTools, Capability::Unknown("zz".into())];
    session.fold_capabilities(&mut caps);
    assert_eq!(caps.len(), 3, "the current version withholds nothing");
    let withholding = dialect::FeatureSet::withholding(&[Capability::Steer]);
    withholding.fold(&mut caps);
    assert_eq!(caps, vec![Capability::MeshTools, Capability::Unknown("zz".into())]);
}

/// P352: only a `hirdd` that advertises `budgetTimeLimit` is sent `setTimeLimit`.
#[test]
fn the_budget_time_limit_is_a_negotiated_feature() {
    let (session, _) = ready_session();
    assert!(!session.features().unwrap().allows(&Capability::BudgetTimeLimit), "an older hirdd does not advertise it");
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
    let n = negotiate(SUPPORTED, params.protocol).unwrap();
    let mut result = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
    result["features"] = json!(["portForward", "fileView", "budgetTimeLimit"]);
    send(&mut session, &Message::Response { id: id.clone(), result });
    assert!(session.features().unwrap().allows(&Capability::BudgetTimeLimit));
}

/// P609: only a `hirdd` that advertises `worktrees` is sent `worktree/list` or `worktree/create`.
#[test]
fn worktrees_are_a_negotiated_feature() {
    let (session, _) = ready_session();
    assert!(!session.features().unwrap().allows(&Capability::Worktrees), "an older hirdd does not advertise it");
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
    let n = negotiate(SUPPORTED, params.protocol).unwrap();
    let mut result = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
    result["features"] = json!(["fileView", "worktrees"]);
    send(&mut session, &Message::Response { id: id.clone(), result });
    assert!(session.features().unwrap().allows(&Capability::Worktrees));
    assert!(!session.features().unwrap().allows(&Capability::WorktreeBase), "P613 is its own feature");
}

/// P627: only a `hirdd` that advertises `schedules` keeps schedules; an older one simply lacks
/// the feature, and a `schedule/*` it does not know marks it missing.
#[test]
fn schedules_are_a_negotiated_feature() {
    let (session, _) = ready_session();
    assert!(!session.features().unwrap().allows(&Capability::Schedules), "an older hirdd does not advertise it");
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
    let n = negotiate(SUPPORTED, params.protocol).unwrap();
    let mut result = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
    result["features"] = json!(["schedules"]);
    send(&mut session, &Message::Response { id: id.clone(), result });
    assert!(session.features().unwrap().allows(&Capability::Schedules));
}

/// P613: `worktreeBase` is negotiated, and never without `worktrees`.
#[test]
fn a_worktree_base_is_a_negotiated_feature() {
    for (features, base) in [(json!(["worktrees", "worktreeBase"]), true), (json!(["worktreeBase"]), false)] {
        let mut session = ClientSession::new(client());
        let mut daemon = Daemon::new();
        let (messages, _) = daemon.take(&mut session);
        let Message::Request { id, params, .. } = &messages[0] else { panic!() };
        let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
        let n = negotiate(SUPPORTED, params.protocol).unwrap();
        let mut result = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
        result["features"] = features;
        send(&mut session, &Message::Response { id: id.clone(), result });
        assert_eq!(session.features().unwrap().allows(&Capability::WorktreeBase), base);
    }
}

/// P638: only a `hirdd` that advertises `targetBrowser` is sent `targetBrowser/*`.
#[test]
fn the_target_browser_is_a_negotiated_feature() {
    let (session, _) = ready_session();
    assert!(!session.features().unwrap().allows(&Capability::TargetBrowser), "an older hirdd does not advertise it");
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    let params: InitializeParams = serde_json::from_value(params.clone()).unwrap();
    let n = negotiate(SUPPORTED, params.protocol).unwrap();
    let mut result = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
    result["features"] = json!(["fileView", "targetBrowser"]);
    send(&mut session, &Message::Response { id: id.clone(), result });
    assert!(session.features().unwrap().allows(&Capability::TargetBrowser));
}

#[test]
fn start_thread_flow() {
    let (mut session, mut daemon) = ready_session();
    let command = StartThread {
        op_id: OpId::new("op-start"),
        instance: InstanceId::new("pi_1"),
        cwd: TargetPath::new("/repo"),
        project: None,
        agents: None,
        model: Some(ModelId::new("fake-model")),
        effort: None,
        mode: None,
        fast: Some(true),
        ultrafast: None,
        surface: None,
        input: vec![InputPart::text("go")],
    };
    let id = flows::start_thread(&mut session, &command).unwrap();
    let (messages, _) = daemon.take(&mut session);
    let [Message::Request { method, params, .. }] = messages.as_slice() else { panic!() };
    assert_eq!(method, "thread/start");
    assert_eq!(params["opId"], "op-start");
    assert_eq!(params["model"], "fake-model");
    assert_eq!(params["fast"], true, "fast mode goes with the first turn (D125)");
    let events = send(&mut session, &Message::Response { id, result: json!({ "threadId": "fake:1", "turnId": "u1" }) });
    let [SessionEvent::Response { outcome: Ok(wire), .. }] = events.as_slice() else { panic!() };
    let started = flows::finish_start_thread(&session, wire.clone()).unwrap();
    assert_eq!(started.thread_id, ThreadId::new("fake:1"));
}

#[test]
fn open_thread_flow_replays_without_reading() {
    let (mut session, mut daemon) = ready_session();
    let command = OpenThread {
        thread_id: ThreadId::new("fake:1"),
        after: Some(JournalPosition { epoch: Epoch(3), seq: Seq(398) }),
        page_bytes: Some(65_536),
    };
    let mut flow = OpenThreadFlow::start(&mut session, command).unwrap();
    let (messages, _) = daemon.take(&mut session);
    let [Message::Request { method, params, .. }] = messages.as_slice() else { panic!() };
    assert_eq!(method, "thread/subscribe");
    assert_eq!(params, &json!({ "threadId": "fake:1", "epoch": 3, "afterSeq": 398 }));
    let reply = json!({ "mode": "replay", "epoch": 3, "fromSeq": 399, "headSeq": 431, "control": "free" });
    let step = flow.on_response(&mut session, Ok(reply)).unwrap();
    let FlowStep::Done(opened) = step else { panic!() };
    assert!(opened.snapshot.is_none());
    assert!(daemon.take(&mut session).0.is_empty(), "nothing read after a replay");
    assert!(flow.on_response(&mut session, Ok(json!({}))).is_err(), "finished");
}

#[test]
fn open_thread_flow_reads_a_snapshot_after_a_reset() {
    let (mut session, mut daemon) = ready_session();
    let command = OpenThread { thread_id: ThreadId::new("fake:1"), after: None, page_bytes: Some(65_536) };
    let mut flow = OpenThreadFlow::start(&mut session, command.clone()).unwrap();
    let _ = daemon.take(&mut session);
    let reset = json!({ "mode": "reset", "epoch": 4, "headSeq": 12, "control": "otherClient", "controlHolder": "laptop-2" });
    let FlowStep::Waiting(read_id) = flow.on_response(&mut session, Ok(reset)).unwrap() else { panic!() };
    assert_eq!(flow.waiting(), Some(&read_id));
    let (messages, _) = daemon.take(&mut session);
    let [Message::Request { method, params, .. }] = messages.as_slice() else { panic!() };
    assert_eq!(method, "thread/read");
    assert_eq!(params, &json!({ "threadId": "fake:1", "maxBytes": 65536 }));
    let page = json!({
        "items": [{ "id": "i1", "turnId": "u1", "status": "completed", "kind": "agentMessage", "text": "hi" },
                  { "id": "i0", "turnId": "u1", "status": "completed", "kind": "zzFuture", "x": 1 }],
        "position": { "epoch": 4, "seq": 12 }, "cursor": "c2", "uploads": []
    });
    let FlowStep::Done(opened) = flow.on_response(&mut session, Ok(page)).unwrap() else { panic!() };
    let snapshot = opened.snapshot.unwrap();
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(snapshot.position, JournalPosition { epoch: Epoch(4), seq: Seq(12) });
    assert_eq!(opened.subscribed.control, Control::OtherClient);
    // Older pages stay bound to the snapshot by the cursor.
    let _ = flows::read_older_page(&mut session, &command, snapshot.cursor.as_ref().unwrap()).unwrap();
    let (messages, _) = daemon.take(&mut session);
    let [Message::Request { params, .. }] = messages.as_slice() else { panic!() };
    assert_eq!(params["cursor"], "c2");
    // An error from the daemon ends the flow with that error.
    let mut flow = OpenThreadFlow::start(&mut session, command).unwrap();
    let err = flow.on_response(&mut session, Err(ErrorObject::new(ErrorCode::ThreadNotFound, "gone"))).unwrap_err();
    assert!(matches!(err, flows::FlowError::Remote(e) if e.code == ErrorCode::ThreadNotFound));
}

#[test]
fn preview_advertisement_and_duplex_credit() {
    let (legacy, _) = ready_session();
    assert!(!legacy.features().unwrap().allows(&Capability::PortForward));

    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (init, _) = daemon.take(&mut session);
    let Message::Request { id, .. } = &init[0] else { panic!() };
    let n = negotiate(SUPPORTED, SUPPORTED).unwrap();
    let mut hello = initialize_result(answer_json(&n), codegen::SCHEMA_HASH_V1);
    hello["features"] = json!(["portForward"]);
    send(&mut session, &Message::Response { id: id.clone(), result: hello });
    assert!(session.features().unwrap().allows(&Capability::PortForward));

    let stream = StreamId(5);
    session.open_stream(stream, 0).unwrap();
    session.send_data(stream, b"abc".to_vec()).unwrap();
    let mut inbound = Vec::new();
    encode_data_frame(stream, b"xyz", &mut inbound).unwrap();
    assert!(matches!(&session.receive(&inbound).unwrap()[..],
        [SessionEvent::Data { stream: StreamId(5), bytes }] if bytes == b"xyz"));
    session.notify::<methods::StreamCredit>(&StreamCreditParams { stream, bytes: 3 }).unwrap();
    assert!(daemon.take(&mut session).1.is_empty());
    send(&mut session, &Message::notification("stream/credit", json!({"stream":5,"bytes":3})));
    assert_eq!(daemon.take(&mut session).1, vec![(stream, b"abc".to_vec())]);

    let id = session.request::<methods::PreviewPorts>(&Empty {}).unwrap();
    send(&mut session, &Message::Error { id: Some(id), error: ErrorObject::new(ErrorCode::MethodNotFound, "missing") });
    assert!(!session.features().unwrap().allows(&Capability::PortForward));
}

/// Initializes a fresh session against a daemon that answers `compression` with `chosen`.
fn session_with_compression(chosen: Option<&str>) -> ClientSession {
    let mut session = ClientSession::new(client());
    let (messages, _) = Daemon::new().take(&mut session);
    let Message::Request { id, params, .. } = &messages[0] else { panic!() };
    assert_eq!(params["compression"], json!(["zstd-d1", "zstd", "deflate"]), "the offer, most preferred first");
    let negotiated = negotiate(SUPPORTED, SUPPORTED).unwrap();
    let mut init = initialize_result(answer_json(&negotiated), codegen::SCHEMA_HASH_V1);
    if let Some(chosen) = chosen {
        init["compression"] = json!(chosen);
    }
    let events = send(&mut session, &Message::Response { id: id.clone(), result: init });
    assert!(matches!(events.as_slice(), [SessionEvent::Ready(_)]));
    session
}

#[test]
fn compression_is_used_only_when_the_daemon_confirms_an_offered_algorithm() {
    use hird_protocol::compress::{Algorithm, Encoder};
    // An older daemon ignores the offer: no 0x03 either way, and one from it is fatal.
    let mut old = session_with_compression(None);
    assert_eq!(old.compression(), None);
    let mut wire = Vec::new();
    let mut ping = Vec::new();
    encode_message_frame(&Message::notification("thread/updated", json!({})).to_json(), &mut ping).unwrap();
    Encoder::new(Algorithm::Zstd, hird_protocol::compress::DAEMON_TO_HUB).encode(&ping, &mut wire).unwrap();
    assert!(old.receive(&wire).is_err());
    // A name this build never offered is not taken.
    assert_eq!(session_with_compression(Some("lz4")).compression(), None);
    for algorithm in hird_protocol::compress::OFFER {
        let mut session = session_with_compression(Some(algorithm.name()));
        assert_eq!(session.compression(), Some(algorithm));
        // The daemon's frames after the answer may be compressed, mixed with plain ones.
        let id = session.request_value("ping", json!({})).unwrap();
        let mut response = Vec::new();
        encode_message_frame(&Message::Response { id: id.clone(), result: json!({}) }.to_json(), &mut response).unwrap();
        let mut wire = Vec::new();
        Encoder::new(algorithm, hird_protocol::compress::DAEMON_TO_HUB).encode(&response, &mut wire).unwrap();
        let events = session.receive(&wire).unwrap();
        assert!(matches!(events.as_slice(), [SessionEvent::Response { id: got, .. }] if *got == id), "{events:?}");
    }
}

/// P619: the session offers `indexPatches`, rebuilds `thread/patched` into the summary it
/// stands for, and reports a patch whose base it does not hold.
#[test]
fn index_patches_are_offered_and_rebuilt_below_the_dialect() {
    let mut session = ClientSession::new(client());
    let mut daemon = Daemon::new();
    let (messages, _) = daemon.take(&mut session);
    let Message::Request { params, .. } = &messages[0] else { panic!() };
    assert!(params["clientFeatures"].as_array().unwrap().contains(&json!("indexPatches")));
    let (mut session, _) = ready_session();

    let base = json!({ "id": "t1", "instance": "fake", "title": "One", "cwd": "/w", "state": "idle", "control": "free",
        "originKind": "hird", "createdAt": "2026-12-10T00:00:00Z", "updatedAt": "2026-12-10T00:00:00Z", "branch": "main" });
    let events = send(&mut session, &Message::notification("thread/updated", json!({ "thread": base, "token": "k1", "rev": 1 })));
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::ThreadUpdated { .. })]));
    let patch = json!({ "threadId": "t1", "token": "k2", "set": { "state": "running" }, "unset": ["branch"], "base": 1, "rev": 2 });
    let events = send(&mut session, &Message::notification("thread/patched", patch));
    let [SessionEvent::Notification(dialect::Inbound::ThreadUpdated { thread, token })] = &events[..] else { panic!("{events:?}") };
    assert_eq!((thread.state.clone(), thread.branch.clone(), token.as_str()), (ThreadState::Running, None, "k2"));
    assert_eq!(thread.title, "One", "unchanged fields come from the base");

    let stale = json!({ "threadId": "t1", "token": "k3", "set": { "title": "Two" }, "base": 1, "rev": 3 });
    let events = send(&mut session, &Message::notification("thread/patched", stale));
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::ThreadPatchMissed { thread_id, .. })] if thread_id.as_str() == "t1"));

    // hirdd sends the thread's next change whole after the hub's lookup: patches apply again.
    let mut whole = base;
    whole["title"] = json!("Two");
    let events = send(&mut session, &Message::notification("thread/updated", json!({ "thread": whole, "token": "k3", "rev": 3 })));
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::ThreadUpdated { .. })]));
    let next = json!({ "threadId": "t1", "token": "k4", "set": { "state": "running" }, "base": 3, "rev": 4 });
    let events = send(&mut session, &Message::notification("thread/patched", next));
    let [SessionEvent::Notification(dialect::Inbound::ThreadUpdated { thread, .. })] = &events[..] else { panic!("{events:?}") };
    assert_eq!((thread.title.as_str(), thread.state.clone()), ("Two", ThreadState::Running));

    // An unreadable patch is reported as missed, not dropped silently.
    let broken = json!({ "threadId": "t1", "token": "k5", "set": "not a map", "base": 4, "rev": 5 });
    let events = send(&mut session, &Message::notification("thread/patched", broken));
    assert!(matches!(&events[..], [SessionEvent::Notification(dialect::Inbound::ThreadPatchMissed { thread_id, .. })] if thread_id.as_str() == "t1"));
}
