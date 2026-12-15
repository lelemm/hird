//! Benchmarks of the protocol's hot path: what one streamed turn and one opened thread cost
//! on the hub and the window, from typed events to compressed wire bytes and back.
//!
//! Each benchmark is `#[ignore]` (no timing in CI). Run them in release:
//!
//! ```text
//! cargo test --release -p hird-protocol --test perf_wire -- --ignored --nocapture --test-threads 1
//! ```
//!
//! Every line printed is `perf_wire <name> <median> <unit>` over [`ROUNDS`] rounds.

// Bench code: small index casts keep the generators readable.
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]

use std::hint::black_box;
use std::time::Instant;

use hird_protocol::attach::RoutedNotification;
use hird_protocol::compress::{self, Algorithm};
use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
use hird_protocol::message_chunks;
use hird_protocol::rpc::{Message, RpcId};
use hird_protocol::session::{ClientSession, SessionEvent};
use hird_protocol::wire_stats;
use hird_protocol::{ClientInfo, InitializeParams, Item, ThreadEventParams, ThreadReadResult};
use serde_json::{Value, json};

const ROUNDS: usize = 9;
/// Socket reads are delivered in pieces this large.
const READ: usize = 64 * 1024;

// ── Workload ────────────────────────────────────────────────────────────────────────────────

/// A small deterministic generator, so every run sees the same bytes.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick<'a>(&mut self, words: &[&'a str]) -> &'a str {
        words[(self.next() as usize) % words.len()]
    }
}

const PROSE: &[&str] = &[
    "the", "decoder", "frame", "is", "a", "thread", "with", "`hirdd`", "and", "of", "connection", "when", "for", "item",
    "returns", "error", "**bold**", "target", "window", "\"quoted\"", "é", "message", "→", "in", "compressed", "stream",
];
const LOG: &[&str] = &[
    "Compiling", "hird-protocol", "v0.1.0", "(/home/me/hird/crates/hird-protocol)", "warning:", "unused", "variable",
    "-->", "src/frame.rs:142:9", "|", "error[E0308]:", "mismatched", "types", "test", "ok", "passed;", "0", "failed;",
    "\tat", "Object.<anonymous>", "(/home/me/hird/daemon/src/journal.ts:88:17)", "{\"level\":\"info\"}", "\\n",
];

fn text(rng: &mut Lcg, words: &[&str], bytes: usize) -> String {
    let mut out = String::with_capacity(bytes + 16);
    while out.len() < bytes {
        out.push_str(rng.pick(words));
        out.push(if rng.next().is_multiple_of(11) { '\n' } else { ' ' });
    }
    out
}

fn item(id: &str, turn: &str, status: &str, body: &Value) -> Value {
    let mut item = json!({ "id": id, "turnId": turn, "status": status, "startedAt": "2026-12-15T10:00:00.000Z" });
    if status == "completed" {
        item["completedAt"] = json!("2026-12-15T10:00:07.250Z");
    }
    item.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
    item
}

fn agent_body(text: &str) -> Value {
    json!({ "kind": "agentMessage", "text": text })
}

fn tool_body(rng: &mut Lcg, output: &str) -> Value {
    let command = text(rng, LOG, 40);
    json!({
        "kind": "toolCall", "tool": "command", "title": command, "output": output,
        "input": { "command": ["bash", "-lc", command], "cwd": "/home/me/hird" },
        "cwd": "/home/me/hird", "exitCode": 0,
    })
}

/// One streamed turn as `hirdd` journals it: per step an agent message streamed in deltas, then
/// a command streamed in output deltas; every eighth command prints 64 KiB.
fn turn_events(thread: &str, steps: usize) -> Vec<ThreadEventParams> {
    let mut rng = Lcg(7);
    let mut seq = 100u64;
    let mut wire = Vec::new();
    let mut push = |event: Value| {
        seq += 1;
        wire.push(json!({ "threadId": thread, "epoch": 3, "seq": seq, "event": event }));
    };
    let turn = "turn-0001";
    for step in 0..steps {
        let id = format!("item-{step}-msg");
        push(json!({ "type": "itemStarted", "item": item(&id, turn, "inProgress", &agent_body("")) }));
        let mut full = String::new();
        for _ in 0..30 {
            let delta = text(&mut rng, PROSE, 40);
            full.push_str(&delta);
            push(json!({ "type": "itemDelta", "itemId": id, "field": "text", "delta": delta }));
        }
        push(json!({ "type": "itemCompleted", "item": item(&id, turn, "completed", &agent_body(&full)) }));

        let id = format!("item-{step}-cmd");
        push(json!({ "type": "itemStarted", "item": item(&id, turn, "inProgress", &tool_body(&mut rng, "")) }));
        let size = if step % 8 == 7 { 64 * 1024 } else { 4 * 1024 };
        let mut full = String::new();
        while full.len() < size {
            let delta = text(&mut rng, LOG, 400);
            full.push_str(&delta);
            push(json!({ "type": "itemDelta", "itemId": id, "field": "output", "delta": delta }));
        }
        push(json!({ "type": "itemCompleted", "item": item(&id, turn, "completed", &tool_body(&mut rng, &full)) }));
    }
    wire.into_iter().map(|w| serde_json::from_value(w).unwrap()).collect()
}

