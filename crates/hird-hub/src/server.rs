//! The attach server: a user-only local socket (and, when the user allows it, this host's
//! Tailscale addresses: [`crate::tailnet`]) speaking [`hird_protocol::attach`] in the same
//! frames as the HIRD protocol. Several windows may attach at once; each is one task pair
//! (reader, writer) feeding the hub core.
//!
//! The platform part is [`Listener`]: a Unix socket (mode `0600` in a `0700` directory), or on
//! Windows a named pipe whose only access-control entry is the current user, which refuses
//! remote clients and is created as the first instance of its name (so another process
//! cannot have taken the name first).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use hird_protocol::frame::Frame;
use hird_protocol::message_chunks;
use hird_protocol::rpc::Message;

use crate::core::{ClientKey, CoreEvent};

/// The platform listener.
#[derive(Debug)]
pub(crate) struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    /// The instance the next window connects to.
    #[cfg(windows)]
    next: std::sync::Mutex<Option<tokio::net::windows::named_pipe::NamedPipeServer>>,
    path: PathBuf,
}

/// The socket path is too long for the platform, or binding failed.
#[derive(Debug, thiserror::Error)]
pub enum ListenError {
    /// The path does not fit in `sun_path`.
    #[error("the hub socket path is too long ({0} bytes): set HIRD_RUNTIME_DIR to a shorter directory")]
    PathTooLong(usize),
    /// Binding failed.
    #[error("cannot listen on {path}: {source}")]
    Io {
        /// The socket.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// Not built for this platform yet.
    #[error("the attach server is not available on this platform yet")]
    Unsupported,
}

impl Listener {
    /// Binds the socket. The caller holds the hub lock, so an existing file is stale.
    #[cfg(unix)]
    pub(crate) fn bind(path: &Path) -> Result<Self, ListenError> {
        let len = path.as_os_str().len();
        if len > crate::paths::MAX_SOCKET_PATH {
            return Err(ListenError::PathTooLong(len));
        }
        let io = |source| ListenError::Io { path: path.display().to_string(), source };
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
        let inner = tokio::net::UnixListener::bind(path).map_err(io)?;
        crate::paths::make_private_file(path).map_err(io)?;
        Ok(Self { inner, path: path.to_owned() })
    }

    /// Creates the first instance of the pipe. Fails if any process already has one.
    #[cfg(windows)]
    pub(crate) fn bind(path: &Path) -> Result<Self, ListenError> {
        let first = hird_winsys::create_pipe_server(path.as_os_str(), true)
            .map_err(|source| ListenError::Io { path: path.display().to_string(), source })?;
        Ok(Self { next: std::sync::Mutex::new(Some(first)), path: path.to_owned() })
    }

    #[cfg(not(any(unix, windows)))]
    pub(crate) fn bind(_path: &Path) -> Result<Self, ListenError> {
        Err(ListenError::Unsupported)
    }

    /// Accepts the next window.
    #[cfg(unix)]
    async fn accept(&self) -> std::io::Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static)> {
        let (stream, _) = self.inner.accept().await?;
        Ok(stream.into_split())
    }

    /// Waits for a window on the pending instance, then creates the next instance before
    /// handing this one over, so there is always one to connect to.
    #[cfg(windows)]
    async fn accept(&self) -> std::io::Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static)> {
        let pending = self.next.lock().ok().and_then(|mut n| n.take());
        let server = match pending {
            Some(server) => server,
            None => hird_winsys::create_pipe_server(self.path.as_os_str(), false)?,
        };
        server.connect().await?;
        let next = hird_winsys::create_pipe_server(self.path.as_os_str(), false).ok();
        if let Ok(mut slot) = self.next.lock() {
            *slot = next;
        }
        Ok(tokio::io::split(server))
    }

    #[cfg(not(any(unix, windows)))]
    async fn accept(&self) -> std::io::Result<(tokio::io::Empty, tokio::io::Sink)> {
        Err(std::io::Error::other("unsupported"))
    }

    /// Removes the socket file (on Windows: closes the waiting pipe instance; the name goes
    /// away with the last handle).
    pub(crate) fn remove(&self) {
        #[cfg(windows)]
        if let Ok(mut slot) = self.next.lock() {
            slot.take();
        }
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Accepts windows until the hub stops. Returns the writer tasks so the hub can let them
/// flush their last messages before it exits.
pub(crate) async fn serve(listener: &Listener, core: mpsc::UnboundedSender<CoreEvent>, writers: mpsc::UnboundedSender<JoinHandle<()>>) {
    loop {
        let Ok((reader, writer)) = listener.accept().await else {
            // A failed pipe instance, or a Unix accept failing at once while the hub is out of
            // file descriptors (EMFILE), must not turn into a busy loop.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        if !attach(reader, writer, &core, &writers, None, std::future::pending()) {
            return;
        }
    }
}

/// Only observed causes, never OS error strings. A TCP timeout can have
/// several causes including exhausted keepalives.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Disconnect {
    PeerClosed, ListenerStopped, ReadError, WriteError, DecodeError, EncodeError,
    MemoryCap, Backpressure, SocketTimeout,
}

impl Disconnect {
    fn io(error: &std::io::Error, fallback: Self) -> Self {
        match error.kind() {
            std::io::ErrorKind::TimedOut => Self::SocketTimeout,
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::WriteZero => Self::Backpressure,
            std::io::ErrorKind::OutOfMemory => Self::MemoryCap,
            _ => fallback,
        }
    }
}

