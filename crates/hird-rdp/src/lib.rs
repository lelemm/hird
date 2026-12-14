//! An RDP client session driven over a byte stream (docs/18-desktop.md).
//!
//! The window carries the stream over HIRD's own connection (a tunnel to the target, which
//! connects to the desktop's RDP server). This crate never opens a socket: bytes from the tunnel
//! go in with [`Session::feed`], bytes for the tunnel come out of [`Session::take_outgoing`], and
//! [`Session::take_consumed`] says how much of what was fed has been read, so the caller can grant
//! that much credit back.
//!
//! The session runs IronRDP's blocking driver on a thread of its own. The thread waits on one
//! channel for tunnel bytes and user input alike, so it never polls. What it decodes lands in a
//! shared RGBA [`Screen`] with the changed rectangle; `wake` is called whenever there is something
//! for the caller (a frame, bytes to send, a status change).
//!
//! The session does not guess how to sign in: the caller has asked the server what it accepts
//! (`desktop/probe`) and passes one [`Method`]. It reports failures as [`Failure`] values, so the
//! caller can choose the next accepted method instead of matching words.
//!
//! The password is used once, for CredSSP, and dropped with the connector (invariant 12). An Entra
//! sign-in carries a token bound to a key held in memory only.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub mod entra;
mod pointer;
pub use ironrdp_graphics::pointer::DecodedPointer;
pub use pointer::{Cursor, Pointer, Shape};
mod relay;
pub use relay::{RelayCommand, RelayEndpoint, RelayEvent, RelayHandle, relay_pair};
mod time_zone;
mod tls;
mod touch;
mod worker;

pub use touch::{MAX_TOUCH_CONTACTS, TouchContact, TouchPhase};

/// Called from the session's thread when there is something for the caller.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Who to sign in as. The password is never stored; it lives until the connection is made.
#[derive(Clone)]
pub struct Credentials {
    /// `user`, `DOMAIN\user`, `AzureAD\user@example.com` or `user@example.com`.
    pub username: String,
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials").field("username", &self.username).finish_non_exhaustive()
    }
}

impl Credentials {
    /// The user and, for `DOMAIN\user`, the domain.
    pub(crate) fn split(&self) -> (String, Option<String>) {
        match self.username.split_once('\\') {
            Some((domain, user)) if !domain.is_empty() => (user.to_owned(), Some(domain.to_owned())),
            _ => (self.username.clone(), None),
        }
    }
}

/// How to sign in: one method the server accepts (docs/18-desktop.md, P692).
#[derive(Debug)]
pub enum Method {
    /// Read this protocol’s TLS certificate and stop before authentication.
    Inspect(SecurityProtocol),
    /// NLA (CredSSP) with a user name and password; offers `PROTOCOL_HYBRID_EX | PROTOCOL_HYBRID`.
    Password(Credentials),
    /// Microsoft Entra ID (RDS AAD Auth): no password; offers `PROTOCOL_RDSAAD`.
    Entra(Box<entra::EntraLogin>),
    /// TLS only, no credentials: the server shows its own logon screen in the session.
    RemoteScreen,
}

/// The security protocol to negotiate for a certificate inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityProtocol {
    Nla,
    Entra,
    Tls,
}

/// Device time at desktop open, from the viewer rather than the machine running RDP.
#[derive(Clone, Debug)]
pub struct ViewerTimeZone {
    pub iana: Option<String>,
    /// Minutes east of UTC.
    pub offset_minutes: i16,
}

/// How to connect.
#[derive(Clone, Debug)]
pub struct Options {
    /// The server's name as the target reaches it: for TLS and the CredSSP service name.
    pub server_name: String,
    /// The desktop size to ask for, in pixels.
    pub width: u16,
    pub height: u16,
    /// This client's name as the server shows it.
    pub client_name: String,
    /// The SHA-256 the server's certificate must have (`AB:CD:…`). Another certificate ends
    /// the session with [`Failure::CertificateChanged`] before authentication. The hub only
    /// uses `None` with [`Method::Inspect`], which never starts authentication.
    pub certificate: Option<String>,
    /// The desktop scale factor to ask for, in percent (100–500), if any.
    pub scale: Option<u32>,
    pub time_zone: Option<ViewerTimeZone>,
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// User input, in desktop pixels and PC/AT set-1 scancodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Move { x: u16, y: u16 },
    Button { button: Button, down: bool },
    /// Positive is up (or right); 120 units per notch.
    Wheel { vertical: bool, units: i16 },
    /// A set-1 scancode; extended keys carry `0xE0` in the high byte (`0xE01D` is Right Ctrl).
    Key { scancode: u16, down: bool },
    /// A character as a Unicode key event (soft keyboards, input methods): no scancode, so
    /// the remote keyboard layout does not change it.
    Unicode { character: char, down: bool },
    /// Committed text, sent as ordered, paced Unicode make/break batches.
    Text(String),
    /// One frame of changed fingers, one entry per id, up to [`MAX_TOUCH_CONTACTS`].
    /// Ignored while touch is unavailable. Begin a fresh gesture when it returns.
    Touch { contacts: Vec<TouchContact> },
    /// Release every key and button and cancel all fingers (focus left the desktop).
    ReleaseAll,
}

