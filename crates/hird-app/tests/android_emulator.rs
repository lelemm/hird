//! A rig for checking the Android app itself on an emulator against a real hub (P616–P620): a
//! real hub on a temporary socket, the real `hirdd` bundle on its fake provider (which also
//! transcribes and can ring the phone, then refuses setup) as the one target, and the shaped, tapped loopback proxy
//! of [`link::Link`] on a fixed port. The emulator reaches it at `10.0.2.2:<port>`:
//!
//! ```sh
//! HIRD_EMU_PORT=47391 cargo test -p hird-app --features hub --test android_emulator -- --ignored --nocapture
//! adb shell am start -n dev.hird.android/.MainActivity --es hubAddress 10.0.2.2:47391
//! ```
//!
//! It runs until told `quit` on its control socket (`$HIRD_EMU_DIR/ctl`, one command per
//! connection: `echo snap | socat - UNIX-CONNECT:$HIRD_EMU_DIR/ctl`; `help` lists them). The
//! control commands drive the threads (turns, approvals, an agent's call), shape the link
//! (stalls, drops, no network) and report what crossed it, per method, with the messages that
//! matter kept whole (the hello, compression, dictation, `op/settle`, visibility, requests).
//!
//! With `HIRD_EMU_HARNESS=1` (P633) the fake instance gets a fake harness CLI on its `PATH`
//! (`$HIRD_EMU_DIR/harness/bin/fake-harness`, which appends every command it is given to
//! `harness/cli.log`): it offers **Update to 2.0.0…** and **daemon still on 1.0.0 · Restart**,
//! and a second fake instance, `pi_signin`, is not signed in and offers **Sign in…** and an
//! update that never finishes (`uncertain` after 3 s). Never the user's real Codex or Claude Code.
//!
//! Nothing here touches the user's own HIRD: the hub's files, the target's `HIRD_HOME`, its
//! socket and `HOME` are all under the rig's directory, and the Tailscale listener is not used.
//! `#[ignore]`: it never ends by itself.
#![cfg(all(unix, feature = "hub"))]

#[path = "support/link.rs"]
mod link;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use hird_hub::client::HubClient;
use hird_hub::{DefaultConnectors, HubConfig, HubPaths};
use hird_transport::LocalConfig;

use link::{Dir, Link, Shape, Snapshot};

struct Silent;

impl hird_hub::notify::Notifier for Silent {
    fn launch_window(&self) {}
    fn show(&self, _: hird_hub::notify::Notification, _: hird_hub::notify::Activate, _: hird_hub::notify::Updates) {}
}

fn words(tag: &str, n: usize) -> String {
    (0..n).map(|i| format!("{tag}{i}")).collect::<Vec<_>>().join(" ")
}

struct Rig {
    side: HubClient,
    target: String,
    instance: String,
    cwd: String,
    ops: u64,
    /// Alias (`viewed`, `w0`…) → thread id.
    names: HashMap<String, String>,
    states: HashMap<String, String>,
    /// The hub's request list as the side client gets it.
    requests: Vec<Value>,
}

impl Rig {
    fn routed(&self, method: &str, params: Value) -> Result<Value, String> {
        self.side
            .request_blocking("hub/request", json!({ "target": self.target, "method": method, "params": params }), Duration::from_secs(60))
            .map_err(|e| format!("{method}: {e:?}"))
    }

    fn op(&mut self) -> String {
        self.ops += 1;
        format!("op-emu-{}", self.ops)
    }

    fn id(&self, name: &str) -> String {
        self.names.get(name).cloned().unwrap_or_else(|| name.to_owned())
    }

    fn new_thread(&mut self, text: &str) -> Result<String, String> {
        let op = self.op();
        let p = json!({ "opId": op, "instance": self.instance, "cwd": self.cwd, "agents": "allow", "input": [{ "type": "text", "text": text }] });
        Ok(self.routed("thread/start", p)?["threadId"].as_str().unwrap_or_default().to_owned())
    }

