//! Shared test support for measuring HIRD's links (P617): a frame tap that attributes every
//! byte to a method or event kind, a shaped TCP proxy that emulates a mobile link without root
//! (latency, jitter, bandwidth, a bounded in-flight window, random stalls of the kind a TCP
//! retransmission timeout looks like to the application, abrupt drops), and a target connector
//! that taps the hub ⇄ `hirdd` stream.
//!
//! Use it from an integration test with `#[path = "support/link.rs"] mod link;`. Nothing here
//! listens beyond loopback, and nothing here is timing-asserted: callers print reports.
#![allow(dead_code)] // each test uses part of it

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

// ── The frame tap ───────────────────────────────────────────────────────────────────────

/// Which way bytes go: `Up` is client → server (window → hub, hub → `hirdd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dir {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Tally {
    pub frames: u64,
    /// Bytes of the plain frames (what the link would carry without compression).
    pub bytes: u64,
    /// Bytes on the wire: the plain frame, or its share of the `0x03` frame that carried it.
    pub wire: u64,
}

impl Tally {
    fn add(&mut self, bytes: usize, wire: u64) {
        self.frames += 1;
        self.bytes += bytes as u64;
        self.wire += wire;
    }
}

/// What the tap has counted so far. Subtract two snapshots to measure a scenario.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub by_key: BTreeMap<(Dir, String), Tally>,
    /// Bytes of object members whose value is `null` (key, quotes, colon, comma, `null`).
    pub null_bytes: [u64; 2],
    /// `thread/event` plain bytes for threads no client had open, and for open ones.
    pub unviewed: [u64; 2],
    pub viewed: [u64; 2],
    /// Bytes on the wire, each way.
    pub total: [u64; 2],
    /// Bytes in `0x03` frames on the wire, each way.
    pub compressed: [u64; 2],
    /// Plain bytes (inner frames inflated), each way.
    pub plain: [u64; 2],
}

fn ix(dir: Dir) -> usize {
    match dir {
        Dir::Up => 0,
        Dir::Down => 1,
    }
}

impl Snapshot {
    pub fn since(&self, before: &Snapshot) -> Snapshot {
        let mut out = Snapshot::default();
        for (k, t) in &self.by_key {
            let b = before.by_key.get(k).copied().unwrap_or_default();
            if t.bytes > b.bytes || t.frames > b.frames {
                out.by_key.insert(k.clone(), Tally { frames: t.frames - b.frames, bytes: t.bytes - b.bytes, wire: t.wire - b.wire });
            }
        }
        for i in 0..2 {
            out.null_bytes[i] = self.null_bytes[i] - before.null_bytes[i];
            out.unviewed[i] = self.unviewed[i] - before.unviewed[i];
            out.viewed[i] = self.viewed[i] - before.viewed[i];
            out.total[i] = self.total[i] - before.total[i];
            out.compressed[i] = self.compressed[i] - before.compressed[i];
            out.plain[i] = self.plain[i] - before.plain[i];
        }
        out
    }

    /// Wire bytes up.
    pub fn up(&self) -> u64 {
        self.total[0]
    }

    /// Wire bytes down.
    pub fn down(&self) -> u64 {
        self.total[1]
    }

    /// Bytes and frames of keys starting with `prefix`, in one direction.
    pub fn sum(&self, dir: Dir, prefix: &str) -> Tally {
        let mut t = Tally::default();
        for ((d, k), v) in &self.by_key {
            if *d == dir && k.starts_with(prefix) {
                t.frames += v.frames;
                t.bytes += v.bytes;
                t.wire += v.wire;
            }
        }
        t
    }

