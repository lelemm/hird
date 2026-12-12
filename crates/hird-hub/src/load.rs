//! Bounded timing summaries for the hub's process. All measurements use a local clock.
use std::{
    sync::{Mutex, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
pub(crate) enum ControlRequest {
    Stop,
    Approval,
}

impl ControlRequest {
    pub(crate) fn routed(method: &str, params: &Value) -> Option<Self> {
        use hird_protocol::methods::names;
        match method {
            names::TURN_INTERRUPT => Some(Self::Stop),
            names::REQUEST_RESPOND if params.pointer("/response/requestKind").and_then(Value::as_str) == Some("approval") => Some(Self::Approval),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ControlLoad {
    stop: Histogram,
    approval: Histogram,
}

impl ControlLoad {
    pub(crate) fn record(&mut self, request: ControlRequest, duration: Duration) {
        match request {
            ControlRequest::Stop => self.stop.record(duration),
            ControlRequest::Approval => self.approval.record(duration),
        }
    }

    pub(crate) fn snapshot(&self) -> Value {
        json!({ "stop": self.stop.snapshot(), "approval": self.approval.snapshot() })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Histogram {
    counts: [u64; 32],
    count: u64,
    total_us: u64,
    max_us: u64,
}

impl Histogram {
    pub(crate) fn record(&mut self, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        let bucket = ((u64::BITS - us.saturating_sub(1).leading_zeros()) as usize).min(self.counts.len() - 1);
        self.counts[bucket] += 1;
        self.count += 1;
        self.total_us = self.total_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
    }

    fn percentile(&self, percent: u64) -> u64 {
        let rank = self.count.saturating_mul(percent).div_ceil(100);
        let mut seen = 0;
        for (i, count) in self.counts.iter().enumerate() {
            seen += count;
            if seen >= rank {
                return (1_u64 << i).min(self.max_us);
            }
        }
        self.max_us
    }

    pub(crate) fn snapshot(&self) -> Value {
        json!({
            "count": self.count,
            "totalUs": self.total_us,
            "p50Us": self.percentile(50),
            "p95Us": self.percentile(95),
            "p99Us": self.percentile(99),
            "maxUs": self.max_us,
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct QueueLoad {
    queued: AtomicUsize,
    peak: AtomicUsize,
    age: Mutex<Histogram>,
}

impl QueueLoad {
    pub(crate) fn push(&self) {
        let depth = self.queued.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(depth, Ordering::Relaxed);
    }

    pub(crate) fn pop(&self, age: Duration) {
        self.cancel();
        if let Ok(mut hist) = self.age.lock() {
            hist.record(age);
        }
    }

    pub(crate) fn cancel(&self) {
        self.queued.fetch_sub(1, Ordering::Relaxed);
    }

    /// Packets queued and not yet taken by the writer.
    pub(crate) fn pending(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    pub(crate) fn snapshot(&self) -> Value {
        json!({
            "pending": self.queued.load(Ordering::Relaxed),
            "peak": self.peak.load(Ordering::Relaxed),
            "age": self.age.lock().ok().map(|h| h.snapshot()),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct WriterLoad {
    pub(crate) queue: QueueLoad,
    pub(crate) queued_bytes: AtomicUsize,
    pub(crate) in_flight_bytes: AtomicUsize,
    pub(crate) written_bytes: AtomicUsize,
    pub(crate) received_bytes: AtomicUsize,
    pub(crate) longest_write_ms: AtomicUsize,
    pub(crate) duration: Mutex<Histogram>,
    pub(crate) control_age: Mutex<ControlLoad>,
    pub(crate) control_write: Mutex<ControlLoad>,
    /// Bytes per method and event kind written (P617).
    pub(crate) kinds: Mutex<hird_protocol::wire_stats::WireStats>,
}

impl WriterLoad {
    pub(crate) fn snapshot(&self) -> Value {
        json!({
            "queue": self.queue.snapshot(),
            "queuedBytes": self.queued_bytes.load(Ordering::Relaxed),
            "inFlightBytes": self.in_flight_bytes.load(Ordering::Relaxed),
            "writtenBytes": self.written_bytes.load(Ordering::Relaxed),
            "writeDuration": self.duration.lock().ok().map(|h| h.snapshot()),
            "controlQueueAge": self.control_age.lock().ok().map(|h| h.snapshot()),
            "controlWrite": self.control_write.lock().ok().map(|h| h.snapshot()),
            "byKind": self.kinds.lock().ok().map(|k| k.snapshot(20)),
        })
    }
}

pub(crate) fn write_dump(path: &std::path::Path, report: &Value) -> std::io::Result<()> {
    use std::io::Write;

    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    crate::paths::make_private_file(&tmp)?;
    serde_json::to_writer_pretty(&mut file, report).map_err(std::io::Error::other)?;
    file.write_all(b"\n")?;
    drop(file);
    std::fs::rename(tmp, path)
}
