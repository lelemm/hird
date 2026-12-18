//! # hird-transport
//!
//! The transport layer has one job (docs/02-architecture.md#transports): produce a reliable,
//! binary-clean, bidirectional byte stream to a `hirdd` on the target, and report when it
//! drops. Exactly one child process per target; the [`Stream`] it yields is the target's one
//! connection, and dropping it kills that child.
//!
//! | Item | What |
//! | --- | --- |
//! | [`Connector`] | Opens the one stream to a target: local, SSH, or WSL. |
//! | [`Stream`] | Reader, writer, and the [`ChildGuard`] that kills the child when dropped. |
//! | [`local::LocalConnector`] | `<private runtime> hirdd.mjs connect`, no shell in between. |
//! | [`ssh::SshConnector`] | The system `ssh -T … <host> <one-line stage 0 loader>`: one child, never prompts. |
//! | [`wsl::WslConnector`] | `wsl.exe -d <distro> [-u <user>] --exec sh -c <stage 0>`: one child, no console window. |
//! | [`tailnet::TailnetConnector`] | One TCP connection over Tailscale to the machine's resident `hirdd` (port 47381): a header, an answer, then stage 0 or the protocol. No child. |
//! | [`bootstrap`] | Stage 0, the host side: report, in-band runtime and daemon install, hand-over. |
//! | [`runtime`] | The pinned private runtime (D17, D25) and the host's verified copy of it. |
//!
//! Connectors complete any stage 0 bootstrap inside `connect` and hand back a stream
//! positioned at the first protocol byte. Linux hubs bootstrap the local target like SSH.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

pub mod bootstrap;
pub mod local;
pub mod runtime;
pub mod ssh;
pub mod tailnet;
pub mod wsl;

pub use bootstrap::DaemonBundle;
pub use local::{LocalConfig, LocalConnector};
pub use runtime::RuntimeSource;
pub use ssh::{SshConfig, SshConnector, SshSignIn, SshTarget};
pub use tailnet::{NodeResolver, TailnetConfig, TailnetConnector, TailnetTarget};
pub use wsl::{WslConfig, WslConnector};

/// `CREATE_NO_WINDOW`: `wsl.exe`, `ssh.exe`, and `curl.exe` are console programs; without
/// this a GUI host would flash a console window for each.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A boxed, sendable future (the trait stays object-safe without an extra dependency).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a connector is told about the connection it is opening.
#[derive(Clone, Debug, Default)]
pub struct ConnectCtx {
    /// The target's immutable id (for diagnostics only).
    pub target_id: String,
    /// The target's display name (for diagnostics only).
    pub target_name: String,
    /// The user asked to connect now, even if that boots the target's machine (a stopped WSL
    /// distro is otherwise never started behind the user's back — D35).
    pub allow_start: bool,
}

/// Opens the one connection to a target.
///
/// Implementations spawn exactly one child process (or, in tests, an in-memory peer) and
/// complete whatever bootstrap the transport needs before returning. The trait is
/// object-safe so the hub can hold a `Box<dyn Connector>` per target; SSH and WSL connectors
/// implement it the same way.
pub trait Connector: Send + Sync {
    /// Spawns the one child process for this target and completes the bootstrap handshake.
    fn connect<'a>(&'a self, ctx: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>>;

    /// A short description for diagnostics (`local: node …/hirdd.mjs connect`).
    fn describe(&self) -> String;

    /// The `hirdd` build this connector installs and starts when nothing is serving (its
    /// bundle's build, `<version>+<id>-<sha16>`), when it knows it. The hub asks an older
    /// serving daemon to hand over only when this is a newer numbered build
    /// (docs/02-architecture.md#one-serving-daemon-per-user). `None`: unknown; never hand over.
    fn daemon_build(&self) -> Option<String> {
        None
    }
}

/// The byte stream to one `hirdd`.
pub struct Stream {
    /// Bytes from the target.
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    /// Bytes to the target.
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    /// Kills the child when dropped.
    pub child: ChildGuard,
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").field("child", &self.child).finish_non_exhaustive()
    }
}

