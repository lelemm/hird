//! Opus for dictation audio on the attach link (P618, docs/plan/voice.md#audio-on-the-attach-link-p618).
//!
//! A window on a phone sends its dictation over mobile data. Opus at about 20 kbit/s carries
//! speech for a transcriber in roughly a twelfth of the bytes of 16-bit PCM at 16 kHz. The
//! window encodes; the hub decodes back to `pcm16le` at the transcriber's own rate and channel
//! count (mono), so targets and transcribers see exactly what they asked for. Both ends use
//! the pure-Rust `opus-pure` codec: no C library, the same build on every platform.
//!
//! The stream: a sequence of `[length: u16 LE][one Opus packet]`, mono, at the transcriber's
//! sample rate (8, 12, 16, 24 or 48 kHz), 20 ms per packet. A packet may be split across data
//! frames. **Credit on such a stream counts PCM bytes**, the bytes each packet decodes to (one
//! 20 ms frame), not the bytes on the wire: the window spends `frame_bytes` per packet, the hub
//! checks the decoded length against the target's credit, and `hub/voice/stop`'s `bytes` is the
//! PCM total, which the hub passes on unchanged. The last partial frame is padded with silence.

use opus_pure::{Application, OpusDecoder, OpusEncoder, RateControl, Signal};

/// Milliseconds of audio per packet.
pub const FRAME_MS: u32 = 20;
/// Target bitrate: wideband speech for a transcriber.
pub const BITRATE: i32 = 20_000;
/// The largest packet accepted on the wire.
pub const MAX_PACKET: usize = 1275;

/// Whether Opus can carry this format: mono at one of its sample rates.
pub fn supports(sample_rate: u32, channels: u16) -> bool {
    channels == 1 && matches!(sample_rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000)
}

/// Samples in one packet at `sample_rate`.
pub fn frame_samples(sample_rate: u32) -> usize {
    (sample_rate * FRAME_MS / 1000) as usize
}

/// Streaming encoder: `pcm16le` in, length-prefixed packets out.
pub struct Encoder {
    codec: OpusEncoder,
    frame: usize,
    packet: Vec<u8>,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("opus_stream::Encoder").field("frame", &self.frame).finish_non_exhaustive()
    }
}

impl Clone for Encoder {
    /// A fresh encoder for the same format (the codec state is not copied).
    fn clone(&self) -> Self {
        Self::new(self.codec.sample_rate().unsigned_abs()).expect("a format that already worked")
    }
}

impl Encoder {
    /// An encoder for mono at `sample_rate` ([`supports`]).
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        if !supports(sample_rate, 1) {
            return Err(format!("Opus cannot carry {sample_rate} Hz"));
        }
        let rate = i32::try_from(sample_rate).map_err(|e| e.to_string())?;
        let mut codec = OpusEncoder::new(rate, 1, Application::Voip).map_err(|e| e.to_string())?;
        codec.bitrate_bps = BITRATE;
        codec.rate_control = RateControl::Vbr;
        codec.signal_type = Some(Signal::Voice);
        codec.complexity = 5;
        Ok(Self { codec, frame: frame_samples(sample_rate), packet: vec![0; MAX_PACKET] })
    }

    /// PCM bytes in one packet's frame: the credit a packet costs.
    pub fn frame_bytes(&self) -> usize {
        self.frame * 2
    }

    /// Encodes one frame of `pcm16le` (shorter is padded with silence) and appends the
    /// length-prefixed packet to `out`.
    pub fn encode_frame(&mut self, pcm: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        let mut samples = vec![0i16; self.frame];
        for (s, b) in samples.iter_mut().zip(pcm.as_chunks::<2>().0) {
            *s = i16::from_le_bytes(*b);
        }
        let n = self.codec.encode_s16(&samples, self.frame, &mut self.packet).map_err(|e| e.to_string())?;
        let len = u16::try_from(n).map_err(|_| "an Opus packet too large".to_owned())?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&self.packet[..n]);
        Ok(())
    }
}

/// Streaming decoder: wire bytes in (split anywhere), `pcm16le` out.
pub struct Decoder {
    codec: OpusDecoder,
    /// The largest frame a packet may decode to (120 ms).
    max_frame: usize,
    buf: Vec<u8>,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("opus_stream::Decoder").field("buffered", &self.buf.len()).finish_non_exhaustive()
    }
}

