//! Observation only. One endpoint per granted stream on the attach reader.
//! The UI sees only status changes. No message, parse error or option is retained.
use hird_protocol::attach::{DesktopRelayEvent as Event, DesktopRelayFrame, MAX_RELAY_MESSAGE};
use serde::Deserialize;
use std::time::{Duration, Instant};

const MAX_ATTEMPTS: u8 = 4;

#[cfg(feature = "teams-calls")]
pub mod calls;
pub mod trace;

/// Whether this build carries the port's call endpoint (the viewer build, P726).
pub const ENGINE: bool = cfg!(feature = "teams-calls");

/// Whether this viewer may offer `teamsCalls` when opening a desktop (P725, P726): the build
/// has the engine, this is not a Windows viewer (Windows viewers only observe), the desktop
/// is in calls mode, and the user consented on this device.
pub fn offer_calls(engine: bool, windows: bool, calls_mode: bool, consent: bool) -> bool {
    engine && !windows && calls_mode && consent
}

/// What the window shows of the relay worker. Text only; no payload ever reaches it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelayView {
    pub status: String,
    /// The sanitized structural trace of the last opening (calls grants only).
    pub trace: Option<String>,
    /// Counts and timings, shown only when diagnostic telemetry is on.
    pub diagnostics: Option<String>,
    /// True only while a call has audio running. A preflight never does.
    pub audio_active: bool,
    /// When the traced opening began, on this device's monotonic clock: layout changes are
    /// placed against it in the exported trace.
    pub opened: Option<std::time::Instant>,
}

/// The endpoint the relay worker hosts: the observer for an observe grant, the calls
/// preflight for a confirmed calls grant.
#[derive(Debug)]
pub enum Endpoint {
    Observe(Observer),
    #[cfg(feature = "teams-calls")]
    Calls(Box<calls::Caller>),
}

impl Endpoint {
    /// A calls grant on a build without the engine is hosted as an observer; such a build
    /// never offers calls, so this happens only against a misbehaving hub.
    pub fn new(calls: bool) -> Self {
        #[cfg(feature = "teams-calls")]
        if calls {
            return Self::Calls(Box::default());
        }
        let _ = calls;
        Self::Observe(Observer::default())
    }

    pub fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Observe(o) => o.deadline(),
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => c.deadline(),
        }
    }

    pub fn receive(&mut self, frame: &DesktopRelayFrame, now: Instant) -> Vec<DesktopRelayFrame> {
        match self {
            Self::Observe(o) => {
                let _ = now;
                o.receive(frame).into_iter().collect()
            }
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => c.receive(frame, now),
        }
    }

    pub fn poll(&mut self, now: Instant) -> Vec<DesktopRelayFrame> {
        match self {
            Self::Observe(o) => o.expire(now).into_iter().collect(),
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => c.poll(now),
        }
    }

    /// The worker acknowledged `frame` (traced for a held calls opening).
    pub fn acked(&mut self, frame: &DesktopRelayFrame, now: Instant) {
        match self {
            Self::Observe(_) => {
                let _ = (frame, now);
            }
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => c.acked(frame, now),
        }
    }

    /// The route is ending on this device: the Closed to send for a held opening.
    pub fn stop(&mut self, now: Instant) -> Option<DesktopRelayFrame> {
        match self {
            Self::Observe(_) => {
                let _ = now;
                None
            }
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => c.stop(now),
        }
    }

    pub fn view(&self) -> RelayView {
        match self {
            Self::Observe(o) => RelayView { status: o.status().to_owned(), ..RelayView::default() },
            #[cfg(feature = "teams-calls")]
            Self::Calls(c) => RelayView {
                status: c.status().to_owned(),
                trace: (!c.trace().is_empty()).then(|| c.trace().export()),
                diagnostics: Some(c.diagnostics()),
                audio_active: c.audio_active(),
                opened: c.trace_since(),
            },
        }
    }
}

#[derive(Debug, Default)]
pub struct Observer {
    latest: Option<u64>,
    waiting: Option<(u32, Instant)>,
    attempts: u8,
    status: Option<String>,
}

