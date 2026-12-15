//! Developer source. The producer never waits for a viewer or tries to catch up
//! by queueing missed periods. A burst publishes only its newest frame.

use super::*;
use crossbeam_utils::atomic::AtomicCell;
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use std::{io, thread};

#[derive(Clone, Copy, Debug)]
pub struct Synthetic {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub streams: usize,
    pub burst: u32,
}

impl Default for Synthetic {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps: 30,
            streams: 1,
            burst: 1,
        }
    }
}

#[derive(Default)]
struct Mailbox {
    pending: AtomicCell<Option<Box<Frame>>>,
    // Box keeps the atomic slot pointer-sized. A Vec would need a lock.
    #[allow(clippy::box_collection)]
    spare: AtomicCell<Option<Box<Vec<u8>>>>,
    count: AtomicU64,
}

const _: () = assert!(AtomicCell::<Option<Box<Frame>>>::is_lock_free());

struct Receiver(Arc<Mailbox>);

impl VideoSource for Receiver {
    fn take(&mut self) -> Option<Presentation> {
        self.0
            .pending
            .take()
            .map(|frame| Presentation::Frame(*frame))
    }

    fn recycle(&mut self, mut rgba: Vec<u8>) {
        rgba.clear();
        self.0.spare.store(Some(Box::new(rgba)));
    }

    fn produced(&self) -> u64 {
        self.0.count.load(Relaxed)
    }
}

impl MediaLayer {
    pub fn synthetic(config: Synthetic, wake: Wake) -> io::Result<Self> {
        Self::synthetic_sequence(&[(config, Duration::MAX)], wake)
    }

    /// Script size changes, bursts and stalls. A zero burst pauses production.
    /// The last step stops after its duration, leaving the timeout observable.
    pub fn synthetic_sequence(steps: &[(Synthetic, Duration)], wake: Wake) -> io::Result<Self> {
        let streams = steps.first().map_or(0, |s| s.0.streams);
        if !(1..=MAX_STREAMS).contains(&streams)
            || steps.len() > 64
            || steps.iter().any(|(c, d)| {
                c.streams != streams
                    || byte_len(c.width, c.height).is_none()
                    || !(1..=MAX_FPS).contains(&c.fps)
                    || c.burst > 8
                    || d.is_zero()
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid video scenario",
            ));
        }
        let mut layer = Self::new(Arc::clone(&wake))?;
        let mut senders = Vec::new();
        for slot in 0..streams {
            let mailbox = Arc::new(Mailbox::default());
            senders.push(Arc::downgrade(&mailbox));
            layer.add(slot, 1, Box::new(Receiver(mailbox)));
        }
        let script = steps.to_owned();
        thread::Builder::new()
            .name("video-pattern".into())
            .spawn(move || {
                let origin = Instant::now();
                for (config, duration) in script {
                    let start = Instant::now();
                    let period = Duration::from_secs(1) / config.fps;
                    let mut next = start;
                    while start.elapsed() < duration {
                        if senders.iter().all(|s| s.strong_count() == 0) {
                            return;
                        }
                        if config.burst > 0 {
                            publish(&senders, config, origin, &*wake);
                        }
                        next += period;
                        let now = Instant::now();
                        if next < now {
                            next = now + period;
                        }
                        thread::sleep((next - now).min(duration.saturating_sub(start.elapsed())));
                    }
                }
            })?;
        Ok(layer)
    }
}

fn publish(senders: &[Weak<Mailbox>], config: Synthetic, origin: Instant, wake: &dyn Fn()) {
    for (slot, sender) in senders.iter().enumerate() {
        let Some(mail) = sender.upgrade() else {
            continue;
        };
        let mut buffer = mail.spare.take().map(|v| *v).unwrap_or_default();
        let mut notify = false;
        for _ in 0..config.burst {
            let sequence = mail.count.load(Relaxed) + 1;
            let timestamp = origin.elapsed();
            paint(&mut buffer, config, slot, sequence, timestamp);
            let frame = Box::new(Frame {
                generation: 1,
                sequence,
                timestamp,
                width: config.width,
                height: config.height,
                format: PixelFormat::Rgba8Opaque,
                rgba: buffer,
                ready: Instant::now(),
            });
            mail.count.store(sequence, Relaxed);
            buffer = if let Some(old) = mail.pending.swap(Some(frame)) {
                old.rgba
            } else {
                notify = true;
                Vec::new()
            };
        }
        if !buffer.is_empty() {
            mail.spare.store(Some(Box::new(buffer)));
        }
        // A completed stream can wake the worker while the producer prepares
        // the other slots. The wake target coalesces bursts of notifications.
        if notify {
            wake();
        }
    }
}

