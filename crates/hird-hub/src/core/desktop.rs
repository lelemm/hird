//! Desktops (docs/18-desktop.md, P690–P698): remote desktops owned by the hub.
//!
//! One session per desktop, whoever shows it. The hub asks each target that has
//! `remoteDesktop` for its desktops (`desktop/endpoints`) and probes typed addresses
//! (`desktop/probe`). A session is a [`hird_rdp::Session`] on its own thread, fed from one
//! `tunnel/open` on the target's connection; its pictures go to every client that shows the
//! desktop as adaptive tiles or independent RGBA bands ([`attach::DesktopFrame`]), one picture in flight per
//! client, so a slow client gets fewer, merged frames rather than a backlog. Input from any
//! client goes to the session; the client that last interacted drives the size.
//!
//! What the hub remembers (the method, the user name — never a password —, the pinned
//! certificate, typed addresses) is in `<data>/desktop/servers.json`, user-only.

mod browser;
mod relay;
mod pacing;
mod tiles;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hird_protocol::attach::{
    DesktopAnswer, DesktopAnswerParams, DesktopButton, DesktopTouchPhase, DesktopChangedParams, DesktopEntry, DesktopFailure, DesktopFailureKind, DesktopFrame, DesktopInput, DesktopInputParams,
    DesktopListResult, DesktopOpenParams, DesktopOpenResult, DesktopRef, DesktopResizeParams, DesktopState, DesktopStreamParams,
};
use hird_protocol::methods::{DesktopEndpoints, DesktopEntraSignIn, DesktopProbe, StreamCredit, TunnelClose};
use hird_protocol::{
    DesktopCertificate, DesktopEndpointKind, DesktopEndpointsResult, DesktopEntraSignInParams, DesktopMethod, DesktopProbeParams, DesktopProbeResult, DesktopReach, StreamCreditParams, StreamId, TargetId, TunnelCloseParams,
    TunnelOpenParams, TunnelOpenResult,
};
use serde::{Deserialize, Serialize};

use super::{ClientKey, Core, CoreEvent, ErrorCode, ErrorObject, HashMap, Message, Pending, RpcId, Target, Value, attach, err, to_value};

/// With no client showing it, a session stays connected (output suppressed) this long.
const IDLE_DISCONNECT: Duration = Duration::from_secs(10 * 60);
/// What the target may send on a desktop's tunnel before the hub grants more.
const TUNNEL_CREDIT: u64 = 1024 * 1024;
/// zstd level for pictures: fast on both ends.
const FRAME_LEVEL: i32 = 1;

/// Events from a session's thread.
#[derive(Debug)]
pub(crate) enum Event {
    /// The session has something (bytes, a picture, a status change).
    Wake(DesktopRef),
    Encoded(StreamId, Arc<()>, tiles::Output),
    /// A browser cast's screen changed (P748).
    BrowserWake(StreamId),
    /// A proof-of-possession key for an Entra sign-in is made (off the core's thread), for attempt
    /// number `.1`.
    EntraKey(DesktopRef, u64, Result<Box<hird_rdp::entra::PopKey>, String>),
}

/// What is remembered about a desktop, on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Remembered {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<DesktopMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_name: Option<String>,
    /// Legacy endpoint-wide pin. An exact match on inspection can migrate it once. Keep the
    /// last trusted fingerprint here for older hubs reading the store after a downgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    method_pins: BTreeMap<DesktopMethod, String>,
    /// Typed by the user (kept even when the target does not list it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    saved: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    observe_teams: bool,
    /// Calls mode; wins over `observe_teams` (P725).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    teams_calls: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl Remembered {
    fn pin(&self, method: &DesktopMethod) -> Option<&String> {
        self.method_pins.get(method)
    }

    fn legacy_pin(&self) -> Option<&String> {
        self.method_pins.is_empty().then_some(self.pinned.as_ref()).flatten()
    }

    fn set_pin(&mut self, method: DesktopMethod, fingerprint: String) {
        self.pinned = Some(fingerprint.clone());
        self.method_pins.insert(method, fingerprint);
    }

    fn teams_mode(&self) -> attach::DesktopTeamsMode {
        use attach::DesktopTeamsMode as M;
        match (self.teams_calls, self.observe_teams) {
            (true, _) => M::Calls,
            (false, true) => M::Observe,
            _ => M::Off,
        }
    }

    fn set_teams_mode(&mut self, mode: attach::DesktopTeamsMode) {
        use attach::DesktopTeamsMode as M;
        self.observe_teams = mode == M::Observe;
        self.teams_calls = mode == M::Calls;
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    desktops: Vec<(DesktopRef, Remembered)>,
}

/// A client showing a desktop.
#[derive(Debug)]
struct Viewer {
    /// Keep a final close alive after revoking the old driver's payload queue.
    close_sender: Option<crate::client::RealtimeSender>,
    pacing: Option<pacing::Pictures>,
    client_pointer: bool,
    cursor: Option<hird_rdp::Cursor>,
    client: ClientKey,
    desktop: DesktopRef,
    atomic_pictures: bool,
    tiles: Option<tiles::Sender>,
    /// Outstanding acknowledgements: one per picture, or one per band on legacy viewers.
    in_flight: u32,
    /// What changed since the last picture it got.
    dirty: Option<hird_rdp::Rect>,
    width: u16,
    height: u16,
    /// Its screen's scale factor in percent, for Display Control.
    scale: Option<u32>,
}

impl Viewer {
    fn overlay<'a>(&self, cursor: &'a hird_rdp::Cursor) -> Option<&'a hird_rdp::Cursor> {
        (!self.client_pointer).then_some(cursor)
    }

    /// Never return the originating viewer's own coordinates. Send a shape
    /// only on change (including the first snapshot on a late join).
    fn pointer(&mut self, stream: StreamId, next: &hird_rdp::Cursor) -> Option<attach::DesktopPointerParams> {
        use attach::DesktopPointerShape;
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let old = self.cursor.as_ref();
        let moved = old.is_none_or(|c| c.position != next.position);
        let changed = old.is_none_or(|c| c.shape != next.shape);
        if !changed && !moved {
            return None;
        }
        if !self.client_pointer {
            for rect in [old.and_then(hird_rdp::Cursor::bounds), next.bounds()].into_iter().flatten() {
                self.dirty = Some(union(self.dirty, rect));
            }
        }
        self.cursor = Some(next.clone());
        if !self.client_pointer {
            return None;
        }
        let position = next.position.filter(|_| moved && next.source != Some(stream.0));
        let shape = changed.then(|| match &next.shape {
            hird_rdp::Shape::Arrow => DesktopPointerShape::Arrow,
            hird_rdp::Shape::Hidden => DesktopPointerShape::Hidden,
            hird_rdp::Shape::Bitmap(b) => DesktopPointerShape::Bitmap {
                width: b.width, height: b.height, hotspot: [b.hotspot_x, b.hotspot_y],
                rgba: STANDARD.encode(&b.bitmap_data),
            },
        });
        (position.is_some() || shape.is_some()).then_some(attach::DesktopPointerParams { stream, position, shape })
    }
}

/// A session and its tunnel.
struct Live {
    session: hird_rdp::Session,
    /// The tunnel on the target, once open.
    remote: Option<StreamId>,
    /// Bytes for the server written before the tunnel opened.
    early: Vec<Vec<u8>>,
    /// Coalesces wakes from the session's thread.
    woken: Arc<AtomicBool>,
    last: hird_rdp::Status,
    inspecting: bool,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live").field("remote", &self.remote).field("last", &self.last).finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Desk {
    kind: DesktopEndpointKind,
    probe: Option<DesktopProbeResult>,
    remembered: Remembered,
    state: DesktopState,
    failure: Option<DesktopFailure>,
    live: Option<Live>,
    /// Listed by its target's last `desktop/endpoints`.
    discovered: bool,
    /// Since when no client shows it.
    unwatched_since: Option<Instant>,
    /// The initiating viewer’s civil time, held through sign-in and method changes.
    time_zone: Option<hird_rdp::ViewerTimeZone>,
    /// The method chosen for the attempt in progress.
    method: Option<DesktopMethod>,
    driver: Option<StreamId>,
    relay: Option<relay::Relay>,
    /// The key an Entra sign-in in progress binds its token to; held in memory only.
    entra_key: Option<Box<hird_rdp::entra::PopKey>>,
    /// Which Entra attempt is current: a key or a token from an older one (cancelled, or the
    /// method changed) is discarded.
    entra_attempt: u64,
    /// Which connection attempt is current: a tunnel answer for an older one is discarded.
    connect_attempt: u64,
    /// Identifies the discovery probe for the current explicit open.
    probe_attempt: u64,
    /// The machine's identity as its target reported it (hashed).
    machine_id: Option<String>,
    /// The certificate a session was shown instead of the pinned one: the user is asked about
    /// this one, not the probe's (P695). Only while `NeedsCertificate`.
    presented: Option<DesktopCertificate>,
}

impl Desk {
    fn set_state(&mut self, state: DesktopState, failure: Option<DesktopFailure>) {
        // A certificate can change between probe and connect. Re-probe on retry
        // so the user sees the new fingerprint before another password prompt.
        if failure.as_ref().is_some_and(|f| f.seen_certificate.is_some()) {
            self.probe = None;
        }
        if state != DesktopState::NeedsCertificate {
            self.presented = None;
        }
        if matches!(state, DesktopState::Idle | DesktopState::Failed | DesktopState::Unavailable) {
            self.relay = None;
        }
        self.state = state;
        self.failure = failure;
    }

    fn reachability_failed(&self) -> bool {
        self.state == DesktopState::Unavailable
            || self.failure.as_ref().is_some_and(|f| f.kind == DesktopFailureKind::Unreachable)
            || self.probe.as_ref().is_some_and(|p| p.reach != DesktopReach::Rdp)
    }

    fn reset_for_open(&mut self) {
        self.method = None;
        if self.reachability_failed()
            || self.failure.as_ref().is_some_and(|f| f.kind == DesktopFailureKind::Negotiation)
            || self.probe.as_ref().is_some_and(|p| choose(p, None).is_none())
        {
            self.probe = None;
        }
    }

