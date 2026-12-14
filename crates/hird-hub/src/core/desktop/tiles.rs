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
/// How long an approximate tile must stay unchanged before it is refined. Each tile counts on
/// its own, so a video, a carousel or a spinner does not keep the text beside it lossy
/// (decision `cast-slow-link`).
const QUIET: Duration = Duration::from_millis(600);
/// While the screen keeps changing, a refinement picture goes ahead of the pending change at
/// most this often, and never twice in a row (the change follows in the next picture).
const REFINE_GAP: Duration = Duration::from_millis(100);
/// Tiles a change must span to count as motion, which may go lean on a slow link; a smaller one
/// (a caret, a clock) never does (decision `cast-slow-link`).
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
    /// The bytes a refinement may take (about 50 ms of a measured link).
    refine_budget: Option<usize>,
    /// The changed area goes lossless, approximate tiles in it too (a browser cast's settled
    /// page, decision `cast-lossless-at-rest`); never cut by the refinement budget.
    lossless: bool,
}

#[derive(Default, Debug)]
pub(super) struct Sender {
    generation: Arc<()>,
    worker: Option<std::sync::mpsc::Sender<Job>>,
    busy: bool,
    /// When an approximate tile will have been quiet long enough to refine.
    refine_at: Option<Instant>,
    last_refine: Option<Instant>,
    /// The last job was a refinement.
    refined_last: bool,
    /// The next change goes lossless (decision `cast-lossless-at-rest`).
    lossless: bool,
}

#[derive(Debug)]
pub(crate) struct Output {
    frames: Result<Vec<Vec<u8>>, hird_desktop_codec::Error>,
    refine_at: Option<Instant>,
}

impl Sender {
    pub(super) fn current(&self, generation: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.generation, generation)
    }

    /// An approximate tile is quiet enough to refine.
    pub(super) fn ready(&self, now: Instant) -> bool {
        !self.busy && self.refine_at.is_some_and(|t| now >= t)
    }

    /// What the next job is: the pending change, or a refinement (when nothing changed, or ahead
    /// of a change at most every [REFINE_GAP] so continuous change cannot starve it), or none.
    fn pick(&self, dirty: bool, now: Instant) -> Option<bool> {
        if self.busy {
            return None;
        }
        let refine = self.ready(now)
            && (!dirty || (!self.refined_last && self.last_refine.is_none_or(|t| now - t >= REFINE_GAP)));
        if refine {
            Some(true)
        } else if dirty {
            Some(false)
        } else {
            None
        }
    }

    pub(super) fn schedule(
        &mut self,
        stream: StreamId,
        dirty: &mut Option<hird_rdp::Rect>,
        screen: hird_rdp::ScreenReader,
        tx: &tokio::sync::mpsc::UnboundedSender<CoreEvent>,
        lean: bool,
        refine_budget: Option<usize>,
        lossless: bool,
    ) -> bool {
        self.lossless |= lossless;
        let now = Instant::now();
        let Some(refine) = self.pick(dirty.is_some(), now) else { return true };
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
                        encoder.set_refine_budget(if job.lossless { None } else { job.refine_budget });
                        let frames = encode(&mut encoder, &mut size, job);
                        let output = Output {
                            frames,
                            refine_at: encoder.refine_at(QUIET),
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
        // A refinement leaves the pending change for the next picture.
        self.refined_last = refine;
        let job = if refine {
            self.last_refine = Some(now);
            Job { screen, dirty: None, lean: false, refine_budget, lossless: false }
        } else {
            let lossless = std::mem::take(&mut self.lossless);
            let lean = lean && !lossless && dirty.is_some_and(motion);
            Job { screen, dirty: dirty.take(), lean, refine_budget, lossless }
        };
        self.busy = true;
        self.worker.as_ref().is_some_and(|worker| worker.send(job).is_ok())
    }

    pub(super) fn finish(
        &mut self,
        output: Output,
        mut send: impl FnMut(Vec<u8>) -> Result<(), ()>,
    ) -> Option<bool> {
        self.busy = false;
        self.refine_at = output.refine_at;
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
    let refine = job.dirty.is_none() || job.lossless;
    let area = job
        .dirty
        .map(|r| Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        })
        .or_else(|| encoder.quiet_refinement(Instant::now().checked_sub(QUIET), 8));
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
            refine_at: Some(now + QUIET),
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
            refine_at: None,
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
    fn continuous_change_cannot_starve_refinement() {
        let now = Instant::now();
        // A tile is quiet enough to refine, while change keeps pending (a video, a spinner).
        let mut sender = Sender { refine_at: Some(now), ..Default::default() };
        assert_eq!(sender.pick(true, now), Some(true), "a refinement goes ahead of the change");
        sender.last_refine = Some(now);
        sender.refined_last = true;
        assert_eq!(sender.pick(true, now + REFINE_GAP), Some(false), "then the change, never two in a row");
        sender.refined_last = false;
        assert_eq!(sender.pick(true, now + REFINE_GAP / 2), Some(false), "not sooner than the gap");
        assert_eq!(sender.pick(false, now + REFINE_GAP / 2), Some(true), "nothing else pending: refine");
        assert_eq!(sender.pick(true, now + REFINE_GAP), Some(true), "and again ahead of it");
        // Nothing to refine: only the change goes.
        let quiet = Sender::default();
        assert_eq!(quiet.pick(true, now), Some(false));
        assert_eq!(quiet.pick(false, now), None);
    }

    #[test]
    fn only_motion_goes_lean() {
        let rect = |l: u16, t: u16, r: u16, b: u16| hird_rdp::Rect { left: l, top: t, right: r, bottom: b };
        assert!(motion(rect(0, 0, 512, 256)), "a scroll of 8 × 4 tiles");
        assert!(!motion(rect(600, 20, 602, 40)), "a caret");
    }
}