impl Observer {
    pub fn status(&self) -> &str {
        self.status
            .as_deref()
            .unwrap_or("Waiting for a Teams media offer.")
    }

    /// Arm only while a channel is waiting for its first recognized offer.
    pub fn deadline(&self) -> Option<Instant> {
        self.waiting.map(|(_, deadline)| deadline)
    }

    pub fn expire(&mut self, now: Instant) -> Option<DesktopRelayFrame> {
        let (channel_id, deadline) = self.waiting?;
        if now < deadline {
            return None;
        }
        self.waiting = None;
        self.status = Some("Timed out waiting for Teams VMHello.".into());
        Some(DesktopRelayFrame {
            channel_id,
            generation: self.latest?,
            event: Event::Closed,
        })
    }

    /// The caller sends the returned frame (if any) before acknowledging the
    /// input. Only an Opened with a fresh generation can resume observation.
    pub fn receive(&mut self, frame: &DesktopRelayFrame) -> Option<DesktopRelayFrame> {
        let DesktopRelayFrame {
            channel_id,
            generation,
            ref event,
        } = *frame;
        if matches!(event, Event::Opened) && self.latest.is_none_or(|last| generation > last) {
            self.latest = Some(generation);
            self.waiting = Some((channel_id, Instant::now() + Duration::from_secs(3)));
            self.attempts = 0;
            self.status = Some("Teams channel opened. Waiting for VMHello.".into());
            return None;
        }
        if self.latest != Some(generation) || self.waiting.map(|(id, _)| id) != Some(channel_id) {
            return None;
        }
        let status = match event {
            Event::Closed => {
                self.waiting = None;
                self.status = Some("Teams channel closed before VMHello.".into());
                return None;
            }
            Event::Oversized(size) => format!("Teams message too large ({size} bytes)."),
            Event::Data(bytes) => {
                self.attempts += 1;
                match hello(bytes) {
                    Some(version) if safe_version(&version) => {
                        format!("Teams offered media (VMHello {version}). No engine on this device yet.")
                    }
                    Some(_) => "Teams offered media (VMHello). Version hidden. No engine on this device yet.".into(),
                    None if self.attempts < MAX_ATTEMPTS => return None,
                    None => "No recognized Teams VMHello.".into(),
                }
            }
            Event::Ready | Event::Ack | Event::Opened | Event::Renew(_) => return None,
        };
        self.status = Some(status);
        self.waiting = None;
        Some(DesktopRelayFrame {
            channel_id,
            generation,
            event: Event::Closed,
        })
    }
}

fn hello(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Offer {
        content_type: String,
        message_name: String,
        #[serde(rename = "requestId")]
        _request: u32,
        version: String,
    }

    // Serde also accepts positional arrays for structs. Require a JSON object.
    if bytes.len() > MAX_RELAY_MESSAGE
        || !std::str::from_utf8(bytes)
            .ok()?
            .trim_start()
            .starts_with('{')
    {
        return None;
    }
    let offer: Offer = serde_json::from_slice(bytes).ok()?;
    (offer.content_type == "scpie" && offer.message_name == "VMHello").then_some(offer.version)
}

