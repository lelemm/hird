//! `hub/tailnet/*`: tailnet targets from the window (docs/decisions/tailnet-transport.md,
//! docs/02-architecture.md#tailnet). The hub runs every step itself, over connections it owns
//! (invariant 14): **Use Tailscale** on a connected SSH target, **Add machine…** through one
//! short SSH session, and **Remove** of a tailnet target. Each state-changing call carries an
//! operation id; an uncertain outcome is shown, never re-sent (invariant 10).

use serde::{Deserialize, Serialize};

use super::{HubTailnetMachines, TargetEntry};
use crate::OpId;
use crate::types::{TailnetHub, TailnetNeed, TailnetReleaseResult, TargetId, TargetName};

/// `hub/tailnet/machines` result: the hub's own node, and the machines of its Tailscale login
/// that no target uses yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMachinesResult {
    /// The hub's own machine on the tailnet (`Self.ID` and its name). Absent when Tailscale
    /// cannot say: **Use Tailscale** and **Add machine…** are not offered then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<TailnetHub>,
    /// The machines, or why none could be listed.
    pub tailnet: HubTailnetMachines,
    /// Tailnet operations the hub was running when it stopped: their outcome is not known, and
    /// nothing of them is sent again (invariant 10). Shown until dismissed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interrupted: Vec<HubTailnetInterrupted>,
}

/// A tailnet operation the hub's stop interrupted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetInterrupted {
    pub op_id: OpId,
    /// The target it was for, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    /// What may or may not have happened, in words for the user.
    pub text: String,
    /// When the hub started it (ms since the epoch).
    pub at_ms: u64,
}

/// `hub/tailnet/dismiss` params: forget an interrupted operation. Answers `{}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetDismissParams {
    pub op_id: OpId,
}

/// `hub/tailnet/switch` params: **Use Tailscale** on a connected SSH target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetSwitchParams {
    pub op_id: OpId,
    /// The SSH target. It keeps its id (threads and view state stay).
    pub id: TargetId,
}

/// What happened to the SSH key HIRD installed on the server, during a switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HubTailnetKey {
    /// HIRD had installed no key there (the access was the user's own).
    None,
    /// HIRD's line was removed from `authorized_keys`, and its key deleted.
    Revoked,
    /// Kept: another target still reaches that server over SSH with it.
    Kept { reason: String },
    /// Revoke could not remove it: the user removes this line by hand (Settings → Targets
    /// keeps offering Revoke while the record stays).
    RemoveByHand { line: String, reason: String },
}

/// `hub/tailnet/switch` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetSwitchResult {
    /// The target was switched to its `tailnet` transport (`false`: its `hirdd` is not
    /// listening yet; nothing changed, and `needs` says why).
    pub switched: bool,
    /// The target after the call.
    pub target: TargetEntry,
    /// What the machine still needs (warnings when switched; the reason when not).
    #[serde(default)]
    pub needs: Vec<TailnetNeed>,
    /// HIRD's SSH key on the server. Absent when not switched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<HubTailnetKey>,
    /// Switched, and the target answered over Tailscale (`initialize`) before the hub replied.
    /// `false`: it did not within the hub's wait; it keeps trying, and HIRD's key was kept.
    /// Absent when not switched, and from older hubs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<bool>,
}

/// `hub/tailnet/add` params: **Add machine…**. The hub runs one short SSH session to the
/// machine (stage 0, `hirdd connect`, `initialize`, `tailnet/enroll`), closes it, then adds the
/// target with its `tailnet` transport. No key is generated or installed. The secrets are used
/// once and never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetAddParams {
    pub op_id: OpId,
    /// The new target's name.
    pub name: TargetName,
    /// The machine's stable node id, as `hub/tailnet/machines` listed it.
    pub node: String,
    /// The SSH host to sign in to (the machine's MagicDNS name or address).
    pub host: String,
    /// The SSH port; 22 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The SSH user; the `ssh` default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The host key fingerprint the user confirmed: the one `hub/ssh/reach` returned.
    pub fingerprint: String,
    /// Sign in with this password (once). With neither this nor `keyFile`: Tailscale SSH or
    /// the user's own `ssh` setup, never prompting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// A private key file on the hub's computer, used for this one login (never copied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// The key file's passphrase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

impl std::fmt::Debug for HubTailnetAddParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mask = |s: &Option<String>| s.as_ref().map(|_| "(hidden)");
        f.debug_struct("HubTailnetAddParams")
            .field("op_id", &self.op_id)
            .field("name", &self.name)
            .field("node", &self.node)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &mask(&self.password))
            .field("key_file", &self.key_file)
            .field("passphrase", &mask(&self.passphrase))
            .finish()
    }
}

/// `hub/tailnet/add` result: the new target and what the machine still needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetAddResult {
    pub target: TargetEntry,
    #[serde(default)]
    pub needs: Vec<TailnetNeed>,
}

