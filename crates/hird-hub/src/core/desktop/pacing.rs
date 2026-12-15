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

/// Bytes per second under which a link is slow (P749), and over which it is not any more.
const LEAN_BELOW: f64 = 400_000.;
const LEAN_ABOVE: f64 = 600_000.;

/// Credit turnaround includes the real route, even over a command or
/// a TCP proxy. Estimate queuing relative to the fastest recent response.
/// Only adjust once per flight so one delayed burst cannot collapse the window.
#[derive(Debug)]
struct Feedback {
    base: Duration,
    total: Duration,
    count: usize,
    fast: bool,
    gap: Duration,
}

impl Default for Feedback {
    fn default() -> Self {
        Self {
            base: Duration::MAX,
            total: Duration::ZERO,
            count: 0,
            fast: false,
            gap: Duration::ZERO,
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
            self.gap = Duration::ZERO;
            *window = 4;
            return;
        }
        if self.fast {
            self.base = Duration::MAX;
            self.fast = false;
            *window = 8;
            return;
        }
        let delay = mean.saturating_sub(self.base);
        if delay < Duration::from_millis(24) {
            *window = (*window + 1).min(32);
        } else if delay > Duration::from_millis(34) {
            *window = window.saturating_sub(1).max(1);
        }
        // Relearn the path after a permanent RTT increase. At one
        // outstanding piece no earlier picture fragment can be ahead.
        if *window == 1 {
            self.base = Duration::MAX;
        }
        // Space bulk writes to avoid echoing a burst of credits as a
        // burst of picture data. The writer still selects priority traffic.
        self.gap = (mean / u32::try_from(*window).unwrap_or(1)).min(Duration::from_millis(20));
    }
}

#[derive(Debug)]
pub(super) struct Pictures {
    stream: StreamId,
    window: usize,
    ready: bool,
    next: Instant,
    sent: VecDeque<(Instant, usize)>,
    /// The link's rate as fragments' credits show it (P749): `(bytes per second, the last
    /// credit and when its fragment was sent)`.
    rate: Option<f64>,
    last_credit: Option<(Instant, Instant)>,
    lean: bool,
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
            next: Instant::now(),
            sent: VecDeque::new(),
            rate: None,
            last_credit: None,
            lean: false,
            feedback: None,
            frames: VecDeque::new(),
            offset: 0,
        }
    }

    pub(super) fn adaptive(stream: StreamId) -> Self {
        Self {
            feedback: Some(Feedback::default()),
            ..Self::new(stream, 24)
        }
    }

    /// The link is slow (under about 4 Mbit/s): pictures in motion should be cheap (P749).
    pub(super) fn lean(&self) -> bool {
        self.lean
    }

    /// Credits of fragments sent close together arrive spaced by the bottleneck's time to carry
    /// one: that spacing gives the link's rate. Lean below `LEAN_BELOW`, not again until over
    /// `LEAN_ABOVE`.
    fn measure(&mut self, sent: Instant, bytes: usize) {
        self.measure_at(Instant::now(), sent, bytes);
    }

    fn measure_at(&mut self, now: Instant, sent: Instant, bytes: usize) {
        if let Some((credited, previous)) = self.last_credit
            && sent.saturating_duration_since(previous) < Duration::from_millis(25)
        {
            let gap = now.saturating_duration_since(credited).max(sent.saturating_duration_since(previous));
            if !gap.is_zero() {
                let sample = bytes as f64 / gap.as_secs_f64();
                let rate = self.rate.map_or(sample, |r| r + (sample - r) / 8.);
                self.rate = Some(rate);
                if rate < LEAN_BELOW {
                    self.lean = true;
                } else if rate > LEAN_ABOVE {
                    self.lean = false;
                }
            }
        }
        self.last_credit = Some((now, sent));
    }

    pub(super) fn pending(&self) -> bool {
        !self.frames.is_empty() || !self.sent.is_empty()
    }

    /// Fragments still waiting for credit to go out (not those out and awaiting it).
    pub(super) fn queued(&self) -> bool {
        !self.frames.is_empty()
    }

    pub(super) fn send(&mut self, tx: &Sender, bytes: Vec<u8>) -> Result<(), ()> {
        self.frames.push_back(bytes);
        self.flush(tx)
    }

    pub(super) fn credit(&mut self, tx: &Sender, bytes: &[u8]) {
        match bytes {
            [0] if !self.ready => {
                self.ready = true;
                if let Some(f) = &mut self.feedback {
                    let elapsed = self.next.elapsed();
                    // Ready includes viewer scheduling. Use only a bounded
                    // fraction for startup until piece credits take over.
                    if elapsed > Duration::from_millis(10) {
                        f.gap = (elapsed / 12).min(Duration::from_millis(8));
                    }
                }
            }
            [1] => {
                let Some((sent, bytes)) = self.sent.pop_front() else {
                    return;
                };
                if let Some(feedback) = &mut self.feedback {
                    feedback.sample(sent.elapsed(), &mut self.window);
                }
                self.measure(sent, bytes);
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
            let at = self.next.max(Instant::now());
            let len = piece.len();
            tx.paced_data(self.stream, piece, at)?;
            self.sent.push_back((at, len));
            self.next = at + self.feedback.as_ref().map_or(Duration::ZERO, |f| f.gap);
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

    #[test]
    fn a_slow_link_goes_lean_and_a_fast_one_comes_back() {
        let mut p = Pictures::adaptive(StreamId(9));
        let start = Instant::now();
        // 1 KiB fragments sent together, credited 8 ms apart: about 128 KB/s, a 1 Mbit/s link.
        for i in 0..12u32 {
            p.measure_at(start + Duration::from_millis(100 + 8 * u64::from(i)), start + Duration::from_micros(u64::from(i) * 100), 1024);
        }
        assert!(p.lean(), "rate {:?}", p.rate);
        // Credited 0.2 ms apart: about 5 MB/s. Lean ends once the estimate is over the upper bound.
        let later = start + Duration::from_secs(1);
        for i in 0..40u32 {
            p.measure_at(later + Duration::from_micros(200 * u64::from(i)), later + Duration::from_micros(u64::from(i) * 100), 1024);
        }
        assert!(!p.lean(), "rate {:?}", p.rate);
        // Fragments sent far apart say nothing about the link.
        let apart = later + Duration::from_secs(1);
        p.measure_at(apart + Duration::from_millis(500), apart, 1024);
        p.measure_at(apart + Duration::from_millis(900), apart + Duration::from_millis(400), 1024);
        assert!(!p.lean());
    }
    use crate::attach_writer::{self, Packet};

    #[test]
    fn feedback_tracks_queue_delay_and_recovers_after_a_path_change() {
        let mut f = Feedback::default();
        let mut window = 3;
        let mut flight = |delay, window: &mut usize| {
            for _ in 0..*window {
                f.sample(Duration::from_millis(delay), window);
            }
        };
        flight(100, &mut window);
        assert_eq!(window, 4);
        for _ in 0..3 {
            flight(200, &mut window);
        }
        assert_eq!(window, 1);
        flight(200, &mut window);
        assert_eq!(window, 2);
        flight(1, &mut window);
        assert_eq!(window, 4);
        assert!(f.fast && f.gap.is_zero());
    }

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
