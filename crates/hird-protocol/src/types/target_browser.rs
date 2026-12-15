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

// ── A thread's browser on the target, and casting it to a client (slice 2) ──────────────────

/// Identify a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserThreadParams {
    /// The thread.
    pub thread_id: super::ThreadId,
}

/// A thread's browser on the target: the paired profile it uses and its tabs, which are also its
/// agents' tabs. Result of `targetBrowser/tabs`, `targetBrowser/use` and `targetBrowser/tab`, and
/// the body of `targetBrowser/tabsChanged`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserThreadState {
    /// The thread.
    pub thread_id: super::ThreadId,
    /// The pairing chosen by the user. Agents may have tabs before that choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<String>,
    /// The chosen profile is connected, or, without a choice, any tab is connected.
    pub connected: bool,
    /// Tab names whose own profile is connected. Older daemons only report `connected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_tabs: Option<Vec<String>>,
    /// The thread's tabs there, oldest first.
    pub tabs: Vec<super::BrowserTab>,
    /// Agents' browser calls for this thread go to a paired profile here, though the user may
    /// not have chosen one (P746): it drives tabs there, or a profile is connected and the user
    /// has not chosen the device's browser. Clients offer **Use this device's browser instead**.
    /// Absent from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves_agents: Option<bool>,
}

/// Make a thread use a paired profile for its browser, or stop (`pairing` absent). Stopping
/// closes the thread's tabs there, as a host handoff closes a host's tabs (P444).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserUseParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: super::ThreadId,
    /// The pairing; absent to stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<String>,
}

/// The user's own action on a thread's target tabs: `open`, `close` or `navigate` (the same
/// shapes as an agent's `browser/call` actions). It does not wait for the page to load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserTabParams {
    /// Operation id.
    pub op_id: OpId,
    /// The thread.
    pub thread_id: super::ThreadId,
    /// `open`, `close` or `navigate`.
    pub action: super::BrowserAction,
}

/// The address field of a thread's target tab asks for suggestions while the user types
/// (`targetBrowser/suggest`, P737). Answered to the asking client only; never journaled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserSuggestParams {
    /// The thread.
    pub thread_id: super::ThreadId,
    /// The tab whose address is edited; absent for a new tab (the thread's chosen profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// What the user has typed so far.
    pub text: String,
}

/// One suggested address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserSuggestion {
    /// The address.
    pub url: String,
    /// The page's title, when known.
    #[serde(default)]
    pub title: String,
}

/// Suggestions for an address field, best first, at most a handful.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserSuggestResult {
    /// The text they answer.
    pub text: String,
    /// Best first.
    pub suggestions: Vec<TargetBrowserSuggestion>,
}

/// The client's view of a cast tab, in CSS pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserViewport {
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
    /// Device pixels per CSS pixel on the client.
    pub scale: f64,
    /// Lay the page out as on a phone (meta viewport honoured).
    pub mobile: bool,
    /// The client is touched: the page gets touch emulation (`maxTouchPoints`, `pointer: coarse`).
    pub touch: bool,
}

/// Start casting a tab to this client. One cast per tab: a new one ends the previous (its client
/// gets `targetBrowser/castState` with `ended`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserCastParams {
    /// The client's own id for this cast, unique on its hub connection; the hub sends this cast's
    /// frames to that client only.
    pub cast: String,
    /// The thread.
    pub thread_id: super::ThreadId,
    /// The tab, from the thread's tabs.
    pub tab: String,
    /// The client's view.
    pub viewport: TargetBrowserViewport,
}

/// Identify a cast.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserCastRef {
    /// The cast.
    pub cast: String,
}

/// The client has drawn a frame: the next may be sent. One frame is in flight at a time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserFrameAckParams {
    /// The cast.
    pub cast: String,
    /// The frame's sequence number.
    pub seq: u64,
}

/// `targetBrowser/castLossless` (decision `cast-lossless-at-rest`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserCastLosslessParams {
    /// The cast.
    pub cast: String,
    /// Whether a settled page gets one lossless (PNG) picture.
    pub lossless: bool,
}

/// One frame of a cast tab (bulk class; never journaled or cached).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserFrame {
    /// The cast.
    pub cast: String,
    /// Increasing per cast.
    pub seq: u64,
    /// Base64 JPEG of the whole visible page; PNG for the lossless picture of a settled page,
    /// which only a cast with `targetBrowser/castLossless` on gets (decision `cast-lossless-at-rest`).
    pub data: String,
    /// The frame's size in pixels.
    pub width: u32,
    /// The frame's size in pixels.
    pub height: u32,
}

open_enum! {
    /// What made a pointer sample.
    pub enum TargetBrowserPointerKind fallback Unknown {
        /// Pressed (mouse button, or a finger down).
        Down = "down",
        /// Moved.
        Move = "move",
        /// Released.
        Up = "up",
        /// Mouse wheel or trackpad scroll.
        Wheel = "wheel",
        /// The touch was cancelled.
        Cancel = "cancel",
    }
}