/// `hub/tailnet/remove` params: **Remove** of a `tailnet` target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetRemoveParams {
    pub op_id: OpId,
    pub id: TargetId,
}

/// `hub/tailnet/remove` result. The target is gone either way; its threads' view state
/// (settled, pinned, muted) is kept by target id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetRemoveResult {
    /// The machine's answer to `tailnet/release`, when it was connected and answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<TailnetReleaseResult>,
    /// Said to the user when the machine could not be told ("it still lists this hub").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `hub/tailnet/progress` notification: a step of a switch, add or remove began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetProgress {
    pub op_id: OpId,
    /// `enroll`, `check`, `revoke`, `switch`, `verify`, `key`, `signIn`, `connect`, `add`,
    /// `release`, `remove`.
    pub step: String,
    /// What is being done, in words for the user.
    pub text: String,
}

// ── hub/tailnet/plan: the read-only check of Move to Tailscale ───────────────────────────────
// (docs/design/ssh-to-tailnet-wizard.md, Step 1). The hub probes every connected SSH target over
// its live connection (`tailnet/probe`), adds its own checks, and groups the targets by machine.
// Nothing is written anywhere.

/// The side of a PC with WSL that serves this hub as the machine's one tailnet node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HubTailnetNodeSide {
    /// Windows' own Tailscale.
    Windows,
    /// A WSL distro's own Tailscale.
    Distro { distro: String },
}

/// The user's choice of node side for one machine (a PC whose Windows and distro are both
/// signed in to the hub's login).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetNodeChoice {
    /// [`HubTailnetPlanMachine::key`].
    pub machine: String,
    pub side: HubTailnetNodeSide,
}

/// `hub/tailnet/plan` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetPlanParams {
    /// Node sides the user chose; a machine with both sides signed in uses Windows otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<HubTailnetNodeChoice>,
}

/// How a row reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubTailnetPlanState {
    /// Can move now; ticked by default.
    Ready,
    /// Can move once the fixes are done.
    NeedsFix,
    /// Cannot move; `fixes` says why. It stays on SSH.
    CannotMove,
    /// Not connected, so not checked.
    Offline,
    /// A WSL distro (or Windows) that moves through its machine's node, after it.
    Through,
    /// One of several users of the same machine: only one can use Tailscale.
    ChooseOne,
}

/// What the target is, for the row's plain words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubTailnetPlanKind {
    /// A machine with Tailscale on it (Linux, macOS, Windows): `{ node }`.
    Host,
    /// A WSL distro reached through its PC's Windows node: `{ node: PC, wsl }`.
    DistroThroughPc,
    /// A WSL distro with its own Tailscale node: `{ node: distro }`.
    DistroOwnNode,
    /// Windows behind its distro's node: `{ node: distro, windows }`.
    WindowsThroughDistro,
    /// Not known yet (not checked).
    Unknown,
}

/// Something the user can do on a row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubTailnetPlanAction {
    /// `hub/targets/updateDaemon` (**Update now**).
    UpdateDaemon,
    /// Probe again (**Check again**).
    CheckAgain,
    /// Connect the target first (**Retry**).
    Connect,
}

/// A reason or fix on a row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetPlanFix {
    /// A sentence for the user.
    pub text: String,
    /// A command the user runs (with **Copy**). HIRD never runs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A web page (the Tailscale download).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<HubTailnetPlanAction>,
}

/// One SSH target in the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetPlanRow {
    pub id: TargetId,
    pub name: String,
    pub kind: HubTailnetPlanKind,
    pub state: HubTailnetPlanState,
    /// Why it is not Ready, and what to do (empty when Ready).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<HubTailnetPlanFix>,
    /// Said on the row whatever the state (Windows sign-in, macOS not checked, another hub).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// For `through`: the name of the machine side it moves behind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// The user the target signs in as, for "Choose one".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Turns running on the target now, for the Review page. They keep running across the move.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub running_turns: u32,
    /// The machine's `hubs.json` already lists this hub (an enrolment whose switch did not
    /// happen, or whose answer was lost). Absent from older hubs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub serves_hub: bool,
}

/// One machine: its targets, and the node that would serve this hub for all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetPlanMachine {
    /// Stable within a plan: `node:<id>`, `pc:<name>` or `host:<ssh host>`.
    pub key: String,
    /// The machine's name, for the group heading.
    pub name: String,
    /// `linux`, `macos`, `windows`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// The tailnet node that would serve this hub (`Self.ID`), when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The machine's MagicDNS name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// For a PC with WSL: the side that is the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<HubTailnetNodeSide>,
    /// For a PC whose Windows and a distro are both signed in: the sides the user may choose
    /// between, Windows first (recommended).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sides: Vec<HubTailnetNodeSide>,
    pub rows: Vec<HubTailnetPlanRow>,
}