    /// Scope first trust to the inspected method. A legacy pin must match the actual TLS
    /// certificate. For a never-pinned discovered endpoint the probe can bootstrap trust
    /// only if the inspection presents that exact certificate.
    fn inspection_trusted(&self, fingerprint: &str) -> bool {
        let bootstrap = self.remembered.legacy_pin().map(String::as_str).or_else(|| {
            if !matches!(self.kind, DesktopEndpointKind::ThisMachine | DesktopEndpointKind::WindowsHost) || self.remembered.pinned.is_some() {
                return None;
            }
            self.probe.as_ref()?.certificate.as_ref().map(|c| c.sha256.as_str())
        });
        bootstrap.is_some_and(|pin| pin.eq_ignore_ascii_case(fingerprint))
    }

    fn pin_presented(&mut self, fingerprint: String) -> bool {
        let Some(method) = self.method.clone() else { return false };
        if !self.presented.as_ref().is_some_and(|c| c.sha256.eq_ignore_ascii_case(&fingerprint)) {
            return false;
        }
        self.remembered.set_pin(method, fingerprint);
        self.presented = None;
        true
    }

    fn new(kind: DesktopEndpointKind, remembered: Remembered) -> Self {
        Self { kind, probe: None, remembered, state: DesktopState::Idle, failure: None, live: None, discovered: false, unwatched_since: None, time_zone: None, method: None, driver: None, relay: None, entra_key: None, entra_attempt: 0, connect_attempt: 0, probe_attempt: 0, machine_id: None, presented: None }
    }
}

#[derive(Debug, Default)]
pub(super) struct Desktops {
    desks: BTreeMap<DesktopRef, Desk>,
    viewers: HashMap<StreamId, Viewer>,
    /// Browser casts shown as desktop pictures (P748), by picture stream.
    browser: HashMap<StreamId, browser::BrowserViewer>,
    /// The tunnel stream on a target → its desktop.
    remotes: HashMap<(TargetId, StreamId), DesktopRef>,
    path: Option<PathBuf>,
    loaded: bool,
}

fn failure(kind: DesktopFailureKind, message: impl Into<String>) -> DesktopFailure {
    DesktopFailure { kind, code: None, detail: None, message: message.into(), seen_certificate: None, seen_name: None }
}

/// The method to use: the remembered one if the server still accepts it, else the first
/// accepted in the order of P692 (password, Entra, sign in on the remote screen).
fn choose(probe: &DesktopProbeResult, remembered: Option<&DesktopMethod>) -> Option<DesktopMethod> {
    let accepted = |m: &DesktopMethod| security_protocol(m).is_some() && probe.methods.iter().any(|a| a.accepted && &a.method == m);
    if let Some(m) = remembered.filter(|m| accepted(m)) {
        return Some(m.clone());
    }
    [DesktopMethod::Nla, DesktopMethod::Entra, DesktopMethod::Tls].into_iter().find(|m| accepted(m))
}

fn security_protocol(method: &DesktopMethod) -> Option<hird_rdp::SecurityProtocol> {
    use hird_rdp::SecurityProtocol as Protocol;
    match method {
        DesktopMethod::Nla => Some(Protocol::Nla),
        DesktopMethod::Entra => Some(Protocol::Entra),
        DesktopMethod::Tls => Some(Protocol::Tls),
        _ => None,
    }
}

/// A session's typed failure as clients see it.
fn failure_of(f: &hird_rdp::Failure) -> DesktopFailure {
    {
        use hird_rdp::Failure as F;
        let mut out = failure(DesktopFailureKind::Other, f.to_string());
        match f {
            F::Negotiation { code } => (out.kind, out.code) = (DesktopFailureKind::Negotiation, Some(*code)),
            F::SignInRefused => out.kind = DesktopFailureKind::SignInRefused,
            F::PasswordExpired => out.kind = DesktopFailureKind::PasswordExpired,
            F::AccountRestricted { nstatus } => (out.kind, out.code) = (DesktopFailureKind::AccountRestricted, Some(*nstatus)),
            F::Credssp { status, nstatus, .. } => (out.kind, out.code, out.detail) = (DesktopFailureKind::Credssp, Some(*status), *nstatus),
            F::Entra { hresult } => (out.kind, out.code) = (DesktopFailureKind::Entra, Some(*hresult)),
            F::CertificateChanged { seen, name } => {
                out.kind = DesktopFailureKind::CertificateChanged;
                out.seen_certificate = Some(seen.clone());
                out.seen_name.clone_from(name);
            }
            F::Ended { .. } => out.kind = DesktopFailureKind::Ended,
            F::ConnectionLost => out.kind = DesktopFailureKind::ConnectionLost,
            F::Other(_) => {}
        }
        out
    }
}

fn rdp_input(input: &DesktopInput) -> hird_rdp::Input {
    use hird_rdp::{Button, Input};
    match input {
        DesktopInput::Move { x, y } => Input::Move { x: *x, y: *y },
        DesktopInput::Button { button, down } => {
            let button = match button {
                DesktopButton::Left => Button::Left,
                DesktopButton::Middle => Button::Middle,
                DesktopButton::Right => Button::Right,
                DesktopButton::Back => Button::Back,
                DesktopButton::Forward => Button::Forward,
            };
            Input::Button { button, down: *down }
        }
        DesktopInput::Wheel { vertical, units } => Input::Wheel { vertical: *vertical, units: *units },
        DesktopInput::Key { scancode, down } => Input::Key { scancode: *scancode, down: *down },
        DesktopInput::Touch { contacts } => Input::Touch {
            contacts: contacts
                .iter()
                .map(|c| hird_rdp::TouchContact {
                    id: c.id,
                    x: c.x,
                    y: c.y,
                    phase: match c.phase {
                        DesktopTouchPhase::Started => hird_rdp::TouchPhase::Started,
                        DesktopTouchPhase::Moved => hird_rdp::TouchPhase::Moved,
                        DesktopTouchPhase::Ended => hird_rdp::TouchPhase::Ended,
                        DesktopTouchPhase::Canceled => hird_rdp::TouchPhase::Canceled,
                    },
                })
                .collect(),
        },
        DesktopInput::Text { text } => Input::Text(text.clone()),
        DesktopInput::ReleaseAll => Input::ReleaseAll,
    }
}

/// Raw RGBA bytes per tile: its zstd output stays well under the 1 MiB wire frame limit even
/// when the pixels do not compress at all.
const TILE_RAW_BYTES: usize = 512 * 1024;

/// The changed rectangle as frames of horizontal bands, each under the frame limit.
fn encode_frames(screen: &hird_rdp::Screen, rect: hird_rdp::Rect, cursor: Option<&hird_rdp::Cursor>) -> Vec<Vec<u8>> {
    let (top, bottom) = (rect.top.min(screen.height), rect.bottom.min(screen.height));
    let (left, right) = (rect.left.min(screen.width), rect.right.min(screen.width));
    if right <= left || bottom <= top {
        return Vec::new();
    }
    let row = usize::from(right - left) * 4;
    let rows = u16::try_from((TILE_RAW_BYTES / row).max(1)).unwrap_or(u16::MAX);
    let mut frames = Vec::new();
    let mut y = top;
    while y < bottom {
        let end = y.saturating_add(rows).min(bottom);
        let Some(f) = encode_frame(screen, hird_rdp::Rect { left, top: y, right, bottom: end }, cursor) else {
            return Vec::new();
        };
        frames.push(f);
        y = end;
    }
    frames
}

/// The changed rectangle of `screen`, as a frame: header and zstd(RGBA rows).
fn encode_frame(screen: &hird_rdp::Screen, rect: hird_rdp::Rect, cursor: Option<&hird_rdp::Cursor>) -> Option<Vec<u8>> {
    let (left, top) = (rect.left.min(screen.width), rect.top.min(screen.height));
    let (right, bottom) = (rect.right.min(screen.width), rect.bottom.min(screen.height));
    if right <= left || bottom <= top {
        return None;
    }
    let row = usize::from(screen.width) * 4;
    let mut pixels = Vec::with_capacity(usize::from(right - left) * usize::from(bottom - top) * 4);
    for y in usize::from(top)..usize::from(bottom) {
        pixels.extend_from_slice(&screen.rgba[y * row + usize::from(left) * 4..y * row + usize::from(right) * 4]);
    }
    if let Some(cursor) = cursor {
        cursor.overlay(hird_rdp::Rect { left, top, right, bottom }, &mut pixels);
    }
    let packed = zstd::bulk::compress(&pixels, FRAME_LEVEL).ok()?;
    let mut out = Vec::with_capacity(DesktopFrame::HEADER_LEN + packed.len());
    DesktopFrame { screen_width: screen.width, screen_height: screen.height, x: left, y: top, width: right - left, height: bottom - top }.encode_header(&mut out);
    out.extend_from_slice(&packed);
    Some(out)
}

/// The attach stream is ordered. The last band remains a standalone rectangle
/// so a new client also understands a hub that ignored its offer.
fn queue_picture(frames: Vec<Vec<u8>>, atomic: bool, mut send: impl FnMut(Vec<u8>) -> Result<(), ()>) -> u32 {
    let mut frames = frames.into_iter();
    let mut pending = 0;
    while let Some(mut frame) = frames.next() {
        let more = atomic && frames.len() > 0;
        if more {
            frame[0] = DesktopFrame::KIND_MORE;
        }
        if send(frame).is_err() {
            break;
        }
        if !more {
            pending += 1;
        }
    }
    pending
}

fn union(a: Option<hird_rdp::Rect>, b: hird_rdp::Rect) -> hird_rdp::Rect {
    a.map_or(b, |a| hird_rdp::Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) })
}

impl Desktops {
    fn store_path(data_dir: &Path) -> PathBuf {
        data_dir.join("desktop").join("servers.json")
    }

