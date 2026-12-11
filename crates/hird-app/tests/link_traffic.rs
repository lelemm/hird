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

use link::{Dir, Link, Shape, Snapshot, Tap};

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
            .with_env("HIRD_HOME", daemon_home.join(".hird"))
            .with_env("HIRD_SOCKET", dir.path().join("d.sock"))
            .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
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
        Self { dir, socket, side, target, instance, cwd, target_tap, states: HashMap::new(), ops: 0, hub: Some(hub) }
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

    /// Reads the side client's notifications into `states`.
    fn pump(&mut self) {
        while let Some(m) = self.side.try_recv() {
            if let hird_protocol::rpc::Message::Notification { method, params } = m
                && method == "hub/notification"
                && params["method"] == "thread/updated"
            {
                let t = &params["params"]["thread"];
                if let Some(id) = t["id"].as_str() {
                    self.states.insert(id.to_owned(), (t["state"].as_str().unwrap_or("").to_owned(), t["preview"].as_str().unwrap_or("").to_owned()));
                }
            }
        }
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
