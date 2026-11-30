//! The hub's systemd units and the checker that rolls a failed update back
//! (docs/17-updates.md#linux-hub-host-p455).
//!
//! - **The local hub's user unit.** On Linux, **On this computer** runs the hub as
//!   `~/.config/systemd/user/yaac-hub.service` ([`user_unit`]) — the unit name and
//!   `KillMode=process` of the transferred hub's unit (P450, P453) — running a copy of YAAC at
//!   `<data>/bin/yaac`, so the hub updates itself like any service hub (P453). XDG autostart is
//!   only the fallback where `systemctl --user` does not answer.
//! - **The external rollback.** A hub that swaps in a new build cannot trust that build to
//!   roll itself back. Every hub unit YAAC writes (this user unit, and the WSL hub's system
//!   unit, [`crate::transfer::system_unit`]) carries [`guard_service_lines`]: a small shell
//!   script, `<data>/bin/yaac-hub-guard` ([`GUARD_SCRIPT`], written by the *old* build before
//!   the swap), runs before every start, after every start, and from `yaac-hub-rollback.service`
//!   when the unit fails for good. It only reads the update record and renames files; it never
//!   runs the new binary. It restores `bin/yaac.prev` when the new build
//!   - is started a second time without its record settling (it never exec'd, or crashed
//!     before its self-check) — `ExecStartPre`;
//!   - has not settled its record [`GUARD_WAIT_SECS`] after it started (it hangs) —
//!     `ExecStartPost`, which then kills the main process so the unit restarts on the old one;
//!   - left the unit failed (systemd's start limit) — `OnFailure=`, which then starts the unit
//!     again.
//!
//!   What it did is written to `<data>/hub-update.guard` ([`GuardNote`]); the old build, back,
//!   turns that into the record's `rolledBack` with why ([`apply_guard_note`]).

use std::path::{Path, PathBuf};

use crate::service_update::{self as su, Record, Scope, State};
use crate::transfer::{SERVICE_UNIT, unit_value};

/// The checker, in `<data>/bin`.
pub const GUARD_FILE: &str = "yaac-hub-guard";
/// What the checker writes about the update it handled, in `<data>`.
pub const GUARD_NOTE: &str = "hub-update.guard";
/// The unit started when the hub's unit fails for good (`OnFailure=`).
pub const ROLLBACK_UNIT: &str = "yaac-hub-rollback.service";
/// The drop-in that adds the checker to a hub unit written before it existed.
pub const GUARD_DROP_IN: &str = "60-yaac-rollback.conf";
/// The drop-in P450 adds for `KillMode=process` (removed with the unit).
pub const KEEP_AGENTS_DROP_IN: &str = "90-yaac-keep-agents.conf";
/// How long after a start the checker waits for the new build's record to settle. Longer than
/// the build's own check ([`su::CHECK_WITHIN`]) so the build rolls itself back first when it can.
pub const GUARD_WAIT_SECS: u64 = 150;
/// The unit's start timeout covers the checker's wait.
pub const START_TIMEOUT_SECS: u64 = 300;

/// The checker (POSIX sh). Usage: `yaac-hub-guard pre|post|failed <data dir>`.
/// `YAAC_GUARD_WAIT` overrides [`GUARD_WAIT_SECS`] (tests).
pub const GUARD_SCRIPT: &str = r#"#!/bin/sh
# YAAC hub guard (docs/17-updates.md). Written by YAAC before each update of the hub's binary.
# Restores bin/yaac.prev when a new hub build does not start or does not answer, without ever
# running that build. Usage: yaac-hub-guard pre|post|failed <data dir>
[ $# -ge 2 ] || exit 0
mode=$1; data=$2
bin="$data/bin"; record="$data/hub-update.json"; note="$data/hub-update.guard"
wait_secs=${YAAC_GUARD_WAIT:-150}

lock() {
  command -v flock >/dev/null 2>&1 || return 0
  exec 9>>"$data/hub-update.guard.lock" && flock -w 30 9
}
field() {
  sed -n "s/^[[:space:]]*\"$1\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$record" 2>/dev/null | head -n 1
}
pending() {
  case $(field state) in restarting|checking) return 0 ;; esac
  return 1
}
noted() {
  sed -n "s/^$1=//p" "$note" 2>/dev/null | head -n 1
}
write_note() {
  { printf 'op=%s\nstarts=%s\n' "$op" "$starts"; [ -z "$rolled" ] || printf 'rolledBack=%s\n' "$rolled"; } > "$note.tmp" &&
    mv -f "$note.tmp" "$note"
}
read_state() {
  op=$(field opId); starts=0; rolled=
  if [ "$(noted op)" = "$op" ]; then starts=$(noted starts); rolled=$(noted rolledBack); fi
  case $starts in ''|*[!0-9]*) starts=0 ;; esac
}
roll_back() {
  if [ -f "$bin/yaac.prev" ] && mv -f "$bin/yaac.prev" "$bin/yaac"; then
    rolled=$1; write_note
    echo "yaac-hub-guard: the new hub build $1; restored the previous binary" >&2
    return 0
  fi
  echo "yaac-hub-guard: the new hub build $1, but there is no previous binary to restore" >&2
  return 1
}

