//! The owner-only structural trace of one Teams opening (P727). It holds what happened,
//! never what was said: a time, a direction, a message class, a size, the stage reached and a
//! named failure. No payload byte, identity, peer address or key can be stored, because no
//! field can hold one.
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Duration;

/// Entries kept per viewer; older ones are counted, not kept.
pub const TRACE_ENTRIES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the hub (Teams through the RDP channel, or the hub's relay).
    In,
    /// From this viewer to the hub.
    Out,
    /// Decided on this device (a timer, a local stop).
    Local,
    /// Reported by the port's engine (`VoiceOpening::trace`).
    Engine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Opened,
    Closed,
    Ping,
    Pong,
    VmHello,
    Goodbye,
    Opaque,
    Invalid,
    Oversized,
    Renew,
    RenewEcho,
    Ack,
    /// The engine reached VMHello and cannot start: no offer was sent.
    EngineStartBlocked,
    CloseRequested,
}

/// How far an opening got. Ordered: a later stage implies the earlier ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    Opened,
    PingAnswered,
    VmHello,
    /// VMHello arrived and the engine could not start (tonight's last stage).
    EngineStartBlocked,
    Closing,
    Closed,
}

/// Why an opening ended. Every fatal path has a name; none carries text from the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// VMHello arrived; this device has no engine that can answer it with ClientHello
    /// (the port's EngineStartBlocked).
    EngineUnavailable,
    UnsupportedVersion,
    Malformed,
    UnexpectedMessage,
    PeerGoodbye,
    QueueFull,
    TooLarge,
    /// The hub refused a message over the relay limit.
    Oversized,
    /// No VMHello in time.
    HelloTimeout,
    /// No echo of an ownership renewal in time (P725).
    RenewalTimeout,
    /// The route ended here: hidden, driver change, link loss, consent withdrawn.
    Stopped,
    /// Teams or the hub closed the channel first.
    RemoteClosed,
    /// The engine refused an operation it should have accepted.
    EngineError,
}

impl Failure {
    pub fn name(self) -> &'static str {
        match self {
            Self::EngineUnavailable => "engine-start-blocked",
            Self::UnsupportedVersion => "unsupported-version",
            Self::Malformed => "malformed",
            Self::UnexpectedMessage => "unexpected-message",
            Self::PeerGoodbye => "peer-goodbye",
            Self::QueueFull => "queue-full",
            Self::TooLarge => "too-large",
            Self::Oversized => "oversized",
            Self::HelloTimeout => "hello-timeout",
            Self::RenewalTimeout => "renewal-timeout",
            Self::Stopped => "stopped",
            Self::RemoteClosed => "remote-closed",
            Self::EngineError => "engine-error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Milliseconds since the opening, on the monotonic clock.
    pub at_ms: u64,
    pub direction: Direction,
    pub class: Class,
    pub bytes: u32,
    pub stage: Stage,
    pub failure: Option<Failure>,
}

#[derive(Clone, Debug, Default)]
pub struct Trace {
    entries: VecDeque<Entry>,
    dropped: u64,
}

impl Trace {
    pub fn push(&mut self, at: Duration, direction: Direction, class: Class, bytes: usize, stage: Stage, failure: Option<Failure>) {
        if self.entries.len() == TRACE_ENTRIES {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push_back(Entry {
            at_ms: u64::try_from(at.as_millis()).unwrap_or(u64::MAX),
            direction,
            class,
            bytes: u32::try_from(bytes).unwrap_or(u32::MAX),
            stage,
            failure,
        });
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The sanitized text the owner copies. Only enum names and numbers.
    pub fn export(&self) -> String {
        let mut out = String::from("HIRD Teams trace (structure only: no payloads, identities, addresses or keys)\n");
        out.push_str("ms\tdir\tmessage\tbytes\tstage\tfailure\n");
        if self.dropped > 0 {
            let _ = writeln!(out, "({} earlier entries dropped)", self.dropped);
        }
        for e in &self.entries {
            let _ = writeln!(
                out,
                "{}\t{:?}\t{:?}\t{}\t{:?}\t{}",
                e.at_ms,
                e.direction,
                e.class,
                e.bytes,
                e.stage,
                e.failure.map_or("-", Failure::name)
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_and_counts_what_it_drops() {
        let mut t = Trace::default();
        for i in 0..TRACE_ENTRIES + 5 {
            t.push(Duration::from_millis(i as u64), Direction::In, Class::Ping, 60, Stage::Opened, None);
        }
        assert_eq!(t.entries().count(), TRACE_ENTRIES);
        assert_eq!(t.entries().next().unwrap().at_ms, 5);
        assert!(t.export().contains("(5 earlier entries dropped)"));
    }
}
