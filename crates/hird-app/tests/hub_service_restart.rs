//! Live Linux regression test. Run with a systemd user manager and Node.js 22+ on PATH:
//! cargo test -p hird-app --no-default-features --features hub --test hub_service_restart -- --ignored
#![cfg(all(target_os = "linux", feature = "hub"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use hird_hub::client::HubClient;
use hird_hub::settings::Settings;
use hird_hub::transfer::{SERVICE_UNIT, migrate_service_script};
use hird_protocol::attach::{ConnectionStatus, TargetEntry, names};

const WAIT: Duration = Duration::from_secs(20);

struct Service {
    dir: PathBuf,
    name: String,
}

impl Drop for Service {
    fn drop(&mut self) {
        // Only this uniquely named fixture's processes and unit files.
        let _ = systemctl(&["kill", "--kill-who=all", "--signal=KILL", &self.name]);
        let _ = systemctl(&["stop", &self.name]);
        let _ = std::fs::remove_file(self.dir.join(&self.name));
        let _ = std::fs::remove_dir_all(self.dir.join(format!("{}.d", self.name)));
        let _ = systemctl(&["daemon-reload"]);
    }
}

fn systemctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("systemctl").arg("--user").args(args).output()
}

fn systemd(args: &[&str]) -> String {
    let out = systemctl(args).unwrap();
    assert!(
        out.status.success(),
        "systemctl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn attached(socket: &Path) -> (HubClient, TargetEntry) {
    wait_for("the hub and its connected local target", || {
        let client = HubClient::connect(socket).ok()?;
        let hello = client
            .request_blocking(names::HELLO, json!({ "build": hird_app::BUILD }), WAIT)
            .ok()?;
        let targets: Vec<TargetEntry> = serde_json::from_value(hello["targets"].clone()).ok()?;
        let target = targets
            .into_iter()
            .find(|t| t.state.status == ConnectionStatus::Connected)?;
        Some((client, target))
    })
}

fn target_responds(client: &HubClient, target: &TargetEntry) {
    let providers: Value = client
        .request_blocking(
            names::REQUEST,
            json!({
                "target": target.id, "method": "provider/list", "params": {},
            }),
            WAIT,
        )
        .unwrap();
    assert!(
        providers["providers"]
            .as_array()
            .is_some_and(|p| !p.is_empty()),
        "{providers}"
    );
}

#[test]
#[ignore = "uses a real systemd user manager and the built daemon bundle"]
fn restarting_a_migrated_user_service_keeps_its_daemon_and_child() {
    let home = tempfile::Builder::new()
        .prefix("hird-restart-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = home.path();
    let config = root.join("config");
    std::fs::create_dir(&config).unwrap();
    let mut settings = Settings::first_run(true, true);
    settings.hub.tailscale_attach = false;
    settings.save(&config.join("hub.json")).unwrap();
    let runtime = root.join("run");
    let socket = runtime.join("hub.sock");
    let bundle = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../daemon/dist/hirdd.mjs")
        .canonicalize()
        .expect("build daemon/dist/hirdd.mjs first");
    let node = Command::new("sh")
        .args(["-c", "command -v node"])
        .output()
        .unwrap();
    assert!(
        node.status.success(),
        "put Node.js on PATH before running the test"
    );
    let node = String::from_utf8(node.stdout).unwrap();

    // A fake harness child started inside the real serve process, in its inherited cgroup.
    let hook = root.join("fake-harness.cjs");
    let processes = root.join("processes");
    std::fs::write(
        &hook,
        format!(
            r#"
if (process.argv[2] === "serve") {{
    const child = require("node:child_process").spawn("/bin/sleep", ["300"], {{ stdio: "ignore" }});
    child.unref();
    require("node:fs").writeFileSync({:?}, JSON.stringify([process.pid, child.pid]));
}}
"#,
            processes.to_str().unwrap()
        ),
    )
    .unwrap();

    let unit_dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join("systemd/user");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let service = Service {
        dir: unit_dir,
        name: format!("{}.service", root.file_name().unwrap().to_string_lossy()),
    };
    let unit_file = service.dir.join(&service.name);
    std::fs::write(
        &unit_file,
        format!(
            r#"[Unit]
Description=HIRD restart integration test
[Service]
Type=exec
Environment="HOME={root}"
Environment="HIRD_CONFIG_DIR={root}/config"
Environment="HIRD_DATA_DIR={root}/data"
Environment="HIRD_RUNTIME_DIR={root}/run"
Environment="HIRD_HOME={root}/daemon"
Environment="HIRD_SOCKET={root}/daemon.sock"
Environment="HIRD_IDLE_TIMEOUT_MS=0"
Environment="HIRD_FAKE_PROVIDER=1"
Environment="HIRD_CODEX_PROVIDER=0"
Environment="HIRD_CLAUDE_PROVIDER=0"
Environment="HIRD_AGY_PROVIDER=0"
Environment="HIRD_RUNTIME={node}"
Environment="HIRD_DAEMON_BUNDLE={bundle}"
Environment="NODE_OPTIONS=--require={hook}"
ExecStart=:"{hird}" hub
"#,
            root = root.display(),
            node = node.trim(),
            bundle = bundle.display(),
            hook = hook.display(),
            hird = env!("CARGO_BIN_EXE_hird")
        ),
    )
    .unwrap();
    systemd(&["daemon-reload"]);
    systemd(&["start", &service.name]);
    let property = |key: &str| systemd(&["show", "-p", key, "--value", &service.name]);
    let old_hub = property("MainPID");
    let (client, target) = attached(&socket);
    target_responds(&client, &target);
    drop(client);
    let pids: [u32; 2] = serde_json::from_slice(&std::fs::read(&processes).unwrap()).unwrap();
    let start_times = pids.map(|pid| start_time(pid, &service.name));
    let hub_sockets: Vec<_> = file_descriptors(old_hub.parse().unwrap())
        .filter(|fd| fd.to_string_lossy().starts_with("socket:["))
        .collect();
    assert!(!hub_sockets.is_empty());
    for pid in pids {
        for fd in file_descriptors(pid) {
            assert_ne!(fd, runtime.join("hub.lock"));
            assert!(
                !hub_sockets.contains(&fd),
                "process {pid} inherited a hub socket"
            );
        }
    }
    assert_eq!(property("KillMode"), "control-group");

    let migration = migrate_service_script().replace(SERVICE_UNIT, &service.name);
    let out = Command::new("sh")
        .args(["-c", &migration, "sh"])
        .arg(&service.dir)
        .arg("--user")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "migration: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(property("KillMode"), "process");
    assert_eq!(
        property("MainPID"),
        old_hub,
        "migration did not restart the hub"
    );

    systemd(&["restart", &service.name]);
    let new_hub = property("MainPID");
    assert_ne!(new_hub, old_hub);
    let (client, reattached) = attached(&socket);
    assert_eq!(reattached.id, target.id);
    target_responds(&client, &reattached);
    assert_eq!(
        serde_json::from_slice::<[u32; 2]>(&std::fs::read(processes).unwrap()).unwrap(),
        pids
    );
    assert_eq!(pids.map(|pid| start_time(pid, &service.name)), start_times);
    eprintln!(
        "hub {old_hub} → {new_hub}; daemon {} and child {} survived and the target answered after reattach",
        pids[0], pids[1]
    );
}

fn file_descriptors(pid: u32) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
}

fn start_time(pid: u32, service: &str) -> String {
    let membership = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    assert!(
        membership.contains(service),
        "unexpected cgroup for {pid}: {membership}"
    );
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let mut fields = stat.rsplit_once(") ").unwrap().1.split_whitespace();
    assert_ne!(fields.next(), Some("Z"), "process {pid} is a zombie");
    fields.nth(18).unwrap().to_owned()
}
