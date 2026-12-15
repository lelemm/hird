//! Bidirectional pacing for large realtime messages. There is one piece
//! outstanding per direction, across all streams. A final piece costs credit
//! too, so back-to-back messages cannot fill the socket ahead of audio.
use super::{Packet, Queued, Ticket};
use crate::load::WriterLoad;
use hird_protocol::{
    StreamId,
    attach::{MAX_REALTIME_FRAME, REALTIME_BIT, STREAM_MASK},
    frame::{LENGTH_PREFIX, STREAM_PREFIX},
};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;
use tokio::sync::mpsc;

pub(super) const CAPACITY: usize = 128;
const SMALL: usize = 2048;
const PIECE: u32 = 0x5000_0000;
const CREDIT: u32 = 0x6000_0000;
const HEADER: usize = 12; // Original stream, offset, total (u32 LE).
const PART: usize = 4096 - LENGTH_PREFIX - 1 - STREAM_PREFIX - HEADER;

#[derive(Clone, Copy, Debug)]
pub(super) enum Control {
    Return(u32),
    Received(u32),
}

pub(super) struct Pending {
    pub(super) at: Instant,
    pub(super) stream: StreamId,
    pub(super) bytes: Vec<u8>,
    pub(super) ticket: Ticket,
    pub(super) offset: usize,
}

impl Pending {
    pub(super) fn whole(self) -> Queued {
        (
            self.at,
            Packet::Realtime(self.stream, self.bytes, self.ticket),
        )
    }

    fn large(&self) -> bool {
        self.stream.0 & REALTIME_BIT != 0 && self.bytes.len() > SMALL
    }
}

#[derive(Default)]
pub(super) struct Schedule {
    // A global permit stays with each message through the final piece.
    streams: VecDeque<VecDeque<Pending>>,
    sequence: u32,
    waiting: bool,
}

impl Schedule {
    pub(super) fn enqueue(&mut self, message: Pending) {
        if let Some(queue) = self
            .streams
            .iter_mut()
            .find(|q| q[0].stream == message.stream)
        {
            queue.push_back(message);
        } else {
            self.streams.push_back(VecDeque::from([message]));
        }
    }

    pub(super) fn control(&mut self, event: Control, load: &WriterLoad) -> Option<Queued> {
        match event {
            Control::Received(seq) => {
                if self.sequence == seq {
                    self.waiting = false;
                }
                None
            }
            Control::Return(seq) => {
                load.queue.push();
                Some((
                    Instant::now(),
                    Packet::Piece(StreamId(CREDIT | seq), Vec::new()),
                ))
            }
        }
    }

    pub(super) fn take(&mut self, load: &WriterLoad) -> Option<Queued> {
        // Only compare heads. Rotate after each piece, never after a whole
        // large message, and allow small messages through even without credit.
        let index = self
            .streams
            .iter()
            .position(|q| !q[0].large())
            .or_else(|| (!self.waiting).then_some(0))?;
        let mut queue = self.streams.remove(index)?;
        let mut msg = queue.pop_front()?;
        let valid = msg.ticket.valid();
        let queued = if !msg.large() || (!valid && msg.offset == 0) {
            // Realtime rechecks the ticket at encode time and skips stale data.
            msg.whole()
        } else {
            // A committed piece must be written so its credit can come back.
            // Cancellation after a prefix sends just a reset with total zero.
            let at = msg.at;
            let total = if valid { msg.bytes.len() } else { 0 };
            let end = (msg.offset + PART).min(total);
            let mut bytes = Vec::with_capacity(HEADER + end.saturating_sub(msg.offset));
            bytes.extend(msg.stream.0.to_le_bytes());
            bytes.extend(u32::try_from(msg.offset).unwrap().to_le_bytes());
            bytes.extend(u32::try_from(total).unwrap().to_le_bytes());
            if valid {
                bytes.extend_from_slice(&msg.bytes[msg.offset..end]);
            }
            if end < total {
                msg.offset = end;
                queue.push_front(msg);
                load.queue.push();
            }
            self.sequence = (self.sequence + 1) & STREAM_MASK;
            self.waiting = true;
            (at, Packet::Piece(StreamId(PIECE | self.sequence), bytes))
        };
        if !queue.is_empty() {
            self.streams.push_back(queue);
        }
        Some(queued)
    }
}

struct Partial {
    total: usize,
    data: Vec<u8>,
}

/// Shared by the attach client and server. Never keep a writer alive merely
/// because the reader is waiting for EOF from the other end.
pub(crate) struct Pieces {
    control: mpsc::WeakSender<Control>,
    partial: HashMap<StreamId, Partial>,
}

impl Pieces {
    pub(super) fn new(control: &mpsc::Sender<Control>) -> Self {
        Self {
            control: control.downgrade(),
            partial: HashMap::new(),
        }
    }

