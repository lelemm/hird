//! Target telemetry on demand (P619): the hub reads `target/telemetry` only while some
//! attached window is in the foreground, and forwards a reading only to those windows and only
//! when something a window shows changed, or [`REFRESH`] after the last one it forwarded (a
//! window treats a reading older than [`attach::TELEMETRY_STALE`] as gone). A window that
//! attaches or comes back to the foreground gets the latest readings at once.

use std::time::{Duration, Instant};

use hird_protocol::TargetTelemetry;
use hird_protocol::attach;
use hird_protocol::methods::names;
use serde_json::Value;

use super::{ClientKey, Core, Hello};

/// An unchanged reading is forwarded again after this long.
pub(super) const REFRESH: Duration = attach::TELEMETRY_REFRESH;

/// What a window shows of a reading: whole percents, and volume space to a tenth of a percent.
pub(super) fn shown(t: &TargetTelemetry) -> Vec<i64> {
    let pct = |n: u64, total: u64| if total == 0 { -1 } else { (1000.0 * n as f64 / total as f64).round() as i64 };
    let mut out = vec![
        t.cpu_pressure.map_or(-1, |v| v.round() as i64),
        t.disk_pressure.map_or(-1, |v| v.round() as i64),
        t.memory_used.zip(t.memory_total).map_or(-1, |(u, total)| pct(u, total) / 10),
        t.volumes.len() as i64,
    ];
    for v in &t.volumes {
        out.push(pct(v.available, v.total));
        out.push((v.total >> 20) as i64);
    }
    out
}

#[derive(Debug, Default)]
pub(super) struct LastReading {
    /// The routed notification last forwarded, and when.
    pub(super) sent: Option<(hird_protocol::rpc::Message, Vec<i64>, Instant)>,
}

impl Core {
    /// A `target/telemetry` answer.
    pub(super) fn on_telemetry(&mut self, target: &hird_protocol::TargetId, value: Value) {
        let Ok(reading) = serde_json::from_value::<TargetTelemetry>(value.clone()) else { return };
        let key = shown(&reading);
        let now = Instant::now();
        let Some(conn) = self.targets.get_mut(target).and_then(|t| t.conn.as_mut()) else { return };
        let fresh = conn.telemetry_last.sent.as_ref().is_none_or(|(_, k, at)| *k != key || now.duration_since(*at) >= REFRESH);
        let message = Self::routed_notification(target, names::TARGET_TELEMETRY, value);
        if !fresh {
            // Keep the newest reading for a window that comes back, without sending it now.
            if let Some((m, _, _)) = conn.telemetry_last.sent.as_mut() { *m = message; }
            return;
        }
        conn.telemetry_last.sent = Some((message.clone(), key, now));
        for c in self.clients.values().filter(|c| c.hello == Hello::Attached && !c.background) {
            let _ = c.tx.send(message.clone());
        }
    }

    /// The latest reading of every target, to one window.
    pub(super) fn send_telemetry_snapshots(&self, client: ClientKey) {
        let Some(c) = self.clients.get(&client) else { return };
        for (m, _, _) in self.targets.values().filter_map(|t| t.conn.as_ref()).filter_map(|c| c.telemetry_last.sent.as_ref()) {
            let _ = c.tx.send(m.clone());
        }
    }
}