    /// A table of the heaviest keys on the wire, `limit` per direction.
    pub fn table(&self, limit: usize) -> String {
        let mut out = String::new();
        for dir in [Dir::Down, Dir::Up] {
            let mut rows: Vec<_> = self.by_key.iter().filter(|((d, _), _)| *d == dir).collect();
            rows.sort_by(|a, b| b.1.wire.cmp(&a.1.wire).then(b.1.bytes.cmp(&a.1.bytes)));
            let total = self.total[ix(dir)];
            out.push_str(&format!(
                "    {} wire {} B, plain {} B (null members {} B){}\n",
                if dir == Dir::Down { "down" } else { "up" },
                total,
                self.plain[ix(dir)],
                self.null_bytes[ix(dir)],
                if self.viewed[ix(dir)] + self.unviewed[ix(dir)] > 0 {
                    format!("; thread/event plain for open threads {} B, for threads nobody has open {} B", self.viewed[ix(dir)], self.unviewed[ix(dir)])
                } else {
                    String::new()
                }
            ));
            out.push_str("         wire B     %     plain B  frames  key\n");
            for ((_, k), v) in rows.iter().take(limit) {
                let pct = if total > 0 { v.wire as f64 * 100.0 / total as f64 } else { 0.0 };
                out.push_str(&format!("      {:>9} {:>5.1}% {:>10} {:>7}  {}\n", v.wire, pct, v.bytes, v.frames, k));
            }
        }
        out
    }
}

#[derive(Default)]
struct DirState {
    buf: Vec<u8>,
    desync: bool,
    /// Inflates `0x03` frames: one compressed stream per direction.
    inflate: Option<hird_protocol::compress::Decoder>,
}

#[derive(Default)]
struct TapState {
    /// Per connection and direction: each connection is its own frame and compressed stream.
    dirs: HashMap<(u64, usize), DirState>,
    /// Request ids seen per direction → the key their response is counted under.
    ids: HashMap<(usize, String), String>,
    snap: Snapshot,
    /// Every frame counted, in order (wake-ups, P620).
    log: Vec<Sent>,
}

/// Decodes the frames passing one link, in both directions, and counts bytes per key: plain
/// bytes, and wire bytes (a `0x03` frame's bytes shared among the frames it carried, by size).
#[derive(Default)]
pub struct Tap {
    state: Mutex<TapState>,
    /// Threads a client has open (`"<thread id>"`), for the viewed/unviewed split.
    pub viewed: Mutex<HashSet<String>>,
    /// Keys whose whole messages are kept (`kept`), by prefix of the key they are counted under.
    pub keep: Mutex<Vec<String>>,
    /// The kept messages: when, which way, the key, and the message.
    pub kept: Mutex<Vec<(Instant, Dir, String, Value)>>,
}

