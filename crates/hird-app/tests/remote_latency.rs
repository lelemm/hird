//! Interactive latency on the phone's link (P618, docs/14-android.md#the-link): the Android
//! window controller (`view_protocol`, hub mode) attaches over TCP to a shaping proxy in front of
//! a real hub on a temporary socket, with the real `hirdd` bundle on its fake provider (which
//! also transcribes, `FAKE_TRANSCRIBE=ready`) as the one target.
//!
//! The proxy has a mobile-data shape (75 ms each way, 1 Mbit/s each way). It can add loss as
//! TCP shows it to an application — a held segment and everything behind it, released after a
//! retransmission timeout — and it can stall the link outright (bytes held, nothing closed),
//! the way a phone's connection looks while it changes network.
//!
//! `#[ignore]`: measurements with wall-clock numbers, run on demand:
//! `cargo test -p hird-app --test remote_latency -- --ignored --nocapture --test-threads 1`.
//! It needs `daemon/dist/hirdd.mjs` and `node` (or `HIRD_RUNTIME`); without them it says so and
//! passes. The assertions are correctness checks (the words arrive, a send is not lost or
//! duplicated), never the timings.
#![cfg(all(unix, feature = "hub"))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};
use hird_app::view_protocol::{Mode, Options, ViewController};
use hird_hub::client::HubClient;
use hird_hub::{DefaultConnectors, HubConfig, HubPaths};
use hird_transport::LocalConfig;

const ONE_WAY: Duration = Duration::from_millis(75);
const BYTES_PER_SEC: f64 = 125_000.0; // 1 Mbit/s

/// The link's state, shared with the test.
#[derive(Default)]
struct Link {
    up: AtomicU64,
    down: AtomicU64,
    /// While set, nothing crosses (bytes are held, as TCP holds them in an outage).
    stalled: AtomicBool,
    /// Per mille of reads held back for one retransmission timeout (with everything behind).
    loss_permille: AtomicU64,
    /// Open connections, to drop them as a phone changing network would.
    open: Mutex<Vec<std::net::TcpStream>>,
}

impl Link {
    fn bytes(&self) -> (u64, u64) {
        (self.up.load(Ordering::Relaxed), self.down.load(Ordering::Relaxed))
    }

    fn drop_all(&self) {
        for s in self.open.lock().unwrap().drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The retransmission timeout a lost segment costs (Linux's minimum RTO is 200 ms; a mobile
/// path's is usually larger).
const RTO: Duration = Duration::from_millis(300);

fn pipe(mut from: impl Read + Send + 'static, mut to: impl Write + Send + 'static, link: Arc<Link>, up: bool) {
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if tx.send((Instant::now(), buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
    });
    std::thread::spawn(move || {
        let mut free = Instant::now();
        let mut seed: u64 = if up { 0x9e37_79b9_7f4a_7c15 } else { 0x2545_f491_4f6c_dd1d };
        for (at, bytes) in rx {
            while link.stalled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
                free = free.max(Instant::now());
            }
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let lost = seed % 1000 < link.loss_permille.load(Ordering::Relaxed);
            let start = (at + ONE_WAY + if lost { RTO } else { Duration::ZERO }).max(free);
            free = start + Duration::from_secs_f64(bytes.len() as f64 / BYTES_PER_SEC);
            let now = Instant::now();
            if free > now {
                std::thread::sleep(free - now);
            }
            let c = if up { &link.up } else { &link.down };
            c.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            if to.write_all(&bytes).is_err() {
                return;
            }
        }
    });
}

fn proxy(socket: PathBuf, link: Arc<Link>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback proxy");
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let Ok(unix) = UnixStream::connect(&socket) else { continue };
            let _ = tcp.set_nodelay(true);
            link.open.lock().unwrap().push(tcp.try_clone().unwrap());
            pipe(tcp.try_clone().unwrap(), unix.try_clone().unwrap(), link.clone(), true);
            pipe(unix, tcp, link.clone(), false);
        }
    });
    address
}

fn bundle() -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = LocalConfig::default_bundle(&root);
    bundle.is_file().then_some(bundle)
}

/// Frames from the controller, each parsed, with the time it was taken.
struct Frames {
    controller: ViewController,
    composer: Value,
    /// `shell.hub.attached`, as last sent.
    attached: bool,
    seen: Vec<(Instant, String, Value)>,
}