case $mode in
pre)
  lock
  if ! pending; then rm -f "$note"; exit 0; fi
  read_state
  [ -z "$rolled" ] || exit 0
  starts=$((starts + 1)); write_note
  # The first start after the swap is the new build's; a second one before its record settled
  # means it never answered.
  [ "$starts" -lt 2 ] || roll_back "did not start or stopped before it answered"
  ;;
post)
  [ -n "$MAINPID" ] || exit 0
  i=0
  while [ "$i" -lt "$wait_secs" ]; do
    pending || exit 0
    kill -0 "$MAINPID" 2>/dev/null || exit 0
    sleep 1; i=$((i + 1))
  done
  lock
  pending || exit 0
  read_state
  [ -z "$rolled" ] || exit 0
  roll_back "did not answer within $wait_secs seconds" && kill -KILL "$MAINPID" 2>/dev/null
  ;;
failed)
  # Exit 0: start the hub's unit again (the rollback unit's next commands).
  lock
  pending || exit 1
  read_state
  if [ -z "$rolled" ]; then
    [ "$starts" -ge 1 ] || exit 1
    roll_back "did not start or stopped before it answered" || exit 1
  fi
  exit 0
  ;;
esac
exit 0
"#;

/// `<data>/bin/yaac-hub-guard`.
pub fn guard_path(data_dir: &Path) -> PathBuf {
    data_dir.join("bin").join(GUARD_FILE)
}

/// Writes (or refreshes) the checker in `bin` (`0755`, replaced whole).
pub fn write_guard(bin: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(bin)?;
    let path = bin.join(GUARD_FILE);
    let tmp = bin.join(format!(".{GUARD_FILE}.tmp"));
    std::fs::write(&tmp, GUARD_SCRIPT)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(tmp, path)
}

fn guard_command(data_dir: &str, mode: &str) -> String {
    let data = data_dir.trim_end_matches('/');
    format!("/bin/sh {} {mode} {}", unit_value(&format!("{data}/bin/{GUARD_FILE}")), unit_value(data))
}

/// The `[Unit]` lines of a hub unit with the checker.
pub fn guard_unit_lines() -> Vec<String> {
    vec![format!("OnFailure={ROLLBACK_UNIT}")]
}

/// The `[Service]` lines of a hub unit with the checker: it runs before and after every start
/// (its failures never stop the hub: `-`), the unit restarts after a failure, and the start
/// timeout covers the checker's wait.
pub fn guard_service_lines(data_dir: &str) -> Vec<String> {
    vec![
        format!("ExecStartPre=-{}", guard_command(data_dir, "pre")),
        format!("ExecStartPost=-{}", guard_command(data_dir, "post")),
        format!("TimeoutStartSec={START_TIMEOUT_SECS}"),
        "Restart=on-failure".into(),
        "RestartSec=2".into(),
    ]
}

/// `yaac-hub-rollback.service`, started by the hub's unit when it fails for good: the checker
/// rolls back (as the hub's user, `user` for a system unit) and, when it did, the hub's unit
/// is reset and started again. Only the two fixed `systemctl` commands run with the manager's
/// rights (`+`); the checker in the user's directory never does.
pub fn rollback_unit(data_dir: &str, scope: Scope, user: Option<&str>) -> String {
    let systemctl = |verb: &str| {
        let scope = match scope {
            Scope::User => " --user",
            Scope::System => "",
        };
        format!("ExecStart=+systemctl{scope} {verb} {SERVICE_UNIT}")
    };
    let mut out = vec![
        "[Unit]".to_owned(),
        "Description=YAAC hub rollback".into(),
        "[Service]".into(),
        "Type=oneshot".into(),
    ];
    if let (Scope::System, Some(user)) = (scope, user) {
        out.push(format!("User={user}"));
    }
    out.extend([
        format!("ExecCondition={}", guard_command(data_dir, "failed")),
        systemctl("reset-failed"),
        systemctl("start --no-block"),
        String::new(),
    ]);
    out.join("\n")
}

/// The drop-in that adds the checker to a hub unit written without it (a user unit `yaacd`
/// wrote on a transfer before this build).
pub fn guard_drop_in(data_dir: &str) -> String {
    let mut out = vec!["# Written by YAAC: roll back a hub build that does not start or answer (P455).".to_owned(), "[Unit]".into()];
    out.extend(guard_unit_lines());
    out.push("[Service]".into());
    out.extend(guard_service_lines(data_dir));
    out.push(String::new());
    out.join("\n")
}