impl Tap {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().snap.clone()
    }

    /// Bytes one connection (`conn`, any number unique to it) carried one way.
    pub fn feed(&self, conn: u64, dir: Dir, bytes: &[u8]) {
        let viewed = self.viewed.lock().unwrap().clone();
        let keep = self.keep.lock().unwrap().clone();
        let mut kept = self.kept.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        let s = &mut *s;
        s.snap.total[ix(dir)] += bytes.len() as u64;
        let state = (conn, ix(dir));
        if s.dirs.entry(state).or_default().desync {
            s.snap.plain[ix(dir)] += bytes.len() as u64;
            s.snap.by_key.entry((dir, "unframed".into())).or_default().add(bytes.len(), bytes.len() as u64);
            return;
        }
        s.dirs.get_mut(&state).unwrap().buf.extend_from_slice(bytes);
        loop {
            let d = s.dirs.get_mut(&state).unwrap();
            if d.buf.len() < 5 {
                return;
            }
            let len = u32::from_le_bytes(d.buf[..4].try_into().unwrap()) as usize;
            if len == 0 || len > (1 << 20) {
                d.desync = true;
                let rest = std::mem::take(&mut d.buf);
                s.snap.plain[ix(dir)] += rest.len() as u64;
                s.snap.by_key.entry((dir, "unframed".into())).or_default().add(rest.len(), rest.len() as u64);
                return;
            }
            if d.buf.len() < 4 + len {
                return;
            }
            let frame: Vec<u8> = d.buf.drain(..4 + len).collect();
            if frame[4] == 0x03 {
                s.snap.compressed[ix(dir)] += frame.len() as u64;
            }
            if frame[4] != 0x03 {
                Self::count(s, dir, &frame, frame.len() as u64, &viewed, &keep, &mut kept);
                continue;
            }
            // One compressed stream per direction: zstd announces itself by its magic number;
            // its first frame tells whether the built-in dictionary (`zstd-d1`) is in use.
            let decoded = if let Some(inflate) = d.inflate.as_mut() {
                inflate.decode(&frame)
            } else {
                use hird_protocol::compress::{Algorithm, Decoder};
                let zstd = frame[5..].starts_with(&[0x28, 0xb5, 0x2f, 0xfd]);
                let tries: &[Algorithm] = if zstd { &[Algorithm::ZstdD1, Algorithm::Zstd] } else { &[Algorithm::Deflate] };
                let mut out = Err(hird_protocol::frame::FrameError::Empty);
                for a in tries {
                    let mut decoder = Decoder::new();
                    decoder.enable(*a);
                    out = decoder.decode(&frame);
                    if out.is_ok() {
                        d.inflate = Some(decoder);
                        break;
                    }
                }
                out
            };
            let inner = match decoded {
                Ok(inner) => inner,
                Err(_) => {
                    s.snap.by_key.entry((dir, "0x03 undecodable".into())).or_default().add(frame.len(), frame.len() as u64);
                    continue;
                }
            };
            let encoded: Vec<Vec<u8>> = inner.iter().filter_map(|f| f.encode().ok()).collect();
            let plain: u64 = encoded.iter().map(|f| f.len() as u64).sum::<u64>().max(1);
            let mut left = frame.len() as u64;
            for (i, f) in encoded.iter().enumerate() {
                let share = if i + 1 == encoded.len() { left } else { frame.len() as u64 * f.len() as u64 / plain };
                left -= share.min(left);
                Self::count(s, dir, f, share, &viewed, &keep, &mut kept);
            }
        }
    }

    /// Counts one plain frame that cost `wire` bytes on the wire.
    fn count(s: &mut TapState, dir: Dir, frame: &[u8], wire: u64, viewed: &HashSet<String>, keep: &[String], kept: &mut Vec<(Instant, Dir, String, Value)>) {
        s.snap.plain[ix(dir)] += frame.len() as u64;
        let kind = frame[4];
        let payload = &frame[5..];
        let key = match kind {
            0x01 => match serde_json::from_slice::<Value>(payload) {
                Ok(v) => {
                    s.snap.null_bytes[ix(dir)] += null_bytes(&v);
                    let (key, thread) = classify(&v, dir, &mut s.ids);
                    if keep.iter().any(|k| key.contains(k.as_str())) {
                        kept.push((Instant::now(), dir, key.clone(), v.clone()));
                    }
                    if let Some(thread) = thread {
                        if viewed.contains(&thread) {
                            s.snap.viewed[ix(dir)] += frame.len() as u64;
                        } else {
                            s.snap.unviewed[ix(dir)] += frame.len() as u64;
                        }
                    }
                    key
                }
                Err(_) => "json?".into(),
            },
            0x02 if payload.len() >= 4 => {
                let stream = u32::from_le_bytes(payload[..4].try_into().unwrap());
                if stream == 0 { "data: chunked JSON".into() } else { "data".into() }
            }
            k => format!("frame kind 0x{k:02x}"),
        };
        s.snap.by_key.entry((dir, key.clone())).or_default().add(frame.len(), wire);
        s.log.push(Sent { at: Instant::now(), dir, key, wire: wire as usize, plain: frame.len() });
    }

    /// Every frame counted since `since`, in order.
    pub fn log_since(&self, since: Instant) -> Vec<Sent> {
        self.state.lock().unwrap().log.iter().filter(|e| e.at >= since).cloned().collect()
    }
}

/// One frame as the tap saw it pass, for the timeline of a link (wake-ups).
#[derive(Clone, Debug)]
pub struct Sent {
    pub at: Instant,
    pub dir: Dir,
    pub key: String,
    /// Bytes on the wire (a share of its compressed frame).
    pub wire: usize,
    /// The frame's size uncompressed.
    pub plain: usize,
}

/// Bursts of traffic on a link: sends less than `gap` apart are one burst, as a mobile radio
/// that is still up after the previous send does not wake again. Each burst is one wake-up.
pub fn bursts(log: &[Sent], gap: Duration) -> Vec<(Instant, Instant, Vec<&Sent>)> {
    let mut out: Vec<(Instant, Instant, Vec<&Sent>)> = Vec::new();
    for e in log {
        match out.last_mut() {
            Some((_, end, members)) if e.at.duration_since(*end) <= gap => {
                *end = e.at;
                members.push(e);
            }
            _ => out.push((e.at, e.at, vec![e])),
        }
    }
    out
}

