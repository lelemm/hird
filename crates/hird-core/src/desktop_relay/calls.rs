//! The calls endpoint for a confirmed `teamsCalls` grant (P725, P726). It hosts the port's
//! `VoiceOpening`: a preflight that answers Ping with Pong and stops at VMHello, because the
//! port has no engine yet. Every way an opening ends sends one Closed for it, so Teams can
//! fall back. While it holds an opening it asks the hub every second whether it still owns it
//! and ends the opening when no echo arrives within three seconds (fail closed).
//!
//! Pure and synchronous: the caller (the relay worker, off the UI thread) feeds it frames
//! and the monotonic clock, and sends what it returns.
use super::trace::{Class, Direction, Failure, Stage, Trace};
use hird_protocol::attach::{DesktopRelayEvent as Event, DesktopRelayFrame as Frame};
use slimcore_core::{
    transport::ChannelEndpoint,
    voice::opening::{MessageClass, OpeningStats, Outcome, Stage as EngineStage, VoiceOpening},
};
use std::time::{Duration, Instant};

/// How often ownership is renewed while an opening is held.
pub const RENEW_EVERY: Duration = Duration::from_secs(1);
/// How long a renewal may go unechoed before the opening is ended.
pub const RENEW_TIMEOUT: Duration = Duration::from_secs(3);
/// How long an opening may wait for VMHello.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

struct Open {
    channel: u32,
    generation: u64,
    since: Instant,
    stage: Stage,
    hello_by: Instant,
    next_renew: Instant,
    /// The first unechoed renewal: its nonce and when it was sent.
    unechoed: Option<(u32, Instant)>,
    /// When this viewer sent Closed; the opening is then over but its hub close is timed.
    closed_at: Option<Instant>,
    pinged: bool,
}

pub struct Caller {
    latest: Option<u64>,
    open: Option<Open>,
    engine: VoiceOpening,
    nonce: u32,
    status: String,
    trace: Trace,
    /// The last opening's counts, kept for diagnostics after it ends.
    stats: OpeningStats,
    /// Milliseconds from this viewer's close to the channel's close (Teams' fallback).
    fallback_ms: Option<u64>,
    /// Engine trace events already copied into `trace` (dropped ones included).
    engine_seen: u64,
    /// When the traced opening began.
    trace_since: Option<Instant>,
}

impl std::fmt::Debug for Caller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Caller")
            .field("latest", &self.latest)
            .field("open", &self.open.is_some())
            .field("stage", &self.open.as_ref().map(|o| o.stage))
            .finish_non_exhaustive()
    }
}

impl Default for Caller {
    fn default() -> Self {
        Self {
            latest: None,
            open: None,
            engine: VoiceOpening::new(),
            nonce: 0,
            status: "Waiting for Teams to open its media channel.".into(),
            trace: Trace::default(),
            stats: OpeningStats::default(),
            fallback_ms: None,
            engine_seen: 0,
            trace_since: None,
        }
    }
}

fn class(m: Option<MessageClass>) -> Class {
    match m {
        Some(MessageClass::Ping) => Class::Ping,
        Some(MessageClass::VmHello) => Class::VmHello,
        Some(MessageClass::Goodbye) => Class::Goodbye,
        Some(MessageClass::Opaque) => Class::Opaque,
        Some(MessageClass::Invalid) | None => Class::Invalid,
    }
}

fn failure(o: Outcome) -> Failure {
    match o {
        Outcome::EngineUnavailable => Failure::EngineUnavailable,
        Outcome::UnsupportedVersion => Failure::UnsupportedVersion,
        Outcome::Malformed => Failure::Malformed,
        Outcome::UnexpectedMessage => Failure::UnexpectedMessage,
        Outcome::PeerGoodbye => Failure::PeerGoodbye,
        Outcome::QueueFull => Failure::QueueFull,
        Outcome::TooLarge => Failure::TooLarge,
    }
}

