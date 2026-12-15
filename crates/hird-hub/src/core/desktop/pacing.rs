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

/// Bytes per second under which a link is slow, and over which it is not any more (decision
/// `cast-slow-link`).
const LEAN_BELOW: f64 = 400_000.;
const LEAN_ABOVE: f64 = 600_000.;
/// Probe trains whose spacing is remembered: their median is the link's (jitter on the way
/// and back stretches some and squeezes others).
const TRAINS: usize = 8;
/// At most this often a two-fragment train goes one over a window of one.
const OVERDRAFT_GAP: Duration = Duration::from_secs(1);
/// Fragments of a probe train: long enough that jitter on the way back cannot squeeze the
/// first and last credits together on a slow link.
const TRAIN: usize = 4;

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

/// A fragment's part in a probe train.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    None,
    First,
    Next,
    Last,
}

#[derive(Debug)]
pub(super) struct Pictures {
    stream: StreamId,
    window: usize,
    ready: bool,
    next: Instant,
    /// Fragments out: when sent, their size, and their part in a probe train.
    sent: VecDeque<(Instant, usize, Probe)>,
    /// Fragments of the probe train being sent, and how many it will have. The estimate the
    /// trains give holds until a new train changes it: during sustained motion on a slow link
    /// the window may leave no room for one for a long time, and after an idle spell the link
    /// is most likely what it was.
    train: usize,
    train_len: usize,
    /// When a train last went one fragment over a window of one (see `flush`).
    overdraft: Option<Instant>,
    /// The train's first was credited then, and the bytes credited after it since.
    probe: Option<(Instant, usize)>,
    /// Recent trains' credit spacing per byte after the first (seconds per byte).
    trains: VecDeque<f64>,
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
            train: 0,
            train_len: 0,
            overdraft: None,
            probe: None,
            trains: VecDeque::new(),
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

    /// The link is slow (its bottleneck carries under about 400 KB/s): pictures in motion should
    /// be cheap (decision `cast-slow-link`).
    pub(super) fn lean(&self) -> bool {
        self.lean
    }

    /// The link's rate from probe trains: a picture's first fragments (up to [TRAIN]) go out
    /// together, so the last one's credit comes after the first's by the bottleneck's time to
    /// carry the rest, whatever the route's length or the window. Jitter stretches some trains
    /// and squeezes others (credits bunched on the way back), so the median of the recent ones
    /// counts. Lean under `LEAN_BELOW`, not again until over `LEAN_ABOVE`.
    fn measure(&mut self, now: Instant, bytes: usize, probe: Probe) {
        match probe {
            Probe::First => self.probe = Some((now, 0)),
            Probe::Next => {
                if let Some((_, after)) = &mut self.probe {
                    *after += bytes;
                }
            }
            Probe::Last => {
                let Some((first, after)) = self.probe.take() else { return };
                if self.trains.len() == TRAINS {
                    self.trains.pop_front();
                }
                let spacing = now.saturating_duration_since(first).as_secs_f64().max(1e-6);
                self.trains.push_back(spacing / (after + bytes).max(1) as f64);
                let mut sorted: Vec<f64> = self.trains.iter().copied().collect();
                sorted.sort_by(f64::total_cmp);
                let rate = 1. / sorted[sorted.len() / 2];
                if rate < LEAN_BELOW {
                    self.lean = true;
                } else if rate > LEAN_ABOVE {
                    self.lean = false;
                }
            }
            Probe::None => {}
        }
    }

    /// The link's measured rate, in bytes per second.
    fn rate(&self) -> Option<f64> {
        let mut sorted: Vec<f64> = self.trains.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        sorted.get(sorted.len() / 2).map(|per_byte| 1. / per_byte)
    }

    /// Bytes a refinement may take: about 50 ms of the measured link, so one ahead of an
    /// input-driven picture delays it little; unbounded (but eight tiles) while the rate is
    /// unknown.
    pub(super) fn refine_budget(&self) -> Option<usize> {
        self.rate().map(|rate| (rate * 0.05) as usize)
    }

