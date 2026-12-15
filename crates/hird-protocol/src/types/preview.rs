//! Web previews and the in-app browser (docs/11-preview.md).
use super::StreamId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Open a TCP connection to any host the target reaches (P323).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelOpenParams {
    /// Target TCP port.
    pub port: u16,
    /// Host name or address, resolved on the target; defaults to 127.0.0.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Bytes granted to the peer for this direction.
    pub initial_credit: u64,
    /// Keep this tunnel's data outside link compression in both directions (P697).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub opaque: bool,
}

/// The connected tunnel and the initial allowance for host-to-target bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelOpenResult {
    /// Bidirectional data stream.
    pub stream: StreamId,
    /// Bytes granted to the peer for this direction.
    pub initial_credit: u64,
}

/// Close the socket at the other end of a tunnel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TunnelCloseParams {
    /// Bidirectional data stream.
    pub stream: StreamId,
    /// Optional diagnostic when a socket failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A listening socket owned by the target user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewPort {
    /// Target TCP port.
    pub port: u16,
    /// Listening address, including wildcard binds.
    pub host: String,
    /// Listening process id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Listening process command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Working directory of the listening process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// Listeners discovered on request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewPortsResult {
    /// Ports.
    pub ports: Vec<PreviewPort>,
}

use crate::macros::{open_enum, open_union};
use super::{Empty, ThreadId};

/// A request from the thread authenticated by hirdd.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCallParams {
    /// Derived from the harness attachment ticket.
    pub thread_id: ThreadId,
    /// Operation on this thread’s tabs.
    pub action: BrowserAction,
}

/// State of one open tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Current page URL.
    pub url: String,
    /// Page title.
    pub title: String,
    /// Whether navigation is in progress.
    pub loading: bool,
}

/// Open tabs in the calling thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabs {
    /// Tabs in display order.
    pub tabs: Vec<BrowserTab>,
}

/// Identify a tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
}

/// Capture a tab or an element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScreenshotParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// CSS selector to capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Image format; PNG when absent. JPEG is drawn at CSS size (one image pixel per CSS pixel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<BrowserImageFormat>,
}

open_enum! {
    /// Encoding of a browser picture.
    pub enum BrowserImageFormat fallback Unknown {
        /// PNG at device pixels.
        Png = "png",
        /// JPEG at CSS pixels.
        Jpeg = "jpeg",
    }
}

/// A picture suitable for MCP image content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScreenshot {
    /// Base64 encoded image.
    pub data: String,
    /// Its encoding; PNG when absent (hosts that predate JPEG).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<BrowserImageFormat>,
    /// What the picture shows, so its pixels map to the page; absent from hosts that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<BrowserObservation>,
}

/// A width and height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSize {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// A point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPoint {
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
}

/// The page state a picture was taken in. An action that names it is refused once the page
/// navigated, resized or scrolled, instead of landing somewhere else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserObservation {
    /// Opaque identifier, scoped to the tab.
    pub id: String,
    /// The tab.
    pub tab: String,
    /// The main frame's document (changes on every cross-document navigation).
    pub document: String,
    /// The page address when the picture was taken.
    pub url: String,
    /// The visible page's size in CSS pixels.
    pub viewport: BrowserSize,
    /// The visible page's scroll position in CSS pixels.
    pub scroll: BrowserPoint,
    /// Top left of the captured area, in viewport CSS pixels.
    pub origin: BrowserPoint,
    /// Size of the captured area in CSS pixels.
    pub area: BrowserSize,
    /// The image's size in pixels; `image / area` is the scale.
    pub image: BrowserSize,
}

/// Accessible text tree with element references.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSnapshot {
    /// Serialized accessible tree.
    pub tree: String,
}

/// Read a tab’s bounded diagnostics buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserLogParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Resume position returned by the preceding read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
}

/// Console message or uncaught exception.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserConsoleEntry {
    /// Console severity or exception.
    pub level: String,
    /// Message text.
    pub text: String,
}

/// Metadata for a request observed by the tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkEntry {
    /// Request URL.
    pub url: String,
    /// HTTP method.
    pub method: String,
    /// HTTP response status if received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Elapsed milliseconds if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Failure description if the request failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Console entries since the requested cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserConsole {
    /// Recorded messages.
    pub entries: Vec<BrowserConsoleEntry>,
    /// Next read position.
    pub cursor: u64,
}

