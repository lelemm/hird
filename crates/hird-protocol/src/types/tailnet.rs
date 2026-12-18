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

/// `tailnet/enroll` params: add this hub to `hubs.json`, then install and start `hirdd listen`
/// as a user service (or make sure it runs). Idempotent for the same hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TailnetEnrollParams {
    pub op_id: OpId,
    pub hub: TailnetHub,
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