/// The script that adds the checker to an installed hub unit that lacks it, without stopping
/// the hub: `$1` the manager's unit directory, `$2` the drop-in text ([`guard_drop_in`]), `$3`
/// the rollback unit's text ([`rollback_unit`]), then `--user` for a user unit. Run as root for
/// the system manager (a legacy WSL hub unit, P416). It writes only YAAC's own files
/// (`<unit>.d/60-yaac-rollback.conf`, `yaac-hub-rollback.service`), reloads, and fails if the
/// checker is not effective then (an administrator's drop-in can override ours).
pub fn add_guard_script() -> String {
    format!(
        r#"add_yaac_guard() {{
  dir="$1"; dropin_text="$2"; rollback_text="$3"; shift 3
  shown=$(systemctl "$@" show -p LoadState -p ExecStartPre -p OnFailure {SERVICE_UNIT}) || return 1
  case "$shown" in *LoadState=loaded*) ;; *) echo "yaac: {SERVICE_UNIT} is not loaded" >&2; return 1 ;; esac
  case "$shown" in *{GUARD_FILE}*{ROLLBACK_UNIT}*|*{ROLLBACK_UNIT}*{GUARD_FILE}*) [ -e "$dir/{ROLLBACK_UNIT}" ] && return 0 ;; esac
  mkdir -p "$dir/{SERVICE_UNIT}.d" || return 1
  printf '%s' "$rollback_text" > "$dir/.{ROLLBACK_UNIT}.tmp" && mv -f "$dir/.{ROLLBACK_UNIT}.tmp" "$dir/{ROLLBACK_UNIT}" || return 1
  printf '%s' "$dropin_text" > "$dir/{SERVICE_UNIT}.d/.{GUARD_DROP_IN}.tmp" &&
    mv -f "$dir/{SERVICE_UNIT}.d/.{GUARD_DROP_IN}.tmp" "$dir/{SERVICE_UNIT}.d/{GUARD_DROP_IN}" || return 1
  systemctl "$@" daemon-reload || return 1
  shown=$(systemctl "$@" show -p ExecStartPre -p OnFailure {SERVICE_UNIT}) || return 1
  case "$shown" in *{GUARD_FILE}*) ;; *) echo "yaac: the rollback checker is not effective on {SERVICE_UNIT}" >&2; return 1 ;; esac
}}
add_yaac_guard "$@" || exit 1"#
    )
}

/// The local hub's user unit (**On this computer** on Linux): `<data>/bin/yaac hub --if-wanted`
/// with the profile's directories, `KillMode=process` (P450), the checker, and started at login
/// once enabled. `environment`: `KEY=value` entries (the profile's directories, `HOME`, `PATH`).
pub fn user_unit(data_dir: &str, environment: &[String]) -> String {
    let data = data_dir.trim_end_matches('/');
    let mut out = vec!["[Unit]".to_owned(), "Description=YAAC hub".into()];
    out.extend(guard_unit_lines());
    out.extend(["[Service]".to_owned(), "Type=exec".into(), "KillMode=process".into()]);
    for entry in environment {
        out.push(format!("Environment={}", unit_value(entry)));
    }
    out.push(format!("ExecStart=:{} hub --if-wanted", unit_value(&format!("{data}/bin/yaac"))));
    out.extend(guard_service_lines(data));
    out.extend(["[Install]".to_owned(), "WantedBy=default.target".into(), String::new()]);
    out.join("\n")
}

/// The local hub's `systemd --user` unit (**On this computer** on Linux): installs, enables,
/// starts and removes it. Every `systemctl` call is `--user`; `program` is `systemctl` (a fake
/// one in tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalService {
    /// `$XDG_CONFIG_HOME/systemd/user` (else `~/.config/systemd/user`).
    pub unit_dir: PathBuf,
    /// The hub profile's data directory (`bin/yaac` lives there).
    pub data_dir: PathBuf,
    /// `KEY=value` entries for the unit (the profile's directories, `HOME`, `PATH`).
    pub environment: Vec<String>,
    pub program: PathBuf,
}

impl LocalService {
    /// For `paths` from this process's environment; `None` without a config directory, or when
    /// `paths` is not the user's default profile (a scratch profile set with `YAAC_*_DIR` never
    /// takes over the user's one `yaac-hub.service`; it keeps XDG autostart).
    pub fn from_env(paths: &crate::HubPaths) -> Option<Self> {
        let default = crate::HubPaths::from_lookup(|k| if k.starts_with("YAAC_") { None } else { std::env::var_os(k) }).ok()?;
        if &default != paths {
            return None;
        }
        Self::from_lookup(paths, |k| std::env::var_os(k))
    }

