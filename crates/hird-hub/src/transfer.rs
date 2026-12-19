//! Moving the hub to another machine (docs/15-hub-transfer.md, P408–P410): what the hub needs
//! from the `hird` binary, and the rewritten `hub.json` the new hub starts with.
//!
//! The orchestration is in the core (`core/transfer.rs`): `hub/transfer/candidates` and
//! `hub/transfer/start`, over the chosen target's one existing `hirdd` connection
//! (invariant 1). Finding the release asset of this hub's build and turning this computer's
//! start-at-login off are a [`TransferHost`], which the `hird` binary supplies (the updater's
//! release code); tests supply a fake. A hub without one cannot move.

use std::path::{Path, PathBuf};

use serde_json::Value;
use hird_protocol::attach::{LocalTransport, TargetTransport, WindowsInteropTransport, WslTransport};
use hird_protocol::{OpId, TargetId};

use crate::hub_service::{GUARD_DROP_IN, ROLLBACK_UNIT};
use crate::protocol::SshRecordKind;
use crate::settings::Settings;
pub use crate::transfer_routes::{JumpCandidate, JumpSetup, PreparedJump};

/// The hub binary for one platform, as the release `manifest.json` of this hub's build lists
/// it (`hird-hub-linux-<arch>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubAsset {
    /// Where `hirdd` on the new machine downloads it from.
    pub url: String,
    /// Its SHA-256, lower-case hex.
    pub sha256: String,
    /// Its size in bytes.
    pub size: u64,
}

/// What the hub asks of the `hird` binary to move. Every method blocks; the hub calls them on
/// a thread of its own, never on its I/O thread.
pub trait TransferHost: Send + Sync {
    /// The Linux hub binary of exactly `build` for `arch` (`x86_64`, `aarch64`). An error is a
    /// sentence for the user.
    fn hub_asset(&self, build: &str, arch: &str) -> Result<HubAsset, String>;
    /// Discover existing SSH listeners and read the authoritative WSL host keys locally.
    fn discover_jump(&self, setup: JumpSetup) -> hird_transport::BoxFuture<'static, Result<Vec<JumpCandidate>, String>> {
        Box::pin(crate::transfer_routes::discover(setup))
    }
    /// Prepare the source PC's WSL SSH route once its target streams have closed.
    fn prepare_jump(&self, setup: JumpSetup) -> hird_transport::BoxFuture<'static, Result<PreparedJump, String>> {
        Box::pin(crate::transfer_routes::prepare(setup))
    }
    /// Turns this computer's start-at-login of the hub off (the hub has moved).
    fn stop_autostart(&self) -> Result<(), String>;
    /// This PC's `hird.exe` as a hub inside one of its WSL distros sees it
    /// (`/mnt/c/…/hird.exe`), when this hub can move into its own WSL (a Windows hub). `None`:
    /// WSL targets cannot take the hub.
    fn interop_exe(&self) -> Option<String> {
        None
    }
    /// The hub moves into this PC's WSL (docs/15-hub-transfer.md#into-this-pcs-wsl-p416): starts,
    /// detached, the one-shot `hird wsl-hub install` ([`WslService`]). It waits for this hub to
    /// exit (so no connection to the distro is left, invariant 1) and for `hirdd` there to place
    /// the files, then installs and starts the hub's system service through `wsl.exe -u root`.
    fn install_wsl_service(&self, service: &WslService) -> Result<(), String> {
        let _ = service;
        Err("This build of HIRD cannot run a hub in WSL.".into())
    }
}

/// A hub moving into one of this PC's WSL distros (P416). There it runs as the systemd system
/// service [`SERVICE_UNIT`], which starts it whenever the distro boots. WSL starts a distro on
/// demand (the PC's window attaching through `wsl.exe` does) and stops it when no Windows
/// process uses it; a systemd service does not keep it running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslService {
    /// The distro, as the WSL target names it.
    pub distro: String,
    /// The hub profile's data directory in the distro (`bin/hird`, `transfer-<op>.result`).
    pub data_dir: String,
    /// The unit file's text ([`system_unit`]).
    pub unit: String,
    /// The transfer whose files the install waits for.
    pub op: OpId,
}

/// `hird wsl-hub` (installs or removes the hub's system service in a WSL distro).
pub const WSL_HUB_COMMAND: &str = "wsl-hub";

/// The hub's system unit in a WSL distro.
pub const SERVICE_UNIT: &str = "hird-hub.service";

/// Where the unit goes in the distro.
pub const SYSTEM_UNIT_DIR: &str = "/etc/systemd/system";

/// The environment keys the hub's service may set (what `hirdd` reports in
/// `HubHostWslService::environment`).
const SERVICE_ENV: &[&str] = &["HOME", "HIRD_CONFIG_DIR", "HIRD_DATA_DIR", "HIRD_RUNTIME_DIR", "HIRD_HOME", "PATH"];

/// A value quoted for a unit directive, including systemd's `%` specifiers (the same rules as
/// `hirdd`'s `systemd --user` unit).
pub(crate) fn unit_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '%' => out.push_str("%%"),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The hub's system unit for a WSL distro, from what `hirdd` there reports: it runs
/// `<data>/bin/hird hub` as `hirdd`'s own user with `hirdd`'s profile directories, starts at
/// every boot of the distro (`multi-user.target`), and is restarted only after a crash (a hub
/// that exits cleanly, or finds it has moved, stays stopped). An error is a sentence for the
/// user.
pub fn system_unit(service: &hird_protocol::HubHostWslService) -> Result<String, String> {
    let user_ok = !service.user.is_empty()
        && service.user.len() <= 64
        && !service.user.starts_with('-')
        && service.user.chars().all(|c| c.is_ascii_alphanumeric() || "._-$".contains(c));
    if !user_ok {
        return Err(format!("The WSL user name {:?} cannot run a system service.", service.user));
    }
    let data = &service.data_dir;
    if !data.starts_with('/') || data.chars().any(char::is_control) {
        return Err(format!("The hub's data directory there ({data:?}) is not an absolute path."));
    }
    let uid = service.uid;
    let mut out = vec![
        "[Unit]".to_owned(),
        "Description=HIRD hub".into(),
        // The hub's socket is under the user's runtime directory, as in a WSL session.
        format!("Wants=user-runtime-dir@{uid}.service"),
        format!("After=user-runtime-dir@{uid}.service network-online.target"),
    ];
    out.extend(crate::hub_service::guard_unit_lines());
    out.extend([
        "[Service]".into(),
        "Type=exec".into(),
        "KillMode=process".into(),
        format!("User={}", service.user),
    ]);
    for entry in &service.environment {
        let Some((key, value)) = entry.split_once('=') else { continue };
        if SERVICE_ENV.contains(&key) && !value.is_empty() {
            out.push(format!("Environment={}", unit_value(entry)));
        }
    }
    out.extend([
        format!("ExecStart=:{} hub", unit_value(&format!("{}/bin/hird", data.trim_end_matches('/')))),
    ]);
    // The external rollback (P455): also `Restart=on-failure`, which P416 relies on.
    out.extend(crate::hub_service::guard_service_lines(data));
    out.extend([
        "[Install]".into(),
        "WantedBy=multi-user.target".into(),
        String::new(),
    ]);
    Ok(out.join("\n"))
}

/// Install a persistent, unit-specific override without stopping the running hub. The caller
/// passes the manager's local unit directory, followed by `--user` for a user service. Check
/// the effective setting after reloading, since an administrator's drop-in can override ours.
pub fn migrate_service_script() -> String {
    format!(
        r#"migrate_hird_service() {{
  dir="$1"; shift
  properties=$(systemctl "$@" show -p LoadState -p KillMode {SERVICE_UNIT}) || return 1
  case "$properties" in
    *LoadState=not-found*) return 0 ;;
    *LoadState=loaded*) ;;
    *) echo "hird: cannot migrate {SERVICE_UNIT}: $properties" >&2; return 1 ;;
  esac
  mode=$(printf '%s\n' "$properties" | sed -n 's/^KillMode=//p')
  [ "$mode" != process ] || return 0

  dropin="$dir/{SERVICE_UNIT}.d"
  mkdir -p "$dropin" || return 1
  tmp=$(mktemp "$dropin/.hird.XXXXXX") || return 1
  if ! printf '[Service]\nKillMode=process\n' > "$tmp" ||
     ! chmod 644 "$tmp" || ! mv -fT "$tmp" "$dropin/90-hird-keep-agents.conf"; then
    rm -f "$tmp"
    return 1
  fi
  systemctl "$@" daemon-reload || return 1
  mode=$(systemctl "$@" show -p KillMode --value {SERVICE_UNIT}) || return 1
  if [ "$mode" != process ]; then
    echo "hird: {SERVICE_UNIT} needs KillMode=process to preserve running agents (effective: $mode)" >&2
    return 1
  fi
}}
migrate_hird_service "$@" || exit 1"#
    )
}