fn null_bytes(v: &Value) -> u64 {
    match v {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| if v.is_null() { k.len() as u64 + 8 } else { null_bytes(v) })
            .sum(),
        Value::Array(a) => a.iter().map(null_bytes).sum(),
        _ => 0,
    }
}

fn id_key(dir: Dir, id: &Value) -> (usize, String) {
    (ix(dir), id.to_string())
}

/// The key a message is counted under, and the thread a `thread/event` belongs to.
fn classify(v: &Value, dir: Dir, ids: &mut HashMap<(usize, String), String>) -> (String, Option<String>) {
    let method = v.get("method").and_then(Value::as_str);
    let id = v.get("id").filter(|id| !id.is_null());
    match (method, id) {
        (Some(m), Some(id)) => {
            let key = if m == "hub/request" {
                format!("hub/request {}", v.pointer("/params/method").and_then(Value::as_str).unwrap_or("?"))
            } else {
                m.to_owned()
            };
            // The response comes the other way.
            let other = if dir == Dir::Up { Dir::Down } else { Dir::Up };
            ids.insert(id_key(other, id), key.clone());
            (format!("→ {key}"), None)
        }
        (Some(m), None) => {
            let (inner, params) = if m == "hub/notification" {
                (v.pointer("/params/method").and_then(Value::as_str).unwrap_or("?"), v.pointer("/params/params"))
            } else {
                (m, v.get("params"))
            };
            if inner == "thread/event" {
                let p = params.cloned().unwrap_or_default();
                let mut kind = p.pointer("/event/type").and_then(Value::as_str).unwrap_or("?").to_owned();
                if kind == "itemDelta" {
                    kind = format!("itemDelta.{}", p.pointer("/event/field").and_then(Value::as_str).unwrap_or("?"));
                }
                let thread = p.get("threadId").and_then(Value::as_str).map(str::to_owned);
                (format!("thread/event {kind}"), thread)
            } else if m == "hub/notification" {
                (format!("notify {inner}"), None)
            } else {
                (format!("notify {m}"), None)
            }
        }
        (None, Some(id)) => {
            let key = ids.remove(&id_key(dir, id)).unwrap_or_else(|| "?".into());
            let what = if v.get("error").is_some() { "error" } else { "result" };
            (format!("← {key} {what}"), None)
        }
        (None, None) => ("message?".into(), None),
    }
}

// ── The shaped link ─────────────────────────────────────────────────────────────────────

/// A tiny deterministic generator, so a run can be repeated.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Uniform in `[lo, hi]`.
    pub fn between(&mut self, lo: Duration, hi: Duration) -> Duration {
        if hi <= lo {
            return lo;
        }
        let span = (hi - lo).as_micros() as u64;
        lo + Duration::from_micros(self.next() % (span + 1))
    }
}

/// The largest piece a link delivers at once (a TCP segment over Ethernet).
const PACKET: usize = 1448;

/// How a link behaves, each way.
#[derive(Clone, Debug)]
pub struct Shape {
    /// Base one-way delay.
    pub one_way: Duration,
    /// Extra delay, uniform in `[0, jitter]`, per chunk (chunks never reorder).
    pub jitter: Duration,
    /// Bytes per second (0: unlimited).
    pub bytes_per_sec: f64,
    /// At most this many bytes in flight in the proxy per direction; beyond it the proxy stops
    /// reading, so the sender's socket fills and it sees backpressure, as over real TCP.
    pub window: usize,
    /// Random stalls of the whole link: every `every` (random in the range), nothing moves for
    /// `length` (random in the range). `None`: no stalls.
    pub stalls: Option<((Duration, Duration), (Duration, Duration))>,
    pub seed: u64,
}

impl Shape {
    /// The phone on mobile data as `remote_link.rs` has measured it: 75 ms each way, 1 Mbit/s.
    pub fn mobile() -> Self {
        Self {
            one_way: Duration::from_millis(75),
            jitter: Duration::from_millis(30),
            bytes_per_sec: 125_000.0,
            window: 64 * 1024,
            stalls: None,
            seed: 7,
        }
    }

