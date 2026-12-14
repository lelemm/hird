//! Desktop sound enters on the attach reader and is decoded on one worker.
//! The device sees only a preallocated ring of packed stereo samples.
use std::{
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU32, AtomicU64,
            Ordering::{AcqRel, Acquire, Relaxed, Release},
        },
    },
    time::Instant,
};
#[cfg(feature = "hub")]
mod decode;

const CAPACITY: usize = 8192;
const MASK: usize = CAPACITY - 1;
const UNIT: u64 = 1 << 20;

/// One controller's audio endpoint. The device is the only consumer.
/// The producer publishes a block with a release store after writing it.
/// Each slot includes the generation, so invalidation cannot put stale
/// samples back on the device, even across a quick mute and unmute.
pub struct Output {
    failures: std::sync::Mutex<Failures>,
    failed: AtomicBool,
    resets: AtomicU64,
    producer: std::sync::Mutex<()>,
    samples: Box<[AtomicU64]>,
    generation: AtomicU32,
    enabled: AtomicBool,
    focus: AtomicBool,
    rate: AtomicU32,
    device_channels: AtomicU32,
    device_path: AtomicU32,
    read: AtomicU64,
    write: AtomicU64,
    phase: AtomicU64,
    target_ms: AtomicU32,
    playing: AtomicBool,
    underruns: AtomicU64,
    drops: AtomicU64,
    drift: AtomicU64,
    late: AtomicU64,
    trace: AtomicBool,
    reporter: std::sync::OnceLock<fn(&str)>,
    last_push_us: AtomicU64,
    first_write: Box<[AtomicU64]>,
    clock: Instant,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Desktop audio output")
    }
}
impl Default for Output {
    fn default() -> Self {
        Self {
            failures: Default::default(),
            failed: AtomicBool::new(false),
            resets: AtomicU64::new(0),
            producer: Default::default(),
            samples: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            trace: AtomicBool::new(false),
            reporter: Default::default(),
            last_push_us: AtomicU64::new(0),
            first_write: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            generation: AtomicU32::new(1),
            enabled: AtomicBool::new(false),
            focus: AtomicBool::new(false),
            rate: AtomicU32::new(48000),
            device_channels: AtomicU32::new(0),
            device_path: AtomicU32::new(0),
            read: AtomicU64::new(0),
            write: AtomicU64::new(0),
            phase: AtomicU64::new(0),
            target_ms: AtomicU32::new(30),
            playing: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            drops: AtomicU64::new(0),
            drift: AtomicU64::new(0),
            late: AtomicU64::new(0),
            clock: Instant::now(),
        }
    }
}

#[derive(Default)]
struct Failures {
    recent: std::collections::VecDeque<Instant>,
    wake: Option<egui::Context>,
}

impl Output {
    /// Numeric telemetry sink for devices without a standard error stream.
    /// Only the worker calls it, and only while diagnostics are enabled.
    pub fn set_diagnostic_writer(&self, writer: fn(&str)) {
        let _ = self.reporter.set(writer);
    }

    fn report(&self, line: String) {
        if !self.trace.load(Relaxed) {
            return;
        }
        if let Some(write) = self.reporter.get() {
            write(&line);
        } else {
            eprintln!("{line}");
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Acquire)
    }

