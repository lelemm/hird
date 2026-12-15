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
    /// The area goes lossless, approximate tiles in it too, within the refinement budget (a
    /// browser cast's settled page, decision `cast-lossless-at-rest`).
    lossless: bool,
}

/// A job's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The pending change.
    Change,
    /// Approximate tiles quiet long enough, made exact.
    Refine,
    /// What a settled page's lossless picture changed, sent lossless in budgeted runs.
    Lossless,
}

fn union(a: Option<hird_rdp::Rect>, b: hird_rdp::Rect) -> hird_rdp::Rect {
    a.map_or(b, |a| hird_rdp::Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) })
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
    /// What a settled page's lossless picture changed and has not gone out yet (decision
    /// `cast-lossless-at-rest`): sent lossless, a budget at a time, like refinement.
    lossless: Option<hird_rdp::Rect>,
}

#[derive(Debug)]
pub(crate) struct Output {
    frames: Result<Vec<Vec<u8>>, hird_desktop_codec::Error>,
    refine_at: Option<Instant>,
    /// What a lossless run left out for its budget.
    rest: Option<hird_rdp::Rect>,
}

impl Sender {
    pub(super) fn current(&self, generation: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.generation, generation)
    }

    /// An approximate tile is quiet enough to refine.
    pub(super) fn ready(&self, now: Instant) -> bool {
        !self.busy && self.refine_at.is_some_and(|t| now >= t)
    }

    /// What the next job is: the pending change, or a lossless run or a refinement (when nothing
    /// changed, or ahead of a change at most every [REFINE_GAP] so continuous change cannot
    /// starve them), or none.
    fn pick(&self, dirty: bool, now: Instant) -> Option<Kind> {
        if self.busy {
            return None;
        }
        let extra = !dirty || (!self.refined_last && self.last_refine.is_none_or(|t| now - t >= REFINE_GAP));
        if extra && self.lossless.is_some() {
            Some(Kind::Lossless)
        } else if extra && self.ready(now) {
            Some(Kind::Refine)
        } else if dirty {
            Some(Kind::Change)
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
        // What a lossless picture changed goes out in lossless runs, not as one change.
        if lossless && let Some(area) = dirty.take() {
            self.lossless = Some(union(self.lossless, area));
        }
        let now = Instant::now();
        let Some(kind) = self.pick(dirty.is_some(), now) else { return true };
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
                        encoder.set_refine_budget(job.refine_budget);
                        let lossless = job.lossless;
                        let frames = encode(&mut encoder, &mut size, job);
                        let output = Output {
                            frames,
                            refine_at: encoder.refine_at(QUIET),
                            rest: encoder.rest().filter(|_| lossless).map(|r| hird_rdp::Rect {
                                left: r.left, top: r.top, right: r.right, bottom: r.bottom,
                            }),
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
        // A refinement or a lossless run leaves the pending change for the next picture.
        self.refined_last = kind != Kind::Change;
        if kind != Kind::Change {
            self.last_refine = Some(now);
        }
        let job = match kind {
            Kind::Refine => Job { screen, dirty: None, lean: false, refine_budget, lossless: false },
            Kind::Lossless => Job { screen, dirty: self.lossless.take(), lean: false, refine_budget, lossless: true },
            Kind::Change => {
                let lean = lean && dirty.is_some_and(motion);
                Job { screen, dirty: dirty.take(), lean, refine_budget, lossless: false }
            }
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
        if let Some(rest) = output.rest {
            self.lossless = Some(union(self.lossless, rest));
        }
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
            rest: None,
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
        assert_eq!(sender.pick(true, now), Some(Kind::Refine), "a refinement goes ahead of the change");
        sender.last_refine = Some(now);
        sender.refined_last = true;
        assert_eq!(sender.pick(true, now + REFINE_GAP), Some(Kind::Change), "then the change, never two in a row");
        sender.refined_last = false;
        assert_eq!(sender.pick(true, now + REFINE_GAP / 2), Some(Kind::Change), "not sooner than the gap");
        assert_eq!(sender.pick(false, now + REFINE_GAP / 2), Some(Kind::Refine), "nothing else pending: refine");
        assert_eq!(sender.pick(true, now + REFINE_GAP), Some(Kind::Refine), "and again ahead of it");
        // Nothing to refine: only the change goes.
        let quiet = Sender::default();
        assert_eq!(quiet.pick(true, now), Some(Kind::Change));
        assert_eq!(quiet.pick(false, now), None);
    }

    #[test]
    fn only_motion_goes_lean() {
        let rect = |l: u16, t: u16, r: u16, b: u16| hird_rdp::Rect { left: l, top: t, right: r, bottom: b };
        assert!(motion(rect(0, 0, 512, 256)), "a scroll of 8 × 4 tiles");
        assert!(!motion(rect(600, 20, 602, 40)), "a caret");
    }

    #[test]
    fn a_lossless_picture_goes_out_in_runs_beside_the_change() {
        let now = Instant::now();
        let rect = |l: u16, t: u16, r: u16, b: u16| hird_rdp::Rect { left: l, top: t, right: r, bottom: b };
        let mut sender = Sender { lossless: Some(rect(0, 0, 1280, 800)), ..Default::default() };
        assert_eq!(sender.pick(false, now), Some(Kind::Lossless), "nothing else pending");
        assert_eq!(sender.pick(true, now), Some(Kind::Lossless), "ahead of a change");
        sender.refined_last = true;
        sender.last_refine = Some(now);
        assert_eq!(sender.pick(true, now + REFINE_GAP), Some(Kind::Change), "then the change");
        // A run's budget left rows out: they come next.
        sender.lossless = None;
        sender.busy = true;
        sender.finish(Output { frames: Ok(split(&[1])), refine_at: None, rest: Some(rect(0, 128, 1280, 800)) }, |_| Ok(()));
        assert_eq!(sender.lossless, Some(rect(0, 128, 1280, 800)));
        sender.refined_last = false;
        assert_eq!(sender.pick(true, now + REFINE_GAP * 2), Some(Kind::Lossless));
    }
}
