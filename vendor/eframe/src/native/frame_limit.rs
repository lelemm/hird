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

pub(super) fn hidden_repaint_deadline(requested: Instant, now: Instant, interval: Duration) -> Instant {
    requested.max(now + interval)
}

// Mesa can report success while an inherited driver override controls the interval.
#[cfg(any(all(windows, feature = "glow"), test))]
pub(super) fn report_mesa_swap_override(interval: i32, warn: impl FnOnce(i32)) {
    if interval != 0 {
        warn(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_swap_interval_override_warns_without_aborting_startup() {
        report_mesa_swap_override(0, |_| panic!("interval zero needs no warning"));
        let mut reported = None;
        report_mesa_swap_override(1, |interval| reported = Some(interval));
        assert_eq!(reported, Some(1));
    }

    #[test]
    fn hidden_repaint_uses_a_deadline_and_preserves_later_updates() {
        let now = Instant::now();
        let interval = Duration::from_millis(100);
        assert_eq!(hidden_repaint_deadline(now, now, interval), now + interval);
        let later = now + Duration::from_secs(1);
        assert_eq!(hidden_repaint_deadline(later, now, interval), later);
    }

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