/// The root script that installs the hub's system service: `$1` the unit text, `$2` the hub's
/// data directory, `$3` the transfer, `$4` the unit directory ([`SYSTEM_UNIT_DIR`]), `$5` the
/// text of its rollback unit ([`crate::hub_service::rollback_unit`], P455; empty: none). It waits
/// (at most [`PLACED_WAIT_SECS`]) for `hirdd` to have placed the moved files
/// (`<data>/transfer-<op>.result` saying `placed`), writes the unit, and enables and starts it.
pub fn install_script() -> String {
    format!(
        r#"d="$2"; u="$4/{SERVICE_UNIT}"; r="$d/transfer-$3.result"; i=0
while [ ! -f "$r" ]; do
  i=$((i+1)); if [ "$i" -gt {PLACED_WAIT_SECS} ]; then echo "hird wsl-hub: the moved hub's files were never placed ($r)" >&2; exit 1; fi
  sleep 1
done
if ! grep -Eq '"status"[[:space:]]*:[[:space:]]*"placed"' "$r"; then echo "hird wsl-hub: the moved hub's files were not placed:" >&2; cat "$r" >&2; exit 1; fi
if [ ! -x "$d/bin/hird" ]; then echo "hird wsl-hub: no hub at $d/bin/hird" >&2; exit 1; fi
umask 022
printf '%s' "$1" > "$u.tmp" && mv -f "$u.tmp" "$u" || exit 1
if [ -n "$5" ]; then printf '%s' "$5" > "$4/{ROLLBACK_UNIT}.tmp" && mv -f "$4/{ROLLBACK_UNIT}.tmp" "$4/{ROLLBACK_UNIT}" || exit 1; fi
systemctl daemon-reload || exit 1
(set -- "$4"; {migrate}) || exit 1
systemctl enable --now {SERVICE_UNIT}"#,
        migrate = migrate_service_script(),
    )
}

/// The root script that removes the hub's system service (**Start the hub here again**): `$1`
/// the unit directory. Stopping it is SIGTERM, on which the hub stops as on `hub/shutdown`.
/// It fails if the hub's service still runs afterwards.
pub fn remove_script() -> String {
    format!(
        r#"u="$1/{SERVICE_UNIT}"
if [ -e "$u" ]; then
  {migrate}
  if [ -e "$1/{ROLLBACK_UNIT}" ]; then systemctl stop {ROLLBACK_UNIT} || exit 1; fi
  systemctl disable --now {SERVICE_UNIT} || exit 1
  rm -f "$u" "$u.d/90-hird-keep-agents.conf" "$u.d/{GUARD_DROP_IN}" "$1/{ROLLBACK_UNIT}" || exit 1
  systemctl daemon-reload || exit 1
fi
if systemctl is-active --quiet {SERVICE_UNIT}; then echo "hird wsl-hub: {SERVICE_UNIT} still runs" >&2; exit 1; fi
exit 0"#,
        migrate = migrate_service_script(),
    )
}

/// What `hird wsl-hub install` runs after `wsl.exe`: `-d <distro> -u root --exec sh -c
/// <install_script> sh <unit> <data> <op> /etc/systemd/system`. WSL lets the Windows user be
/// root in their own distros without a password or elevation.
pub fn wsl_service_install_argv(service: &WslService) -> Vec<String> {
    let mut out: Vec<String> = ["-d", &service.distro, "-u", "root", "--exec", "sh", "-c"].map(str::to_owned).into();
    let rollback = service.unit.lines().find_map(|l| l.strip_prefix("User=")).map_or_else(String::new, |user|
        crate::hub_service::rollback_unit(&service.data_dir, crate::service_update::Scope::System, Some(user)));
    out.extend([install_script(), "sh".into(), service.unit.clone(), service.data_dir.clone(), service.op.as_str().to_owned(), SYSTEM_UNIT_DIR.into(), rollback]);
    out
}

/// What **Start the hub here again** runs after `wsl.exe` to remove the hub's service from
/// `distro` (as root, [`remove_script`]).
pub fn wsl_service_remove_argv(distro: &str) -> Vec<String> {
    let mut out: Vec<String> = ["-d", distro, "-u", "root", "--exec", "sh", "-c"].map(str::to_owned).into();
    out.extend([remove_script(), "sh".into(), SYSTEM_UNIT_DIR.into()]);
    out
}

