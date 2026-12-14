//! Telling a dead attach link from a slow one, on demand (P618, docs/02-architecture.md#reconnection).
//!
//! A phone's connection to its hub can stop carrying bytes without closing: the phone changed
//! network, the radio lost coverage, Tailscale is re-routing. TCP keepalive notices only an
//! idle connection, and only after about a minute; with a request in flight TCP retransmits
//! for many minutes before giving up. Meanwhile a Send stays "Sending…" and a dictation waits.
//!
//! So the client watches its own link, but only while it is waiting for something: after it
//! sent a message or data and nothing at all has arrived for [`PROBE_AFTER`], it sends one
//! `hub/ping`. If still nothing arrives for [`DEAD_AFTER`] more (longer on a cellular VPN
//! or during a network change), the connection is closed and
//! the window's ordinary reattach takes over. Any byte from the hub (an answer, an event, a
//! credit grant, the ping's reply, or an older hub's refusal of `hub/ping`) proves the link.
//! An idle link costs nothing: no timer runs and no byte is sent (the watchdog thread is
//! parked until something is sent).

use std::sync::Arc;
use std::sync::Mutex;
use std::thread::Thread;
use std::time::{Duration, Instant};

use hird_protocol::attach::{self, DiagnosticEvent, DiagnosticKind};
use hird_protocol::rpc::{Message, RpcId};

/// Silence after something was sent, before a probe goes out.
pub const PROBE_AFTER: Duration = Duration::from_millis(2_500);
/// Silence after the probe, before the link counts as dead. Together about 8.5 s: long
/// enough for a few lost segments on a mobile path, short enough that a Send does not wait.
pub const DEAD_AFTER: Duration = Duration::from_secs(6);
/// After a network change the probe waits this long instead of [`DEAD_AFTER`]: the phone's
/// VPN (Tailscale) is moving its tunnel to the new network, and a connection inside it
/// survives the move once the new path is up (a few seconds, longer through a relay). Closing
/// it sooner would trade a link about to recover for a new attach over the same path.
pub const DEAD_AFTER_NETWORK_CHANGE: Duration = Duration::from_secs(12);
/// [`Liveness::check_now`] probes a link that has been quiet at least this long, unless the
/// network changed (then any link is probed: the path it used may be gone).
pub const QUIET_BEFORE_CHECK: Duration = Duration::from_secs(10);

/// The request ids of probes: a reply to one is consumed by the client, never delivered.
pub(crate) const PROBE_ID_PREFIX: &str = "hird-liveness:";

pub(crate) fn is_probe_reply(message: &Message) -> bool {
    let (Message::Response { id, .. } | Message::Error { id: Some(id), .. }) = message else { return false };
    matches!(id, RpcId::String(s) if s.starts_with(PROBE_ID_PREFIX))
}

/// On 2026-12-12 the POCO's established cellular VPN path recovered from TCP
/// stalls of 9–22 s at the same endpoint (docs/14-android.md, P700). Only
/// established sessions get this grace, and the first byte cancels it.
const MOBILE_VPN_GRACE: Duration = Duration::from_secs(22);

#[derive(Debug, Default)]
struct Activity {
    last_rx: u64,
    waiting: Option<u64>,
    probe: Option<u64>,
    reason: i64,
    waking: bool,
    mobile_vpn: bool,
    closed: bool,
    enabled: bool,
    events: std::collections::VecDeque<DiagnosticEvent>,
    outstanding: std::collections::VecDeque<(RpcId, u64)>,
}

enum Step {
    Idle,
    Sleep(u64),
    Ping,
    Close,
}

