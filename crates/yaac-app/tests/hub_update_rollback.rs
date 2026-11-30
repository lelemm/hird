//! Live Linux test of the external rollback (P455): a scratch `systemd --user` unit made from
//! the local hub's own unit text, a temporary HOME and data directory, and a broken "new"
//! `bin/yaac` with the real build as `bin/yaac.prev`. The unit's checker — not the broken binary —
//! must restore the previous build, which then answers and records `rolledBack`. Never touches
//! `yaac-hub.service`. Run with a systemd user manager:
//! cargo test -p yaac-app --no-default-features --features hub --test hub_update_rollback -- --ignored --test-threads=1
#![cfg(all(target_os = "linux", feature = "hub"))]

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use yaac_hub::hub_service::{self as hs, ROLLBACK_UNIT};
use yaac_hub::service_update::{self as su, Record, Scope, State};
use yaac_hub::settings::Settings;
use yaac_hub::transfer::SERVICE_UNIT;
use yaac_protocol::OpId;

const WAIT: Duration = Duration::from_secs(60);

struct Scratch {
    _home: tempfile::TempDir,
    root: PathBuf,
    unit_dir: PathBuf,
    name: String,
    rollback: String,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Only this fixture's uniquely named units.
        for unit in [&self.name, &self.rollback] {
            let _ = systemctl(&["kill", "--kill-who=all", "--signal=KILL", unit]);
            let _ = systemctl(&["stop", unit]);
            let _ = systemctl(&["reset-failed", unit]);
            let _ = std::fs::remove_file(self.unit_dir.join(unit));
            let _ = std::fs::remove_dir_all(self.unit_dir.join(format!("{unit}.d")));
        }
        let _ = systemctl(&["daemon-reload"]);
    }
}

fn systemctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("systemctl").arg("--user").args(args).output()
}