impl Frames {
    fn next(&mut self, wait: Duration) -> bool {
        let Some(frame) = self.controller.wait_frame(wait) else { return false };
        let v: Value = serde_json::from_str(&frame).unwrap_or(Value::Null);
        if let Some(c) = v.pointer("/views/composer") {
            self.composer = c.clone();
        }
        if let Some(a) = v.pointer("/views/shell/hub/attached").and_then(Value::as_bool) {
            self.attached = a;
        }
        self.seen.push((Instant::now(), frame, v));
        true
    }

    /// Waits until `done` holds; the time it first held.
    fn until(&mut self, what: &str, timeout: Duration, mut done: impl FnMut(&Self) -> bool) -> Instant {
        let deadline = Instant::now() + timeout;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}; composer {}", self.composer);
            self.next(Duration::from_millis(20));
        }
        self.seen.last().map_or_else(Instant::now, |(at, _, _)| *at)
    }

    /// The first frame from `mark` on whose text contains `needle`.
    fn find_text(&mut self, mark: usize, needle: &str, what: &str, timeout: Duration) -> Instant {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((at, _, _)) = self.seen[mark..].iter().find(|(_, s, _)| s.contains(needle)) {
                return *at;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.next(Duration::from_millis(20));
        }
    }

    fn drain_for(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.next(end.saturating_duration_since(Instant::now()).min(Duration::from_millis(20)));
        }
    }

    #[allow(clippy::needless_pass_by_value)] // json!() at every call
    fn command(&self, command: &str, payload: Value) {
        self.controller.command(&json!({ "command": command, "payload": payload }).to_string()).expect("command");
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    hub: Option<std::thread::JoinHandle<Result<hird_hub::HubExit, hird_hub::HubError>>>,
    side: HubClient,
    target: String,
    thread: String,
    link: Arc<Link>,
    phone: Frames,
    key: String,
}

impl Rig {
    fn routed(&self, m: &str, p: Value) -> Value {
        self.side
            .request_blocking("hub/request", json!({ "target": self.target, "method": m, "params": p }), Duration::from_secs(60))
            .unwrap_or_else(|e| panic!("{m}: {e:?}"))
    }