    /// A long but fast route (another continent, a VPN): 80 ms each way, 50 Mbit/s.
    pub fn wan() -> Self {
        Self {
            one_way: Duration::from_millis(80),
            jitter: Duration::from_millis(10),
            bytes_per_sec: 6_250_000.0,
            window: 1024 * 1024,
            ..Self::mobile()
        }
    }

    /// A lossy mobile link: the same, with stalls of 200 ms – 2 s every 2 – 6 s.
    pub fn lossy() -> Self {
        Self {
            stalls: Some(((Duration::from_secs(2), Duration::from_secs(6)), (Duration::from_millis(200), Duration::from_secs(2)))),
            ..Self::mobile()
        }
    }
}

/// Shared link state: the stall gate and the in-flight windows.
struct Gate {
    stalled_until: Mutex<Instant>,
    stalls: AtomicU64,
    stalled_ms: AtomicU64,
}

struct Window {
    used: Mutex<usize>,
    freed: Condvar,
    limit: usize,
}

impl Window {
    fn take(&self, n: usize, stop: &AtomicBool) -> bool {
        let mut used = self.used.lock().unwrap();
        while *used > 0 && *used + n > self.limit {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            used = self.freed.wait_timeout(used, Duration::from_millis(50)).unwrap().0;
        }
        *used += n;
        true
    }

    fn give(&self, n: usize) {
        *self.used.lock().unwrap() -= n;
        self.freed.notify_all();
    }
}

/// A loopback TCP proxy in front of a Unix socket (the hub's), shaped and tapped.
pub struct Link {
    pub address: String,
    pub tap: Arc<Tap>,
    open: Arc<Mutex<Vec<(TcpStream, Arc<AtomicBool>)>>>,
    gate: Arc<Gate>,
    connections: Arc<AtomicU64>,
    /// While set, new connections are refused (closed at once), as with no network at all.
    pub offline: Arc<AtomicBool>,
}

impl Link {
    pub fn start(socket: PathBuf, shape: Shape) -> Self {
        Self::start_on("127.0.0.1:0", socket, shape)
    }

    /// The same, listening on `bind` (a fixed loopback port, for a device that must be told it).
    pub fn start_on(bind: &str, socket: PathBuf, shape: Shape) -> Self {
        let listener = TcpListener::bind(bind).expect("loopback proxy");
        let address = listener.local_addr().unwrap().to_string();
        let tap = Tap::new();
        let open: Arc<Mutex<Vec<(TcpStream, Arc<AtomicBool>)>>> = Arc::default();
        let gate = Arc::new(Gate { stalled_until: Mutex::new(Instant::now()), stalls: AtomicU64::new(0), stalled_ms: AtomicU64::new(0) });
        let connections = Arc::new(AtomicU64::new(0));
        let offline = Arc::new(AtomicBool::new(false));
        if let Some((every, length)) = shape.stalls {
            let gate = gate.clone();
            let mut rng = Rng::new(shape.seed ^ 0x5eed);
            std::thread::spawn(move || loop {
                std::thread::sleep(rng.between(every.0, every.1));
                let len = rng.between(length.0, length.1);
                *gate.stalled_until.lock().unwrap() = Instant::now() + len;
                gate.stalls.fetch_add(1, Ordering::Relaxed);
                gate.stalled_ms.fetch_add(len.as_millis() as u64, Ordering::Relaxed);
            });
        }
        {
            let (tap, open, gate, connections, offline) = (tap.clone(), open.clone(), gate.clone(), connections.clone(), offline.clone());
            std::thread::spawn(move || {
                for tcp in listener.incoming().flatten() {
                    if offline.load(Ordering::Relaxed) {
                        let _ = tcp.shutdown(Shutdown::Both);
                        continue;
                    }
                    let Ok(unix) = UnixStream::connect(&socket) else { continue };
                    let _ = tcp.set_nodelay(true);
                    connections.fetch_add(1, Ordering::Relaxed);
                    let stop = Arc::new(AtomicBool::new(false));
                    open.lock().unwrap().push((tcp.try_clone().unwrap(), stop.clone()));
                    let n = connections.load(Ordering::Relaxed);
                    pipe(tcp.try_clone().unwrap(), unix.try_clone().unwrap(), tap.clone(), Dir::Up, shape.clone(), gate.clone(), stop.clone(), n * 2);
                    pipe(unix, tcp, tap.clone(), Dir::Down, shape.clone(), gate.clone(), stop, n * 2 + 1);
                }
            });
        }
        Self { address, tap, open, gate, connections, offline }
    }