    fn load(&mut self, data_dir: &Path) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let path = Self::store_path(data_dir);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(store) = serde_json::from_str::<Store>(&text)
        {
            for (desktop, remembered) in store.desktops {
                let kind = if remembered.saved { DesktopEndpointKind::Typed } else { DesktopEndpointKind::Unknown("remembered".into()) };
                self.desks.insert(desktop, Desk::new(kind, remembered));
            }
        }
        self.path = Some(path);
    }

    /// Writes what is remembered (user-only). Small; written in place of the old file.
    fn save(&self) -> bool {
        let Some(path) = &self.path else { return false };
        let desktops: Vec<_> = self.desks.iter().filter(|(_, d)| d.remembered != Remembered::default()).map(|(r, d)| (r.clone(), d.remembered.clone())).collect();
        let Ok(text) = serde_json::to_string_pretty(&Store { desktops }) else { return false };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = path.with_extension("tmp");
        let written = {
            #[cfg(unix)]
            {
                use std::io::Write as _;
                use std::os::unix::fs::OpenOptionsExt as _;
                std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).and_then(|mut f| f.write_all(text.as_bytes()))
            }
            #[cfg(not(unix))]
            {
                std::fs::write(&tmp, &text)
            }
        };
        if written.and_then(|()| std::fs::rename(&tmp, path)).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        true
    }

    /// Another entry that is the same desktop and has a live session: both discovered, their
    /// targets report the same machine identity, and they present the same certificate. A
    /// certificate alone is not enough (two servers can present one).
    fn alias_with_session(&self, desktop: &DesktopRef) -> Option<DesktopRef> {
        let d = self.desks.get(desktop)?;
        let machine = d.machine_id.as_ref().filter(|_| d.discovered)?;
        let sha = d.probe.as_ref()?.certificate.as_ref()?.sha256.clone();
        self.desks
            .iter()
            .find(|(r, o)| {
                *r != desktop
                    && o.live.as_ref().is_some_and(|l| !l.inspecting)
                    && o.discovered
                    && o.machine_id.as_ref() == Some(machine)
                    && o.probe.as_ref().and_then(|p| p.certificate.as_ref()).is_some_and(|c| c.sha256.eq_ignore_ascii_case(&sha))
            })
            .map(|(r, _)| r.clone())
    }

    /// A reachable native route to the failed WSL host, confirmed by discovery's machine ID.
    fn native_route(&self, desktop: &DesktopRef) -> Option<&DesktopRef> {
        let d = self.desks.get(desktop)?;
        let machine = d.machine_id.as_ref().filter(|_| d.discovered && d.kind == DesktopEndpointKind::WindowsHost)?;
        self.desks.iter().find_map(|(r, other)| {
            (r.target != desktop.target
                && other.discovered
                && other.kind == DesktopEndpointKind::ThisMachine
                && other.machine_id.as_ref() == Some(machine)
                && other.probe.as_ref().is_some_and(|p| p.reach == DesktopReach::Rdp))
                .then_some(r)
        })
    }

    pub(super) fn entry(&self, desktop: &DesktopRef) -> Option<DesktopEntry> {
        let d = self.desks.get(desktop)?;
        let (width, height, resizable, touch) = match d.live.as_ref().map(|l| &l.last) {
            Some(hird_rdp::Status::Connected { width, height, resizable, touch, .. }) => (Some(*width), Some(*height), *resizable, *touch),
            _ => (None, None, false, false),
        };
        Some(DesktopEntry {
            desktop: desktop.clone(),
            kind: d.kind.clone(),
            name: d.probe.as_ref().and_then(|p| p.certificate.as_ref()).and_then(|c| c.name.clone()).or_else(|| d.remembered.name.clone()),
            probe: d.probe.clone(),
            method: d.method.clone().or_else(|| d.remembered.method.clone()),
            user_name: d.remembered.user_name.clone(),
            pinned: d.method.as_ref().or(d.remembered.method.as_ref()).and_then(|m| d.remembered.pin(m)).or_else(|| d.remembered.legacy_pin()).cloned(),
            presented: d.presented.clone(),
            state: d.state.clone(),
            failure: d.failure.clone(),
            width,
            height,
            resizable,
            touch,
            same_as: if d.live.is_none() { self.alias_with_session(desktop) } else { None },
            entra_url: None,
            saved: d.remembered.saved,
            observe_teams: d.remembered.teams_mode() != attach::DesktopTeamsMode::Off,
            teams_calls: Some(d.remembered.teams_calls),
            viewers: u32::try_from(self.viewers.values().filter(|v| &v.desktop == desktop).count()).unwrap_or(u32::MAX),
        })
    }

    pub(super) fn needs_you_refs(&self) -> std::collections::HashSet<DesktopRef> {
        self.desks
            .iter()
            .filter(|(_, d)| hird_core::desktops::mark(&d.state) == hird_core::attention::Mark::NeedsYou)
            .map(|(r, _)| r.clone())
            .collect()
    }
}

impl Core {
    fn desktops_loaded(&mut self) -> &mut Desktops {
        let data = self.cfg.paths.data_dir.clone();
        self.desktops.load(&data);
        &mut self.desktops
    }

    fn desktop_changed(&mut self, desktop: &DesktopRef) {
        let entry = self.desktops.entry(desktop);
        let needs_you = entry.as_ref().is_some_and(|e| hird_core::desktops::mark(&e.state) == hird_core::attention::Mark::NeedsYou);
        let params = DesktopChangedParams { desktop: entry, removed: None };
        self.notify_desktop_changed(desktop, needs_you, Message::notification(attach::names::DESKTOP_CHANGED, to_value(&params)));
    }

    fn desktop_set(&mut self, desktop: &DesktopRef, state: DesktopState, failure: Option<DesktopFailure>) {
        if let Some(d) = self.desktops.desks.get_mut(desktop) {
            d.set_state(state, failure);
        }
        self.desktop_changed(desktop);
    }

    /// A target that reaches desktops is ready: ask it for them.
    pub(super) fn desktops_target_ready(&mut self, target: &TargetId) {
        let allows = self.targets.get(target).and_then(|t| t.conn.as_ref()).and_then(|c| c.session.features()).is_some_and(|f| f.allows(&hird_protocol::Capability::RemoteDesktop));
        if allows {
            self.desktops_loaded();
            self.send::<DesktopEndpoints>(target, &hird_protocol::Empty {}, Pending::DesktopEndpoints);
        }
    }

    pub(super) fn desktop_endpoints_answered(&mut self, target: &TargetId, outcome: Result<Value, ErrorObject>) {
        let Ok(result) = outcome.and_then(|w| self.decode_typed::<DesktopEndpoints>(target, w)) else { return };
        let result: DesktopEndpointsResult = result;
        self.desktops_loaded();
        let mut changed = Vec::new();
        for d in self.desktops.desks.iter_mut().filter(|(r, _)| &r.target == target) {
            d.1.discovered = false;
        }
        for e in result.endpoints {
            let key = DesktopRef { target: target.clone(), host: e.host, port: e.port };
            let desk = self.desktops.desks.entry(key.clone()).or_insert_with(|| Desk::new(e.kind.clone(), Remembered::default()));
            desk.kind = e.kind;
            desk.discovered = true;
            desk.machine_id = e.machine_id;
            if desk.live.is_none() && matches!(desk.state, DesktopState::Idle | DesktopState::Failed | DesktopState::Unavailable) {
                desk.probe = Some(e.probe);
                if desk.state == DesktopState::Unavailable {
                    desk.set_state(DesktopState::Idle, None);
                }
            }
            changed.push(key);
        }
        for key in changed {
            self.desktop_changed(&key);
        }
    }

    /// `hub/desktop/list`.
    pub(super) fn desktop_list(&mut self) -> Result<Value, ErrorObject> {
        self.desktops_loaded();
        let desktops = self.desktops.desks.iter().filter(|(_, d)| d.discovered || d.remembered.saved).filter_map(|(r, _)| self.desktops.entry(r)).collect();
        Ok(to_value(&DesktopListResult { desktops }))
    }

    /// `hub/desktop/add`: save a typed address and probe it.
    pub(super) fn desktop_add(&mut self, client: ClientKey, id: &RpcId, desktop: &DesktopRef) -> Option<Result<Value, ErrorObject>> {
        self.desktops_loaded();
        let desk = self.desktops.desks.entry(desktop.clone()).or_insert_with(|| Desk::new(DesktopEndpointKind::Typed, Remembered::default()));
        if !desk.discovered {
            desk.kind = DesktopEndpointKind::Typed;
        }
        desk.remembered.saved = true;
        self.desktops.save();
        let params = DesktopProbeParams { host: desktop.host.clone(), port: desktop.port };
        if self.send::<DesktopProbe>(&desktop.target, &params, Pending::DesktopProbe { desktop: desktop.clone(), reply: Some((client, id.clone())), attempt: None }) {
            self.flush(&desktop.target);
            None
        } else {
            self.desktop_set(desktop, DesktopState::Unavailable, Some(failure(DesktopFailureKind::Unreachable, "The target is offline.")));
            Some(Err(err(ErrorCode::TargetOffline, "target offline")))
        }
    }

    /// `hub/desktop/remove`: forget a saved desktop and what was remembered about it.
    pub(super) fn desktop_remove(&mut self, desktop: &DesktopRef) -> Result<Value, ErrorObject> {
        self.desktops_loaded();
        self.desktop_end(desktop, None);
        let discovered = self.desktops.desks.get(desktop).is_some_and(|d| d.discovered);
        if discovered {
            if let Some(d) = self.desktops.desks.get_mut(desktop) {
                d.remembered = Remembered::default();
            }
            self.desktop_changed(desktop);
        } else {
            self.desktops.desks.remove(desktop);
            let params = DesktopChangedParams { desktop: None, removed: Some(desktop.clone()) };
            self.notify_desktop_changed(desktop, false, Message::notification(attach::names::DESKTOP_CHANGED, to_value(&params)));
        }
        self.desktops.save();
        Ok(Value::Object(serde_json::Map::new()))
    }

