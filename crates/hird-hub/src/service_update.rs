//! Updating a Linux hub that runs as a systemd service (P453,
//! docs/install.md#updating-a-linux-hub-service).
//!
//! A hub started by `hird-hub.service` — a user unit written by `hirdd` when the hub moved to a
//! Linux machine, or the system unit of a hub in WSL — replaces its own binary when a client
//! asks for a newer build (`hub/update/request`). The `hird` binary downloads and verifies the
//! release's `hird-hub-linux-<arch>`; this module holds what does not need the network:
//!
//! - which unit runs this process ([`unit_from_cgroup`]), so `systemctl` is asked about the
//!   right manager (`--user` or the system one);
//! - the outcome record, `<data>/hub-update.json` ([`Record`]), written **before** the binary
//!   is swapped, so whatever happens next is either finished or known to be uncertain
//!   (invariant 10: never retried);
//! - the swap itself ([`swap`]): the verified `bin/hird.new` is renamed over `bin/hird`; the
//!   previous binary stays as `bin/hird.prev`, hard-linked first, so `bin/hird` is always a
//!   whole binary;
//! - what a starting hub does with a record ([`at_start`]): the new build checks that it
//!   answers on its own socket ([`Guard`]); a new build that stopped before it answered is
//!   rolled back to `bin/hird.prev` ([`roll_back`]) and the unit starts the old one again;
//!   the old build, back, reports the failure to every client for a while.
//!
//! The restart is systemd's: the hub exits with [`RESTART_EXIT`] and the unit's
//! `Restart=on-failure` starts it again. Nothing here stops or signals other processes, so a
//! unit whose `KillMode` lets the agents outlive the hub keeps them across the update.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use hird_protocol::OpId;
use hird_protocol::attach::HostUpdateProgress;
use hird_protocol::attach::host_update::FAILED;

/// The outcome record, in the hub's data directory.
pub const RECORD_FILE: &str = "hub-update.json";
/// The running hub's binary, in `<data>/bin`.
pub const CURRENT: &str = "hird";
/// The verified download, before the swap.
pub const STAGED: &str = "hird.new";
/// The binary before the last update, kept for the rollback.
pub const PREVIOUS: &str = "hird.prev";
/// What the hub exits with so that its unit (`Restart=on-failure`) starts it again
/// (`EX_TEMPFAIL`; the WSL hub uses it too, P432).
pub const RESTART_EXIT: u8 = 75;
/// How long a new build has, after it starts, to answer `hub/hello` on its own socket.
pub const CHECK_WITHIN: Duration = Duration::from_secs(120);
/// How long a failed or rolled-back update is reported to every client that attaches.
pub const REPORT_FOR: Duration = Duration::from_secs(30 * 60);
/// The drop-in that gives a user unit without a restart policy `Restart=on-failure`, under
/// `$XDG_RUNTIME_DIR/systemd/user/<unit>.d/`: it lasts until the user's manager stops.
pub const DROP_IN: &str = "50-hird-update.conf";
/// Its text.
pub const DROP_IN_TEXT: &str = "# Written by HIRD to restart the hub on its new build (P453).\n[Service]\nRestart=on-failure\nRestartSec=2\n";

/// Which systemd manager runs the hub's unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// `systemctl --user` (the unit `hirdd` writes on a Linux machine).
    User,
    /// The system manager (the hub in WSL, P416).
    System,
}

impl Scope {
    /// `systemctl`'s arguments before the verb.
    pub fn systemctl(self) -> &'static [&'static str] {
        match self {
            Self::User => &["--user"],
            Self::System => &[],
        }
    }
}

/// The unit that runs this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub scope: Scope,
    /// `hird-hub.service`, or whatever the unit is called.
    pub name: String,
}

/// The service whose cgroup this process is in, from `/proc/self/cgroup` (cgroup v2's `0::`
/// line, else the first line with a path). `None`: not directly in a service (a terminal, a
/// desktop session, a scope).
pub fn unit_from_cgroup(text: &str) -> Option<Unit> {
    let path = text.lines().find_map(|l| l.strip_prefix("0::"))
        .or_else(|| text.lines().find_map(|l| l.splitn(3, ':').nth(2)))?
        .trim();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (name, parents) = segments.split_last()?;
    let unit_name = |s: &str| s.len() > ".service".len() && s.ends_with(".service")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@:\\".contains(&b));
    if !unit_name(name) || name.starts_with("user@") {
        return None;
    }
    let manager = |s: &&str| s.strip_prefix("user@").and_then(|r| r.strip_suffix(".service")).is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()));
    let scope = if parents.iter().any(manager) {
        Scope::User
    } else if parents.first() == Some(&"system.slice") {
        Scope::System
    } else {
        return None;
    };
    Some(Unit { scope, name: (*name).to_owned() })
}