/// A changed region, inclusive of `left`/`top`, exclusive of `right`/`bottom`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

impl Rect {
    fn union(self, o: Self) -> Self {
        Self { left: self.left.min(o.left), top: self.top.min(o.top), right: self.right.max(o.right), bottom: self.bottom.max(o.bottom) }
    }
}

/// The remote desktop's pixels: RGBA, `width * 4` bytes per row, alpha always opaque.
#[derive(Debug, Default)]
pub struct Screen {
    pub pointer: Pointer,
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    /// What changed since the caller last took it.
    pub dirty: Option<Rect>,
}

impl Screen {
    /// The changed region since the last call, if any.
    pub fn take_dirty(&mut self) -> Option<Rect> {
        self.dirty.take()
    }

    /// A new size: all pixels opaque black and all of it changed.
    pub fn reset(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        self.rgba = vec![0; usize::from(width) * usize::from(height) * 4];
        for px in self.rgba.as_chunks_mut::<4>().0 {
            px[3] = 0xff;
        }
        self.dirty = Some(Rect { left: 0, top: 0, right: width, bottom: height });
    }

    /// `r` changed.
    pub fn mark(&mut self, r: Rect) {
        self.dirty = Some(self.dirty.map_or(r, |d| d.union(r)));
    }
}

/// Where the session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Negotiating, signing in, activating.
    Connecting,
    /// Inspection completed without sending credentials or opening a desktop.
    Inspected { sha256: String, name: Option<String> },
    /// Showing the desktop. `certificate` is the SHA-256 of the server's TLS certificate.
    /// `resizable`: the server's Display Control channel is up, so [`Session::resize`] asks it
    /// for a new size; otherwise the caller scales. `signed_in`: the server reported a completed
    /// logon (with [`Method::RemoteScreen`], once the user has signed in on its screen).
    /// `touch` is true while the MS-RDPEI channel accepts real touch input.
    Connected { width: u16, height: u16, certificate: String, resizable: bool, touch: bool, signed_in: bool },
    /// Over: `None` when the caller closed it, else why.
    Closed(Option<Failure>),
}

/// Why a session ended or could not start (P694). The caller words it and chooses the next step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server refused the offered method in the X.224 negotiation (MS-RDPBCGR 2.2.1.2.2:
    /// 1 SSL required, 2 SSL not allowed, 5 NLA required, 6 SSL with user auth required, 7 Entra
    /// required).
    Negotiation { code: u32 },
    /// The server's certificate is not the expected one. Nothing was sent.
    CertificateChanged { seen: String, name: Option<String> },
    /// CredSSP: the user name or password is wrong (the server's `STATUS_LOGON_FAILURE`, or
    /// `SEC_E_LOGON_DENIED`), or the server's early user authorization result refused the account.
    SignInRefused,
    /// The password has expired or must be changed (`STATUS_PASSWORD_EXPIRED`,
    /// `STATUS_PASSWORD_MUST_CHANGE`): it can only be changed on the machine itself.
    PasswordExpired,
    /// The account may not sign in this way: restricted, disabled, locked out, or not granted
    /// remote sign-in (the server's NTSTATUS).
    AccountRestricted { nstatus: u32 },
    /// CredSSP failed otherwise: the SSPI status (`SEC_E_UNSUPPORTED_FUNCTION`, 0x80090302, when a
    /// policy refuses NTLM) and the server's NTSTATUS when it sent one.
    Credssp { status: u32, nstatus: Option<u32>, message: String },
    /// Entra: the server refused the assertion (HRESULT).
    Entra { hresult: u32 },
    /// The server ended the session (another sign-in took it, logoff, idle timeout…).
    Ended { reason: String },
    /// The tunnel closed.
    ConnectionLost,
    /// Anything else: a protocol or TLS error, in words.
    Other(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Negotiation { code } => write!(f, "the server refused this way of signing in (negotiation failure {code})"),
            Self::CertificateChanged { seen, .. } => write!(f, "the server's certificate is not the one trusted ({seen})"),
            Self::SignInRefused => write!(f, "the user name or password is wrong"),
            Self::PasswordExpired => write!(f, "the password has expired; change it on the machine itself"),
            Self::AccountRestricted { nstatus } => write!(f, "this account may not sign in here this way (0x{nstatus:08x})"),
            Self::Credssp { status, nstatus: Some(n), message } => write!(f, "sign-in failed (0x{status:08x}, server status 0x{n:08x}): {message}"),
            Self::Credssp { status, nstatus: None, message } => write!(f, "sign-in failed (0x{status:08x}): {message}"),
            Self::Entra { hresult } => write!(f, "the server refused the Entra sign-in (0x{hresult:08x})"),
            Self::Ended { reason } => write!(f, "the server ended the session: {reason}"),
            Self::ConnectionLost => write!(f, "the connection to the desktop closed"),
            Self::Other(text) => f.write_str(text),
        }
    }
}

