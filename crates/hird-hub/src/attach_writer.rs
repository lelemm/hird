//! Outbound attach frames. One writer holds at most one batch outside the queues.
//!
//! The writer takes what is ready in priority order (up to [`BATCH_LIMIT`] raw bytes) and
//! writes it at once. Once compression is agreed in `hub/hello`, the frames after the hello
//! answer travel in `0x03` frames of the connection's own stream ([`compress`]); the stream
//! starts and ends with the connection.
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc;

use crate::load::WriterLoad;
use hird_protocol::StreamId;
use hird_protocol::compress::{self, Algorithm};
use hird_protocol::frame::{FrameError, encode_data_frame};
use hird_protocol::message_chunks;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message};

mod pieces;
pub(crate) use pieces::Pieces;
use pieces::{CAPACITY, Control, Pending, Schedule};

const PICTURE_CREDITS: usize = 64;

pub(crate) enum Packet {
    /// A committed realtime fragment or its reverse credit.
    Piece(StreamId, Vec<u8>),
    Rpc(Message),
    /// Pre-encoded RPC wire frames (e.g. a broadcast notification or packed listing response),
    /// shared across windows without re-serializing JSON per connection.
    Preencoded { kind: Cow<'static, str>, frames: Arc<[u8]> },
    Data(StreamId, Vec<u8>),
    OpaqueData(StreamId, Vec<u8>),
    /// Recheck expiry and sender lifetime just before encoding.
    Realtime(StreamId, Vec<u8>, Ticket),
    /// Everything after this packet may be compressed: queued right after the hello answer
    /// that agreed to it, so that answer itself is always plain.
    StartCompression(Algorithm),
}

impl std::fmt::Debug for Packet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Packet").field(&self.kind()).finish()
    }
}

impl Packet {
    /// The key the packet's bytes are counted under in load diagnostics (P617).
    pub(crate) fn kind(&self) -> String {
        match self {
            Self::Rpc(msg) => hird_protocol::wire_stats::message_key(msg, None),
            Self::Preencoded { kind, .. } => kind.as_ref().to_owned(),
            Self::Piece(..) | Self::Data(..) | Self::OpaqueData(..) | Self::Realtime(..) => "data".to_owned(),
            Self::StartCompression(_) => "compression".to_owned(),
        }
    }

    pub(crate) fn encode(self, buffer: &mut Vec<u8>) -> Result<(), FrameError> {
        buffer.clear();
        match self {
            Self::StartCompression(_) => Ok(()),
            Self::Preencoded { frames, .. } => {
                buffer.extend_from_slice(&frames);
                Ok(())
            }
            Self::Rpc(msg) => {
                let payload = msg.to_json();
                if let Err(error) = message_chunks::encode_into(&payload, Some(0), buffer) {
                    buffer.clear();
                    let id = match msg {
                        Message::Response { id, .. } => Some(id),
                        Message::Error { id, .. } => id,
                        _ => return Err(error),
                    };
                    let response = Message::Error { id, error: ErrorObject::new(ErrorCode::LimitExceeded, "result exceeds the attach message limit") };
                    message_chunks::encode_into(&response.to_json(), None, buffer)?;
                }
                Ok(())
            }
            Self::Realtime(stream, bytes, active) => {
                if active.valid() { encode_data_frame(stream, &bytes, buffer) } else { Ok(()) }
            }
            Self::Piece(stream, bytes) | Self::Data(stream, bytes) | Self::OpaqueData(stream, bytes) => encode_data_frame(stream, &bytes, buffer),
        }
    }
}

/// A bounded, revocable FIFO on the priority lane. Hold one per negotiated
/// stream. All clones share the same quota, independent of the other streams.
#[derive(Clone, Debug)]
pub struct RealtimeSender {
    stream: StreamId,
    max_age: Option<std::time::Duration>,
    tx: mpsc::Sender<Pending>,
    global: Option<Arc<tokio::sync::Semaphore>>,
    load: Arc<WriterLoad>,
    slots: Arc<tokio::sync::Semaphore>,
    capacity: usize,
    active: Arc<()>,
}

pub(crate) struct Ticket {
    _slot: tokio::sync::OwnedSemaphorePermit,
    _global: Option<tokio::sync::OwnedSemaphorePermit>,
    active: std::sync::Weak<()>,
    expires: Option<Instant>,
}