    /// Drops every open connection at once, as a phone changing network does: bytes in flight
    /// are lost.
    pub fn drop_all(&self) {
        for (s, stop) in self.open.lock().unwrap().drain(..) {
            stop.store(true, Ordering::Relaxed);
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    pub fn connected(&self) -> bool {
        !self.open.lock().unwrap().is_empty()
    }

    pub fn connections(&self) -> u64 {
        self.connections.load(Ordering::Relaxed)
    }

    /// Stalls so far, and their total length.
    pub fn stalls(&self) -> (u64, Duration) {
        (self.gate.stalls.load(Ordering::Relaxed), Duration::from_millis(self.gate.stalled_ms.load(Ordering::Relaxed)))
    }

    /// Stalls the link now, for `len`.
    pub fn stall(&self, len: Duration) {
        *self.gate.stalled_until.lock().unwrap() = Instant::now() + len;
        self.gate.stalls.fetch_add(1, Ordering::Relaxed);
        self.gate.stalled_ms.fetch_add(len.as_millis() as u64, Ordering::Relaxed);
    }
}

/// Stalls a [`Link`] from another thread.
pub struct StallHandle(Arc<Gate>);

impl StallHandle {
    pub fn of(link: &Link) -> Self {
        Self(link.gate.clone())
    }

    /// Stalls the link now, for `len`.
    pub fn stall(&self, len: Duration) {
        *self.0.stalled_until.lock().unwrap() = Instant::now() + len;
        self.0.stalls.fetch_add(1, Ordering::Relaxed);
        self.0.stalled_ms.fetch_add(len.as_millis() as u64, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn pipe(
    mut from: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
    tap: Arc<Tap>,
    dir: Dir,
    shape: Shape,
    gate: Arc<Gate>,
    stop: Arc<AtomicBool>,
    seed: u64,
) {
    let window = Arc::new(Window { used: Mutex::new(0), freed: Condvar::new(), limit: shape.window.max(1) });
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    {
        let (window, stop) = (window.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                match from.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        // Counted as sent by the peer: what it wrote, whether or not it arrives.
                        tap.feed(seed / 2, dir, &buf[..n]);
                        if !window.take(n, &stop) || tx.send((Instant::now(), buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }
    std::thread::spawn(move || {
        let mut rng = Rng::new(shape.seed ^ seed.wrapping_mul(0x9e37_79b9));
        let mut free = Instant::now();
        for (at, bytes) in rx {
            let mut start = (at + shape.one_way + rng.between(Duration::ZERO, shape.jitter)).max(free);
            // Delivered a packet at a time, as a real link does: what was read in one chunk does
            // not arrive at once after its last byte (a receiver sees the first packet early).
            for packet in bytes.chunks(PACKET) {
                free = start
                    + if shape.bytes_per_sec > 0.0 { Duration::from_secs_f64(packet.len() as f64 / shape.bytes_per_sec) } else { Duration::ZERO };
                loop {
                    let until = (*gate.stalled_until.lock().unwrap()).max(free);
                    let now = Instant::now();
                    if until <= now {
                        break;
                    }
                    std::thread::sleep((until - now).min(Duration::from_millis(20)));
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                }
                if stop.load(Ordering::Relaxed) || to.write_all(packet).is_err() {
                    return;
                }
                start = free;
            }
            window.give(bytes.len());
        }
    });
}

// ── The target link ─────────────────────────────────────────────────────────────────────

#[cfg(feature = "hub")]
pub mod target {
    //! Taps the hub ⇄ `hirdd` stream of every target the hub connects.
    use super::{Dir, Tap};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use hird_hub::{ConnectorFactory, DefaultConnectors};
    use hird_hub::settings::TargetDef;
    use hird_transport::{BoxFuture, ConnectCtx, ConnectError, Connector, Stream};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

    pub struct TappedConnectors {
        pub inner: DefaultConnectors,
        pub tap: Arc<Tap>,
        /// Added each way, as if the target were on another continent (zero: none).
        pub delay: Duration,
    }

    impl ConnectorFactory for TappedConnectors {
        fn connector(&self, target: &TargetDef) -> Result<Arc<dyn Connector>, String> {
            let inner = self.inner.connector(target)?;
            Ok(Arc::new(TappedConnector { inner, tap: self.tap.clone(), delay: self.delay }))
        }
    }

    struct TappedConnector {
        inner: Arc<dyn Connector>,
        tap: Arc<Tap>,
        delay: Duration,
    }

    /// Bytes from `from` reach the returned reader `delay` later, in order.
    fn delayed_reader(mut from: Box<dyn AsyncRead + Send + Unpin>, delay: Duration) -> Box<dyn AsyncRead + Send + Unpin> {
        let (near, far) = tokio::io::duplex(1 << 20);
        let (_, mut write) = tokio::io::split(near);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n) = from.read(&mut buf).await {
                if n == 0 || tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec())).is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some((at, bytes)) = rx.recv().await {
                tokio::time::sleep_until(at).await;
                if write.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        Box::new(far)
    }

    /// Bytes written to the returned writer reach `to` `delay` later, in order.
    fn delayed_writer(mut to: Box<dyn AsyncWrite + Send + Unpin>, delay: Duration) -> Box<dyn AsyncWrite + Send + Unpin> {
        let (near, far) = tokio::io::duplex(1 << 20);
        let (mut read, _) = tokio::io::split(far);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n) = read.read(&mut buf).await {
                if n == 0 || tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec())).is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some((at, bytes)) = rx.recv().await {
                tokio::time::sleep_until(at).await;
                if to.write_all(&bytes).await.is_err() || to.flush().await.is_err() {
                    return;
                }
            }
        });
        Box::new(near)
    }

    impl Connector for TappedConnector {
        fn connect<'a>(&'a self, ctx: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>> {
            Box::pin(async move {
                let s = self.inner.connect(ctx).await?;
                // Each connection is its own compressed stream.
                static CONNECTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let conn = CONNECTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (reader, writer) = if self.delay.is_zero() {
                    (s.reader, s.writer)
                } else {
                    (delayed_reader(s.reader, self.delay), delayed_writer(s.writer, self.delay))
                };
                Ok(Stream {
                    reader: Box::new(TapRead { inner: reader, tap: self.tap.clone(), conn }),
                    writer: Box::new(TapWrite { inner: writer, tap: self.tap.clone(), conn }),
                    child: s.child,
                })
            })
        }

        fn describe(&self) -> String {
            self.inner.describe()
        }

        fn daemon_build(&self) -> Option<String> {
            self.inner.daemon_build()
        }
    }

    struct TapRead {
        inner: Box<dyn AsyncRead + Send + Unpin>,
        tap: Arc<Tap>,
        conn: u64,
    }

    impl AsyncRead for TapRead {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
            let before = buf.filled().len();
            let r = Pin::new(&mut self.inner).poll_read(cx, buf);
            if let Poll::Ready(Ok(())) = &r {
                let got = &buf.filled()[before..];
                if !got.is_empty() {
                    self.tap.feed(self.conn, Dir::Down, got);
                }
            }
            r
        }
    }

    struct TapWrite {
        inner: Box<dyn AsyncWrite + Send + Unpin>,
        tap: Arc<Tap>,
        conn: u64,
    }

    impl AsyncWrite for TapWrite {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
            let r = Pin::new(&mut self.inner).poll_write(cx, buf);
            if let Poll::Ready(Ok(n)) = &r {
                self.tap.feed(self.conn, Dir::Up, &buf[..*n]);
            }
            r
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }

        fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[std::io::IoSlice<'_>]) -> Poll<std::io::Result<usize>> {
            // Tap what was actually written, in order.
            let r = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
            if let &Poll::Ready(Ok(mut n)) = &r {
                for b in bufs {
                    let take = n.min(b.len());
                    self.tap.feed(self.conn, Dir::Up, &b[..take]);
                    n -= take;
                    if n == 0 {
                        break;
                    }
                }
            }
            r
        }

        fn is_write_vectored(&self) -> bool {
            self.inner.is_write_vectored()
        }
    }
}