    pub fn from_lookup(paths: &crate::HubPaths, lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Self> {
        let get = |k: &str| lookup(k).filter(|v| !v.is_empty());
        let config = get("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| get("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        let mut environment = vec![
            format!("YAAC_CONFIG_DIR={}", paths.config_dir.display()),
            format!("YAAC_DATA_DIR={}", paths.data_dir.display()),
            format!("YAAC_RUNTIME_DIR={}", paths.runtime_dir.display()),
        ];
        for key in ["HOME", "PATH", "YAAC_HOME"] {
            if let Some(v) = get(key) {
                environment.push(format!("{key}={}", v.to_string_lossy()));
            }
        }
        Some(Self { unit_dir: config.join("systemd").join("user"), data_dir: paths.data_dir.clone(), environment, program: "systemctl".into() })
    }

    fn ctl(&self, args: &[&str]) -> Result<String, String> {
        let out = std::process::Command::new(&self.program).arg("--user").args(args)
            .stdin(std::process::Stdio::null()).output()
            .map_err(|e| format!("cannot run systemctl --user: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("systemctl --user {} failed: {}", args.join(" "), err.trim()))
        }
    }

    /// The user's service manager answers (else the XDG login entry is used).
    pub fn available(&self) -> bool {
        self.ctl(&["show-environment"]).is_ok()
    }

    pub fn unit_path(&self) -> PathBuf {
        self.unit_dir.join(SERVICE_UNIT)
    }

    /// `yaac-hub.service` is in the user's unit directory.
    pub fn installed(&self) -> bool {
        self.unit_path().is_file()
    }

    /// It starts at login.
    pub fn enabled(&self) -> bool {
        self.ctl(&["is-enabled", SERVICE_UNIT]).is_ok_and(|s| s.trim() == "enabled")
    }

    /// Runs `bin/yaac` now.
    pub fn active(&self) -> bool {
        self.ctl(&["is-active", SERVICE_UNIT]).is_ok_and(|s| s.trim() == "active" || s.trim() == "activating")
    }

    pub fn bin(&self) -> PathBuf {
        self.data_dir.join("bin")
    }

    /// Puts `exe` at `<data>/bin/yaac` (a copy, renamed in whole) unless a hub binary is
    /// already there and `replace` is false. The hub then updates that copy itself (P453); the
    /// window's own binary is never what the service runs.
    pub fn place_binary(&self, exe: &Path, replace: bool) -> Result<(), String> {
        let bin = self.bin();
        let target = bin.join(su::CURRENT);
        if !replace && target.is_file() {
            return Ok(());
        }
        crate::paths::ensure_private_dir(&self.data_dir).map_err(|e| format!("cannot create {}: {e}", self.data_dir.display()))?;
        std::fs::create_dir_all(&bin).map_err(|e| format!("cannot create {}: {e}", bin.display()))?;
        if std::fs::canonicalize(exe).ok() == std::fs::canonicalize(&target).ok() && target.is_file() {
            return Ok(());
        }
        let tmp = bin.join(".yaac.place.tmp");
        std::fs::copy(exe, &tmp).map_err(|e| format!("cannot copy {} to {}: {e}", exe.display(), tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &target).map_err(|e| format!("cannot place {}: {e}", target.display()))
    }

    /// Writes the checker, the unit and its rollback unit, reloads the manager, checks that
    /// the effective `KillMode` keeps the agents (P450), and enables the unit at login or not
    /// (`None`: as it was). Does not start it. `exe` becomes `bin/yaac` when none is there yet.
    pub fn install(&self, exe: &Path, login: Option<bool>) -> Result<(), String> {
        self.place_binary(exe, false)?;
        write_guard(&self.bin()).map_err(|e| format!("cannot write the hub's rollback checker: {e}"))?;
        let data = self.data_dir.to_string_lossy();
        std::fs::create_dir_all(&self.unit_dir).map_err(|e| format!("cannot create {}: {e}", self.unit_dir.display()))?;
        write_atomic(&self.unit_path(), &user_unit(&data, &self.environment))?;
        write_atomic(&self.unit_dir.join(ROLLBACK_UNIT), &rollback_unit(&data, Scope::User, None))?;
        self.ctl(&["daemon-reload"])?;
        let shown = self.ctl(&["show", "-p", "KillMode", SERVICE_UNIT])?;
        if !kill_mode_keeps_agents(&shown) {
            return Err(format!("{SERVICE_UNIT} does not keep agents running across a restart ({}); a drop-in overrides KillMode=process.", shown.trim()));
        }
        match login {
            Some(login) => self.ctl(&[if login { "enable" } else { "disable" }, SERVICE_UNIT]).map(drop),
            None => Ok(()),
        }
    }

    /// Starts the unit (returns once it runs).
    pub fn start(&self) -> Result<(), String> {
        let _ = self.ctl(&["reset-failed", SERVICE_UNIT]);
        self.ctl(&["start", SERVICE_UNIT]).map(drop)
    }

    /// **Remove This PC**: stops (the hub has normally exited already), disables and deletes the
    /// unit, its rollback unit and YAAC's drop-ins; keeps `<data>` (with `bin/yaac`).
    pub fn remove(&self) -> Result<(), String> {
        if !self.installed() && !self.unit_dir.join(ROLLBACK_UNIT).exists() {
            return Ok(());
        }
        // Agents outlive this stop (KillMode=process): only the hub exits.
        let _ = self.ctl(&["disable", "--now", SERVICE_UNIT]);
        let dropins = self.unit_dir.join(format!("{SERVICE_UNIT}.d"));
        for file in [self.unit_path(), self.unit_dir.join(ROLLBACK_UNIT), dropins.join(GUARD_DROP_IN), dropins.join(KEEP_AGENTS_DROP_IN)] {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("cannot remove {}: {e}", file.display())),
                _ => {}
            }
        }
        let _ = std::fs::remove_dir(&dropins);
        self.ctl(&["daemon-reload"])?;
        let _ = self.ctl(&["reset-failed", SERVICE_UNIT]);
        Ok(())
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// What the checker wrote about the update it handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardNote {
    pub op: String,
    pub starts: u32,
    /// Why it rolled back, when it did.
    pub rolled_back: Option<String>,
}

impl GuardNote {
    pub fn parse(text: &str) -> Option<Self> {
        let value = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(str::to_owned);
        Some(Self {
            op: value("op")?,
            starts: value("starts").and_then(|s| s.parse().ok()).unwrap_or(0),
            rolled_back: value("rolledBack").filter(|s| !s.is_empty()),
        })
    }

    /// `<data>/hub-update.guard`, if any.
    pub fn read(data_dir: &Path) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(data_dir.join(GUARD_NOTE)).ok()?)
    }
}

/// The checker rolled this update back: the record becomes `rolledBack` with why. `None` when
/// the note is about another update, or the record already settled.
pub fn apply_guard_note(record: &Record, note: &GuardNote) -> Option<Record> {
    let why = note.rolled_back.as_deref()?;
    if note.op != record.op_id.as_str() || !matches!(record.state, State::Restarting | State::Checking) {
        return None;
    }
    let number = |b: &str| b.split_once('+').map_or(b, |(_, n)| n).to_owned();
    let message = format!(
        "YAAC build {} {why}, so the hub's service went back to build {}. Nothing was tried again.",
        number(&record.to), number(&record.from)
    );
    Some(record.moved(State::RolledBack, Some(message)))
}

/// `systemctl show -p KillMode` output says `process` (P450: agents outlive the hub).
pub fn kill_mode_keeps_agents(shown: &str) -> bool {
    shown.lines().any(|l| l.trim() == "KillMode=process") || shown.trim() == "process"
}

/// `systemctl show -p ExecStartPre -p OnFailure` output says the checker is on the unit.
pub fn has_guard(shown: &str) -> bool {
    shown.contains(GUARD_FILE) && shown.lines().any(|l| l.starts_with("OnFailure=") && l.contains(ROLLBACK_UNIT))
}

/// The record says an update is waiting for the new build to answer (what the checker reads).
pub fn record_pending(data_dir: &Path) -> bool {
    su::read_record(data_dir).ok().flatten().is_some_and(|r| matches!(r.state, State::Restarting | State::Checking))
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::process::Command;
    use yaac_protocol::OpId;

    fn record(state: State) -> Record {
        Record {
            op_id: OpId::new("op-7".to_owned()), from: "0.1.0+1063".into(), to: "0.1.0+1066".into(),
            scope: Scope::User, unit: SERVICE_UNIT.into(), state, at_ms: su::now_ms(), message: None,
        }
    }

    #[test]
    fn the_user_unit_keeps_agents_restarts_and_carries_the_checker() {
        let unit = user_unit("/home/a b/.local/share/yaac/", &["YAAC_DATA_DIR=/home/a b/.local/share/yaac".into(), "PATH=/usr/bin:/bin".into()]);
        assert!(unit.starts_with("[Unit]\nDescription=YAAC hub\nOnFailure=yaac-hub-rollback.service\n[Service]\nType=exec\nKillMode=process\n"), "{unit}");
        assert!(unit.contains("\nEnvironment=\"YAAC_DATA_DIR=/home/a b/.local/share/yaac\"\n"), "{unit}");
        assert!(unit.contains("\nExecStart=:\"/home/a b/.local/share/yaac/bin/yaac\" hub --if-wanted\n"), "{unit}");
        assert!(unit.contains("\nExecStartPre=-/bin/sh \"/home/a b/.local/share/yaac/bin/yaac-hub-guard\" pre \"/home/a b/.local/share/yaac\"\n"), "{unit}");
        assert!(unit.contains("\nExecStartPost=-/bin/sh \"/home/a b/.local/share/yaac/bin/yaac-hub-guard\" post \"/home/a b/.local/share/yaac\"\n"), "{unit}");
        assert!(unit.contains("\nRestart=on-failure\nRestartSec=2\n"), "{unit}");
        assert!(unit.contains(&format!("\nTimeoutStartSec={START_TIMEOUT_SECS}\n")));
        assert!(unit.ends_with("[Install]\nWantedBy=default.target\n"), "{unit}");
        assert!(user_unit("/d", &["X=50%".into()]).contains("Environment=\"X=50%%\""));
    }

    #[test]
    fn the_rollback_unit_runs_the_checker_as_the_user_and_only_systemctl_privileged() {
        let user = rollback_unit("/d", Scope::User, None);
        assert!(user.contains("\nType=oneshot\nExecCondition=/bin/sh \"/d/bin/yaac-hub-guard\" failed \"/d\"\n"), "{user}");
        assert!(user.contains("\nExecStart=+systemctl --user reset-failed yaac-hub.service\nExecStart=+systemctl --user start --no-block yaac-hub.service\n"), "{user}");
        assert!(!user.contains("User="));
        let system = rollback_unit("/home/u/.local/share/yaac", Scope::System, Some("u"));
        assert!(system.contains("\nUser=u\nExecCondition="), "{system}");
        assert!(system.contains("ExecStart=+systemctl reset-failed yaac-hub.service\n"), "{system}");
        let drop_in = guard_drop_in("/d");
        assert!(drop_in.contains("[Unit]\nOnFailure=yaac-hub-rollback.service\n[Service]\nExecStartPre=-"), "{drop_in}");
        assert!(!drop_in.contains("KillMode"));
    }

    #[test]
    fn systemctl_answers_are_read() {
        assert!(kill_mode_keeps_agents("KillMode=process\n"));
        assert!(kill_mode_keeps_agents("process\n"));
        assert!(!kill_mode_keeps_agents("KillMode=control-group\n"));
        let shown = "ExecStartPre={ path=/bin/sh ; argv[]=/bin/sh /d/bin/yaac-hub-guard pre /d ; ignore_errors=yes }\nOnFailure=yaac-hub-rollback.service\n";
        assert!(has_guard(shown));
        assert!(!has_guard("ExecStartPre=\nOnFailure=\n"));
    }

    #[test]
    fn the_note_turns_a_pending_record_into_a_rollback() {
        let note = GuardNote::parse("op=op-7\nstarts=2\nrolledBack=did not start or stopped before it answered\n").unwrap();
        assert_eq!(note.starts, 2);
        let r = apply_guard_note(&record(State::Checking), &note).unwrap();
        assert_eq!(r.state, State::RolledBack);
        assert!(r.message.unwrap().contains("build 1066 did not start or stopped before it answered, so the hub's service went back to build 1063"));
        assert!(apply_guard_note(&record(State::Succeeded), &note).is_none());
        let other = GuardNote { op: "op-1".into(), ..note.clone() };
        assert!(apply_guard_note(&record(State::Restarting), &other).is_none());
        let counted = GuardNote::parse("op=op-7\nstarts=1\n").unwrap();
        assert!(apply_guard_note(&record(State::Restarting), &counted).is_none());
        assert_eq!(GuardNote::parse("starts=1\n"), None);
    }

    struct Scratch {
        dir: tempfile::TempDir,
    }

    impl Scratch {
        fn new(state: Option<State>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            write_guard(&bin).unwrap();
            std::fs::write(bin.join("yaac"), b"new").unwrap();
            std::fs::write(bin.join("yaac.prev"), b"old").unwrap();
            if let Some(state) = state {
                su::write_record(dir.path(), &record(state)).unwrap();
            }
            Self { dir }
        }

        fn guard(&self, mode: &str, env: &[(&str, &str)]) -> i32 {
            let out = Command::new("/bin/sh").arg(guard_path(self.dir.path())).arg(mode).arg(self.dir.path())
                .envs(env.iter().copied()).output().unwrap();
            out.status.code().unwrap_or(-1)
        }

        fn current(&self) -> Vec<u8> {
            std::fs::read(self.dir.path().join("bin/yaac")).unwrap()
        }

        fn note(&self) -> Option<GuardNote> {
            GuardNote::read(self.dir.path())
        }
    }

    #[test]
    fn the_checker_rolls_back_on_the_second_start_without_running_the_new_build() {
        let s = Scratch::new(Some(State::Restarting));
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.current(), b"new", "the first start is the new build's");
        assert_eq!(s.note(), Some(GuardNote { op: "op-7".into(), starts: 1, rolled_back: None }));
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.current(), b"old");
        assert!(s.note().unwrap().rolled_back.unwrap().contains("did not start"));
        // Started again on the old build before its record changed: nothing more.
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.current(), b"old");
        // The old build settles the record; the next start forgets the note.
        su::write_record(s.dir.path(), &record(State::RolledBack)).unwrap();
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.note(), None);
    }

    #[test]
    fn the_checker_leaves_a_settled_or_absent_update_alone() {
        for state in [None, Some(State::Succeeded), Some(State::Failed)] {
            let s = Scratch::new(state);
            for _ in 0..3 {
                assert_eq!(s.guard("pre", &[]), 0);
            }
            assert_eq!(s.guard("post", &[("MAINPID", "1")]), 0);
            assert_eq!(s.guard("failed", &[]), 1, "nothing to restart");
            assert_eq!(s.current(), b"new");
        }
    }

    #[test]
    fn the_checker_rolls_back_a_build_that_hangs_and_kills_it() {
        let s = Scratch::new(Some(State::Checking));
        assert_eq!(s.guard("pre", &[]), 0);
        let mut hung = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = hung.id().to_string();
        assert_eq!(s.guard("post", &[("MAINPID", &pid), ("YAAC_GUARD_WAIT", "1")]), 0);
        assert_eq!(s.current(), b"old");
        assert!(s.note().unwrap().rolled_back.unwrap().contains("did not answer within 1 seconds"));
        let status = hung.wait().unwrap();
        assert!(!status.success(), "killed");
        // A build that settles its record in time is left alone.
        let s = Scratch::new(Some(State::Checking));
        let mut fine = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = fine.id().to_string();
        su::write_record(s.dir.path(), &record(State::Succeeded)).unwrap();
        assert_eq!(s.guard("post", &[("MAINPID", &pid), ("YAAC_GUARD_WAIT", "5")]), 0);
        assert_eq!(s.current(), b"new");
        fine.kill().unwrap();
        let _ = fine.wait();
    }

    #[test]
    fn the_checker_rolls_back_when_the_unit_failed_after_the_new_build_started() {
        // The old hub's own exit (the new build not started yet): nothing.
        let s = Scratch::new(Some(State::Restarting));
        assert_eq!(s.guard("failed", &[]), 1);
        assert_eq!(s.current(), b"new");
        // The new build started and the unit gave up (start limit): roll back, then restart.
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.guard("failed", &[]), 0);
        assert_eq!(s.current(), b"old");
        assert!(s.note().unwrap().rolled_back.unwrap().contains("stopped before it answered"));
        // Already rolled back by an earlier hook: still restart.
        assert_eq!(s.guard("failed", &[]), 0);
        // Nothing to go back to: no restart loop.
        let s = Scratch::new(Some(State::Checking));
        std::fs::remove_file(s.dir.path().join("bin/yaac.prev")).unwrap();
        assert_eq!(s.guard("pre", &[]), 0);
        assert_eq!(s.guard("failed", &[]), 1);
        assert_eq!(s.current(), b"new");
    }

    /// A `systemctl` that logs its arguments and answers from files in its directory.
    pub(crate) fn fake_systemctl(dir: &Path, kill_mode: &str) -> PathBuf {
        let path = dir.join("systemctl");
        std::fs::write(&path, format!(r#"#!/bin/sh
echo "$*" >> "{log}"
case "$*" in
  "--user show-environment") exit ${{FAIL_ENV:-0}} ;;
  "--user show -p KillMode yaac-hub.service") echo "KillMode={kill_mode}" ;;
  *"show -p LoadState -p ExecStartPre -p OnFailure"*) echo "LoadState=loaded"; cat "{dir}/shown" 2>/dev/null ;;
  *"show -p ExecStartPre -p OnFailure"*) cat "{dir}/shown-after" 2>/dev/null ;;
  "--user is-enabled yaac-hub.service") [ -f "{dir}/enabled" ] && echo enabled || {{ echo disabled; exit 1; }} ;;
  "--user enable yaac-hub.service") touch "{dir}/enabled" ;;
  "--user disable yaac-hub.service"|"--user disable --now yaac-hub.service") rm -f "{dir}/enabled" ;;
