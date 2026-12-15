//! Desktops (docs/18-desktop.md, P698): remote desktops owned by the hub, one session per
//! desktop, shown by any client. Nothing here names a thread.
//!
//! A desktop is identified by the target that reaches it and the host and port it reaches.
//! Pictures travel on an attach data stream given by `hub/desktop/open`, as [`DesktopFrame`]s;
//! everything else is JSON.
use serde::{Deserialize, Serialize};

use crate::macros::open_enum;
use crate::types::{DesktopCertificate, DesktopEndpointKind, DesktopMethod, DesktopProbeResult};
use crate::{StreamId, TargetId};

/// Which desktop: the target that reaches it, and the host and port it reaches.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRef {
    pub target: TargetId,
    pub host: String,
    pub port: u16,
}

open_enum! {
    /// Where a desktop is. The `needs…` states are steps the user answers with `hub/desktop/answer`.
    pub enum DesktopState fallback Unknown {
        /// No session.
        Idle = "idle",
        /// Choose how to sign in (more than one accepted method, none remembered).
        NeedsMethod = "needsMethod",
        /// Accept the server's certificate: first contact with a typed address, or it changed,
        /// or a session was shown another one than the pinned (`presented`).
        NeedsCertificate = "needsCertificate",
        /// A user name and password.
        NeedsPassword = "needsPassword",
        /// An Entra sign-in page, in the client's browser (`entraUrl`) or on the target.
        NeedsEntra = "needsEntra",
        /// Signing in or activating.
        Connecting = "connecting",
        Connected = "connected",
        /// The last attempt failed (`failure`).
        Failed = "failed",
        /// Its target is offline or cannot reach it.
        Unavailable = "unavailable",
    }
}

open_enum! {
    /// Why a desktop failed (P694); the client words it.
    pub enum DesktopFailureKind fallback Unknown {
        /// The server refused the method in negotiation (`code`).
        Negotiation = "negotiation",
        SignInRefused = "signInRefused",
        PasswordExpired = "passwordExpired",
        /// `code`: the server's NTSTATUS.
        AccountRestricted = "accountRestricted",
        /// `code`: the SSPI status; `detail` the server's NTSTATUS when sent.
        Credssp = "credssp",
        /// `code`: the server's HRESULT, or the authority's error in `message`.
        Entra = "entra",
        /// `seenCertificate` / `seenName`: what the server presented.
        CertificateChanged = "certificateChanged",
        /// The server ended the session.
        Ended = "ended",
        ConnectionLost = "connectionLost",
        /// The target could not open the connection.
        Unreachable = "unreachable",
        Other = "other",
    }
}

/// Why the last attempt failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopFailure {
    pub kind: DesktopFailureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<u32>,
    /// English words, for logs and as a fallback.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_certificate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_name: Option<String>,
}

/// One desktop as every client sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEntry {
    /// Effective at the next connection. Absent on older hubs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub observe_teams: bool,
    /// Whether the next connection may grant Teams calls. Present (even `false`) on hubs
    /// that take `hub/desktop/teamsMode`; absent on older hubs. `observeTeams` is also true
    /// in calls mode, so an older viewer still shows the relay as on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams_calls: Option<bool>,
    #[serde(flatten)]
    pub desktop: DesktopRef,
    pub kind: DesktopEndpointKind,
    /// The certificate's name (the computer name for Windows), else none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The last probe, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<DesktopProbeResult>,
    /// The method the user chose last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<DesktopMethod>,
    /// The user name used last time (never a password).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    /// The pinned certificate's SHA-256.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
    /// For `needsCertificate`, when a session was shown another certificate than the pinned
    /// one: the certificate to decide about, instead of the probe's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presented: Option<DesktopCertificate>,
    pub state: DesktopState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<DesktopFailure>,
    /// While connected: the desktop's size, and whether it follows the client's area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resizable: bool,
    /// Real touch (MS-RDPEI) can be sent now: the touch-mode toggle is offered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub touch: bool,
    /// Another entry is the same server (same certificate) reached from another target, and has
    /// the session: opening this one joins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_as: Option<DesktopRef>,
    /// For `needsEntra` through the client's browser: the page to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entra_url: Option<String>,
    /// Typed by the user and saved (else found on the target).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved: bool,
    /// How many clients show it now.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub viewers: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `hub/desktop/list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopListResult {
    pub desktops: Vec<DesktopEntry>,
}

