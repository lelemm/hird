//! The window side of the attach protocol: connect to the hub's socket (or, from another
//! device, to its Tailscale listener: [`HubClient::connect_tcp`]), then exchange
//! [`Message`]s without ever blocking the caller.
//!
//! ```text
//! let link = HubClient::connect(&HubPaths::from_env()?.socket())?;   // fails if no hub runs
//! link.send(Message::request(RpcId::Number(1), "hub/hello", json!({ "build": BUILD })))?;
//! // every frame:
//! while let Some(message) = link.try_recv() { … }
//! ```
//!
//! Two small threads per client do the socket I/O (on Windows, one thread running the pipe on
//! a small async runtime, since a synchronous pipe handle serialises reads and writes):
//! `send` only queues, and `try_recv` only looks at what has arrived. An optional waker runs whenever a message arrives, so a GUI can
//! request a repaint instead of polling. Starting the hub is the caller's concern; see
//! [`connect_or_start`].
//!
//! The shape matches the window's `HubLink` trait (`send` queues, a non-blocking receive):
//! `impl HubLink for HubClient { fn send(&mut self, m) { let _ = HubClient::send(self, m); }
//! fn poll(&mut self) -> Option<Message> { self.try_recv() } }`.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use hird_protocol::StreamId;
use hird_protocol::attach::{DiagnosticEvent, DiagnosticKind};
use hird_protocol::compress::{self, Algorithm};
use hird_protocol::frame::Frame;
use hird_protocol::message_chunks;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};

mod desktop;
mod realtime;
pub use realtime::RealtimeListener;
pub use crate::attach_writer::{RealtimeSender, RealtimeUnavailable};

/// Sending failed: the connection to the hub is gone.
#[derive(Debug, thiserror::Error)]
#[error("the hub connection is closed")]
pub struct Disconnected;

/// A connection to a hub.
pub struct HubClient {
    observer: Mutex<Option<desktop::Route>>,
    relay_wake: desktop::Wake,
    routes: realtime::Routes,
    outgoing: crate::attach_writer::Sender,
    incoming: mpsc::Receiver<Message>,
    data: mpsc::Receiver<(StreamId, Vec<u8>)>,
    held: Mutex<VecDeque<Message>>,
    connected: Arc<AtomicBool>,
    next_id: AtomicI64,
    closer: Option<Box<dyn Fn() + Send + Sync>>,
    /// The id of the last `hub/hello` sent: its answer says whether compression starts.
    hello: Arc<Mutex<Option<RpcId>>>,
    /// The link's activity, for the dead-link watchdog of a client over TCP (P618).
    liveness: Option<Arc<crate::liveness::Liveness>>,
    /// A TCP attach's socket, whose keepalive follows [`HubClient::set_background`] (P620).
    socket: Option<std::net::TcpStream>,
    background: AtomicBool,
}

/// What the reader shares with the writer about compression (docs/03-protocol.md#compressed-frames):
/// `hub/hello` offers it; the hub's answer picks one; from then on both directions may use
/// `0x03` frames. The reader turns its own decoding on as it reads the answer, before the next
/// frame, and the writer compresses every batch after that.
#[derive(Clone, Default)]
struct Compression {
    hello: Arc<Mutex<Option<RpcId>>>,
    chosen: Arc<OnceLock<Algorithm>>,
}

impl Compression {
    /// Called by the reader for every message, before it is handed on. True for the hub's
    /// `hub/compression` notice, which is this client's business only: the decoder reads
    /// compressed frames from the next frame on (the hello answer is the first).
    fn observe(&self, message: &Message, decoder: &mut message_chunks::Decoder) -> bool {
        let Message::Notification { method, params } = message else { return false };
        if method != hird_protocol::attach::names::COMPRESSION {
            return false;
        }
        let offered = self.hello.lock().is_ok_and(|hello| hello.is_some());
        if let Some(algorithm) = params["algorithm"].as_str().and_then(Algorithm::parse).filter(|_| offered)
            && compress::OFFER.contains(&algorithm)
        {
            decoder.enable_compression(algorithm);
            let _ = self.chosen.set(algorithm);
        }
        true
    }
}

impl Drop for HubClient {
    /// Closes the socket, so the hub sees the window detach at once (the reader thread holds
    /// a handle to it and would otherwise keep it open).
    fn drop(&mut self) {
        if let Some(l) = &self.liveness {
            l.shut();
        }
        if let Some(close) = self.closer.take() {
            close();
        }
    }
}

