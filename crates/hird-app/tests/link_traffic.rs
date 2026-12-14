//! Where the bytes on HIRD's links go, per method and event kind (P617).
//!
//! A real hub on a temporary socket, the real `hirdd` bundle on its fake provider as the one
//! target (its stream tapped by [`link::target::TappedConnectors`]), and the Android window
//! controller (`view_protocol`, hub mode) attached over TCP through [`link::Link`], a shaped
//! loopback proxy: 75 ms ± 30 ms each way, 1 Mbit/s, a 64 KiB in-flight window, and for the
//! lossy runs random stalls of 200 ms – 2 s and abrupt drops.
//!
//! Scenarios: attach, idle with many threads, opening a thread, a long streamed answer, a turn
//! with tool calls and command output, eight parallel workers streaming while the phone views
//! one thread, sidebar churn, a drop and reconnect mid-stream, and the parallel workers again
//! over the lossy link. Each prints the bytes per key on both links.
//!
//! `a_phone_in_the_background` (P620): the phone in the background with ten busy workers and
//! approvals answered elsewhere — bytes, frames and wake-ups (sends more than 1, 2 or 10 s apart)
//! per hour, how soon a request and an agent's call reach it, and how soon it is current after
//! coming back, four times.
//!
//! `#[ignore]`: a measurement, run on demand:
//! `cargo test -p hird-app --features hub --test link_traffic -- --ignored --nocapture`.
//! It needs `daemon/dist/hirdd.mjs` and `node` (or `HIRD_RUNTIME`); without them it says so and
//! passes. The assertions are correctness checks (the phone ends current), never timings.
#![cfg(all(unix, feature = "hub"))]

#[path = "support/link.rs"]
mod link;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use hird_app::view_protocol::{Mode, Options, ViewController};
use hird_hub::client::HubClient;
use hird_hub::{DefaultConnectors, HubConfig, HubPaths};
use hird_transport::LocalConfig;

use link::{Dir, Link, Sent, Shape, Snapshot, Tap};

const WORKERS: usize = 8;
const IDLE_THREADS: usize = 30;

fn bundle() -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = LocalConfig::default_bundle(&root);
    bundle.is_file().then_some(bundle)
}

/// `n` words of text that compresses about as well as an agent's prose or a tool's output:
/// drawn at random from a few hundred English and code words, with numbers and paths, so a
/// compressor finds the vocabulary but not long repeats. Deterministic per `tag`.
fn words(tag: &str, n: usize) -> String {
    const VOCABULARY: &str = "the a an of to in is it that for on with as this be are by from at or which you can not \
        we will if all use when one there has have been more also they their into only new other some these so than \
        then them would should could about after before because between both each first last most must need next same \
        such through under until where while without file files function functions module modules test tests error \
        errors value values type types struct enum trait impl return returns string strings vector map key keys index \
        thread threads message messages request response client server hub target link frame frames byte bytes buffer \
        parse parser parsing span spans token tokens line lines column columns path paths config build release debug \
        warning warnings compile compiling compiled finished running passed failed ignored crate crates package version \
        dependency dependencies feature features option options default field fields method methods call calls handler \
        event events state states update updates change changes read write open close start stop send receive queue \
        lock mutex channel task tasks async await future result ok err some none true false null match loop break \
        continue let mut fn pub use mod self super where clone copy debug display format println assert check verify \
        refactor rename move extract inline split merge keep old behaviour behavior carry their own position offset \
        length size limit page pages cursor item items transcript sidebar window phone network mobile packet loss \
        retry timeout latency bandwidth stall drop reconnect resume replay journal sequence epoch snapshot cache";
    let vocabulary: Vec<&str> = VOCABULARY.split_whitespace().collect();
    let mut seed = tag.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)) | 1;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let r = next();
        let word = match r % 23 {
            0 => format!("{}", r % 10_000),
            1 => format!("src/{}/{}.rs:{}", vocabulary[(r >> 8) as usize % vocabulary.len()], vocabulary[(r >> 20) as usize % vocabulary.len()], (r >> 32) % 900),
            _ => vocabulary[(r >> 8) as usize % vocabulary.len()].to_owned(),
        };
        out.push(if i % 14 == 13 { format!("{word}.") } else { word });
    }
    out.join(" ")
}

struct Frames {
    controller: ViewController,
    composer: Value,
    seen: Vec<(Instant, usize, Value)>,
}

impl Frames {
    fn start(options: Options) -> Self {
        let f = Self { controller: ViewController::start(options).unwrap(), composer: Value::Null, seen: Vec::new() };
        f.command("shell.visible", json!({ "shown": true }));
        f
    }

    fn next(&mut self, wait: Duration) -> bool {
        let Some(frame) = self.controller.wait_frame(wait) else { return false };
        let v: Value = serde_json::from_str(&frame).unwrap_or(Value::Null);
        if let Some(c) = v.pointer("/views/composer") {
            self.composer = c.clone();
        }
        self.seen.push((Instant::now(), frame.len(), v));
        true
    }

    fn until(&mut self, what: &str, timeout: Duration, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.next(Duration::from_millis(50));
        }
    }

    /// Waits until a frame's transcript view contains `text`; the time it appeared.
    fn until_transcript(&mut self, what: &str, text: &str, timeout: Duration) -> Instant {
        let deadline = Instant::now() + timeout;
        let mut checked = 0;
        loop {
            if let Some((at, _, _)) = self.seen[checked..].iter().find(|(_, _, v)| v.pointer("/views/transcript").is_some_and(|t| t.to_string().contains(text))) {
                return *at;
            }
            checked = self.seen.len();
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.next(Duration::from_millis(50));
        }
    }

    /// Waits until a frame from now on contains `text`; the time it appeared.
    fn until_text(&mut self, what: &str, text: &str, timeout: Duration) -> Instant {
        let mark = self.seen.len();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((at, _, _)) = self.seen[mark..].iter().find(|(_, _, v)| v.to_string().contains(text)) {
                return *at;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.next(Duration::from_millis(50));
        }
    }

    fn drain_for(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.next(end.saturating_duration_since(Instant::now()).min(Duration::from_millis(50)));
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    fn command(&self, command: &str, payload: Value) {
        self.controller.command(&json!({ "command": command, "payload": payload }).to_string()).expect("command");
    }
}