    /// Time between paced fragments: the feedback's spacing (the credit turnaround over the
    /// window), but no more than the link takes to carry one once probe trains have measured
    /// it, so a long but fast route does not spread a picture over a large part of its RTT.
    fn spacing(&self, bytes: usize) -> Duration {
        let gap = self.feedback.as_ref().map_or(Duration::ZERO, |f| f.gap);
        match self.rate() {
            Some(rate) => gap.min(Duration::from_secs_f64(bytes as f64 / rate)),
            None => gap,
        }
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
                let Some((sent, bytes, probe)) = self.sent.pop_front() else {
                    return;
                };
                if let Some(feedback) = &mut self.feedback {
                    feedback.sample(sent.elapsed(), &mut self.window);
                }
                self.measure(Instant::now(), bytes, probe);
            }
            _ => return,
        }
        let _ = self.flush(tx);
    }

    fn flush(&mut self, tx: &Sender) -> Result<(), ()> {
        // A train started goes out whole, even one fragment over a window of one (see below).
        let continuing = |p: &Self| p.train < p.train_len && matches!(p.sent.back(), Some((_, _, Probe::First | Probe::Next)));
        while self.ready && (self.sent.len() < self.window || continuing(self)) {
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
            // A picture's first fragments go out together, a probe train (see `measure`), as
            // long as the window lets all of it go at once (a slow link holds the window small,
            // and still gets trains of two): a train the window cut short would send its tail a
            // round trip later yet timed from its start, and mislead the feedback.
            let in_train = matches!(self.sent.back(), Some((_, _, Probe::First | Probe::Next)));
            let pieces = (frame.len() - self.offset).div_ceil(size);
            let room = self.window.saturating_sub(self.sent.len());
            // A link slow enough to hold the window at one never has room for a train: with
            // nothing out, one of two fragments goes one over the window, about once a second.
            let overdraft = self.window == 1 && self.sent.is_empty() && pieces >= 2
                && self.overdraft.is_none_or(|t| t.elapsed() >= OVERDRAFT_GAP);
            let probe = if self.offset == 0 && !last && (room.min(pieces) >= 2 || overdraft) {
                self.train = 1;
                self.train_len = if room >= 2 { TRAIN.min(room).min(pieces) } else {
                    self.overdraft = Some(Instant::now());
                    2
                };
                Probe::First
            } else if self.offset > 0 && in_train && self.train < self.train_len {
                self.train += 1;
                if self.train == self.train_len { Probe::Last } else { Probe::Next }
            } else {
                Probe::None
            };
            let at = match (probe, self.sent.back()) {
                (Probe::Next | Probe::Last, Some(previous)) => previous.0,
                _ => self.next.max(Instant::now()),
            };
            let len = piece.len();
            tx.paced_data(self.stream, piece, at)?;
            self.sent.push_back((at, len, probe));
            if !matches!(probe, Probe::First | Probe::Next) {
                self.next = at + self.spacing(len);
            }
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
    fn probe_trains_tell_a_slow_link_from_a_long_fast_one() {
        let pair = |p: &mut Pictures, at: Instant, spacing: Duration| {
            p.measure(at, 1025, Probe::First);
            p.measure(at + spacing, 1025, Probe::Last);
        };
        let start = Instant::now();
        // 1 Mbit/s: the second fragment of a pair is credited ~8 ms after the first.
        let mut slow = Pictures::adaptive(StreamId(9));
        pair(&mut slow, start, Duration::from_millis(8));
        assert!(slow.lean());
        // A long, fast route (80 ms each way, 50 Mbit/s): 0.2 ms apart, whatever the RTT.
        let mut fast = Pictures::adaptive(StreamId(9));
        for (i, spacing) in [200, 25_000, 150, 300, 0].into_iter().enumerate() {
            pair(&mut fast, start + Duration::from_millis(200) * u32::try_from(i).unwrap(), Duration::from_micros(spacing));
        }
        assert!(!fast.lean(), "one pair stretched by jitter does not make it slow");
        // A slow link with jitter: some pairs squeezed (credits bunched on the way back).
        let mut jittery = Pictures::adaptive(StreamId(9));
        for (i, spacing) in [12_000, 60, 30_000, 9_000, 100, 14_000, 11_000].into_iter().enumerate() {
            pair(&mut jittery, start + Duration::from_millis(200) * u32::try_from(i).unwrap(), Duration::from_micros(spacing));
        }
        assert!(jittery.lean());
        // The slow link gets faster: once most recent pairs are quick, lean ends.
        for i in 0..5 {
            pair(&mut slow, start + Duration::from_secs(1) + Duration::from_millis(200) * i, Duration::from_micros(300));
        }
        assert!(!slow.lean());
        // A credit for a pair's second without its first (a window of one sent them apart) is
        // no measure.
        let mut apart = Pictures::adaptive(StreamId(9));
        apart.measure(start, 1025, Probe::Last);
        assert!(!apart.lean() && apart.trains.is_empty());
    }

    #[test]
    fn a_pictures_first_fragments_go_together_as_a_probe_train() {
        let (tx, _rx) = attach_writer::channel();
        let mut p = Pictures::new(StreamId(9), 8);
        p.credit(&tx, &[0]);
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        let probes: Vec<Probe> = p.sent.iter().map(|s| s.2).collect();
        assert_eq!(probes, vec![Probe::First, Probe::Next, Probe::Last]);
        assert!(p.sent.iter().all(|s| s.0 == p.sent[0].0), "sent together");
        // A longer picture: a train of four, the rest paced.
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 6]).unwrap();
        let probes: Vec<Probe> = p.sent.iter().skip(3).map(|s| s.2).collect();
        assert_eq!(probes, vec![Probe::First, Probe::Next, Probe::Next, Probe::Last, Probe::None]);
        // A one-piece picture is no pair.
        p.send(&tx, vec![1; 10]).unwrap();
        assert_eq!(p.sent.back().unwrap().2, Probe::None);
    }

    #[test]
    fn a_train_is_as_long_as_the_window_lets_it_go_at_once() {
        let (tx, _rx) = attach_writer::channel();
        let mut p = Pictures::new(StreamId(9), 2);
        p.credit(&tx, &[0]);
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        let probes: Vec<Probe> = p.sent.iter().map(|s| s.2).collect();
        assert_eq!(probes, vec![Probe::First, Probe::Last], "two of three fit: a train of two");
        // One free slot with something out: no train at all.
        let mut one = Pictures::new(StreamId(9), 2);
        one.credit(&tx, &[0]);
        one.send(&tx, vec![1; 10]).unwrap();
        one.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        assert!(one.sent.iter().all(|s| s.2 == Probe::None));
    }

    #[test]
    fn a_link_that_slows_down_goes_lean() {
        let train = |p: &mut Pictures, at: Instant, spacing: Duration| {
            p.measure(at, 1025, Probe::First);
            p.measure(at + spacing, 1025, Probe::Last);
        };
        let start = Instant::now();
        let mut p = Pictures::adaptive(StreamId(9));
        for i in 0..8u32 {
            train(&mut p, start + Duration::from_millis(100) * i, Duration::from_micros(200));
        }
        assert!(!p.lean() && p.refine_budget().is_some_and(|b| b > 100_000), "fast");
        // The link slows: trains of two (the window it keeps small allows no more) come apart.
        for i in 0..5u32 {
            train(&mut p, start + Duration::from_secs(1) + Duration::from_millis(300) * i, Duration::from_millis(12));
        }
        assert!(p.lean(), "lean once most recent trains are slow");
        assert!(p.refine_budget().is_some_and(|b| b < 10_000));
    }

    #[test]
    fn a_link_slow_enough_to_hold_the_window_at_one_is_still_measured() {
        let (tx, _rx) = attach_writer::channel();
        let mut p = Pictures::adaptive(StreamId(9));
        let start = Instant::now();
        for i in 0..8u32 {
            p.measure(start + Duration::from_millis(10) * i, 1025, Probe::First);
            p.measure(start + Duration::from_millis(10) * i + Duration::from_micros(200), 1025, Probe::Last);
        }
        assert!(!p.lean(), "measured fast");
        // The link slows so much the window stays at one: with nothing out, a picture sends a
        // train of two, one over the window; the next waits a second.
        p.window = 1;
        p.credit(&tx, &[0]);
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        let probes: Vec<Probe> = p.sent.iter().map(|s| s.2).collect();
        assert_eq!(probes, vec![Probe::First, Probe::Last], "two out over a window of one");
        // Its credits come 40 ms apart (about 25 KB/s), as do those of the trains that follow.
        let credited = Instant::now();
        p.measure(credited, 1025, Probe::First);
        p.measure(credited + Duration::from_millis(40), 1025, Probe::Last);
        p.sent.clear();
        p.frames.clear();
        p.offset = 0;
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        assert!(p.sent.iter().all(|s| s.2 == Probe::None), "not again within a second");
        for i in 0..4u32 {
            let at = credited + Duration::from_secs(1) * (i + 1);
            p.measure(at, 1025, Probe::First);
            p.measure(at + Duration::from_millis(40), 1025, Probe::Last);
        }
        assert!(p.lean(), "lean within a few seconds");
        p.overdraft = Some(Instant::now() - OVERDRAFT_GAP);
        p.sent.clear();
        p.frames.clear();
        p.offset = 0;
        p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
        assert_eq!(p.sent.front().map(|s| s.2), Some(Probe::First), "a second later, another");
    }

    #[test]
    fn sustained_motion_without_room_for_a_train_stays_lean() {
        let (tx, _rx) = attach_writer::channel();
        let mut p = Pictures::adaptive(StreamId(9));
        let start = Instant::now();
        // Measured slow (12 ms per KiB: about 85 KB/s).
        p.measure(start, 1025, Probe::First);
        p.measure(start + Duration::from_millis(12), 1025, Probe::Last);
        assert!(p.lean());
        // Ten seconds of pictures with the window full: no train starts, nothing renews the
        // estimate, and the decision, the budget and the pacing bound hold all the same.
        p.window = 1;
        p.overdraft = Some(Instant::now());
        p.credit(&tx, &[0]);
        for _ in 0..100 {
            p.send(&tx, vec![1; PICTURE_FRAGMENT_BYTES * 3]).unwrap();
            assert!(p.sent.iter().all(|s| s.2 == Probe::None));
            while p.sent.pop_front().is_some() {}
            p.frames.clear();
        }
        assert!(p.lean(), "still lean");
        assert!(p.refine_budget().is_some_and(|b| b < 10_000), "still a bounded refinement");
        p.feedback.as_mut().unwrap().gap = Duration::from_millis(50);
        let spacing = p.spacing(1024);
        assert!(spacing >= Duration::from_millis(10) && spacing <= Duration::from_millis(13), "still paced at the link's rate: {spacing:?}");
    }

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
