//! Enrolling a target in the tailnet transport (docs/decisions/tailnet-transport.md): the hub,
//! over a connection it already has (a live target connection, or the short add session), asks
//! `hirdd` to serve it over Tailscale from now on.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::OpId;
use crate::macros::open_enum;

/// A hub as `~/.hird/hubs.json` records it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetHub {
    /// The hub's Tailscale stable node id (`Self.ID` in `tailscale status --json`).
    pub node: String,
    /// The hub's display name.
    pub name: String,
}

/// The hub in `tailnet/enroll`: as `hubs.json` records it, with the secret the hub generated
/// for this target (docs/decisions/tailnet-hub-secret.md).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetEnrollHub {
    /// The hub's Tailscale stable node id (`Self.ID` in `tailscale status --json`).
    pub node: String,
    /// The hub's display name.
    pub name: String,
    /// 32 bytes from the hub's OS CSPRNG, 64 lowercase hex digits. Kept in `hubs.json` and
    /// proved on every tailnet connection; never logged, shown or recorded in the operation log.
    pub secret: String,
}

impl std::fmt::Debug for TailnetEnrollHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TailnetEnrollHub").field("node", &self.node).field("name", &self.name).field("secret", &"…").finish()
    }
}

/// `tailnet/enroll` params: add this hub to `hubs.json` with its secret (replacing the entry of
/// the same node), then install and start `hirdd listen` as a user service (or make sure it
/// runs). Idempotent for the same hub. A secret method: its frames are never compressed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetEnrollParams {
    pub op_id: OpId,
    pub hub: TailnetEnrollHub,
}

/// What still stands between the target and being reachable over the tailnet. HIRD shows it
/// and changes nothing itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetNeed {
    /// `tailscale` (not installed, not running, or not signed in), `linger` (the service stops
    /// when the user logs out), `service` (the service manager refused).
    pub kind: String,
    /// A sentence for the user.
    pub message: String,
    /// A command the user can run to fix it, when there is one (`sudo loginctl enable-linger u`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// `tailnet/enroll` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetEnrollResult {
    /// This machine's Tailscale stable node id, for the target's `tailnet` transport.
    pub node: String,
    /// This machine's MagicDNS name.
    pub host: String,
    /// `hirdd listen` is running and bound on this machine's Tailscale addresses now.
    pub listening: bool,
    /// Anything still missing. The hub switches to `tailnet` when `listening`; these are warnings.
    #[serde(default)]
    pub needs: Vec<TailnetNeed>,
}

/// `tailnet/release` params: remove this hub from `hubs.json` (the target is being removed from
/// it). The service keeps running for any other hub listed; with none left it is stopped and
/// uninstalled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetReleaseParams {
    pub op_id: OpId,
    /// The hub's stable node id.
    pub node: String,
}

/// `tailnet/release` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetReleaseResult {
    /// The names of the hubs still listed.
    pub remaining: Vec<String>,
    /// The service was stopped and uninstalled (no hub left).
    pub uninstalled: bool,
}

/// `sshKey/remove` params: the key HIRD installed for this user on this machine, removed from
/// the user's `~/.ssh/authorized_keys` over the live connection. `hirdd` removes it only when
/// its own record (`<HIRD home>/ssh/<id>`, written when HIRD installed the key) holds the same
/// key, so it never removes a key HIRD did not install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyRemoveParams {
    pub op_id: OpId,
    /// The public key's base64 blob (the second field of the `authorized_keys` line).
    pub key: String,
    /// HIRD's id for the key: the last `:`-separated part of the line's comment.
    pub id: String,
}

/// `sshKey/remove` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshKeyRemoveResult {
    /// The line was there and is gone now (`false`: it was already gone).
    pub removed: bool,
}

// ── tailnet/probe (docs/design/ssh-to-tailnet-wizard.md, "What the probe asks") ──────────────

/// HIRD's key to look for in the user's `authorized_keys`, as `sshKey/remove` names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeKey {
    /// The public key's base64 blob (the second field of the `authorized_keys` line).
    pub key: String,
}

/// `tailnet/probe` params. Read only: the daemon writes nothing, starts no service and binds
/// nothing beyond a test bind it closes at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeParams {
    /// Also say whether this key is in the user's `authorized_keys`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<TailnetProbeKey>,
}