/// `hub/tailnet/plan` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetPlanResult {
    /// The hub's own node; absent when Tailscale cannot say (then `unavailable` says why).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<TailnetHub>,
    /// The hub's Tailscale login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// The whole wizard is unavailable: why, with the fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<HubTailnetPlanFix>,
    /// Every SSH target, grouped by machine.
    #[serde(default)]
    pub machines: Vec<HubTailnetPlanMachine>,
}

// ── hub/tailnet/migrate: the move of Move to Tailscale ───────────────────────────────────────
// (docs/design/ssh-to-tailnet-wizard.md, Step 4 and 5). One machine at a time, each with the
// switch of Use Tailscale (or a reroute through its PC for a WSL distro). The run belongs to the
// hub: it is recorded on disk, every client sees it, and closing a window does not stop it.

/// `hub/tailnet/migrate` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMigrateParams {
    /// The run's operation id. Each target's steps carry ids derived from it.
    pub op_id: OpId,
    /// The chosen SSH targets.
    pub targets: Vec<TargetId>,
    /// Remove HIRD's SSH key from each machine once it answers over Tailscale.
    #[serde(default = "yes")]
    pub remove_key: bool,
    /// A machine with running turns waits until it is idle (never stops a turn).
    #[serde(default)]
    pub wait_idle: bool,
    /// The node sides chosen on the plan.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<HubTailnetNodeChoice>,
    /// Targets that *Need a fix* the user chose to move anyway (asked once, e.g. linger off).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anyway: Vec<TargetId>,
}

fn yes() -> bool {
    true
}

/// Params naming a run: `…/continue`, `…/stop`, `hub/tailnet/migration/close`. Answer `{}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMigrationOpParams {
    pub op_id: OpId,
}

/// Where a run is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubTailnetRunState {
    /// Checking the targets before the first machine.
    Checking,
    Running,
    /// The first machine failed: waiting for **Continue** or **Stop here** (`question`).
    Paused,
    /// **Stop after this one**: finishing the machine under way.
    Stopping,
    /// Over (finished, or stopped). Kept until closed or a new run starts.
    Finished,
    /// The hub stopped in the middle; nothing continues by itself.
    Interrupted,
}

/// How one target's move ended, or where it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubTailnetMoveState {
    NotStarted,
    /// Waiting for its machine's running turns to end (`waitIdle`).
    Waiting,
    /// Under way (`step` says which).
    Moving,
    /// Ready over Tailscale.
    Moved,
    /// Switched, not answering over Tailscale yet: **Back to SSH** or wait.
    NotConnected,
    /// Still on SSH, nothing changed (`text` says why).
    Stayed,
    /// The answer was lost: it may or may not have happened. Nothing is sent again.
    NotKnown,
}

/// One target in a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMigrationTarget {
    pub id: TargetId,
    pub name: String,
    /// The machine's name (the group it moves in).
    pub machine: String,
    pub state: HubTailnetMoveState,
    /// The step under way or last begun: `probe`, `wait`, `enroll`, `check`, `switch`,
    /// `reroute`, `verify`, `key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// What is happening or happened, in words for the user.
    #[serde(default)]
    pub text: String,
    /// It moves through its PC's node (a WSL distro), with no enrolment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reroute: bool,
    /// What happened to HIRD's SSH key, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<HubTailnetKey>,
    /// What the machine still needs (warnings once moved).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<TailnetNeed>,
    /// Turns running on the target when the run looked last.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub running_turns: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A run of **Move to Tailscale** (`hub/tailnet/migrate` result, `hub/tailnet/migration`
/// notification, `hub/tailnet/migration/get`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMigration {
    pub op_id: OpId,
    pub state: HubTailnetRunState,
    pub remove_key: bool,
    pub wait_idle: bool,
    /// In the order they move.
    pub targets: Vec<HubTailnetMigrationTarget>,
    /// While paused: the question (*devbox did not move: …. Move the others anyway?*).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub started_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
}

/// `hub/tailnet/migration/get` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetMigrationGetResult {
    /// The run under way or the last one, until it is closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration: Option<HubTailnetMigration>,
}

/// `hub/tailnet/revert` params: **Back to SSH**.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetRevertParams {
    pub op_id: OpId,
    /// A tailnet target with a kept SSH route (`previousSsh`).
    pub id: TargetId,
}

/// `hub/tailnet/revert` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetRevertResult {
    /// The target after the call, on its SSH route again.
    pub target: TargetEntry,
    /// The machine's answer to `tailnet/release`, when it was asked and answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<TailnetReleaseResult>,
    /// Said to the user: the machine still lists this hub, or SSH needs setting up again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// HIRD's key for that server is gone: the target needs SSH **Set up…** (one sign-in).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub setup_needed: bool,
}

/// `hub/tailnet/forgetSsh` params: **Forget SSH route**. Answers the target entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubTailnetForgetSshParams {
    pub id: TargetId,
}