/// A desktop notifier that shows nothing.
struct Silent;

impl hird_hub::notify::Notifier for Silent {
    fn launch_window(&self) {}
    fn show(&self, _: hird_hub::notify::Notification, _: hird_hub::notify::Activate, _: hird_hub::notify::Updates) {}
}

/// The hub, the target and a side client on the hub's own socket that drives the threads.
struct Rig {
    dir: tempfile::TempDir,
    socket: PathBuf,
    side: HubClient,
    target: String,
    instance: String,
    cwd: String,
    target_tap: Arc<Tap>,
    /// Thread id → (state, preview), from the side client's index notifications.
    states: HashMap<String, (String, String)>,
    /// The hub's request reminder list as the side client gets it: (thread, request) → when
    /// it first appeared, and when it left (`hub/notifications/subscribe`).
    feed: HashMap<(String, String), (Instant, Option<Instant>)>,
    ops: u64,
    hub: Option<std::thread::JoinHandle<Result<hird_hub::HubExit, hird_hub::HubError>>>,
}

impl Rig {
    fn start(bundle: PathBuf, runtime: std::ffi::OsString) -> Self {
        let dir = tempfile::Builder::new().prefix("lt").tempdir_in("/tmp").unwrap();
        let daemon_home = dir.path().join("target-home");
        std::fs::create_dir_all(&daemon_home).unwrap();
        let local = LocalConfig { runtime, bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
            .with_env("HIRD_FAKE_PROVIDER", "1")
            .with_env("HIRD_CODEX_PROVIDER", "0")
            .with_env("HIRD_CLAUDE_PROVIDER", "0")
            .with_env("HIRD_AGY_PROVIDER", "0")
            .with_env("HIRD_HOME", daemon_home.join(".hird"))
            .with_env("HIRD_SOCKET", dir.path().join("d.sock"))
            .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
            .with_env("HIRD_FAKE_VOICE_CALL", "1")
            .with_env("HOME", &daemon_home);
        let paths = HubPaths::under(&dir.path().join("hub"));
        let socket = paths.socket();
        let target_tap = Tap::new();
        // `HIRD_LT_TARGET_DELAY_MS`: a remote target, this much further away each way.
        let delay = std::env::var("HIRD_LT_TARGET_DELAY_MS").ok().and_then(|v| v.parse().ok()).map_or(Duration::ZERO, Duration::from_millis);
        let connectors = link::target::TappedConnectors { inner: DefaultConnectors { local, wsl: Default::default() }, tap: target_tap.clone(), delay };
        let mut config = HubConfig::new(hird_app::BUILD, paths, Arc::new(connectors));
        config.seed_local_target = false;
        config.handle_signals = false;
        // A real hub always has the desktop's notifier, and follows requests in threads nobody
        // has open only then; this one shows nothing.
        config.notifier = Some(Arc::new(Silent));
        // `HIRD_LT_RELAY_READS=1`: every thread read goes to the target, as before P617.
        config.cache_reads = std::env::var_os("HIRD_LT_RELAY_READS").is_none();
        let hub = std::thread::spawn(move || hird_hub::run_hub(config));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !socket.exists() {
            assert!(Instant::now() < deadline && !hub.is_finished(), "the hub did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let side = HubClient::connect(&socket).unwrap();
        side.request_blocking("hub/hello", json!({ "build": hird_app::BUILD }), Duration::from_secs(30)).unwrap();
        let target = side
            .request_blocking("hub/targets/add", json!({ "name": "local", "transport": { "kind": "local" }, "enabled": true }), Duration::from_secs(30))
            .unwrap()["target"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let deadline = Instant::now() + Duration::from_secs(60);
        let instance = loop {
            if let Ok(p) = side.request_blocking("hub/request", json!({ "target": target, "method": "provider/list", "params": {} }), Duration::from_secs(5))
                && let Some(i) = p["providers"].as_array().and_then(|p| p.first()).and_then(|p| p["instance"].as_str())
            {
                break i.to_owned();
            }
            assert!(Instant::now() < deadline, "the real daemon never offered its fake provider");
            std::thread::sleep(Duration::from_millis(200));
        };
        let cwd = daemon_home.display().to_string();
        Self { dir, socket, side, target, instance, cwd, target_tap, states: HashMap::new(), feed: HashMap::new(), ops: 0, hub: Some(hub) }
    }

    fn routed(&self, method: &str, params: Value) -> Value {
        self.side
            .request_blocking("hub/request", json!({ "target": self.target, "method": method, "params": params }), Duration::from_secs(60))
            .unwrap_or_else(|e| panic!("{method}: {e:?}"))
    }

    fn op(&mut self) -> String {
        self.ops += 1;
        format!("op-lt-{}", self.ops)
    }

    fn new_thread(&mut self, text: &str) -> String {
        let op = self.op();
        let p = json!({ "opId": op, "instance": self.instance, "cwd": self.cwd, "input": [{ "type": "text", "text": text }] });
        self.routed("thread/start", p)["threadId"].as_str().unwrap().to_owned()
    }

    fn turn(&mut self, thread: &str, text: &str) {
        let op = self.op();
        self.routed("turn/start", json!({ "opId": op, "threadId": thread, "input": [{ "type": "text", "text": text }] }));
    }

    /// Reads the side client's notifications into `states` and `feed`.
    fn pump(&mut self) {
        while let Some(m) = self.side.try_recv() {
            let hird_protocol::rpc::Message::Notification { method, params } = m else { continue };
            if method == "hub/notification" && params["method"] == "thread/updated" {
                let t = &params["params"]["thread"];
                if let Some(id) = t["id"].as_str() {
                    self.states.insert(id.to_owned(), (t["state"].as_str().unwrap_or("").to_owned(), t["preview"].as_str().unwrap_or("").to_owned()));
                }
            }
            if method == "hub/notifications/requests" {
                let now = Instant::now();
                let items: Vec<(String, String)> = params["items"].as_array().into_iter().flatten()
                    .map(|i| (i["location"]["threadId"].as_str().unwrap_or("").to_owned(), i["location"]["requestId"].as_str().unwrap_or("").to_owned()))
                    .collect();
                for k in &items {
                    self.feed.entry(k.clone()).or_insert((now, None));
                }
                for (k, (_, gone)) in &mut self.feed {
                    if gone.is_none() && !items.contains(k) {
                        *gone = Some(now);
                    }
                }
            }
        }
    }

    /// Answers a pending approval as another client would (the toast must then go).
    fn allow(&mut self, thread: &str, request: &str) {
        let op = self.op();
        self.routed("request/respond", json!({ "opId": op, "threadId": thread, "requestId": request, "response": { "requestKind": "approval", "decision": "allow" } }));
    }

    /// Waits until every thread is not running and its preview contains its marker.
    fn wait_done(&mut self, threads: &[(String, String)], timeout: Duration, mut tick: impl FnMut()) {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump();
            let done = threads.iter().all(|(t, marker)| self.states.get(t).is_some_and(|(s, p)| s != "running" && p.contains(marker.as_str())));
            if done {
                return;
            }
            assert!(Instant::now() < deadline, "turns did not finish: {:?}", threads.iter().map(|(t, _)| self.states.get(t)).collect::<Vec<_>>());
            tick();
        }
    }
}

/// One scenario's measurement on both links.
struct Measured {
    name: String,
    phone: Snapshot,
    target: Snapshot,
    note: String,
}

fn report(m: &Measured) {
    println!("\n== {} ==", m.name);
    if !m.note.is_empty() {
        println!("  {}", m.note);
    }
    println!("  phone link (hub ⇄ Android controller): wire down {} B (plain {} B), up {} B", m.phone.down(), m.phone.plain[1], m.phone.up());
    print!("{}", m.phone.table(12));
    println!("  target link (hub ⇄ hirdd): wire down {} B (plain {} B), up {} B", m.target.down(), m.target.plain[1], m.target.up());
    print!("{}", m.target.table(12));
}

struct Meter {
    phone: Snapshot,
    target: Snapshot,
}

fn meter(phone: &Tap, target: &Tap) -> Meter {
    Meter { phone: phone.snapshot(), target: target.snapshot() }
}

fn measured(name: &str, since: &Meter, phone: &Tap, target: &Tap, note: String) -> Measured {
    let m = Measured { name: name.into(), phone: phone.snapshot().since(&since.phone), target: target.snapshot().since(&since.target), note };
    report(&m);
    m
}

fn phone_options(address: String, data_dir: PathBuf) -> Options {
    Options {
        mode: Mode::Hub { address, data_dir, startup_dir: None, expected_hub_id: None, client_hostname: None },
        theme: "dark".into(),
        input: "touch".into(),
        requests: true,
        platform: "android".into(),
        browser_host: false,
        custom_fonts: false,
    }
}

fn summary(all: &[Measured]) {
    println!("\n== summary (bytes: wire, and plain = without compression) ==");
    println!("  {:<44} {:>10} {:>10} {:>8} {:>8} {:>10} {:>10} {:>8}", "scenario", "phone↓wire", "phone↓plain", "phone↑", "deltas↓", "target↓wire", "target↓plain", "target↑");
    for m in all {
        println!(
            "  {:<44} {:>10} {:>10} {:>8} {:>8} {:>10} {:>10} {:>8}",
            m.name,
            m.phone.down(),
            m.phone.plain[1],
            m.phone.up(),
            m.phone.sum(Dir::Down, "thread/event itemDelta").frames,
            m.target.down(),
            m.target.plain[1],
            m.target.up()
        );
    }
}

#[test]
#[ignore = "a measurement: run with --ignored --nocapture"]
fn where_the_bytes_go() {
    let Some(bundle) = bundle() else {
        eprintln!("SKIPPED: daemon/dist/hirdd.mjs does not exist");
        return;
    };
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    if std::process::Command::new(&runtime).arg("--version").output().is_err() {
        eprintln!("SKIPPED: the runtime {runtime:?} does not run");
        return;
    }
    let mut rig = Rig::start(bundle, runtime);
    let tt = rig.target_tap.clone();
    let mut all = Vec::new();

    // Threads that exist before the phone attaches: one to view, the workers, idle ones.
    let viewed = rig.new_thread("/fake say VIEWEDOPENING ready");
    let workers: Vec<String> = (0..WORKERS).map(|i| rig.new_thread(&format!("/fake say worker {i} ready"))).collect();
    for i in 0..IDLE_THREADS {
        rig.new_thread(&format!("/fake say idle thread {i}"));
    }
    let mut ready: Vec<(String, String)> = vec![(viewed.clone(), "ready".into())];
    ready.extend(workers.iter().enumerate().map(|(i, w)| (w.clone(), format!("worker {i} ready"))));
    rig.wait_done(&ready, Duration::from_secs(60), || std::thread::sleep(Duration::from_millis(50)));
    std::thread::sleep(Duration::from_secs(2));
    tt.viewed.lock().unwrap().insert(viewed.clone());

    // ── Attach ──
    let phone = Link::start(rig.socket.clone(), Shape::mobile());
    let pt = phone.tap.clone();
    pt.viewed.lock().unwrap().insert(viewed.clone());
    let m = meter(&pt, &tt);
    let t0 = Instant::now();
    let mut f = Frames::start(phone_options(phone.address.clone(), rig.dir.path().join("phone")));
    f.until("the viewed thread in the list", Duration::from_secs(60), |f| {
        f.seen.iter().any(|(_, _, v)| v.pointer("/views/sidebar").is_some_and(|s| s.to_string().contains(&viewed)))
    });
    let attach = t0.elapsed();
    f.drain_for(Duration::from_secs(3));
    all.push(measured("attach (40 threads listed)", &m, &pt, &tt, format!("sidebar shows the thread after {attach:?}")));

    // ── Idle ──
    let m = meter(&pt, &tt);
    f.drain_for(Duration::from_secs(10));
    all.push(measured("idle 10 s, 40 threads", &m, &pt, &tt, String::new()));

    // ── Open a thread ──
    let m = meter(&pt, &tt);
    let t0 = Instant::now();
    let mark = f.seen.len();
    f.command("sidebar.open", json!({ "id": format!("{}/{viewed}", rig.target) }));
    f.until("the thread's composer", Duration::from_secs(30), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(&viewed)));
    f.seen.drain(..mark);
    let shown = f.until_transcript("the opened transcript", "VIEWEDOPENING", Duration::from_secs(30));
    let first_open = shown.duration_since(t0);
    f.drain_for(Duration::from_secs(2));
    all.push(measured("open the viewed thread", &m, &pt, &tt, format!("transcript shown after {first_open:?}")));

    // ── A long streamed answer ──
    let m = meter(&pt, &tt);
    let t0 = Instant::now();
    rig.turn(&viewed, &format!("/fake pace 10\n/fake say STREAMGO {} STREAMEND", words("w", 2000)));
    f.until_text("the streamed answer", "STREAMEND", Duration::from_secs(120));
    let shown = t0.elapsed();
    rig.wait_done(&[(viewed.clone(), "STREAMGO".into())], Duration::from_secs(60), || f.drain_for(Duration::from_millis(50)));
    f.drain_for(Duration::from_secs(1));
    let answer = 2000 * 6;
    all.push(measured("stream a 2000-word answer (open thread)", &m, &pt, &tt, format!("answer ≈ {answer} B of text; last word shown after {shown:?}")));

    // ── Tool calls and command output ──
    let m = meter(&pt, &tt);
    let mut script = String::from("/fake pace 3\n/fake reason Looking at the build first.\n");
    for i in 0..8 {
        script.push_str(&format!("/fake tool cargo test -p crate{i} => {}\n", words(&format!("ok{i}_"), 400)));
    }
    script.push_str("/fake say TOOLSEND\n");
    rig.turn(&viewed, &script);
    f.until_text("the tool turn", "TOOLSEND", Duration::from_secs(120));
    rig.wait_done(&[(viewed.clone(), "TOOLSEND".into())], Duration::from_secs(60), || f.drain_for(Duration::from_millis(50)));
    f.drain_for(Duration::from_secs(1));
    all.push(measured("tool turn: 8 commands, 400 words of output each", &m, &pt, &tt, String::new()));

    // ── Parallel workers while the phone views one thread ──
    let parallel = |rig: &mut Rig, f: &mut Frames, tag: &str| {
        let mut wait = Vec::new();
        for (i, w) in workers.iter().enumerate() {
            let marker = format!("{tag}END{i}");
            rig.turn(w, &format!("/fake pace 10\n/fake say {tag}GO{i} {} {marker}", words(&format!("{tag}{i}_"), 600)));
            wait.push((w.clone(), format!("{tag}GO{i}")));
        }
        let marker = format!("{tag}ENDV");
        rig.turn(&viewed, &format!("/fake pace 10\n/fake say {tag}GOV {} {marker}", words(&format!("{tag}v_"), 600)));
        wait.push((viewed.clone(), format!("{tag}GOV")));
        rig.wait_done(&wait, Duration::from_secs(180), || f.drain_for(Duration::from_millis(50)));
        marker
    };
    let m = meter(&pt, &tt);
    let marker = parallel(&mut rig, &mut f, "p");
    let done = Instant::now();
    let shown = f.until_text("the viewed thread's end", &marker, Duration::from_secs(60));
    f.drain_for(Duration::from_secs(2));
    all.push(measured(
        &format!("{WORKERS} workers + viewed thread streaming 600 words each"),
        &m,
        &pt,
        &tt,
        format!("phone current {:?} after the target finished", shown.saturating_duration_since(done)),
    ));

    // ── Sidebar churn: new threads while the phone watches ──
    let m = meter(&pt, &tt);
    let mut wait = Vec::new();
    for i in 0..10 {
        let marker = format!("churn{i}done");
        let t = rig.new_thread(&format!("/fake pace 10\n/fake say a short answer {}", marker));
        wait.push((t, marker));
    }
    rig.wait_done(&wait, Duration::from_secs(60), || f.drain_for(Duration::from_millis(50)));
    f.drain_for(Duration::from_secs(2));
    all.push(measured("sidebar churn: 10 new threads with short answers", &m, &pt, &tt, String::new()));

    // ── Opening threads the phone has not opened (each a first open, after the saved pages) ──
    let m = meter(&pt, &tt);
    let mut opens = Vec::new();
    for (i, w) in workers.iter().take(3).enumerate() {
        let t0 = Instant::now();
        let mark = f.seen.len();
        f.command("sidebar.open", json!({ "id": format!("{}/{w}", rig.target) }));
        f.until("the worker's composer", Duration::from_secs(30), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(w.as_str())));
        f.seen.drain(..mark);
        let shown = f.until_transcript("the worker's transcript", &format!("pGO{i}"), Duration::from_secs(30));
        opens.push(shown.duration_since(t0));
        f.drain_for(Duration::from_secs(1));
    }
    f.command("sidebar.open", json!({ "id": format!("{}/{viewed}", rig.target) }));
    f.until("back in the viewed thread", Duration::from_secs(30), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(&viewed)));
    f.drain_for(Duration::from_secs(1));
    all.push(measured("open 3 worker threads", &m, &pt, &tt, format!("transcripts shown after {opens:?}")));