    // Called by the decoder and device manager only, never the callback.
    pub(crate) fn reset(&self, generation: u32) {
        let Ok(mut failures) = self.failures.lock() else {
            return;
        };
        if generation != self.generation.load(Acquire) || !self.active() {
            return;
        }
        self.flush();
        let now = Instant::now();
        failures
            .recent
            .retain(|t| now.duration_since(*t).as_secs() < 5);
        failures.recent.push_back(now);
        let count = self.resets.fetch_add(1, Relaxed) + 1;
        if self.trace.load(Relaxed) {
            self.report(format!("desktop_audio resets={count}"));
        }
        if failures.recent.len() > 5 {
            self.failed.store(true, Release);
            if let Some(ctx) = &failures.wake {
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn device_failure(&self) {
        self.reset(self.generation.load(Acquire));
    }

    /// The Android worker reports its granted output path outside the callback.
    pub fn android_device(&self, low_latency: bool) {
        self.device_path.store(if low_latency { 1 } else { 2 }, Relaxed);
    }

    pub fn active(&self) -> bool {
        self.enabled.load(Acquire) && self.focus.load(Acquire) && !self.failed()
    }

    pub fn set_focus(&self, focused: bool) {
        if !focused {
            self.focus.store(false, Release);
            self.flush();
        } else {
            self.focus.store(true, Release);
        }
    }

    fn flush(&self) {
        self.generation.fetch_add(1, AcqRel);
        self.read.fetch_max(self.write.load(Acquire), AcqRel);
        self.playing.store(false, Release);
        self.phase.store(0, Relaxed);
        self.target_ms.store(30, Relaxed);
    }

    fn buffered(&self) -> u64 {
        self.write
            .load(Acquire)
            .saturating_sub(self.read.load(Acquire))
    }

    /// Single producer, never the device. Keep a finite horizon even if the
    /// output device fails or its callback stops.
    fn push(&self, generation: u32, samples: &[i16], rate: u32) -> Option<u64> {
        if samples.is_empty()
            || samples.len() > 5760
            || !self.active()
            || generation != self.generation.load(Acquire)
        {
            return None;
        }
        let pos = self.write.load(Relaxed);
        let frames = (samples.len() / 2) as u64;
        let buffered = self.buffered();
        let target = u64::from(self.target_ms.load(Relaxed)) * u64::from(rate) / 1000;
        // Windows can deliver three 23 ms AAC blocks almost together.
        // Leave room for the two following blocks and trim back to the
        // target *before* appending, keeping enough to survive the next gap.
        if self.rate.swap(rate, AcqRel) != rate || buffered + frames > target + u64::from(rate) / 20
        {
            let keep = if self.playing.load(Acquire) {
                target
            } else {
                0
            };
            self.read.fetch_max(pos.saturating_sub(keep), AcqRel);
            self.drops.fetch_add(buffered.saturating_sub(keep), Relaxed);
        }
        for (i, pair) in samples.chunks_exact(2).enumerate() {
            let slot = (pos as usize + i) & MASK;
            let packed = u64::from(generation) << 32
                | u64::from(pair[0] as u16)
                | (u64::from(pair[1] as u16) << 16);
            self.samples[slot].store(packed, Relaxed);
        }
        self.first_write[pos as usize & MASK].store(0, Relaxed);
        self.last_push_us
            .store(self.clock.elapsed().as_micros() as u64, Relaxed);
        self.write.store(pos + frames, Release);
        Some(pos)
    }

    fn sample(&self, pos: u64, generation: u32) -> (i16, i16) {
        let packed = self.samples[pos as usize & MASK].load(Relaxed);
        if packed >> 32 != u64::from(generation) {
            return (0, 0);
        }
        (packed as i16, (packed >> 16) as i16)
    }

    /// Fill a device period. No locks, allocations, logging, or decoder calls.
    pub fn render(&self, samples: &mut [i16], rate: u32, channels: u16) {
        samples.fill(0);
        if !self.active() || channels == 0 || rate == 0 {
            return;
        }
        self.device_channels.store(u32::from(channels), Relaxed);
        let generation = self.generation.load(Acquire);
        let end = self.write.load(Acquire);
        let start = self.read.load(Acquire);
        let available = end.saturating_sub(start);
        let input = u64::from(self.rate.load(Relaxed));
        let target = input * u64::from(self.target_ms.load(Relaxed)) / 1000;
        if available == 0 && !self.playing.load(Relaxed) {
            return;
        }
        let time = self.clock.elapsed().as_micros() as u64 + 1;
        let idle = time.saturating_sub(self.last_push_us.load(Relaxed));
        // A stopped output device must never replay the tail after recovery.
        if idle > 120_000 {
            self.read.fetch_max(end, Release);
            self.drops.fetch_add(available, Relaxed);
            self.playing.store(false, Release);
            return;
        }
        if !self.playing.load(Relaxed) {
            if available < target && idle < u64::from(self.target_ms.load(Relaxed)) * 1000 {
                return;
            }
            self.playing.store(true, Release);
        }
        // Nudge the ratio by up to 0.5% to follow an independent device clock.
        let nominal = UNIT * input / u64::from(rate);
        let step = if available > target + input / 60 {
            nominal + nominal / 200
        } else if available < target.saturating_sub(input / 200) {
            nominal - nominal / 200
        } else {
            nominal
        };
        let mut phase = self.phase.load(Relaxed);
        let mut pos = start;
        let trace = self.trace.load(Relaxed);
        for frame in samples.chunks_exact_mut(usize::from(channels)) {
            if pos >= end {
                self.playing.store(false, Release);
                self.underruns.fetch_add(1, Relaxed);
                phase = 0;
                break;
            }
            let a = self.sample(pos, generation);
            let b = self.sample((pos + 1).min(end - 1), generation);
            let mix = |a: i16, b: i16| {
                ((i64::from(a) * (UNIT - phase) as i64 + i64::from(b) * phase as i64) / UNIT as i64)
                    as i16
            };
            let (l, r) = (mix(a.0, b.0), mix(a.1, b.1));
            if frame.len() == 1 {
                frame[0] = ((i32::from(l) + i32::from(r)) / 2) as i16;
            } else {
                frame[0] = l;
                frame[1] = r;
            }
            phase += step;
            let next = (pos + phase / UNIT).min(end);
            if trace {
                for n in pos..next {
                    self.first_write[n as usize & MASK].store(time, Relaxed);
                }
            }
            pos = next;
            phase %= UNIT;
        }
        self.phase.store(phase, Relaxed);
        if step != nominal {
            self.drift.fetch_add(
                step.abs_diff(nominal) * (samples.len() / usize::from(channels)) as u64,
                Relaxed,
            );
        }
        self.read.fetch_max(pos, Release);
        if self.generation.load(Acquire) != generation || !self.active() {
            samples.fill(0);
        }
    }
}

#[derive(Default)]
pub(crate) struct Playback {
    pub(crate) output: Arc<Output>,
    device: Option<crate::desktop_output::Handle>,
    #[cfg(feature = "hub")]
    route: Option<decode::Route>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.output.enabled.store(false, Release);
        self.output.flush();
    }
}

impl crate::app::HirdApp {
    pub(crate) fn retry_desktop_audio(&mut self) {
        #[cfg(feature = "hub")]
        {
            self.desktop_audio.route = None;
            self.desktop_audio.device = None;
            self.client.desktop_mute(false);
        }
    }

    pub(crate) fn sync_desktop_audio(&mut self, native: bool) {
        #[cfg(feature = "hub")]
        {
            if self.desktop_audio.output.failed()
                && self.desktop_audio.route.is_some()
                && self.client.desktops.audio.is_some_and(|a| !a.muted)
            {
                self.client.desktop_pause_audio();
            }
            // A Teams call's audio on this device takes precedence; playback resumes after it.
            let teams = self.client.teams_audio_active();
            let d = &self.client.desktops;
            let stream = d.stream.filter(|_| {
                !teams
                    && d.audio.is_some_and(|a| !a.muted && !a.active_remote)
                    && d.current()
                        .is_some_and(|e| e.state == hird_protocol::attach::DesktopState::Connected)
                    && d.error.is_none()
                    && !self.client.state.hub.reconnecting
            });
            let playback = &mut self.desktop_audio;
            let telemetry = self.client.state.hub.diagnostic_telemetry == Some(true);
            playback.output.trace.store(telemetry, Relaxed);
            if let Some(route) = &playback.route {
                route.diagnostics.store(telemetry, Release);
                if Some(route.stream) == stream
                    && self
                        .hub
                        .as_ref()
                        .is_some_and(|hub| route.same_attach(&hub.attach))
                {
                    return;
                }
            } else if stream.is_none() {
                if d.stream.is_none() {
                    playback.output.failed.store(false, Release);
                }
                return;
            }
            playback.output.enabled.store(false, Release);
            playback.route = None;
            playback.output.flush();
            let (Some(stream), Some(hub)) = (stream, self.hub.as_ref()) else {
                playback.device = None;
                return;
            };
            if let Ok(mut failures) = playback.output.failures.lock() {
                failures.recent.clear();
                failures.wake = Some(self.ctx.clone());
                playback.output.failed.store(false, Release);
            }
            if native {
                playback.output.set_focus(true);
                if playback.device.is_none() {
                    playback.device = crate::desktop_output::start(playback.output.clone());
                }
            }
            playback.route = decode::Route::start(stream, &hub.attach, &playback.output, telemetry);
            playback
                .output
                .enabled
                .store(playback.route.is_some(), Release);
        }
        #[cfg(not(feature = "hub"))]
        let _ = native;
    }
}