/// `hub/desktop/changed` (hub → every client): one desktop changed, or was removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopChangedParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<DesktopEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<DesktopRef>,
}

/// `hub/desktop/moved` (hub → the window concerned): `stream` now carries `desktop`'s session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMovedParams {
    pub stream: StreamId,
    pub desktop: DesktopEntry,
}

/// P717. The low 28 bits are allocated by the hub. The upper nibble
/// identifies negotiated side streams on the same attach connection.
pub const STREAM_MASK: u32 = 0x0fff_ffff;
pub const PICTURE_FRAGMENT_BIT: u32 = 1 << 30;
pub const REALTIME_BIT: u32 = 1 << 31;
pub const PICTURE_FRAGMENT_BYTES: usize = 1024;
/// 64 KiB plus space for the negotiated stream's binary envelope.
pub const MAX_REALTIME_FRAME: usize = 64 * 1024 + 64;

/// Civil time on the device viewing the desktop (P741).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopTimeZone {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iana: Option<String>,
    /// Minutes east of UTC, for devices or rules the hub cannot represent.
    pub offset_minutes: i16,
}

/// `hub/desktop/open`: show a desktop on this client, starting its session if it has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopOpenParams {
    /// Accept a private binary Teams control stream on this attach.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teams_relay: bool,
    /// With `teamsRelay`: this viewer can run a Teams call and its user consented on this
    /// device. It sends Renew while it holds an opening.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teams_calls: bool,
    /// Accept/confirm credited fragments, reassembled before picture decoding.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paced_pictures: bool,
    /// Draw the cursor locally once the hub sends the initial pointer shape.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub client_pointer: bool,
    #[serde(flatten)]
    pub desktop: DesktopRef,
    /// Accept KIND_MORE bands and acknowledge their complete picture only.
    /// Without this offer every rectangle stands alone, including for pacing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub atomic_pictures: bool,
    /// Accept ordered tile updates with a per-viewer reference. Requires
    /// atomic pictures and a separate client cursor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adaptive_tiles: bool,
    /// The client's area in device pixels; the driving client's size is asked for.
    pub width: u16,
    pub height: u16,
    /// A scale factor in percent (100–500) for Display Control, from the screen's density.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<DesktopTimeZone>,
}

/// `hub/desktop/pointer`. A missing field leaves that part unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPointerParams {
    pub stream: StreamId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[u16; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<DesktopPointerShape>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DesktopPointerShape {
    Arrow,
    Hidden,
    /// Base64 straight-alpha RGBA, at most 384 × 384.
    Bitmap { width: u16, height: u16, hotspot: [u16; 2], rgba: String },
}

/// `hub/desktop/open` result: pictures arrive on `stream` as [`DesktopFrame`]s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopOpenResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_stream: Option<StreamId>,
    /// The relay is a Teams calls grant (Renew is accepted). Without it, observe only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teams_calls: bool,
    /// Accept/confirm credited fragments, reassembled before picture decoding.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paced_pictures: bool,
    pub stream: StreamId,
    pub desktop: DesktopEntry,
}

/// A sign-in step's answer (`hub/desktop/answer`, a secret method: it may carry a password).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DesktopAnswer {
    /// Use this method (remembered for the desktop).
    Method { method: DesktopMethod },
    /// Trust (or not) the certificate with this SHA-256.
    Certificate { sha256: String, accept: bool },
    /// Sign in with these; the password is used once and dropped.
    Password {
        #[serde(rename = "userName")]
        user_name: String,
        password: String,
    },
    /// The address the client's browser was sent back to (`…/nativeclient?code=…`).
    EntraRedirect { url: String },
    /// Stop signing in.
    Cancel,
}

