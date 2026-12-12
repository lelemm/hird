//! The browser on the target (P638, docs/11-preview.md#browser-on-the-target): the user's own
//! Chromium-family browsers on the target, reached through HIRD's browser extension in the
//! profiles where it is installed and paired. Under the daemon feature `targetBrowser`.
use super::OpId;
use crate::macros::open_enum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

open_enum! {
    /// Whether HIRD's extension is installed in a profile, as `hirdd` read it from the
    /// profile's own preferences.
    pub enum TargetBrowserExtension fallback Unknown {
        /// The profile lists the extension.
        Installed = "installed",
        /// The profile does not list it.
        Missing = "missing",
    }
}

/// A profile's pairing with this `hirdd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserPairing {
    /// The pairing's id, for `targetBrowser/unpair` and `targetBrowser/revoke`.
    pub id: String,
    /// The threads whose agents the user allowed to use this profile (P680).
    #[serde(default)]
    pub grants: Vec<TargetBrowserGrant>,
    /// When the profile was paired, in milliseconds since the epoch.
    pub paired_at: u64,
    /// The extension's version, as it last announced itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_version: Option<String>,
    /// The browser's own name and version, as the extension last announced them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_version: Option<String>,
}

/// A thread whose agents the user allowed to use a profile (P680): until revoked, or until the
/// profile is forgotten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserGrant {
    /// The thread.
    pub thread_id: super::ThreadId,
    /// When the user allowed it, in milliseconds since the epoch.
    pub granted_at: u64,
}

/// One profile of a browser on the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserProfile {
    /// The profile's folder name inside the browser's data folder (`Default`, `Profile 1`);
    /// empty for a paired profile `hirdd` could not place.
    pub dir: String,
    /// The profile's name as the browser shows it.
    pub name: String,
    /// Whether the extension is installed in it.
    pub extension: TargetBrowserExtension,
    /// Its pairing, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<TargetBrowserPairing>,
    /// The profile's extension is connected to `hirdd` now.
    pub connected: bool,
}

/// One Chromium-family browser on the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowser {
    /// Stable id (`edge`, `chrome`, `chromium`, `brave`, …); `other` gathers paired profiles of
    /// a browser `hirdd` does not know.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `windows` when a WSL target lists the Windows side's browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// `hirdd` found the browser's program, so it can open a profile that is not running.
    pub can_open: bool,
    /// Profiles, in the browser's own order.
    pub profiles: Vec<TargetBrowserProfile>,
}

/// The loopback listener the extension dials (P638).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserListener {
    /// Listening on 127.0.0.1 (and ::1 where the machine has it). Off while nothing is paired
    /// and no pairing code is waiting.
    pub listening: bool,
    /// The port, once one was chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Why it could not listen, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of `targetBrowser/list`, and the body of `targetBrowser/changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserListResult {
    /// Browsers found on the target (for a WSL target, on the Windows side).
    pub browsers: Vec<TargetBrowser>,
    /// The extension ids `hirdd` accepts.
    pub extension_ids: Vec<String>,
    /// The loopback listener.
    pub listener: TargetBrowserListener,
}

/// Start pairing a profile: `hirdd` issues a one-time code the user enters in the extension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserPairParams {
    /// Operation id.
    pub op_id: OpId,
}

/// A one-time pairing code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserPairResult {
    /// The code to enter in the extension; it carries the port and a one-time secret.
    pub code: String,
    /// When it stops being accepted, in milliseconds since the epoch.
    pub expires_at: u64,
}

/// Forget a pairing; its extension is disconnected and must be paired again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserUnpairParams {
    /// Operation id.
    pub op_id: OpId,
    /// The pairing.
    pub pairing: String,
}

/// Take back a thread's permission to use a paired profile (P680). Its agents are asked again
/// the next time they need more than the list of tabs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserRevokeParams {
    /// Operation id.
    pub op_id: OpId,
    /// The pairing.
    pub pairing: String,
    /// The thread.
    pub thread_id: super::ThreadId,
}

/// Open a profile that is not running: `hirdd` starts the browser with that profile and no
/// other switch, and its extension connects by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserOpenParams {
    /// Operation id.
    pub op_id: OpId,
    /// The browser's id from `targetBrowser/list`.
    pub browser: String,
    /// The profile's folder name.
    pub profile_dir: String,
}