impl Ticket {
    fn valid(&self) -> bool {
        self.active.upgrade().is_some() && self.expires.is_none_or(|t| Instant::now() < t)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("realtime attach stream unavailable, full or frame too large")]
pub struct RealtimeUnavailable;

impl RealtimeSender {
    /// Every packet this sender queued has left the queue (written, or expired). A caller
    /// that must not lose its last packet keeps the sender until this is true.
    pub fn drained(&self) -> bool {
        self.slots.available_permits() >= self.capacity
    }

    /// Nonblocking. Each accepted payload is one opaque message. Dropping
    /// the last sender cancels packets still in the queue.
    pub fn send(&self, bytes: Vec<u8>) -> Result<(), RealtimeUnavailable> {
        if bytes.len() > hird_protocol::attach::MAX_REALTIME_FRAME {
            return Err(RealtimeUnavailable);
        }
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| RealtimeUnavailable)?;
        let global = self.global.clone()
            .map(|s| s.try_acquire_owned()).transpose().map_err(|_| RealtimeUnavailable)?;
        let permit = self.tx.try_reserve().map_err(|_| RealtimeUnavailable)?;
        let now = Instant::now();
        let ticket = Ticket {
            _slot: slot, _global: global, active: Arc::downgrade(&self.active),
            expires: self.max_age.and_then(|age| now.checked_add(age)),
        };
        self.load.queue.push();
        permit.send(Pending { at: now, stream: self.stream, bytes, ticket, offset: 0 });
        Ok(())
    }
}

type Queued = (Instant, Packet);

#[derive(Clone, Debug)]
pub(crate) struct Sender {
    pub(crate) load: Arc<WriterLoad>,
    /// The algorithm this side agreed to receive in `0x03` frames, set once.
    inbound: Arc<OnceLock<Algorithm>>,
    realtime: mpsc::Sender<Pending>,
    global: Arc<tokio::sync::Semaphore>,
    picture: mpsc::Sender<Pending>,
    control: mpsc::Sender<Control>,
    ordinary: mpsc::UnboundedSender<Queued>,
    bulk: mpsc::UnboundedSender<Queued>,
    terminal: mpsc::UnboundedSender<Queued>,
    /// Answers to a window's state-changing requests (P618): ahead of ordinary events.
    reply: mpsc::UnboundedSender<Queued>,
}

impl Sender {
    pub(crate) fn send(&self, msg: Message) -> Result<(), ()> {
        let queue = match &msg {
            Message::Request { method, .. } | Message::Notification { method, .. }
                if method.starts_with("hub/terminal/") || method.starts_with("hub/voice/") || method.starts_with("hub/voiceCall/") || method == "stream/credit"
                    || method == hird_protocol::attach::names::PING =>
            {
                &self.terminal
            }
            Message::Request { method,.. } if matches!(method.as_str(),hird_protocol::attach::names::PROJECT_ICON_FILE_CHUNK | hird_protocol::attach::names::PROJECT_ICON_READ) => &self.bulk,
            Message::Request { method, params, .. }
                if method == hird_protocol::attach::names::REQUEST
                    && params["method"]
                        .as_str()
                        .and_then(hird_protocol::methods::request_info)
                        .is_some_and(|info| info.request_class == hird_protocol::schedule::Class::Bulk) =>
            {
                &self.bulk
            }
            _ => &self.ordinary,
        };
        self.push(queue, Packet::Rpc(msg))
    }

    /// Sends pre-encoded RPC wire frames on the ordinary lane (shared across windows via `Arc`).
    pub(crate) fn send_preencoded(&self, kind: Cow<'static, str>, frames: Arc<[u8]>) -> Result<(), ()> {
        self.push(&self.ordinary, Packet::Preencoded { kind, frames })
    }

    /// The answer to a state-changing request a window is waiting on (a Send, an approval):
    /// it goes before ordinary events already queued, after interactive frames (P618). Only
    /// answers whose order against earlier events does not matter come here; a subscription's
    /// answer, which follows its catch-up events, never does.
    pub(crate) fn op_reply(&self, msg: Message) -> Result<(), ()> {
        self.push(&self.reply, Packet::Rpc(msg))
    }

    pub(crate) fn bulk_reply(&self, msg: Message) -> Result<(), ()> {
        self.push(&self.bulk, Packet::Rpc(msg))
    }

    /// Stream setup and subsequent events on that stream share FIFO ordering.
    pub(crate) fn terminal_reply(&self, msg: Message) -> Result<(), ()> {
        self.push(&self.terminal, Packet::Rpc(msg))
    }