/// `systemctl show`'s `Restart=` value restarts the hub when it exits with [`RESTART_EXIT`].
pub fn restarts_on_failure(policy: &str) -> bool {
    matches!(policy.trim(), "on-failure" | "always")
}

/// Where [`DROP_IN`] goes for a user unit.
pub fn drop_in_path(runtime_dir: &Path, unit: &str) -> PathBuf {
    runtime_dir.join("systemd").join("user").join(format!("{unit}.d")).join(DROP_IN)
}

/// How an update stands, as [`Record::state`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Written before the swap: the old hub is about to exit for the new one.
    Restarting,
    /// The new build started and is checking that it answers.
    Checking,
    /// The new build answered.
    Succeeded,
    /// The new build did not answer; `bin/hird` is the previous binary again.
    RolledBack,
    /// The update did not go in, or how it ended is not known.
    Failed,
}

/// `<data>/hub-update.json`: the last update of this hub's binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub op_id: OpId,
    /// The build that asked to be replaced.
    pub from: String,
    /// The build being installed.
    pub to: String,
    pub scope: Scope,
    pub unit: String,
    pub state: State,
    /// When the state last changed.
    pub at_ms: i64,
    /// Why it failed or was rolled back, a sentence for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Record {
    /// This record moved to `state` now, with `message`.
    #[must_use]
    pub fn moved(&self, state: State, message: Option<String>) -> Self {
        Self { state, message, at_ms: now_ms(), ..self.clone() }
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Reads the record. None when there is none; an unreadable one is an error.
pub fn read_record(data_dir: &Path) -> std::io::Result<Option<Record>> {
    match std::fs::read(data_dir.join(RECORD_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Publishes the record atomically and durably (written, synced, renamed).
pub fn write_record(data_dir: &Path, record: &Record) -> std::io::Result<()> {
    let path = data_dir.join(RECORD_FILE);
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, &path)?;
    sync_dir(data_dir);
    Ok(())
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Puts the verified `staged` binary in place as `<bin>/hird`. The running binary is kept as
/// `<bin>/hird.prev` first (a hard link, or a copy where links are refused), so `bin/hird` is
/// whole at every moment and the rollback has something to go back to. Running processes keep
/// the file they started from.
pub fn swap(bin: &Path, staged: &Path) -> std::io::Result<()> {
    let (current, previous) = (bin.join(CURRENT), bin.join(PREVIOUS));
    match std::fs::remove_file(&previous) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if std::fs::hard_link(&current, &previous).is_err() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let file = std::fs::File::open(&current)?;
            let mode = file.metadata()?.permissions().mode() & 0o777;
            hird_executable::stage(bin, file, mode)?.replace(&previous)?;
        }
        #[cfg(not(unix))]
        {
            let tmp = bin.join(format!("{PREVIOUS}.tmp"));
            std::fs::copy(&current, &tmp)?;
            std::fs::rename(&tmp, &previous)?;
        }
    }
    std::fs::rename(staged, &current)?;
    sync_dir(bin);
    Ok(())
}

/// Puts `<bin>/hird.prev` back as `<bin>/hird` (one rename).
pub fn roll_back(bin: &Path) -> std::io::Result<()> {
    std::fs::rename(bin.join(PREVIOUS), bin.join(CURRENT))?;
    sync_dir(bin);
    Ok(())
}

/// What a starting hub does about the record ([`at_start`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// No update concerns this build.
    Nothing,
    /// This is the new build, started for the first time: write this record (`checking`)
    /// and check that it answers ([`Guard`]).
    Check(Record),
    /// This is the new build, started again after it stopped before it answered: roll back,
    /// write this record (`rolledBack`) and exit with [`RESTART_EXIT`].
    RollBack(Record),
    /// The update ended (this record, written if it changed): tell clients if it failed.
    Report(Record),
}

/// Decides, from the record and this hub's own build, what a starting hub does.
pub fn at_start(record: Option<Record>, own: &str) -> Start {
    let Some(r) = record else { return Start::Nothing };
    let number = |b: &str| hird_protocol_build_number(b);
    match r.state {
        State::Restarting if own == r.to => Start::Check(r.moved(State::Checking, None)),
        State::Checking if own == r.to => {
            let why = format!(
                "HIRD build {} stopped before it answered, so the hub went back to build {}. Nothing was tried again.",
                number(&r.to), number(&r.from)
            );
            Start::RollBack(r.moved(State::RolledBack, Some(why)))
        }
        State::Restarting | State::Checking if own == r.from => {
            let why = format!(
                "The hub came back on HIRD build {} before build {} answered: whether the update went in is not known. Nothing was tried again.",
                number(&r.from), number(&r.to)
            );
            Start::Report(r.moved(State::Failed, Some(why)))
        }
        State::Succeeded | State::RolledBack | State::Failed => Start::Report(r),
        _ => Start::Nothing,
    }
}

fn hird_protocol_build_number(build: &str) -> String {
    build.split_once('+').map_or(build, |(_, n)| n).to_owned()
}

/// What every attaching client hears about a finished update, for [`REPORT_FOR`] after it
/// ended: only a failure or a rollback (a successful one shows as the hub's new build).
pub fn report(record: &Record, now_ms: i64) -> Option<HostUpdateProgress> {
    let recent = now_ms.saturating_sub(record.at_ms) < i64::try_from(REPORT_FOR.as_millis()).unwrap_or(i64::MAX);
    (matches!(record.state, State::RolledBack | State::Failed) && recent).then(|| HostUpdateProgress {
        op_id: record.op_id.clone(),
        build: record.to.clone(),
        phase: FAILED.into(),
        done: 0,
        total: 0,
        message: record.message.clone(),
    })
}

/// The new build's check that it answers: until it says hello to its own socket, a failure
/// (a timeout, or the hub stopping with an error) rolls it back. Shared by the checking thread
/// and the hub's exit, so only one of them finishes it.
#[derive(Clone, Debug)]
pub struct Guard {
    data_dir: PathBuf,
    bin: PathBuf,
    pending: Arc<Mutex<Option<Record>>>,
}

/// How a [`Guard`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    /// Already settled by the other side.
    Settled,
    Succeeded,
    /// Rolled back: the unit must start the old binary ([`RESTART_EXIT`]).
    RolledBack,
    /// The rollback itself failed; the hub stays on the new binary and says why.
    Failed(String),
}