esac
exit 0
"#, log = dir.join("log").display(), dir = dir.display())).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    pub(crate) fn local(root: &Path, kill_mode: &str) -> LocalService {
        let paths = crate::HubPaths::under(root);
        let mut s = LocalService::from_lookup(&paths, |k| match k {
            "HOME" => Some(root.join("home").into()),
            "PATH" => Some("/usr/bin:/bin".into()),
            _ => None,
        }).unwrap();
        s.program = fake_systemctl(root, kill_mode);
        s
    }

    pub(crate) fn log(root: &Path) -> String {
        std::fs::read_to_string(root.join("log")).unwrap_or_default()
    }

    #[test]
    fn on_this_computer_installs_the_unit_with_a_copy_of_yaac_and_remove_keeps_the_data() {
        let root = tempfile::tempdir().unwrap();
        let s = local(root.path(), "process");
        assert_eq!(s.unit_dir, root.path().join("home/.config/systemd/user"));
        assert!(s.environment.iter().any(|e| e == "PATH=/usr/bin:/bin"));
        assert!(s.environment.iter().any(|e| e.starts_with("YAAC_DATA_DIR=")));
        assert!(s.available());
        let exe = root.path().join("window-yaac");
        std::fs::write(&exe, b"window build").unwrap();
        s.install(&exe, Some(true)).unwrap();
        assert_eq!(std::fs::read(s.bin().join("yaac")).unwrap(), b"window build");
        assert!(guard_path(&s.data_dir).is_file());
        let unit = std::fs::read_to_string(s.unit_path()).unwrap();
        assert_eq!(unit, user_unit(&s.data_dir.to_string_lossy(), &s.environment));
        assert!(s.unit_dir.join(ROLLBACK_UNIT).is_file());
        assert!(s.enabled());
        assert_eq!(log(root.path()), "--user show-environment\n--user daemon-reload\n--user show -p KillMode yaac-hub.service\n--user enable yaac-hub.service\n--user is-enabled yaac-hub.service\n");
        // Installed again (login off): the hub's own binary is kept; it updates itself.
        std::fs::write(s.bin().join("yaac"), b"hub updated itself").unwrap();
        s.install(&exe, Some(false)).unwrap();
        assert_eq!(std::fs::read(s.bin().join("yaac")).unwrap(), b"hub updated itself");
        assert!(!s.enabled());
        // A newer window replacing an older stopped hub puts its own build there.
        s.place_binary(&exe, true).unwrap();
        assert_eq!(std::fs::read(s.bin().join("yaac")).unwrap(), b"window build");

        let dropins = s.unit_dir.join("yaac-hub.service.d");
        std::fs::create_dir_all(&dropins).unwrap();
        std::fs::write(dropins.join(KEEP_AGENTS_DROP_IN), "x").unwrap();
        s.remove().unwrap();
        assert!(!s.installed() && !s.unit_dir.join(ROLLBACK_UNIT).exists() && !dropins.exists());
        assert!(log(root.path()).ends_with("--user disable --now yaac-hub.service\n--user daemon-reload\n--user reset-failed yaac-hub.service\n"));
        assert_eq!(std::fs::read(s.bin().join("yaac")).unwrap(), b"window build", "data stays");
        s.remove().unwrap();
    }

    #[test]
    fn a_unit_whose_kill_mode_would_stop_agents_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let s = local(root.path(), "control-group");
        let exe = root.path().join("y");
        std::fs::write(&exe, b"y").unwrap();
        let e = s.install(&exe, Some(true)).unwrap_err();
        assert!(e.contains("KillMode"), "{e}");
        assert!(!s.enabled());
    }

    #[test]
    fn the_checker_is_added_to_an_installed_unit_without_it() {
        let root = tempfile::tempdir().unwrap();
        let ctl = fake_systemctl(root.path(), "process");
        let dir = root.path().join("units");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(root.path().join("shown-after"), "ExecStartPre={ argv[]=/bin/sh /d/bin/yaac-hub-guard pre /d }\nOnFailure=yaac-hub-rollback.service\n").unwrap();
        let path = format!("{}:/usr/bin:/bin", root.path().display());
        let run = || std::process::Command::new("sh").arg("-c").arg(add_guard_script()).arg("sh")
            .arg(&dir).arg(guard_drop_in("/d")).arg(rollback_unit("/d", Scope::User, None)).arg("--user")
            .env("PATH", &path).output().unwrap();
        assert!(ctl.is_file());
        let out = run();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(dir.join("yaac-hub.service.d").join(GUARD_DROP_IN)).unwrap(), guard_drop_in("/d"));
        assert_eq!(std::fs::read_to_string(dir.join(ROLLBACK_UNIT)).unwrap(), rollback_unit("/d", Scope::User, None));
        assert!(log(root.path()).contains("--user daemon-reload\n"));
        // Already effective: nothing is written again.
        std::fs::write(root.path().join("shown"), "ExecStartPre=/bin/sh /d/bin/yaac-hub-guard\nOnFailure=yaac-hub-rollback.service\n").unwrap();
        std::fs::remove_file(root.path().join("log")).unwrap();
        assert!(run().status.success());
        assert!(!log(root.path()).contains("daemon-reload"));
        // Not effective after the reload (an administrator's override): an error.
        std::fs::write(root.path().join("shown"), "").unwrap();
        std::fs::write(root.path().join("shown-after"), "ExecStartPre=\n").unwrap();
        assert!(!run().status.success());
    }
}
