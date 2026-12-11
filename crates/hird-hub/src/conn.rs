//! One target's connection: a supervisor that keeps exactly one stream open, reconnecting
//! with capped exponential backoff, and a pump that moves bytes between that stream and the
//! hub core. The protocol session itself lives in the core; the pump only moves bytes.

use std::sync::Arc;
use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use hird_protocol::TargetId;
use hird_protocol::compress;
use hird_transport::{ConnectCtx, ConnectError, Connector, Stream};

use crate::attach_writer::{BATCH_LIMIT, Batch, BatchWriter};
use crate::config::Backoff;
use crate::core::CoreEvent;
use crate::load::{ControlRequest, WriterLoad};

/// One frame for the writer.
#[derive(Debug)]
pub(crate) struct Outgoing {
    pub(crate) queued_at: Instant,
    /// The encoded frame.
    pub(crate) bytes: Vec<u8>,
    /// Whether this write contributes to adaptive bulk chunk sizing.
    pub(crate) bulk: bool,
    /// Wake the scheduler after writing a paced frame.
    pub(crate) paced: bool,
    pub(crate) control: Option<ControlRequest>,
    /// The negotiated stream compression, once the handshake agreed on one: the frame may
    /// travel inside a `0x03` frame (docs/03-protocol.md#compressed-frames).
    pub(crate) compress: Option<compress::Algorithm>,
}

/// How the core nudges a supervisor: retry now (never boots a stopped machine), or start —
/// one attempt that may boot it (the user's **Start it**).
#[derive(Debug, Default)]
pub(crate) struct Wake {
    notify: Notify,
    start: AtomicBool,
}

impl Wake {
    /// Skip the backoff.
    pub(crate) fn retry(&self) {
        self.notify.notify_one();
    }

