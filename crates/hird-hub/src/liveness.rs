//! Telling a dead attach link from a slow one, on demand (P618, docs/02-architecture.md#reconnection).
//!
//! A phone's connection to its hub can stop carrying bytes without closing: the phone changed
//! network, the radio lost coverage, Tailscale is re-routing. TCP keepalive notices only an
//! idle connection, and only after about a minute; with a request in flight TCP retransmits
//! for many minutes before giving up. Meanwhile a Send stays "Sending…" and a dictation waits.
//!
//! So the client watches its own link, but only while it is waiting for something: after it
//! sent a message or data and nothing at all has arrived for [`PROBE_AFTER`], it sends one
//! `hub/ping`; if still nothing arrives for [`DEAD_AFTER`] more, the connection is closed, and
//! the window's ordinary reattach takes over. Any byte from the hub (an answer, an event, a
//! credit grant, the ping's reply, or an older hub's refusal of `hub/ping`) proves the link.
//! An idle link costs nothing: no timer runs and no byte is sent (the watchdog thread is
//! parked until something is sent).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::thread::Thread;
use std::time::{Duration, Instant};

use hird_protocol::attach;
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

/// What [`Liveness::check_now`] asked for.
const CHECK_NONE: u8 = 0;
const CHECK_IF_QUIET: u8 = 1;
const CHECK_ALWAYS: u8 = 2;

/// The request ids of probes: a reply to one is consumed by the client, never delivered.
pub(crate) const PROBE_ID_PREFIX: &str = "hird-liveness:";

pub(crate) fn is_probe_reply(message: &Message) -> bool {
    let (Message::Response { id, .. } | Message::Error { id: Some(id), .. }) = message else { return false };
    matches!(id, RpcId::String(s) if s.starts_with(PROBE_ID_PREFIX))
}

/// One attach link's activity.
#[derive(Debug)]
pub(crate) struct Liveness {
    epoch: Instant,
    /// Milliseconds since `epoch` of the last byte received.
    last_rx: AtomicU64,
    /// Milliseconds since `epoch` + 1 of the first send since the last byte received (0: none).
    waiting_since: AtomicU64,
    /// A check was asked for ([`Liveness::check_now`]): `CHECK_*`.
    check: AtomicU8,
    /// Milliseconds since `epoch` + 1 when the unanswered probe went out (0: none out).
    probe_out: AtomicU64,
    /// The network changed since the last byte received: a probe waits longer.
    network_changed: AtomicBool,
    closed: AtomicBool,
    watchdog: Mutex<Option<Thread>>,
}

impl Liveness {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            last_rx: AtomicU64::new(0),
            waiting_since: AtomicU64::new(0),
            check: AtomicU8::new(CHECK_NONE),
            probe_out: AtomicU64::new(0),
            network_changed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            watchdog: Mutex::new(None),
        })
    }

    fn now(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn wake(&self) {
        if let Some(t) = self.watchdog.lock().ok().and_then(|w| w.clone()) {
            t.unpark();
        }
    }

    /// Bytes arrived from the hub.
    pub(crate) fn received(&self) {
        self.last_rx.store(self.now(), Ordering::Relaxed);
        self.waiting_since.store(0, Ordering::Relaxed);
        self.probe_out.store(0, Ordering::Relaxed);
        self.network_changed.store(false, Ordering::Relaxed);
    }

    /// How long the probe now out has gone unanswered (`None`: no probe out, or the link is
    /// over). The window says it is checking the connection while this lasts.
    pub(crate) fn unanswered_for(&self) -> Option<Duration> {
        let out = self.probe_out.load(Ordering::Relaxed);
        if out == 0 || self.closed.load(Ordering::Relaxed) { return None; }
        Some(Duration::from_millis(self.now().saturating_sub(out - 1)))
    }

    /// Something was queued for the hub: from now on, silence counts.
    pub(crate) fn sent(&self) {
        if self.waiting_since.compare_exchange(0, self.now() + 1, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.wake();
        }
    }

    /// Check the link now: one probe, then the same rule as after a send. Coming back into
    /// view, only a link that has been quiet a while ([`QUIET_BEFORE_CHECK`]); after a network
    /// change (`network_changed`), any link, since bytes received a moment ago came over a
    /// path that may be gone — a reply streaming in when the phone changed network would
    /// otherwise wait for TCP keepalive.
    pub(crate) fn check_now(&self, network_changed: bool) {
        if network_changed {
            self.network_changed.store(true, Ordering::Relaxed);
        }
        self.check.fetch_max(if network_changed { CHECK_ALWAYS } else { CHECK_IF_QUIET }, Ordering::Relaxed);
        self.wake();
    }

    /// The link is over: the watchdog ends.
    pub(crate) fn shut(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.wake();
    }

    /// Runs the watchdog on its own thread: `ping` queues a probe, `close` ends the link.
    pub(crate) fn watch(self: &Arc<Self>, ping: impl Fn(Message) -> bool + Send + 'static, close: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        self.watch_timed(Timing::default(), ping, close)
    }

    fn watch_timed(self: &Arc<Self>, t: Timing, ping: impl Fn(Message) -> bool + Send + 'static, close: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let me = self.clone();
        let handle = std::thread::Builder::new().name("hird-hub-client-liveness".into()).spawn(move || {
            let mut probes = 0u64;
            let mut probed_for = 0u64;
            loop {
                if me.closed.load(Ordering::Relaxed) {
                    return;
                }
                let now = me.now();
                let check = me.check.swap(CHECK_NONE, Ordering::Relaxed);
                if check == CHECK_ALWAYS || (check == CHECK_IF_QUIET && now.saturating_sub(me.last_rx.load(Ordering::Relaxed)) >= millis(t.quiet)) {
                    // Counts as a send: the reply (or the silence) decides.
                    let _ = me.waiting_since.compare_exchange(0, now.saturating_sub(millis(t.probe)) + 1, Ordering::Relaxed, Ordering::Relaxed);
                }
                let since = me.waiting_since.load(Ordering::Relaxed);
                if since == 0 {
                    std::thread::park_timeout(Duration::from_secs(300));
                    continue;
                }
                let silent = now.saturating_sub(since - 1);
                let dead = if me.network_changed.load(Ordering::Relaxed) { t.dead.max(t.network_dead) } else { t.dead };
                if silent >= millis(t.probe + dead) {
                    me.closed.store(true, Ordering::Relaxed);
                    close();
                    return;
                }
                if silent >= millis(t.probe) && probed_for != since {
                    probed_for = since;
                    probes += 1;
                    let id = RpcId::String(format!("{PROBE_ID_PREFIX}{probes}"));
                    let _ = me.probe_out.compare_exchange(0, now + 1, Ordering::Relaxed, Ordering::Relaxed);
                    if !ping(Message::request(id, attach::names::PING, serde_json::json!({}))) {
                        return;
                    }
                }
                let next = if silent < millis(t.probe) { millis(t.probe) - silent } else { millis(t.probe + dead) - silent };
                std::thread::park_timeout(Duration::from_millis(next.max(10)));
            }
        })?;
        if let Ok(mut w) = self.watchdog.lock() {
            *w = Some(handle.thread().clone());
        }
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