    // ── Drop and reconnect mid-stream ──
    let m = meter(&pt, &tt);
    rig.turn(&viewed, &format!("/fake pace 10\n/fake say DROPGO {} DROPEND", words("d", 1000)));
    f.drain_for(Duration::from_secs(3));
    phone.offline.store(true, std::sync::atomic::Ordering::Relaxed);
    phone.drop_all();
    let dropped = Instant::now();
    f.drain_for(Duration::from_secs(5));
    let before_back = pt.snapshot();
    phone.offline.store(false, std::sync::atomic::Ordering::Relaxed);
    let back = Instant::now();
    f.until("attached again", Duration::from_secs(60), |_| phone.connected());
    let shown = f.until_text("the answer after reconnecting", "DROPEND", Duration::from_secs(60));
    rig.wait_done(&[(viewed.clone(), "DROPGO".into())], Duration::from_secs(60), || f.drain_for(Duration::from_millis(50)));
    f.drain_for(Duration::from_secs(3));
    let after = pt.snapshot().since(&before_back);
    all.push(measured(
        "drop 5 s mid-stream, reconnect",
        &m,
        &pt,
        &tt,
        format!(
            "offline {:?}; after the network returned: down {} B, up {} B; answer current {:?} after the network returned",
            back - dropped,
            after.down(),
            after.up(),
            shown.saturating_duration_since(back)
        ),
    ));
    f.controller.stop();