/// Requests since the requested cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetwork {
    /// Recorded requests.
    pub entries: Vec<BrowserNetworkEntry>,
    /// Next read position.
    pub cursor: u64,
}

/// Open a tab in the calling thread's browser area.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpenParams {
    /// Address: a URL, `host:port`, or a bare port (`5173` means `http://localhost:5173/`).
    pub url: String,
}

open_enum! {
    /// A history step or reload.
    pub enum BrowserHistory fallback Unknown {
        /// Previous history entry.
        Back = "back",
        /// Next history entry.
        Forward = "forward",
        /// Reload the current page.
        Reload = "reload",
        /// Stop loading the current page (targetBrowser/tab only).
        Stop = "stop",
    }
}

/// Load an address or move in history; exactly one of `url` and `history`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNavigateParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Address to load, as for `open`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// History step or reload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<BrowserHistory>,
}

/// Click an element (snapshot reference or CSS selector) or a viewport point in CSS pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserClickParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Element reference from the latest snapshot.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// CSS selector; the first match is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Horizontal viewport position, with `y`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    /// Vertical viewport position, with `x`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
}

open_enum! {
    /// A mouse button.
    pub enum BrowserButton fallback Unknown {
        /// Primary.
        Left = "left",
        /// Secondary (context menu).
        Right = "right",
        /// Middle (wheel).
        Middle = "middle",
    }
}

open_enum! {
    /// A modifier key held during a pointer action.
    pub enum BrowserModifier fallback Unknown {
        /// Alt (Option).
        Alt = "alt",
        /// Control.
        Control = "control",
        /// Meta (Command, Windows key).
        Meta = "meta",
        /// Shift.
        Shift = "shift",
    }
}

/// Where a pointer action happens and what it may assume. With `observation`, points are pixels
/// of that picture; without, viewport CSS pixels of the page as it is now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPointerOptions {
    /// Modifier keys held during the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<Vec<BrowserModifier>>,
    /// The picture the points refer to; refused if the page changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<String>,
    /// Return a new picture (JPEG, with its observation) after the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// A click with a chosen button and count, on an element or at a point.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPointerClickParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Element reference from the latest snapshot.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// CSS selector; the first match is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Horizontal position, with `y`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    /// Vertical position, with `x`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    /// Button; left when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<BrowserButton>,
    /// 1 to 3 (double, triple click); 1 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u8>,
    /// Modifiers, observation and follow-up picture.
    #[serde(flatten)]
    pub options: BrowserPointerOptions,
}

/// Move the pointer to a point (hover).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserMoveParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
    /// Modifiers, observation and follow-up picture.
    #[serde(flatten)]
    pub options: BrowserPointerOptions,
}

/// Turn the wheel over a point, by CSS pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScrollParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
    /// Horizontal distance; positive scrolls right.
    #[serde(default)]
    pub dx: i32,
    /// Vertical distance; positive scrolls down.
    #[serde(default)]
    pub dy: i32,
    /// Modifiers, observation and follow-up picture.
    #[serde(flatten)]
    pub options: BrowserPointerOptions,
}

/// Press a button at the first point, move through the rest with it held, release at the last.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDragParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Two or more points.
    pub path: Vec<BrowserPoint>,
    /// Button; left when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<BrowserButton>,
    /// Modifiers, observation and follow-up picture.
    #[serde(flatten)]
    pub options: BrowserPointerOptions,
}

/// A pointer action done, with the picture asked for by `observe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPointerResult {
    /// The page after the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BrowserScreenshot>,
}

/// Type text into an element, or into the focused element when none is named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTypeParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Text to insert.
    pub text: String,
    /// Element reference from the latest snapshot.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// CSS selector; the first match is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Replace the element's current value instead of appending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear: Option<bool>,
}

/// Press a key, optionally with modifiers (`Enter`, `Tab`, `Control+a`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPressParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// Key name, `+`-joined with modifiers.
    pub key: String,
    /// Element to focus first, by snapshot reference.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Element to focus first, by CSS selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

/// Evaluate JavaScript in the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEvalParams {
    /// Opaque identifier scoped to the calling thread.
    pub tab: String,
    /// An expression; a promise is awaited.
    pub expression: String,
}