    pub(crate) fn data(&self, stream: StreamId, bytes: Vec<u8>) -> Result<(), ()> {
        self.push(&self.terminal, Packet::Data(stream, bytes))
    }

    /// Queue a pre-compressed picture on the bulk lane (P697). The mark travels
    /// with the packet, so closing or reusing the id cannot affect queued data.
    #[allow(dead_code)] // Used by the desktop picture sender in the next slice.
    pub(crate) fn opaque_data(&self, stream: StreamId, bytes: Vec<u8>) -> Result<(), ()> {
        self.push(&self.bulk, Packet::OpaqueData(stream, bytes))
    }

    // For paced bulk only, queue time is the earliest eligible instant.
    pub(crate) fn paced_data(&self, stream: StreamId, bytes: Vec<u8>, at: Instant) -> Result<(), ()> {
        self.load.queue.push();
        self.bulk.send((at, Packet::OpaqueData(stream, bytes))).map_err(|_| self.load.queue.cancel())
    }

    pub(crate) fn pieces(&self) -> Pieces {
        Pieces::new(&self.control)
    }

    pub(crate) fn realtime(&self, stream: StreamId, capacity: usize, max_age: Option<std::time::Duration>) -> RealtimeSender {
        use hird_protocol::attach::{PICTURE_FRAGMENT_BIT, STREAM_MASK};
        // Picture grants must still fit when all ordinary realtime slots are
        // occupied. Keep their own budget across route replacement.
        let (tx, global) = if stream.0 & !STREAM_MASK == PICTURE_FRAGMENT_BIT {
            (self.picture.clone(), None)
        } else {
            (self.realtime.clone(), Some(self.global.clone()))
        };
        RealtimeSender {
            stream, max_age, tx, global, load: self.load.clone(),
            slots: Arc::new(tokio::sync::Semaphore::new(capacity.min(CAPACITY))),
            capacity: capacity.min(CAPACITY),
            active: Arc::new(()),
        }
    }

    /// The hub agreed to `algorithm` in its hello answer, already queued: accept `0x03` frames
    /// from the client, and compress what is queued after the answer. Once per connection.
    pub(crate) fn start_compression(&self, algorithm: Algorithm) {
        if self.inbound.set(algorithm).is_ok() {
            let _ = self.push(&self.ordinary, Packet::StartCompression(algorithm));
        }
    }

    /// What the reader side checks before reading a `0x03` frame.
    pub(crate) fn inbound(&self) -> Arc<OnceLock<Algorithm>> {
        self.inbound.clone()
    }
    fn push(&self, queue: &mpsc::UnboundedSender<Queued>, packet: Packet) -> Result<(), ()> {
        self.load.queue.push();
        queue.send((Instant::now(), packet)).map_err(|_| self.load.queue.cancel())
    }
}

pub(crate) struct Receiver {
    pub(crate) load: Arc<WriterLoad>,
    realtime: mpsc::Receiver<Pending>,
    picture: mpsc::Receiver<Pending>,
    control: mpsc::Receiver<Control>,
    schedule: Schedule,
    ordinary: mpsc::UnboundedReceiver<Queued>,
    bulk: mpsc::UnboundedReceiver<Queued>,
    terminal: mpsc::UnboundedReceiver<Queued>,
    reply: mpsc::UnboundedReceiver<Queued>,
    delayed: Option<Queued>,
    burst: usize,
}

pub(crate) fn channel() -> (Sender, Receiver) {
    let (realtime, realtime_rx) = mpsc::channel(CAPACITY);
    let (picture, picture_rx) = mpsc::channel(PICTURE_CREDITS);
    let global = Arc::new(tokio::sync::Semaphore::new(CAPACITY));
    // Reserve control space even under saturation. One outstanding piece
    // each way means at most one inbound ACK and one ACK to send.
    let (control, control_rx) = mpsc::channel(2);
    let (ordinary, o) = mpsc::unbounded_channel();
    let (bulk, b) = mpsc::unbounded_channel();
    let (terminal, t) = mpsc::unbounded_channel();
    let (reply, r) = mpsc::unbounded_channel();
    let load = Arc::new(WriterLoad::default());
    (
        Sender { load: load.clone(), realtime, global, picture, control, inbound: Arc::default(), ordinary, terminal, bulk, reply },
        Receiver {
            load,
            realtime: realtime_rx,
            picture: picture_rx,
            control: control_rx,
            schedule: Schedule::default(),
            ordinary: o,
            bulk: b,
            terminal: t,
            reply: r,
            delayed: None,
            burst: 0,
        },
    )
}