open_enum! {
    /// Where the machine's own Tailscale stands.
    pub enum TailnetProbeState fallback Unknown {
        /// No `tailscale` command (in WSL: no Linux CLI and `tailscaled` socket of the distro's own).
        Missing = "missing",
        /// Installed, but `tailscaled` does not answer.
        Stopped = "stopped",
        /// Running, not signed in.
        NeedsLogin = "needsLogin",
        /// Signed in and connected.
        Running = "running",
    }
}

/// The machine's own Tailscale node. Inside WSL, only the distro's own (never `tailscale.exe`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeTailscale {
    pub state: TailnetProbeState,
    /// `Self.ID`, when running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The MagicDNS name, without the final dot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The login (`LoginName` of `Self.UserID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// `Self.UserID`, as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// The node carries ACL tags (a tagged node has no user login, and the listener's whois
    /// check would refuse it).
    #[serde(default)]
    pub tagged: bool,
    /// Tailscale's own words when it is not running, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

open_enum! {
    /// What would keep `hirdd listen` running on this machine.
    pub enum TailnetProbeServiceKind fallback Unknown {
        /// A systemd user manager answers (`systemctl --user`).
        Systemd = "systemd",
        /// macOS: a LaunchAgent.
        Launchd = "launchd",
        /// Windows: a start-at-sign-in entry.
        Windows = "windows",
        /// Linux with no systemd user manager that answers.
        NoManager = "none",
    }
}

open_enum! {
    /// Linger of the user (`loginctl show-user`); read only, HIRD never turns it on.
    pub enum TailnetProbeLinger fallback Unrecognized {
        On = "on",
        Off = "off",
        /// `loginctl` could not tell.
        Unknown = "unknown",
    }
}

/// What would keep `hirdd listen` running, and linger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeService {
    pub kind: TailnetProbeServiceKind,
    /// Linux with systemd only; `unknown` when `loginctl` could not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linger: Option<TailnetProbeLinger>,
    /// Why there is no service manager, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

open_enum! {
    /// TCP port 47381 on the addresses the listener would bind (`Self.TailscaleIPs`).
    pub enum TailnetProbePortState fallback Unknown {
        /// A test bind succeeded (and was closed at once).
        Free = "free",
        /// HIRD's own listener holds it.
        Ours = "ours",
        /// Another program on this system holds it.
        Other = "other",
        /// Inside WSL with mirrored networking, held by a program no Linux socket shows: Windows.
        Windows = "windows",
        /// Not checked: there are no addresses to bind (Tailscale not running here).
        NotChecked = "notChecked",
    }
}

/// Port 47381 on this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbePort {
    pub state: TailnetProbePortState,
    /// The program holding it, when the system says (`ss -p`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
}

/// The machine runs inside WSL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeWsl {
    /// `WSL_DISTRO_NAME`.
    pub distro: String,
    /// `wslinfo --networking-mode` (`nat`, `mirrored`), when it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub networking_mode: Option<String>,
    /// The PC's name: `hostname.exe` through interop, else the distro's host name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc_name: Option<String>,
    /// WSL interop is on (`/proc/sys/fs/binfmt_misc/WSLInterop`).
    pub interop: bool,
    /// The distro's own `tailscaled` starts with the distro (`systemctl is-enabled tailscaled`);
    /// absent when it could not be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscaled_at_boot: Option<bool>,
    /// The PC's Windows HIRD can be found through interop, as the listener finds it for the
    /// header target `"windows"` (Windows Setup's `InstallLocation` and its `hird.exe`). Absent
    /// when interop is off or from an older `hirdd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_hird: Option<bool>,
}

open_enum! {
    /// Whether a key is in the user's `authorized_keys`.
    pub enum TailnetProbeKeyState fallback Unrecognized {
        Present = "present",
        Absent = "absent",
        /// `authorized_keys` could not be read.
        Unknown = "unknown",
    }
}

/// `tailnet/probe` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetProbeResult {
    /// `linux`, `macos`, `windows`.
    pub os: String,
    /// This system's host name (in WSL: the distro's).
    pub hostname: String,
    /// The user `hirdd` runs as (in WSL: the Linux user).
    pub user: String,
    pub tailscale: TailnetProbeTailscale,
    pub service: TailnetProbeService,
    pub port: TailnetProbePort,
    /// HIRD's listener is running and bound now.
    pub listening: bool,
    /// The hubs `hubs.json` lists (never their secrets).
    #[serde(default)]
    pub hubs: Vec<TailnetHub>,
    /// Present inside WSL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl: Option<TailnetProbeWsl>,
    /// The asked key in `authorized_keys`; absent when none was asked, `unknown` when the file
    /// could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<TailnetProbeKeyState>,
}