impl Decoder {
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        if !supports(sample_rate, 1) {
            return Err(format!("Opus cannot carry {sample_rate} Hz"));
        }
        let rate = i32::try_from(sample_rate).map_err(|e| e.to_string())?;
        let codec = OpusDecoder::new(rate, 1).map_err(|e| e.to_string())?;
        Ok(Self { codec, max_frame: sample_rate as usize * 120 / 1000, buf: Vec::new() })
    }

    /// Decodes every whole packet received so far. An error (a packet that is not Opus, or
    /// longer than [`MAX_PACKET`]) ends the stream: what it says is for the user.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut at = 0;
        let mut pcm = vec![0i16; self.max_frame];
        while self.buf.len() - at >= 2 {
            let len = usize::from(u16::from_le_bytes([self.buf[at], self.buf[at + 1]]));
            if len == 0 || len > MAX_PACKET {
                return Err("the audio was not Opus as agreed".into());
            }
            if self.buf.len() - at - 2 < len {
                break;
            }
            let packet = &self.buf[at + 2..at + 2 + len];
            let n = self.codec.decode_s16(packet, self.max_frame, &mut pcm).map_err(|e| format!("the audio could not be decoded: {e}"))?;
            for s in &pcm[..n] {
                out.extend_from_slice(&s.to_le_bytes());
            }
            at += 2 + len;
        }
        self.buf.drain(..at);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voiced, speech-like signal at 16 kHz: a 140 Hz pulse train through two formants,
    /// with some noise.
    #[allow(clippy::cast_possible_truncation, reason = "a test signal inside the i16 range")]
    fn speech(samples: usize, rate: f64) -> Vec<u8> {
        let mut seed = 11u32;
        let (mut f1, mut f2) = ((0.0f64, 0.0f64), (0.0f64, 0.0f64));
        (0..samples)
            .flat_map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let pulse = if i % (rate as usize / 140) == 0 { 8000.0 } else { 0.0 };
                let x = pulse + f64::from((seed >> 22) as i32 - 512);
                let res = |state: &mut (f64, f64), hz: f64, x: f64| {
                    let r = 0.97;
                    let w = 2.0 * std::f64::consts::PI * hz / rate;
                    let y = x + 2.0 * r * w.cos() * state.0 - r * r * state.1;
                    *state = (y, state.0);
                    y
                };
                let y = res(&mut f1, 700.0, x) * 0.05 + res(&mut f2, 1800.0, x) * 0.03;
                (y.clamp(-30000.0, 30000.0) as i16).to_le_bytes()
            })
            .collect()
    }

    #[test]
    fn about_a_twelfth_of_the_bytes_split_anywhere_and_decoded_to_the_same_length() {
        for rate in [16_000u32, 24_000] {
            let pcm = speech(rate as usize * 2, f64::from(rate));
            let mut enc = Encoder::new(rate).unwrap();
            let frame = enc.frame_bytes();
            let mut wire = Vec::new();
            for chunk in pcm.chunks(frame) {
                enc.encode_frame(chunk, &mut wire).unwrap();
            }
            assert!(wire.len() * 10 < pcm.len(), "{rate} Hz: {} bytes on the wire for {} of PCM", wire.len(), pcm.len());
            let mut dec = Decoder::new(rate).unwrap();
            let mut back = Vec::new();
            for piece in wire.chunks(37) {
                back.extend(dec.push(piece).unwrap());
            }
            assert_eq!(back.len(), pcm.len(), "every packet decodes to its frame");
            let energy = |b: &[u8]| b.as_chunks::<2>().0.iter().map(|s| f64::from(i16::from_le_bytes(*s)).powi(2)).sum::<f64>();
            let ratio = energy(&back) / energy(&pcm);
            assert!((0.3..3.0).contains(&ratio), "{rate} Hz: the speech comes back at its level ({ratio:.2})");
        }
    }

    #[test]
    fn garbage_ends_the_stream_and_formats_opus_cannot_carry_are_refused() {
        let mut dec = Decoder::new(16_000).unwrap();
        assert!(dec.push(&[0, 0]).is_err());
        let mut dec = Decoder::new(16_000).unwrap();
        assert!(dec.push(&[0xff, 0xff]).is_err());
        assert!(!supports(44_100, 1) && !supports(16_000, 2) && supports(24_000, 1));
        assert!(Encoder::new(44_100).is_err());
    }
}
