//! Keep only a small prefix of one picture ahead of interactive traffic.
//! The existing picture ACK still controls the encoder. A fragment credit
//! only advances delivery within that picture.
use crate::attach_writer::Sender;
use hird_protocol::{
    StreamId,
    attach::{PICTURE_FRAGMENT_BIT, PICTURE_FRAGMENT_BYTES},
};
use std::collections::VecDeque;

pub(super) const WINDOW: usize = 4;

#[derive(Debug)]
pub(super) struct Pictures {
    stream: StreamId,
    window: usize,
    ready: bool,
    outstanding: usize,
    frames: VecDeque<Vec<u8>>,
    offset: usize,
}

impl Pictures {
    pub(super) fn new(stream: StreamId, window: usize) -> Self {
        Self {
            stream: StreamId(stream.0 | PICTURE_FRAGMENT_BIT),
            window,
            ready: false,
            outstanding: 0,
            frames: VecDeque::new(),
            offset: 0,
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.frames.is_empty() || self.outstanding > 0
    }

    pub(super) fn send(&mut self, tx: &Sender, bytes: Vec<u8>) -> Result<(), ()> {
        self.frames.push_back(bytes);
        self.flush(tx)
    }

    pub(super) fn credit(&mut self, tx: &Sender, bytes: &[u8]) {
        match bytes {
            [0] if !self.ready => self.ready = true,
            [1] if self.outstanding != 0 => self.outstanding -= 1,
            _ => return,
        }
        let _ = self.flush(tx);
    }

    fn flush(&mut self, tx: &Sender) -> Result<(), ()> {
        while self.ready && self.outstanding < self.window {
            let Some(frame) = self.frames.front() else {
                break;
            };
            let end = (self.offset + PICTURE_FRAGMENT_BYTES).min(frame.len());
            let last = end == frame.len();
            let mut piece = Vec::with_capacity(1 + end - self.offset);
            piece.push(u8::from(last));
            piece.extend_from_slice(&frame[self.offset..end]);
            tx.opaque_data(self.stream, piece)?;
            self.outstanding += 1;
            self.offset = end;
            if last {
                self.frames.pop_front();
                self.offset = 0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attach_writer::{self, Packet};

    #[test]
    fn ready_once_and_one_credit_per_fragment() {
        let (tx, mut rx) = attach_writer::channel();
        let mut p = Pictures::new(StreamId(9), 2);
        let bytes = vec![42; PICTURE_FRAGMENT_BYTES * 3];
        p.send(&tx, bytes.clone()).unwrap();
        p.send(&tx, vec![5]).unwrap();
        p.credit(&tx, &[1]);
        assert!(rx.try_recv().is_none());
        p.credit(&tx, &[0]);
        p.credit(&tx, &[0]);
        let mut back = Vec::new();
        for i in 0..4 {
            if i >= 2 {
                assert!(rx.try_recv().is_none());
                p.credit(&tx, &[1]);
            }
            let Some(Packet::OpaqueData(id, part)) = rx.try_recv() else {
                panic!()
            };
            assert_eq!(id, StreamId(9 | PICTURE_FRAGMENT_BIT));
            assert_eq!(part[0], u8::from(i >= 2));
            back.extend_from_slice(&part[1..]);
        }
        assert_eq!(back, [bytes, vec![5]].concat());
        assert!(p.pending());
        p.credit(&tx, &[1]);
        p.credit(&tx, &[1]);
        assert!(!p.pending());
    }
}

#[cfg(all(test,unix))]
mod bench;