    fn turn(&mut self, thread: &str, text: &str) -> Result<Value, String> {
        let op = self.op();
        let thread = self.id(thread);
        self.routed("turn/start", json!({ "opId": op, "threadId": thread, "input": [{ "type": "text", "text": text }] }))
    }

    fn pump(&mut self) {
        while let Some(m) = self.side.try_recv() {
            let hird_protocol::rpc::Message::Notification { method, params } = m else { continue };
            if method == "hub/notification" && params["method"] == "thread/updated" {
                let t = &params["params"]["thread"];
                if let Some(id) = t["id"].as_str() {
                    self.states.insert(id.to_owned(), t["state"].as_str().unwrap_or("").to_owned());
                }
            }
            if method == "hub/notifications/requests" {
                self.requests = params["items"].as_array().cloned().unwrap_or_default();
            }
        }
    }
}

fn kept_line(at: Instant, t0: Instant, dir: Dir, key: &str, v: &Value, width: usize) -> String {
    let mut s = v.to_string();
    if s.len() > width {
        let mut cut = width;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push('…');
    }
    format!("{:>9.3}s {} {key} {s}\n", at.duration_since(t0).as_secs_f64(), if dir == Dir::Up { "↑" } else { "↓" })
}

/// A fake harness program (P633) under `dir`: records its arguments in `dir/cli.log`, prints a
/// version JSON with an update and a newer daemon package, and a device sign-in. With `hangs`,
/// its update never finishes and it signs in nobody. Returns its `bin` folder.
fn fake_harness(dir: &std::path::Path, hangs: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("cli.log");
    let update = if hangs { "exec sleep 600" } else { "echo 'Updated to 2.0.0'" };
    let script = format!(r#"#!/bin/sh
echo "$*" >> "{log}"
case "$1" in
  version) echo '{{"cli":"1.0.0","running":"1.0.0","installed":"1.1.0","latest":"2.0.0"}}' ;;
  update) {update} ;;
  daemon) echo "Daemon $2 done" ;;
  login)
    echo "Open this address: https://sign-in.example.test/device"
    echo "and enter the code: WXYZ-1234"
    echo "Paste code here if prompted >"
    read code
    echo "got a code of ${{#code}} characters" >> "{log}"
    exit 1 ;;
  *) exit 2 ;;
esac
"#, log = log.display());
    let file = bin.join("fake-harness");
    std::fs::write(&file, script).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
