//! One worker and one ordered reference for each negotiated viewer. Only
//! the core can dispatch work. No queued jobs behind an encode or an ACK.
use super::*;
use hird_desktop_codec::{Encoder, Rect};

pub(super) const FULL: hird_rdp::Rect = hird_rdp::Rect {
    left: 0,
    top: 0,
    right: u16::MAX,
    bottom: u16::MAX,
};
const QUIET: Duration = Duration::from_millis(600);
/// Tiles a change must span to count as motion: it postpones refinement and may go lean. A
/// smaller one (a caret, a clock, a spinner) does neither, so the rest of the screen still
/// becomes exact while it goes on (decision `cast-slow-link`).
const MOTION_TILES: u32 = 4;

/// Whether `dirty` spans enough tiles to be motion.
fn motion(dirty: hird_rdp::Rect) -> bool {
    let side = |a: u16, b: u16| u32::from(b.saturating_sub(a)).div_ceil(64);
    side(dirty.left, dirty.right) * side(dirty.top, dirty.bottom) >= MOTION_TILES
}

struct Job {
    screen: hird_rdp::ScreenReader,
    dirty: Option<hird_rdp::Rect>,
    /// A slow link: cheap pictures in motion (decision `cast-slow-link`).
    lean: bool,
}

#[derive(Default, Debug)]
pub(super) struct Sender {
    generation: Arc<()>,
    worker: Option<std::sync::mpsc::Sender<Job>>,
    busy: bool,
    approximate: bool,
    last_change: Option<Instant>,
}

#[derive(Debug)]
pub(crate) struct Output {
    frames: Result<Vec<Vec<u8>>, hird_desktop_codec::Error>,
    approximate: bool,
}