    pub(super) fn desktop_probed(&mut self, target: &TargetId, desktop: &DesktopRef, reply: Option<(ClientKey, RpcId)>, attempt: Option<u64>, outcome: Result<Value, ErrorObject>) {
        let current = self.desktops.desks.get(desktop).is_some_and(|d| match attempt {
            Some(attempt) => d.probe_attempt == attempt && d.state == DesktopState::Connecting && d.live.is_none(),
            None => d.live.is_none() && matches!(d.state, DesktopState::Idle | DesktopState::Failed | DesktopState::Unavailable),
        });
        if !current {
            if let Some((client, id)) = reply {
                let result = outcome.map(|_| to_value(&self.desktops.entry(desktop)));
                self.reply(client, id, result);
            }
            return;
        }
        let probed = outcome.and_then(|w| self.decode_typed::<DesktopProbe>(target, w));
        match probed {
            Ok(probe) => {
                if let Some(d) = self.desktops.desks.get_mut(desktop) {
                    if let Some(name) = probe.certificate.as_ref().and_then(|c| c.name.clone()) {
                        d.remembered.name = Some(name);
                    }
                    d.probe = Some(probe);
                }
                self.desktops.save();
                if let Some((client, id)) = reply {
                    let entry = self.desktops.entry(desktop);
                    self.reply(client, id, Ok(to_value(&entry)));
                }
                if attempt.is_some() {
                    self.desktop_advance(desktop);
                } else {
                    self.desktop_changed(desktop);
                }
            }
            Err(e) => {
                if let Some((client, id)) = reply {
                    self.reply(client, id, Err(e.clone()));
                }
                self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Unreachable, e.message)));
            }
        }
    }

    /// `hub/desktop/open`: this client shows the desktop; start the session if there is none.
    pub(super) fn desktop_open(&mut self, client: ClientKey, p: &DesktopOpenParams) -> Result<Value, ErrorObject> {
        self.desktops_loaded();
        let Some(d) = self.desktops.desks.get(&p.desktop) else {
            return Err(err(ErrorCode::InvalidParams, "unknown desktop"));
        };
        // One session per server: the same server reached another way joins the session it has.
        let desktop = if d.live.is_none() && !d.reachability_failed() { self.desktops.alias_with_session(&p.desktop).unwrap_or_else(|| p.desktop.clone()) } else { p.desktop.clone() };
        let stream = self.next_attach_stream();
        let adaptive = p.adaptive_tiles && p.atomic_pictures && p.client_pointer;
        let paced_pictures = p.paced_pictures && adaptive;
        self.desktops.viewers.insert(stream, Viewer {
            close_sender: None,
            pacing: paced_pictures.then(|| pacing::Pictures::adaptive(stream)),
            tiles: adaptive.then(tiles::Sender::default),
            atomic_pictures: p.atomic_pictures,
            client_pointer: p.client_pointer,
            cursor: None,
            client,
            desktop: desktop.clone(),
            in_flight: 0,
            dirty: None,
            width: p.width,
            height: p.height,
            scale: p.scale,
        });
        let p = DesktopOpenParams { desktop, ..p.clone() };
        let desk = self.desktops.desks.get_mut(&p.desktop).ok_or_else(|| err(ErrorCode::InvalidParams, "unknown desktop"))?;
        desk.unwatched_since = None;
        // A client joining a running session drives it from its first input on (P698); a session
        // it starts is sized to it.
        let starting = desk.live.is_none() && matches!(desk.state, DesktopState::Idle | DesktopState::Failed | DesktopState::Unavailable);
        // A pending relay grant belongs to its initiating viewer throughout sign-in.
        if desk.driver.is_none() || (desk.live.is_none() && desk.relay.is_none()) {
            desk.driver = Some(stream);
        }
        if starting {
            desk.time_zone = p.time_zone.as_ref()
                .filter(|zone| (-14 * 60..=14 * 60).contains(&zone.offset_minutes))
                .map(|zone| hird_rdp::ViewerTimeZone {
                    iana: zone.iana.as_ref().filter(|id| id.len() <= 255).cloned(),
                    offset_minutes: zone.offset_minutes,
                });
            // Calls need this setting, the viewer's offer, and the confirmation in the reply.
            // Any other relay-capable viewer, including an older one, only observes.
            let mode = desk.remembered.teams_mode();
            let calls = mode == attach::DesktopTeamsMode::Calls && p.teams_calls;
            desk.relay = (mode != attach::DesktopTeamsMode::Off && p.teams_relay).then(|| relay::Relay::new(client, stream, calls));
        }
        if let Some(live) = &desk.live {
            live.session.set_visible(true);
            if let Some(v) = self.desktops.viewers.get_mut(&stream) {
                // The whole picture, to start with: after the reply that names the stream.
                v.dirty = Some(hird_rdp::Rect { left: 0, top: 0, right: u16::MAX, bottom: u16::MAX });
            }
            let _ = self.tx.send(CoreEvent::Desktop(Event::Wake(p.desktop.clone())));
        } else if starting {
            desk.reset_for_open();
            self.desktop_advance(&p.desktop);
        }
        let entry = self.desktops.entry(&p.desktop).ok_or_else(|| err(ErrorCode::InvalidParams, "unknown desktop"))?;
        self.desktop_changed(&p.desktop);
        let relay = self.desktops.desks.get(&p.desktop).and_then(|d| d.relay.as_ref()).filter(|r| r.owner == stream);
        let relay_stream = relay.map(relay::Relay::stream);
        let teams_calls = relay.is_some_and(|r| r.calls);
        Ok(to_value(&DesktopOpenResult { stream, desktop: entry, relay_stream, teams_calls, paced_pictures }))
    }

    /// Moves a desktop to its next step.
    fn desktop_advance(&mut self, desktop: &DesktopRef) {
        let Some(d) = self.desktops.desks.get_mut(desktop) else { return };
        let Some(probe) = d.probe.as_ref() else {
            d.probe_attempt = d.probe_attempt.wrapping_add(1);
            let attempt = d.probe_attempt;
            let params = DesktopProbeParams { host: desktop.host.clone(), port: desktop.port };
            if self.send::<DesktopProbe>(&desktop.target, &params, Pending::DesktopProbe { desktop: desktop.clone(), reply: None, attempt: Some(attempt) }) {
                self.flush(&desktop.target);
                self.desktop_set(desktop, DesktopState::Connecting, None);
            } else {
                self.desktop_set(desktop, DesktopState::Unavailable, Some(failure(DesktopFailureKind::Unreachable, "The target is offline.")));
            }
            return;
        };
        if probe.reach != DesktopReach::Rdp {
            let mut message = probe.reason.clone().unwrap_or_else(|| "The desktop cannot be reached.".into());
            if let Some(target) = self.desktops.native_route(desktop).and_then(|r| self.targets.get(&r.target)).filter(|t| t.conn.as_ref().is_some_and(|c| c.ready)) {
                message.push_str(&format!(" Select This machine on {} to connect directly.", target.def.name));
            }
            self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Unreachable, message)));
            return;
        }
        let preferred = d.method.as_ref().or(d.remembered.method.as_ref());
        let Some(method) = choose(probe, preferred) else {
            let message = probe.reason.clone().unwrap_or_else(|| "This server accepts none of the ways HIRD signs in.".into());
            self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Negotiation, message)));
            return;
        };
        let Some(protocol) = security_protocol(&method) else { return };
        let pinned = d.remembered.pin(&method).is_some();
        d.method = Some(method.clone());
        if !pinned {
            self.desktop_connect(desktop, hird_rdp::Method::Inspect(protocol));
            return;
        }
        match method {
            DesktopMethod::Nla => self.desktop_set(desktop, DesktopState::NeedsPassword, None),
            DesktopMethod::Entra => self.desktop_entra_begin(desktop),
            DesktopMethod::Tls => self.desktop_connect(desktop, hird_rdp::Method::RemoteScreen),
            _ => {}
        }
    }

    /// Starts an Entra sign-in: the key first (RSA generation takes a while, off this thread).
    fn desktop_entra_begin(&mut self, desktop: &DesktopRef) {
        let can_host = self.targets.get(&desktop.target).and_then(|t| t.conn.as_ref()).and_then(|c| c.session.features()).is_some_and(|f| f.allows(&hird_protocol::Capability::EntraSignIn));
        if !can_host {
            self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Entra, "This server requires Microsoft Entra ID, and its target cannot show the sign-in page. Signing in from this device's browser is not built yet.")));
            return;
        }
        let attempt = self.desktop_entra_forget(desktop);
        self.desktop_set(desktop, DesktopState::NeedsEntra, None);
        let tx = self.tx.clone();
        let key = desktop.clone();
        let spawned = std::thread::Builder::new().name("hird-entra-key".into()).spawn(move || {
            let made = hird_rdp::entra::PopKey::generate().map(Box::new);
            let _ = tx.send(CoreEvent::Desktop(Event::EntraKey(key, attempt, made)));
        });
        if spawned.is_err() {
            self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Entra, "The sign-in key could not be made.")));
        }
    }

    /// Ends any Entra attempt in progress (its key is dropped, its answer will be ignored) and
    /// returns the number of the next one.
    fn desktop_entra_forget(&mut self, desktop: &DesktopRef) -> u64 {
        let Some(d) = self.desktops.desks.get_mut(desktop) else { return 0 };
        d.entra_key = None;
        d.entra_attempt = d.entra_attempt.wrapping_add(1);
        d.entra_attempt
    }

    fn desktop_entra_current(&self, desktop: &DesktopRef, attempt: u64) -> bool {
        self.desktops.desks.get(desktop).is_some_and(|d| d.entra_attempt == attempt && d.state == DesktopState::NeedsEntra && d.live.is_none())
    }

    fn desktop_entra_key(&mut self, desktop: &DesktopRef, attempt: u64, made: Result<Box<hird_rdp::entra::PopKey>, String>) {
        let still = self.desktop_entra_current(desktop, attempt);
        if !still {
            return;
        }
        let key = match made {
            Ok(k) => k,
            Err(e) => {
                self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Entra, e)));
                return;
            }
        };
        let Some(name) = self.desktops.desks.get(desktop).and_then(|d| d.probe.as_ref()).and_then(|p| p.certificate.as_ref()).and_then(|c| c.name.clone()) else {
            self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Entra, "The server's certificate has no name to sign in to.")));
            return;
        };
        let params = DesktopEntraSignInParams { resource: hird_rdp::entra::resource_for_name(&name), req_cnf: key.req_cnf(), authority: None, login_hint: None };
        if let Some(d) = self.desktops.desks.get_mut(desktop) {
            d.entra_key = Some(key);
        }
        if self.send::<DesktopEntraSignIn>(&desktop.target, &params, Pending::DesktopEntra { desktop: desktop.clone(), attempt }) {
            self.flush(&desktop.target);
        } else {
            self.desktop_set(desktop, DesktopState::Unavailable, Some(failure(DesktopFailureKind::Unreachable, "The target is offline.")));
        }
    }

    /// The target answered `desktop/entraSignIn`: connect with the token, or say why not.
    pub(super) fn desktop_entra_answered(&mut self, target: &TargetId, desktop: &DesktopRef, attempt: u64, outcome: Result<Value, ErrorObject>) {
        // Cancelled, disconnected or another method chosen since: drop the answer (and its token).
        if !self.desktop_entra_current(desktop, attempt) {
            return;
        }
        let key = self.desktops.desks.get_mut(desktop).and_then(|d| d.entra_key.take());
        match outcome.and_then(|w| self.decode_typed::<DesktopEntraSignIn>(target, w)) {
            Ok(signed) => {
                let Some(key) = key else { return };
                let login = hird_rdp::entra::EntraLogin { access_token: signed.access_token, resource: signed.resource, aad_nonce: signed.aad_nonce, key: *key };
                self.desktop_connect(desktop, hird_rdp::Method::Entra(Box::new(login)));
            }
            Err(e) => {
                self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Entra, e.message)));
            }
        }
    }

    /// `hub/desktop/answer`.
    pub(super) fn desktop_answer(&mut self, p: DesktopAnswerParams) -> Result<Value, ErrorObject> {
        self.desktops_loaded();
        let desktop = p.desktop;
        let Some(d) = self.desktops.desks.get_mut(&desktop) else { return Err(err(ErrorCode::InvalidParams, "unknown desktop")) };
        match p.answer {
            DesktopAnswer::Method { method } => {
                d.method = Some(method.clone());
                d.remembered.method = Some(method);
                // Picking a sign-in method before connecting keeps this open's grant.
                // A replacement session must never inherit a live endpoint.
                let pending = if d.live.is_none() { d.relay.take() } else { None };
                self.desktops.save();
                self.desktop_end(&desktop, None);
                if let Some(d) = self.desktops.desks.get_mut(&desktop) { d.relay = pending; }
                self.desktop_advance(&desktop);
            }
            DesktopAnswer::Certificate { sha256, accept } => {
                // Only while this prompt is open: a second client's or a late answer changes nothing.
                if d.state != DesktopState::NeedsCertificate {
                    return Err(err(ErrorCode::InvalidParams, "this desktop is not asking about a certificate"));
                }
                if !d.presented.as_ref().is_some_and(|c| c.sha256.eq_ignore_ascii_case(&sha256)) {
                    return Err(err(ErrorCode::InvalidParams, "this desktop is asking about another certificate"));
                }
                if !accept {
                    self.desktop_set(&desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::CertificateChanged, "The certificate was not trusted.")));
                } else if d.pin_presented(sha256) {
                    self.desktops.save();
                    self.desktop_advance(&desktop);
                }
            }
            DesktopAnswer::Password { user_name, password } => {
                if d.state != DesktopState::NeedsPassword {
                    return Err(err(ErrorCode::InvalidParams, "this desktop is not asking for a password"));
                }
                d.remembered.user_name = Some(user_name.clone());
                if d.remembered.method.is_none() {
                    d.remembered.method = Some(DesktopMethod::Nla);
                }
                self.desktops.save();
                self.desktop_connect(&desktop, hird_rdp::Method::Password(hird_rdp::Credentials { username: user_name, password }));
            }
            DesktopAnswer::EntraRedirect { .. } => return Err(err(ErrorCode::InvalidParams, "Entra sign-in is not built yet")),
            DesktopAnswer::Cancel => {
                self.desktop_end(&desktop, None);
                self.desktop_set(&desktop, DesktopState::Idle, None);
            }
        }
        Ok(Value::Object(serde_json::Map::new()))
    }

    /// Starts the session and opens its tunnel.
    fn desktop_connect(&mut self, desktop: &DesktopRef, method: hird_rdp::Method) {
        // The same machine may have got a session through another route meanwhile: join it
        // rather than start a second one, which would disconnect the first.
        if let Some(alias) = self.desktops.alias_with_session(desktop) {
            drop(method);
            if let Some(d) = self.desktops.desks.get_mut(desktop) { d.relay = None; d.driver = None; }
            let moved: Vec<StreamId> = self.desktops.viewers.iter().filter(|(_, v)| &v.desktop == desktop).map(|(s, _)| *s).collect();
            for s in &moved {
                if let Some(v) = self.desktops.viewers.get_mut(s) {
                    v.desktop = alias.clone();
                    v.cursor = None;
                    v.dirty = Some(hird_rdp::Rect { left: 0, top: 0, right: u16::MAX, bottom: u16::MAX });
                }
            }
            // The session may have had no viewer (output suppressed, idle timer running): it has one now.
            if !moved.is_empty()
                && let Some(d) = self.desktops.desks.get_mut(&alias)
            {
                d.unwatched_since = None;
                if let Some(l) = &d.live {
                    l.session.set_visible(true);
                }
            }
            self.desktop_set(desktop, DesktopState::Idle, None);
            self.desktop_changed(&alias);
            // Each window whose stream moved selects the session it now shows.
            if let Some(entry) = self.desktops.entry(&alias) {
                for s in moved {
                    if let Some(client) = self.desktops.viewers.get(&s).map(|v| v.client) {
                        let params = hird_protocol::attach::DesktopMovedParams { stream: s, desktop: entry.clone() };
                        self.send_to(client, Message::notification(attach::names::DESKTOP_MOVED, to_value(&params)));
                    }
                }
            }
            let _ = self.tx.send(CoreEvent::Desktop(Event::Wake(alias)));
            return;
        }
        let Some(d) = self.desktops.desks.get(desktop) else { return };
        if d.live.is_some() {
            // Never replace a running session: one session per desktop.
            return;
        }
        let size = d.driver.and_then(|s| self.desktops.viewers.get(&s)).map_or((1280, 800, None), |v| (v.width, v.height, v.scale));
        let inspecting = matches!(method, hird_rdp::Method::Inspect(_));
        let certificate = if inspecting {
            None
        } else {
            let Some(pin) = d.method.as_ref().and_then(|m| d.remembered.pin(m)) else {
                self.desktop_set(desktop, DesktopState::Failed, Some(failure(DesktopFailureKind::Other, "The desktop is missing a certificate pin.")));
                return;
            };
            Some(pin.clone())
        };
        let options = hird_rdp::Options {
            server_name: d.probe.as_ref().and_then(|p| p.certificate.as_ref()).and_then(|c| c.name.clone()).unwrap_or_else(|| desktop.host.clone()),
            width: size.0.clamp(200, 8192) & !1,
            height: size.1.clamp(200, 8192),
            client_name: "HIRD".into(),
            certificate,
            scale: size.2,
            time_zone: d.time_zone.clone(),
        };
        let woken = Arc::new(AtomicBool::new(false));
        let tx = self.tx.clone();
        let key = desktop.clone();
        let flag = woken.clone();
        let wake: hird_rdp::Wake = Arc::new(move || {
            if !flag.swap(true, Ordering::AcqRel) {
                let _ = tx.send(CoreEvent::Desktop(Event::Wake(key.clone())));
            }
        });
        let relay = if inspecting { None } else { self.desktops.start_relay(desktop) };
        let session = hird_rdp::Session::start_with_relay(options, method, wake, relay);
        if let Some(d) = self.desktops.desks.get_mut(desktop) {
            d.live = Some(Live { session, remote: None, early: Vec::new(), woken, last: hird_rdp::Status::Connecting, inspecting });
        }
        self.desktop_viewers_restart(desktop);
        let params = TunnelOpenParams { host: Some(desktop.host.clone()), port: desktop.port, initial_credit: TUNNEL_CREDIT, opaque: true };
        let attempt = self.desktops.desks.get_mut(desktop).map_or(0, |d| {
            d.connect_attempt = d.connect_attempt.wrapping_add(1);
            d.connect_attempt
        });
        if self.open_tunnel(&desktop.target, &params, super::tunnel::TunnelOwner::Desktop { desktop: desktop.clone(), attempt }) {
            self.flush(&desktop.target);
            self.desktop_set(desktop, DesktopState::Connecting, None);
        } else {
            self.desktop_end(desktop, Some(failure(DesktopFailureKind::Unreachable, "The target is offline.")));
        }
    }

    /// The target opened a desktop's tunnel (its stream is registered and opaque).
    pub(super) fn desktop_tunnel_opened(&mut self, target: &TargetId, desktop: &DesktopRef, attempt: u64, opened: Result<TunnelOpenResult, ErrorObject>) {
        // An answer for an attempt that was cancelled or replaced since changes nothing.
        let wanted = self.desktops.desks.get(desktop).is_some_and(|d| d.connect_attempt == attempt && d.live.as_ref().is_some_and(|l| l.remote.is_none()));
        let opened = match opened {
            Ok(o) => o,
            Err(e) => {
                if wanted {
                    self.desktop_end(desktop, Some(failure(DesktopFailureKind::Unreachable, e.message)));
                }
                return;
            }
        };
        if !wanted {
            if let Some(c) = self.targets.get_mut(target).and_then(Target::ready_conn) {
                c.cancel_tunnel(opened.stream);
                let _ = c.session.notify::<TunnelClose>(&TunnelCloseParams { stream: opened.stream, reason: None });
            }
            self.flush(target);
            return;
        }
        self.desktops.remotes.insert((target.clone(), opened.stream), desktop.clone());
        let early = self.desktops.desks.get_mut(desktop).and_then(|d| d.live.as_mut()).map(|l| {
            l.remote = Some(opened.stream);
            std::mem::take(&mut l.early)
        });
        if let Some(c) = self.targets.get_mut(target).and_then(Target::ready_conn) {
            for chunk in early.unwrap_or_default() {
                let _ = c.session.send_data(opened.stream, chunk);
            }
        }
        self.flush(target);
        self.desktop_pump(desktop);
    }

    pub(super) fn desktop_event(&mut self, event: Event) {
        match event {
            Event::BrowserWake(stream) => self.browser_pictures_decoded(stream),
            Event::Encoded(stream, generation, result) => {
                let Some(v) = self.desktops.viewers.get_mut(&stream) else {
                    self.browser_pictures_encoded(stream, &generation, result);
                    return;
                };
                let Some(sender) = v.tiles.as_mut().filter(|s| s.current(&generation)) else { return };
                let Some(c) = self.clients.get(&v.client) else { return };
                match sender.finish(result, |frame| match &mut v.pacing { Some(p) => p.send(&c.tx, frame), None => c.tx.opaque_data(stream, frame) }) {
                    Some(true) => v.in_flight = 1,
                    Some(false) => {
                        let desktop = v.desktop.clone();
                        self.desktop_pictures(&desktop);
                    }
                    None => {
                        // No partial picture was issued. Fall back to independent lossless bands.
                        v.tiles = None;
                        v.dirty = Some(tiles::FULL);
                        let desktop = v.desktop.clone();
                        self.desktop_pictures(&desktop);
                    }
                }
            }
            Event::Wake(desktop) => {
                if let Some(l) = self.desktops.desks.get(&desktop).and_then(|d| d.live.as_ref()) {
                    l.woken.store(false, Ordering::Release);
                }
                self.desktop_pump(&desktop);
            }
            Event::EntraKey(desktop, attempt, made) => self.desktop_entra_key(&desktop, attempt, made),
        }
    }

    /// Moves bytes, credit, status and pictures after the session woke.
    fn desktop_pump(&mut self, desktop: &DesktopRef) {
        self.desktop_pump_relay(desktop);
        let Some(live) = self.desktops.desks.get_mut(desktop).and_then(|d| d.live.as_mut()) else { return };
        // Read status first so a finished inspection's final TLS record is drained before
        // closing its tunnel, even when the worker completed during this pump.
        let status = live.session.status();
        let outgoing = live.session.take_outgoing();
        let consumed = live.session.take_consumed();
        let remote = live.remote;
        let changed = status != live.last;
        live.last = status.clone();
        match remote {
            Some(remote) => {
                if let Some(c) = self.targets.get_mut(&desktop.target).and_then(Target::ready_conn) {
                    for chunk in outgoing {
                        let _ = c.session.send_data(remote, chunk);
                    }
                    if consumed > 0 {
                        let _ = c.session.notify::<StreamCredit>(&StreamCreditParams { stream: remote, bytes: consumed });
                    }
                }
                self.flush(&desktop.target);
            }
            None => live.early.extend(outgoing),
        }
        if changed {
            match status {
                hird_rdp::Status::Connecting => {}
                hird_rdp::Status::Inspected { sha256, name } => {
                    let pending_relay = self.desktops.desks.get_mut(desktop).and_then(|d| d.relay.take());
                    self.desktop_end(desktop, None);
                    let Some(d) = self.desktops.desks.get_mut(desktop) else { return };
                    d.relay = pending_relay;
                    let trusted = d.inspection_trusted(&sha256);
                    d.presented = Some(DesktopCertificate { name, dns_names: Vec::new(), sha256: sha256.clone(), not_after: None });
                    if trusted && d.pin_presented(sha256) {
                        self.desktops.save();
                        self.desktop_advance(desktop);
                    } else {
                        self.desktop_set(desktop, DesktopState::NeedsCertificate, None);
                    }
                    return;
                }
                hird_rdp::Status::Connected { .. } => self.desktop_set(desktop, DesktopState::Connected, None),
                hird_rdp::Status::Closed(reason) => {
                    // The session was shown another certificate than the pinned one, before any
                    // credential: stop and ask about that one (P695). The probe's is only a hint.
                    if let Some(hird_rdp::Failure::CertificateChanged { seen, name }) = &reason {
                        let presented = DesktopCertificate { name: name.clone(), dns_names: Vec::new(), sha256: seen.clone(), not_after: None };
                        self.desktop_end(desktop, None);
                        if let Some(d) = self.desktops.desks.get_mut(desktop) {
                            d.presented = Some(presented);
                        }
                        self.desktop_set(desktop, DesktopState::NeedsCertificate, None);
                        return;
                    }
                    // A policy that refuses the password path (NTLM, SEC_E_UNSUPPORTED_FUNCTION):
                    // the server requires Entra when it accepts it (P692, the owner's rule).
                    let ntlm_refused = matches!(reason, Some(hird_rdp::Failure::Credssp { status: 0x8009_0302, .. }));
                    let entra_accepted = self.desktops.desks.get(desktop).and_then(|d| d.probe.as_ref()).is_some_and(|p| p.methods.iter().any(|m| m.accepted && m.method == DesktopMethod::Entra));
                    self.desktop_end(desktop, reason.as_ref().map(failure_of));
                    if ntlm_refused && entra_accepted {
                        if let Some(d) = self.desktops.desks.get_mut(desktop) {
                            d.method = Some(DesktopMethod::Entra);
                        }
                        self.desktop_advance(desktop);
                    }
                    return;
                }
            }
        }
        self.desktop_pictures(desktop);
    }

    /// Sends each viewer with nothing in flight what changed since its last picture.
    fn desktop_pictures(&mut self, desktop: &DesktopRef) {
        let Some(live) = self.desktops.desks.get(desktop).and_then(|d| d.live.as_ref()) else { return };
        let (fresh, cursor) = live.session.with_screen(|s| (s.take_dirty(), s.pointer.cursor.clone()));
        let streams: Vec<StreamId> = self.desktops.viewers.iter().filter(|(_, v)| &v.desktop == desktop).map(|(s, _)| *s).collect();
        for stream in streams {
            let Some(v) = self.desktops.viewers.get_mut(&stream) else { continue };
            if let Some(pointer) = v.pointer(stream, &cursor)
                && let Some(c) = self.clients.get(&v.client)
            {
                let _ = c.tx.send(Message::notification(attach::names::DESKTOP_POINTER, to_value(&pointer)));
            }
            if let Some(rect) = fresh {
                v.dirty = Some(union(v.dirty, rect));
            }
            if v.in_flight > 0 || v.pacing.as_ref().is_some_and(pacing::Pictures::pending) {
                continue;
            }
            if let Some(sender) = &mut v.tiles {
                let lean = v.pacing.as_ref().is_some_and(pacing::Pictures::lean);
                let refine_budget = v.pacing.as_ref().and_then(pacing::Pictures::refine_budget);
                if sender.schedule(stream, &mut v.dirty, live.session.screen_reader(), &self.tx, lean, refine_budget, false) {
                    continue;
                }
                v.tiles = None;
                v.dirty = Some(tiles::FULL);
            }
            let Some(rect) = v.dirty.take() else { continue };
            let client = v.client;
            let frames = live.session.with_screen(|s| encode_frames(s, rect, v.overlay(&cursor)));
            let Some(c) = self.clients.get(&client) else { continue };
            v.in_flight = queue_picture(frames, v.atomic_pictures, |f| match &mut v.pacing { Some(p) => p.send(&c.tx, f), None => c.tx.opaque_data(stream, f) });
        }
    }

    /// Bytes from the target on a desktop's tunnel. Whether it was one.
    pub(super) fn desktop_tunnel_data(&mut self, target: &TargetId, remote: StreamId, bytes: Vec<u8>) -> bool {
        let Some(desktop) = self.desktops.remotes.get(&(target.clone(), remote)) else { return false };
        if let Some(l) = self.desktops.desks.get(desktop).and_then(|d| d.live.as_ref()) {
            l.session.feed(bytes);
        }
        true
    }

    /// The target closed a desktop's tunnel. Whether it was one.
    pub(super) fn desktop_tunnel_closed(&mut self, target: &TargetId, remote: StreamId) -> bool {
        let Some(desktop) = self.desktops.remotes.get(&(target.clone(), remote)).cloned() else { return false };
        if let Some(l) = self.desktops.desks.get(&desktop).and_then(|d| d.live.as_ref()) {
            l.session.end_of_stream();
        }
        true
    }

    /// Ends a desktop's session (and tunnel); `failure`: why, else it went back to idle.
    fn desktop_end(&mut self, desktop: &DesktopRef, why: Option<DesktopFailure>) {
        self.desktop_entra_forget(desktop);
        self.desktop_viewers_restart(desktop);
        let Some(d) = self.desktops.desks.get_mut(desktop) else { return };
        d.relay = None;
        let Some(live) = d.live.take() else {
            // A sign-in step in progress (password, certificate, Entra) ends too.
            let state = if why.is_some() { DesktopState::Failed } else { DesktopState::Idle };
            self.desktop_set(desktop, state, why);
            return;
        };
        live.session.close();
        if let Some(remote) = live.remote {
            self.desktops.remotes.remove(&(desktop.target.clone(), remote));
            if let Some(c) = self.targets.get_mut(&desktop.target).and_then(|t| t.conn.as_mut()) {
                c.cancel_tunnel(remote);
                let _ = c.session.notify::<TunnelClose>(&TunnelCloseParams { stream: remote, reason: None });
            }
            self.flush(&desktop.target);
        }
        let state = if why.is_some() { DesktopState::Failed } else { DesktopState::Idle };
        self.desktop_set(desktop, state, why);
    }

    /// The session's pictures start over: nothing in flight is awaited any more (a client may
    /// have dropped its decoder and those tiles), and the next session sends a whole picture.
    fn desktop_viewers_restart(&mut self, desktop: &DesktopRef) {
        for v in self.desktops.viewers.values_mut().filter(|v| &v.desktop == desktop) {
            v.in_flight = 0;
            if let Some(sender) = &mut v.tiles { *sender = tiles::Sender::default(); }
            v.cursor = None;
            v.dirty = Some(hird_rdp::Rect { left: 0, top: 0, right: u16::MAX, bottom: u16::MAX });
        }
    }

    /// `hub/desktop/input`.
    pub(super) fn desktop_input(&mut self, client: ClientKey, p: &DesktopInputParams) -> Result<Value, ErrorObject> {
        let Some(v) = self.desktops.viewers.get(&p.stream).filter(|v| v.client == client) else { return Err(err(ErrorCode::InvalidParams, "unknown desktop stream")) };
        let desktop = v.desktop.clone();
        let Some(d) = self.desktops.desks.get_mut(&desktop) else { return Err(err(ErrorCode::InvalidParams, "unknown desktop")) };
        let size = (v.width, v.height, v.scale);
        if let Some(l) = &d.live {
            for input in p.inputs.iter().map(rdp_input) {
                l.session.input_from(input, Some(p.stream.0));
            }
            // The client that last interacted drives the size (P698).
            if d.driver != Some(p.stream) {
                l.session.resize_scaled(size.0, size.1, size.2);
            }
        }
        self.desktop_set_driver(&desktop, p.stream);
        Ok(Value::Object(serde_json::Map::new()))
    }

    /// `hub/desktop/resize`: this client's area changed; it drives the size.
    pub(super) fn desktop_resize(&mut self, client: ClientKey, p: &DesktopResizeParams) -> Result<Value, ErrorObject> {
        let Some(v) = self.desktops.viewers.get_mut(&p.stream).filter(|v| v.client == client) else { return Err(err(ErrorCode::InvalidParams, "unknown desktop stream")) };
        (v.width, v.height) = (p.width, p.height);
        if p.scale.is_some() {
            v.scale = p.scale;
        }
        let scale = v.scale;
        let desktop = v.desktop.clone();
        self.desktop_set_driver(&desktop, p.stream);
        if let Some(l) = self.desktops.desks.get(&desktop).and_then(|d| d.live.as_ref()) {
            l.session.resize_scaled(p.width, p.height, scale);
        }
        Ok(Value::Object(serde_json::Map::new()))
    }

    pub(super) fn picture_credit(&mut self, client: ClientKey, stream: StreamId, bytes: &[u8]) {
        let picture = StreamId(stream.0 & attach::STREAM_MASK);
        if self.browser_pictures_credit(client, picture, bytes) {
            return;
        }
        if let Some(v) = self.desktops.viewers.get_mut(&picture).filter(|v| v.client == client)
            && let Some(p) = &mut v.pacing
            && let Some(c) = self.clients.get(&client)
        {
            p.credit(&c.tx, bytes);
            // A reconnect can retire the old picture ACK while its last
            // fragments are draining. A full redraw is now safe to start.
            if !p.pending() && v.in_flight == 0 && v.dirty.is_some() {
                let desktop = v.desktop.clone();
                self.desktop_pictures(&desktop);
            }
        }
    }

    /// `hub/desktop/frameAck`.
    pub(super) fn desktop_frame_ack(&mut self, client: ClientKey, p: &DesktopStreamParams) {
        let Some(v) = self.desktops.viewers.get_mut(&p.stream).filter(|v| v.client == client) else { return };
        if v.pacing.as_ref().is_some_and(pacing::Pictures::pending) { return; }
        v.in_flight = v.in_flight.saturating_sub(1);
        let desktop = v.desktop.clone();
        self.desktop_pictures(&desktop);
    }

    /// `hub/desktop/hide`, or the client left.
    pub(super) fn desktop_hide(&mut self, stream: StreamId) {
        let Some(v) = self.desktops.viewers.remove(&stream) else { return };
        // A client that left (even abruptly) must not leave keys, buttons or fingers held.
        if let Some(l) = self.desktops.desks.get(&v.desktop).and_then(|d| d.live.as_ref()) {
            l.session.input(hird_rdp::Input::ReleaseAll);
        }
        let watched = self.desktops.viewers.values().any(|o| o.desktop == v.desktop);
        if let Some(d) = self.desktops.desks.get_mut(&v.desktop) {
            if d.relay.as_ref().is_some_and(|r| r.owner == stream) { d.relay = None; }
            if d.driver == Some(stream) {
                d.driver = self.desktops.viewers.iter().find(|(_, o)| o.desktop == v.desktop).map(|(s, _)| *s);
            }
            if !watched {
                d.unwatched_since = Some(Instant::now());
                if let Some(l) = &d.live {
                    l.session.set_visible(false);
                }
            }
        }
        self.desktop_changed(&v.desktop);
    }

    /// `hub/desktop/disconnect`.
    pub(super) fn desktop_disconnect(&mut self, desktop: &DesktopRef) -> Result<Value, ErrorObject> {
        self.desktop_end(desktop, None);
        Ok(Value::Object(serde_json::Map::new()))
    }

    pub(super) fn desktops_client_gone(&mut self, client: ClientKey) {
        let gone: Vec<StreamId> = self.desktops.viewers.iter().filter(|(_, v)| v.client == client).map(|(s, _)| *s).collect();
        for s in gone {
            self.desktop_hide(s);
        }
    }

    /// The target's connection closed: its sessions end, its desktops become unavailable.
    pub(super) fn desktops_target_gone(&mut self, target: &TargetId) {
        let keys: Vec<DesktopRef> = self.desktops.desks.keys().filter(|r| &r.target == target).cloned().collect();
        for key in keys {
            if let Some(d) = self.desktops.desks.get_mut(&key)
                && let Some(live) = d.live.take()
            {
                live.session.close();
                if let Some(remote) = live.remote {
                    self.desktops.remotes.remove(&(target.clone(), remote));
                }
            }
            self.desktop_set(&key, DesktopState::Unavailable, Some(failure(DesktopFailureKind::ConnectionLost, "The target is offline.")));
        }
    }

    /// Start idle refinements and end sessions nobody has shown for [`IDLE_DISCONNECT`].
    pub(super) fn desktops_tick(&mut self, now: Instant) {
        for desk in self.desktops.desks.values_mut() {
            if desk.relay.as_ref().is_some_and(|r| r.stalled(now)) {
                desk.relay = None;
            }
        }
        let mut refine = Vec::new();
        for v in self.desktops.viewers.values() {
            if v.in_flight == 0 && v.tiles.as_ref().is_some_and(|s| s.ready(now)) && !refine.contains(&v.desktop) {
                refine.push(v.desktop.clone());
            }
        }
        for desktop in refine { self.desktop_pictures(&desktop); }
        self.browser_pictures_refine(now);
        let idle: Vec<DesktopRef> = self.desktops.desks.iter().filter(|(_, d)| d.live.is_some() && d.unwatched_since.is_some_and(|t| now.duration_since(t) >= IDLE_DISCONNECT)).map(|(r, _)| r.clone()).collect();
        for key in idle {
            self.desktop_end(&key, None);
        }
    }

    /// The window-facing requests.
    pub(super) fn desktop_request(&mut self, client: ClientKey, id: &RpcId, method: &str, params: Value) -> Option<Result<Value, ErrorObject>> {
        use super::parse;
        Some(match method {
            attach::names::DESKTOP_LIST => self.desktop_list(),
            attach::names::DESKTOP_ADD => match parse::<DesktopRef>(params) {
                Ok(p) => return self.desktop_add(client, id, &p),
                Err(e) => Err(e),
            },
            attach::names::DESKTOP_REMOVE => parse::<DesktopRef>(params).and_then(|p| self.desktop_remove(&p)),
            attach::names::DESKTOP_OBSERVE_TEAMS => parse::<attach::DesktopObserveTeamsParams>(params).and_then(|p| self.desktop_observe_teams(&p)),
            attach::names::DESKTOP_TEAMS_MODE => parse::<attach::DesktopTeamsModeParams>(params).and_then(|p| self.desktop_teams_mode(&p.desktop, p.mode)),
            attach::names::DESKTOP_OPEN => parse::<DesktopOpenParams>(params).and_then(|p| self.desktop_open(client, &p)),
            attach::names::DESKTOP_ANSWER => parse::<DesktopAnswerParams>(params).and_then(|p| self.desktop_answer(p)),
            attach::names::DESKTOP_INPUT => parse::<DesktopInputParams>(params).and_then(|p| self.desktop_input(client, &p)),
            attach::names::DESKTOP_RESIZE => parse::<DesktopResizeParams>(params).and_then(|p| self.desktop_resize(client, &p)),
            attach::names::DESKTOP_FRAME_ACK => parse::<DesktopStreamParams>(params).map(|p| {
                if !self.browser_pictures_ack(client, p.stream) {
                    self.desktop_frame_ack(client, &p);
                }
                Value::Object(serde_json::Map::new())
            }),
            attach::names::DESKTOP_HIDE => parse::<DesktopStreamParams>(params).map(|p| {
                if self.desktops.viewers.get(&p.stream).is_some_and(|v| v.client == client) {
                    self.desktop_hide(p.stream);
                } else if self.desktops.browser.get(&p.stream).is_some_and(|v| v.client == client) {
                    self.browser_pictures_close(p.stream);
                }
                Value::Object(serde_json::Map::new())
            }),
            attach::names::DESKTOP_DISCONNECT => parse::<DesktopRef>(params).and_then(|p| self.desktop_disconnect(&p)),
            _ => Err(err(ErrorCode::MethodNotFound, "unknown desktop method")),
        })
    }

    /// Whether `stream` is a desktop picture stream (for `next_attach_stream`).
    pub(super) fn desktop_stream_used(&self, stream: StreamId) -> bool {
        self.desktops.viewers.contains_key(&stream) || self.desktops.browser.contains_key(&stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::DesktopMethodAnswer;

    pub(super) fn probe(accepted: &[DesktopMethod], sha: &str) -> DesktopProbeResult {
        DesktopProbeResult {
            reach: DesktopReach::Rdp,
            methods: [DesktopMethod::Nla, DesktopMethod::Entra, DesktopMethod::Tls].into_iter().map(|m| DesktopMethodAnswer { accepted: accepted.contains(&m), method: m, failure_code: None }).collect(),
            certificate: Some(DesktopCertificate { name: Some("PC".into()), dns_names: vec![], sha256: sha.into(), not_after: None }),
            reason: None,
        }
    }

    #[test]
    fn password_comes_first_and_a_remembered_choice_wins_while_accepted() {
        let p = probe(&[DesktopMethod::Nla, DesktopMethod::Tls], "AA");
        assert_eq!(choose(&p, None), Some(DesktopMethod::Nla));
        assert_eq!(choose(&p, Some(&DesktopMethod::Tls)), Some(DesktopMethod::Tls));
        assert_eq!(choose(&p, Some(&DesktopMethod::Entra)), Some(DesktopMethod::Nla), "a method no longer accepted is not used");
        assert_eq!(choose(&probe(&[], "AA"), None), None);
    }

    fn certificate(sha: &str) -> DesktopCertificate {
        DesktopCertificate { name: None, dns_names: vec![], sha256: sha.into(), not_after: None }
    }

    #[test]
    fn first_use_can_bootstrap_only_a_discovered_endpoint_with_the_same_certificate() {
        for (kind, trust) in [(DesktopEndpointKind::ThisMachine, true), (DesktopEndpointKind::Typed, false)] {
            let mut d = Desk::new(kind, Remembered::default());
            d.probe = Some(probe(&[DesktopMethod::Nla], "AA"));
            assert_eq!(d.inspection_trusted("aa"), trust);
            assert!(!d.inspection_trusted("BB"));
        }
    }

    #[test]
    fn legacy_pins_migrate_only_from_the_certificate_the_session_method_presents() {
        let remembered: Remembered = serde_json::from_str(r#"{"pinned":"AA","probed":"BB"}"#).unwrap();
        let mut d = Desk::new(DesktopEndpointKind::ThisMachine, remembered);
        d.probe = Some(probe(&[DesktopMethod::Entra, DesktopMethod::Tls], "BB"));
        d.method = Some(DesktopMethod::Entra);
        assert!(d.inspection_trusted("aa"));
        assert!(!d.inspection_trusted("BB"));
        d.presented = Some(certificate("AA"));
        assert!(d.pin_presented("aa".into()));
        assert_eq!(d.remembered.pin(&DesktopMethod::Entra).map(String::as_str), Some("aa"));
        assert!(!d.inspection_trusted("AA"), "the other method needs its own decision");
        assert!(!d.inspection_trusted("BB"));
    }

    #[test]
    fn certificate_answers_are_scoped_to_the_presented_certificate_and_method() {
        let mut remembered = Remembered::default();
        remembered.set_pin(DesktopMethod::Entra, "AA".into());
        let mut d = Desk::new(DesktopEndpointKind::Typed, remembered);
        d.method = Some(DesktopMethod::Tls);
        d.probe = Some(probe(&[DesktopMethod::Entra, DesktopMethod::Tls], "BB"));
        d.presented = Some(certificate("CC"));
        d.set_state(DesktopState::NeedsCertificate, None);
        assert!(!d.pin_presented("BB".into()));
        assert_eq!(d.presented.as_ref().map(|c| c.sha256.as_str()), Some("CC"));
        assert!(d.pin_presented("cc".into()));
        assert_eq!(d.remembered.pin(&DesktopMethod::Tls).map(String::as_str), Some("cc"));
        assert_eq!(d.remembered.pin(&DesktopMethod::Entra).map(String::as_str), Some("AA"));
        d.probe = Some(probe(&[DesktopMethod::Entra, DesktopMethod::Tls], "DD"));
        assert_eq!(d.remembered.pin(&DesktopMethod::Entra).map(String::as_str), Some("AA"));
    }

    #[test]
    fn explicit_reopen_discards_cached_reachability_failure() {
        let mut d = Desk::new(DesktopEndpointKind::WindowsHost, Remembered::default());
        d.probe = Some(DesktopProbeResult { reach: DesktopReach::Timeout, ..probe(&[], "AA") });
        d.set_state(DesktopState::Failed, Some(failure(DesktopFailureKind::Unreachable, "timed out")));
        d.reset_for_open();
        assert!(d.probe.is_none());
        // A failed tunnel can also follow a successful probe.
        d.probe = Some(probe(&[DesktopMethod::Nla], "AA"));
        d.reset_for_open();
        assert!(d.probe.is_none());
        // An ordinary sign-in failure can reuse a successful probe.
        d.probe = Some(probe(&[DesktopMethod::Nla], "AA"));
        d.set_state(DesktopState::Failed, Some(failure(DesktopFailureKind::SignInRefused, "refused")));
        d.reset_for_open();
        assert!(d.probe.is_some());
    }

    #[test]
    fn atomic_viewers_acknowledge_only_complete_pictures() {
        let frames = vec![vec![DesktopFrame::KIND_RECT]; 3];
        for (atomic, expected) in [(true, [2, 2, 1]), (false, [1, 1, 1])] {
            let mut kinds = Vec::new();
            let pending = queue_picture(frames.clone(), atomic, |f| {
                kinds.push(f[0]);
                Ok(())
            });
            assert_eq!(kinds, expected);
            assert_eq!(pending, if atomic { 1 } else { 3 });
        }
        assert_eq!(queue_picture(frames, true, |_| Err(())), 0);
        assert_eq!(queue_picture(Vec::new(), true, |_| Ok(())), 0);
    }

    #[test]
    fn pointer_updates_skip_picture_ack_and_the_originating_viewer() {
        let mut v = Viewer { close_sender: None, pacing: None, tiles: None, atomic_pictures: true,
            client: 1, desktop: DesktopRef { target: TargetId("a".into()), host: "host".into(), port: 3389 },
            width: 640, height: 480, scale: None, in_flight: 3, dirty: None,
            client_pointer: true, cursor: None,
        };
        let stream = StreamId(3);
        let mut cursor = hird_rdp::Cursor::default();
        let initial = v.pointer(stream, &cursor).unwrap();
        assert_eq!(initial.shape, Some(attach::DesktopPointerShape::Arrow));
        cursor.source = Some(3);
        cursor.position = Some([20, 40]);
        assert!(v.pointer(stream, &cursor).is_none());
        cursor.source = Some(4);
        cursor.position = Some([25, 50]);
        let moved = v.pointer(stream, &cursor).unwrap();
        assert_eq!(moved.position, cursor.position);
        assert!(moved.shape.is_none());
        cursor.shape = hird_rdp::Shape::Hidden;
        let hidden = v.pointer(stream, &cursor).unwrap();
        assert_eq!(hidden.shape, Some(attach::DesktopPointerShape::Hidden));
        assert!(hidden.position.is_none());
        assert_eq!(v.in_flight, 3);
        assert!(v.dirty.is_none());
        v.client_pointer = false;
        v.cursor = None;
        assert!(v.pointer(stream, &cursor).is_none());
    }

    #[test]
    fn a_legacy_viewer_gets_the_bitmap_without_changing_the_shared_picture() {
        let screen = hird_rdp::Screen { width: 2, height: 1, rgba: vec![0,0,0,255, 0,0,0,255], ..Default::default() };
        let area = hird_rdp::Rect { left: 0, top: 0, right: 2, bottom: 1 };
        let mut cursor = hird_rdp::Cursor {
            position: Some([1, 0]), source: None,
            shape: hird_rdp::Shape::Bitmap(Arc::new(hird_rdp::DecodedPointer {
                width: 1, height: 1, hotspot_x: 0, hotspot_y: 0, bitmap_data: vec![255,0,0,255],
            })),
        };
        for client_pointer in [false, true] {
            cursor.position = Some([1, 0]);
            let mut v = Viewer { close_sender: None, pacing: None, tiles: None, atomic_pictures: true,
                client: 1, desktop: DesktopRef { target: TargetId("a".into()), host: "host".into(), port: 3389 },
                width: 2, height: 1, scale: None, in_flight: 0, dirty: None,
                client_pointer, cursor: None,
            };
            let initial = v.pointer(StreamId(2), &cursor);
            assert_eq!(initial.is_some(), client_pointer);
            let tile = encode_frame(&screen, area, v.overlay(&cursor)).unwrap();
            let (_, packed) = DesktopFrame::decode(&tile).unwrap();
            let pixels = zstd::bulk::decompress(packed, 8).unwrap();
            assert_eq!(pixels[4], if client_pointer { 0 } else { 255 });
            assert_eq!(screen.rgba[4], 0);
            cursor.position = Some([0, 0]);
            let moved = v.pointer(StreamId(2), &cursor);
            assert!(moved.is_none_or(|m| m.shape.is_none()));
            assert_eq!(v.dirty, (!client_pointer).then_some(area));
        }
    }

    #[test]
    fn a_frame_carries_only_the_changed_rectangle() {
        let screen = hird_rdp::Screen { width: 4, height: 2, rgba: (0..32).collect(), ..Default::default() };
        let frame = encode_frame(&screen, hird_rdp::Rect { left: 1, top: 1, right: 3, bottom: 9 }, None).unwrap();
        let (header, packed) = DesktopFrame::decode(&frame).unwrap();
        assert_eq!((header.x, header.y, header.width, header.height, header.screen_width), (1, 1, 2, 1, 4));
        let pixels = zstd::bulk::decompress(packed, 64).unwrap();
        assert_eq!(pixels, (20..28).collect::<Vec<u8>>());
        assert!(encode_frame(&screen, hird_rdp::Rect { left: 3, top: 0, right: 3, bottom: 2 }, None).is_none());
    }

    #[test]
    fn only_the_same_machine_with_the_same_certificate_is_the_same_desktop() {
        let r = |t: &str| DesktopRef { target: TargetId(t.into()), host: "172.21.224.1".into(), port: 3389 };
        let desk = |machine: Option<&str>, sha: &str| {
            let mut d = Desk::new(DesktopEndpointKind::WindowsHost, Remembered::default());
            d.discovered = true;
            d.machine_id = machine.map(str::to_owned);
            d.probe = Some(probe(&[DesktopMethod::Nla], sha));
            d
        };
        let mut desktops = Desktops::default();
        desktops.desks.insert(r("a"), desk(Some("m"), "AA"));
        desktops.desks.insert(r("b"), desk(Some("m"), "AA"));
        desktops.desks.insert(r("c"), desk(Some("other"), "AA"));
        desktops.desks.insert(r("d"), desk(None, "AA"));
        assert_eq!(desktops.alias_with_session(&r("b")), None, "nobody has a session yet");
        // Give `a` a session, as far as aliasing is concerned.
        let live = hird_rdp::Session::start(
            hird_rdp::Options { server_name: "x".into(), width: 200, height: 200, client_name: "t".into(), certificate: None, scale: None, time_zone: None },
            hird_rdp::Method::RemoteScreen,
            Arc::new(|| {}),
        );
        desktops.desks.get_mut(&r("a")).unwrap().live = Some(Live { session: live, remote: None, early: Vec::new(), woken: Arc::new(AtomicBool::new(false)), last: hird_rdp::Status::Connecting, inspecting: false });
        assert_eq!(desktops.alias_with_session(&r("b")), Some(r("a")), "same machine, same certificate");
        assert_eq!(desktops.alias_with_session(&r("c")), None, "the same certificate on another machine is another desktop");
        assert_eq!(desktops.alias_with_session(&r("d")), None, "no machine identity, no alias");
    }

    #[test]
    fn a_picture_that_does_not_compress_is_split_under_the_frame_limit() {
        // Noise: zstd cannot shrink it, so one 1280x800 rectangle would be about 4 MB.
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let rgba = (0..1280 * 800 * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect();
        let screen = hird_rdp::Screen { width: 1280, height: 800, rgba, ..Default::default() };
        let frames = encode_frames(&screen, hird_rdp::Rect { left: 0, top: 0, right: u16::MAX, bottom: u16::MAX }, None);
        assert!(frames.len() > 4);
        assert!(frames.iter().all(|f| f.len() < hird_protocol::frame::MAX_FRAME_LEN - 16), "every tile fits a frame");
        let rows: u32 = frames.iter().map(|f| u32::from(DesktopFrame::decode(f).unwrap().0.height)).sum();
        assert_eq!(rows, 800, "the tiles cover the rectangle exactly");
    }

    #[test]
    fn typed_session_failures_reach_clients_as_kinds() {
        let f = failure_of(&hird_rdp::Failure::CertificateChanged { seen: "CC".into(), name: Some("PC".into()) });
        assert_eq!((f.kind, f.seen_certificate.as_deref(), f.seen_name.as_deref()), (DesktopFailureKind::CertificateChanged, Some("CC"), Some("PC")));
        let f = failure_of(&hird_rdp::Failure::AccountRestricted { nstatus: 0xC000_015B });
        assert_eq!((f.kind, f.code), (DesktopFailureKind::AccountRestricted, Some(0xC000_015B)));
    }
}