#[ignore = "a rig for driving the Android app on an emulator; runs until told to quit"]
fn android_emulator_rig() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = LocalConfig::default_bundle(&root);
    assert!(bundle.is_file(), "daemon/dist/hirdd.mjs does not exist");
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    let dir = PathBuf::from(std::env::var("HIRD_EMU_DIR").unwrap_or_else(|_| "/tmp/hird-emu".into()));
    assert!(!dir.join("hub").exists(), "{} is in use; remove it first", dir.display());
    std::fs::create_dir_all(&dir).unwrap();
    let port: u16 = std::env::var("HIRD_EMU_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(47391);

    let daemon_home = dir.join("target-home");
    std::fs::create_dir_all(daemon_home.join(".hird")).unwrap();
    let mut instances = vec![json!({ "id": "pi_voice", "kind": "fake", "name": "fake", "enabled": true, "backend": "auto", "env": { "FAKE_TRANSCRIBE": "ready" } })];
    if std::env::var("HIRD_EMU_HARNESS").is_ok_and(|v| v == "1") {
        let bin = fake_harness(&dir.join("harness"), false);
        let hangs = fake_harness(&dir.join("harness-signin"), true);
        let path = |b: &std::path::Path| format!("{}:/usr/bin:/bin", b.display());
        instances[0]["env"]["FAKE_HARNESS_CLI"] = json!("fake-harness");
        instances[0]["env"]["PATH"] = json!(path(&bin));
        instances.push(json!({ "id": "pi_signin", "kind": "fake", "name": "signed out", "enabled": true, "backend": "auto",
            "env": { "FAKE_STATUS": "needsAuth", "FAKE_HARNESS_CLI": "fake-harness", "PATH": path(&hangs), "FAKE_HARNESS_TIMEOUT_MS": "3000" } }));
    }
    std::fs::write(daemon_home.join(".hird/instances.json"), json!({ "instances": instances }).to_string()).unwrap();
    let local = LocalConfig { runtime, bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
        .with_env("HIRD_FAKE_PROVIDER", "1")
        .with_env("HIRD_CODEX_PROVIDER", "0")
        .with_env("HIRD_CLAUDE_PROVIDER", "0")
        .with_env("HIRD_HOME", daemon_home.join(".hird"))
        .with_env("HIRD_SOCKET", dir.join("d.sock"))
        .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
        .with_env("HIRD_FAKE_VOICE_CALL", "1")
        .with_env("HOME", &daemon_home);
    let paths = HubPaths::under(&dir.join("hub"));
    let socket = paths.socket();
    let target_tap = link::Tap::new();
    let connectors = link::target::TappedConnectors { inner: DefaultConnectors { local, wsl: Default::default() }, tap: target_tap.clone(), delay: Duration::ZERO };
    let mut config = HubConfig::new(hird_app::BUILD, paths, Arc::new(connectors));
    config.seed_local_target = false;
    config.handle_signals = false;
    config.tailscale_port = 0;
    config.notifier = Some(Arc::new(Silent));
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
            && let Some(i) = p["providers"].as_array().and_then(|p| p.iter().find(|p| p["instance"] == "pi_voice" && p["status"] == "ready")).and_then(|p| p["instance"].as_str())
        {
            break i.to_owned();
        }
        assert!(Instant::now() < deadline, "the real daemon never offered its fake provider");
        std::thread::sleep(Duration::from_millis(200));
    };
    side.request_blocking("hub/notifications/subscribe", json!({}), Duration::from_secs(10)).unwrap();
    side.request_blocking("hub/settings/update", json!({ "agentCallPolicy": "always" }), Duration::from_secs(10)).unwrap();
    let mut rig = Rig { side, target, instance, cwd: daemon_home.display().to_string(), ops: 0, names: HashMap::new(), states: HashMap::new(), requests: vec![] };

    // A thread with a transcript of some size (120 turns), a few workers, idle threads.
    let script: String = std::iter::once("/fake pace 0\n".to_owned())
        .chain((0..120).map(|i| format!("/fake say Answer {i}: {}\n", "lorem ipsum dolor sit amet ".repeat(8))))
        .collect();
    let viewed = rig.new_thread(&script).unwrap();
    rig.names.insert("viewed".into(), viewed);
    for i in 0..6 {
        let w = rig.new_thread(&format!("/fake say worker {i} ready")).unwrap();
        rig.names.insert(format!("w{i}"), w);
    }
    for i in 0..30 {
        rig.new_thread(&format!("/fake say idle thread {i}")).unwrap();
    }

    let link = Link::start_on(&format!("127.0.0.1:{port}"), socket.clone(), Shape::mobile());
    let tap = link.tap.clone();
    *tap.keep.lock().unwrap() = ["hub/notifications/activity", "hub/hello", "hub/compression", "voice", "op/settle", "visibility", "requestsPatch", "hub/ping", "notify hub/notifications/requests", "Call", "call", "hub/index/rows", "hub/view/get", "hub/subscribe", "thread/subscribe", "thread/sync"]
        .map(String::from)
        .to_vec();
    let lossy = Arc::new(AtomicBool::new(false));
    {
        // Random stalls of 200 ms – 2 s every 2 – 6 s while `lossy` is set (Shape::lossy()).
        let (lossy, gate) = (lossy.clone(), link::StallHandle::of(&link));
        std::thread::spawn(move || {
            let mut rng = link::Rng::new(11);
            loop {
                std::thread::sleep(rng.between(Duration::from_secs(2), Duration::from_secs(6)));
                if lossy.load(Ordering::Relaxed) {
                    gate.stall(rng.between(Duration::from_millis(200), Duration::from_secs(2)));
                }
            }
        });
    }
    let ctl_path = dir.join("ctl");
    let _ = std::fs::remove_file(&ctl_path);
    let ctl = UnixListener::bind(&ctl_path).unwrap();
    ctl.set_nonblocking(true).unwrap();
    let t0 = Instant::now();
    let mut marks: HashMap<String, (Snapshot, Snapshot, Instant)> = HashMap::new();
    marks.insert(String::new(), (tap.snapshot(), target_tap.snapshot(), t0));
    println!("READY proxy 127.0.0.1:{port} (emulator: 10.0.2.2:{port}); control {}", ctl_path.display());

    loop {
        rig.pump();
        let Ok((conn, _)) = ctl.accept() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        conn.set_nonblocking(false).unwrap();
        let mut line = String::new();
        let _ = BufReader::new(&conn).read_line(&mut line);
        let mut parts = line.trim().splitn(3, ' ');
        let cmd = parts.next().unwrap_or("").to_owned();
        let a = parts.next().unwrap_or("").to_owned();
        let b = parts.next().unwrap_or("").replace("\\n", "\n");
        let now = Instant::now();
        let out: String = match cmd.as_str() {
            "help" => "keep <key part> | mark [name] | snap [name] [rows] | kept [n] [filter] | full [n] [filter] | log <secs> | target [name] | stall <ms> | drop | offline 0|1 | lossy 0|1 | \
                       threads | new <alias> <text> | turn <thread> <text> | project <name> | rpc <method> <json> | stream <thread> <words> | approve <thread> [title] | call <thread> | \
                       read-all | requests | allow <thread> <request> | count <thread> <needle> | hub <method> <json> | quit\n".into(),
            "keep" => {
                tap.keep.lock().unwrap().push(a.clone());
                format!("keeping messages whose key contains {a:?}\n")
            }
            "mark" => {
                marks.insert(a.clone(), (tap.snapshot(), target_tap.snapshot(), now));
                format!("marked {a:?} at {:.3}s\n", now.duration_since(t0).as_secs_f64())
            }
            "snap" | "target" => {
                let (p, t, at) = marks.get(&a).cloned().unwrap_or_else(|| marks[""].clone());
                let rows = b.parse().unwrap_or(14);
                let snap = if cmd == "snap" { tap.snapshot().since(&p) } else { target_tap.snapshot().since(&t) };
                let (stalls, stalled) = link.stalls();
                format!(
                    "since {a:?} ({:.1}s): wire down {} B up {} B; 0x03 down {} B up {} B; plain down {} B up {} B; connections {}; stalls {stalls} ({stalled:?})\n{}",
                    now.duration_since(at).as_secs_f64(),
                    snap.down(), snap.up(), snap.compressed[1], snap.compressed[0], snap.plain[1], snap.plain[0], link.connections(),
                    snap.table(rows)
                )
            }
            "kept" | "full" => {
                let n: usize = a.parse().unwrap_or(20);
                let width = if cmd == "full" { usize::MAX } else { 900 };
                let kept = tap.kept.lock().unwrap();
                let rows: Vec<_> = kept.iter().filter(|(_, _, k, _)| b.is_empty() || k.contains(&b)).collect();
                rows[rows.len().saturating_sub(n)..].iter().map(|(at, d, k, v)| kept_line(*at, t0, *d, k, v, width)).collect()
            }
            "log" => {
                let secs: f64 = a.parse().unwrap_or(10.0);
                let since = now - Duration::from_secs_f64(secs);
                tap.log_since(since)
                    .iter()
                    .map(|e| format!("{:>9.3}s {} {:>6} wire {:>7} plain  {}\n", e.at.duration_since(t0).as_secs_f64(), if e.dir == Dir::Up { "↑" } else { "↓" }, e.wire, e.plain, e.key))
                    .collect()
            }
            "stall" => {
                link.stall(Duration::from_millis(a.parse().unwrap_or(3000)));
                "stalled\n".into()
            }
            "drop" => {
                link.drop_all();
                "dropped\n".into()
            }
            "offline" => {
                link.offline.store(a == "1", Ordering::Relaxed);
                if a == "1" {
                    link.drop_all();
                }
                format!("offline {a}\n")
            }
            "lossy" => {
                lossy.store(a == "1", Ordering::Relaxed);
                format!("lossy {a}\n")
            }
            "threads" => {
                let mut s = String::new();
                for (n, id) in &rig.names {
                    s.push_str(&format!("{n} {}/{id} {}\n", rig.target, rig.states.get(id).map_or("?", String::as_str)));
                }
                s
            }
            "new" => match rig.new_thread(&b) {
                Ok(id) => {
                    rig.names.insert(a.clone(), id.clone());
                    format!("{a} {id}\n")
                }
                Err(e) => format!("error {e}\n"),
            },
            "turn" => rig.turn(&a, &b).map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n")),
            // A project at the rig's folder: schedules (P627) start threads in a project.
            "project" => {
                let op = rig.op();
                let folder = rig.cwd.clone();
                rig.routed("project/create", json!({ "opId": op, "folder": folder, "name": a }))
                    .map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n"))
            }
            // Any request to the target, its params as JSON (e.g. adding a second fake instance).
            "rpc" => match serde_json::from_str::<Value>(&b) {
                Ok(params) => rig.routed(&a, params).map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n")),
                Err(e) => format!("error params: {e}\n"),
            },
            "stream" => {
                let n: usize = b.parse().unwrap_or(600);
                let text = format!("/fake pace 10\n/fake say STREAMGO {} STREAMEND", words("s", n));
                rig.turn(&a, &text).map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n"))
            }
            "approve" => {
                let title = if b.is_empty() { "deploy".to_owned() } else { b.clone() };
                rig.turn(&a, &format!("/fake approve {title}\n/fake say approved {title}")).map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n"))
            }
            "call" => rig
                .turn(&a, "/fake mesh call_user {\"reason\":\"The deploy needs your decision\"}")
                .map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n")),
            "read-all" => {
                let views = rig.side.request_blocking("hub/view/get", json!({}), Duration::from_secs(10)).unwrap();
                let entries: Vec<_> = views["views"].as_array().unwrap().iter()
                    .filter(|v| v["unseen"] == true)
                    .map(|v| json!({ "target": v["target"], "threadId": v["threadId"], "unseen": false })).collect();
                if !entries.is_empty() {
                    rig.side.request_blocking("hub/view/setMany", json!({ "entries": entries }), Duration::from_secs(10)).unwrap();
                }
                format!("marked {} read\n", entries.len())
            }
            "requests" => rig.requests.iter().map(|r| format!("{r}\n")).collect(),
            "allow" => {
                let op = rig.op();
                let thread = rig.id(&a);
                rig.routed("request/respond", json!({ "opId": op, "threadId": thread, "requestId": b, "response": { "requestKind": "approval", "decision": "allow" } }))
                    .map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n"))
            }
            "count" => {
                let thread = rig.id(&a);
                rig.routed("thread/read", json!({ "threadId": thread }))
                    .map_or_else(|e| format!("error {e}\n"), |v| format!("{} copies of {b:?}\n", v.to_string().matches(b.as_str()).count()))
            }
            // A hub call as a settings window makes it (`hub hub/settings/update {"agentCallQuietPeriods":[…]}`).
            "hub" => serde_json::from_str::<Value>(if b.is_empty() { "{}" } else { &b })
                .map_err(|e| e.to_string())
                .and_then(|params| rig.side.request_blocking(&a, params, Duration::from_secs(10)).map_err(|e| e.message))
                .map_or_else(|e| format!("error {e}\n"), |v| format!("{v}\n")),
            "quit" => {
                let _ = (&conn).write_all(b"bye\n");
                break;
            }
            other => format!("unknown command {other:?}; try help\n"),
        };
        let _ = (&conn).write_all(out.as_bytes());
    }
    link.drop_all();
    let _ = rig.side.request_blocking("hub/shutdown", json!({}), Duration::from_secs(10));
    let _ = hub.join();
}