/// Add rollback hooks to a P416 unit already installed on this PC. Its original unit
/// contains the quoted executable path and user; the system manager still runs the checker
/// under that user. Runs only during the existing P416 root maintenance session.
fn migrate_wsl_guard_script() -> String {
    use crate::hub_service::{add_guard_script, guard_drop_in, rollback_unit};
    const DATA: &str = "/HIRD_DATA_PLACEHOLDER";
    const USER: &str = "HIRD_USER_PLACEHOLDER";
    let drop_in = guard_drop_in(DATA).replace(DATA, "$data");
    let rollback = rollback_unit(DATA, crate::service_update::Scope::System, Some(USER))
        .replace(DATA, "$data").replace(USER, "$user");
    format!(
        r#"(
unit="$1/{SERVICE_UNIT}"
[ -f "$unit" ] || exit 1
data=$(sed -n 's|^ExecStart=:"\(.*\)/bin/hird" hub$|\1|p' "$unit")
user=$(sed -n 's/^User=//p' "$unit")
case "$data" in /*) ;; *) echo "hird: cannot find the WSL hub installation directory in $unit" >&2; exit 1;; esac
case "$user" in ''|*[!a-zA-Z0-9._\$-]*) echo "hird: cannot find the WSL hub user in $unit" >&2; exit 1;; esac
dropin=$(cat <<HIRD_DROPIN
{drop_in}
HIRD_DROPIN
)
rollback=$(cat <<HIRD_ROLLBACK
{rollback}
HIRD_ROLLBACK
)
set -- "$1" "$dropin" "$rollback"
{add_guard}
) || exit 1"#,
        add_guard = add_guard_script(),
    )
}

/// The root script that stops the hub's service before HIRD for Windows is updated (P423): the
/// hub there runs this PC's `hird.exe local-daemon` through interop, which holds the file the
/// installer replaces. The service stays enabled. It fails if the service still runs afterwards.
pub fn stop_script() -> String {
    stop_script_in(SYSTEM_UNIT_DIR)
}

fn stop_script_in(unit_dir: &str) -> String {
    format!(
        r#"set -- "{unit_dir}"
{migrate}
{guard}
systemctl stop {SERVICE_UNIT} || exit 1
if systemctl is-active --quiet {SERVICE_UNIT}; then echo "hird: {SERVICE_UNIT} still runs" >&2; exit 1; fi
exit 0"#,
        migrate = migrate_service_script(),
        guard = migrate_wsl_guard_script(),
    )
}

/// The root script that (re)starts the hub's service after its binary was replaced, or after a
/// stop for an update that did not go in (P423). It fails if the service does not run then.
pub fn restart_script() -> String {
    format!(
        r#"set -- "{SYSTEM_UNIT_DIR}"
{migrate}
systemctl restart {SERVICE_UNIT} || exit 1
if ! systemctl is-active --quiet {SERVICE_UNIT}; then echo "hird: {SERVICE_UNIT} did not start (systemctl status {SERVICE_UNIT})" >&2; exit 1; fi
exit 0"#,
        migrate = migrate_service_script(),
    )
}

/// The script, run as the hub's own user, that puts a new hub binary in place (P423): its bytes
/// come on standard input; `$1` is their SHA-256 and `$2` their size. They go to
/// `<data>/bin/hird.new`, are checked and tried (`--version`), and only then renamed over
/// `<data>/bin/hird`, so the hub there is either the old binary or the new one, never a part.
pub fn place_hub_script() -> String {
    format!(
        r#"{DISTRO_DATA_DIR}; b="$d/bin"; n="$b/hird.new"
fail() {{ rm -f "$n"; echo "hird: $1" >&2; exit 1; }}
mkdir -p "$b" || fail "cannot create $b"
cat > "$n" || fail "cannot write $n"
[ "$(wc -c < "$n" | tr -d ' ')" = "$2" ] || fail "the hub copied into WSL is not $2 bytes"
[ "$(sha256sum "$n" | cut -d' ' -f1)" = "$1" ] || fail "the hub copied into WSL does not match its SHA-256"
chmod 755 "$n" || fail "cannot make $n executable"
if [ "$#" -ge 5 ]; then
  [ "$("$n" --version)" = "hird $5" ] || fail "the new hub reports an unexpected build"
  current=$("$b/hird" --version 2>/dev/null) || fail "cannot determine the installed WSL hub build"
  if [ "$current" = "hird $5" ]; then rm -f "$n"; exit 0; fi
  case "${{current##*+}}" in
    ''|*[!0-9]*) ;;
    *) if [ "${{current##*+}}" -gt "${{5##*+}}" ]; then rm -f "$n"; exit 0; fi ;;
  esac
  printf '%s' "$4" > "$b/hird-hub-guard.tmp" && chmod 755 "$b/hird-hub-guard.tmp" &&
    mv -f "$b/hird-hub-guard.tmp" "$b/hird-hub-guard" || fail "cannot install the rollback checker"
  ln -f "$b/hird" "$b/hird.prev" || fail "cannot keep the previous hub binary"
  printf '%s' "$3" > "$d/hub-update.json.tmp" &&
    mv -f "$d/hub-update.json.tmp" "$d/hub-update.json" || fail "cannot record the WSL hub restart"
else
  "$n" --version >/dev/null 2>&1 || fail "the new hub does not run in this distro"
fi
mv -f "$n" "$b/hird" || fail "cannot replace $b/hird""#
    )
}

/// `-d <distro> -u root --exec sh -c <script> sh`.
fn wsl_root_argv(distro: &str, script: String) -> Vec<String> {
    let mut out: Vec<String> = ["-d", distro, "-u", "root", "--exec", "sh", "-c"].map(str::to_owned).into();
    out.extend([script, "sh".into()]);
    out
}

/// What the window runs after `wsl.exe` to stop the hub's service in `distro` before an update
/// ([`stop_script`], as root).
pub fn wsl_service_stop_argv(distro: &str) -> Vec<String> {
    wsl_root_argv(distro, stop_script())
}

/// What the window runs after `wsl.exe` to (re)start the hub's service in `distro`
/// ([`restart_script`], as root).
pub fn wsl_service_restart_argv(distro: &str) -> Vec<String> {
    wsl_root_argv(distro, restart_script())
}

/// What the window runs after `wsl.exe`, with the new hub binary as standard input, to put it
/// in place ([`place_hub_script`]) as the user its bridge reaches the hub as.
pub fn wsl_place_hub_argv(distro: &str, user: Option<&str>, sha256: &str, size: u64) -> Vec<String> {
    let mut out = vec!["-d".to_owned(), distro.to_owned()];
    if let Some(user) = user {
        out.extend(["-u".into(), user.to_owned()]);
    }
    out.extend(["--exec".into(), "sh".into(), "-c".into(), place_hub_script(), "sh".into(), sha256.to_owned(), size.to_string()]);
    out
}

/// `hird wsl-hub …`, read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WslHubCommand {
    /// `install --distro <d> --data-dir <p> --unit-file <f> --after-transfer <op>`: right after
    /// a move into WSL. `unit_file` is on this PC (the unit text, written by the old hub).
    Install { distro: String, data_dir: String, unit_file: PathBuf, op: OpId },
    /// `remove --distro <d>`.
    Remove { distro: String },
    /// `--distro <d> …`: the login entry of the keeper that ran the hub in WSL before P416.
    /// It does nothing now.
    Legacy,
}

/// The arguments of `hird wsl-hub install` (after the executable).
pub fn wsl_install_args(service: &WslService, unit_file: &Path) -> Vec<String> {
    vec![
        WSL_HUB_COMMAND.to_owned(),
        "install".into(),
        "--distro".into(),
        service.distro.clone(),
        "--data-dir".into(),
        service.data_dir.clone(),
        "--unit-file".into(),
        unit_file.to_string_lossy().into_owned(),
        "--after-transfer".into(),
        service.op.as_str().to_owned(),
    ]
}

/// Reads `hird wsl-hub` arguments back (after `wsl-hub`). An error is the usage line.
pub fn parse_wsl_hub_args(args: &[String]) -> Result<WslHubCommand, String> {
    const USAGE: &str = "usage: hird wsl-hub install --distro <name> --data-dir <path> --unit-file <path> --after-transfer <opId>\n       hird wsl-hub remove --distro <name>";
    let (verb, rest) = match args.split_first() {
        Some((v, rest)) if v == "install" || v == "remove" => (v.as_str(), rest),
        Some((v, _)) if v == "--distro" => return Ok(WslHubCommand::Legacy),
        _ => return Err(USAGE.into()),
    };
    let (mut distro, mut data_dir, mut unit_file, mut op) = (None, None, None, None);
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let value = it.next().filter(|v| !v.is_empty()).ok_or(USAGE)?;
        match flag.as_str() {
            "--distro" => distro = Some(value.clone()),
            "--data-dir" => data_dir = Some(value.clone()),
            "--unit-file" => unit_file = Some(PathBuf::from(value)),
            "--after-transfer" if op_id_ok(value) => op = Some(OpId::new(value.clone())),
            _ => return Err(USAGE.into()),
        }
    }
    match (verb, distro, data_dir, unit_file, op) {
        ("install", Some(distro), Some(data_dir), Some(unit_file), Some(op)) => Ok(WslHubCommand::Install { distro, data_dir, unit_file, op }),
        ("remove", Some(distro), None, None, None) => Ok(WslHubCommand::Remove { distro }),
        _ => Err(USAGE.into()),
    }
}

/// The hub's data directory on a Linux machine (a WSL distro, an SSH server), as `hirdd` there
/// finds it (`HIRD_DATA_DIR`, else `$XDG_DATA_HOME/hird`, else `~/.local/share/hird`), in `sh`.
const DISTRO_DATA_DIR: &str = r#"d="${HIRD_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/hird}""#;

/// The `sh` script that runs the moved hub's `hird hub-bridge` on its machine: the PC's window
/// reaches a hub that moved into WSL or onto an SSH server through it, without Tailscale.
pub fn bridge_script() -> String {
    format!(r#"{DISTRO_DATA_DIR}; exec "$d/bin/hird" {}"#, crate::interop::HUB_BRIDGE_COMMAND)
}

/// The `sh` script the PC's window runs in a WSL distro to reach the hub there (P416). Starting
/// `wsl.exe` boots the distro when it is stopped, and systemd starts the hub's service with it;
/// `hird hub-bridge` waits for the hub to listen. A service that is enabled but not running is
/// started only if this user may do so without a password (`--no-ask-password`). When the
/// bridge fails, the service's state is said on standard error (standard output is the attach
/// stream).
pub fn wsl_bridge_script() -> String {
    format!(
        r#"{DISTRO_DATA_DIR}
if [ -z "${{HIRD_RUNTIME_DIR:-}}${{XDG_RUNTIME_DIR:-}}" ]; then
  runtime="/run/user/$(id -u)"
  if [ -S "$runtime/hird/hub.sock" ]; then
    export XDG_RUNTIME_DIR="$runtime"
  fi
fi
if systemctl is-enabled --quiet {SERVICE_UNIT} 2>/dev/null && ! systemctl is-active --quiet {SERVICE_UNIT} 2>/dev/null; then
  systemctl start --no-block --no-ask-password {SERVICE_UNIT} >/dev/null 2>&1
fi
"$d/bin/hird" {bridge} && exit 0
s=$(systemctl is-active {SERVICE_UNIT} 2>/dev/null)
echo "hird: the hub's service {SERVICE_UNIT} is ${{s:-not installed}} in this distro (systemctl status {SERVICE_UNIT})" >&2
exit 1"#,
        bridge = crate::interop::HUB_BRIDGE_COMMAND
    )
}

/// What the PC's window runs after `wsl.exe` to reach a hub in that distro: `-d <distro> [-u
/// <user>] --exec sh -c <wsl_bridge_script>`.
pub fn wsl_bridge_argv(distro: &str, user: Option<&str>) -> Vec<String> {
    let mut out = vec!["-d".to_owned(), distro.to_owned()];
    if let Some(user) = user {
        out.extend(["-u".into(), user.to_owned()]);
    }
    out.extend(["--exec".into(), "sh".into(), "-c".into(), wsl_bridge_script()]);
    out
}

/// The remote command (one string, for the server's shell) that runs [`bridge_script`] over
/// `ssh`.
pub fn ssh_bridge_remote() -> String {
    format!("exec sh -c '{}'", bridge_script().replace('\'', r"'\''"))
}

/// Run the hub bridge through the same SSH hop used for the target.
pub fn ssh_bridge_remote_for(ssh: &hird_protocol::attach::SshTransport) -> String {
    use hird_protocol::attach::SshWslHop;
    let args = match ssh.via.as_ref().map(|v| &v.hop) {
        Some(SshWslHop::WslExec(w)) => hird_transport::wsl::exec_argv(
            &w.distro, w.user.as_deref(), &["sh".into(), "-c".into(), bridge_script()]),
        Some(SshWslHop::WindowsInterop(w)) => vec![w.exe.clone(), crate::interop::HUB_BRIDGE_COMMAND.into()],
        _ => return ssh_bridge_remote(),
    };
    hird_transport::ssh::remote_exec(&args)
}

/// How long the service install waits for `hirdd` to place the moved hub's files, in seconds.
pub const PLACED_WAIT_SECS: u32 = 120;

/// Whether this process runs inside WSL: `WSL_DISTRO_NAME` is set, or the kernel has WSL's
/// interop handler (`/proc/sys/fs/binfmt_misc/WSLInterop`).
pub fn running_in_wsl() -> bool {
    in_wsl(std::env::var_os("WSL_DISTRO_NAME"), Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists() || Path::new("/proc/sys/fs/binfmt_misc/WSLInterop-late").exists())
}

/// [`running_in_wsl`] from its two facts (testable).
pub fn in_wsl(distro_name: Option<std::ffi::OsString>, interop_marker: bool) -> bool {
    cfg!(target_os = "linux") && (distro_name.is_some_and(|d| !d.is_empty()) || interop_marker)
}

/// A Windows path as WSL mounts it (`C:\Users\me\hird.exe` → `/mnt/c/Users/me/hird.exe`;
/// WSL's default `automount.root`). `None`: not a drive path.
pub fn windows_to_wsl_path(path: &str) -> Option<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut chars = path.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str().strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/')) {
        return None;
    }
    Some(format!("/mnt/{}{}", drive.to_ascii_lowercase(), rest.replace('\\', "/")))
}

/// The name of the release asset of the Linux hub for `arch`.
pub fn hub_asset_name(arch: &str) -> String {
    format!("hird-hub-linux-{arch}")
}

/// Architectures a Linux hub is published for.
pub const HUB_ARCHES: &[&str] = &["x86_64"];

/// `extra` field of a target the new hub cannot reach (P410): why, for the user.
pub const UNREACHABLE_FIELD: &str = "movedUnreachable";
const MOVED_TO_FIELD: &str = "movedTo";
/// `extra` field of an SSH target that used the user's own key or agent (P410): it needs a
/// sign-in on the new hub.
pub const SIGN_IN_FIELD: &str = "signInAgain";

/// A file of HIRD's that moves with the hub, beside `hub.json` and the stores: HIRD's own SSH
/// key for a server (invariant 12: only the keys HIRD generated), and its confirmed host keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedFile {
    /// Where it is on this computer.
    pub path: PathBuf,
    /// Its name in the staging directory on the new machine (`data/ssh/...`).
    pub name: String,
}

/// Where the hub goes, for [`rewrite_settings`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination<'a> {
    /// Another computer. Native targets use the separately verified routes.
    Remote,
    /// One of this PC's WSL distros; this PC's `hird.exe` as the distro sees it.
    IntoWsl { interop_exe: &'a str },
    /// This PC's Windows (a `windowsInterop` target, or a Windows target with HIRD installed).
    /// `from_wsl`: this hub runs in that PC's WSL distro, which its new hub reaches as `wsl`.
    ToWindows { from_wsl: Option<&'a WslTransport> },
}

/// The new hub's settings (P410), and HIRD's own files to copy with them.
///
/// - `dest` becomes the new hub's local target, with the same id (its threads keep their keys).
/// - [`Destination::IntoWsl`]: the other WSL targets stay as they are (`wsl.exe` runs from
///   inside WSL), and this PC's local target becomes [`TargetTransport::WindowsInterop`]
///   (`hird.exe local-daemon`, through interop).
/// - [`Destination::ToWindows`]: WSL targets stay, this hub's own local target becomes the
///   `wsl` target of its distro (when this hub runs in WSL; else it is unreachable).
/// - Other SSH targets stay. One HIRD set up with its own key (and the key is here) keeps it:
///   the key is copied. One that used the user's own key or agent is marked
///   [`SIGN_IN_FIELD`]; the user's keys are never copied.
/// - Confirmed route failures retain their original target and the error in [`UNREACHABLE_FIELD`].
/// - `hubId` and `clientId` are kept; attaching over Tailscale is turned on (every client is
///   remote now).
pub(crate) fn rewrite_settings(settings: &Settings, dest: &TargetId, destination_host: &str, ssh_dir: Option<&Path>, to: &Destination<'_>, routes: &crate::transfer_routes::Routes) -> (Settings, Vec<MovedFile>) {
    use crate::transfer_routes::{RETURN_TRANSPORT, files as jump_files};
    let mut jumps = std::collections::BTreeSet::new();
    let interop_exe = match to {
        Destination::IntoWsl { interop_exe } => Some(*interop_exe),
        _ => None,
    };
    let to_windows = matches!(to, Destination::ToWindows { .. });
    let mut out = settings.clone();
    let mut files = Vec::new();
    for t in &mut out.targets {
        let is_destination = &t.id == dest;
        if is_destination {
            if matches!(t.transport, TargetTransport::Ssh(_) | TargetTransport::Wsl(_)) {
                t.extra.insert(RETURN_TRANSPORT.into(), serde_json::to_value(&t.transport).expect("transport serializes"));
            }
            t.extra.remove(SIGN_IN_FIELD);
            t.extra.remove(UNREACHABLE_FIELD);
            t.extra.remove(MOVED_TO_FIELD);
        } else if let Some(result) = routes.get(&t.id) {
            match result {
                Ok(transport) => {
                    t.transport.clone_from(transport);
                    t.extra.remove(SIGN_IN_FIELD);
                    t.extra.remove(UNREACHABLE_FIELD);
                    t.extra.remove(MOVED_TO_FIELD);
                }
                Err(reason) => {
                    t.enabled = false;
                    t.extra.insert(UNREACHABLE_FIELD.into(), Value::String(reason.clone()));
                    t.extra.insert(MOVED_TO_FIELD.into(), Value::String(destination_host.into()));
                    continue;
                }
            }
        }
        match &t.transport {
            TargetTransport::Ssh(s) if let Some(via) = &s.via => {
                if jumps.insert(via.identity.clone()) && let Some(dir) = ssh_dir {
                    files.extend(jump_files(dir, &via.identity).filter(|f| f.path.is_file()));
                }
            }
            TargetTransport::Ssh(s) => {
                let ident = crate::ssh::Ident::from_transport(s);
                let own = settings.ssh.iter().find(|e| crate::ssh::Ident::from_params(&e.conn) == ident).is_some_and(|e| e.record.kind == SshRecordKind::InstalledByHird);
                let key = ssh_dir.map(|d| d.join("keys").join(ident.slug()).join("id_ed25519"));
                match key.filter(|k| own && k.is_file()) {
                    Some(key) => {
                        let name = format!("data/ssh/keys/{}/id_ed25519", ident.slug());
                        let public = key.with_extension("pub");
                        if public.is_file() {
                            files.push(MovedFile { path: public, name: format!("{name}.pub") });
                        }
                        files.push(MovedFile { path: key, name });
                    }
                    None if !is_destination => {
                        t.extra.insert(SIGN_IN_FIELD.into(), Value::String("Sign in again on the new hub: HIRD never copies your own SSH keys.".into()));
                    }
                    None => {}
                }
            }
            _ if is_destination || routes.contains_key(&t.id) => {}
            TargetTransport::Wsl(_) | TargetTransport::WindowsInterop(_) if interop_exe.is_some() => {}
            TargetTransport::Local(_) if let Some(exe) = interop_exe => {
                t.transport = TargetTransport::WindowsInterop(WindowsInteropTransport { exe: exe.to_owned() });
            }
            TargetTransport::Wsl(_) if to_windows => {}
            TargetTransport::Local(_) if let Destination::ToWindows { from_wsl: Some(wsl) } = to => {
                t.transport = TargetTransport::Wsl((*wsl).clone());
            }
            TargetTransport::Wsl(_) | TargetTransport::Local(_) | TargetTransport::WindowsInterop(_) if t.enabled => {
                t.enabled = false;
                t.extra.insert(UNREACHABLE_FIELD.into(), Value::String("This target needs a hub on its own PC.".into()));
                t.extra.insert(MOVED_TO_FIELD.into(), Value::String(destination_host.into()));
            }
            _ => {}
        }
        if is_destination {
            t.transport = TargetTransport::Local(LocalTransport {});
        }
    }
    // HIRD's key for every server it set up goes too, whether or not a target uses it now: a
    // record without its key would block setting that server up again on the new hub.
    if let Some(dir) = ssh_dir {
        for entry in settings.ssh.iter().filter(|e| e.record.kind == SshRecordKind::InstalledByHird) {
            let slug = crate::ssh::Ident::from_params(&entry.conn).slug();
            let key = dir.join("keys").join(&slug).join("id_ed25519");
            if key.is_file() {
                let name = format!("data/ssh/keys/{slug}/id_ed25519");
                let public = key.with_extension("pub");
                if public.is_file() {
                    files.push(MovedFile { path: public, name: format!("{name}.pub") });
                }
                files.push(MovedFile { path: key, name });
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    files.retain(|file| seen.insert(file.name.clone()));
    if let Some(known) = ssh_dir.map(|d| d.join("known_hosts")).filter(|k| k.is_file()) {
        files.push(MovedFile { path: known, name: "data/ssh/known_hosts".into() });
    }
    // This PC's Windows target is no longer the new hub's `local` (P429).
    out.name_windows_target();
    out.hub.tailscale_attach = true;
    (out, files)
}

/// The hub's tailnet secrets, when it has any: a move carries them as it carries HIRD's own SSH
/// keys (docs/decisions/tailnet-hub-secret.md: interim, until the move wizard enrols the new hub
/// on each target with a fresh secret). User-only on both ends.
pub(crate) fn tailnet_secret_file(data_dir: &Path) -> Option<MovedFile> {
    let store = crate::tailnet_secrets::SecretStore::new(data_dir);
    store.path().is_file().then(|| MovedFile { path: store.path().to_owned(), name: format!("data/{}", crate::tailnet_secrets::FILE) })
}

/// Copy a SQLite store, including committed WAL content, without writing to the source.
pub fn snapshot_file(src: &Path, dest: &Path) -> Result<(), String> {
    use rusqlite::OpenFlags;
    let conn = rusqlite::Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("cannot open {}: {e}", src.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    vacuum_into(&conn, dest)
}

/// A consistent copy of an open SQLite database into `dest`, as used for hub transfer.
pub(crate) fn vacuum_into(conn: &rusqlite::Connection, dest: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(dest);
    let text = dest.to_str().ok_or("the staging path is not valid text")?;
    conn.execute("VACUUM INTO ?1", [text]).map(|_| ()).map_err(|e| format!("cannot copy into {}: {e}", dest.display()))
}

/// Whether an operation id can name a staging directory on the new machine (`hirdd` takes
/// only these).
pub fn op_id_ok(op: &str) -> bool {
    !op.is_empty() && op.len() <= 128 && op.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{SshConnParams, SshRecord, SshRecordEntry};
    use crate::settings::TargetDef;
    use hird_protocol::TargetName;

    fn def(id: &str, transport: TargetTransport) -> TargetDef {
        TargetDef { id: TargetId::new(id), name: TargetName::new(id), transport, enabled: true, default_tier: None, extra: Default::default() }
    }

    fn ssh(host: &str) -> TargetTransport {
        serde_json::from_value(serde_json::json!({ "kind": "ssh", "host": host })).unwrap()
    }

    #[test]
    fn the_new_hub_gets_the_destination_as_local_and_only_hirds_own_keys() {
        let dir = tempfile::tempdir().unwrap();
        let ssh_dir = dir.path().join("ssh");
        let mut settings = Settings::first_run(false, true);
        settings.hub_id = Some("h1".into());
        settings.targets = vec![
            def("local", TargetTransport::Local(LocalTransport {})),
            def("wsl", serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Ubuntu" })).unwrap()),
            def("x", ssh("box")),
            def("own", ssh("own-key")),
            def("user", ssh("user-key")),
        ];
        for host in ["own-key", "user-key"] {
            settings.ssh.push(SshRecordEntry {
                conn: serde_json::from_value::<SshConnParams>(serde_json::json!({ "host": host })).unwrap(),
                record: SshRecord { kind: if host == "own-key" { SshRecordKind::InstalledByHird } else { SshRecordKind::AlreadyInPlace }, line: None, comment: None, at_ms: 0, tailnet: None },
            });
        }
        let ident = crate::ssh::Ident::from_transport(match &settings.targets[3].transport { TargetTransport::Ssh(s) => s, _ => unreachable!() });
        let key_dir = ssh_dir.join("keys").join(ident.slug());
        std::fs::create_dir_all(&key_dir).unwrap();
        std::fs::write(key_dir.join("id_ed25519"), "private").unwrap();
        std::fs::write(key_dir.join("id_ed25519.pub"), "public").unwrap();
        std::fs::write(ssh_dir.join("known_hosts"), "hosts").unwrap();

        let (new, files) = rewrite_settings(&settings, &TargetId::new("x"), "my-pc", Some(&ssh_dir), &Destination::Remote, &Default::default());
        assert_eq!(new.hub_id.as_deref(), Some("h1"));
        assert!(new.hub.tailscale_attach);
        let t = |id: &str| new.targets.iter().find(|t| t.id.as_str() == id).unwrap();
        assert!(matches!(t("x").transport, TargetTransport::Local(_)));
        assert!(t("x").enabled);
        for id in ["local", "wsl"] {
            assert!(!t(id).enabled, "{id}");
            assert_eq!(t(id).extra[UNREACHABLE_FIELD], "This target needs a hub on its own PC.");
            assert_eq!(t(id).extra[MOVED_TO_FIELD], "my-pc");
        }
        assert!(t("own").enabled && !t("own").extra.contains_key(SIGN_IN_FIELD));
        assert!(t("user").enabled && t("user").extra.contains_key(SIGN_IN_FIELD));
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        let slug = ident.slug();
        assert_eq!(names, [format!("data/ssh/keys/{slug}/id_ed25519.pub"), format!("data/ssh/keys/{slug}/id_ed25519"), "data/ssh/known_hosts".into()]);
    }

    #[test]
    fn a_move_carries_the_tailnet_secrets_only_when_there_are_some() {
        let dir = tempfile::tempdir().unwrap();
        assert!(tailnet_secret_file(dir.path()).is_none());
        let store = crate::tailnet_secrets::SecretStore::new(dir.path());
        store.put("nBox", &hird_transport::tailnet::TailnetSecret::from_bytes([9; 32])).unwrap();
        let file = tailnet_secret_file(dir.path()).expect("the secrets go");
        assert_eq!(file.name, "data/tailnet/secrets.json");
        assert_eq!(file.path, store.path());
    }

    #[test]
    fn the_new_hub_gets_hirds_keys_for_servers_no_target_uses() {
        let dir = tempfile::tempdir().unwrap();
        let ssh_dir = dir.path().join("ssh");
        let mut settings = Settings::first_run(false, true);
        settings.targets = vec![def("here", TargetTransport::Local(LocalTransport {})), def("x", ssh("box"))];
        let conn: SshConnParams = serde_json::from_value(serde_json::json!({ "host": "100.64.0.9", "user": "me" })).unwrap();
        settings.ssh.push(SshRecordEntry { conn: conn.clone(), record: SshRecord { kind: SshRecordKind::InstalledByHird, line: None, comment: None, at_ms: 0, tailnet: None } });
        let slug = crate::ssh::Ident::from_params(&conn).slug();
        let key_dir = ssh_dir.join("keys").join(&slug);
        std::fs::create_dir_all(&key_dir).unwrap();
        std::fs::write(key_dir.join("id_ed25519"), "private").unwrap();

        let (_, files) = rewrite_settings(&settings, &TargetId::new("x"), "my-pc", Some(&ssh_dir), &Destination::Remote, &Default::default());
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, [format!("data/ssh/keys/{slug}/id_ed25519")]);
    }

    #[test]
    fn remote_move_keeps_windows_and_both_distros_and_can_restore_native_routes() {
        use crate::transfer_routes::{PreparedJump, jump_routes, native_routes, wsl_targets};
        use hird_protocol::attach::{SshWslHop, WslTransport};

        let mut settings = Settings::first_run(false, true);
        let windows = TargetId::new("windows");
        let ubuntu = TargetId::new("ubuntu");
        let debian = TargetId::new("debian");
        let arch = TargetId::new("arch");
        let debian_wsl = WslTransport { distro: "Debian".into(), user: Some("worker".into()) };
        settings.targets = vec![
            def("windows", TargetTransport::Local(LocalTransport {})),
            def("ubuntu", TargetTransport::Wsl(WslTransport { distro: "Ubuntu".into(), user: None })),
            def("debian", TargetTransport::Wsl(debian_wsl.clone())),
            def("arch", ssh("arch")),
        ];
        let host = "100.64.8.4".parse().unwrap();
        let jump = PreparedJump { distro: "Ubuntu".into(), user: "dev".into(), default_user: true, addresses: vec![host] };
        let exe = "/mnt/c/Program Files/HIRD/hird.exe";
        let routes = jump_routes(&wsl_targets(&settings, Some(exe), None), &jump, "jump-test", host);
        let (moved, _) = rewrite_settings(&settings, &arch, "old-pc", None, &Destination::Remote, &routes);
        assert_eq!(moved.targets.iter().map(|t| &t.id).collect::<Vec<_>>(), [&windows, &ubuntu, &debian, &arch]);
        assert!(moved.targets.iter().all(|t| t.enabled && !t.extra.contains_key(UNREACHABLE_FIELD)));
        assert!(matches!(moved.target(&arch).unwrap().transport, TargetTransport::Local(_)));
        for (target, expected) in [
            (&ubuntu, SshWslHop::Direct),
            (&debian, SshWslHop::WslExec(debian_wsl.clone())),
            (&windows, SshWslHop::WindowsInterop(WindowsInteropTransport { exe: exe.into() })),
        ] {
            let TargetTransport::Ssh(ssh) = &moved.target(target).unwrap().transport else { panic!("missing SSH route") };
            assert_eq!(ssh.host, "100.64.8.4");
            assert_eq!(ssh.user.as_deref(), Some("dev"));
            assert_eq!(ssh.via.as_ref().unwrap().hop, expected);
        }
        let returned = native_routes(&moved, &moved.target(&windows).unwrap().transport);
        assert_eq!(returned[&debian], Ok(TargetTransport::Wsl(debian_wsl)));
        assert_eq!(returned[&ubuntu], Ok(TargetTransport::Wsl(WslTransport { distro: "Ubuntu".into(), user: Some("dev".into()) })));
    }

    #[test]
    fn into_this_pcs_wsl_the_other_distros_and_windows_stay_reachable() {
        let mut settings = Settings::first_run(false, true);
        settings.targets = vec![
            def("local", TargetTransport::Local(LocalTransport {})),
            def("ubuntu", serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Ubuntu" })).unwrap()),
            def("debian", serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Debian", "user": "dev" })).unwrap()),
            def("box", ssh("box")),
        ];
        let exe = "/mnt/c/Users/me/AppData/Local/Programs/HIRD/hird.exe";
        let (new, files) = rewrite_settings(&settings, &TargetId::new("ubuntu"), "my-pc", None, &Destination::IntoWsl { interop_exe: exe }, &Default::default());
        let t = |id: &str| new.targets.iter().find(|t| t.id.as_str() == id).unwrap();
        assert!(matches!(t("ubuntu").transport, TargetTransport::Local(_)), "the destination is the new hub's own");
        assert_eq!(t("local").transport, TargetTransport::WindowsInterop(WindowsInteropTransport { exe: exe.into() }));
        assert_eq!(t("local").name.as_str(), crate::settings::WINDOWS_TARGET_NAME, "named for what it is now");
        assert_eq!(t("debian").transport, settings.targets[2].transport, "wsl.exe works from inside WSL");
        for id in ["local", "ubuntu", "debian", "box"] {
            assert!(t(id).enabled, "{id}");
            assert!(!t(id).extra.contains_key(UNREACHABLE_FIELD), "{id}");
        }
        assert!(t("box").extra.contains_key(SIGN_IN_FIELD), "SSH is unchanged: no key of HIRD's here");
        assert!(files.is_empty());
        assert!(new.hub.tailscale_attach);
    }

    #[test]
    fn back_to_this_pcs_windows_the_distro_becomes_a_wsl_target_again() {
        let mut settings = Settings::first_run(false, true);
        settings.targets = vec![
            def("ubuntu", TargetTransport::Local(LocalTransport {})),
            def("windows", TargetTransport::WindowsInterop(WindowsInteropTransport { exe: "/mnt/c/HIRD/hird.exe".into() })),
            def("debian", serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Debian" })).unwrap()),
            def("box", ssh("box")),
        ];
        let (new, _) = rewrite_settings(&settings, &TargetId::new("windows"), "my-pc", None, &Destination::ToWindows { from_wsl: Some(&WslTransport { distro: "Ubuntu".into(), user: None }) }, &Default::default());
        let t = |id: &str| new.targets.iter().find(|t| t.id.as_str() == id).unwrap();
        assert!(matches!(t("windows").transport, TargetTransport::Local(_)), "Windows is the new hub's own");
        assert_eq!(t("ubuntu").transport, TargetTransport::Wsl(hird_protocol::attach::WslTransport { distro: "Ubuntu".into(), user: None }));
        assert_eq!(t("debian").transport, settings.targets[2].transport);
        for id in ["ubuntu", "windows", "debian", "box"] {
            assert!(t(id).enabled && !t(id).extra.contains_key(UNREACHABLE_FIELD), "{id}");
        }
        // From an SSH server: its own local target is not reachable from Windows.
        let (new, _) = rewrite_settings(&settings, &TargetId::new("windows"), "box", None, &Destination::ToWindows { from_wsl: None }, &Default::default());
        assert!(!new.targets[0].enabled && new.targets[0].extra.contains_key(UNREACHABLE_FIELD));
    }

    #[test]
    fn the_pcs_window_reaches_a_moved_hub_through_its_bridge() {
        let script = bridge_script();
        assert!(script.ends_with(r#"exec "$d/bin/hird" hub-bridge"#), "{script}");
        assert_eq!(wsl_bridge_argv("Ubuntu", Some("dev"))[..7], ["-d", "Ubuntu", "-u", "dev", "--exec", "sh", "-c"]);
        assert_eq!(wsl_bridge_argv("Ubuntu", None).last().unwrap(), &wsl_bridge_script());
        // Over ssh the remote shell gets one string; the script survives its quoting.
        let remote = ssh_bridge_remote();
        let out = std::process::Command::new("sh").arg("-c").arg(remote.replace(r#"exec "$d/bin/hird" hub-bridge"#, r#"echo "$d""#)).env("HIRD_DATA_DIR", "/x y").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "/x y");
        let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {}", remote.strip_prefix("exec sh -c ").unwrap())).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), script, "single-quoted whole");
    }

    fn service_probe() -> hird_protocol::HubHostWslService {
        hird_protocol::HubHostWslService {
            systemd: true,
            user: "me".into(),
            uid: 1000,
            data_dir: "/home/me/.local/share/hird".into(),
            environment: vec![
                "HOME=/home/me".into(),
                "HIRD_RUNTIME_DIR=/run/user/1000/hird".into(),
                "PATH=/usr/bin:/mnt/c/Program Files/x%y".into(),
                "LD_PRELOAD=/evil.so".into(),
            ],
        }
    }

    #[test]
    fn the_hubs_system_unit_runs_it_as_the_user_at_every_boot() {
        let unit = system_unit(&service_probe()).unwrap();
        assert!(unit.contains("[Service]\nType=exec\nKillMode=process\n"));
        let lines: Vec<&str> = unit.lines().collect();
        for want in [
            "User=me",
            "Wants=user-runtime-dir@1000.service",
            r#"Environment="HIRD_RUNTIME_DIR=/run/user/1000/hird""#,
            r#"Environment="PATH=/usr/bin:/mnt/c/Program Files/x%%y""#,
            r#"ExecStart=:"/home/me/.local/share/hird/bin/hird" hub"#,
            "Restart=on-failure",
            "WantedBy=multi-user.target",
        ] {
            assert!(lines.contains(&want), "{want} in\n{unit}");
        }
        assert!(!unit.contains("LD_PRELOAD"), "only the profile's own variables");
        assert!(unit.ends_with('\n'));
        assert_eq!(unit_value("a\"b\\c\nd"), r#""a\"b\\c\x0ad""#);
        for bad in ["", "root\nExecStartPre=/x", "-x", "a b"] {
            let mut p = service_probe();
            p.user = bad.into();
            assert!(system_unit(&p).is_err(), "{bad:?}");
        }
        let mut p = service_probe();
        p.data_dir = "relative".into();
        assert!(system_unit(&p).is_err());
    }

    #[test]
    fn the_service_is_installed_and_removed_as_root_through_wsl() {
        let service = WslService { distro: "Ubuntu".into(), data_dir: "/home/me/.local/share/hird".into(), unit: "[Unit]\n".into(), op: OpId::new("op-1") };
        let argv = wsl_service_install_argv(&service);
        assert_eq!(&argv[..7], ["-d", "Ubuntu", "-u", "root", "--exec", "sh", "-c"]);
        assert_eq!(&argv[8..], ["sh", "[Unit]\n", "/home/me/.local/share/hird", "op-1", SYSTEM_UNIT_DIR, ""]);
        let valid = WslService { unit: "User=me\n".into(), ..service.clone() };
        assert!(wsl_service_install_argv(&valid).last().unwrap().contains("User=me"));
        let remove = wsl_service_remove_argv("Ubuntu");
        assert_eq!(&remove[..7], ["-d", "Ubuntu", "-u", "root", "--exec", "sh", "-c"]);
        assert_eq!(&remove[8..], ["sh", SYSTEM_UNIT_DIR]);

        let args = wsl_install_args(&service, Path::new("/tmp/u.service"));
        assert_eq!(args[0], WSL_HUB_COMMAND);
        assert_eq!(
            parse_wsl_hub_args(&args[1..]).unwrap(),
            WslHubCommand::Install { distro: "Ubuntu".into(), data_dir: service.data_dir, unit_file: "/tmp/u.service".into(), op: OpId::new("op-1") }
        );
        let s = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(parse_wsl_hub_args(&s(&["remove", "--distro", "Ubuntu"])).unwrap(), WslHubCommand::Remove { distro: "Ubuntu".into() });
        // The keeper's login entry from before P416 does nothing now.
        assert_eq!(parse_wsl_hub_args(&s(&["--distro", "Ubuntu", "--user", "dev"])).unwrap(), WslHubCommand::Legacy);
        for bad in [&[][..], &["install", "--distro", "U"][..], &["remove"][..], &["remove", "--distro", "U", "--after-transfer", "x"][..], &["install", "--distro", "U", "--data-dir", "/d", "--unit-file", "/f", "--after-transfer", "../x"][..]] {
            assert!(parse_wsl_hub_args(&s(bad)).is_err(), "{bad:?}");
        }
    }

    /// Runs a root script with a fake `systemctl` on `PATH` (never the real one).
    #[cfg(unix)]
    fn run_script(script: &str, args: &[&str], bin: &Path) -> (bool, String) {
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let out = std::process::Command::new("sh").arg("-c").arg(script).arg("sh").args(args).env("PATH", path).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    #[cfg(unix)]
    fn fake_systemctl(bin: &Path, log: &Path, active: bool) {
        std::fs::create_dir_all(bin).unwrap();
        let fake = bin.join("systemctl");
        let code = if active { 0 } else { 3 };
        hird_executable::write_script(&fake, format!("#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1\" in is-active) exit {code};; show) printf 'LoadState=loaded\\nKillMode=process\\nExecStartPre=hird-hub-guard\\nOnFailure=hird-hub-rollback.service\\n';; esac\nexit 0\n", log.display()), 0o755).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_install_script_waits_for_placed_then_enables_the_service() {
        let dir = tempfile::tempdir().unwrap();
        let (data, units, bin, log) = (dir.path().join("data"), dir.path().join("units"), dir.path().join("bin"), dir.path().join("log"));
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::create_dir_all(&units).unwrap();
        fake_systemctl(&bin, &log, false);
        let hird = data.join("bin/hird");
        hird_executable::write_script(&hird, "#!/bin/sh\n", 0o700).unwrap();
        let (d, u) = (data.to_str().unwrap(), units.to_str().unwrap());

        std::fs::write(data.join("transfer-bad.result"), r#"{"opId":"bad","status":"failed","message":"disk full"}"#).unwrap();
        let (ok, err) = run_script(&install_script(), &["[Unit]\n", d, "bad", u], &bin);
        assert!(!ok && err.contains("disk full"), "{err}");
        assert!(!units.join(SERVICE_UNIT).exists() && !log.exists(), "nothing installed");

        std::fs::write(data.join("transfer-ok.result"), r#"{ "opId": "ok", "status": "placed" }"#).unwrap();
        let (ok, err) = run_script(&install_script(), &["[Unit]\nUser=me\n", d, "ok", u], &bin);
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(units.join(SERVICE_UNIT)).unwrap(), "[Unit]\nUser=me\n");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("daemon-reload\nshow -p LoadState -p KillMode {SERVICE_UNIT}\nenable --now {SERVICE_UNIT}\n"));

        // Remove: disabled and stopped, the unit gone; nothing to do the second time.
        std::fs::remove_file(&log).unwrap();
        let (ok, err) = run_script(&remove_script(), &[u], &bin);
        assert!(ok, "{err}");
        assert!(!units.join(SERVICE_UNIT).exists());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("show -p LoadState -p KillMode {SERVICE_UNIT}\ndisable --now {SERVICE_UNIT}\ndaemon-reload\nis-active --quiet {SERVICE_UNIT}\n"));
        let (ok, _) = run_script(&remove_script(), &[u], &bin);
        assert!(ok);
        // A hub service that still runs afterwards is a failure.
        fake_systemctl(&bin, &log, true);
        let (ok, err) = run_script(&remove_script(), &[u], &bin);
        assert!(!ok && err.contains("still runs"), "{err}");
    }

    #[test]
    fn an_update_stops_restarts_and_refreshes_the_hub_through_wsl() {
        let stop = wsl_service_stop_argv("Ubuntu");
        assert_eq!(&stop[..7], ["-d", "Ubuntu", "-u", "root", "--exec", "sh", "-c"]);
        assert_eq!(&stop[7..], [stop_script(), "sh".into()]);
        let restart = wsl_service_restart_argv("Ubuntu");
        assert_eq!(&restart[..7], ["-d", "Ubuntu", "-u", "root", "--exec", "sh", "-c"]);
        assert_eq!(restart[7], restart_script());
        // The binary is placed as the bridge's user, never as root.
        let place = wsl_place_hub_argv("Ubuntu", Some("dev"), "ab12", 42);
        assert_eq!(&place[..7], ["-d", "Ubuntu", "-u", "dev", "--exec", "sh", "-c"]);
        assert_eq!(&place[7..], [place_hub_script(), "sh".into(), "ab12".into(), "42".into()]);
        let place = wsl_place_hub_argv("Ubuntu", None, "ab12", 42);
        assert_eq!(&place[..5], ["-d", "Ubuntu", "--exec", "sh", "-c"]);
        assert!(!place.contains(&"root".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn the_stop_and_restart_scripts_check_the_service_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, log) = (dir.path().join("bin"), dir.path().join("log"));
        let legacy_unit = r#"User=dev-user$
ExecStart=:"/home/me/a b/bin/hird" hub
"#;
        std::fs::write(dir.path().join(SERVICE_UNIT), legacy_unit).unwrap();
        let stop = stop_script_in(dir.path().to_str().unwrap());
        fake_systemctl(&bin, &log, false);
        let (ok, err) = run_script(&stop, &[], &bin);
        assert!(ok, "{err}");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.ends_with(&format!("stop {SERVICE_UNIT}\nis-active --quiet {SERVICE_UNIT}\n")));
        let rollback = std::fs::read_to_string(dir.path().join(ROLLBACK_UNIT)).unwrap();
        assert!(rollback.contains("User=dev-user$\n") && rollback.contains(r#""/home/me/a b/bin/hird-hub-guard""#), "{rollback}");
        let dropin = std::fs::read_to_string(dir.path().join(format!("{SERVICE_UNIT}.d/{GUARD_DROP_IN}"))).unwrap();
        assert!(dropin.contains(r#""/home/me/a b/bin/hird-hub-guard""#), "{dropin}");
        // Still running afterwards: a failure, so the installer is not run.
        fake_systemctl(&bin, &log, true);
        let (ok, err) = run_script(&stop, &[], &bin);
        assert!(!ok && err.contains("still runs"), "{err}");
        std::fs::remove_file(&log).unwrap();
        let (ok, err) = run_script(&restart_script(), &[], &bin);
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("show -p LoadState -p KillMode {SERVICE_UNIT}\nrestart {SERVICE_UNIT}\nis-active --quiet {SERVICE_UNIT}\n"));
        fake_systemctl(&bin, &log, false);
        let (ok, err) = run_script(&restart_script(), &[], &bin);
        assert!(!ok && err.contains("did not start"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn migration_reloads_without_stopping_and_checks_the_effective_kill_mode() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let fake = bin.join("systemctl");
        hird_executable::write_script(&fake, r#"#!/bin/sh
dir=$(dirname "$(dirname "$0")")
[ "$1" = --user ] || exit 1
shift
case "$*" in
  'show -p LoadState -p KillMode hird-hub.service')
    printf 'LoadState=%s\nKillMode=%s\n' "$(cat "$dir/state")" "$(cat "$dir/mode")" ;;
  daemon-reload)
    [ -f "$dir/hird-hub.service.d/90-hird-keep-agents.conf" ] || exit 1
    printf reload >> "$dir/log"
    if [ ! -f "$dir/conflict" ]; then printf process > "$dir/mode"; fi ;;
  'show -p KillMode --value hird-hub.service') cat "$dir/mode" ;;
  *) exit 1 ;;
esac
"#, 0o700).unwrap();

        let state = dir.path().join("state");
        let mode = dir.path().join("mode");
        let log = dir.path().join("log");
        let override_file = dir.path().join("hird-hub.service.d/90-hird-keep-agents.conf");
        let migrate = || run_script(&migrate_service_script(), &[dir.path().to_str().unwrap(), "--user"], &bin);
        std::fs::write(&mode, "control-group").unwrap();
        std::fs::write(&state, "not-found").unwrap();
        assert!(migrate().0);
        assert!(!override_file.exists());

        std::fs::write(&state, "loaded").unwrap();
        assert!(migrate().0);
        assert_eq!(std::fs::read_to_string(&override_file).unwrap(), "[Service]\nKillMode=process\n");
        assert!(migrate().0);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "reload", "migration is idempotent");

        std::fs::write(dir.path().join("conflict"), "").unwrap();
        std::fs::write(&mode, "mixed").unwrap();
        let (ok, err) = migrate();
        assert!(!ok && err.contains("effective: mixed"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn the_new_hub_replaces_the_old_one_only_when_it_is_whole_and_runs() {
        use sha2::Digest as _;
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let hird = data.join("bin/hird");
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::write(&hird, "old").unwrap();
        let place = |bytes: &[u8], sha: &str, size: usize| {
            let mut child = std::process::Command::new("sh")
                .arg("-c").arg(place_hub_script()).arg("sh").arg(sha).arg(size.to_string())
                .env("HIRD_DATA_DIR", &data)
                .stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
                .spawn().unwrap();
            child.stdin.take().unwrap().write_all(bytes).unwrap();
            let out = child.wait_with_output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
        };
        let sha = |b: &[u8]| sha2::Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let new: &[u8] = b"#!/bin/sh\nexit 0\n";
        let broken: &[u8] = b"#!/bin/sh\nexit 1\n";
        for (bytes, claimed, size, why) in [
            (new, sha(b"other"), new.len(), "SHA-256"),
            (new, sha(new), new.len() + 1, "bytes"),
            (broken, sha(broken), broken.len(), "does not run"),
        ] {
            let (ok, err) = place(bytes, &claimed, size);
            assert!(!ok && err.contains(why), "{why}: {err}");
            assert_eq!(std::fs::read(&hird).unwrap(), b"old", "{why}: the old hub stays");
            assert!(!data.join("bin/hird.new").exists(), "{why}: nothing left over");
        }
        let (ok, err) = place(new, &sha(new), new.len());
        assert!(ok, "{err}");
        assert_eq!(std::fs::read(&hird).unwrap(), new);
        assert_eq!(std::fs::metadata(&hird).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(!data.join("bin/hird.new").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_wsl_bridge_says_how_the_service_is_when_the_hub_does_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let (data, bin, log) = (dir.path().join("data"), dir.path().join("bin"), dir.path().join("log"));
        std::fs::create_dir_all(data.join("bin")).unwrap();
        fake_systemctl(&bin, &log, false);
        let hird = data.join("bin/hird");
        hird_executable::write_script(&hird, "#!/bin/sh\necho 'hird hub-bridge: no hub' >&2\nexit 1\n", 0o700).unwrap();
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let out = std::process::Command::new("sh").arg("-c").arg(wsl_bridge_script()).env("PATH", path).env("HIRD_DATA_DIR", &data).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(&format!("{SERVICE_UNIT} is")), "{err}");
        assert!(out.stdout.is_empty(), "standard output is the attach stream");
        // Enabled (the fake says so) and not active: a start is tried, without asking.
        assert!(std::fs::read_to_string(&log).unwrap().contains(&format!("start --no-block --no-ask-password {SERVICE_UNIT}")));
    }

    #[test]
    fn windows_paths_as_wsl_mounts_them() {
        assert_eq!(windows_to_wsl_path(r"C:\Users\me\AppData\Local\Programs\HIRD\hird.exe").as_deref(), Some("/mnt/c/Users/me/AppData/Local/Programs/HIRD/hird.exe"));
        assert_eq!(windows_to_wsl_path(r"\\?\D:\HIRD\hird.exe").as_deref(), Some("/mnt/d/HIRD/hird.exe"));
        for bad in [r"\\server\share\hird.exe", "/usr/bin/hird", "hird.exe", "C:hird.exe"] {
            assert_eq!(windows_to_wsl_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn wsl_is_told_by_its_distro_name_or_interop() {
        let linux = cfg!(target_os = "linux");
        assert_eq!(in_wsl(Some("Ubuntu".into()), false), linux);
        assert_eq!(in_wsl(None, true), linux);
        assert!(!in_wsl(None, false));
        assert!(!in_wsl(Some("".into()), false));
    }

    #[test]
    fn op_ids_name_a_directory() {
        assert!(op_id_ok("op-1_A"));
        for bad in ["", "a/b", "..", "a b", &"x".repeat(129)] {
            assert!(!op_id_ok(bad), "{bad}");
        }
    }
}