/// A page of a thread being opened: `items` completed items, a third of them commands.
fn page(items: usize) -> ThreadReadResult {
    let mut rng = Lcg(11);
    let items: Vec<Item> = (0..items)
        .map(|i| {
            let id = format!("item-{i}");
            let wire = if i % 3 == 2 {
                let size = if i % 24 == 23 { 64 * 1024 } else { 3 * 1024 };
                let output = text(&mut rng, LOG, size);
                item(&id, &format!("turn-{}", i / 6), "completed", &tool_body(&mut rng, &output))
            } else {
                item(&id, &format!("turn-{}", i / 6), "completed", &agent_body(&text(&mut rng, PROSE, 900)))
            };
            serde_json::from_value(wire).unwrap()
        })
        .collect();
    serde_json::from_value(json!({ "items": items, "position": { "epoch": 3, "seq": 9000 }, "uploads": [] })).unwrap()
}

// ── Measuring ──────────────────────────────────────────────────────────────────────────────

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

/// Runs `f` [`ROUNDS`] times after one warm-up and prints the median in milliseconds.
fn report_ms(name: &str, mut f: impl FnMut()) -> f64 {
    f();
    let samples = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    let ms = median(samples);
    println!("perf_wire {name} {ms:.3} ms");
    ms
}

// ── The hub's side of the attach link ──────────────────────────────────────────────────────

/// What the hub does per thread event for a window: the routed notification, then the
/// writer's frames (attach_writer: `to_json`, `message_chunks::encode`, one buffer).
fn hub_frames(target: &hird_protocol::TargetId, event: &ThreadEventParams) -> Vec<u8> {
    let params = serde_json::to_value(event).unwrap();
    let routed = RoutedNotification { target: target.clone(), method: "thread/event".into(), params };
    let message = Message::notification(hird_protocol::attach::names::NOTIFICATION, serde_json::to_value(&routed).unwrap());
    black_box(wire_stats::message_key(&message, None));
    let mut buffer = Vec::new();
    for frame in message_chunks::encode(&message.to_json(), Some(0)).unwrap() {
        buffer.extend_from_slice(&frame);
    }
    buffer
}

fn hub_wire(events: &[ThreadEventParams]) -> Vec<u8> {
    let target = hird_protocol::TargetId::new("wsl-arch");
    let mut encoder = compress::Encoder::new(Algorithm::ZstdD1, compress::HUB_TO_CLIENT);
    let mut wire = Vec::new();
    for event in events {
        encoder.encode(&hub_frames(&target, event), &mut wire).unwrap();
    }
    wire
}

