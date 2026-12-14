//! Microphone attach frames are authenticated viewer input, one 20 ms mono or stereo
//! Opus packet per DATA frame. Only the current input owner's lease is valid.
use crate::{StreamId, opus_stream::MAX_PACKET};
use opus_pure::{Application, OpusEncoder, RateControl, Signal};
use std::fmt;

pub const RATE: u32 = 48_000;
pub const SAMPLES: usize = 960;
pub const HEADER: usize = 29;
pub const MAX_BYTES: usize = HEADER + MAX_PACKET;
pub const fn stream_id(picture: StreamId) -> StreamId {
    StreamId(0xa000_0000 | picture.0)
}

pub struct Frame<'a> {
    pub channels: u8,
    pub lease: u64,
    pub sequence: u32,
    pub captured_us: u64,
    pub sent_us: u64,
    pub payload: &'a [u8],
}

impl fmt::Debug for Frame<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrophoneFrame")
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl<'a> Frame<'a> {
    pub fn unpack(bytes: &'a [u8]) -> Option<Self> {
        let (header, payload) = bytes.split_at_checked(HEADER)?;
        if payload.is_empty()
            || payload.len() > MAX_PACKET
            || header[28] != 1 + ((payload[0] >> 2) & 1)
            || opus_pure::packet::samples_48k(payload).ok()? != SAMPLES
        {
            return None;
        }
        let lease = u64::from_le_bytes(header[..8].try_into().ok()?);
        if lease == 0 {
            return None;
        }
        Some(Self {
            channels:header[28],
            lease,
            sequence: u32::from_le_bytes(header[8..12].try_into().ok()?),
            captured_us: u64::from_le_bytes(header[12..20].try_into().ok()?),
            sent_us: u64::from_le_bytes(header[20..28].try_into().ok()?),
            payload,
        })
    }
    pub fn pack(&self) -> Option<Vec<u8>> {
        if self.payload.len() > MAX_PACKET {
            return None;
        }
        let mut bytes = Vec::with_capacity(HEADER + self.payload.len());
        bytes.extend_from_slice(&self.lease.to_le_bytes());
        bytes.extend_from_slice(&self.sequence.to_le_bytes());
        bytes.extend_from_slice(&self.captured_us.to_le_bytes());
        bytes.extend_from_slice(&self.sent_us.to_le_bytes());
        bytes.push(self.channels);
        bytes.extend_from_slice(self.payload);
        Frame::unpack(&bytes)?;
        Some(bytes)
    }
}

pub struct Encoder {
    channels:usize,
    encoder: OpusEncoder,
    packet: [u8; MAX_PACKET],
}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrophoneEncoder").finish_non_exhaustive()
    }
}

impl Encoder {
    pub fn new(channels:u8) -> Option<Self> {
        if !matches!(channels,1|2){return None}
        let channels=usize::from(channels);
        let mut encoder = OpusEncoder::new(48_000, channels, Application::Voip).ok()?;
        encoder.force_channels=Some(channels);
        encoder.bitrate_bps = if channels==2 {56_000}else{28_000};
        encoder.rate_control = RateControl::Vbr;
        encoder.signal_type = Some(Signal::Voice);
        encoder.complexity = 5;
        Some(Self {
            channels,
            encoder,
            packet: [0; MAX_PACKET],
        })
    }
    pub fn encode(&mut self, samples: &[i16]) -> Option<&[u8]> {
        if samples.len()!=self.channels*SAMPLES{return None}
        let n = self
            .encoder
            .encode_s16(samples, SAMPLES, &mut self.packet)
            .ok()?;
        self.packet.get(..n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mono_packet_has_a_fixed_duration_and_no_partial_frames() {
        let mut enc = Encoder::new(1).unwrap();
        let packet = enc.encode(&[0; SAMPLES]).unwrap();
        let frame = Frame {
            channels:1,
            lease: 11,
            sequence: 3,
            captured_us: 90,
            sent_us: 200,
            payload: packet,
        };
        let data = frame.pack().unwrap();
        assert_eq!(Frame::unpack(&data).unwrap().payload, packet);
        for n in 0..=HEADER {
            assert!(Frame::unpack(&data[..n]).is_none());
        }
        let mut wrong = data.clone();
        wrong[HEADER] |= 4;
        assert!(Frame::unpack(&wrong).is_none());
        wrong = data.clone();
        wrong[..8].fill(0);
        assert!(Frame::unpack(&wrong).is_none());
        let mut too_big = data;
        too_big.resize(MAX_BYTES + 1, 0);
        assert!(Frame::unpack(&too_big).is_none());
    }
}