// Sample the red component at each cell centre, threshold 128. Row major,
// low bit first. First two rows = sequence, last two = stream time in ms.
fn paint(rgba: &mut Vec<u8>, c: Synthetic, slot: usize, sequence: u64, timestamp: Duration) {
    let len = byte_len(c.width, c.height).expect("validated scenario");
    if rgba.capacity() < len {
        *rgba = Vec::with_capacity(len);
    }
    rgba.resize(len, 0);
    let w = c.width as usize;
    let h = c.height as usize;
    let millis = timestamp
        .as_secs()
        .wrapping_mul(1000)
        .wrapping_add(u64::from(timestamp.subsec_millis()));
    let bits = (sequence & 0xffff_ffff) | (millis << 32);
    let tint = [72, 128, 184, 240][slot];
    for row in 0..4 {
        let start = (row * h / 4) * w * 4;
        let end = ((row + 1) * h / 4) * w * 4;
        for col in 0..16 {
            let on = bits & (1 << (row * 16 + col)) != 0;
            let pixel = if on {
                [248, tint, 240, 255]
            } else {
                [16, tint / 3, 64, 255]
            };
            let line = &mut rgba[start + (col * w / 16) * 4..start + ((col + 1) * w / 16) * 4];
            for p in line.as_chunks_mut::<4>().0 {
                *p = pixel;
            }
        }
        let mut filled = w * 4;
        while filled < end - start {
            let amount = filled.min(end - start - filled);
            rgba.copy_within(start..start + amount, start + filled);
            filled += amount;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_after_each_stream_publishes() {
        let mail = [Arc::new(Mailbox::default()), Arc::new(Mailbox::default())];
        let senders = mail.each_ref().map(Arc::downgrade);
        let config = Synthetic {
            width: 16,
            height: 16,
            streams: 2,
            ..Synthetic::default()
        };
        let published = std::cell::RefCell::new(Vec::new());
        publish(&senders, config, Instant::now(), &|| {
            published
                .borrow_mut()
                .push(mail.each_ref().map(|slot| slot.count.load(Relaxed)));
        });
        assert_eq!(*published.borrow(), [[1, 0], [1, 1]]);
    }

    #[test]
    fn coalesces_bursts_and_encodes_stream_time_and_sequence() {
        let mail = Arc::new(Mailbox::default());
        let slots = [Arc::downgrade(&mail)];
        let config = Synthetic {
            width: 64,
            height: 32,
            burst: 3,
            ..Synthetic::default()
        };
        let origin = Instant::now();
        let wakes = std::cell::Cell::new(0);
        let wake = || wakes.set(wakes.get() + 1);
        publish(&slots, config, origin, &wake);
        publish(&slots, config, origin, &wake);
        assert_eq!(wakes.get(), 1);
        let mut source = Receiver(mail);
        let Some(Presentation::Frame(frame)) = source.take() else {
            panic!()
        };
        assert!(source.take().is_none());
        assert_eq!(frame.sequence, 6);
        let mut code = 0_u64;
        for bit in 0..64 {
            let x = (bit % 16) * 4 + 2;
            let y = (bit / 16) * 8 + 4;
            code |= u64::from(frame.rgba[(y * 64 + x) * 4] >= 128) << bit;
        }
        assert_eq!(code & 0xffff_ffff, 6);
        assert_eq!(u128::from(code >> 32), frame.timestamp.as_millis());
        let ptr = frame.rgba.as_ptr();
        source.recycle(frame.rgba);
        publish(&slots, Synthetic { burst: 1, ..config }, origin, &wake);
        assert_eq!(wakes.get(), 2);
        let Some(Presentation::Frame(reused)) = source.take() else {
            panic!()
        };
        assert_eq!(ptr, reused.rgba.as_ptr());
    }
}