/// The window's side: wire bytes in socket-sized reads, to typed events.
fn window_events(wire: &[u8]) -> usize {
    let mut decoder = message_chunks::Decoder::new(true);
    decoder.enable_compression(Algorithm::ZstdD1);
    let mut count = 0;
    for read in wire.chunks(READ) {
        decoder.push(read);
        while let Some(frame) = decoder.next_frame().unwrap() {
            let Frame::Message(payload) = frame else { panic!("data frame") };
            let Message::Notification { params, .. } = Message::from_json(&payload).unwrap() else { panic!("not a notification") };
            let routed: RoutedNotification = serde_json::from_value(params).unwrap();
            let event: ThreadEventParams = serde_json::from_value(routed.params).unwrap();
            black_box(&event);
            count += 1;
        }
    }
    count
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_attach_turn() {
    let events = turn_events("019b2c4e-aaaa-bbbb-cccc-000000000001", 48);
    let target = hird_protocol::TargetId::new("wsl-arch");
    let wire = hub_wire(&events);
    let raw: usize = events.iter().map(|e| hub_frames(&target, e).len()).sum();
    println!("perf_wire attach_turn events={} raw_bytes={} wire_bytes={}", events.len(), raw, wire.len());

    report_ms("hub_event_to_frames", || {
        for event in &events {
            black_box(hub_frames(&target, event));
        }
    });
    let frames: Vec<Vec<u8>> = events.iter().map(|e| hub_frames(&target, e)).collect();
    report_ms("hub_compress_live", || {
        let mut encoder = compress::Encoder::new(Algorithm::ZstdD1, compress::HUB_TO_CLIENT);
        let mut wire = Vec::new();
        for frame in &frames {
            encoder.encode(frame, &mut wire).unwrap();
        }
        black_box(wire);
    });
    report_ms("hub_compress_batched", || {
        let mut encoder = compress::Encoder::new(Algorithm::ZstdD1, compress::HUB_TO_CLIENT);
        let mut wire = Vec::new();
        let mut batch = Vec::new();
        for frame in &frames {
            batch.extend_from_slice(frame);
            if batch.len() >= 64 * 1024 {
                encoder.encode(&batch, &mut wire).unwrap();
                batch.clear();
            }
        }
        encoder.encode(&batch, &mut wire).unwrap();
        black_box(wire);
    });
    report_ms("window_deframe", || {
        let mut decoder = message_chunks::Decoder::new(true);
        decoder.enable_compression(Algorithm::ZstdD1);
        for read in wire.chunks(READ) {
            decoder.push(read);
            while let Some(frame) = decoder.next_frame().unwrap() {
                black_box(frame);
            }
        }
    });
    report_ms("window_to_typed_events", || {
        assert_eq!(window_events(&wire), events.len());
    });
}

/// The serde steps of [`hub_frames`] and [`window_events`], one at a time.
#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_attach_turn_steps() {
    let events = turn_events("019b2c4e-aaaa-bbbb-cccc-000000000001", 48);
    let target = hird_protocol::TargetId::new("wsl-arch");
    let routed = |params: Value| RoutedNotification { target: target.clone(), method: "thread/event".into(), params };
    report_ms("step_event_to_value", || {
        for event in &events {
            black_box(serde_json::to_value(event).unwrap());
        }
    });
    let values: Vec<Value> = events.iter().map(|e| serde_json::to_value(e).unwrap()).collect();
    report_ms("step_routed_to_value", || {
        for value in &values {
            black_box(serde_json::to_value(routed(value.clone())).unwrap());
        }
    });
    let messages: Vec<Message> =
        values.iter().map(|v| Message::notification("hub/notification", serde_json::to_value(routed(v.clone())).unwrap())).collect();
    report_ms("step_message_key", || {
        for message in &messages {
            black_box(wire_stats::message_key(message, None));
        }
    });
    report_ms("step_message_to_json", || {
        for message in &messages {
            black_box(message.to_json());
        }
    });
    let payloads: Vec<Vec<u8>> = messages.iter().map(Message::to_json).collect();
    report_ms("step_chunks_encode", || {
        for payload in &payloads {
            black_box(message_chunks::encode(payload, Some(0)).unwrap());
        }
    });
    let frames: Vec<Vec<u8>> = payloads.iter().map(|p| message_chunks::encode(p, Some(0)).unwrap().concat()).collect();
    report_ms("step_stays_plain", || {
        for frame in &frames {
            black_box(compress::stays_plain(frame));
        }
    });
    report_ms("step_message_from_json", || {
        for payload in &payloads {
            black_box(Message::from_json(payload).unwrap());
        }
    });
    report_ms("step_value_to_event", || {
        for value in &values {
            black_box(serde_json::from_value::<ThreadEventParams>(value.clone()).unwrap());
        }
    });
    report_ms("step_value_clone", || {
        for value in &values {
            black_box(value.clone());
        }
    });
}

// ── The hub's side of the target link ──────────────────────────────────────────────────────

fn ready_session() -> ClientSession {
    let client = ClientInfo { name: "hird".into(), version: "0.1.0".into(), host: None, id: None };
    let mut session = ClientSession::new(client);
    let mut decoder = FrameDecoder::new();
    let bytes = session.poll_transmit().unwrap();
    let Some(Frame::Message(payload)) = decoder.decode(&bytes).unwrap().into_iter().next() else { panic!("no initialize") };
    let Message::Request { id, params, .. } = Message::from_json(&payload).unwrap() else { panic!("not a request") };
    let params: InitializeParams = serde_json::from_value(params).unwrap();
    let n = hird_protocol::dialect::negotiate(hird_protocol::dialect::SUPPORTED, params.protocol).unwrap();
    let result = json!({
        "protocol": serde_json::to_value(n.answer()).unwrap(), "schemaHash": hird_protocol::codegen::SCHEMA_HASH_V1,
        "daemon": { "build": "0.1.0+bench", "stateFormat": 1 },
        "target": { "os": "linux", "arch": "x86_64", "hostname": "devbox", "user": "me", "home": "/home/me" },
        "messageChunks": true, "compression": "zstd-d1",
    });
    let mut frame = Vec::new();
    encode_message_frame(&Message::Response { id, result }.to_json(), &mut frame).unwrap();
    let events = session.receive(&frame).unwrap();
    assert!(matches!(events.as_slice(), [SessionEvent::Ready(_)]), "{events:?}");
    assert_eq!(session.compression(), Some(Algorithm::ZstdD1));
    session
}