/// One touch point, in CSS pixels of the viewport.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserTouchPoint {
    /// Stable while the finger is down.
    pub id: u32,
    /// X in CSS pixels.
    pub x: f64,
    /// Y in CSS pixels.
    pub y: f64,
}

/// A mouse sample.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserMouse {
    /// When the client captured it, in its own milliseconds; only differences matter.
    pub t: f64,
    /// What happened.
    pub kind: TargetBrowserPointerKind,
    /// X in CSS pixels.
    pub x: f64,
    /// Y in CSS pixels.
    pub y: f64,
    /// `left`, `middle` or `right` for `down` and `up`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    /// Buttons held, as a DOM `buttons` mask.
    #[serde(default)]
    pub buttons: u32,
    /// 1 for a click, 2 for a double click.
    #[serde(default)]
    pub click_count: u32,
    /// Wheel deltas in CSS pixels.
    #[serde(default)]
    pub delta_x: f64,
    /// Wheel deltas in CSS pixels.
    #[serde(default)]
    pub delta_y: f64,
    /// Modifier mask: 1 Alt, 2 Control, 4 Meta, 8 Shift.
    #[serde(default)]
    pub modifiers: u32,
}

/// A touch sample: every finger still down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserTouch {
    /// Capture time in the client's milliseconds.
    pub t: f64,
    /// `down` (a finger started), `move`, `up` (a finger lifted) or `cancel`.
    pub kind: TargetBrowserPointerKind,
    /// The fingers on the screen after this change (none after the last `up`).
    pub points: Vec<TargetBrowserTouchPoint>,
    /// Modifier mask.
    #[serde(default)]
    pub modifiers: u32,
}

/// A key press or release, in DOM terms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserKey {
    /// Capture time in the client's milliseconds.
    pub t: i64,
    /// Pressed (`true`) or released.
    pub down: bool,
    /// DOM `key`.
    pub key: String,
    /// DOM `code`.
    pub code: String,
    /// Windows virtual-key code.
    pub key_code: u32,
    /// Modifier mask.
    #[serde(default)]
    pub modifiers: u32,
}

/// Text the client's keyboard or IME produced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserText {
    /// Capture time in the client's milliseconds.
    pub t: i64,
    /// Inserted text.
    pub text: String,
    /// An IME composition still being edited (replaced by the next one, or by `text`).
    #[serde(default)]
    pub composing: bool,
}

open_enum! {
    /// Which kind of input a sample is.
    pub enum TargetBrowserInputKind fallback Unknown {
        /// `mouse` holds it.
        Mouse = "mouse",
        /// `touch` holds it.
        Touch = "touch",
        /// `key` holds it.
        Key = "key",
        /// `text` holds it.
        Text = "text",
    }
}

/// One input sample, as the client captured it: `kind` names the field that holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserInput {
    /// Which field holds the sample.
    pub kind: TargetBrowserInputKind,
    /// A mouse sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse: Option<TargetBrowserMouse>,
    /// A touch sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touch: Option<TargetBrowserTouch>,
    /// A key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<TargetBrowserKey>,
    /// Text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TargetBrowserText>,
}

/// Input for a cast tab. Samples of one display frame may share a message; `hirdd` replays them at
/// their captured spacing after a short playout delay and drops pointer movements that went stale
/// in a stall, so a page never receives a burst (P625).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserInputParams {
    /// The cast.
    pub cast: String,
    /// The client's view, when it changed: the page lays out for the client that last
    /// interacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<TargetBrowserViewport>,
    /// Samples, oldest first.
    pub samples: Vec<TargetBrowserInput>,
}

/// What changed about a cast, for its client only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserCastState {
    /// The cast.
    pub cast: String,
    /// The page's address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The page's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A load is in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loading: Option<bool>,
    /// An editable element has focus in the page: the client opens its keyboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    /// The window on the target is covered or minimized: no frames come until it is shown
    /// (P634). `false` when frames come again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled: Option<bool>,
    /// A nonterminal status message from HIRD for the person viewing the cast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// The cast ended, and why, in words (the tab closed, another device took it, the profile
    /// disconnected, the user pressed Cancel on the browser's bar).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// An agent's use of this tab (P735), whole each time it is sent. Absent from a `hirdd` that
    /// predates it; its presence is what lets the client offer **Take control**.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<TargetBrowserAgentState>,
}

/// An agent's use of a cast tab.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserAgentState {
    /// An agent is acting on the tab, or did in the last seconds.
    pub driving: bool,
    /// The user took control: the agent's input on this tab is refused until handed back.
    pub user_control: bool,
    /// The agent's cursor, for the client to draw, when it is not already in the frames (the
    /// cast is on stills, or the browser could not draw it). Absent: nothing to draw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TargetBrowserCursor>,
}

/// Where the agent's cursor is, in the page's CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserCursor {
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
    /// A button is held.
    pub pressed: bool,
}

/// Take control of a cast tab from its agent, or hand it back (P735).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserAgentControlParams {
    /// The cast showing the tab.
    pub cast: String,
    /// `true` takes control (the agent's action in flight is stopped, its input refused);
    /// `false` hands it back.
    pub take: bool,
}