impl Guard {
    pub fn new(data_dir: PathBuf, bin: PathBuf, record: Record) -> Self {
        Self { data_dir, bin, pending: Arc::new(Mutex::new(Some(record))) }
    }

    /// Still checking.
    pub fn pending(&self) -> bool {
        self.pending.lock().is_ok_and(|p| p.is_some())
    }

    /// The new build answered.
    pub fn succeed(&self) -> Checked {
        let Some(r) = self.pending.lock().ok().and_then(|mut p| p.take()) else { return Checked::Settled };
        let _ = write_record(&self.data_dir, &r.moved(State::Succeeded, None));
        Checked::Succeeded
    }

    /// The new build did not answer: roll back and say why.
    pub fn fail(&self, why: &str) -> Checked {
        let Some(r) = self.pending.lock().ok().and_then(|mut p| p.take()) else { return Checked::Settled };
        let (from, to) = (hird_protocol_build_number(&r.from), hird_protocol_build_number(&r.to));
        match roll_back(&self.bin) {
            Ok(()) => {
                let message = format!("HIRD build {to} {why}, so the hub went back to build {from}. Nothing was tried again.");
                let _ = write_record(&self.data_dir, &r.moved(State::RolledBack, Some(message)));
                Checked::RolledBack
            }
            Err(e) => {
                let message = format!("HIRD build {to} {why}, and going back to build {from} failed ({e}).");
                let _ = write_record(&self.data_dir, &r.moved(State::Failed, Some(message.clone())));
                Checked::Failed(message)
            }
        }
    }

    /// Another hub held this computer's hub lock when the new build started: nothing is
    /// rolled back (the binary may be fine), and the record says so.
    pub fn another_hub(&self) {
        let Some(r) = self.pending.lock().ok().and_then(|mut p| p.take()) else { return };
        let message = format!(
            "Another hub was already running on this computer when HIRD build {} started; bin/hird is build {} now.",
            hird_protocol_build_number(&r.to), hird_protocol_build_number(&r.to)
        );
        let _ = write_record(&self.data_dir, &r.moved(State::Failed, Some(message)));
    }
}

