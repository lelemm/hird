use std::time::{Duration, Instant};

/// Per-window scheduling state. No deadline exists until an event requests a frame.
#[derive(Default)]
pub(super) struct FrameLimit {
    last_frame: Option<Instant>,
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
        if !self.immediate
            && let Some(last) = self.last_frame
            && now < last + interval
        {
            return Err(last + interval);
        }
        self.immediate = false;
        self.last_frame = Some(now);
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
        assert_eq!(limit.admit(at(8), interval), Err(at(1) + interval));
        assert_eq!(limit.admit(at(35), interval), Ok(()));
        assert_eq!(limit.admit(at(70), interval), Ok(()));
        assert!(limit.input(at(74), gap));
        assert_eq!(limit.admit(at(74), interval), Ok(()));
    }
}