    /// Skip the backoff, and let the next attempt start the target's machine.
    pub(crate) fn start(&self) {
        self.start.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

/// What happened on a connection, tagged by generation (one per stream opened).
#[derive(Debug)]
pub(crate) enum ConnEvent {
    /// Trying to connect.
    Connecting,
    /// The connector failed; retrying after the delay.
    Failed(String),
    /// The target's machine is not running and is not started behind the user's back (a
    /// stopped WSL distro, D35). Checked again after the delay — which starts nothing — and
    /// connected as soon as it runs, or at once when the user asks to start it.
    Down(String),
    /// A stream is open: write frames to `writer`; send on `kill` to drop it.
    Opened { writer: mpsc::UnboundedSender<Outgoing>, kill: oneshot::Sender<()>, writer_load: Arc<WriterLoad> },
    /// Bytes from the target.
    Bytes { bytes: Vec<u8>, queued_at: Instant },
    /// A frame of `bytes` bytes was written, taking `elapsed`.
    Written { bytes: usize, elapsed: Duration, bulk: bool },
    /// The stream ended.
    Closed { reason: String, startup_blocked: bool },
}

/// Runs until aborted (the target is disabled or removed). Aborting drops the stream, which
/// kills the child.
pub(crate) async fn supervise(
    supervisor: u64,
    target: TargetId,
    name: String,
    connector: Arc<dyn Connector>,
    backoff: Backoff,
    wake: Arc<Wake>,
    core: mpsc::UnboundedSender<CoreEvent>,
) {
    let mut ctx = ConnectCtx { target_id: target.as_str().to_owned(), target_name: name, allow_start: false };
    let mut delay = backoff.initial;
    let mut generation = 0u64;
    loop {
        generation += 1;
        let send = |event| core.send(CoreEvent::Conn { target: target.clone(), supervisor, generation, event }).is_ok();
        if !send(ConnEvent::Connecting) {
            return;
        }
        let attempt = connector.connect(&ctx).await;
        // Permission to boot the target covers one attempt: the one the user asked for.
        ctx.allow_start = false;
        let mut startup_blocked = false;
        match attempt {
            Err(ConnectError::TargetDown(why)) => {
                if !send(ConnEvent::Down(why)) {
                    return;
                }
            }
            Err(error) => {
                if !send(ConnEvent::Failed(error.to_string())) {
                    return;
                }
            }
            Ok(stream) => {
                let (writer, frames) = mpsc::unbounded_channel();
                let (kill, killed) = oneshot::channel();
                let writer_load = Arc::new(WriterLoad::default());
                if !send(ConnEvent::Opened { writer, kill, writer_load: writer_load.clone() }) {
                    return;
                }
                let (reason, got_bytes, blocked) = pump(stream, frames, killed, &writer_load, &send).await;
                startup_blocked = blocked;
                if !send(ConnEvent::Closed { reason, startup_blocked }) {
                    return;
                }
                if got_bytes {
                    delay = backoff.initial;
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(delay), if !startup_blocked => {}
            () = wake.notify.notified() => {
                delay = backoff.initial;
                // Only **Start it** may boot the target's machine, for this one attempt.
                ctx.allow_start = wake.start.swap(false, Ordering::SeqCst);
            }
        }
        delay = (delay * 2).min(backoff.max);
    }
}

/// Moves bytes until the stream ends or is killed. Returns why it ended, and whether the
/// target sent anything at all. `on_event` gets [`ConnEvent::Bytes`] and [`ConnEvent::Written`].
async fn pump(
    stream: Stream,
    mut frames: mpsc::UnboundedReceiver<Outgoing>,
    killed: oneshot::Receiver<()>,
    load: &WriterLoad,
    on_event: impl Fn(ConnEvent) -> bool,
) -> (String, bool, bool) {
    let Stream { mut reader, mut writer, mut child } = stream;
    let mut got_bytes = false;
    let read = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) => return "the target closed the connection".to_owned(),
                Ok(n) => {
                    got_bytes = true;
                    if !on_event(ConnEvent::Bytes { bytes: buf[..n].to_vec(), queued_at: Instant::now() }) {
                        return "the hub is stopping".to_owned();
                    }
                }
                Err(e) => return format!("read failed: {e}"),
            }
        }
    };
    let write = async {
        // The connection's compression stream: it starts with this connection and ends with it.
        let mut compressor = BatchWriter::new(hird_protocol::compress::HUB_TO_TARGET);
        while let Some(first) = frames.recv().await {
            // Whatever the core has already queued goes out in the same write, in order.
            let mut raw = first.bytes.len();
            let mut batch = vec![first];
            while raw < BATCH_LIMIT {
                let Ok(next) = frames.try_recv() else { break };
                raw += next.bytes.len();
                batch.push(next);
            }
            let started = Instant::now();
            let mut wire = Batch::default();
            for frame in &batch {
                load.queue.pop(started.duration_since(frame.queued_at));
                if let Some(control) = frame.control
                    && let Ok(mut control_age) = load.control_age.lock()
                {
                    control_age.record(control, started.duration_since(frame.queued_at));
                }
                load.queued_bytes.fetch_sub(frame.bytes.len(), Ordering::Relaxed);
                if let Some(algorithm) = frame.compress {
                    compressor.start(algorithm);
                }
                wire.push(frame.compress.is_some(), &frame.bytes);
            }
            let wire = match compressor.encode_off_loop(wire).await {
                Ok(wire) => wire,
                Err(e) => return format!("compression failed: {e}"),
            };
            load.in_flight_bytes.store(wire.len(), Ordering::Relaxed);
            if let Err(e) = writer.write_all(&wire).await {
                return format!("write failed: {e}");
            }
            if let Err(e) = writer.flush().await {
                return format!("write failed: {e}");
            }
            load.in_flight_bytes.store(0, Ordering::Relaxed);
            load.written_bytes.fetch_add(wire.len(), Ordering::Relaxed);
            if let Ok(mut duration) = load.duration.lock() { duration.record(started.elapsed()); }
            for frame in &batch {
                if let Some(control) = frame.control
                    && let Ok(mut control_write) = load.control_write.lock()
                {
                    control_write.record(control, started.elapsed());
                }
            }
            // The sizes the scheduler adapts its chunks to are raw sizes.
            for frame in batch.iter().filter(|f| f.paced) {
                if !on_event(ConnEvent::Written { bytes: frame.bytes.len(), elapsed: started.elapsed(), bulk: frame.bulk }) {
                    return "the hub is stopping".to_owned();
                }
            }
        }
        "the hub dropped the connection".to_owned()
    };
    let reason = tokio::select! {
        reason = read => reason,
        reason = write => reason,
        _ = killed => "the connection was dropped".to_owned(),
    };
    let startup_error = if got_bytes { None } else { child.daemon_startup_error().await };
    match startup_error {
        Some(detail) => (detail, false, true),
        None => (reason, got_bytes, false),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Stdio;
    use hird_transport::ChildGuard;

    #[tokio::test]
    async fn refused_startup_reports_its_reason_without_protocol_bytes() {
        let mut process = tokio::process::Command::new("sh")
            .args(["-c", "printf '%s\\n' 'hirdd startup blocked: previous writer is still stopping' >&2; exit 1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stream = Stream {
            reader: Box::new(process.stdout.take().unwrap()),
            writer: Box::new(process.stdin.take().unwrap()),
            child: ChildGuard::process_with_stderr(process, false),
        };
        let (_frames, pending) = mpsc::unbounded_channel();
        let (_kill, killed) = oneshot::channel();
        let (reason, got_bytes, blocked) = pump(stream, pending, killed, &WriterLoad::default(), |_| true).await;
        assert_eq!(reason, "previous writer is still stopping");
        assert!(!got_bytes);
        assert!(blocked);
    }
}