/// Window keys, unique within the process (the local socket and Tailscale share them).
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// Starts serving one attached window: its reader and writer tasks. The window is detached
/// when it closes the connection, sends garbage, or `stop` resolves. `remote`: it came over
/// Tailscale and was admitted there (`crate::tailnet`). False when the core is gone.
pub(crate) fn attach(
    reader: impl AsyncRead + Send + Unpin + 'static,
    writer: impl AsyncWrite + Send + Unpin + 'static,
    core: &mpsc::UnboundedSender<CoreEvent>,
    writers: &mpsc::UnboundedSender<JoinHandle<()>>,
    remote: Option<crate::tailnet::Remote>,
    stop: impl Future<Output = ()> + Send + 'static,
) -> bool {
    let client: ClientKey = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = crate::attach_writer::channel();
    let inbound = tx.inbound();
    let pieces = tx.pieces();
    let load = tx.load.clone();
    if core.send(CoreEvent::Attached { client, tx, remote }).is_err() {
        return false;
    }
    let (failed, failure) = oneshot::channel();
    let _ = writers.send(tokio::spawn(write_loop(writer, rx, failed)));
    let core = core.clone();
    tokio::spawn(async move {
        let reason = tokio::select! {
            reason = read_loop(client, reader, &core, inbound, &load, pieces) => reason,
            Ok(reason) = failure => reason,
            () = stop => Disconnect::ListenerStopped,
        };
        let _ = core.send(CoreEvent::Detached { client, reason });
    });
    true
}

/// `inbound`: set when the hub agreed to compression in its hello answer; the client sends
/// `0x03` frames only after reading that answer, so they are refused until then.
async fn read_loop(
    client: ClientKey,
    mut reader: impl AsyncRead + Unpin,
    core: &mpsc::UnboundedSender<CoreEvent>,
    inbound: std::sync::Arc<std::sync::OnceLock<hird_protocol::compress::Algorithm>>,
    load: &crate::load::WriterLoad,
    mut pieces: crate::attach_writer::Pieces,
) -> Disconnect {
    let side_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
    let mut decoder = message_chunks::Decoder::new(true);
    decoder.limit_compression_window(hird_protocol::compress::HUB_WINDOW_LOG_MAX);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) => return Disconnect::PeerClosed,
            Err(error) => return Disconnect::io(&error, Disconnect::ReadError),
            Ok(n) => n,
        };
        load.received_bytes.fetch_add(n, Ordering::Relaxed);
        decoder.push(&buf[..n]);
        loop {
            if let Some(algorithm) = inbound.get() {
                decoder.enable_compression(*algorithm);
            }
            match decoder.next_frame() {
                Ok(Some(Frame::Message(payload))) => match Message::from_json(&payload) {
                    Ok(message) => {
                        if core.send(CoreEvent::FromClient { client, message, queued_at: std::time::Instant::now() }).is_err() {
                            return Disconnect::ListenerStopped;
                        }
                    }
                    Err(_) => return Disconnect::DecodeError, // a window that sends garbage is dropped
                },
                Ok(Some(Frame::Data { stream, bytes })) => {
                    use hird_protocol::attach::{STREAM_MASK, MAX_REALTIME_FRAME};
                    let (stream, bytes) = match pieces.receive(stream, bytes) {
                        Ok(Some(frame)) => frame,
                        Ok(None) => continue,
                        Err(()) => return Disconnect::DecodeError,
                    };
                    let permit = if stream.0 & !STREAM_MASK == 0 { None } else {
                        if bytes.len() > MAX_REALTIME_FRAME { return Disconnect::MemoryCap; }
                        let Ok(slot) = side_slots.clone().try_acquire_owned() else { return Disconnect::Backpressure };
                        Some(slot)
                    };
                    if core.send(CoreEvent::ClientData { client, stream, bytes: crate::core::ClientBytes(bytes), queued_at: std::time::Instant::now(), permit }).is_err() { return Disconnect::ListenerStopped; }
                }
                Ok(None) => break,
                Err(hird_protocol::frame::FrameError::Oversize { .. }) => return Disconnect::MemoryCap,
                Err(_) => return Disconnect::DecodeError,
            }
        }
    }
}

async fn write_loop(mut writer: impl AsyncWrite + Unpin, mut rx: crate::attach_writer::Receiver, failed: oneshot::Sender<Disconnect>) {
    let mut compressor = crate::attach_writer::BatchWriter::new(hird_protocol::compress::HUB_TO_CLIENT);
    while let Some(first) = rx.recv().await {
        let mut batch = rx.batch(first, &mut compressor);
        let kinds = std::mem::take(&mut batch.kinds);
        let frame = match compressor.encode_off_loop(batch).await {
            Ok(frame) => frame,
            Err(error) => {
                crate::core::log(format!("cannot compress for a window, closing it: {error}"));
                let _ = failed.send(Disconnect::EncodeError);
                break;
            }
        };
        if frame.is_empty() {
            continue;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        rx.load.in_flight_bytes.store(frame.len(), Relaxed);
        let result = async {
            writer.write_all(&frame).await?;
            writer.flush().await
        }.await;
        let elapsed = started.elapsed();
        if elapsed >= std::time::Duration::from_secs(1) {
            rx.load.longest_write_ms.fetch_max(usize::try_from(elapsed.as_millis()).unwrap_or(usize::MAX), Relaxed);
        }
        rx.load.in_flight_bytes.store(0, Relaxed);
        if let Err(error) = result {
            let _ = failed.send(Disconnect::io(&error, Disconnect::WriteError));
            break;
        }
        rx.load.written_bytes.fetch_add(frame.len(), Relaxed);
        // Per-kind figures are raw (uncompressed) bytes; `written_bytes` is what went on the wire.
        if let Ok(mut load_kinds) = rx.load.kinds.lock() {
            for (kind, len) in &kinds { load_kinds.record(false, kind, *len); }
        }
        if let Ok(mut duration) = rx.load.duration.lock() { duration.record(started.elapsed()); }
    }
    let _ = writer.shutdown().await;
}