fn safe_version(version: &str) -> bool {
    version.len() <= 32
        && version.contains('.')
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(generation: u64, event: Event) -> DesktopRelayFrame {
        DesktopRelayFrame {
            channel_id: 9,
            generation,
            event,
        }
    }

    fn offer(version: &str) -> Event {
        Event::Data(json!({
            "version": version, "requestId": 23, "contentType": "scpie", "messageName": "VMHello",
            "options": {"extra": "private"}
        }).to_string().into_bytes())
    }

    #[test]
    fn calls_are_offered_only_with_engine_calls_mode_and_consent_and_never_on_windows() {
        assert!(offer_calls(true, false, true, true));
        for (engine, windows, mode, consent) in [
            (false, false, true, true),
            (true, true, true, true),
            (true, false, false, true),
            (true, false, true, false),
        ] {
            assert!(!offer_calls(engine, windows, mode, consent));
        }
        assert_eq!(ENGINE, cfg!(feature = "teams-calls"));
        assert!(matches!(Endpoint::new(false), Endpoint::Observe(_)));
        assert_eq!(matches!(Endpoint::new(true), Endpoint::Observe(_)), !ENGINE);
    }

    #[test]
    fn closes_only_the_current_channel_once_and_keeps_only_safe_status() {
        let mut observer = Observer::default();
        let data = frame(2, offer("1.2.30.4"));
        assert_eq!(observer.receive(&data), None);
        assert_eq!(observer.receive(&frame(2, Event::Opened)), None);
        for stale in [
            frame(1, Event::Opened),
            frame(1, Event::Closed),
            frame(1, offer("3.4")),
            DesktopRelayFrame {
                channel_id: 8,
                ..data.clone()
            },
        ] {
            assert_eq!(observer.receive(&stale), None);
        }
        assert_eq!(observer.receive(&data), Some(frame(2, Event::Closed)));
        for late in [frame(2, Event::Closed), frame(2, Event::Opened), data] {
            assert_eq!(observer.receive(&late), None);
        }
        assert_eq!(
            observer.status(),
            "Teams offered media (VMHello 1.2.30.4). No engine on this device yet."
        );
        assert!(!format!("{observer:?}").contains("private"));
        assert_eq!(observer.deadline(), None);
        assert_eq!(observer.receive(&frame(3, Event::Opened)), None);
        assert_eq!(
            observer.receive(&frame(3, Event::Oversized(80000))),
            Some(frame(3, Event::Closed))
        );
        assert!(observer.status().contains("80000 bytes"));
    }

    #[test]
    fn rejects_non_offers_and_hides_untrusted_version_text() {
        for invalid in [
            r#"["scpie","VMHello",1,"1.0"]"#,
            r#"{"messageName":"VMHello","contentType":"other","requestId":1,"version":"1.0"}"#,
            r#"{"messageName":"VMHello","contentType":"scpie","requestId":-1,"version":"1.0"}"#,
            r#"{"messageName":"VMHello","contentType":"scpie","version":"1.0"}"#,
            r#"{"messageName":"ClientHello","contentType":"scpie","requestId":1,"version":"1.0"}"#,
            r#"{"messageName":"VMHello","contentType":"scpie","requestId":1,"version":"1.0","version":"1.0"}"#,
        ] {
            assert_eq!(hello(invalid.as_bytes()), None);
        }
        for unsafe_text in [
            "",
            "1",
            ".1",
            "1.",
            "1..3",
            "0.١",
            "1.0\n",
            "1.2.private",
            &"1.2".repeat(11),
        ] {
            let mut observer = Observer::default();
            observer.receive(&frame(1, Event::Opened));
            assert_eq!(
                observer.receive(&frame(1, offer(unsafe_text))),
                Some(frame(1, Event::Closed))
            );
            assert_eq!(
                observer.status(),
                "Teams offered media (VMHello). Version hidden. No engine on this device yet."
            );
        }
    }

    #[test]
    fn bounds_pre_hello_by_count_and_deadline() {
        let mut observer = Observer::default();
        observer.receive(&frame(1, Event::Opened));
        let deadline = observer.deadline().unwrap();
        for _ in 1..MAX_ATTEMPTS {
            assert_eq!(
                observer.receive(&frame(1, Event::Data(vec![0xff; MAX_RELAY_MESSAGE]))),
                None
            );
        }
        assert_eq!(observer.deadline(), Some(deadline));
        assert_eq!(
            observer.receive(&frame(1, Event::Data(vec![0]))),
            Some(frame(1, Event::Closed))
        );
        assert_eq!(observer.expire(deadline), None);
        observer.receive(&frame(2, Event::Opened));
        let deadline = observer.deadline().unwrap();
        assert_eq!(observer.expire(deadline - Duration::from_millis(1)), None);
        assert_eq!(observer.expire(deadline), Some(frame(2, Event::Closed)));
        assert_eq!(observer.expire(deadline), None);
        assert_eq!(observer.receive(&frame(2, offer("1.2"))), None);
    }
}
