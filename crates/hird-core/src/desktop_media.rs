//! Viewer-local surfaces for a single desktop. No attach route, codec or call clock.
//! The owner installs sources before drawing and drains every slot on each wake.
//! It drops the layer (including retained textures) on hide or a change of owner.

mod placement;
mod reduce;
pub use reduce::{half, reduction};
mod synthetic;
mod timeout;
use timeout::{SILENCE, Timeout};

pub use placement::{Mapped, Placement, Rect, Viewport};
pub use synthetic::Synthetic;

use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_STREAMS: usize = 4;
const MAX_BYTES: usize = 1920 * 1080 * 4;
const MAX_FPS: u32 = 60;

fn byte_len(width: u32, height: u32) -> Option<usize> {
    if width.min(height) < 16 || width.max(height) > 1920 || width.min(height) > 1080 {
        return None;
    }
    Some((width * height * 4) as usize)
}

/// A source calls this once when a slot becomes non-empty. No polling timer.
/// A wake may race teardown. Capture only a weak view or a thread-safe notifier.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// Top left, consecutive rows, stride width × 4. The adapter guarantees
    /// opaque alpha, with RGB already converted to display values by the codec.
    Rgba8Opaque,
}

pub struct Frame {
    pub generation: u64,
    pub sequence: u64,
    /// Increasing presentation time from the stream origin. The source has
    /// already done any A/V scheduling. Never delay paint to match this clock.
    pub timestamp: Duration,
    /// Same-process monotonic instant at publication, before waking the consumer.
    pub ready: Instant,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("size", &[self.width, self.height])
            .field("bytes", &self.rgba.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum Presentation {
    /// The first frame adds a surface. Later frames can replace its size.
    Frame(Frame),
    /// Release pixels, retain bounds and draw a paused placeholder.
    Paused,
    /// Remove the surface.
    Clear,
}

/// One generation of one surface. Implementations coalesce updates to one
/// pending change, including clears, and notify via [Wake]. Both calls must
/// return immediately. Decode, colour conversion and scheduling live upstream.
pub trait VideoSource: Send {
    fn take(&mut self) -> Option<Presentation>;
    fn recycle(&mut self, _rgba: Vec<u8>) {}
    fn produced(&self) -> u64 {
        0
    }
}

#[derive(Default)]
struct Slot {
    generation: Option<u64>,
    source: Option<Box<dyn VideoSource>>,
    clear: bool,
    last: Option<Duration>,
    // Permit a pair of arrivals either side of a scheduling jitter, then
    // refill at most 60 tokens/s using our clock, independent of input PTS.
    next: Option<Instant>,
    expires: Option<Instant>,
}

pub struct MediaLayer {
    timeout: Timeout,
    slots: [Slot; MAX_STREAMS],
}

impl std::fmt::Debug for MediaLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaLayer")
            .field(
                "active",
                &self.slots.iter().filter(|s| s.source.is_some()).count(),
            )
            .finish()
    }
}

impl MediaLayer {
    pub fn new(wake: Wake) -> std::io::Result<Self> {
        Ok(Self {
            timeout: Timeout::new(wake)?,
            slots: Default::default(),
        })
    }

    /// The slot and increasing generation together identify a stream. After
    /// add/remove the caller drains that slot even if the source is silent.
    pub fn add(&mut self, slot: usize, generation: u64, source: Box<dyn VideoSource>) -> bool {
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        if s.generation.is_some_and(|old| old >= generation) {
            return false;
        }
        self.timeout.arm(slot, None);
        *s = Slot {
            generation: Some(generation),
            source: Some(source),
            clear: s.clear || s.source.is_some(),
            ..Slot::default()
        };
        true
    }

    pub fn remove(&mut self, slot: usize, generation: u64) {
        if let Some(s) = self.slots.get_mut(slot)
            && s.generation == Some(generation)
            && s.source.take().is_some()
        {
            self.timeout.arm(slot, None);
            s.expires = None;
            s.clear = true;
        }
    }

    pub fn take(&mut self, slot: usize) -> Option<Presentation> {
        let s = self.slots.get_mut(slot)?;
        let update = s.source.as_mut().and_then(|source| source.take());
        let clear = std::mem::take(&mut s.clear).then_some(Presentation::Clear);
        let now = Instant::now();
        let expired = s.expires.is_some_and(|at| at <= now);
        let fallback = clear.or_else(|| expired.then_some(Presentation::Paused));
        if expired || matches!(update, Some(Presentation::Paused | Presentation::Clear)) {
            self.timeout.arm(slot, None);
            s.expires = None;
        }
        let Some(Presentation::Frame(frame)) = update else {
            return update.or(fallback);
        };
        if Some(frame.generation) != s.generation
            || byte_len(frame.width, frame.height) != Some(frame.rgba.len())
            || frame.rgba.capacity() > MAX_BYTES
            || s.last.is_some_and(|last| frame.timestamp <= last)
            || frame.ready > now
            || s.next.is_some_and(|next| next > now)
        {
            return fallback;
        }
        if now.duration_since(frame.ready) >= SILENCE {
            self.timeout.arm(slot, None);
            s.expires = None;
            return Some(Presentation::Paused);
        }
        s.expires = Some(frame.ready + SILENCE);
        self.timeout.arm(slot, s.expires);
        let period = Duration::from_secs(1) / MAX_FPS;
        s.next = Some(s.next.map_or(now, |next| (next + period).max(now)));
        s.last = Some(frame.timestamp);
        Some(Presentation::Frame(frame))
    }

    pub fn recycle(&mut self, slot: usize, generation: u64, rgba: Vec<u8>) {
        if rgba.capacity() <= MAX_BYTES
            && let Some(s) = self.slots.get_mut(slot)
            && s.generation == Some(generation)
            && let Some(source) = s.source.as_mut()
        {
            source.recycle(rgba);
        }
    }

    pub fn produced(&self, slot: usize) -> u64 {
        self.slots
            .get(slot)
            .and_then(|s| s.source.as_ref())
            .map_or(0, |s| s.produced())
    }
}

#[cfg(test)]
mod tests;