    // ── The same parallel workers over a lossy link ──
    let lossy = Link::start(rig.socket.clone(), Shape::lossy());
    let lt = lossy.tap.clone();
    lt.viewed.lock().unwrap().insert(viewed.clone());
    let mut g = Frames::start(phone_options(lossy.address.clone(), rig.dir.path().join("lossy-phone")));
    g.until("the viewed thread in the list", Duration::from_secs(60), |f| {
        f.seen.iter().any(|(_, _, v)| v.pointer("/views/sidebar").is_some_and(|s| s.to_string().contains(&viewed)))
    });
    g.command("sidebar.open", json!({ "id": format!("{}/{viewed}", rig.target) }));
    g.until("the thread's composer", Duration::from_secs(60), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(&viewed)));
    g.drain_for(Duration::from_secs(2));
    let m = meter(&lt, &tt);
    let stalls0 = lossy.stalls();
    let marker = parallel(&mut rig, &mut g, "l");
    let done = Instant::now();
    let shown = g.until_text("the viewed thread's end (lossy)", &marker, Duration::from_secs(120));
    g.drain_for(Duration::from_secs(3));
    let stalls = lossy.stalls();
    all.push(measured(
        &format!("lossy: {WORKERS} workers + viewed, stalls"),
        &m,
        &lt,
        &tt,
        format!(
            "{} stalls, {:?} stalled; phone current {:?} after the target finished",
            stalls.0 - stalls0.0,
            stalls.1 - stalls0.1,
            shown.saturating_duration_since(done)
        ),
    ));
    g.controller.stop();

    summary(&all);
    let _ = rig.side.request_blocking("hub/shutdown", json!({}), Duration::from_secs(10));
    if let Some(h) = rig.hub.take() {
        let _ = h.join();
    }
}