/// The checking thread: says hello to the hub's own `socket` with `build` until it answers
/// with that build, or [`CHECK_WITHIN`] passes (`within` in tests). On a timeout it rolls back
/// (the process exits with [`RESTART_EXIT`]). Calls `finished` after settling its record.
pub fn spawn_check(guard: Guard, socket: PathBuf, build: String, within: Duration, finished: impl FnOnce(Checked) + Send + 'static) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("hird-hub-update-check".into()).spawn(move || {
        let deadline = std::time::Instant::now() + within;
        while guard.pending() {
            if answers(&socket, &build) {
                let checked = guard.succeed();
                if checked != Checked::Settled {
                    finished(checked);
                }
                return;
            }
            if std::time::Instant::now() >= deadline {
                let checked = guard.fail(&format!("did not answer within {} seconds", within.as_secs()));
                if checked != Checked::Settled {
                    finished(checked);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    })
}

/// The hub on `socket` answers `hub/hello` with `build`.
pub fn answers(socket: &Path, build: &str) -> bool {
    let Ok(client) = crate::client::HubClient::connect(socket) else { return false };
    let hello = serde_json::json!({ "build": build });
    client.request_blocking(hird_protocol::attach::names::HELLO, hello, Duration::from_secs(5))
        .is_ok_and(|v| v.get("build").and_then(serde_json::Value::as_str) == Some(build))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(state: State) -> Record {
        Record {
            op_id: OpId::new("op-1".to_owned()), from: "0.1.0+1063".into(), to: "0.1.0+1066".into(),
            scope: Scope::User, unit: "hird-hub.service".into(), state, at_ms: 1_000_000, message: None,
        }
    }

    #[test]
    fn the_unit_and_its_manager_come_from_the_cgroup() {
        let user = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/hird-hub.service\n";
        assert_eq!(unit_from_cgroup(user), Some(Unit { scope: Scope::User, name: "hird-hub.service".into() }));
        let system = "0::/system.slice/hird-hub.service\n";
        assert_eq!(unit_from_cgroup(system), Some(Unit { scope: Scope::System, name: "hird-hub.service".into() }));
        // cgroup v1: the named hierarchy's path.
        let v1 = "12:pids:/system.slice/hird-hub.service\n1:name=systemd:/system.slice/hird-hub.service\n";
        assert_eq!(unit_from_cgroup(v1).map(|u| u.scope), Some(Scope::System));
        let scratch = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/hird-hub-scratch.service";
        assert_eq!(unit_from_cgroup(scratch).unwrap().name, "hird-hub-scratch.service");
        for none in [
            "0::/user.slice/user-1000.slice/session-3.scope",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-kitty-123.scope",
            "0::/user.slice/user-1000.slice/user@1000.service",
            "0::/init.scope",
            "0::/",
            "",
            "0::/docker/abc/hird-hub.service",
        ] {
            assert_eq!(unit_from_cgroup(none), None, "{none}");
        }
    }

    #[test]
    fn systemctl_is_asked_about_the_right_manager() {
        assert_eq!(Scope::User.systemctl(), ["--user"]);
        assert!(Scope::System.systemctl().is_empty());
        assert!(restarts_on_failure("on-failure") && restarts_on_failure("always\n"));
        for no in ["no", "on-success", "on-abnormal", "on-abort", "on-watchdog", ""] {
            assert!(!restarts_on_failure(no), "{no}");
        }
        assert_eq!(drop_in_path(Path::new("/run/user/1000"), "hird-hub.service"),
            Path::new("/run/user/1000/systemd/user/hird-hub.service.d/50-hird-update.conf"));
        assert!(DROP_IN_TEXT.contains("\n[Service]\nRestart=on-failure\n"));
        assert!(!DROP_IN_TEXT.contains("KillMode"), "the unit's KillMode is not ours to change");
    }

    #[test]
    fn the_swap_keeps_the_previous_binary_and_the_rollback_restores_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path();
        std::fs::write(bin.join(CURRENT), b"old").unwrap();
        std::fs::write(bin.join(PREVIOUS), b"older").unwrap();
        std::fs::write(bin.join(STAGED), b"new").unwrap();
        swap(bin, &bin.join(STAGED)).unwrap();
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"new");
        assert_eq!(std::fs::read(bin.join(PREVIOUS)).unwrap(), b"old");
        assert!(!bin.join(STAGED).exists());
        roll_back(bin).unwrap();
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"old");
        assert!(!bin.join(PREVIOUS).exists());
        // Nothing to go back to.
        assert!(roll_back(bin).is_err());
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"old");
    }

    #[test]
    fn a_failed_swap_leaves_the_running_binary() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path();
        std::fs::write(bin.join(CURRENT), b"old").unwrap();
        assert!(swap(bin, &bin.join(STAGED)).is_err(), "nothing staged");
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"old");
    }

    #[test]
    fn the_record_round_trips_and_is_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_record(dir.path()).unwrap(), None);
        let r = record(State::Restarting);
        write_record(dir.path(), &r).unwrap();
        assert_eq!(read_record(dir.path()).unwrap(), Some(r.clone()));
        let text = std::fs::read_to_string(dir.path().join(RECORD_FILE)).unwrap();
        assert!(text.contains("\"state\": \"restarting\"") && text.contains("\"scope\": \"user\""), "{text}");
        assert!(!dir.path().join("hub-update.json.tmp").exists());
        std::fs::write(dir.path().join(RECORD_FILE), b"{").unwrap();
        assert!(read_record(dir.path()).is_err());
    }

    #[test]
    fn a_starting_hub_checks_rolls_back_or_reports() {
        assert_eq!(at_start(None, "0.1.0+1066"), Start::Nothing);
        let Start::Check(c) = at_start(Some(record(State::Restarting)), "0.1.0+1066") else { panic!() };
        assert_eq!(c.state, State::Checking);
        // The new build stopped before it answered and systemd started it again.
        let Start::RollBack(r) = at_start(Some(record(State::Checking)), "0.1.0+1066") else { panic!() };
        assert_eq!(r.state, State::RolledBack);
        assert!(r.message.as_deref().unwrap().contains("build 1066 stopped before it answered"), "{r:?}");
        // The old build came back without the new one answering: not known, never retried.
        for state in [State::Restarting, State::Checking] {
            let Start::Report(f) = at_start(Some(record(state)), "0.1.0+1063") else { panic!() };
            assert_eq!(f.state, State::Failed);
            assert!(f.message.as_deref().unwrap().contains("not known"));
        }
        for state in [State::Succeeded, State::RolledBack, State::Failed] {
            assert_eq!(at_start(Some(record(state)), "0.1.0+1063"), Start::Report(record(state)));
        }
        // A record about other builds.
        assert_eq!(at_start(Some(record(State::Restarting)), "0.1.0+1070"), Start::Nothing);
    }

    #[test]
    fn only_a_recent_failure_is_reported() {
        let now = 1_000_000;
        assert_eq!(report(&record(State::Succeeded), now), None);
        let mut r = record(State::RolledBack);
        r.message = Some("why".into());
        let p = report(&r, now).unwrap();
        assert_eq!((p.phase.as_str(), p.build.as_str(), p.message.as_deref()), (FAILED, "0.1.0+1066", Some("why")));
        assert!(report(&record(State::Failed), now).is_some());
        assert_eq!(report(&r, now + i64::try_from(REPORT_FOR.as_millis()).unwrap()), None);
    }

    #[test]
    fn the_guard_rolls_back_once() {
        let dir = tempfile::tempdir().unwrap();
        let (data, bin) = (dir.path().to_owned(), dir.path().join("bin"));
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join(CURRENT), b"new").unwrap();
        std::fs::write(bin.join(PREVIOUS), b"old").unwrap();
        let guard = Guard::new(data.clone(), bin.clone(), record(State::Checking));
        let other = guard.clone();
        assert_eq!(guard.fail("did not answer within 120 seconds"), Checked::RolledBack);
        assert_eq!(other.fail("stopped"), Checked::Settled);
        assert_eq!(other.succeed(), Checked::Settled);
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"old");
        let r = read_record(&data).unwrap().unwrap();
        assert_eq!(r.state, State::RolledBack);
        assert!(r.message.unwrap().contains("did not answer within 120 seconds, so the hub went back to build 1063"));

        // Nothing to go back to: said, and the hub keeps the new binary.
        std::fs::write(bin.join(CURRENT), b"new").unwrap();
        let guard = Guard::new(data.clone(), bin.clone(), record(State::Checking));
        assert!(matches!(guard.fail("stopped"), Checked::Failed(_)));
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"new");
        assert_eq!(read_record(&data).unwrap().unwrap().state, State::Failed);

        let guard = Guard::new(data.clone(), bin, record(State::Checking));
        assert_eq!(guard.succeed(), Checked::Succeeded);
        assert_eq!(read_record(&data).unwrap().unwrap().state, State::Succeeded);
    }

    #[test]
    fn the_check_times_out_without_a_hub_and_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let (data, bin) = (dir.path().to_owned(), dir.path().join("bin"));
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join(CURRENT), b"new").unwrap();
        std::fs::write(bin.join(PREVIOUS), b"old").unwrap();
        let guard = Guard::new(data.clone(), bin.clone(), record(State::Checking));
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_check(guard, dir.path().join("no.sock"), "0.1.0+1066".into(), Duration::from_millis(300), move |c| tx.send(c).unwrap())
            .unwrap().join().unwrap();
        assert_eq!(rx.recv().unwrap(), Checked::RolledBack);
        assert_eq!(std::fs::read(bin.join(CURRENT)).unwrap(), b"old");
    }
}