impl Receiver {
    pub(crate) async fn recv(&mut self) -> Option<Packet> {
        let (queued_at, packet) = self.next().await?;
        self.load.queue.pop(queued_at.elapsed());
        Some(packet)
    }

    /// The next packet in the same order [`Receiver::recv`] would give it, if one is ready.
    pub(crate) fn try_recv(&mut self) -> Option<Packet> {
        let (queued_at, packet) = self.try_next()?;
        self.load.queue.pop(queued_at.elapsed());
        Some(packet)
    }

    fn priority(&mut self) -> Option<Queued> {
        while let Ok(event) = self.control.try_recv() {
            if let Some(packet) = self.schedule.control(event, &self.load) {
                return Some(packet);
            }
        }
        if let Ok(message) = self.picture.try_recv() {
            return Some(message.whole());
        }
        while let Ok(message) = self.realtime.try_recv() {
            self.schedule.enqueue(message);
        }
        self.schedule.take(&self.load)
    }

    fn try_next(&mut self) -> Option<Queued> {
        if let Some(packet) = self.priority() { return Some(packet); }
        if self.burst >= 8 {
            self.burst = 0;
            if let Ok(packet) = self.reply.try_recv().or_else(|_| self.ordinary.try_recv()) {
                return Some(packet);
            }
        }
        if let Ok(packet) = self.terminal.try_recv() {
            self.burst += 1;
            return Some(packet);
        }
        self.burst = 0;
        self.reply.try_recv().or_else(|_| self.ordinary.try_recv()).ok().or_else(|| {
            let packet = self.delayed.take().or_else(|| self.bulk.try_recv().ok())?;
            if packet.0 <= Instant::now() { return Some(packet); }
            self.delayed = Some(packet);
            None
        })
    }

    /// `first` and whatever else is ready, as runs of encoded frames in wire order. A packet
    /// that cannot be encoded is logged and skipped, as before batching.
    pub(crate) fn batch(&mut self, first: Packet, writer: &mut BatchWriter) -> Batch {
        let mut batch = Batch::default();
        let mut frame = Vec::new();
        let mut next = Some(first);
        while let Some(packet) = next.take() {
            if let Packet::StartCompression(algorithm) = packet {
                writer.start(algorithm);
                if batch.raw < BATCH_LIMIT {
                    next = self.try_recv();
                }
                continue;
            }
            let end_batch = matches!(packet, Packet::Realtime(..) | Packet::Piece(..))
                || matches!(&packet, Packet::OpaqueData(id, _) if id.0 & hird_protocol::attach::PICTURE_FRAGMENT_BIT != 0);
            let compress = writer.encoder.is_some() && !matches!(packet, Packet::OpaqueData(..) | Packet::Realtime(..) | Packet::Piece(..));
            let kind = packet.kind();
            if let Err(error) = packet.encode(&mut frame) {
                crate::core::log(format!("cannot send a hub message: {error}"));
            } else if !frame.is_empty() {
                batch.kinds.push((kind, frame.len()));
                batch.push(compress, &frame);
            }
            if !end_batch && batch.raw < BATCH_LIMIT {
                next = self.try_recv();
            }
        }
        batch
    }

    async fn next(&mut self) -> Option<Queued> {
        loop {
            if let Some(packet) = self.priority() { return Some(packet); }
            if self.burst >= 8 {
                self.burst = 0;
                if let Ok(packet) = self.reply.try_recv().or_else(|_| self.ordinary.try_recv()) {
                    return Some(packet);
                }
            }
            let deadline = self.delayed.as_ref().map(|q| q.0);
            tokio::select! {
                biased;
                Some(event) = self.control.recv() => {
                    if let Some(packet) = self.schedule.control(event, &self.load) {
                        return Some(packet);
                    }
                }
                Some(message) = self.picture.recv() => return Some(message.whole()),
                Some(message) = self.realtime.recv() => self.schedule.enqueue(message),
                Some(packet) = self.terminal.recv() => { self.burst += 1; return Some(packet); }
                Some(packet) = self.reply.recv() => { self.burst = 0; return Some(packet); }
                Some(packet) = self.ordinary.recv() => { self.burst = 0; return Some(packet); }
                _ = async { if let Some(at) = deadline { tokio::time::sleep_until(at.into()).await; } }, if deadline.is_some() => {
                    self.burst = 0;
                    return self.delayed.take();
                }
                Some(packet) = self.bulk.recv(), if deadline.is_none() => {
                    self.burst = 0;
                    if packet.0 <= Instant::now() { return Some(packet); }
                    self.delayed = Some(packet);
                }
                else => return None,
            }
        }
    }
}