/// What the user reads when an opening ends. Honest: nothing here is a working call.
fn ended(f: Failure, pinged: bool, size: Option<u32>) -> String {
    let pinged = if pinged { "Ping answered. " } else { "" };
    let what = match f {
        Failure::EngineUnavailable => "Teams offer received; HIRD's engine cannot answer it yet (EngineStartBlocked). No successful ClientHello.".to_owned(),
        Failure::UnsupportedVersion => "Teams offered media with an unsupported VMHello version. No successful ClientHello.".to_owned(),
        Failure::Malformed => "Teams sent a message HIRD could not read.".to_owned(),
        Failure::UnexpectedMessage => "Teams sent an unexpected message before VMHello.".to_owned(),
        Failure::PeerGoodbye => "Teams said goodbye before any call started.".to_owned(),
        Failure::QueueFull => "Too many Pings waiting for an answer.".to_owned(),
        Failure::TooLarge | Failure::Oversized => match size {
            Some(n) => format!("Teams message too large ({n} bytes)."),
            None => "Teams message too large.".to_owned(),
        },
        Failure::HelloTimeout => "Timed out waiting for Teams VMHello.".to_owned(),
        Failure::RenewalTimeout => "The hub stopped confirming that this device owns the Teams channel.".to_owned(),
        Failure::Stopped => "Stopped on this device.".to_owned(),
        Failure::RemoteClosed => "Teams closed its media channel before VMHello.".to_owned(),
        Failure::EngineError => "The call engine refused the channel.".to_owned(),
    };
    let tail = if f == Failure::RemoteClosed { "" } else { " Closed so Teams can fall back." };
    format!("{pinged}{what}{tail}")
}

impl Caller {
    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// When the traced opening began, if any opening was traced.
    pub fn trace_since(&self) -> Option<Instant> {
        self.trace_since
    }

    /// Counts and timings for diagnostic telemetry; shown only when it is on.
    pub fn diagnostics(&self) -> String {
        let s = self.stats;
        let mut out = format!(
            "received {} ({} bytes), sent {} ({} bytes)",
            s.received, s.received_bytes, s.sent, s.sent_bytes
        );
        if let Some(ms) = self.fallback_ms {
            out.push_str(&format!(", channel closed {ms} ms after HIRD's close"));
        }
        // The negotiated codec is added only when the port reports one; it reports none yet.
        if let Some(codec) = self.codec() {
            out.push_str(&format!(", codec {codec}"));
        }
        out
    }

