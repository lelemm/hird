use super::*;
use crate::attach::HubAttach;
use hird_protocol::{
    StreamId,
    desktop_audio::{Codec, MAX_PACKET, Packet, stream_id},
};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, Weak, mpsc},
    time::{Duration, SystemTime},
};
use symphonia_codec_aac::AacDecoder;
use symphonia_core::{
    codecs::audio::{AudioCodecParameters, AudioDecoder, well_known::CODEC_ID_AAC},
    packet::PacketRef,
    units,
};

pub(super) struct Route {
    pub stream: StreamId,
    attach: Weak<Mutex<HubAttach>>,
    pub diagnostics: Arc<AtomicBool>,
    _listener: hird_hub::client::RealtimeListener,
    live: Arc<AtomicBool>,
}

impl Drop for Route {
    fn drop(&mut self) {
        self.live.store(false, Release);
    }
}

impl Route {
    pub(super) fn same_attach(&self, attach: &Arc<Mutex<HubAttach>>) -> bool {
        self.attach.ptr_eq(&Arc::downgrade(attach))
    }
    pub(super) fn start(
        stream: StreamId,
        attach: &Arc<Mutex<HubAttach>>,
        out: &Arc<Output>,
        telemetry: bool,
    ) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(6);
        let diagnostics = Arc::new(AtomicBool::new(telemetry));
        let live = Arc::new(AtomicBool::new(true));
        let output = out.clone();
        let listener = attach
            .lock()
            .ok()?
            .desktop_sound(stream_id(stream), move |data| {
                if !output.active() {
                    return;
                }
                if tx
                    .try_send(Incoming {
                        generation: output.generation.load(Acquire),
                        arrived: Instant::now(),
                        data: if data.len() > MAX_PACKET {
                            Vec::new()
                        } else {
                            data
                        },
                    })
                    .is_err()
                {
                    output.late.fetch_add(1, Relaxed);
                }
            })?;
        let worker = Worker {
            output: out.clone(),
            diagnostics: diagnostics.clone(),
            live: live.clone(),
        };
        std::thread::Builder::new()
            .name("hird-desktop-decode".into())
            .spawn(move || worker.run(rx))
            .ok()?;
        Some(Self {
            stream,
            attach: Arc::downgrade(attach),
            diagnostics,
            _listener: listener,
            live,
        })
    }
}

struct Incoming {
    generation: u32,
    arrived: Instant,
    data: Vec<u8>,
}

enum Decoder {
    Aac(Box<AacDecoder>),
    Opus(Box<opus_pure::OpusDecoder>),
}

