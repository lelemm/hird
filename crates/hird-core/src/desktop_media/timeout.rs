//! A single sleeping watchdog per active layer. Only arming a new surface
//! interrupts its sleep. Extending a deadline needs just an atomic store.
use super::{MAX_STREAMS, Wake};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const SILENCE: Duration = Duration::from_secs(2);

pub(super) struct Timeout {
    origin: Instant,
    deadlines: Arc<[AtomicU64; MAX_STREAMS]>,
    worker: thread::Thread,
}

impl Timeout {
    pub(super) fn new(wake: Wake) -> io::Result<Self> {
        let deadlines = Arc::new(std::array::from_fn(|_| AtomicU64::new(0)));
        let origin = Instant::now();
        let shared = Arc::downgrade(&deadlines);
        let worker = thread::Builder::new()
            .name("video-timeout".into())
            .spawn(move || {
                loop {
                    let Some(armed) = shared.upgrade() else {
                        return;
                    };
                    let now = millis(origin.elapsed());
                    let mut next = u64::MAX;
                    let mut expired = false;
                    for slot in armed.iter() {
                        let at = slot.load(SeqCst);
                        if at == 0 {
                            continue;
                        }
                        if at > now {
                            next = next.min(at);
                        } else if slot.compare_exchange(at, 0, SeqCst, SeqCst).is_ok() {
                            expired = true;
                        } else {
                            next = now;
                        }
                    }
                    drop(armed);
                    if expired {
                        wake();
                    }
                    if next == u64::MAX {
                        thread::park();
                    } else {
                        thread::park_timeout(Duration::from_millis(next - now));
                    }
                }
            })?;
        Ok(Self {
            origin,
            deadlines,
            worker: worker.thread().clone(),
        })
    }

    pub(super) fn arm(&self, slot: usize, deadline: Option<Instant>) {
        let at = deadline.map_or(0, |time| {
            millis(time.saturating_duration_since(self.origin)) + 1
        });
        if self.deadlines[slot].swap(at, SeqCst) == 0 && at != 0 {
            self.worker.unpark();
        }
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX - 1)
}

impl Drop for Timeout {
    fn drop(&mut self) {
        // Discard the last strong reference before waking a parked watchdog.
        self.deadlines = Arc::new(Default::default());
        self.worker.unpark();
    }
}