    /// The codec the engine negotiated. The pinned port negotiates none, so this is `None`
    /// until it reports one; never a guess.
    pub fn codec(&self) -> Option<&'static str> {
        None
    }

    /// Whether call audio is running. A preflight never starts audio.
    pub fn audio_active(&self) -> bool {
        false
    }

    pub fn deadline(&self) -> Option<Instant> {
        let o = self.open.as_ref().filter(|o| o.closed_at.is_none())?;
        let mut at = o.next_renew.min(o.hello_by);
        if let Some((_, sent)) = o.unechoed {
            at = at.min(sent + RENEW_TIMEOUT);
        }
        Some(at)
    }

    fn note(&mut self, now: Instant, direction: Direction, class: Class, bytes: usize, failure: Option<Failure>) {
        if let Some(o) = &self.open {
            let at = now.saturating_duration_since(o.since);
            self.trace.push(at, direction, class, bytes, o.stage, failure);
        }
    }

    /// Copy the engine's new trace events into the ring, in order. The engine keeps its own
    /// bounded tail; events it dropped before we read them are simply absent.
    fn drain_engine(&mut self) {
        let dropped = self.engine.dropped_events();
        let skip = usize::try_from(self.engine_seen.saturating_sub(dropped)).unwrap_or(usize::MAX);
        let stage = self.open.as_ref().map_or(Stage::Closed, |o| o.stage);
        let mut seen = 0u64;
        let events: Vec<_> = self.engine.trace().copied().collect();
        for e in events.iter().skip(skip) {
            let class = match e.stage {
                EngineStage::Opened => Class::Opened,
                EngineStage::Received(m) => class(Some(m)),
                EngineStage::PongDequeued => Class::Pong,
                EngineStage::EngineStartBlocked => Class::EngineStartBlocked,
                EngineStage::CloseRequested => Class::CloseRequested,
                EngineStage::Closed => Class::Closed,
            };
            self.trace.push(e.elapsed, Direction::Engine, class, e.bytes, stage, e.outcome.map(failure));
            seen += 1;
        }
        self.engine_seen = dropped.saturating_add(u64::try_from(skip.min(events.len())).unwrap_or(0)).saturating_add(seen);
    }

    /// Record the viewer's acknowledgement of a hub frame for the held opening.
    pub fn acked(&mut self, frame: &Frame, now: Instant) {
        if self.open.as_ref().is_some_and(|o| o.channel == frame.channel_id && o.generation == frame.generation) {
            self.note(now, Direction::Out, Class::Ack, 0, None);
        }
    }

    /// End the current opening once: close the engine and return the Closed for the hub.
    fn finish(&mut self, now: Instant, why: Failure, size: Option<u32>) -> Option<Frame> {
        let o = self.open.as_mut().filter(|o| o.closed_at.is_none())?;
        o.closed_at = Some(now);
        o.unechoed = None;
        o.stage = Stage::Closing;
        let (channel_id, generation, pinged) = (o.channel, o.generation, o.pinged);
        self.stats = self.engine.stats();
        let _ = self.engine.close(channel_id);
        self.drain_engine();
        self.note(now, Direction::Out, Class::Closed, 0, Some(why));
        self.status = ended(why, pinged, size);
        Some(Frame { channel_id, generation, event: Event::Closed })
    }

    /// A local stop (hidden, driver change, link loss, consent withdrawn): the Closed to send,
    /// best effort, if an opening is held.
    pub fn stop(&mut self, now: Instant) -> Option<Frame> {
        self.finish(now, Failure::Stopped, None)
    }

    /// Timers: renew ownership, and end the opening on a missed echo or a late VMHello.
    pub fn poll(&mut self, now: Instant) -> Vec<Frame> {
        let Some(o) = self.open.as_mut().filter(|o| o.closed_at.is_none()) else {
            return Vec::new();
        };
        if o.unechoed.is_some_and(|(_, sent)| now >= sent + RENEW_TIMEOUT) {
            return self.finish(now, Failure::RenewalTimeout, None).into_iter().collect();
        }
        if now >= o.hello_by && o.stage < Stage::VmHello {
            return self.finish(now, Failure::HelloTimeout, None).into_iter().collect();
        }
        if now < o.next_renew {
            return Vec::new();
        }
        self.nonce = self.nonce.wrapping_add(1);
        let nonce = self.nonce;
        o.next_renew = now + RENEW_EVERY;
        o.unechoed.get_or_insert((nonce, now));
        let frame = Frame { channel_id: o.channel, generation: o.generation, event: Event::Renew(nonce) };
        self.note(now, Direction::Out, Class::Renew, 0, None);
        vec![frame]
    }

    /// One hub frame. The caller sends the returned frames, then the ACK for this one.
    pub fn receive(&mut self, frame: &Frame, now: Instant) -> Vec<Frame> {
        let Frame { channel_id, generation, ref event } = *frame;
        if matches!(event, Event::Opened) && self.latest.is_none_or(|last| generation > last) {
            // A newer opening replaces an older one; the hub already dropped the old one.
            if let Some(old) = self.open.take()
                && old.closed_at.is_none()
            {
                let _ = self.engine.close(old.channel);
            }
            self.latest = Some(generation);
            self.fallback_ms = None;
            self.engine = VoiceOpening::new();
            self.open = Some(Open {
                channel: channel_id,
                generation,
                since: now,
                stage: Stage::Opened,
                hello_by: now + HELLO_TIMEOUT,
                next_renew: now + RENEW_EVERY,
                unechoed: None,
                closed_at: None,
                pinged: false,
            });
            self.trace = Trace::default();
            self.trace_since = Some(now);
            self.engine_seen = 0;
            let opened = self.engine.open(channel_id);
            self.drain_engine();
            if opened.is_err() {
                return self.finish(now, Failure::EngineError, None).into_iter().collect();
            }
            self.status = "Teams opened its media channel. Waiting for VMHello.".into();
            return Vec::new();
        }
        let Some(o) = self.open.as_mut().filter(|o| o.channel == channel_id && o.generation == generation) else {
            return Vec::new();
        };
        match event {
            Event::Closed => {
                let o = self.open.take().unwrap_or_else(|| unreachable!());
                let at = now.saturating_duration_since(o.since);
                if let Some(closed) = o.closed_at {
                    let ms = u64::try_from(now.saturating_duration_since(closed).as_millis()).unwrap_or(u64::MAX);
                    self.fallback_ms = Some(ms);
                    self.trace.push(at, Direction::In, Class::Closed, 0, Stage::Closed, None);
                    self.status = format!("{} The channel closed {ms} ms later.", self.status);
                } else {
                    self.stats = self.engine.stats();
                    let _ = self.engine.close(channel_id);
                    self.drain_engine();
                    self.trace.push(at, Direction::In, Class::Closed, 0, Stage::Closed, Some(Failure::RemoteClosed));
                    self.status = ended(Failure::RemoteClosed, o.pinged, None);
                }
                Vec::new()
            }
            Event::Renew(nonce) => {
                // Any echo from the first unechoed request on proves ownership up to now.
                if let Some((first, _)) = o.unechoed
                    && nonce.wrapping_sub(first) <= self.nonce.wrapping_sub(first)
                {
                    o.unechoed = None;
                }
                self.note(now, Direction::In, Class::RenewEcho, 0, None);
                Vec::new()
            }
            _ if o.closed_at.is_some() => Vec::new(),
            Event::Oversized(size) => {
                let size = *size;
                self.note(now, Direction::In, Class::Oversized, size as usize, Some(Failure::Oversized));
                self.finish(now, Failure::Oversized, Some(size)).into_iter().collect()
            }
            Event::Data(bytes) => self.data(bytes, now),
            Event::Ready | Event::Ack | Event::Opened => Vec::new(),
        }
    }

    fn data(&mut self, bytes: &[u8], now: Instant) -> Vec<Frame> {
        let Some(o) = self.open.as_ref() else { return Vec::new() };
        let (channel_id, generation) = (o.channel, o.generation);
        let received = self.engine.receive(channel_id, bytes);
        if received.is_err() {
            self.drain_engine();
            return self.finish(now, Failure::EngineError, None).into_iter().collect();
        }
        let stats = self.engine.stats();
        let failed = stats.outcome.map(failure);
        if let Some(o) = self.open.as_mut() {
            if stats.last == Some(MessageClass::VmHello) {
                o.stage = o.stage.max(Stage::VmHello);
            }
            if failed == Some(Failure::EngineUnavailable) {
                o.stage = o.stage.max(Stage::EngineStartBlocked);
            }
        }
        self.drain_engine();
        let mut out = Vec::new();
        while let Ok(Some(reply)) = self.engine.poll_outbound() {
            if let Some(o) = self.open.as_mut() {
                o.pinged = true;
                o.stage = o.stage.max(Stage::PingAnswered);
            }
            out.push(Frame { channel_id, generation, event: Event::Data(reply.payload) });
        }
        self.drain_engine();
        if let Ok(Some(_)) = self.engine.poll_close() {
            self.drain_engine();
            let size = (failed == Some(Failure::TooLarge)).then(|| u32::try_from(bytes.len()).unwrap_or(u32::MAX));
            out.extend(self.finish(now, failed.unwrap_or(Failure::EngineError), size));
        } else if !out.is_empty() && self.open.as_ref().is_some_and(|o| o.stage == Stage::PingAnswered) {
            self.status = "Ping answered. Waiting for VMHello.".into();
        }
        out
    }
}

#[cfg(test)]
mod tests;
