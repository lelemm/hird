//! Outbound attach frames. One writer holds at most one batch outside the queues.
//!
//! The writer takes what is ready in priority order (up to [`BATCH_LIMIT`] raw bytes) and
//! writes it at once. Once compression is agreed in `hub/hello`, the frames after the hello
//! answer travel in `0x03` frames of the connection's own stream ([`compress`]); the stream
//! starts and ends with the connection.
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc;

use crate::load::WriterLoad;
use hird_protocol::StreamId;
use hird_protocol::compress::{self, Algorithm};
use hird_protocol::frame::{FrameError, encode_data_frame};
use hird_protocol::message_chunks;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message};

#[derive(Debug)]
pub(crate) enum Packet {
    Rpc(Message),
    Data(StreamId, Vec<u8>),
    OpaqueData(StreamId, Vec<u8>),
    /// Everything after this packet may be compressed: queued right after the hello answer
    /// that agreed to it, so that answer itself is always plain.
    StartCompression(Algorithm),
}

impl Packet {
    /// The key the packet's bytes are counted under in load diagnostics (P617).
    pub(crate) fn kind(&self) -> String {
        match self {
            Self::Rpc(msg) => hird_protocol::wire_stats::message_key(msg, None),
            Self::Data(..) | Self::OpaqueData(..) => "data".to_owned(),
            Self::StartCompression(_) => "compression".to_owned(),
        }
    }

    pub(crate) fn encode(self, buffer: &mut Vec<u8>) -> Result<(), FrameError> {
        buffer.clear();
        match self {
            Self::StartCompression(_) => Ok(()),
            Self::Rpc(msg) => {
                let frames = match message_chunks::encode(&msg.to_json(), Some(0)) {
                    Ok(frames) => frames,
                    Err(error) => {
                        let id = match msg {
                            Message::Response { id, .. } => Some(id),
                            Message::Error { id, .. } => id,
                            _ => return Err(error),
                        };
                        let response = Message::Error { id, error: ErrorObject::new(ErrorCode::LimitExceeded, "result exceeds the attach message limit") };
                        message_chunks::encode(&response.to_json(), None)?
                    }
                };
                for frame in frames {
                    buffer.extend_from_slice(&frame);
                }
                Ok(())
            }
            Self::Data(stream, bytes) | Self::OpaqueData(stream, bytes) => encode_data_frame(stream, &bytes, buffer),
        }
    }
}

type Queued = (Instant, Packet);

#[derive(Clone, Debug)]
pub(crate) struct Sender {
    pub(crate) load: Arc<WriterLoad>,
    /// The algorithm this side agreed to receive in `0x03` frames, set once.
    inbound: Arc<OnceLock<Algorithm>>,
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
    ordinary: mpsc::UnboundedReceiver<Queued>,
    bulk: mpsc::UnboundedReceiver<Queued>,
    terminal: mpsc::UnboundedReceiver<Queued>,
    reply: mpsc::UnboundedReceiver<Queued>,
    burst: usize,
}

pub(crate) fn channel() -> (Sender, Receiver) {
    let (ordinary, o) = mpsc::unbounded_channel();
    let (bulk, b) = mpsc::unbounded_channel();
    let (terminal, t) = mpsc::unbounded_channel();
    let (reply, r) = mpsc::unbounded_channel();
    let load = Arc::new(WriterLoad::default());
    (
        Sender { load: load.clone(), inbound: Arc::default(), ordinary, terminal, bulk, reply },
        Receiver {
            load,
            ordinary: o,
            bulk: b,
            terminal: t,
            reply: r,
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

    fn try_next(&mut self) -> Option<Queued> {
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
        self.reply.try_recv().or_else(|_| self.ordinary.try_recv()).or_else(|_| self.bulk.try_recv()).ok()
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
            let compress = writer.encoder.is_some() && !matches!(packet, Packet::OpaqueData(..));
            let kind = packet.kind();
            if let Err(error) = packet.encode(&mut frame) {
                crate::core::log(format!("cannot send a hub message: {error}"));
            } else if !frame.is_empty() {
                batch.kinds.push((kind, frame.len()));
                batch.push(compress, &frame);
            }
            if batch.raw < BATCH_LIMIT {
                next = self.try_recv();
            }
        }
        batch
    }

    async fn next(&mut self) -> Option<Queued> {
        if self.burst >= 8 {
            self.burst = 0;
            if let Ok(packet) = self.reply.try_recv().or_else(|_| self.ordinary.try_recv()) {
                return Some(packet);
            }
        }
        tokio::select! {
            biased;
            Some(packet) = self.terminal.recv() => { self.burst += 1; Some(packet) }
            Some(packet) = self.reply.recv() => { self.burst = 0; Some(packet) }
            Some(packet) = self.ordinary.recv() => { self.burst = 0; Some(packet) }
            Some(packet) = self.bulk.recv() => { self.burst = 0; Some(packet) }
            else => None,
        }
    }
}

/// Ready frames are written together up to this many raw bytes.
pub(crate) const BATCH_LIMIT: usize = 64 * 1024;
/// More raw bytes than this to compress at once is work for the blocking pool, not for the
/// hub's single I/O thread.
pub(crate) const INLINE_COMPRESS: usize = 16 * 1024;

/// One write's frames: runs in wire order, compressible ones together, plain ones apart.
#[derive(Debug, Default)]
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
            Some((true, bytes)) if compressed => bytes.extend_from_slice(frame),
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