/// Ready frames are written together up to this many raw bytes.
pub(crate) const BATCH_LIMIT: usize = 64 * 1024;
/// More raw bytes than this to compress at once is work for the blocking pool, not for the
/// hub's single I/O thread.
pub(crate) const INLINE_COMPRESS: usize = 16 * 1024;

/// One write's frames: runs in wire order, compressible ones together, plain ones apart.
#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) segments: Vec<(bool, Vec<u8>)>,
    /// Raw bytes in the batch.
    pub(crate) raw: usize,
    /// Raw bytes that go through the compressor.
    pub(crate) to_compress: usize,
    /// Each frame's load-diagnostics key and raw (uncompressed) size (P617).
    pub(crate) kinds: Vec<(String, usize)>,
}

impl Batch {
    pub(crate) fn push(&mut self, compressed: bool, frame: &[u8]) {
        self.raw += frame.len();
        if compressed {
            self.to_compress += frame.len();
        }
        match self.segments.last_mut() {
            Some((c, bytes)) if *c == compressed => bytes.extend_from_slice(frame),
            _ => self.segments.push((compressed, frame.to_vec())),
        }
    }

    /// Whether compressing it would hold the I/O thread too long.
    pub(crate) fn is_large(&self) -> bool {
        self.to_compress > INLINE_COMPRESS
    }
}

/// One connection's outbound compression state.
#[derive(Debug)]
pub(crate) struct BatchWriter {
    tuning: compress::Tuning,
    encoder: Option<compress::Encoder>,
}

impl BatchWriter {
    /// Nothing compressed yet; once started, zstd is tuned for this side's role.
    pub(crate) fn new(tuning: compress::Tuning) -> Self {
        Self { tuning, encoder: None }
    }

    /// Compress from now on. A second start keeps the first stream.
    pub(crate) fn start(&mut self, algorithm: Algorithm) {
        let tuning = self.tuning;
        self.encoder.get_or_insert_with(|| compress::Encoder::new(algorithm, tuning));
    }

    /// The wire bytes of `batch`. An error means the stream is unusable: close the connection.
    pub(crate) fn encode(&mut self, batch: &Batch) -> Result<Vec<u8>, FrameError> {
        let mut wire = Vec::new();
        for (compressed, bytes) in &batch.segments {
            match self.encoder.as_mut().filter(|_| *compressed) {
                Some(encoder) => encoder.encode(bytes, &mut wire)?,
                None => wire.extend_from_slice(bytes),
            }
        }
        Ok(wire)
    }

