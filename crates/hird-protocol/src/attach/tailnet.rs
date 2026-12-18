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
