//! Desktop playback has its own default output stream. The OS mixes it with agent
//! calls where supported. We never pause a call, take over its device or send
//! desktop samples to the call. A busy device leaves desktop playback silent.

use crate::desktop_audio::Output;
use std::sync::Arc;

#[cfg(not(all(feature = "desktop", any(windows, target_os = "linux"))))]
pub(crate) struct Handle;

#[cfg(not(all(feature = "desktop", any(windows, target_os = "linux"))))]
pub(crate) fn start(_: Arc<Output>) -> Option<Handle> {
    None
}

#[cfg(all(feature = "desktop", any(windows, target_os = "linux")))]
pub(crate) use device::{Handle, start};

#[cfg(all(feature = "desktop", any(windows, target_os = "linux")))]
mod device {
    use super::{Arc, Output};
    use cpal::{
        BufferSize, FromSample, SampleFormat, SizedSample, Stream, SupportedBufferSize,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    };
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::Duration,
    };

    struct Playback {
        output: Arc<Output>,
        quit: AtomicBool,
    }

    pub(crate) struct Handle {
        playback: Arc<Playback>,
        worker: thread::Thread,
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            self.playback.quit.store(true, Ordering::Release);
            self.worker.unpark();
        }
    }

    pub(crate) fn start(output: Arc<Output>) -> Option<Handle> {
        let playback = Arc::new(Playback {
            output,
            quit: AtomicBool::new(false),
        });
        let owner = playback.clone();
        let worker = thread::Builder::new()
            .name("hird-desktop-output".into())
            .spawn(move || run(&owner))
            .ok()?;
        Some(Handle {
            playback,
            worker: worker.thread().clone(),
        })
    }

    impl Playback {
        fn active(&self) -> bool {
            !self.quit.load(Ordering::Acquire) && self.output.active()
        }
    }

    fn run(playback: &Arc<Playback>) {
        let poll = Duration::from_millis(20);
        let retry = Duration::from_millis(500);
        while !playback.quit.load(Ordering::Acquire) {
            if !playback.active() {
                thread::park_timeout(poll);
                continue;
            }
            let failed = Arc::new(AtomicBool::new(false));
            let Some(stream) = open(playback, &failed) else {
                if !playback.quit.load(Ordering::Acquire) {
                    playback.output.device_failure();
                }
                thread::park_timeout(retry);
                continue;
            };
            while playback.active() && !failed.load(Ordering::Relaxed) {
                thread::park_timeout(poll);
            }
            // Stream destruction can join a driver thread. Keep it here.
            drop(stream);
            if failed.load(Ordering::Relaxed) {
                if !playback.quit.load(Ordering::Acquire) {
                    playback.output.device_failure();
                }
                thread::park_timeout(retry);
            }
        }
    }

    fn open(playback: &Arc<Playback>, failed: &Arc<AtomicBool>) -> Option<Stream> {
        let device = cpal::default_host().default_output_device()?;
        let mut supported = device.default_output_config().ok()?;
        // Prefer stereo even if a headset currently defaults to mono.
        if supported.channels() == 1
            && let Ok(mut formats) = device.supported_output_configs()
            && let Some(stereo) = formats.find(|f| f.channels() == 2)
        {
            let rate = 48_000.clamp(stereo.min_sample_rate(), stereo.max_sample_rate());
            supported = stereo.with_sample_rate(rate);
        }
        let mut config = supported.config();
        if config.channels == 0 || config.sample_rate == 0 {
            return None;
        }
        // Ask for a 10 ms callback. Some drivers only accept their own default.
        let frames = (config.sample_rate / 100).max(1);
        if let SupportedBufferSize::Range { min, max } = *supported.buffer_size()
            && min <= max
        {
            config.buffer_size = BufferSize::Fixed(frames.clamp(min, max));
        }
        let build = |config: &cpal::StreamConfig| {
            macro_rules! stream {
                ($ty:ty) => {{
                    let error = failed.clone();
                    device
                        .build_output_stream(
                            config,
                            callback::<$ty>(playback.clone(), config.sample_rate, config.channels),
                            move |err| {
                                // CPAL recovers ALSA underruns in place.
                                if !matches!(err, cpal::StreamError::BufferUnderrun) {
                                    error.store(true, Ordering::Relaxed);
                                }
                            },
                            None,
                        )
                        .ok()
                }};
            }
            match supported.sample_format() {
                SampleFormat::F32 => stream!(f32),
                SampleFormat::F64 => stream!(f64),
                SampleFormat::I8 => stream!(i8),
                SampleFormat::I16 => stream!(i16),
                SampleFormat::I24 => stream!(cpal::I24),
                SampleFormat::I32 => stream!(i32),
                SampleFormat::I64 => stream!(i64),
                SampleFormat::U8 => stream!(u8),
                SampleFormat::U16 => stream!(u16),
                SampleFormat::U24 => stream!(cpal::U24),
                SampleFormat::U32 => stream!(u32),
                SampleFormat::U64 => stream!(u64),
                _ => None,
            }
        };
        let stream = build(&config).or_else(|| {
            if config.buffer_size == BufferSize::Default || !playback.active() {
                return None;
            }
            build(&supported.config())
        })?;
        if !playback.active() {
            return None;
        }
        stream.play().ok()?;
        Some(stream)
    }

    fn callback<T: SizedSample + FromSample<i16> + 'static>(
        playback: Arc<Playback>,
        rate: u32,
        channels: u16,
    ) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
        let mut convert = converter(channels, move |samples| {
            if playback.active() {
                playback.output.render(samples, rate, channels);
            } else {
                samples.fill(0);
            }
        });
        move |data, _| convert(data)
    }

    fn converter<T: SizedSample + FromSample<i16>>(
        channels: u16,
        mut render: impl FnMut(&mut [i16]),
    ) -> impl FnMut(&mut [T]) {
        // Allocate once on the device owner thread. Backends may vary callback
        // sizes, so convert in whole frames and reuse the same scratch buffer.
        let width = usize::from(channels);
        let mut scratch = vec![0i16; (4096 / width).max(1) * width];
        move |data| {
            let (whole, tail) = data.split_at_mut(data.len() / width * width);
            tail.fill(T::EQUILIBRIUM);
            for block in whole.chunks_mut(scratch.len()) {
                let samples = &mut scratch[..block.len()];
                render(samples);
                for (sample, &pcm) in block.iter_mut().zip(samples.iter()) {
                    *sample = T::from_sample(pcm);
                }
            }
        }
    }

    #[test]
    fn converts_large_callbacks_in_whole_frames() {
        let mut data = vec![0.0f32; 6 * 1000];
        let mut convert = converter(6, |pcm| {
            assert_eq!(pcm.len() % 6, 0);
            for frame in pcm.chunks_exact_mut(6) {
                frame.copy_from_slice(&[i16::MIN, 16384, 0, 0, 0, 0]);
            }
        });
        convert(&mut data);
        for frame in data.chunks_exact(6) {
            assert_eq!(frame, &[-1.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn unsigned_silence_includes_any_partial_frame() {
        let mut data = [0u16; 5];
        converter(2, |pcm| {
            assert_eq!(pcm.len(), 4);
            pcm.fill(0);
        })(&mut data);
        assert_eq!(data, [32768; 5]);
    }
}