impl std::fmt::Debug for DesktopAnswerParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match &self.answer {
            DesktopAnswer::Method { .. } => "method",
            DesktopAnswer::Certificate { .. } => "certificate",
            DesktopAnswer::Password { .. } => "password",
            DesktopAnswer::EntraRedirect { .. } => "entraRedirect",
            DesktopAnswer::Cancel => "cancel",
        };
        f.debug_struct("DesktopAnswerParams").field("desktop", &self.desktop).field("answer", &kind).finish()
    }
}

/// `hub/desktop/answer` params.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAnswerParams {
    #[serde(flatten)]
    pub desktop: DesktopRef,
    pub answer: DesktopAnswer,
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// One input event, in desktop pixels and PC/AT set-1 scancodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DesktopInput {
    Move { x: u16, y: u16 },
    Button { button: DesktopButton, down: bool },
    /// Positive is up (or right); 120 units per notch.
    Wheel { vertical: bool, units: i16 },
    /// A set-1 scancode; extended keys carry `0xE0` in the high byte.
    Key { scancode: u16, down: bool },
    /// One frame of changed fingers (touch mode, MS-RDPEI), each with a stable id; ignored while
    /// the entry's `touch` is false.
    Touch { contacts: Vec<DesktopTouchContact> },
    /// Text from a soft keyboard or an input method, sent as Unicode key events.
    Text { text: String },
    /// Release every key and button held (focus left the desktop).
    ReleaseAll,
}

/// Where a finger is in a touch frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopTouchPhase {
    Started,
    Moved,
    Ended,
    Canceled,
}

/// One finger, in desktop pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopTouchContact {
    pub id: u64,
    pub x: u16,
    pub y: u16,
    pub phase: DesktopTouchPhase,
}

/// `hub/desktop/input` (interactive class): this client's input, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopInputParams {
    pub stream: StreamId,
    pub inputs: Vec<DesktopInput>,
}

/// `hub/desktop/resize`: this client's area changed (it becomes the driver).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopResizeParams {
    pub stream: StreamId,
    pub width: u16,
    pub height: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
}

/// `hub/desktop/frameAck`, `hub/desktop/hide`: about this client's picture stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStreamParams {
    pub stream: StreamId,
}

/// `hub/targetBrowser/pictures` (P748): this client's cast `cast` on `target` takes its pictures
/// as a desktop picture stream (adaptive tiles, atomic, paced as asked) instead of JPEG frames.
/// The cast must be started (`targetBrowser/cast`) by the same client. Acknowledgements and
/// hiding use `hub/desktop/frameAck` and `hub/desktop/hide` with the returned stream. A hub
/// without it answers `method_not_found` and the frames stay JPEG.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserPicturesParams {
    pub target: TargetId,
    pub cast: String,
    /// The viewer reassembles credited fragments (as `hub/desktop/open`'s `pacedPictures`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paced_pictures: bool,
}

/// `hub/targetBrowser/pictures` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetBrowserPicturesResult {
    pub stream: StreamId,
    /// Credited fragments confirmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paced_pictures: bool,
}