impl std::fmt::Debug for HubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubClient").field("connected", &self.is_connected()).finish_non_exhaustive()
    }
}

impl HubClient {
    /// Connects to the hub's socket. Fails at once if no hub is listening.
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        Self::connect_with_waker(socket, || {})
    }

    /// Connects, and calls `waker` (from the client's reader thread) whenever a message
    /// arrives or the connection closes.
    #[cfg(unix)]
    pub fn connect_with_waker(socket: &Path, waker: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let stream = std::os::unix::net::UnixStream::connect(socket)?;
        let reader = stream.try_clone()?;
        let closer = stream.try_clone()?;
        let mut client = Self::start(reader, stream, waker)?;
        client.closer = Some(Box::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        }));
        Ok(client)
    }

    /// Connects to the hub's named pipe, refusing one that belongs to another user, and calls
    /// `waker` whenever a message arrives or the connection closes.
    #[cfg(windows)]
    pub fn connect_with_waker(socket: &Path, waker: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        use tokio::net::windows::named_pipe::ClientOptions;
        const ERROR_PIPE_BUSY: i32 = 231;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build()?;
        let pipe = {
            let _context = runtime.enter();
            // Every instance busy: the hub is between accepting one window and offering the
            // next instance. Retry briefly.
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match ClientOptions::new().open(socket.as_os_str()) {
                    Ok(pipe) => break pipe,
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => return Err(e),
                }
            }
        };
        if !hird_winsys::owned_by_current_user(&pipe)? {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the hub pipe belongs to another user"));
        }
        let connected = Arc::new(AtomicBool::new(true));
        let (out_tx, mut out_rx) = crate::attach_writer::channel();
        let (data_tx, data) = mpsc::channel();
        let mut realtime = realtime::Reader::new(&out_tx);
        let routes = realtime.routes.clone();
        let (in_tx, in_rx) = mpsc::channel::<Message>();
        let compression = Compression::default();
        let (reading, writing) = (compression.clone(), compression.clone());
        let close = Arc::new(tokio::sync::Notify::new());
        let waker = Arc::new(Mutex::new(waker));
        let relay_wake = Self::relay_waker(&waker);
        let waker = move || if let Ok(w) = waker.lock() { w() };
        let (alive, closed) = (connected.clone(), close.clone());
        std::thread::Builder::new().name("hird-hub-client-pipe".into()).spawn(move || {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            runtime.block_on(async move {
                let (mut reader, mut writer) = tokio::io::split(pipe);
                let read = async {
                    let mut decoder = message_chunks::Decoder::new(true);
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        let n = match reader.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        decoder.push(&buf[..n]);
                        if !deliver(&mut decoder, &in_tx, &data_tx, &mut realtime, &waker, &reading, None) {
                            break;
                        }
                    }
                };
                let write = async {
                    let mut compressor = crate::attach_writer::BatchWriter::new(compress::CLIENT_TO_HUB);
                    while let Some(first) = out_rx.recv().await {
                        let Some(frame) = next_write(&mut out_rx, first, &mut compressor, &writing) else { break };
                        if frame.is_empty() {
                            continue;
                        }
                        if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    () = read => {}
                    () = write => {}
                    () = closed.notified() => {}
                }
                alive.store(false, Ordering::SeqCst);
                waker();
            });
        })?;
        Ok(Self {
            outgoing: out_tx,
            observer: Mutex::default(),
            relay_wake,
            routes,
            incoming: in_rx,
            data,
            held: Mutex::new(VecDeque::new()),
            connected,
            next_id: AtomicI64::new(1),
            closer: Some(Box::new(move || close.notify_one())),
            hello: compression.hello,
            liveness: None,
            socket: None,
            background: AtomicBool::new(false),
        })
    }

    #[cfg(not(any(unix, windows)))]
    pub fn connect_with_waker(_socket: &Path, _waker: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "the hub client is not available on this platform yet"))
    }

    /// Connects to a hub's Tailscale attach listener (docs/02-architecture.md#attaching-over-tailscale)
    /// — the Android client's way in. The same frames and methods as the local socket; the hub
    /// closes the connection at once unless this device is on the hub host's own Tailscale login.
    /// Calls `waker` whenever a message arrives or the connection closes.
    pub fn connect_tcp(addr: std::net::SocketAddr, waker: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let stream = tcp_connect(addr, None)?;
        stream.set_nodelay(true)?;
        crate::tailnet::keep_alive(&socket2::SockRef::from(&stream))?;
        let reader = stream.try_clone()?;
        let closer = stream.try_clone()?;
        let killer = stream.try_clone()?;
        let socket = stream.try_clone()?;
        let liveness = crate::liveness::Liveness::new();
        // The window hears when a probe goes out (and, from the reader, when it is answered):
        // it says it is checking the connection while one is out a while.
        let waker = Arc::new(Mutex::new(waker));
        let probe_waker = waker.clone();
        let wake_probe = move || if let Ok(w) = probe_waker.lock() { w() };
        let mut client = Self::start_watched(reader, stream, waker, Some(liveness.clone()))?;
        client.socket = Some(socket);
        client.closer = Some(Box::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        }));
        // A link that stops answering while the client waits is closed (P618); the reader
        // then sees the end, and the window attaches again.
        let ping = client.outgoing.clone();
        liveness.watch(move |m| {
            let sent = ping.send(m).is_ok();
            wake_probe();
            sent
        }, move || {
            let _ = killer.shutdown(std::net::Shutdown::Both);
        })?;
        Ok(client)
    }

    /// Attaches through a command whose standard streams reach the hub: `wsl.exe … hird
    /// hub-bridge` or `ssh … hird hub-bridge`, how the PC's window reaches a hub that moved
    /// there (docs/15-hub-transfer.md#the-pcs-window). The command is killed when the client
    /// closes; its standard error is discarded.
    pub fn connect_command(mut command: std::process::Command, waker: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(std::io::Error::other("the bridge's standard streams were not captured"));
        };
        let mut client = Self::start(stdout, stdin, waker)?;
        let child = Mutex::new(Some(child));
        client.closer = Some(Box::new(move || {
            if let Some(mut child) = child.lock().ok().and_then(|mut c| c.take()) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }));
        Ok(client)
    }

    fn relay_waker(waker: &Arc<Mutex<impl Fn() + Send + 'static>>) -> desktop::Wake {
        let waker = waker.clone();
        Arc::new(move || if let Ok(w) = waker.lock() { w() })
    }

    fn start(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        waker: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start_watched(reader, writer, Arc::new(Mutex::new(waker)), None)
    }

    fn start_watched(
        mut reader: impl Read + Send + 'static,
        mut writer: impl Write + Send + 'static,
        waker: Arc<Mutex<impl Fn() + Send + 'static>>,
        liveness: Option<Arc<crate::liveness::Liveness>>,
    ) -> std::io::Result<Self> {
        let connected = Arc::new(AtomicBool::new(true));
        let (out_tx, mut out_rx) = crate::attach_writer::channel();
        let (data_tx, data) = mpsc::channel();
        let mut realtime = realtime::Reader::new(&out_tx);
        let routes = realtime.routes.clone();
        let (in_tx, in_rx) = mpsc::channel::<Message>();
        let compression = Compression::default();
        let (reading, writing) = (compression.clone(), compression.clone());
        let alive = connected.clone();
        let writing_activity = liveness.clone();
        let relay_wake = Self::relay_waker(&waker);
        let on_write_failure = waker.clone();
        let wake_writer = move || if let Ok(w) = on_write_failure.lock() { w() };
        let waker = move || if let Ok(w) = waker.lock() { w() };
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        std::thread::Builder::new().name("hird-hub-client-write".into()).spawn(move || {
            let mut compressor = crate::attach_writer::BatchWriter::new(compress::CLIENT_TO_HUB);
            while let Some(first) = runtime.block_on(out_rx.recv()) {
                let Some(frame) = next_write(&mut out_rx, first, &mut compressor, &writing) else {
                    if let Some(l) = &writing_activity { l.failed(DiagnosticKind::EncodeError); }
                    alive.store(false, Ordering::SeqCst);
                    wake_writer();
                    break;
                };
                if frame.is_empty() {
                    continue;
                }
                if writer.write_all(&frame).and_then(|()| writer.flush()).is_err() {
                    if let Some(l) = &writing_activity { l.failed(DiagnosticKind::WriteError); }
                    alive.store(false, Ordering::SeqCst);
                    wake_writer();
                    break;
                }
            }
        })?;
        let alive = connected.clone();
        let activity = liveness.clone();
        std::thread::Builder::new().name("hird-hub-client-read".into()).spawn(move || {
            let mut decoder = message_chunks::Decoder::new(true);
            let mut buf = vec![0u8; 64 * 1024];
            let cause = loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break DiagnosticKind::Eof,
                    Err(_) => break DiagnosticKind::ReadError,
                    Ok(n) => n,
                };
                if activity.as_ref().is_some_and(|l| l.received()) {
                    waker();
                }
                decoder.push(&buf[..n]);
                if !deliver(&mut decoder, &in_tx, &data_tx, &mut realtime, &waker, &reading, activity.as_deref()) {
                    break DiagnosticKind::DecodeError;
                }
            };
            if let Some(l) = &activity { l.failed(cause); }
            alive.store(false, Ordering::SeqCst);
            waker();
        })?;
        Ok(Self {
            outgoing: out_tx,
            observer: Mutex::default(),
            relay_wake,
            routes,
            incoming: in_rx,
            data,
            held: Mutex::new(VecDeque::new()),
            connected,
            next_id: AtomicI64::new(1),
            closer: None,
            hello: compression.hello,
            liveness,
            socket: None,
            background: AtomicBool::new(false),
        })
    }

    /// Queues a message for the hub. Never blocks. A `hub/hello` also offers compression.
    pub fn send(&self, mut message: Message) -> Result<(), Disconnected> {
        if !self.is_connected() {
            return Err(Disconnected);
        }
        if let Message::Request { id, method, params } = &mut message
            && method == hird_protocol::attach::names::HELLO
            && let Some(params) = params.as_object_mut()
        {
            params.entry("compression").or_insert_with(|| compress::offer().into());
            if let Ok(mut hello) = self.hello.lock() {
                *hello = Some(id.clone());
            }
        }
        if let Some(l) = &self.liveness {
            l.sent();
        }
        if matches!(&message, Message::Response { .. }) {
            // Replies to the hub's browser calls can carry screenshots and page snapshots.
            self.outgoing.bulk_reply(message).map_err(|_| Disconnected)
        } else {
            self.outgoing.send(message).map_err(|_| Disconnected)
        }
    }

    /// Queues terminal input within the stream's available credit.
    pub fn send_data(&self, stream: StreamId, bytes: Vec<u8>) -> Result<(), Disconnected> {
        use hird_protocol::schedule::CHUNK_MIN;
        if !self.is_connected() {
            return Err(Disconnected);
        }
        if let Some(l) = &self.liveness {
            l.sent();
        }
        if bytes.len() <= CHUNK_MIN {
            return self.outgoing.data(stream, bytes).map_err(|_| Disconnected);
        }
        for chunk in bytes.chunks(CHUNK_MIN) {
            self.outgoing.data(stream, chunk.to_vec()).map_err(|_| Disconnected)?;
        }
        Ok(())
    }

    /// Receives terminal output. Return credit once the consumer accepts these bytes.
    pub fn try_recv_data(&self) -> Option<(StreamId, Vec<u8>)> {
        self.data.try_recv().ok()
    }

    /// Waits for terminal bytes on a worker thread.
    pub fn recv_data_timeout(&self, timeout: Duration) -> Result<(StreamId, Vec<u8>), mpsc::RecvTimeoutError> {
        self.data.recv_timeout(timeout)
    }

    /// The next message from the hub, if one has arrived. Never blocks.
    pub fn try_recv(&self) -> Option<Message> {
        if let Some(held) = self.held.lock().ok().and_then(|mut h| h.pop_front()) {
            return Some(held);
        }
        self.incoming.try_recv().ok()
    }

    /// Closes the connection now (also done on drop).
    pub fn close(&mut self) {
        if let Some(close) = self.closer.take() {
            close();
        }
    }

    /// Check a client over TCP's link now (P618): when the app comes back to the foreground,
    /// if it has been quiet a while; when the network changed (`network_changed`), whatever it
    /// was doing. A dead link is then closed within [`crate::liveness::PROBE_AFTER`] +
    /// [`crate::liveness::DEAD_AFTER`]. Costs one small request each way, and back in the
    /// foreground nothing at all on a link that was busy just now.
    pub fn check_link(&self, network_changed: bool) {
        if let Some(l) = &self.liveness {
            l.check_now(network_changed);
        }
    }

    /// Start an immediate check of the existing TCP link after screen-off.
    pub fn screen_woke(&self) {
        if let Some(l) = &self.liveness { l.screen_woke(); }
    }

    /// True until the first incoming byte or connection failure.
    pub fn waking(&self) -> bool {
        self.liveness.as_ref().is_some_and(|l| l.waking())
    }

    /// Commit a replacement that answered first. Drop this client on success.
    pub fn retire_for_wake(&self) -> Option<Duration> {
        self.liveness.as_ref()?.retire_for_wake()
    }

    /// The window went to the background or came back (P620): a TCP attach probes an idle link
    /// after [`crate::tailnet::BACKGROUND_KEEPALIVE_IDLE_CLIENT`] instead of 30 s, so neither
    /// its own probes nor the Tailscale heartbeats each probe restarts keep the radio awake.
    /// Nothing for a local socket; cheap to call on every frame.
    pub fn set_background(&self, background: bool) {
        if self.background.swap(background, Ordering::Relaxed) == background {
            return;
        }
        if let Some(socket) = &self.socket {
            let idle = if background { crate::tailnet::BACKGROUND_KEEPALIVE_IDLE_CLIENT } else { crate::tailnet::KEEPALIVE_IDLE };
            let _ = crate::tailnet::keep_alive_after(&socket2::SockRef::from(socket), idle);
        }
    }

    /// Whether the connection is still open (messages already received can still be read).
    /// How long the link's probe has gone unanswered (P618): `None` when none is out.
    pub fn link_unanswered_for(&self) -> Option<Duration> {
        self.liveness.as_ref().and_then(|l| l.unanswered_for())
    }

    /// Adapt an established phone link to its path, and drain opt-in diagnostics.
    pub fn phone_link(&self, mobile_vpn: bool, enabled: bool, events: &mut Vec<DiagnosticEvent>) {
        if let Some(l) = &self.liveness { l.update(mobile_vpn, enabled, events); }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// A fresh request id (this client's own id space).
    pub fn next_id(&self) -> RpcId {
        RpcId::Number(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// Sends a request and **blocks** until its answer arrives — for tools, tests, and a
    /// command line, never for a GUI thread. Other messages that arrive meanwhile are kept for
    /// [`HubClient::try_recv`].
    pub fn request_blocking(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, ErrorObject> {
        let id = self.next_id();
        self.send(Message::request(id.clone(), method, params))
            .map_err(|_| ErrorObject::new(ErrorCode::InternalError, "the hub connection is closed"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorObject::new(ErrorCode::InternalError, format!("no answer to {method} within {timeout:?}")));
            }
            match self.incoming.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok(Message::Response { id: rid, result }) if rid == id => return Ok(result),
                Ok(Message::Error { id: Some(rid), error }) if rid == id => return Err(error),
                Ok(other) => {
                    if let Ok(mut held) = self.held.lock() {
                        held.push_back(other);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ErrorObject::new(ErrorCode::InternalError, "the hub connection closed"));
                }
            }
        }
    }
}

/// The bytes of one write: `first` and whatever else is queued, compressed once the hub
/// agreed. `None`: the compressor failed and the connection must end.
fn next_write(rx: &mut crate::attach_writer::Receiver, first: crate::attach_writer::Packet, compressor: &mut crate::attach_writer::BatchWriter, compression: &Compression) -> Option<Vec<u8>> {
    if let Some(algorithm) = compression.chosen.get() {
        compressor.start(*algorithm);
    }
    let batch = rx.batch(first, compressor);
    compressor.encode(&batch).ok()
}

/// Hands every complete message in `decoder` to the reader side. False when the connection
/// should end (garbage from the hub, or nobody listening any more).
fn deliver(decoder: &mut message_chunks::Decoder, in_tx: &mpsc::Sender<Message>, data_tx: &mpsc::Sender<(StreamId, Vec<u8>)>, realtime: &mut realtime::Reader, waker: &impl Fn(), compression: &Compression, activity: Option<&crate::liveness::Liveness>) -> bool {
    loop {
        match decoder.next_frame() {
            Ok(Some(Frame::Message(payload))) => {
                let Ok(message) = Message::from_json(&payload) else { return false };
                if compression.observe(&message, decoder) {
                    continue;
                }
                if crate::liveness::is_probe_reply(&message) {
                    if let Some(l) = activity { l.reply(&message); }
                    waker();
                    continue;
                }
                if in_tx.send(message).is_err() {
                    return false;
                }
                waker();
            }
            Ok(Some(Frame::Data { stream, bytes })) => {
                match realtime.receive(stream, bytes) {
                    Ok(Some(frame)) => {
                        if data_tx.send(frame).is_err() { return false; }
                        waker();
                    }
                    Ok(None) => {}
                    Err(()) => return false,
                }
            }
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

/// Connects to a running hub, or calls `start` (which should launch `hird hub` detached) and
/// waits up to `timeout` for it to listen. `start` is called at most once.
pub fn connect_or_start(
    socket: &Path,
    start: impl FnOnce() -> std::io::Result<()>,
    timeout: Duration,
) -> std::io::Result<HubClient> {
    if let Ok(client) = HubClient::connect(socket) {
        return Ok(client);
    }
    start()?;
    let deadline = Instant::now() + timeout;
    loop {
        match HubClient::connect(socket) {
            Ok(client) => return Ok(client),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Connects to a hub's Tailscale listener. A connection whose two ends are the same
/// `address:port` is refused as "not reachable" and closed: with the hub down on this very
/// machine, a connect can pick the hub's port as its own source port (it lies in the ephemeral
/// range on Linux) and connect to itself, which would hold the port the hub needs. `local`
/// binds the source first (tests only).
pub(crate) fn tcp_connect(addr: std::net::SocketAddr, local: Option<std::net::SocketAddr>) -> std::io::Result<std::net::TcpStream> {
    let socket = socket2::Socket::new(socket2::Domain::for_address(addr), socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    if let Some(local) = local {
        socket.bind(&local.into())?;
    }
    socket.connect_timeout(&addr.into(), Duration::from_secs(10))?;
    if socket.local_addr()?.as_socket() == socket.peer_addr()?.as_socket() {
        // Closed with a reset, not a FIN: nothing is left in TIME_WAIT on the hub's port.
        let _ = socket.set_linger(Some(Duration::ZERO));
        drop(socket);
        return Err(std::io::Error::new(std::io::ErrorKind::ConnectionRefused, format!("nothing is listening on {addr}")));
    }
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_fork::rusty_fork_test;

    /// P620: in the background a TCP attach probes an idle link after 5 minutes, not 30 s.
    #[cfg(any(target_os = "android", target_os = "linux"))]
    #[test]
    fn a_client_in_the_background_probes_its_idle_link_rarely() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = HubClient::connect_tcp(listener.local_addr().unwrap(), || {}).unwrap();
        let idle = || socket2::SockRef::from(client.socket.as_ref().unwrap()).tcp_keepalive_time().unwrap();
        assert_eq!(idle(), crate::tailnet::KEEPALIVE_IDLE);
        client.set_background(true);
        assert_eq!(idle(), crate::tailnet::BACKGROUND_KEEPALIVE_IDLE_CLIENT);
        client.set_background(true);
        assert_eq!(idle(), crate::tailnet::BACKGROUND_KEEPALIVE_IDLE_CLIENT);
        client.set_background(false);
        assert_eq!(idle(), crate::tailnet::KEEPALIVE_IDLE);
    }

    // A parallel test spawning a process can pass the probe socket to its child until
    // exec, even with CLOEXEC. Run alone so the immediate rebind tests our own close.
    rusty_fork_test! {
        /// With nothing listening, a connect whose source is the destination's own address and
        /// port reaches itself (TCP simultaneous open). The client refuses it and keeps nothing,
        /// so the port is free for the hub at once.
        #[test]
        fn a_connection_to_itself_is_refused_and_closed() {
            // Other tests and the runner use 127.0.0.1. Linux routes all of 127/8 to loopback,
            // so a separate address avoids their ephemeral sockets while the probe binds its port.
            #[cfg(target_os = "linux")]
            let ip = [127, 0, 0, 42];
            #[cfg(not(target_os = "linux"))]
            let ip = [127, 0, 0, 1];
            let addr = std::net::TcpListener::bind((std::net::Ipv4Addr::from(ip), 0))
                .unwrap().local_addr().unwrap();
            let err = tcp_connect(addr, Some(addr)).expect_err("a self-connect is never kept");
            #[cfg(target_os = "linux")]
            {
                assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused, "{err}");
                assert!(err.to_string().contains("nothing is listening"), "{err}");
            }
            let _ = err;
            std::net::TcpListener::bind(addr).expect("the port is free again for the hub");
        }
    }

    #[test]
    fn an_ordinary_connection_is_kept() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = tcp_connect(listener.local_addr().unwrap(), None).expect("connects");
        assert_ne!(stream.local_addr().unwrap(), stream.peer_addr().unwrap());
    }
}
