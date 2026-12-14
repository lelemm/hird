//! Negotiated desktop playback. One opaque DATA frame holds one stereo
//! packet. Integers are little endian. No audio is carried in RPC messages.

use crate::StreamId;
use opus_pure::{Application, OpusEncoder, RateControl};
use std::fmt;

pub const fn stream_id(stream: StreamId) -> StreamId {
    StreamId(stream.0 | 0x9000_0000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    Aac = 1,
    Opus = 2,
}

impl Codec {
    pub const fn sample_rate(self) -> u32 {
        match self {
            Self::Aac => 44_100,
            Self::Opus => 48_000,
        }
    }

    /// Nominal samples per channel. For Opus passthrough use [`Packet::frame_samples`].
    pub const fn frame_samples(self) -> u16 {
        match self {
            Self::Aac => 1024,
            Self::Opus => 960,
        }
    }

    fn accepts(self, payload: &[u8]) -> bool {
        (1..=MAX_PAYLOAD).contains(&payload.len())
            && (self == Self::Aac
                || matches!(opus_pure::packet::samples_48k(payload), Ok(120..=2880)))
    }
}

/// The RDP timestamp is in milliseconds. Servers may send zero or wrap at
/// 16 bits. Play by codec duration. The four Unix times (µs) are diagnostic
/// only. They measure tunnel arrival, wave dispatch, encoding and attach enqueue.
#[derive(Clone, Copy)]
pub struct Packet<'a> {
    pub codec: Codec,
    pub sequence: u32,
    pub timestamp: u32,
    pub dispatched_us: u64,
    pub received_us: u64,
    pub encoded_us: u64,
    pub sent_us: u64,
    pub payload: &'a [u8],
}

impl fmt::Debug for Packet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Packet")
            .field("codec", &self.codec)
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

const HEADER: usize = 41;
const MAX_PAYLOAD: usize = 4096;
pub const MAX_PACKET: usize = HEADER + MAX_PAYLOAD;

impl<'a> Packet<'a> {
    /// Actual samples per channel. Zero for a malformed Opus header.
    pub fn frame_samples(&self) -> u16 {
        match self.codec {
            Codec::Aac => self.codec.frame_samples(),
            Codec::Opus => opus_pure::packet::samples_48k(self.payload)
                .ok()
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(0),
        }
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        if !self.codec.accepts(self.payload) {
            return None;
        }
        let mut bytes = Vec::with_capacity(HEADER + self.payload.len());
        bytes.push(self.codec as u8);
        bytes.extend_from_slice(&self.sequence.to_le_bytes());
        bytes.extend_from_slice(&self.timestamp.to_le_bytes());
        bytes.extend_from_slice(&self.received_us.to_le_bytes());
        bytes.extend_from_slice(&self.encoded_us.to_le_bytes());
        bytes.extend_from_slice(&self.sent_us.to_le_bytes());
        bytes.extend_from_slice(&self.dispatched_us.to_le_bytes());
        bytes.extend_from_slice(self.payload);
        Some(bytes)
    }

    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (header, payload) = bytes.split_at_checked(HEADER)?;
        let codec = match header[0] {
            1 => Codec::Aac,
            2 => Codec::Opus,
            _ => return None,
        };
        if !codec.accepts(payload) {
            return None;
        }
        Some(Self {
            codec,
            sequence: u32::from_le_bytes(header[1..5].try_into().ok()?),
            timestamp: u32::from_le_bytes(header[5..9].try_into().ok()?),
            received_us: u64::from_le_bytes(header[9..17].try_into().ok()?),
            encoded_us: u64::from_le_bytes(header[17..25].try_into().ok()?),
            dispatched_us: u64::from_le_bytes(header[33..41].try_into().ok()?),
            sent_us: u64::from_le_bytes(header[25..33].try_into().ok()?),
            payload,
        })
    }
}

/// Fallback for servers offering PCM. One 20 ms interleaved stereo frame
/// at 48 kHz produces one bare Opus packet.
pub struct Encoder {
    codec: OpusEncoder,
    packet: [u8; crate::opus_stream::MAX_PACKET],
}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder").finish_non_exhaustive()
    }
}

impl Encoder {
    pub fn new() -> Option<Self> {
        let mut codec = OpusEncoder::new(48_000, 2, Application::Audio).ok()?;
        // Never let a constrained link collapse the two playback channels.
        codec.force_channels = Some(2);
        codec.bitrate_bps = 80_000;
        codec.rate_control = RateControl::Vbr;
        codec.complexity = 5;
        Some(Self {
            codec,
            packet: [0; crate::opus_stream::MAX_PACKET],
        })
    }

    pub fn encode(&mut self, samples: &[i16]) -> Option<&[u8]> {
        let frames = usize::from(Codec::Opus.frame_samples());
        if samples.len() != 2 * frames {
            return None;
        }
        let len = self
            .codec
            .encode_s16(samples, frames, &mut self.packet)
            .ok()?;
        self.packet.get(..len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_bounds_and_timing() {
        let packet = Packet {
            codec: Codec::Aac,
            sequence: u32::MAX,
            timestamp: 65535,
            dispatched_us: 155,
            received_us: 100,
            encoded_us: 201,
            sent_us: 302,
            payload: &[42; 4096],
        };
        let mut bytes = packet.encode().unwrap();
        assert_eq!(bytes.len(), MAX_PACKET);
        let got = Packet::decode(&bytes).unwrap();
        assert!(got.payload == packet.payload);
        assert_eq!(
            (
                got.sequence,
                got.timestamp,
                got.received_us,
                got.dispatched_us,
                got.encoded_us,
                got.sent_us
            ),
            (u32::MAX, 65535, 100, 155, 201, 302)
        );
        assert_eq!(
            format!("{got:?}"),
            "Packet { codec: Aac, sequence: 4294967295, .. }"
        );
        for n in 0..=HEADER {
            assert!(Packet::decode(&bytes[..n]).is_none());
        }
        bytes[0] = 99;
        assert!(Packet::decode(&bytes).is_none());
        bytes[0] = 1;
        bytes.push(0);
        assert!(Packet::decode(&bytes).is_none());
        assert_eq!(stream_id(StreamId(7)), StreamId(0x9000_0007));
    }

    #[test]
    fn fallback_packet_has_one_stereo_frame() {
        let mut encoder = Encoder::new().unwrap();
        assert!(encoder.encode(&[0; 960]).is_none());
        let bytes = encoder.encode(&[0; 1920]).unwrap();
        assert!(Codec::Opus.accepts(bytes));
        let mut decoder = opus_pure::OpusDecoder::new(48_000, 2).unwrap();
        assert_eq!(decoder.decode_s16(bytes, 960, &mut [0; 1920]).unwrap(), 960);
        assert!(Codec::Opus.accepts(&[0])); // 10 ms
        assert!(!Codec::Opus.accepts(&[3, 12])); // 120 ms
    }
}