/// What the caller asks of a running session, besides bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Input(Input, Option<u32>),
    Text { text: String, offset: usize },
    /// Ask the server for this desktop size (Display Control).
    Resize { width: u16, height: u16, scale: Option<u32> },
    /// Whether anyone is looking: `false` sends Suppress Output, `true` resumes and redraws.
    Visible(bool),
    Relay,
}

pub(crate) enum ToWorker {
    Data(Vec<u8>),
    Eof,
    Control(Control),
    Close,
}

pub(crate) struct Shared {
    pub(crate) screen: Mutex<Screen>,
    pub(crate) status: Mutex<Status>,
    pub(crate) consumed: AtomicU64,
    pub(crate) closing: AtomicBool,
}

/// Read-only handle for a picture worker. It cannot keep the RDP session alive.
pub struct ScreenReader(Arc<Shared>);

impl fmt::Debug for ScreenReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScreenReader").finish_non_exhaustive()
    }
}

impl ScreenReader {
    /// Only copy the requested pixels under the lock. Compress after returning.
    pub fn read<R>(&self, f: impl FnOnce(&Screen) -> R) -> R {
        f(&lock(&self.0.screen))
    }
}

/// A screen written by something other than an RDP session (the browser on the target, P744):
/// the same [`Screen`] and [`ScreenReader`] the picture encoder reads, so its pictures go out
/// exactly as a desktop's do.
#[derive(Clone)]
pub struct ScreenSource(Arc<Shared>);

impl fmt::Debug for ScreenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScreenSource").finish_non_exhaustive()
    }
}

impl Default for ScreenSource {
    fn default() -> Self {
        Self(Arc::new(Shared {
            screen: Mutex::new(Screen::default()),
            status: Mutex::new(Status::Connecting),
            consumed: AtomicU64::new(0),
            closing: AtomicBool::new(false),
        }))
    }
}

impl ScreenSource {
    /// A reader for the picture encoder.
    pub fn reader(&self) -> ScreenReader {
        ScreenReader(self.0.clone())
    }

    /// Runs `f` with the screen locked. Keep it short: readers wait meanwhile.
    pub fn with_screen<R>(&self, f: impl FnOnce(&mut Screen) -> R) -> R {
        f(&mut lock(&self.0.screen))
    }
}

/// One RDP session. Dropping it closes the session.
pub struct Session {
    shared: Arc<Shared>,
    to_worker: Sender<ToWorker>,
    outgoing: Receiver<Vec<u8>>,
    taken: u64,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").field("status", &self.status()).finish_non_exhaustive()
    }
}

impl Session {
    /// Starts connecting on a new thread. The stream it talks over must already reach the
    /// server: bytes the server sent go to [`Session::feed`].
    pub fn start(options: Options, method: Method, wake: Wake) -> Self {
        Self::start_with_relay(options, method, wake, None)
    }

    /// Like [Self::start], with an optional server-opened dynamic channel.
    pub fn start_with_relay(options: Options, method: Method, wake: Wake, relay: Option<RelayEndpoint>) -> Self {
        let shared = Arc::new(Shared {
            screen: Mutex::new(Screen::default()),
            status: Mutex::new(Status::Connecting),
            consumed: AtomicU64::new(0),
            closing: AtomicBool::new(false),
        });
        let (to_worker, from_session) = mpsc::channel();
        let (to_session, outgoing) = mpsc::channel();
        if let Some(endpoint) = &relay {
            endpoint.bind(to_worker.clone());
        }
        let pipe = worker::Pipe::new(from_session, to_session, shared.clone(), wake.clone());
        let thread_shared = shared.clone();
        let spawned = std::thread::Builder::new().name("hird-rdp".into()).spawn(move || {
            let outcome = worker::run(&options, method, pipe, &thread_shared, &wake, relay);
            let reason = match outcome {
                Ok(reason) => reason,
                Err(_) if thread_shared.closing.load(Ordering::Acquire) => None,
                Err(e) => Some(e),
            };
            let mut status = lock(&thread_shared.status);
            if !matches!(*status, Status::Inspected { .. }) {
                *status = Status::Closed(reason);
            }
            drop(status);
            wake();
        });
        if let Err(e) = spawned {
            *lock(&shared.status) = Status::Closed(Some(Failure::Other(format!("The remote desktop could not start: {e}"))));
        }
        Self { shared, to_worker, outgoing, taken: 0 }
    }