// Windows supplies one raw AAC-LC access unit, or one ADTS frame. The
// negotiated layout is fixed, and a header cannot override it.
fn access_unit(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 2 || data.len() > 4096 {
        return None;
    }
    if data[0] != 255 || data[1] & 0xf0 != 0xf0 {
        return Some(data);
    }
    let h = data.first_chunk::<7>()?;
    let len = (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
    if h[1] & 6 != 0
        || h[2] >> 2 != 0x14
        || h[2] & 1 != 0
        || h[3] >> 6 != 2
        || h[6] & 3 != 0
        || len != data.len()
    {
        return None;
    }
    data.get(if h[1] & 1 == 0 { 9.. } else { 7.. })
        .filter(|p| !p.is_empty())
}

impl Decoder {
    fn new(codec: Codec) -> Option<Self> {
        Some(match codec {
            Codec::Aac => {
                let mut p = AudioCodecParameters::new();
                p.for_codec(CODEC_ID_AAC)
                    .with_extra_data(Box::new([0x12, 0x10]));
                Self::Aac(Box::new(AacDecoder::try_new(&p, &Default::default()).ok()?))
            }
            Codec::Opus => Self::Opus(Box::new(opus_pure::OpusDecoder::new(48000, 2).ok()?)),
        })
    }
    fn decode(&mut self, p: &Packet<'_>, pcm: &mut [i16]) -> Option<usize> {
        let frames = usize::from(p.frame_samples());
        let dst = pcm.get_mut(..frames * 2)?;
        match self {
            Self::Aac(aac) => {
                let unit = access_unit(p.payload)?;
                let packet = PacketRef::new(0, units::Timestamp::ZERO, units::Duration::ZERO, unit);
                let audio = aac.decode_ref(&packet).ok()?;
                if audio.spec().rate() != 44100
                    || audio.spec().channels().count() != 2
                    || audio.samples_interleaved() != dst.len()
                {
                    return None;
                }
                audio.copy_to_slice_interleaved(dst);
            }
            Self::Opus(opus) => {
                if opus.decode_s16(p.payload, frames, dst).ok()? != frames {
                    return None;
                }
            }
        }
        Some(frames * 2)
    }
}

#[derive(Default)]
struct Timing {
    previous: Option<(Instant, Duration)>,
    // The last 32 positive interarrival deviations (early packets count as zero).
    late_ms: [u8; 32],
    cursor: usize,
    stable: u32,
    floor: Option<i128>,
    rejected: u32,
}
impl Timing {
    fn accept(&mut self, p: &Packet<'_>, arrived: Instant, out: &Output) -> bool {
        let duration = Duration::from_secs_f64(
            f64::from(p.frame_samples()) / f64::from(p.codec.sample_rate()),
        );
        if let Some((last, period)) = self.previous.replace((arrived, duration)) {
            let gap = arrived.saturating_duration_since(last);
            if gap > Duration::from_millis(500) {
                self.late_ms.fill(0);
                self.cursor = 0;
                self.floor = None;
                self.stable = 0;
                out.target_ms.store(30, Relaxed);
            } else {
                // A burst produces both late packets and nearly simultaneous arrivals.
                // Only the former need more buffering. Use the nearest-rank 90th
                // percentile, so a single stalled read cannot pin the queue at 80 ms.
                self.late_ms[self.cursor] = gap.saturating_sub(period).as_millis().min(60) as u8;
                self.cursor = (self.cursor + 1) % self.late_ms.len();
                let mut recent = self.late_ms;
                let desired = 20 + u32::from(*recent.select_nth_unstable(28).1);
                let target = out.target_ms.load(Relaxed);
                if desired > target {
                    out.target_ms.store(desired, Relaxed);
                    self.stable = 0;
                } else if desired < target {
                    self.stable += 1;
                    if self.stable >= 10 {
                        out.target_ms.store(target - 1, Relaxed);
                        self.stable = 0;
                    }
                }
            }
        }
        // Subtract the best observed transit time. Epochs need not agree.
        // Slowly age the minimum to tolerate clock drift. A new burst
        // starts a new estimate, including after sleep or a route change.
        if p.sent_us != 0 {
            let transit =
                i128::from(unix_us().saturating_sub(arrived.elapsed().as_micros() as u64))
                    - i128::from(p.sent_us);
            let floor = self.floor.get_or_insert(transit);
            *floor = transit.min(*floor + 10);
            if transit - *floor > 80_000 {
                // Re-learn sustained path changes and wall-clock steps.
                self.rejected += 1;
                if self.rejected < 8 {
                    return false;
                }
                *floor = transit;
            }
            self.rejected = 0;
        }
        arrived.elapsed() <= Duration::from_millis(80)
    }
}

fn unix_us() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

struct Sample {
    pos: u64,
    sequence: u32,
    received: u64,
    dispatched: u64,
    encoded: u64,
    sent: u64,
    arrival: u64,
    decoded: u64,
    decode_us: u64,
    bytes: usize,
    target: u32,
    buffered: u64,
}

struct Worker {
    output: Arc<Output>,
    live: Arc<AtomicBool>,
    diagnostics: Arc<AtomicBool>,
}

impl Worker {
    fn run(&self, rx: mpsc::Receiver<Incoming>) {
        let out = &self.output;
        let mut codec = None;
        let mut decoder = None;
        let mut generation = 0;
        let mut timing = Timing::default();
        let mut pcm = [0i16; 5760];
        let mut pending = VecDeque::<Sample>::new();
        let mut errors = 0_u64;
        let mut last = None;
        let mut missing = 0_u64;
        while self.live.load(Acquire) {
            let next = if pending.is_empty() {
                rx.recv().ok()
            } else {
                match rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(v) => Some(v),
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.report(&mut pending, errors, missing);
                        continue;
                    }
                }
            };
            let Some(item) = next else { break };
            self.report(&mut pending, errors, missing);
            let Some(p) = Packet::decode(&item.data) else {
                out.reset(item.generation);
                decoder = None;
                pending.clear();
                errors += 1;
                continue;
            };
            if item.generation != out.generation.load(Acquire) || !out.active() {
                continue;
            }
            if codec.is_some_and(|c| c != p.codec) {
                out.reset(item.generation);
                errors += 1;
                decoder = None;
                pending.clear();
                continue;
            }
            if generation != item.generation {
                generation = item.generation;
                codec = Some(p.codec);
                decoder = None;
                timing = Timing::default();
                last = None;
            }
            if let Some(previous) = last.replace(p.sequence) {
                let gap = p.sequence.wrapping_sub(previous).wrapping_sub(1);
                if gap != 0 {
                    missing += u64::from(gap.min(1_000_000));
                    out.reset(item.generation);
                    decoder = None;
                    pending.clear();
                    errors += 1;
                    continue;
                }
            }
            if !timing.accept(&p, item.arrived, out) {
                out.late.fetch_add(1, Relaxed);
                decoder = None;
                continue;
            }
            let decode_start = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| {
                if decoder.is_none() {
                    decoder = Decoder::new(p.codec);
                }
                decoder.as_mut()?.decode(&p, &mut pcm)
            }));
            let Ok(Some(n)) = result else {
                out.reset(item.generation);
                decoder = None;
                pending.clear();
                errors += 1;
                continue;
            };
            let rate = p.codec.sample_rate();
            // Only decoder threads take this guard. An old worker can still
            // finish decoding while its replacement is being started.
            let Ok(_guard) = out.producer.lock() else {
                break;
            };
            if !self.live.load(Acquire) {
                break;
            }
            let Some(pos) = out.push(generation, &pcm[..n], rate) else {
                continue;
            };
            if self.diagnostics.load(Acquire) {
                let now = unix_us();
                pending.push_back(Sample {
                    pos,
                    sequence: p.sequence,
                    received: p.received_us,
                    dispatched: p.dispatched_us,
                    encoded: p.encoded_us,
                    sent: p.sent_us,
                    arrival: now.saturating_sub(item.arrived.elapsed().as_micros() as u64),
                    decoded: now,
                    decode_us: decode_start.elapsed().as_micros() as u64,
                    bytes: item.data.len(),
                    target: out.target_ms.load(Relaxed),
                    buffered: out.buffered() * 1000 / u64::from(rate),
                });
                if pending.len() > 64 {
                    pending.pop_front();
                }
            }
        }
    }

    fn report(&self, q: &mut VecDeque<Sample>, errors: u64, missing: u64) {
        if !self.diagnostics.load(Acquire) || !self.output.active() {
            q.clear();
            return;
        }
        let out = &self.output;
        let read = out.read.load(Acquire);
        while q.front().is_some_and(|s| s.pos < read) {
            let Some(s) = q.pop_front() else { break };
            let tick = out.first_write[s.pos as usize & MASK].load(Relaxed);
            if tick == 0 || read - s.pos > CAPACITY as u64 {
                continue;
            }
            let write = unix_us()
                .saturating_sub((out.clock.elapsed().as_micros() as u64).saturating_sub(tick - 1));
            out.report(format!(
                "desktop_audio seq={} hub={} dispatched={} encoded={} sent={} arrival={} decoded={} decode_us={} write={} bytes={} target={} buffered={} missing={} late={} underruns={} dropped_samples={} corrected_samples={} channels={} device={} errors={}",
                s.sequence,
                s.received,
                s.dispatched,
                s.encoded,
                s.sent,
                s.arrival,
                s.decoded,
                s.decode_us,
                write,
                s.bytes,
                s.target,
                s.buffered,
                missing,
                out.late.load(Relaxed),
                out.underruns.load(Relaxed),
                out.drops.load(Relaxed),
                out.drift.load(Relaxed) / UNIT,
                out.device_channels.load(Relaxed),
                match out.device_path.load(Relaxed) {
                    1 => "AAudio",
                    2 => "AudioTrack",
                    _ => "cpal",
                },
                errors
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Fourth ADTS frame of a synthetic 997 Hz tone generated by ffmpeg at
    // 44.1 kHz stereo, AAC-LC, 96 kbit/s. No session audio is retained.
    const TONE: &[u8] = include_bytes!("test-tone.aac");
    fn packet(payload: &[u8]) -> Packet<'_> {
        Packet {
            codec: Codec::Aac,
            sequence: 0,
            timestamp: 0,
            received_us: 0,
            dispatched_us: 0,
            encoded_us: 0,
            sent_us: 0,
            payload,
        }
    }

    #[test]
    fn raw_and_adts_decode_the_same_tone() {
        let decode = |bytes: &[u8]| {
            let mut d = Decoder::new(Codec::Aac).unwrap();
            let mut samples = [0i16; 2048];
            assert_eq!(d.decode(&packet(bytes), &mut samples), Some(2048));
            assert!(samples.iter().any(|s| s.unsigned_abs() > 100));
            samples
        };
        assert_eq!(decode(TONE), decode(&TONE[7..]));
    }

    #[test]
    fn malformed_frames_are_bounded_and_do_not_panic() {
        let mut wrong_profile = TONE.to_vec();
        wrong_profile[2] ^= 0x40;
        let mut damaged = TONE.to_vec();
        damaged[9] ^= 8;
        let oversized = [0u8; 4097];
        let cases: [&[u8]; 8] = [
            &[],
            &[0xff],
            &TONE[..5],
            &TONE[..TONE.len() - 1],
            &wrong_profile,
            &oversized,
            &damaged,
            &TONE[7..14],
        ];
        for (i, payload) in cases.into_iter().enumerate() {
            let decoded = catch_unwind(|| {
                Decoder::new(Codec::Aac)
                    .unwrap()
                    .decode(&packet(payload), &mut [0; 2048])
            })
            .expect("invalid audio must not unwind");
            if i < 6 {
                assert_eq!(decoded, None);
            }
        }
    }

    #[test]
    fn reset_discards_broken_frame_then_decodes_the_next() {
        let out = Arc::new(Output::default());
        out.enabled.store(true, Release);
        out.set_focus(true);
        let worker = Worker {
            output: out.clone(),
            live: Arc::new(AtomicBool::new(true)),
            diagnostics: Arc::new(AtomicBool::new(false)),
        };
        let run = |frames: &[(u32, u32, &[u8])]| {
            let (tx, rx) = mpsc::channel();
            for &(generation, sequence, payload) in frames {
                let mut p = packet(payload);
                p.sequence = sequence;
                tx.send(Incoming {
                    generation,
                    arrived: Instant::now(),
                    data: p.encode().unwrap(),
                })
                .unwrap();
            }
            drop(tx);
            worker.run(rx);
        };
        run(&[(1, 0, TONE), (1, 1, &TONE[..5]), (2, 2, TONE)]);
        assert_eq!(out.resets.load(Relaxed), 1);
        assert_eq!(out.buffered(), 1024);
        run(&[(2, 9, TONE), (2, 11, TONE), (3, 12, TONE)]);
        assert_eq!(out.resets.load(Relaxed), 2);
        assert_eq!(out.buffered(), 1024);
        assert!(!out.failed());
    }

    #[test]
    fn isolated_stalls_do_not_pin_the_target_and_sustained_delay_decays() {
        let out = Output::default();
        let mut timing = Timing::default();
        let mut p = packet(TONE);
        let mut now = Instant::now();
        let mut feed = |gap| {
            now += Duration::from_millis(gap);
            p.sent_us = unix_us();
            assert!(timing.accept(&p, now, &out));
        };
        feed(23);
        for _ in 0..3 {
            feed(105);
            feed(0);
        }
        assert_eq!(out.target_ms.load(Relaxed), 30);
        feed(105);
        assert_eq!(out.target_ms.load(Relaxed), 80);
        for _ in 0..650 {
            feed(23);
        }
        assert_eq!(out.target_ms.load(Relaxed), 20);
    }

    #[test]
    fn jitter_target_is_bounded_and_clock_steps_recover() {
        let out = Output::default();
        let mut timing = Timing::default();
        let mut p = packet(TONE);
        p.sent_us = unix_us();
        let now = Instant::now();
        assert!(timing.accept(&p, now, &out));
        assert_eq!(out.target_ms.load(Relaxed), 30);
        p.sent_us -= 3_000_000;
        for i in 1..=8 {
            let stamp = now + Duration::from_millis(i * 100);
            assert_eq!(timing.accept(&p, stamp, &out), i == 8);
            assert!((20..=80).contains(&out.target_ms.load(Relaxed)));
        }
        assert!(out.target_ms.load(Relaxed) > 30);
        assert!(timing.accept(&p, now + Duration::from_secs(2), &out));
        assert_eq!(out.target_ms.load(Relaxed), 30);
    }

    #[test]
    fn left_and_right_survive_rate_and_clock_correction_until_the_device() {
        for rate in [44100, 48000] {
            for device_rate in [44100, 48000] {
                for side in 0..2 {
                    for channels in [1_u16, 2, 6] {
                        let out = Output::default();
                        out.enabled.store(true, Release);
                        out.set_focus(true);
                        let mut block = [0i16; 1920];
                        for frame in block.chunks_exact_mut(2) {
                            frame[side] = 16000;
                        }
                        for _ in 0..3 {
                            out.push(1, &block, rate).unwrap();
                        }
                        let mut period = vec![0; 480 * usize::from(channels)];
                        out.render(&mut period, device_rate, channels);
                        for sample in period.chunks_exact(usize::from(channels)) {
                            if channels == 1 {
                                assert_eq!(sample, &[8000]);
                            } else {
                                assert_eq!(sample[side], 16000);
                                assert_eq!(sample[1 - side], 0);
                                assert!(sample[2..].iter().all(|x| *x == 0));
                            }
                        }
                        assert!(out.drift.load(Relaxed) > 0);
                    }
                }
            }
        }
    }

    #[test]
    fn opus_fallback_keeps_the_active_side() {
        for side in 0..2 {
            let mut encoder = hird_protocol::desktop_audio::Encoder::new().unwrap();
            let mut decoder = Decoder::new(Codec::Opus).unwrap();
            let mut source = [0; 1920];
            let mut decoded = [0; 1920];
            for (i, pair) in source.chunks_exact_mut(2).enumerate() {
                pair[side] = (16000.0 * (std::f64::consts::TAU * i as f64 / 48.0).sin()) as i16;
            }
            for _ in 0..4 {
                let data = encoder.encode(&source).unwrap();
                let p = Packet {
                    codec: Codec::Opus,
                    ..packet(data)
                };
                assert_eq!(decoder.decode(&p, &mut decoded), Some(1920));
            }
            let energy = |channel: usize| {
                decoded
                    .chunks_exact(2)
                    .map(|x| i64::from(x[channel]).pow(2))
                    .sum::<i64>()
            };
            assert!(energy(side) > 100 * energy(1 - side));
        }
    }

    #[test]
    fn repeated_errors_suspend_only_the_affected_output() {
        let out = Output::default();
        out.enabled.store(true, Release);
        out.set_focus(true);
        for _ in 0..5 {
            out.device_failure();
            assert!(out.active());
        }
        out.device_failure();
        assert!(out.failed());
        assert!(!out.active());
    }

    #[test]
    fn three_aac_units_fit_at_the_lowest_target() {
        let out = Output::default();
        out.enabled.store(true, Release);
        out.set_focus(true);
        out.target_ms.store(20, Relaxed);
        let generation = out.generation.load(Acquire);
        for _ in 0..3 {
            out.push(generation, &[42; 2048], 44100).unwrap();
        }
        assert_eq!(out.buffered(), 3072);
        assert_eq!(out.drops.load(Relaxed), 0);
    }

    #[test]
    fn pause_and_overflow_never_replay_a_stale_block() {
        let out = Output::default();
        out.enabled.store(true, Release);
        out.set_focus(true);
        let old = out.generation.load(Acquire);
        let mut period = [0; 480];
        for _ in 0..11 {
            out.push(old, &[123; 1920], 48000);
        }
        assert!(out.buffered() <= 3840);
        assert!(out.drops.load(Relaxed) > 0);
        out.render(&mut period, 48000, 2);
        assert!(period.contains(&123));
        out.set_focus(false);
        out.set_focus(true);
        assert!(out.push(old, &[123; 1920], 48000).is_none());
        out.render(&mut period, 48000, 2);
        assert!(period.iter().all(|s| *s == 0));
    }

    #[test]
    #[ignore = "on-demand real-time playout and device drift replay"]
    fn playback_stability() {
        let seconds = std::env::var("HIRD_AUDIO_SECONDS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1800);
        let out = Output::default();
        out.enabled.store(true, Release);
        out.set_focus(true);
        out.trace.store(true, Relaxed);
        let start = Instant::now();
        let mut decoder = Decoder::new(Codec::Aac).unwrap();
        let mut pcm = [0; 2048];
        let mut period = [0; 480];
        let mut timings = Timing::default();
        let mut frames = 0u64;
        let mut periods = 0u64;
        let mut next = start;
        let mut device = start;
        let mut samples = Vec::new();
        let mut delays = Vec::<Vec<u64>>::new();
        while start.elapsed().as_secs() < seconds {
            std::thread::sleep(next.min(device).saturating_duration_since(Instant::now()));
            if next <= device {
                let pkt = packet(TONE);
                let entered = Instant::now();
                assert_eq!(decoder.decode(&pkt, &mut pcm), Some(2048));
                if timings.accept(&pkt, entered, &out)
                    && let Some(pos) = out.push(1, &pcm, 44100)
                {
                    samples.push((pos, entered));
                }
                frames += 1;
                // Bounded deterministic jitter and 100 ppm device clock offset.
                next = start
                    + Duration::from_micros(
                        frames * 1024 * 1_000_000 / 44100 + (frames * 137) % 3000,
                    );
            } else {
                out.render(&mut period, 48000, 2);
                periods += 1;
                device = start + Duration::from_nanos(periods * 5_000_500);
                samples.retain(|(pos, entered)| {
                    if *pos >= out.read.load(Acquire) {
                        return true;
                    }
                    if out.first_write[*pos as usize & MASK].load(Relaxed) != 0 {
                        let minute = (entered.duration_since(start).as_secs() / 60) as usize;
                        if delays.len() <= minute {
                            delays.resize_with(minute + 1, Vec::new);
                        }
                        delays[minute].push(entered.elapsed().as_micros() as u64);
                    }
                    false
                });
            }
        }
        let mut results = Vec::new();
        for (i, minute) in delays.iter_mut().enumerate() {
            minute.sort_unstable();
            let q = [50, 95, 99].map(|p| minute[minute.len() * p / 100]);
            eprintln!("minute={} frames={} playback_us={q:?}", i + 1, minute.len());
            results.push(q);
        }
        eprintln!(
            "frames={frames} dropped={} underruns={} drift={} channels={} target={}",
            out.drops.load(Relaxed),
            out.underruns.load(Relaxed),
            out.drift.load(Relaxed) / UNIT,
            out.device_channels.load(Relaxed),
            out.target_ms.load(Relaxed)
        );
        if std::env::var_os("CI").is_none() {
            assert!(results.iter().all(|q| q[1] <= 80_000));
            assert!(results[0][1].abs_diff(results.last().unwrap()[1]) <= 60_000);
        }
    }
}