fn systemd(args: &[&str]) -> String {
    let out = systemctl(args).unwrap();
    assert!(out.status.success(), "systemctl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

impl Scratch {
    /// A hub profile whose `bin/yaac` is `broken` (bytes, made executable) and whose
    /// `bin/yaac.prev` is this build, with an update `restarting` from this build.
    fn new(case: &str, broken: &[u8], extra_service: &[&str], extra_unit: &[&str]) -> Self {
        let home = tempfile::Builder::new().prefix(&format!("yaac-rollback-{case}-")).tempdir_in("/tmp").unwrap();
        let root = home.path().to_owned();
        let paths = yaac_hub::HubPaths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let mut settings = Settings::first_run(true, true);
        settings.hub.tailscale_attach = false;
        settings.save(&paths.settings_file()).unwrap();
        let bin = paths.data_dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_yaac"), bin.join(su::PREVIOUS)).unwrap();
        std::fs::write(bin.join(su::CURRENT), broken).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(bin.join(su::CURRENT), std::fs::Permissions::from_mode(0o755)).unwrap();
        hs::write_guard(&bin).unwrap();
        su::write_record(&paths.data_dir, &Record {
            op_id: OpId::new(format!("op-{case}")), from: yaac_app::BUILD.into(), to: "0.0.1+999999".into(),
            scope: Scope::User, unit: SERVICE_UNIT.into(), state: State::Restarting, at_ms: su::now_ms(), message: None,
        }).unwrap();

        let unit_dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("a user session")).join("systemd/user");
        std::fs::create_dir_all(&unit_dir).unwrap();
        let base = root.file_name().unwrap().to_string_lossy().into_owned();
        let (name, rollback) = (format!("{base}.service"), format!("{base}-rollback.service"));
        let rename = |text: String| text.replace(ROLLBACK_UNIT, &rollback).replace(SERVICE_UNIT, &name);
        let data = paths.data_dir.to_string_lossy().into_owned();
        let environment = [
            format!("HOME={}", root.display()),
            format!("YAAC_CONFIG_DIR={}", paths.config_dir.display()),
            format!("YAAC_DATA_DIR={data}"),
            format!("YAAC_RUNTIME_DIR={}", paths.runtime_dir.display()),
            format!("YAAC_HOME={}/daemon", root.display()),
            format!("YAAC_SOCKET={}/daemon.sock", root.display()),
            "YAAC_FAKE_PROVIDER=1".into(), "YAAC_CODEX_PROVIDER=0".into(), "YAAC_CLAUDE_PROVIDER=0".into(),
            "YAAC_GUARD_WAIT=4".into(),
            format!("PATH={}", std::env::var("PATH").unwrap_or_default()),
        ];
        let mut unit = rename(hs::user_unit(&data, &environment));
        // The scratch unit is never enabled; the test's extra lines go in their sections.
        unit = unit.replace("[Install]\nWantedBy=default.target\n", "");
        for line in extra_unit {
            unit = unit.replacen("[Unit]\n", &format!("[Unit]\n{line}\n"), 1);
        }
        for line in extra_service {
            unit.push_str(line);
            unit.push('\n');
        }
        std::fs::write(unit_dir.join(&name), unit).unwrap();
        std::fs::write(unit_dir.join(&rollback), rename(hs::rollback_unit(&data, Scope::User, None))).unwrap();
        systemd(&["daemon-reload"]);
        Self { _home: home, root, unit_dir, name, rollback }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    fn property(&self, key: &str) -> String {
        systemd(&["show", "-p", key, "--value", &self.name])
    }

    /// The previous build is back, answers on its socket, and recorded why.
    fn rolled_back(&self, why: &str) {
        let socket = self.root.join("run").join("hub.sock");
        let deadline = Instant::now() + WAIT;
        while !su::answers(&socket, yaac_app::BUILD) {
            assert!(Instant::now() < deadline, "the previous build never answered; unit {}: {}", self.name, self.property("ActiveState"));
            std::thread::sleep(Duration::from_millis(200));
        }
        let bin = self.data().join("bin");
        assert_eq!(std::fs::read(bin.join(su::CURRENT)).unwrap(), std::fs::read(env!("CARGO_BIN_EXE_yaac")).unwrap(), "bin/yaac is the previous build");
        assert!(!bin.join(su::PREVIOUS).exists());
        let record = su::read_record(&self.data()).unwrap().unwrap();
        assert_eq!(record.state, State::RolledBack, "{record:?}");
        let message = record.message.unwrap();
        assert!(message.contains(why) && message.contains("hub's service went back"), "{message}");
        eprintln!("{}: {message}", self.name);
    }
}

fn start(s: &Scratch) {
    // `--no-block`: the broken build fails its start; systemd restarts it on its own.
    systemd(&["start", "--no-block", &s.name]);
}

fn manager_answers() -> bool {
    systemctl(&["show-environment"]).is_ok_and(|o| o.status.success())
}

#[test]
#[ignore = "uses a real systemd user manager"]
fn a_new_build_that_never_execs_is_rolled_back_by_the_unit() {
    assert!(manager_answers(), "needs a systemd user manager");
    let s = Scratch::new("noexec", b"\x7fELF this is not a program", &[], &[]);
    start(&s);
    s.rolled_back("did not start or stopped before it answered");
}

#[test]
#[ignore = "uses a real systemd user manager"]
fn a_new_build_that_crashes_before_its_check_is_rolled_back_by_the_unit() {
    assert!(manager_answers(), "needs a systemd user manager");
    let s = Scratch::new("crash", b"#!/bin/sh\necho crashing >&2\nkill -SEGV $$\n", &[], &[]);
    start(&s);
    s.rolled_back("did not start or stopped before it answered");
}

#[test]
#[ignore = "uses a real systemd user manager"]
fn a_new_build_that_hangs_is_rolled_back_and_killed_by_the_unit() {
    assert!(manager_answers(), "needs a systemd user manager");
    let s = Scratch::new("hang", b"#!/bin/sh\nexec sleep 600\n", &[], &[]);
    start(&s);
    s.rolled_back("did not answer within 4 seconds");
}

#[test]
#[ignore = "uses a real systemd user manager"]
fn a_new_build_that_hits_the_start_limit_is_rolled_back_from_on_failure() {
    assert!(manager_answers(), "needs a systemd user manager");
    // One start allowed: the crash leaves the unit failed instead of restarting it, so only
    // `OnFailure=` can bring the previous build back.
    let s = Scratch::new("limit", b"#!/bin/sh\nexit 3\n", &[], &["StartLimitIntervalSec=120", "StartLimitBurst=1"]);
    start(&s);
    s.rolled_back("did not start or stopped before it answered");
    assert!(s.property("NRestarts").parse::<u32>().is_ok());
}