/// The request list (`shell.requests`) and the "N need you" count in a frame, if it has a shell.
fn notification_view(v: &Value) -> Option<(Vec<(String, String)>, u64)> {
    let shell = v.pointer("/views/shell")?;
    let items = shell["requests"]["items"].as_array().into_iter().flatten()
        .map(|i| {
            let thread = i["threadId"].as_str().unwrap_or("");
            (thread.rsplit('/').next().unwrap_or(thread).to_owned(), i["requestId"].as_str().unwrap_or("").to_owned())
        })
        .collect();
    Some((items, shell["needs"].as_u64().unwrap_or(0)))
}

/// Answers, as another client, every approval that has been in the hub's list for 6 s.
fn answer_due(rig: &mut Rig, answered: &mut std::collections::HashSet<(String, String)>) {
    let due: Vec<(String, String)> = rig.feed.iter()
        .filter(|(k, (at, gone))| gone.is_none() && at.elapsed() >= Duration::from_secs(6) && !answered.contains(*k))
        .map(|(k, _)| k.clone()).collect();
    for (thread, request) in due {
        answered.insert((thread.clone(), request.clone()));
        rig.allow(&thread, &request);
    }
}

/// Wake-ups and bytes of a timeline, per hour of `span`.
fn wakeups(name: &str, log: &[Sent], span: Duration) {
    let per_hour = 3600.0 / span.as_secs_f64();
    let down: Vec<Sent> = log.iter().filter(|e| e.dir == Dir::Down).cloned().collect();
    let (wire, plain) = (log.iter().map(|e| e.wire).sum::<usize>(), log.iter().map(|e| e.plain).sum::<usize>());
    let (dwire, dplain) = (down.iter().map(|e| e.wire).sum::<usize>(), down.iter().map(|e| e.plain).sum::<usize>());
    println!("\n== {name}: {:.0} s ==", span.as_secs_f64());
    println!("  both ways: {wire} B on the wire ({plain} B uncompressed), {} frames → {:.0} KB/h wire, {:.0} KB/h uncompressed",
        log.len(), wire as f64 * per_hour / 1000.0, plain as f64 * per_hour / 1000.0);
    println!("  down: {dwire} B wire ({dplain} B uncompressed), {} frames", down.len());
    for gap in [1, 2, 10] {
        let b = link::bursts(log, Duration::from_secs(gap));
        println!("  wake-ups (sends > {gap} s apart, either way): {} → {:.0}/h", b.len(), b.len() as f64 * per_hour);
    }
    let mut keys: HashMap<String, (usize, usize, usize)> = HashMap::new();
    for e in log {
        let k = keys.entry(format!("{} {}", if e.dir == Dir::Down { "↓" } else { "↑" }, e.key)).or_default();
        k.0 += 1;
        k.1 += e.wire;
        k.2 += e.plain;
    }
    let mut rows: Vec<_> = keys.into_iter().collect();
    rows.sort_by(|a, b| b.1.2.cmp(&a.1.2));
    for (k, (n, w, p)) in rows.iter().take(25) {
        println!("    {p:>9} B plain {w:>8} B wire {n:>6} frames  {k}");
    }
    // Which keys start a wake-up (the first frame of each burst, 2 s gaps).
    let mut starts: HashMap<&str, usize> = HashMap::new();
    for (_, _, members) in link::bursts(log, Duration::from_secs(2)) {
        *starts.entry(members[0].key.as_str()).or_default() += 1;
    }
    let mut starts: Vec<_> = starts.into_iter().collect();
    starts.sort_by(|a, b| b.1.cmp(&a.1));
    println!("  what woke the link (first frame of each 2 s burst): {starts:?}");
}