/// The JSON value of an evaluated expression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEvalResult {
    /// JSON result; `null` for `undefined` and values JSON cannot hold.
    #[serde(default)]
    pub value: serde_json::Value,
}

open_union! {
    /// Browser request on the calling thread's tabs.
    pub enum BrowserAction tag "kind" {
        /// List.
        List(Empty) = "list",
        /// Screenshot.
        Screenshot(BrowserScreenshotParams) = "screenshot",
        /// Snapshot.
        Snapshot(BrowserTabParams) = "snapshot",
        /// Console.
        Console(BrowserLogParams) = "console",
        /// Network.
        Network(BrowserLogParams) = "network",
        /// Open a tab without switching the user's view; waits (bounded) for the load.
        Open(BrowserOpenParams) = "open",
        /// Close a tab.
        Close(BrowserTabParams) = "close",
        /// Navigate; waits (bounded) for the load.
        Navigate(BrowserNavigateParams) = "navigate",
        /// Click.
        Click(BrowserClickParams) = "click",
        /// Type text.
        Type(BrowserTypeParams) = "type",
        /// Press a key.
        Press(BrowserPressParams) = "press",
        /// Evaluate JavaScript.
        Eval(BrowserEvalParams) = "eval",
        /// Click with a button and count. A host that predates it answers `method_not_found`,
        /// so the click never silently falls back to a plain left click.
        PointerClick(BrowserPointerClickParams) = "pointerClick",
        /// Move the pointer.
        Move(BrowserMoveParams) = "move",
        /// Turn the wheel.
        Scroll(BrowserScrollParams) = "scroll",
        /// Drag along a path.
        Drag(BrowserDragParams) = "drag",
    }
}

open_union! {
    /// Browser response; `kind` matches the request.
    pub enum BrowserCallResult tag "kind" {
        /// List.
        List(BrowserTabs) = "list",
        /// Screenshot.
        Screenshot(BrowserScreenshot) = "screenshot",
        /// Snapshot.
        Snapshot(BrowserSnapshot) = "snapshot",
        /// Console.
        Console(BrowserConsole) = "console",
        /// Network.
        Network(BrowserNetwork) = "network",
        /// The new tab, after its load finished or the wait bound passed (`loading` true).
        Open(BrowserTab) = "open",
        /// Closed.
        Close(Empty) = "close",
        /// The tab after the load finished or the wait bound passed (`loading` true).
        Navigate(BrowserTab) = "navigate",
        /// Clicked.
        Click(Empty) = "click",
        /// Typed.
        Type(Empty) = "type",
        /// Pressed.
        Press(Empty) = "press",
        /// Evaluated.
        Eval(BrowserEvalResult) = "eval",
        /// Clicked.
        PointerClick(BrowserPointerResult) = "pointerClick",
        /// Moved.
        Move(BrowserPointerResult) = "move",
        /// Scrolled.
        Scroll(BrowserPointerResult) = "scroll",
        /// Dragged.
        Drag(BrowserPointerResult) = "drag",
    }
}

/// Window appearance operation from a ticket-authenticated thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all="camelCase")]
pub struct ThemeCallParams {
    pub thread_id: ThreadId,
    #[serde(flatten)]
    pub action: ThemeAction,
}

/// Name of the built-in or imported palette to preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThemeName { pub name: String }
/// Import JSON into the host library, replacing a duplicate only by explicit request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThemeImport { pub json: String, pub overwrite: bool, #[serde(rename="opId")] pub op_id: super::OpId }
/// Apply a named palette in the attached window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThemeSelect { pub name: String, #[serde(rename="opId")] pub op_id: super::OpId }

open_union! {
    /// An operation on the UI host theme library.
    pub enum ThemeAction tag "kind" {
        /// List available themes.
        List(Empty) = "list",
        /// Read a preview without changing selection.
        Preview(ThemeName) = "preview",
        /// Add a validated theme.
        Import(ThemeImport) = "import",
        /// Apply immediately.
        Select(ThemeSelect) = "select",
    }
}

/// Host theme catalog after the operation, including an encoded image for preview requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThemeCallResult {
    pub selected: String,
    pub themes: Vec<String>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub png: Option<String>,
}