impl Activity {
    fn record(&mut self, kind: DiagnosticKind, value: u64, detail: i64) {
        if !self.enabled { return; }
        if self.events.len() >= 32 { self.events.pop_front(); }
        let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| millis(d) as i64);
        self.events.push_back(DiagnosticEvent { at_ms, kind, value: value as i64, detail });
    }

    fn received(&mut self, now: u64) {
        if let Some(start) = self.probe.take() {
            self.record(DiagnosticKind::Answered, now.saturating_sub(start), 0);
        }
        self.waking = false;
        self.last_rx = now;
        self.waiting = None;
        self.reason = 0;
    }

    fn trigger(&self) -> i64 {
        if self.waking && self.reason != 2 { 3 } else { self.reason }
    }

    fn step(&mut self, now: u64, t: Timing) -> Step {
        let Some(sent) = self.waiting else { return Step::Idle };
        if let Some(start) = self.probe {
            let grace = if self.mobile_vpn { MOBILE_VPN_GRACE }
                else if self.reason == 2 { t.network_dead.max(t.dead) } else { t.dead };
            let elapsed = now.saturating_sub(start);
            if elapsed < millis(grace) { return Step::Sleep(millis(grace) - elapsed); }
            self.record(DiagnosticKind::Timeout, elapsed, self.trigger());
            self.closed = true;
            return Step::Close;
        }
        let elapsed = now.saturating_sub(sent);
        if self.reason == 0 && elapsed < millis(t.probe) {
            return Step::Sleep(millis(t.probe) - elapsed);
        }
        // Even if Android suspended the watchdog for longer than the whole
        // budget, give a real probe its full chance before closing the link.
        self.probe = Some(now);
        self.record(DiagnosticKind::Probe, self.trigger() as u64, 0);
        Step::Ping
    }
}

/// All decisions for one link are serialized with incoming bytes. No socket
/// I/O, controller callbacks or parking while holding the activity lock.
#[derive(Debug)]
pub(crate) struct Liveness {
    epoch: Instant,
    quiet: std::sync::OnceLock<Duration>,
    activity: Mutex<Activity>,
    watchdog: std::sync::OnceLock<Thread>,
}