const BG_WORKERS: usize = 10;

/// A phone in the background (P619, P620) with ten busy workers: what it still receives, how
/// often the link wakes, how soon a request reaches its notifications, and how long it takes to
/// be current after coming back.
///
/// `HIRD_LT_BG_SECS` (default 120): how long the workers run; `HIRD_LT_SHAPE=mobile` for the
/// link without stalls (default: lossy).
#[test]
#[ignore = "a measurement: run with --ignored --nocapture"]
fn a_phone_in_the_background() {
    let Some(bundle) = bundle() else {
        eprintln!("SKIPPED: daemon/dist/hirdd.mjs does not exist");
        return;
    };
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    if std::process::Command::new(&runtime).arg("--version").output().is_err() {
        eprintln!("SKIPPED: the runtime {runtime:?} does not run");
        return;
    }
    let busy = Duration::from_secs(std::env::var("HIRD_LT_BG_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(120));
    let shape = if std::env::var("HIRD_LT_SHAPE").as_deref() == Ok("mobile") { Shape::mobile() } else { Shape::lossy() };
    let mut rig = Rig::start(bundle, runtime);
    rig.side.request_blocking("hub/notifications/subscribe", json!({}), Duration::from_secs(10)).unwrap();
    let viewed = rig.new_thread("/fake say VIEWEDOPENING ready");
    let workers: Vec<String> = (0..BG_WORKERS).map(|i| rig.new_thread(&format!("/fake say worker {i} ready"))).collect();
    for i in 0..IDLE_THREADS {
        rig.new_thread(&format!("/fake say idle thread {i}"));
    }
    let mut ready: Vec<(String, String)> = vec![(viewed.clone(), "ready".into())];
    ready.extend(workers.iter().enumerate().map(|(i, w)| (w.clone(), format!("worker {i} ready"))));
    rig.wait_done(&ready, Duration::from_secs(60), || std::thread::sleep(Duration::from_millis(50)));

    let phone = Link::start(rig.socket.clone(), shape);
    let pt = phone.tap.clone();
    let mut options = phone_options(phone.address.clone(), rig.dir.path().join("phone"));
    if let Mode::Hub { client_hostname, .. } = &mut options.mode {
        *client_hostname = Some("phone".into());
    }
    let mut f = Frames::start(options);
    f.until("the viewed thread in the list", Duration::from_secs(60), |f| {
        f.seen.iter().any(|(_, _, v)| v.pointer("/views/sidebar").is_some_and(|s| s.to_string().contains(&viewed)))
    });
    f.command("sidebar.open", json!({ "id": format!("{}/{viewed}", rig.target) }));
    f.until("the thread's composer", Duration::from_secs(60), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(&viewed)));
    f.until_transcript("the opened transcript", "VIEWEDOPENING", Duration::from_secs(60));
    f.drain_for(Duration::from_secs(3));

    // `HIRD_LT_WATCH=n` (default 0): "Tell me when it finishes" (P629, Notify) on the first n
    // workers, so each of their turn ends is told to the phone in the background.
    let watched = std::env::var("HIRD_LT_WATCH").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(BG_WORKERS);
    for w in &workers[..watched] {
        rig.side.request_blocking("hub/view/set", json!({ "target": rig.target, "threadId": w, "finishNotice": "notify" }), Duration::from_secs(10)).unwrap();
    }
    if watched > 0 {
        f.until("the bells", Duration::from_secs(30), |f| f.seen.iter().rev().take(5).any(|(_, _, v)|
            v.pointer("/views/sidebar").is_some_and(|s| s.to_string().matches("\"finishNotice\":\"notify\"").count() >= watched)));
    }

    // The app stops (Android's onStop).
    f.command("shell.visibleRequests", json!({ "cards": [] }));
    f.command("shell.visible", json!({ "shown": false, "hidden": true }));
    f.drain_for(Duration::from_secs(3));
    let frames_before = f.seen.len();
    let m = meter(&pt, &rig.target_tap);
    let t0 = Instant::now();

    // Ten workers and the viewed thread run turn after turn; every 20 s one asks for an approval
    // that another client answers 6 s after it appears.
    let mut all: Vec<String> = workers.clone();
    all.push(viewed.clone());
    let mut marker: Vec<Option<String>> = vec![None; all.len()];
    let mut turns = vec![0usize; all.len()];
    let mut next_ask = t0 + Duration::from_secs(5);
    let mut asks = 0usize;
    let mut answered: std::collections::HashSet<(String, String)> = Default::default();
    let mut needs_seen: Vec<(Instant, u64)> = Vec::new();
    let mut phone_feed: HashMap<(String, String), (Instant, Option<Instant>)> = HashMap::new();
    let mut scan = frames_before;
    let observe = |f: &Frames, scan: &mut usize, needs_seen: &mut Vec<(Instant, u64)>, phone_feed: &mut HashMap<(String, String), (Instant, Option<Instant>)>| {
        for (at, _, v) in &f.seen[*scan..] {
            if let Some((items, needs)) = notification_view(v) {
                if needs_seen.last().is_none_or(|(_, n)| *n != needs) {
                    needs_seen.push((*at, needs));
                }
                for k in &items {
                    phone_feed.entry(k.clone()).or_insert((*at, None));
                }
                for (k, (_, gone)) in phone_feed.iter_mut() {
                    if gone.is_none() && !items.contains(k) {
                        *gone = Some(*at);
                    }
                }
            }
        }
        *scan = f.seen.len();
    };
    while t0.elapsed() < busy {
        rig.pump();
        for (i, t) in all.iter().enumerate() {
            let free = marker[i].as_ref().is_none_or(|mk| rig.states.get(t).is_some_and(|(s, p)| s != "running" && s != "needsAttention" && p.contains(mk.as_str())));
            if free {
                turns[i] += 1;
                let mk = format!("bg{i}t{}end", turns[i]);
                let ask = i < BG_WORKERS && Instant::now() >= next_ask;
                let approve = if ask { asks += 1; next_ask += Duration::from_secs(20); format!("/fake approve deploy {asks}\n") } else { String::new() };
                rig.turn(t, &format!("/fake pace 20\n/fake reason {}\n{approve}/fake tool cargo check => {}\n/fake say {mk} {}", words("r", 40), words("o", 60), words(&format!("a{i}_"), 200)));
                marker[i] = Some(mk);
            }
        }
        answer_due(&mut rig, &mut answered);
        f.drain_for(Duration::from_millis(100));
        observe(&f, &mut scan, &mut needs_seen, &mut phone_feed);
    }
    // Let the last turns finish, still in the background, answering what they ask.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        rig.pump();
        answer_due(&mut rig, &mut answered);
        let done = all.iter().zip(&marker).all(|(t, mk)| rig.states.get(t).is_some_and(|(s, p)| s != "running" && s != "needsAttention" && mk.as_ref().is_none_or(|mk| p.contains(mk.as_str()))));
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "turns did not finish: {:?}; requests in the hub's list {:?}, answered {:?}",
            all.iter().map(|t| rig.states.get(t)).collect::<Vec<_>>(), rig.feed, answered);
        f.drain_for(Duration::from_millis(100));
        observe(&f, &mut scan, &mut needs_seen, &mut phone_feed);
    }
    f.drain_for(Duration::from_secs(2));
    observe(&f, &mut scan, &mut needs_seen, &mut phone_feed);
    let busy_span = t0.elapsed();
    let busy_log = pt.log_since(t0);
    let busy_m = measured(&format!("background, {BG_WORKERS} workers + the open thread busy"), &m, &pt, &rig.target_tap,
        format!("{} turns, {asks} approvals answered elsewhere", turns.iter().sum::<usize>()));
    wakeups("background busy", &busy_log, busy_span);
    println!("  view frames the controller wrote meanwhile: {} ({} KB)", f.seen.len() - frames_before,
        f.seen[frames_before..].iter().map(|(_, n, _)| n).sum::<usize>() / 1000);
    if watched > 0 {
        let told: std::collections::BTreeSet<String> = f.seen[frames_before..].iter()
            .filter_map(|(_, _, v)| v.pointer("/views/shell/finished").and_then(Value::as_array).cloned())
            .flatten().filter_map(|n| n["key"].as_str().map(str::to_owned)).collect();
        let ends: usize = turns[..watched].iter().sum();
        println!("  watched workers: {watched}; their turn ends {ends}; finished notices on the phone {}", told.len());
        assert!(!told.is_empty(), "a watched worker's end reached the phone in the background");
    }

    // Notification latency: the request in the hub's list → in the phone's frames.
    let mut shown = Vec::new();
    let mut cleared = Vec::new();
    for (k, (hub_at, hub_gone)) in &rig.feed {
        if let Some((phone_at, phone_gone)) = phone_feed.get(k) {
            shown.push(phone_at.saturating_duration_since(*hub_at));
            if let (Some(h), Some(p)) = (hub_gone, phone_gone) {
                cleared.push(p.saturating_duration_since(*h));
            }
        } else {
            println!("  request {k:?} never reached the phone's notifications");
        }
    }
    shown.sort();
    cleared.sort();
    println!("  requests: {} in the hub's list; on the phone after {:?} (sorted); cleared after {:?}", rig.feed.len(), shown, cleared);
    println!("  needs-you count changes on the phone: {:?}", needs_seen.iter().map(|(at, n)| (at.duration_since(t0).as_millis(), *n)).collect::<Vec<_>>());
    assert_eq!(shown.len(), rig.feed.len(), "every request reached the phone's notifications");

    // Idle in the background.
    let idle = Duration::from_secs(60);
    let t1 = Instant::now();
    f.drain_for(idle);
    wakeups("background idle", &pt.log_since(t1), idle);

    // Compare a hypothetical 30 s keepalive with the same idle minute. Only
    // this ignored experiment sends repeated wake checks (P703).
    if std::env::var_os("HIRD_LT_WAKE").is_some() {
        let start = Instant::now();
        for _ in 0..2 {
            f.command("shell.wake", json!({}));
            f.drain_for(Duration::from_secs(30));
        }
        wakeups("background idle with two probes", &pt.log_since(start), start.elapsed());
    }

    // An agent calls the user (`call_user`) while the phone is in the background: how soon the
    // phone rings (its frames carry `shell.incomingAgentCall`).
    rig.side.request_blocking("hub/settings/update", json!({ "agentCallPolicy": "always" }), Duration::from_secs(10)).unwrap();
    let caller = workers[0].clone();
    let mark = f.seen.len();
    let called = Instant::now();
    rig.turn(&caller, "/fake mesh call_user {\"reason\":\"The deploy needs your decision\"}");
    let deadline = Instant::now() + Duration::from_secs(30);
    let rang = loop {
        if let Some((at, _, _)) = f.seen[mark..].iter().find(|(_, _, v)| v.pointer("/views/shell/incomingAgentCall").is_some_and(|c| c.is_object())) {
            break Some(*at);
        }
        if Instant::now() > deadline {
            break None;
        }
        f.next(Duration::from_millis(20));
    };
    match rang {
        Some(rang) => println!("\n== an agent calls the user in the background ==\n  call_user → the phone rings after {:?}", rang.duration_since(called)),
        None => {
            let read = rig.routed("thread/read", json!({ "threadId": caller, "maxBytes": 65536 }));
            let tail: Vec<String> = read["items"].as_array().into_iter().flatten().rev().take(3).map(|i| i.to_string().chars().take(600).collect()).collect();
            println!("\n== an agent calls the user in the background ==\n  THE PHONE NEVER RANG; the caller's last items: {tail:#?}");
        }
    }
    // The call is not answered; it expires and the caller's turn ends.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        rig.pump();
        if rig.states.get(&caller).is_some_and(|(s, _)| s != "running") && called.elapsed() > Duration::from_secs(5) {
            break;
        }
        assert!(Instant::now() < deadline, "the caller's turn did not end");
        f.drain_for(Duration::from_millis(200));
    }
    f.drain_for(Duration::from_secs(2));

    // Back in front: how soon the list and the open thread are current. Then, three more times:
    // 20 s in the background while the open thread and three workers each run a turn, and back.
    let mut returns = Vec::new();
    let mut back_m = None;
    for round in 0..4 {
        if round > 0 {
            f.command("shell.visibleRequests", json!({ "cards": [] }));
            f.command("shell.visible", json!({ "shown": false, "hidden": true }));
            f.drain_for(Duration::from_secs(2));
            let mut wait = Vec::new();
            for (i, t) in all.iter().enumerate().filter(|(i, _)| *i < 3 || *i == BG_WORKERS) {
                let mk = format!("bg{i}r{round}end");
                rig.turn(t, &format!("/fake pace 20\n/fake tool make => {}\n/fake say {mk} {}", words("o", 60), words(&format!("r{i}_"), 150)));
                marker[i] = Some(mk.clone());
                wait.push((t.clone(), mk));
            }
            rig.wait_done(&wait, Duration::from_secs(60), || f.drain_for(Duration::from_millis(100)));
            f.drain_for(Duration::from_secs(20));
        }
        let m = meter(&pt, &rig.target_tap);
        let back = Instant::now();
        let mark = f.seen.len();
        f.command("shell.visible", json!({ "shown": true, "hidden": false }));
        let last_viewed = marker[BG_WORKERS].clone().unwrap();
        f.seen.drain(..mark);
        let transcript_at = f.until_transcript("the open thread current", &last_viewed, Duration::from_secs(60));
        let mut sidebar_at = None;
        let deadline = Instant::now() + Duration::from_secs(60);
        while sidebar_at.is_none() {
            let latest = f.seen.iter().rev().find_map(|(at, _, v)| v.pointer("/views/sidebar").map(|s| (*at, s.to_string())));
            if let Some((at, s)) = latest
                && !s.contains("\"status\":\"running\"") && !s.contains("\"status\":\"needs you\"")
            {
                sidebar_at = Some(at);
            }
            assert!(Instant::now() < deadline, "the list did not become current");
            f.next(Duration::from_millis(50));
        }
        let shown = (transcript_at.saturating_duration_since(back), sidebar_at.unwrap().saturating_duration_since(back));
        returns.push(shown);
        f.drain_for(Duration::from_secs(3));
        let name = if round == 0 { "back in front".to_owned() } else { format!("back in front again ({round})") };
        let measured = measured(&name, &m, &pt, &rig.target_tap, format!("open thread current after {:?}, list current after {:?}", shown.0, shown.1));
        back_m.get_or_insert(measured);
    }
    let back_m = back_m.unwrap();
    println!("\n== summary ==\n  background busy: down {} B / up {} B wire per {:.0} s; back in front: down {} B / up {} B",
        busy_m.phone.down(), busy_m.phone.up(), busy_span.as_secs_f64(), back_m.phone.down(), back_m.phone.up());
    println!("  back in front, (open thread, list) current after: {returns:?}");
    f.controller.stop();
    let _ = rig.side.request_blocking("hub/shutdown", json!({}), Duration::from_secs(10));
    if let Some(h) = rig.hub.take() {
        let _ = h.join();
    }
}