    /// Bytes the server sent, in order.
    pub fn feed(&self, bytes: Vec<u8>) {
        let _ = self.to_worker.send(ToWorker::Data(bytes));
    }

    /// The server closed its side.
    pub fn end_of_stream(&self) {
        let _ = self.to_worker.send(ToWorker::Eof);
    }

    pub fn input(&self, input: Input) {
        self.input_from(input, None);
    }

    /// Identify the viewer so its own cursor movement is never echoed back.
    pub fn input_from(&self, input: Input, source: Option<u32>) {
        if let Input::Touch { contacts } = &input
            && (contacts.is_empty() || contacts.len() > usize::from(MAX_TOUCH_CONTACTS)
                || !matches!(*lock(&self.shared.status), Status::Connected { touch: true, .. }))
        {
            return;
        }
        let control = match input {
            Input::Text(text) if text.is_empty() => return,
            Input::Text(text) => Control::Text { text, offset: 0 },
            input => Control::Input(input, source),
        };
        let _ = self.to_worker.send(ToWorker::Control(control));
    }

    /// Asks the server for a new desktop size, when it is [`Status::Connected`] with `resizable`.
    /// The size is brought into Display Control's range (200–8192, even width). The server
    /// answers by reactivating at that size; the screen then changes size.
    pub fn resize(&self, width: u16, height: u16) {
        self.resize_scaled(width, height, None);
    }

    /// As [`Session::resize`], with a desktop scale factor in percent (100–500; others are
    /// ignored by the server), so a dense screen gets a readable interface at its full pixels.
    pub fn resize_scaled(&self, width: u16, height: u16, scale: Option<u32>) {
        let _ = self.to_worker.send(ToWorker::Control(Control::Resize { width, height, scale }));
    }

    /// Whether anyone shows the desktop. While nobody does the server sends no pictures.
    pub fn set_visible(&self, visible: bool) {
        let _ = self.to_worker.send(ToWorker::Control(Control::Visible(visible)));
    }

    /// Bytes for the server, in order.
    pub fn take_outgoing(&self) -> Vec<Vec<u8>> {
        self.outgoing.try_iter().collect()
    }

    /// How many fed bytes the session has read since the last call: credit to grant back.
    pub fn take_consumed(&mut self) -> u64 {
        let total = self.shared.consumed.load(Ordering::Acquire);
        let fresh = total - self.taken;
        self.taken = total;
        fresh
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }

    pub fn screen_reader(&self) -> ScreenReader {
        ScreenReader(self.shared.clone())
    }

    /// Runs `f` with the screen locked. Keep it short: the session thread waits meanwhile.
    pub fn with_screen<R>(&self, f: impl FnOnce(&mut Screen) -> R) -> R {
        f(&mut lock(&self.shared.screen))
    }

    /// Ends the session (the thread exits; the caller closes the stream).
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::Release);
        let _ = self.to_worker.send(ToWorker::Close);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the caller asked while the worker was reading: drained between reads.
pub(crate) type ControlQueue = VecDeque<Control>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_split_from_the_user() {
        let c = |u: &str| Credentials { username: u.into(), password: String::new() }.split();
        assert_eq!(c("AzureAD\\me@example.com"), ("me@example.com".into(), Some("AzureAD".into())));
        assert_eq!(c("me@example.com"), ("me@example.com".into(), None));
        assert_eq!(c("\\me"), ("\\me".into(), None));
    }

    #[test]
    fn the_password_is_not_printed() {
        let c = Credentials { username: "me".into(), password: "secret".into() };
        assert!(!format!("{c:?}").contains("secret"));
    }

    #[test]
    fn dirty_regions_grow_to_their_union() {
        let mut s = Screen::default();
        s.reset(10, 10);
        s.take_dirty();
        s.mark(Rect { left: 1, top: 2, right: 3, bottom: 4 });
        s.mark(Rect { left: 5, top: 0, right: 6, bottom: 3 });
        assert_eq!(s.take_dirty(), Some(Rect { left: 1, top: 0, right: 6, bottom: 4 }));
        assert_eq!(s.take_dirty(), None);
        assert!(s.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 0xff));
    }
}