impl Sender {
    pub(super) fn current(&self, generation: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.generation, generation)
    }

    /// Records a change about to be encoded. Motion restarts the quiet time before refinement;
    /// a small change only starts it if nothing had. Returns whether it may go lean.
    fn note_change(&mut self, dirty: Option<hird_rdp::Rect>, now: Instant) -> bool {
        let Some(dirty) = dirty else { return false };
        let moving = motion(dirty);
        if moving || self.last_change.is_none() {
            self.last_change = Some(now);
        }
        moving
    }

    pub(super) fn ready(&self, now: Instant) -> bool {
        !self.busy
            && self.approximate
            && self
                .last_change
                .is_some_and(|t| now.saturating_duration_since(t) >= QUIET)
    }

    pub(super) fn schedule(
        &mut self,
        stream: StreamId,
        dirty: &mut Option<hird_rdp::Rect>,
        screen: hird_rdp::ScreenReader,
        tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
        lean: bool,
    ) -> bool {
        let now = Instant::now();
        if self.busy || (dirty.is_none() && !self.ready(now)) {
            return true;
        }
        if self.worker.is_none() {
            let (send, recv) = std::sync::mpsc::channel::<Job>();
            let generation = self.generation.clone();
            let tx = tx.clone();
            let thread = std::thread::Builder::new()
                .name("desktop-encode".into())
                .spawn(move || {
                    let mut encoder = Encoder::default();
                    let mut size = (0, 0);
                    while let Ok(job) = recv.recv() {
                        encoder.set_lean(job.lean);
                        let frames = encode(&mut encoder, &mut size, job);
                        let output = Output {
                            frames,
                            approximate: encoder.refinement().is_some(),
                        };
                        if tx
                            .send(CoreEvent::Desktop(Event::Encoded(
                                stream,
                                generation.clone(),
                                output,
                            )))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            if thread.is_err() {
                return false;
            }
            self.worker = Some(send);
        }
        let lean = self.note_change(*dirty, now) && lean;
        self.busy = true;
        self.worker.as_ref().is_some_and(|worker| {
            worker
                .send(Job {
                    screen,
                    dirty: dirty.take(),
                    lean,
                })
                .is_ok()
        })
    }

    pub(super) fn finish(
        &mut self,
        output: Output,
        mut send: impl FnMut(Vec<u8>) -> Result<(), ()>,
    ) -> Option<bool> {
        self.busy = false;
        self.approximate = output.approximate;
        let frames = output.frames.ok()?;
        let sent = !frames.is_empty();
        for frame in frames {
            // A failed attach queue closes the client. Never send a delta
            // after a partial picture, even while waiting for disconnect.
            if send(frame).is_err() {
                return Some(true);
            }
        }
        Some(sent)
    }
}

fn encode(
    encoder: &mut Encoder,
    size: &mut (u16, u16),
    job: Job,
) -> Result<Vec<Vec<u8>>, hird_desktop_codec::Error> {
    let refine = job.dirty.is_none();
    let area = job
        .dirty
        .map(|r| Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        })
        .or_else(|| encoder.refinement());
    let Some(area) = area else { return Ok(vec![]) };
    let (w, h, area, rgba, reset) = job.screen.read(|screen| {
        let (w, h) = (screen.width, screen.height);
        let reset = *size != (w, h);
        let area = if reset {
            Rect {
                right: w,
                bottom: h,
                ..Default::default()
            }
        } else {
            area.align(w, h)
        };
        let mut rgba = Vec::with_capacity(
            usize::from(area.right - area.left) * usize::from(area.bottom - area.top) * 4,
        );
        for y in area.top..area.bottom {
            let start = usize::from(y) * usize::from(w);
            rgba.extend_from_slice(
                &screen.rgba
                    [(start + usize::from(area.left)) * 4..(start + usize::from(area.right)) * 4],
            );
        }
        (w, h, area, rgba, reset)
    });
    if rgba.is_empty() {
        return Ok(vec![]);
    }
    *size = (w, h);
    let Some(payload) = encoder.encode(w, h, area, &rgba, refine && !reset)? else {
        return Ok(vec![]);
    };
    Ok(split(&payload))
}

fn split(payload: &[u8]) -> Vec<Vec<u8>> {
    let pieces = payload.chunks(DesktopFrame::PIECE);
    let count = pieces.len();
    pieces
        .enumerate()
        .map(|(i, bytes)| {
            let mut frame = Vec::with_capacity(bytes.len() + 1);
            frame.push(if i + 1 == count {
                DesktopFrame::TILES_END
            } else {
                DesktopFrame::TILES_MORE
            });
            frame.extend_from_slice(bytes);
            frame
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_pieces_end_exactly_once_including_on_boundary() {
        for len in [
            1,
            DesktopFrame::PIECE,
            DesktopFrame::PIECE + 1,
            2 * DesktopFrame::PIECE,
        ] {
            let bytes = vec![24; len];
            let pieces = split(&bytes);
            assert!(pieces.iter().all(|p| DesktopFrame::tile_piece(p)));
            assert_eq!(pieces.last().unwrap()[0], DesktopFrame::TILES_END);
            assert_eq!(
                pieces
                    .iter()
                    .filter(|p| p[0] == DesktopFrame::TILES_END)
                    .count(),
                1
            );
            assert!(pieces.iter().flat_map(|p| &p[1..]).eq(&bytes));
        }
    }

    #[test]
    fn replacement_rejects_old_completions_and_idle_refinement_waits_for_work() {
        let now = Instant::now();
        let mut sender = Sender {
            last_change: Some(now),
            approximate: true,
            ..Default::default()
        };
        let old = sender.generation.clone();
        assert!(sender.current(&old));
        assert!(!sender.ready(now));
        assert!(sender.ready(now + QUIET));
        sender.busy = true;
        assert!(!sender.ready(now + QUIET));
        let mut sent = Vec::new();
        let out = Output {
            frames: Ok(split(&[1, 2, 3])),
            approximate: false,
        };
        assert_eq!(
            sender.finish(out, |p| {
                sent.push(p);
                Ok(())
            }),
            Some(true)
        );
        assert_eq!(sent, vec![vec![DesktopFrame::TILES_END, 1, 2, 3]]);
        assert!(!sender.ready(now + QUIET));
        assert!(!Sender::default().current(&old));
    }

    #[test]
    fn a_small_change_neither_postpones_refinement_nor_goes_lean() {
        let now = Instant::now();
        let mut sender = Sender::default();
        let rect = |l: u16, t: u16, r: u16, b: u16| hird_rdp::Rect { left: l, top: t, right: r, bottom: b };
        // Motion (a scroll of 8 × 4 tiles): lean may apply, refinement waits for quiet.
        assert!(sender.note_change(Some(rect(0, 0, 512, 256)), now));
        sender.approximate = true;
        assert!(!sender.ready(now + QUIET / 2));
        // A caret blinking every 300 ms beside the text: one tile, never lean, and refinement
        // of the rest comes once the motion is QUIET old.
        for i in 1..=4u32 {
            let at = now + Duration::from_millis(300) * i;
            assert!(!sender.note_change(Some(rect(600, 20, 602, 40)), at));
        }
        assert!(sender.ready(now + QUIET));
        // A small change alone still starts the quiet time when nothing had.
        let mut fresh = Sender { approximate: true, ..Default::default() };
        assert!(!fresh.note_change(Some(rect(0, 0, 10, 10)), now));
        assert!(fresh.ready(now + QUIET));
    }
}
