//! IMA ADPCM for dictation audio on the attach link (P618, docs/plan/voice.md#audio-on-the-attach-link).
//!
//! A window on a phone sends its dictation to the hub over mobile data. 16-bit PCM costs
//! 32 KB/s at 16 kHz (48 KB/s at 24 kHz); on a weak uplink that is more than the link carries,
//! and the audio backs up behind itself. IMA ADPCM carries each sample in 4 bits — a quarter
//! of the bytes — and is cheap to code on both ends. The hub decodes it back to `pcm16le`
//! before it forwards the audio, so targets and transcribers see exactly what they asked for.
//!
//! The stream format: mono, no headers or blocks, two samples per byte, the earlier sample in
//! the low nibble. Both ends start from predictor 0 and step index 0 and carry their state
//! across data frames (the stream is ordered and lossless). An odd final sample is padded
//! with one more (a zero nibble), so `n` bytes always decode to exactly `4 n` PCM bytes.

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130,
    143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282,
    1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630,
    9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// PCM bytes per encoded byte.
pub const EXPANSION: u64 = 4;

#[derive(Clone, Copy, Debug, Default)]
struct State {
    predictor: i32,
    index: i32,
}

impl State {
    fn decode(&mut self, nibble: u8) -> i16 {
        let step = STEPS[self.index as usize];
        let mut diff = step >> 3;
        if nibble & 4 != 0 {
            diff += step;
        }
        if nibble & 2 != 0 {
            diff += step >> 1;
        }
        if nibble & 1 != 0 {
            diff += step >> 2;
        }
        if nibble & 8 != 0 {
            self.predictor -= diff;
        } else {
            self.predictor += diff;
        }
        self.predictor = self.predictor.clamp(-32768, 32767);
        self.index = (self.index + INDEX[usize::from(nibble & 7)]).clamp(0, 88);
        #[allow(clippy::cast_possible_truncation, reason = "clamped to the i16 range above")]
        let sample = self.predictor as i16;
        sample
    }

    fn encode(&mut self, sample: i16) -> u8 {
        let step = STEPS[self.index as usize];
        let mut diff = i32::from(sample) - self.predictor;
        let mut nibble = 0u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut s = step;
        if diff >= s {
            nibble |= 4;
            diff -= s;
        }
        s >>= 1;
        if diff >= s {
            nibble |= 2;
            diff -= s;
        }
        s >>= 1;
        if diff >= s {
            nibble |= 1;
        }
        // Track exactly what the decoder will reconstruct.
        self.decode(nibble);
        nibble
    }
}

/// Streaming encoder: whole `pcm16le` samples in, bytes out.
#[derive(Clone, Debug, Default)]
pub struct Encoder {
    state: State,
    /// The low nibble of a byte still waiting for its second sample.
    pending: Option<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Encodes `pcm` (an odd trailing byte is ignored).
    pub fn encode(&mut self, pcm: &[u8], out: &mut Vec<u8>) {
        for sample in pcm.as_chunks::<2>().0 {
            let nibble = self.state.encode(i16::from_le_bytes(*sample));
            match self.pending.take() {
                Some(low) => out.push(low | (nibble << 4)),
                None => self.pending = Some(nibble),
            }
        }
    }

    /// Whether a half byte waits for [`Encoder::finish`].
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The last half byte, padded, if one waits.
    pub fn finish(&mut self) -> Option<u8> {
        self.pending.take()
    }

    /// Bytes `samples` more samples (then [`Encoder::finish`]) produce.
    pub fn bytes_for(&self, samples: u64) -> u64 {
        (samples + u64::from(self.pending.is_some())).div_ceil(2)
    }
}

/// Streaming decoder: bytes in, `pcm16le` out (`4 n` bytes for `n`).
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    state: State,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn decode(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() * 4);
        for b in bytes {
            for nibble in [b & 0x0f, b >> 4] {
                out.extend_from_slice(&self.state.decode(nibble).to_le_bytes());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::cast_possible_truncation, reason = "a test signal well inside the i16 range")]
    fn speech(samples: usize) -> Vec<u8> {
        let mut seed = 7u32;
        (0..samples)
            .flat_map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let t = i as f64 / 16_000.0;
                let v = (t * 2.0 * std::f64::consts::PI * 220.0).sin() * 9000.0
                    + (t * 2.0 * std::f64::consts::PI * 1300.0).sin() * 3000.0
                    + f64::from((seed >> 20) as i32 - 2048);
                (v as i16).to_le_bytes()
            })
            .collect()
    }

    #[test]
    fn a_quarter_of_the_bytes_and_close_to_the_original_across_frame_boundaries() {
        let pcm = speech(16_000);
        let mut enc = Encoder::new();
        let mut wire = Vec::new();
        // Odd-sized frames: state and the half byte carry across them.
        for frame in pcm.chunks(2 * 333) {
            enc.encode(frame, &mut wire);
        }
        wire.extend(enc.finish());
        assert_eq!(wire.len(), pcm.len() / 4);
        let mut dec = Decoder::new();
        let back: Vec<u8> = wire.chunks(97).flat_map(|c| dec.decode(c)).collect();
        assert_eq!(back.len() as u64, wire.len() as u64 * EXPANSION);
        let (mut signal, mut noise) = (0f64, 0f64);
        for (a, b) in pcm.as_chunks::<2>().0.iter().zip(back.as_chunks::<2>().0).skip(200) {
            let a = f64::from(i16::from_le_bytes(*a));
            let b = f64::from(i16::from_le_bytes(*b));
            signal += a * a;
            noise += (a - b) * (a - b);
        }
        let snr = 10.0 * (signal / noise).log10();
        assert!(snr > 20.0, "SNR {snr:.1} dB");
    }

    #[test]
    fn an_odd_sample_count_is_padded_and_counted_beforehand() {
        let pcm = speech(5);
        let mut enc = Encoder::new();
        assert_eq!(enc.bytes_for(5), 3);
        let mut wire = Vec::new();
        enc.encode(&pcm, &mut wire);
        assert!(enc.has_pending());
        assert_eq!(enc.bytes_for(0), 1);
        wire.extend(enc.finish());
        assert_eq!(wire.len(), 3);
        assert_eq!(Decoder::new().decode(&wire).len(), 12);
    }
}
