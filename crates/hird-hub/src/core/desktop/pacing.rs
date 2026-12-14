//! Keep only a small prefix of one picture ahead of interactive traffic.
//! The existing picture ACK still controls the encoder. A fragment credit
//! only advances delivery within that picture.
use crate::attach_writer::Sender;
use hird_protocol::{
    StreamId,
    attach::{PICTURE_FRAGMENT_BIT, PICTURE_FRAGMENT_BYTES},
};
use std::collections::VecDeque;

use std::time::{Duration, Instant};

/// Credit turnaround includes the real route, even over a command or
/// a TCP proxy. Estimate queuing relative to the fastest recent response.
/// Only adjust once per flight so one delayed burst cannot collapse the window.
#[derive(Debug)]
struct Feedback {
    base: Duration,
    total: Duration,
    count: usize,
    fast: bool,
}

impl Default for Feedback {
    fn default() -> Self {
        Self {
            base: Duration::MAX,
            total: Duration::ZERO,
            count: 0,
            fast: false,
        }
    }
}

impl Feedback {
    fn sample(&mut self, elapsed: Duration, window: &mut usize) {
        self.base = self.base.min(elapsed);
        self.total += elapsed;
        self.count += 1;
        if self.count < *window {
            return;
        }
        let mean = self.total / u32::try_from(self.count).unwrap_or(1);
        self.count = 0;
        self.total = Duration::ZERO;
        if mean < Duration::from_millis(4) {
            self.fast = true;
            *window = 4;
            return;
        }
        if self.fast {
            self.fast = false;
            *window = 8;
            return;
        }
        let delay = mean.saturating_sub(self.base);
        if delay < Duration::from_millis(32) {
            *window = (*window + 1).min(32);
        } else if delay > Duration::from_millis(45) {
            *window = window.saturating_sub(1).max(1);
        }
    }
}

#[derive(Debug)]
pub(super) struct Pictures {
    stream: StreamId,
    window: usize,
    ready: bool,
    sent: VecDeque<Instant>,
    feedback: Option<Feedback>,
    frames: VecDeque<Vec<u8>>,
    offset: usize,
}

impl Pictures {
    pub(super) fn new(stream: StreamId, window: usize) -> Self {
        Self {
            stream: StreamId(stream.0 | PICTURE_FRAGMENT_BIT),
            window,
            ready: false,
            sent: VecDeque::new(),
            feedback: None,
            frames: VecDeque::new(),
            offset: 0,
        }
    }

    pub(super) fn adaptive(stream: StreamId) -> Self {
        Self {
            feedback: Some(Feedback::default()),
            ..Self::new(stream, 12)
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.frames.is_empty() || !self.sent.is_empty()
    }

    pub(super) fn send(&mut self, tx: &Sender, bytes: Vec<u8>) -> Result<(), ()> {
        self.frames.push_back(bytes);
        self.flush(tx)
    }

    pub(super) fn credit(&mut self, tx: &Sender, bytes: &[u8]) {
        match bytes {
            [0] if !self.ready => self.ready = true,
            [1] => {
                let Some(sent) = self.sent.pop_front() else {
                    return;
                };
                if let Some(feedback) = &mut self.feedback {
                    feedback.sample(sent.elapsed(), &mut self.window);
                }
            }
            _ => return,
        }
        let _ = self.flush(tx);
    }

    fn flush(&mut self, tx: &Sender) -> Result<(), ()> {
        while self.ready && self.sent.len() < self.window {
            let Some(frame) = self.frames.front() else {
                break;
            };
            let size = if self.feedback.as_ref().is_some_and(|f| f.fast) {
                32 * 1024
            } else {
                PICTURE_FRAGMENT_BYTES
            };
            let end = (self.offset + size).min(frame.len());
            let last = end == frame.len();
            let mut piece = Vec::with_capacity(1 + end - self.offset);
            piece.push(u8::from(last));
            piece.extend_from_slice(&frame[self.offset..end]);
            tx.opaque_data(self.stream, piece)?;
            self.sent.push_back(Instant::now());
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

#[cfg(all(test, unix))]
mod bench;