    pub(crate) fn receive(
        &mut self,
        stream: StreamId,
        bytes: Vec<u8>,
    ) -> Result<Option<(StreamId, Vec<u8>)>, ()> {
        let seq = stream.0 & STREAM_MASK;
        let (event, result) = match stream.0 & !STREAM_MASK {
            CREDIT if bytes.is_empty() => (Control::Received(seq), None),
            CREDIT => return Err(()),
            PIECE => (Control::Return(seq), self.append(&bytes)?),
            _ => return Ok(Some((stream, bytes))),
        };
        self.control
            .upgrade()
            .ok_or(())?
            .try_send(event)
            .map_err(|_| ())?;
        Ok(result)
    }

    fn append(&mut self, bytes: &[u8]) -> Result<Option<(StreamId, Vec<u8>)>, ()> {
        let (header, body) = bytes.split_at_checked(HEADER).ok_or(())?;
        let stream = StreamId(u32::from_le_bytes(header[..4].try_into().map_err(|_| ())?));
        let offset = u32::from_le_bytes(header[4..8].try_into().map_err(|_| ())?) as usize;
        let total = u32::from_le_bytes(header[8..].try_into().map_err(|_| ())?) as usize;
        if stream.0 & REALTIME_BIT == 0 {
            return Err(());
        }
        if total == 0 && body.is_empty() {
            let old = self.partial.remove(&stream).ok_or(())?;
            return (old.data.len() == offset).then_some(None).ok_or(());
        }
        if !(SMALL + 1..=MAX_REALTIME_FRAME).contains(&total)
            || offset >= total
            || body.len() != PART.min(total - offset)
        {
            return Err(());
        }
        if offset == 0 {
            if self.partial.len() >= CAPACITY || self.partial.contains_key(&stream) {
                return Err(());
            }
            self.partial.insert(
                stream,
                Partial {
                    total,
                    data: Vec::with_capacity(total),
                },
            );
        }
        let partial = self.partial.get_mut(&stream).ok_or(())?;
        if partial.total != total || partial.data.len() != offset {
            return Err(());
        }
        partial.data.extend_from_slice(body);
        if partial.data.len() < total {
            return Ok(None);
        }
        Ok(Some((stream, self.partial.remove(&stream).ok_or(())?.data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attach_writer::{BatchWriter, Receiver, channel};
    use hird_protocol::{attach::PICTURE_FRAGMENT_BIT, compress, frame::Frame};

    const RELAY: StreamId = StreamId(0x8000_0001);
    const AUDIO: StreamId = StreamId(0x9000_0001);
    const OTHER: StreamId = StreamId(0xf000_0001);

    fn piece(rx: &mut Receiver) -> (StreamId, Vec<u8>) {
        let Packet::Piece(id, bytes) = rx.try_recv().unwrap() else {
            panic!("expected a committed piece or credit");
        };
        (id, bytes)
    }

    #[test]
    fn audio_overtakes_large_heads_and_each_piece_needs_its_own_credit() {
        let (tx, mut rx) = channel();
        let (peer, mut replies) = channel();
        let mut reader = peer.pieces();
        let mut credits = tx.pieces();
        let relay = tx.realtime(RELAY, 2, None);
        let audio = tx.realtime(AUDIO, 1, None);
        let other = tx.realtime(OTHER, 1, None);
        let payload: Vec<_> = (0..=255).cycle().take(MAX_REALTIME_FRAME).collect();
        relay.send(payload.clone()).unwrap();
        relay.send(vec![9]).unwrap();
        other.send(vec![1; PART + 1]).unwrap();
        audio.send(vec![0; 1950]).unwrap();
        let mut writer = BatchWriter::new(compress::HUB_TO_CLIENT);
        writer.start(compress::Algorithm::Deflate);
        let first = rx.try_recv().unwrap();
        let batch = rx.batch(first, &mut writer);
        assert_eq!(batch.to_compress, 0);
        let frame = Frame::Data {
            stream: AUDIO,
            bytes: vec![0; 1950],
        };
        assert_eq!(batch.segments, vec![(false, frame.encode().unwrap())]);
        for i in 0..MAX_REALTIME_FRAME.div_ceil(PART) + 2 {
            let (id, bytes) = piece(&mut rx);
            assert_eq!(id.0 & !STREAM_MASK, PIECE);
            assert!(bytes.len() + LENGTH_PREFIX + 1 + STREAM_PREFIX <= 4096);
            let stream = if i == 1 || i == 3 { OTHER } else { RELAY };
            assert_eq!(bytes[..4], stream.0.to_le_bytes());
            let complete = reader.receive(id, bytes).unwrap();
            let (ack, body) = piece(&mut replies);
            assert_eq!(ack.0, CREDIT | (id.0 & STREAM_MASK));
            assert!(body.is_empty());
            if let Some((id, data)) = complete {
                if id == RELAY {
                    assert_eq!(data, payload);
                    // Same-stream successor is eligible only after the final piece.
                    assert!(
                        matches!(rx.try_recv(), Some(Packet::Realtime(RELAY, b, _)) if b == [9])
                    );
                    relay.send(vec![1; PART]).unwrap();
                } else {
                    assert_eq!(i, 3);
                    assert_eq!(data, vec![1; PART + 1]);
                }
            }
            // Stale credit cannot advance even after a final piece.
            assert_eq!(credits.receive(StreamId(ack.0 - 1), vec![]), Ok(None));
            assert!(rx.try_recv().is_none());
            audio.send(vec![4; 128]).unwrap();
            assert!(matches!(rx.try_recv(), Some(Packet::Realtime(AUDIO, b, _)) if b.len() == 128));
            assert_eq!(credits.receive(ack, body), Ok(None));
        }
        assert!(reader.partial.is_empty());
        let _last = piece(&mut rx);
        assert_eq!(tx.load.queue.pending(), 0);
    }

    #[test]
    fn expired_large_message_spends_no_credit() {
        let (tx, mut rx) = channel();
        let expired = tx.realtime(RELAY, 1, Some(std::time::Duration::ZERO));
        let next = tx.realtime(RELAY, 1, None);
        expired.send(vec![1; MAX_REALTIME_FRAME]).unwrap();
        next.send(vec![2; PART]).unwrap();
        let mut wire = Vec::new();
        rx.try_recv().unwrap().encode(&mut wire).unwrap();
        assert!(wire.is_empty());
        assert_eq!(piece(&mut rx).0, StreamId(PIECE | 1));
    }

    #[test]
    fn cancellation_resets_partial_and_allows_stream_reuse() {
        let (tx, mut rx) = channel();
        let (peer, mut replies) = channel();
        let mut reader = peer.pieces();
        let mut credits = tx.pieces();
        let relay = tx.realtime(RELAY, 1, None);
        relay.send(vec![2; PART * 2]).unwrap();
        let (id, bytes) = piece(&mut rx);
        assert_eq!(reader.receive(id, bytes), Ok(None));
        assert!(relay.send(vec![4]).is_err());
        drop(relay);
        let replacement = tx.realtime(RELAY, 1, None);
        replacement.send(vec![3; PART]).unwrap();
        for expected in [None, Some((RELAY, vec![3; PART]))] {
            let (ack, bytes) = piece(&mut replies);
            assert_eq!(credits.receive(ack, bytes), Ok(None));
            let (id, bytes) = piece(&mut rx);
            assert_eq!(reader.receive(id, bytes), Ok(expected));
            assert!(reader.partial.is_empty());
        }
    }

    #[tokio::test]
    async fn full_queue_reserves_credits_and_reader_does_not_keep_writer_alive() {
        let (tx, mut rx) = channel();
        let mut reader = tx.pieces();
        let relay = tx.realtime(RELAY, CAPACITY, None);
        for _ in 0..CAPACITY {
            relay.send(vec![0; PART + 1]).unwrap();
        }
        let (id, bytes) = piece(&mut rx);
        assert!(relay.send(vec![0]).is_err());
        let grants = tx.realtime(StreamId(PICTURE_FRAGMENT_BIT | 1), 64, None);
        for _ in 0..64 {
            grants.send(vec![1]).unwrap();
        }
        assert!(grants.send(vec![1]).is_err());
        assert_eq!(reader.receive(id, bytes), Ok(None));
        assert_eq!(piece(&mut rx).0, StreamId(CREDIT | 1));
        for _ in 0..64 {
            assert!(matches!(rx.recv().await, Some(Packet::Realtime(..))));
        }
        drop((tx, relay, grants));
        assert!(rx.recv().await.is_none());
        assert!(reader.control.upgrade().is_none());
    }

    #[test]
    fn bad_lengths_offsets_and_non_realtime_destinations_are_rejected() {
        let (tx, _rx) = channel();
        let mut reader = tx.pieces();
        let id = StreamId(PIECE);
        assert!(reader.receive(StreamId(CREDIT), vec![1]).is_err());
        assert!(reader.receive(id, vec![0; HEADER - 1]).is_err());
        let first = |stream: u32, offset: u32, total: u32| {
            let mut bytes = vec![4; HEADER + PART];
            bytes[..4].copy_from_slice(&stream.to_le_bytes());
            bytes[4..8].copy_from_slice(&offset.to_le_bytes());
            bytes[8..12].copy_from_slice(&total.to_le_bytes());
            bytes
        };
        let total = u32::try_from(MAX_REALTIME_FRAME).unwrap();
        for bytes in [
            first(1, 0, total),
            first(PICTURE_FRAGMENT_BIT, 0, total),
            first(RELAY.0, 0, total + 1),
            first(RELAY.0, 0, 0),
            first(RELAY.0, 1, total),
            first(RELAY.0, u32::MAX, total),
        ] {
            assert!(reader.receive(id, bytes).is_err());
        }
        assert!(reader.partial.is_empty());
        assert_eq!(reader.receive(id, first(RELAY.0, 0, total)), Ok(None));
        assert!(reader.receive(id, first(RELAY.0, 0, total)).is_err());
        assert!(reader.receive(id, first(RELAY.0, 1, total)).is_err());
    }
}