impl Liveness {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            quiet: std::sync::OnceLock::new(),
            activity: Mutex::default(),
            watchdog: std::sync::OnceLock::new(),
        })
    }

    fn now(&self) -> u64 { millis(self.epoch.elapsed()) }

    fn lock(&self) -> std::sync::MutexGuard<'_, Activity> {
        self.activity.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        if let Some(t) = self.watchdog.get() { t.unpark(); }
    }

    pub(crate) fn relay_dispatch(&self, bytes: usize, elapsed: Duration) {
        self.lock().record(DiagnosticKind::DesktopRelayDispatch, bytes as u64, i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX));
    }

    pub(crate) fn update(&self, mobile_vpn: bool, enabled: bool, events: &mut Vec<DiagnosticEvent>) {
        let mut a = self.lock();
        a.mobile_vpn = mobile_vpn;
        a.enabled = enabled;
        if enabled { events.extend(a.events.drain(..)); }
        else { a.events.clear(); a.outstanding.clear(); }
    }

    /// Wake the controller on the first byte after a probe, even when the
    /// frame containing that byte will take much longer to arrive.
    pub(crate) fn received(&self) -> bool {
        let mut a = self.lock();
        let checking = a.probe.is_some();
        if !a.closed { a.received(self.now()); }
        checking && !a.closed
    }

    pub(crate) fn reply(&self, message: &Message) {
        let (Message::Response { id, .. } | Message::Error { id: Some(id), .. }) = message else { return };
        let mut a = self.lock();
        if let Some(i) = a.outstanding.iter().position(|(key, _)| key == id)
            && let Some((_, start)) = a.outstanding.remove(i)
        {
            a.record(DiagnosticKind::RoundTrip, self.now().saturating_sub(start), 0);
        }
    }

    pub(crate) fn unanswered_for(&self) -> Option<Duration> {
        let a = self.lock();
        // A timeout is not progress. Keep the probe pending until the reader
        // publishes disconnection, including the gap before shutdown wakes it.
        Some(Duration::from_millis(self.now().saturating_sub(a.probe?)))
    }

    pub(crate) fn sent(&self) {
        let mut a = self.lock();
        if a.waiting.is_none() {
            a.waiting = Some(self.now());
            self.wake();
        }
    }

    pub(crate) fn check_now(&self, network_changed: bool) {
        let mut a = self.lock();
        let now = self.now();
        if !network_changed && now.saturating_sub(a.last_rx) < millis(*self.quiet.get().unwrap_or(&QUIET_BEFORE_CHECK)) { return; }
        a.waiting.get_or_insert(now);
        a.reason = a.reason.max(if network_changed { 2 } else { 1 });
        self.wake();
    }

    // Android's elapsedRealtime includes deep sleep. Instant on Android may
    // not, so a screen wake after a long lock bypasses the quiet-time test.
    pub(crate) fn screen_woke(&self) {
        let mut a = self.lock();
        if a.closed { return; }
        a.waking = true;
        a.waiting.get_or_insert(self.now());
        a.reason = a.reason.max(1);
        self.wake();
    }

    pub(crate) fn waking(&self) -> bool {
        let a = self.lock();
        a.waking && !a.closed
    }

    // Only one side can win. A byte on the old link invalidates the candidate
    // even if it arrived between polling the candidate and this final check.
    pub(crate) fn retire_for_wake(&self) -> Option<Duration> {
        let mut a = self.lock();
        if !a.waking || a.closed { return None; }
        let elapsed = self.now().saturating_sub(a.probe?);
        a.closed = true;
        self.wake();
        Some(Duration::from_millis(elapsed))
    }

    pub(crate) fn failed(&self, kind: DiagnosticKind) {
        let mut a = self.lock();
        if !a.closed {
            let silence = self.now().saturating_sub(a.last_rx);
            a.record(kind, silence, 0);
            a.closed = true;
            self.wake();
        }
    }

    pub(crate) fn shut(&self) {
        self.lock().closed = true;
        self.wake();
    }

    pub(crate) fn watch(self: &Arc<Self>, ping: impl Fn(Message) -> bool + Send + 'static, close: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        self.watch_timed(Timing::default(), ping, close)
    }

    fn watch_timed(self: &Arc<Self>, t: Timing, ping: impl Fn(Message) -> bool + Send + 'static, close: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let _ = self.quiet.set(t.quiet);
        let me = self.clone();
        std::thread::Builder::new().name("hird-hub-client-liveness".into()).spawn(move || {
            let _ = me.watchdog.set(std::thread::current());
            let mut probes = 0u64;
            loop {
                let mut a = me.lock();
                if a.closed { return; }
                let now = me.now();
                match a.step(now, t) {
                    Step::Idle => { drop(a); std::thread::park(); }
                    Step::Sleep(ms) => { drop(a); std::thread::park_timeout(Duration::from_millis(ms)); }
                    Step::Close => { drop(a); close(); return; }
                    Step::Ping => {
                        probes += 1;
                        let id = RpcId::String(format!("{PROBE_ID_PREFIX}{probes}"));
                        if a.enabled {
                            if a.outstanding.len() >= 32 { a.outstanding.pop_front(); }
                            a.outstanding.push_back((id.clone(), now));
                        }
                        drop(a);
                        if !ping(Message::request(id, attach::names::PING, serde_json::json!({}))) { return; }
                    }
                }
            }
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Timing {
    probe: Duration,
    dead: Duration,
    network_dead: Duration,
    quiet: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { probe: PROBE_AFTER, dead: DEAD_AFTER, network_dead: DEAD_AFTER_NETWORK_CHANGE, quiet: QUIET_BEFORE_CHECK }
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const FAST: Timing = Timing { probe: Duration::from_millis(40), dead: Duration::from_millis(80), network_dead: Duration::from_millis(400), quiet: Duration::from_millis(30) };

    #[test]
    fn a_delayed_watchdog_never_gives_up_without_a_real_probe() {
        let mut a = Activity { waiting: Some(0), enabled: true, ..Default::default() };
        let t = Timing::default();
        assert!(matches!(a.step(15_000, t), Step::Ping));
        assert!(matches!(a.step(20_999, t), Step::Sleep(1)));
        a.received(21_000);
        assert!(matches!(a.step(21_000, t), Step::Idle));
        assert_eq!(a.events[1].kind, DiagnosticKind::Answered);
        assert_eq!(a.events[1].value, 6000);
        // A second send in the same millisecond still gets a new probe.
        a.waiting = Some(21_000);
        assert!(matches!(a.step(23_500, t), Step::Ping));
        assert!(matches!(a.step(29_500, t), Step::Close));
    }

    #[test]
    fn mobile_vpn_survives_a_radio_handoff_but_a_dead_link_still_closes() {
        let mut a = Activity { waiting: Some(0), mobile_vpn: true, enabled: true, ..Default::default() };
        let t = Timing::default();
        assert!(matches!(a.step(2_500, t), Step::Ping));
        assert!(matches!(a.step(16_000, t), Step::Sleep(_)));
        a.received(19_500);
        assert!(matches!(a.step(25_000, t), Step::Idle));
        a.waiting = Some(25_000);
        a.reason = 2;
        assert!(matches!(a.step(25_000, t), Step::Ping));
        assert!(matches!(a.step(47_000, t), Step::Close));
        assert_eq!(a.events.back().unwrap().kind, DiagnosticKind::Timeout);
        assert_eq!(a.events.back().unwrap().detail, 2);
    }

    #[test]
    fn wake_race_stops_on_the_first_byte_and_cannot_retire_a_later_probe() {
        let l = Liveness::new();
        let t = Timing::default();
        l.screen_woke();
        assert!(matches!(l.lock().step(1, t), Step::Ping));
        assert!(l.waking());
        assert!(l.received());
        assert!(!l.waking());
        l.check_now(true);
        assert!(matches!(l.lock().step(2, t), Step::Ping));
        assert_eq!(l.retire_for_wake(), None);
        l.screen_woke();
        assert!(l.retire_for_wake().is_some());
        assert_eq!(l.retire_for_wake(), None);
        assert!(!l.waking());
    }

    #[test]
    fn diagnostics_are_opt_in_and_disabling_discards_pending_samples() {
        let l = Liveness::new();
        let mut events = Vec::new();
        l.lock().record(DiagnosticKind::Probe, 1, 0);
        l.update(false, true, &mut events);
        assert!(events.is_empty());
        let id = RpcId::String("hird-liveness:1".into());
        l.lock().outstanding.push_back((id.clone(), 0));
        l.reply(&Message::Response { id, result: serde_json::Value::Null });
        l.update(false, true, &mut events);
        assert_eq!(events[0].kind, DiagnosticKind::RoundTrip);
        l.failed(DiagnosticKind::Eof);
        l.update(false, false, &mut events);
        l.update(false, true, &mut events);
        assert_eq!(events.len(), 1);
    }

    fn watched() -> (Arc<Liveness>, mpsc::Receiver<Message>, mpsc::Receiver<()>) {
        let l = Liveness::new();
        let (ping_tx, pings) = mpsc::channel();
        let (close_tx, closed) = mpsc::channel();
        l.watch_timed(FAST, move |m| ping_tx.send(m).is_ok(), move || { let _ = close_tx.send(()); }).unwrap();
        (l, pings, closed)
    }

    #[test]
    fn an_idle_link_costs_nothing_and_a_dead_one_is_probed_once_then_closed() {
        let (l, pings, closed) = watched();
        // Idle, nothing sent: no probe, no close.
        assert!(pings.recv_timeout(Duration::from_millis(200)).is_err());
        l.sent();
        let ping = pings.recv_timeout(Duration::from_secs(5)).expect("a probe");
        let Message::Request { method, id, .. } = &ping else { panic!("{ping:?}") };
        assert_eq!(method, attach::names::PING);
        assert!(is_probe_reply(&Message::Response { id: id.clone(), result: serde_json::json!({}) }));
        assert!(!is_probe_reply(&Message::Response { id: RpcId::Number(1), result: serde_json::json!({}) }));
        closed.recv_timeout(Duration::from_secs(5)).expect("closed");
        assert!(pings.try_recv().is_err(), "one probe");
    }

    #[test]
    fn any_byte_from_the_hub_keeps_the_link() {
        let (l, pings, closed) = watched();
        for _ in 0..5 {
            l.sent();
            std::thread::sleep(Duration::from_millis(20));
            l.received();
        }
        // A probe answered (any reply is bytes) keeps it too.
        l.sent();
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe");
        l.received();
        assert!(closed.recv_timeout(Duration::from_millis(300)).is_err());
        l.shut();
    }

    #[test]
    fn a_check_probes_only_a_quiet_link() {
        let (l, pings, closed) = watched();
        l.received();
        l.check_now(false);
        assert!(pings.recv_timeout(Duration::from_millis(100)).is_err(), "busy just now: no probe");
        std::thread::sleep(Duration::from_millis(60));
        l.check_now(false);
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe for a quiet link");
        l.received();
        assert!(closed.recv_timeout(Duration::from_millis(200)).is_err());
        l.shut();
    }

    #[test]
    fn a_network_change_probes_a_link_that_was_busy_just_now() {
        // A reply was streaming in (bytes a moment ago, nothing sent) when the network changed:
        // the old path may be gone, so the link is probed at once and closed if still silent.
        // (Past the first probe delay of the link's life, when a probe cannot go earlier.)
        let (l, pings, closed) = watched();
        std::thread::sleep(Duration::from_millis(50));
        l.received();
        l.check_now(true);
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe, though bytes came a moment ago");
        closed.recv_timeout(Duration::from_secs(5)).expect("closed after the probe went unanswered");
        // An answered probe keeps the link.
        let (l, pings, closed) = watched();
        std::thread::sleep(Duration::from_millis(50));
        l.received();
        l.check_now(true);
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe, though bytes came a moment ago");
        l.received();
        assert!(closed.recv_timeout(Duration::from_millis(200)).is_err());
        l.shut();
    }

    #[test]
    fn an_unanswered_probe_is_reported_until_a_byte_arrives() {
        let (l, pings, closed) = watched();
        assert_eq!(l.unanswered_for(), None, "nothing out");
        l.sent();
        assert_eq!(l.unanswered_for(), None, "a send is not a probe");
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe");
        assert!(l.unanswered_for().is_some(), "the probe is out");
        l.received();
        assert_eq!(l.unanswered_for(), None, "answered");
        assert!(closed.recv_timeout(Duration::from_millis(200)).is_err());
        l.shut();
        assert_eq!(l.unanswered_for(), None, "over");
    }

    #[test]
    fn after_a_network_change_the_probe_waits_longer_before_giving_the_link_up() {
        // FAST: an ordinary probe gives up 80 ms after it went out; after a network change,
        // 400 ms (the VPN moving its tunnel to the new network).
        let (l, pings, closed) = watched();
        std::thread::sleep(Duration::from_millis(50));
        l.check_now(true);
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe");
        let probed = Instant::now();
        assert!(closed.recv_timeout(Duration::from_millis(200)).is_err(), "not at the ordinary deadline");
        closed.recv_timeout(Duration::from_secs(5)).expect("given up in the end");
        assert!(probed.elapsed() >= Duration::from_millis(300));
        // A byte received ends the grace: the next silence has the ordinary deadline.
        let (l, pings, closed) = watched();
        std::thread::sleep(Duration::from_millis(50));
        l.check_now(true);
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe");
        l.received();
        l.sent();
        pings.recv_timeout(Duration::from_secs(5)).expect("a probe for the send");
        let probed = Instant::now();
        closed.recv_timeout(Duration::from_secs(5)).expect("closed");
        if std::env::var_os("CI").is_none() {
            assert!(probed.elapsed() < Duration::from_millis(300), "the ordinary deadline again");
        }
    }
}
