//! Private, complete messages on an opaque attach DATA stream (docs/18-desktop.md).
use super::DesktopRef;
use serde::{Deserialize, Serialize};

/// HIRD control traffic budget, independent of IronRDP fragment size.
pub const MAX_RELAY_MESSAGE: usize = 64 * 1024;
/// Late frames on retired streams must never fall through to terminal input/output.
pub const RELAY_STREAM_BIT: u32 = super::REALTIME_BIT;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopObserveTeamsParams {
    #[serde(flatten)]
    pub desktop: DesktopRef,
    pub enabled: bool,
}

/// How a desktop treats Teams' media offer, from its next connection on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopTeamsMode {
    #[default]
    Off,
    /// The opaque relay to an observer that closes after the first offer.
    Observe,
    /// The relay to a viewer that offered and was confirmed `teamsCalls` and
    /// whose user consented on that device. Experimental: no working engine yet.
    Calls,
}

/// `hub/desktop/teamsMode`, offered by hubs whose entries carry `teamsCalls`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopTeamsModeParams {
    #[serde(flatten)]
    pub desktop: DesktopRef,
    pub mode: DesktopTeamsMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRelayFrame {
    pub channel_id: u32,
    pub generation: u64,
    pub event: DesktopRelayEvent,
}

#[derive(Clone, PartialEq, Eq)]
pub enum DesktopRelayEvent {
    /// Viewer has installed the route from the open reply.
    Ready,
    Opened,
    Data(Vec<u8>),
    Closed,
    /// Number of rejected bytes. No part of their content travels.
    Oversized(u32),
    /// One viewer acknowledgment for each hub frame, including lifecycle events.
    Ack,
    /// Only on a confirmed `teamsCalls` grant. The viewer asks whether it still
    /// owns the current opening; the hub echoes the nonce only while it does.
    /// The viewer ends the call when no echo arrives in time.
    Renew(u32),
}

impl std::fmt::Debug for DesktopRelayEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => f.write_str("Ready"),
            Self::Opened => f.write_str("Opened"),
            Self::Data(bytes) => f.debug_tuple("Data").field(&bytes.len()).finish(),
            Self::Closed => f.write_str("Closed"),
            Self::Oversized(n) => f.debug_tuple("Oversized").field(n).finish(),
            Self::Ack => f.write_str("Ack"),
            Self::Renew(n) => f.debug_tuple("Renew").field(n).finish(),
        }
    }
}

impl DesktopRelayFrame {
    const HEADER: usize = 17;

    pub fn encode(&self) -> Option<Vec<u8>> {
        use DesktopRelayEvent as E;
        let (kind, len) = match &self.event {
            E::Ready if self.channel_id == 0 && self.generation == 0 => (0, 0),
            E::Opened => (1, 0),
            E::Data(data) if (1..=MAX_RELAY_MESSAGE).contains(&data.len()) => {
                (2, u32::try_from(data.len()).ok()?)
            }
            E::Closed => (3, 0),
            E::Oversized(n) if *n as usize > MAX_RELAY_MESSAGE => (4, *n),
            E::Ack => (5, 0),
            E::Renew(nonce) => (6, *nonce),
            _ => return None,
        };
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&self.channel_id.to_le_bytes());
        bytes.extend_from_slice(&self.generation.to_le_bytes());
        bytes.extend_from_slice(&len.to_le_bytes());
        if let E::Data(data) = &self.event {
            bytes.extend_from_slice(data);
        }
        Some(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        use DesktopRelayEvent as E;
        let (header, data) = bytes.split_at_checked(Self::HEADER)?;
        let channel_id = u32::from_le_bytes(header[1..5].try_into().ok()?);
        let generation = u64::from_le_bytes(header[5..13].try_into().ok()?);
        let len = u32::from_le_bytes(header[13..17].try_into().ok()?);
        let event = match (header[0], len, data.len()) {
            (0, 0, 0) if channel_id == 0 && generation == 0 => E::Ready,
            (1, 0, 0) => E::Opened,
            (2, _, n @ 1..=MAX_RELAY_MESSAGE) if n == len as usize => E::Data(data.to_vec()),
            (3, 0, 0) => E::Closed,
            (4, _, 0) if len as usize > MAX_RELAY_MESSAGE => E::Oversized(len),
            (5, 0, 0) => E::Ack,
            (6, nonce, 0) => E::Renew(nonce),
            _ => return None,
        };
        Some(Self {
            channel_id,
            generation,
            event,
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use DesktopRelayEvent as E;

    #[test]
    fn exact_length_and_no_payload_debug() {
        for event in [
            E::Ready,
            E::Opened,
            E::Closed,
            E::Oversized(u32::MAX),
            E::Ack,
            E::Renew(u32::MAX),
            E::Data(vec![173; MAX_RELAY_MESSAGE]),
        ] {
            let f = DesktopRelayFrame {
                channel_id: 0,
                generation: 0,
                event,
            };
            let mut bytes = f.encode().unwrap();
            assert_eq!(DesktopRelayFrame::decode(&bytes), Some(f.clone()));
            assert!(!format!("{f:?}").contains("173"));
            assert!(DesktopRelayFrame::decode(&bytes[..bytes.len() - 1]).is_none());
            bytes.push(1);
            assert!(DesktopRelayFrame::decode(&bytes).is_none());
        }
        for n in [0, MAX_RELAY_MESSAGE + 1] {
            let f = DesktopRelayFrame {
                channel_id: 3,
                generation: 4,
                event: E::Data(vec![0; n]),
            };
            assert!(f.encode().is_none());
        }
    }
}
