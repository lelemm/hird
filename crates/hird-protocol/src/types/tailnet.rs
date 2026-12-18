//! Enrolling a target in the tailnet transport (docs/decisions/tailnet-transport.md): the hub,
//! over a connection it already has (a live target connection, or the short add session), asks
//! `hirdd` to serve it over Tailscale from now on.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::OpId;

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