/// Owns whatever sits on the other end of a [`Stream`]; dropping it ends that process.
#[derive(Default)]
pub struct ChildGuard {
    child: Option<tokio::process::Child>,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
    stderr: Option<ChildStderr>,
}

struct ChildStderr {
    tail: Arc<Mutex<Vec<u8>>>,
    drain: tokio::task::JoinHandle<()>,
}

impl ChildGuard {
    /// Guards a child process: it is killed when the guard is dropped.
    pub fn process(child: tokio::process::Child) -> Self {
        Self { child: Some(child), on_drop: None, stderr: None }
    }

    /// Guards a process and drains its piped stderr for startup diagnostics.
    pub fn process_with_stderr(mut child: tokio::process::Child, inherit: bool) -> Self {
        let stderr = child.stderr.take().map(|stderr| capture_stderr(stderr, inherit));
        Self { child: Some(child), on_drop: None, stderr }
    }

    /// A guard that runs `f` when dropped (in-memory peers in tests).
    pub fn on_drop(f: impl FnOnce() + Send + 'static) -> Self {
        Self { child: None, on_drop: Some(Box::new(f)), stderr: None }
    }

    /// A guard that owns nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// Also runs `f` when dropped, after the child is killed (replacing any earlier `f`).
    #[must_use]
    pub fn and_on_drop(mut self, f: impl FnOnce() + Send + 'static) -> Self {
        self.on_drop = Some(Box::new(f));
        self
    }

    /// The child's process id, while it runs.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().and_then(tokio::process::Child::id)
    }

    /// Kills the child now (also done on drop).
    pub fn kill(&mut self) {
        if let Some(child) = self.child.as_mut() {
            // The child may already have exited; nothing else to do then.
            let _ = child.start_kill();
        }
    }

    /// The bridge reports a refused daemon startup on stderr, outside the protocol stream.
    pub async fn daemon_startup_error(&mut self) -> Option<String> {
        const PREFIX: &str = "hirdd startup blocked: ";
        let capture = self.stderr.as_mut()?;
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), &mut capture.drain).await;
        let tail = capture.tail.lock().ok()?;
        wsl::console_text(&tail).lines().rev().find_map(|line|
            line.strip_prefix(PREFIX).map(|detail| detail.chars().take(1200).collect()))
    }
}

fn capture_stderr(mut stderr: tokio::process::ChildStderr, inherit: bool) -> ChildStderr {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = tail.clone();
    let drain = tokio::spawn(async move {
        let mut buf = [0_u8; 4096];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 { break; }
            if inherit { eprint!("{}", String::from_utf8_lossy(&buf[..n])); }
            if let Ok(mut data) = sink.lock() {
                data.extend_from_slice(&buf[..n]);
                let excess = data.len().saturating_sub(8192);
                data.drain(..excess);
            }
        }
    });
    ChildStderr { tail, drain }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill();
        if let Some(stderr) = &self.stderr { stderr.drain.abort(); }
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

impl fmt::Debug for ChildGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildGuard").field("pid", &self.pid()).field("on_drop", &self.on_drop.is_some()).finish()
    }
}

/// Why a connection could not be opened. The message is shown to the user as-is.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The runtime or daemon bundle is missing.
    #[error("{0}")]
    NotInstalled(String),
    /// Spawning the child failed.
    #[error("could not start {what}: {source}")]
    Spawn {
        /// What was being started.
        what: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// The transport is not available in this build or on this host.
    #[error("{0}")]
    Unsupported(String),
    /// The target's machine is not running, and connecting would start it. Not retried as a
    /// failure: the target is shown as down until it runs or the user asks to start it.
    #[error("{0}")]
    TargetDown(String),
    /// The target has no runtime that can run `hirdd`.
    #[error("{0}")]
    NoRuntime(String),
    /// Anything else, with a message to show as-is.
    #[error("{0}")]
    Other(String),
}
