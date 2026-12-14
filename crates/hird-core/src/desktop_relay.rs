//! Observation only. One endpoint per granted stream on the attach reader.
//! The UI sees only status changes. No message, parse error or option is retained.
use hird_protocol::attach::{DesktopRelayEvent as Event, DesktopRelayFrame, MAX_RELAY_MESSAGE};
use serde::Deserialize;
use std::time::{Duration, Instant};

const MAX_ATTEMPTS: u8 = 4;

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