    /// [`BatchWriter::encode`], on the blocking pool when the batch is large.
    pub(crate) async fn encode_off_loop(&mut self, batch: Batch) -> Result<Vec<u8>, FrameError> {
        if !batch.is_large() {
            return self.encode(&batch);
        }
        let mut moved = Self { tuning: self.tuning, encoder: self.encoder.take() };
        let (back, wire) = tokio::task::spawn_blocking(move || {
            let wire = moved.encode(&batch);
            (moved, wire)
        })
        .await
        .map_err(|_| FrameError::InvalidCompressed("the compressor stopped"))?;
        *self = back;
        wire
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use hird_protocol::rpc::RpcId;

    #[tokio::test]
    async fn interactive_data_overtakes_bulk_and_interleaves_with_control() {
        let (tx, mut rx) = channel();
        tx.bulk_reply(Message::Response {
            id: RpcId::Number(1),
            result: json!({}),
        })
        .unwrap();
        tx.send(Message::notification("notice", json!({}))).unwrap();
        for key in 0..10 {
            tx.data(StreamId(9), vec![key]).unwrap();
        }
        drop(tx);
        for key in 0..10 {
            if key == 8 {
                assert!(matches!(rx.recv().await, Some(Packet::Rpc(Message::Notification { .. }))));
            }
            assert!(matches!(rx.recv().await, Some(Packet::Data(StreamId(9), data)) if data == [key]));
        }
        assert!(matches!(rx.recv().await, Some(Packet::Rpc(Message::Response { .. }))));
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn opaque_pictures_are_bulk_and_bypass_compression_without_marking_the_next_use() {
        use hird_protocol::frame::{Frame, KIND_COMPRESSED, LENGTH_PREFIX};

        let (tx, mut rx) = channel();
        let mut writer = BatchWriter::new(compress::HUB_TO_CLIENT);
        writer.start(Algorithm::Deflate);
        let stream = StreamId(8);
        tx.opaque_data(stream, b"picture".to_vec()).unwrap();
        tx.data(StreamId(9), b"key".to_vec()).unwrap();
        let first = rx.recv().await.unwrap();
        let batch = rx.batch(first, &mut writer);
        let key = Frame::Data { stream: StreamId(9), bytes: b"key".to_vec() };
        assert_eq!(batch.to_compress, key.wire_len());
        let mut wire = writer.encode(&batch).unwrap();
        let picture = Frame::Data { stream, bytes: b"picture".to_vec() };
        assert!(wire.ends_with(&picture.encode().unwrap()));

        tx.data(stream, b"preview".to_vec()).unwrap();
        let first = rx.recv().await.unwrap();
        let batch = rx.batch(first, &mut writer);
        let next = writer.encode(&batch).unwrap();
        assert_eq!(next[LENGTH_PREFIX], KIND_COMPRESSED);
        wire.extend(next);
        let mut decoder = compress::Decoder::new();
        decoder.enable(Algorithm::Deflate);
        assert_eq!(decoder.decode(&wire).unwrap(), [
            key,
            picture,
            Frame::Data { stream, bytes: b"preview".to_vec() },
        ]);
    }

    /// P618: the answer to a Send overtakes ordinary events queued before it, in a batch as
    /// well as packet by packet, and interactive frames still come first.
    #[tokio::test]
    async fn an_operation_answer_overtakes_queued_events_but_not_interactive_frames() {
        let (tx, mut rx) = channel();
        for n in 0..5 {
            tx.send(Message::notification("event", json!({ "n": n }))).unwrap();
        }
        tx.data(StreamId(9), vec![1]).unwrap();
        tx.op_reply(Message::Response { id: RpcId::Number(7), result: json!({}) }).unwrap();
        assert!(matches!(rx.recv().await, Some(Packet::Data(StreamId(9), _))));
        assert!(matches!(rx.recv().await, Some(Packet::Rpc(Message::Response { id: RpcId::Number(7), .. }))));
        assert!(matches!(rx.recv().await, Some(Packet::Rpc(Message::Notification { .. }))));

        let (tx, mut rx) = channel();
        tx.send(Message::notification("event", json!({ "n": 0 }))).unwrap();
        tx.send(Message::notification("event", json!({ "n": 1 }))).unwrap();
        tx.op_reply(Message::Response { id: RpcId::Number(8), result: json!({}) }).unwrap();
        let first = rx.recv().await.unwrap();
        let mut writer = BatchWriter::new(hird_protocol::compress::HUB_TO_CLIENT);
        let batch = rx.batch(first, &mut writer);
        let order: Vec<String> = batch.kinds.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(order.len(), 3, "{order:?}");
        assert!(!order[0].contains("event"), "the answer leads the batch: {order:?}");
    }
}

#[cfg(test)]
mod realtime_tests {
    use super::*;

    #[test]
    fn independent_budgets_expiry_revocation_and_priority() {
        let (tx, mut rx) = channel();
        tx.opaque_data(StreamId(1), vec![1]).unwrap();
        let a = tx.realtime(StreamId(9), 1, None);
        let b = tx.realtime(StreamId(10), 1, Some(std::time::Duration::ZERO));
        a.send(vec![234]).unwrap();
        assert!(a.clone().send(vec![2]).is_err());
        b.send(vec![3]).unwrap();
        let mut writer = BatchWriter::new(compress::HUB_TO_CLIENT);
        writer.start(Algorithm::Deflate);
        let first = rx.try_recv().unwrap();
        assert!(!format!("{first:?}").contains("234"));
        let batch = rx.batch(first, &mut writer);
        assert_eq!(batch.to_compress, 0);
        assert_eq!(batch.raw, hird_protocol::frame::Frame::Data { stream: StreamId(9), bytes: vec![234] }.wire_len());
        a.send(vec![4]).unwrap();
        drop(a);
        for _ in 0..2 {
            let mut bytes = Vec::new();
            rx.try_recv().unwrap().encode(&mut bytes).unwrap();
            assert!(bytes.is_empty());
        }
        assert!(matches!(rx.try_recv(), Some(Packet::OpaqueData(..))));
        assert!(b.send(vec![0; hird_protocol::attach::MAX_REALTIME_FRAME+1]).is_err());
    }
}