/// What `hirdd` sends for the turn: one compressed write per event.
fn daemon_wire(events: &[ThreadEventParams]) -> Vec<u8> {
    let mut encoder = compress::Encoder::new(Algorithm::ZstdD1, compress::DAEMON_TO_HUB);
    let mut wire = Vec::new();
    for event in events {
        let message = Message::notification("thread/event", serde_json::to_value(event).unwrap());
        let mut frame = Vec::new();
        encode_message_frame(&message.to_json(), &mut frame).unwrap();
        encoder.encode(&frame, &mut wire).unwrap();
    }
    wire
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_target_turn() {
    let events = turn_events("019b2c4e-aaaa-bbbb-cccc-000000000001", 48);
    let wire = daemon_wire(&events);
    println!("perf_wire target_turn events={} wire_bytes={}", events.len(), wire.len());
    report_ms("hub_session_receive", || {
        let mut session = ready_session();
        let mut count = 0;
        for read in wire.chunks(READ) {
            count += session.receive(read).unwrap().len();
        }
        assert_eq!(count, events.len());
    });
}

// ── Opening a thread ───────────────────────────────────────────────────────────────────────

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_thread_page() {
    let result = page(300);
    let response = |result: &ThreadReadResult| Message::Response { id: RpcId::Number(42), result: serde_json::to_value(result).unwrap() };
    let json = response(&result).to_json();
    println!("perf_wire thread_page items=300 json_bytes={}", json.len());
    report_ms("page_typed_to_json", || {
        black_box(response(&result).to_json());
    });
    report_ms("page_json_to_typed", || {
        let Message::Response { result, .. } = Message::from_json(&json).unwrap() else { panic!() };
        black_box(serde_json::from_value::<ThreadReadResult>(result).unwrap());
    });
    report_ms("page_chunks_roundtrip", || {
        let frames = message_chunks::encode(&json, Some(1)).unwrap();
        let mut decoder = message_chunks::Decoder::new(true);
        let mut out = None;
        for frame in frames {
            decoder.push(&frame);
            while let Some(frame) = decoder.next_frame().unwrap() {
                out = Some(frame);
            }
        }
        assert!(matches!(out, Some(Frame::Message(m)) if m.len() == json.len()));
    });
}

// ── The thread index for a window (packed, P619) ───────────────────────────────────────────

/// `n` ordinary summaries over a dozen projects, as a hub caches them.
fn summaries(n: usize) -> Vec<hird_protocol::ThreadSummary> {
    let mut rng = Lcg(13);
    (0..n)
        .map(|i| {
            let project = i % 12;
            let at = format!("2026-12-{:02}T{:02}:{:02}:00.000Z", 1 + i % 28, i % 24, i % 60);
            let mut row = json!({
                "id": format!("019b2c4e-{i:04x}-bbbb-cccc-{:012x}", i * 7919), "instance": format!("claude-{}", i % 2),
                "nativeId": format!("{:08x}-1111-2222-3333-{:012x}", i * 31, i), "title": text(&mut rng, PROSE, 40),
                "preview": text(&mut rng, PROSE, 150), "cwd": format!("/home/me/src/project-{project}"),
                "project": { "path": format!("/home/me/src/project-{project}/.git"), "displayName": format!("project-{project}") },
                "branch": if i % 3 == 0 { "main".to_owned() } else { format!("feature/{}", i % 40) },
                "model": "model-a", "state": if i % 50 == 0 { "running" } else { "idle" }, "control": "free",
                "originKind": "hird", "createdAt": at, "updatedAt": at,
            });
            if i % 4 == 0 {
                row["spawnedBy"] = json!(format!("t_local/019b2c4e-{:04x}-bbbb-cccc-000000000000", i / 4));
            }
            serde_json::from_value(row).unwrap()
        })
        .collect()
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_index_rows() {
    let rows = summaries(5000);
    let packed = hird_protocol::attach::pack_rows(&rows);
    let json = serde_json::to_vec(&packed).unwrap();
    println!("perf_wire index_rows rows=5000 packed_bytes={}", json.len());
    report_ms("index_pack_5000", || {
        black_box(hird_protocol::attach::pack_rows(&rows));
    });
    report_ms("index_unpack_5000", || {
        let back = hird_protocol::attach::unpack_rows(&packed).unwrap();
        let back: Vec<hird_protocol::ThreadSummary> = back.into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
        assert_eq!(back.len(), rows.len());
    });
    report_ms("index_unpack_values_5000", || {
        black_box(hird_protocol::attach::unpack_rows(&packed).unwrap());
    });
    report_ms("index_packed_json_to_typed_5000", || {
        black_box(serde_json::from_slice::<hird_protocol::attach::PackedRows>(&json).unwrap());
    });
}
