use std::time::{Duration, Instant};

/// Per-window scheduling state. No deadline exists until an event requests a frame.
#[derive(Default)]
pub(super) struct FrameLimit {
    next_frame: Option<Instant>,
    last_input: Option<Instant>,
    immediate: bool,
}

impl FrameLimit {
    pub(super) fn input(&mut self, now: Instant, burst_gap: Duration) -> bool {
        let first = self.last_input.is_none_or(|last| now - last >= burst_gap);
        self.last_input = Some(now);
        self.immediate |= first;
        first
    }

    pub(super) fn admit(&mut self, now: Instant, interval: Duration) -> Result<(), Instant> {
        let next = self.next_frame.unwrap_or(now);
        if !self.immediate && now < next {
            return Err(next);
        }
        self.immediate = false;
        // An early input frame consumes a slot. Delay the next follow-up by the
        // borrowed time so spaced input bursts cannot accumulate extra frames.
        self.next_frame = Some(now.max(next) + interval);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_bypasses_a_recent_frame_once_per_burst() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let interval = Duration::from_nanos(33_333_334);
        let gap = Duration::from_millis(66);
        let mut limit = FrameLimit::default();
        assert_eq!(limit.admit(at(0), interval), Ok(()));
        assert!(limit.input(at(1), gap));
        assert_eq!(limit.admit(at(1), interval), Ok(()));
        assert!(!limit.input(at(8), gap));
        assert_eq!(limit.admit(at(8), interval), Err(at(0) + interval * 2));
        assert_eq!(limit.admit(at(67), interval), Ok(()));
        assert!(limit.input(at(74), gap));
        assert_eq!(limit.admit(at(74), interval), Ok(()));
        assert_eq!(limit.admit(at(107), interval), Err(at(67) + interval * 2));
    }
}