    fn start() -> Option<Self> {
        let Some(bundle) = bundle() else {
            eprintln!("SKIPPED: daemon/dist/hirdd.mjs does not exist");
            return None;
        };
        let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
        if std::process::Command::new(&runtime).arg("--version").output().is_err() {
            eprintln!("SKIPPED: the runtime {runtime:?} does not run");
            return None;
        }
        let dir = tempfile::Builder::new().prefix("yt").tempdir_in("/tmp").unwrap();
        let daemon_home = dir.path().join("target-home");
        std::fs::create_dir_all(daemon_home.join(".hird")).unwrap();
        // The fake instance that transcribes (16 kHz mono pcm16le, one word per 100 ms).
        std::fs::write(daemon_home.join(".hird/instances.json"), json!({ "instances": [
            { "id": "pi_voice", "kind": "fake", "name": "voice", "enabled": true, "backend": "auto", "env": { "FAKE_TRANSCRIBE": "ready" } },
        ] }).to_string()).unwrap();
        let local = LocalConfig { runtime, bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
            .with_env("HIRD_FAKE_PROVIDER", "1")
            .with_env("HIRD_CODEX_PROVIDER", "0")
            .with_env("HIRD_CLAUDE_PROVIDER", "0")
            .with_env("HIRD_AGY_PROVIDER", "0")
            .with_env("HIRD_HOME", daemon_home.join(".hird"))
            .with_env("HIRD_SOCKET", dir.path().join("d.sock"))
            .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
            .with_env("HOME", &daemon_home);
        let paths = HubPaths::under(&dir.path().join("hub"));
        let socket = paths.socket();
        let mut config = HubConfig::new(hird_app::BUILD, paths, Arc::new(DefaultConnectors { local, wsl: Default::default() }));
        config.seed_local_target = false;
        config.handle_signals = false;
        let hub = std::thread::spawn(move || hird_hub::run_hub(config));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !socket.exists() {
            assert!(Instant::now() < deadline && !hub.is_finished(), "the hub did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let side = HubClient::connect(&socket).unwrap();
        let call = |m: &str, p: Value| side.request_blocking(m, p, Duration::from_secs(30)).unwrap_or_else(|e| panic!("{m}: {e:?}"));
        call("hub/hello", json!({ "build": hird_app::BUILD }));
        let target = call("hub/targets/add", json!({ "name": "local", "transport": { "kind": "local" }, "enabled": true }))["target"]["id"].as_str().unwrap().to_owned();
        let deadline = Instant::now() + Duration::from_secs(60);
        let instance = loop {
            if let Ok(p) = side.request_blocking("hub/request", json!({ "target": target, "method": "provider/list", "params": {} }), Duration::from_secs(5))
                && let Some(i) = p["providers"].as_array().and_then(|p| p.iter().find(|p| p["instance"] == "pi_voice" && p["status"] == "ready")).and_then(|p| p["instance"].as_str())
            {
                break i.to_owned();
            }
            assert!(Instant::now() < deadline, "the real daemon never offered its fake provider");
            std::thread::sleep(Duration::from_millis(200));
        };
        // A transcript of some size, as a working thread has: 120 turns.
        let script: String = std::iter::once("/fake pace 0\n".to_owned()).chain((0..120).map(|i| format!("/fake say Answer {i}: {}\n", "lorem ipsum dolor sit amet ".repeat(8)))).collect();
        let thread = side.request_blocking("hub/request", json!({ "target": target, "method": "thread/start", "params": {
            "opId": "op-lat-1", "instance": instance, "cwd": daemon_home.display().to_string(),
            "input": [{ "type": "text", "text": script }],
        }}), Duration::from_secs(60)).unwrap()["threadId"].as_str().unwrap().to_owned();
        let address = format!("{target}/{thread}");

        let link = Arc::new(Link::default());
        let hub_address = proxy(socket, link.clone());
        let options = Options {
            mode: Mode::Hub { address: hub_address, data_dir: dir.path().join("phone"), startup_dir: None, expected_hub_id: None, client_hostname: None },
            theme: "dark".into(),
            input: "touch".into(),
            requests: true,
            platform: "android".into(),
            browser_host: false,
            custom_fonts: false,
        };
        let mut phone = Frames { controller: ViewController::start(options).unwrap(), composer: Value::Null, attached: false, seen: Vec::new() };
        phone.command("shell.visible", json!({ "shown": true }));
        phone.until("the thread in the list", Duration::from_secs(60), |f| {
            f.seen.iter().any(|(_, s, v)| v.pointer("/views/sidebar").is_some() && s.contains(&thread))
        });
        phone.command("sidebar.open", json!({ "id": address }));
        phone.command("shell.threadVisible", json!({ "id": address }));
        phone.until("the thread's composer", Duration::from_secs(30), |f| f.composer["key"].as_str().is_some_and(|k| k.contains(&thread)));
        phone.find_text(0, "Answer 119", "the transcript", Duration::from_secs(60));
        phone.drain_for(Duration::from_secs(2));
        let key = phone.composer["key"].as_str().unwrap().to_owned();
        Some(Self { _dir: dir, hub: Some(hub), side, target, thread, link, phone, key })
    }

    /// Types `text` and taps Send; the times of the echo, of the end of "Sending…" and of the
    /// fake's answer (the text holds `/fake say <token>`).
    fn send(&mut self, text: &str, token: &str) -> (Duration, Duration, Duration) {
        let f = &mut self.phone;
        f.command("composer.edit", json!({ "key": self.key, "text": text, "caret": text.len() }));
        f.until("the typed text", Duration::from_secs(10), |f| f.composer["text"] == text);
        let mark = f.seen.len();
        let tapped = Instant::now();
        f.command("composer.send", json!({ "key": self.key }));
        let echo = f.find_text(mark, token, "the echo", Duration::from_secs(10));
        // The answer is a later item; "Sending…" leaves with the real user item before it.
        let answer = f.find_text(mark, &format!("\"{token}"), "the answer", Duration::from_secs(120));
        let sent = f.seen[mark..]
            .iter()
            .filter(|(_, s, _)| s.contains(token) && !s.contains("Sending…"))
            .map(|(at, _, _)| *at)
            .find(|at| *at > echo)
            .unwrap_or(answer);
        (echo - tapped, sent - tapped, answer - tapped)
    }

    /// Dictates `seconds` of audio in real time (100 ms chunks); the times from the start to
    /// "listening", from the first audio to the first words, and from the stop to the words
    /// at the caret; and the bytes it took up the link.
    #[allow(clippy::cast_possible_truncation, reason = "a test signal inside the i16 range")]
    fn dictate(&mut self, seconds: u32, during: impl Fn(&Link, u32)) -> (Duration, Duration, Duration, u64) {
        let f = &mut self.phone;
        let before = self.link.bytes();
        let mark = f.seen.len();
        let started = Instant::now();
        f.command("composer.voiceStart", json!({ "key": self.key }));
        // Speech-like noise (it does not compress away), 100 ms per chunk at 16 kHz mono.
        // Different audio each time: the link compresses (P616) and would find a repeat.
        let mut seed = u32::try_from(mark).unwrap_or(0).wrapping_mul(2_654_435_761) | 1;
        let chunk = |seed: &mut u32| -> String {
            let mut pcm = Vec::with_capacity(3200);
            for i in 0..1600 {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let tone = ((f64::from(i) * 0.07).sin() * 6000.0) as i32;
                let noise = (*seed >> 20) as i32 - 2048;
                let s = (tone + noise).clamp(-32768, 32767) as i16;
                pcm.extend_from_slice(&s.to_le_bytes());
            }
            base64::engine::general_purpose::STANDARD.encode(pcm)
        };
        let mut first_words = None;
        let mut listening = None;
        let first_audio = Instant::now();
        for n in 0..seconds * 10 {
            during(&self.link, n);
            let at = first_audio + Duration::from_millis(u64::from(n) * 100);
            while Instant::now() < at {
                f.next(at.saturating_duration_since(Instant::now()).min(Duration::from_millis(10)));
            }
            f.command("composer.voiceAudio", json!({ "key": self.key, "pcm": chunk(&mut seed) }));
            if listening.is_none() && f.composer["voice"]["state"] == "listening" {
                listening = Some(Instant::now());
            }
            if first_words.is_none() && f.composer["voice"]["partial"].is_string() {
                first_words = Some(Instant::now());
            }
        }
        let stopped = Instant::now();
        f.command("composer.voiceStop", json!({ "key": self.key, "stopToken": format!("stop-{mark}") }));
        let last = format!("word{}", seconds * 10);
        let inserted = f.until("the words at the caret", Duration::from_secs(30), |f| {
            f.seen[mark..].iter().any(|(_, _, v)| v.pointer("/views/composer/insert/text").and_then(Value::as_str).is_some_and(|t| t.ends_with(&last)))
        });
        // The renderer takes the words (an edit with them), and the composer is emptied.
        let text = f.composer["insert"]["text"].as_str().unwrap_or_default().to_owned();
        f.command("composer.edit", json!({ "key": self.key, "text": text, "caret": text.len() }));
        f.command("composer.edit", json!({ "key": self.key, "text": "", "caret": 0 }));
        let after = self.link.bytes();
        (
            listening.map_or(Duration::MAX, |l| l - started),
            first_words.map_or(Duration::MAX, |w| w - first_audio),
            inserted - stopped,
            after.0 - before.0,
        )
    }

    fn finish(mut self) {
        self.phone.controller.stop();
        let _ = self.side.request_blocking("hub/shutdown", json!({}), Duration::from_secs(10));
        if let Some(hub) = self.hub.take() {
            let _ = hub.join();
        }
    }
}

#[test]
#[ignore = "a measurement: run with --ignored --nocapture"]
fn send_and_dictation_latency_on_the_phone_link() {
    let Some(mut rig) = Rig::start() else { return };
    println!("== the phone's link (75 ms each way, 1 Mbit/s), a 120-turn thread open ==");

    // The controller's own cost per command, with that transcript open: a burst of 50 audio
    // commands (as 5 s of dictation backlog would be), then an edit; the echo waits for all.
    {
        let f = &mut rig.phone;
        f.command("composer.voiceStart", json!({ "key": rig.key }));
        f.drain_for(Duration::from_millis(500));
        let pcm = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 3200]);
        let t = Instant::now();
        for _ in 0..50 {
            f.command("composer.voiceAudio", json!({ "key": rig.key, "pcm": pcm }));
        }
        f.command("composer.edit", json!({ "key": rig.key, "text": "x", "caret": 1 }));
        f.until("the edit after the burst", Duration::from_secs(30), |f| f.composer["text"] == "x");
        println!("controller: 50 audio commands + an edit: {:?} ({:?} per command)", t.elapsed(), t.elapsed() / 51);
        f.command("composer.voiceCancel", json!({ "key": rig.key }));
        f.command("composer.edit", json!({ "key": rig.key, "text": "", "caret": 0 }));
        f.drain_for(Duration::from_secs(1));
    }

    for (i, loss) in [0u64, 20].into_iter().enumerate() {
        rig.link.loss_permille.store(loss, Ordering::Relaxed);
        let token = format!("pong{i}x");
        let (echo, sent, answer) = rig.send(&format!("/fake say {token}"), &token);
        println!("send (loss {}%): echo {echo:?}, Sending… gone {sent:?}, answer {answer:?}", loss as f64 / 10.0);
        rig.phone.drain_for(Duration::from_secs(1));
        let (listening, first, words, up) = rig.dictate(5, |_, _| {});
        println!("dictate 5 s (loss {}%): listening {listening:?}, first words {first:?} after the first audio, words at the caret {words:?} after stop, {up} B up",
            loss as f64 / 10.0);
        rig.phone.drain_for(Duration::from_secs(1));
    }
    rig.link.loss_permille.store(0, Ordering::Relaxed);

    // A stall of 2.5 s in the middle of a dictation (the phone changing network, the link held).
    let (_, _, words, up) = rig.dictate(5, |link, n| link.stalled.store((20..45).contains(&n), Ordering::Relaxed));
    rig.link.stalled.store(false, Ordering::Relaxed);
    println!("dictate 5 s with a 2.5 s stall: words at the caret {words:?} after stop, {up} B up");
    rig.phone.drain_for(Duration::from_secs(1));

    // A Send into a stalled link (bytes held both ways, nothing closed): how long until the
    // phone gives the link up, how long until it is attached again once the link is back, and
    // whether the send is reconciled (not lost, not duplicated, its bubble settled).
    let stalled_at = Instant::now();
    rig.link.stalled.store(true, Ordering::Relaxed);
    let mark = rig.phone.seen.len();
    let text = "/fake say stalled1x";
    rig.phone.command("composer.edit", json!({ "key": rig.key, "text": text, "caret": text.len() }));
    rig.phone.command("composer.send", json!({ "key": rig.key }));
    let mut noticed = None;
    while stalled_at.elapsed() < Duration::from_secs(30) {
        rig.phone.next(Duration::from_millis(50));
        if !rig.phone.attached {
            noticed = Some(stalled_at.elapsed());
            break;
        }
    }
    // The network comes back a little later (as the phone's network callback says).
    rig.phone.drain_for(Duration::from_secs(1));
    rig.link.stalled.store(false, Ordering::Relaxed);
    let released = Instant::now();
    rig.phone.command("shell.network", json!({}));
    rig.phone.until("attached again after the stall", Duration::from_secs(60), |f| f.attached);
    let back = released.elapsed();
    let answer = rig.phone.find_text(mark, "\"stalled1x", "the stalled send's answer", Duration::from_secs(120));
    rig.phone.drain_for(Duration::from_secs(2));
    let copies = rig.routed("thread/read", json!({ "threadId": rig.thread })).to_string().matches("say stalled1x").count();
    println!("send into a stalled link: link given up after {noticed:?}; attached {back:?} after the link came back; answer {:?} after; copies on the target: {copies}",
        answer - released);
    assert_eq!(copies, 1, "a send is never duplicated");

    // A hard drop (the connection closed): back to current, then a send.
    rig.phone.drain_for(Duration::from_secs(2));
    let dropped = Instant::now();
    rig.link.drop_all();
    rig.phone.until("detached", Duration::from_secs(10), |f| !f.attached);
    rig.phone.until("attached again", Duration::from_secs(60), |f| f.attached);
    let reattached = dropped.elapsed();
    let token = "afterdropx";
    let (echo, sent, answer) = rig.send(&format!("/fake say {token}"), token);
    println!("hard drop: attached again in {reattached:?}; then send echo {echo:?}, Sending… gone {sent:?}, answer {answer:?}");

    // A drop in the middle of a dictation: the words of the whole recording still arrive.
    let (_, _, words, up) = rig.dictate(5, |link, n| if n == 25 { link.drop_all() });
    println!("dictate 5 s with a drop at 2.5 s: words at the caret {words:?} after stop, {up} B up");
    rig.finish();
}