/// The header of a kind 1 or 2 band on a desktop stream, followed by `zstd(RGBA)` of the
/// rectangle, `width * 4` bytes per row. Little-endian, 13 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopFrame {
    /// The desktop's size; a change means the client resets its picture.
    pub screen_width: u16,
    pub screen_height: u16,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl DesktopFrame {
    /// A standalone rectangle or the final band of a picture.
    pub const KIND_RECT: u8 = 1;
    /// With atomicPictures only: another contiguous horizontal band follows.
    /// Each band carries its own complete header and zstd payload.
    pub const KIND_MORE: u8 = 2;
    /// One tile picture split into fixed-size pieces and a final short piece.
    pub const TILES_MORE: u8 = 3;
    pub const TILES_END: u8 = 4;
    pub const PIECE: usize = 512 * 1024;

    pub fn tile_piece(bytes: &[u8]) -> bool {
        match bytes.first() {
            Some(&Self::TILES_MORE) => bytes.len() == Self::PIECE + 1,
            Some(&Self::TILES_END) => (2..=Self::PIECE + 1).contains(&bytes.len()),
            _ => false,
        }
    }
    pub const HEADER_LEN: usize = 13;

    pub fn encode_header(&self, out: &mut Vec<u8>) {
        out.push(Self::KIND_RECT);
        for v in [self.screen_width, self.screen_height, self.x, self.y, self.width, self.height] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }

    /// The header and the compressed payload after it; `None` if this is not a rectangle frame.
    pub fn decode(bytes: &[u8]) -> Option<(Self, &[u8])> {
        if bytes.len() < Self::HEADER_LEN || !matches!(bytes[0], Self::KIND_RECT | Self::KIND_MORE) {
            return None;
        }
        let at = |i: usize| u16::from_le_bytes([bytes[1 + 2 * i], bytes[2 + 2 * i]]);
        let f = Self { screen_width: at(0), screen_height: at(1), x: at(2), y: at(3), width: at(4), height: at(5) };
        if u32::from(f.x) + u32::from(f.width) > u32::from(f.screen_width) || u32::from(f.y) + u32::from(f.height) > u32::from(f.screen_height) {
            return None;
        }
        Some((f, &bytes[Self::HEADER_LEN..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_header_round_trips_and_is_bounded() {
        let f = DesktopFrame { screen_width: 1280, screen_height: 800, x: 10, y: 20, width: 30, height: 40 };
        let mut b = Vec::new();
        f.encode_header(&mut b);
        b.extend_from_slice(b"payload");
        let (back, rest) = DesktopFrame::decode(&b).unwrap();
        assert_eq!(back, f);
        assert_eq!(rest, b"payload");
        let mut outside = Vec::new();
        DesktopFrame { x: 1270, ..f }.encode_header(&mut outside);
        assert!(DesktopFrame::decode(&outside).is_none(), "a rectangle past the screen is refused");
    }

    #[test]
    fn a_legacy_open_leaves_the_cursor_in_the_picture() {
        let mut wire = serde_json::json!({"target":"a","host":"h","port":3389,"width":800,"height":600});
        let mut open: DesktopOpenParams = serde_json::from_value(wire.clone()).unwrap();
        assert!(!open.client_pointer);
        assert_eq!(serde_json::to_value(&open).unwrap(), wire);
        open.client_pointer = true;
        wire["clientPointer"] = true.into();
        assert_eq!(serde_json::to_value(open).unwrap(), wire);
    }

    #[test]
    fn desktop_time_zone_is_optional_and_uses_viewer_offset() {
        #[derive(Deserialize)]
        struct LegacyOpen {
            host: String,
            width: u16,
        }
        let legacy = serde_json::json!({"target":"a","host":"h","port":3389,"width":800,"height":600});
        let mut params: DesktopOpenParams = serde_json::from_value(legacy.clone()).unwrap();
        assert!(params.time_zone.is_none());
        assert_eq!(serde_json::to_value(&params).unwrap(), legacy);

        params.time_zone = Some(DesktopTimeZone { iana: Some("America/Sao_Paulo".into()), offset_minutes: -180 });
        let wire = serde_json::to_value(&params).unwrap();
        assert_eq!(wire["timeZone"], serde_json::json!({"iana":"America/Sao_Paulo","offsetMinutes":-180}));
        assert_eq!(serde_json::from_value::<DesktopOpenParams>(wire.clone()).unwrap(), params);
        let older: LegacyOpen = serde_json::from_value(wire).unwrap();
        assert_eq!((older.host.as_str(), older.width), ("h", 800));
    }

    #[test]
    fn a_password_answer_is_not_printed() {
        let p = DesktopAnswerParams {
            desktop: DesktopRef { target: TargetId("t".into()), host: "h".into(), port: 3389 },
            answer: DesktopAnswer::Password { user_name: "me".into(), password: "secret".into() },
        };
        assert!(!format!("{p:?}").contains("secret"));
        let wire = serde_json::to_value(&p).unwrap();
        assert_eq!(wire["answer"]["kind"], "password");
        assert_eq!(wire["answer"]["userName"], "me");
        assert_eq!(wire["host"], "h");
    }
}
