//! The browser on the target on the desktop picture path (P748): a cast's JPEG frames from
//! `hirdd` become a screen the desktop encoder reads, so its viewer gets the same adaptive tiles,
//! atomic and paced pictures, acknowledgements and hiding as a desktop's. Only the tiles that
//! changed go out. Input stays on the cast's own path (`targetBrowser/input`, P625).
use super::*;
use hird_protocol::attach::{TargetBrowserPicturesParams, TargetBrowserPicturesResult};
use hird_protocol::methods::{self as m};
use hird_protocol::{TargetBrowserFrame, TargetBrowserFrameAckParams, TargetId};
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex};
use base64::Engine as _;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Side of a tile compared between frames, as the encoder's grid.
const TILE: usize = 64;

/// Pictures sent and not yet drawn. Three keep a slow, long link busy while the viewer draws
/// (measured on 1 Mbit/s, 150–210 ms round trip: 7 → 10–12 pictures a second, and less waiting
/// for a slot; decision `cast-slow-link`); the link's own pace is the fragment credits.
const IN_FLIGHT: u32 = 3;

/// One window's cast shown as desktop pictures.
#[derive(Debug)]
pub(in crate::core) struct BrowserViewer {
    pub(super) client: ClientKey,
    pub(super) target: TargetId,
    pub(super) cast: String,
    pub(super) pacing: Option<pacing::Pictures>,
    pub(super) tiles: tiles::Sender,
    pub(super) in_flight: u32,
    pub(super) dirty: Option<hird_rdp::Rect>,
    /// `hirdd`'s frames taken but not yet decoded: acknowledged once one is, so `hirdd`
    /// captures the next while a picture crosses the link, and the hub decodes no faster than
    /// it can (a newer frame replaces one still waiting).
    held: Vec<u64>,
    /// The newest frame `hirdd` sent, for the window once the cast leaves this path: a still
    /// page sends no other.
    last: Option<Value>,
    source: hird_rdp::ScreenSource,
    decode: Arc<Decode>,
}

/// The newest JPEG waiting for the decoder; an older one waiting is replaced.
#[derive(Debug, Default)]
struct Decode {
    next: Mutex<Option<Vec<u8>>>,
    ready: Condvar,
    closed: AtomicBool,
    /// The newest change applied was the lossless picture of a settled page (decision
    /// `cast-lossless-at-rest`).
    lossless: AtomicBool,
}

impl Drop for BrowserViewer {
    fn drop(&mut self) {
        self.decode.closed.store(true, Ordering::Release);
        self.decode.ready.notify_all();
    }
}

/// What the decoder keeps between pictures: the last JPEG's pixels (decision
/// `cast-lossless-at-rest`). A new JPEG is compared with it, not with the screen: after a
/// lossless picture the screen is exact, and a JPEG of the same page differs from it by its
/// noise in every textured tile, though only what the page changed between the two JPEGs is new.
///
/// A lossless picture can show what no JPEG did (a toast that came and went while the
/// screencast was quiet). Its tiles that differ from the last JPEG by more than noise are
/// `stale`: the next JPEG counts them as changed even where it matches the JPEG before, so
/// content that went away does not stay on the screen.
#[derive(Debug, Default)]
pub(in crate::core) struct Applied {
    jpeg: Option<(u16, u16, Vec<u8>)>,
    stale: Vec<(usize, usize)>,
}

/// Mean difference per channel over an 8 × 8 block above which a lossless picture shows
/// something its JPEG did not: a JPEG of quality 70 stays well under it, even around text.
const REAL_CHANGE: u32 = 24;

/// Whether `new` shows, in the tile at `(tx, ty)`, more than `old`'s compression noise.
fn really_differs(old: &[u8], new: &[u8], w: usize, h: usize, (tx, ty): (usize, usize)) -> bool {
    (ty..(ty + TILE).min(h)).step_by(8).any(|by| {
        (tx..(tx + TILE).min(w)).step_by(8).any(|bx| {
            let (mut sum, mut n) = (0u32, 0u32);
            for y in by..(by + 8).min(h) {
                for x in bx..(bx + 8).min(w) {
                    let i = (y * w + x) * 4;
                    for c in 0..3 {
                        sum += u32::from(old[i + c].abs_diff(new[i + c]));
                        n += 1;
                    }
                }
            }
            n > 0 && sum / n > REAL_CHANGE
        })
    })
}

/// Decodes `picture` (a JPEG, or the PNG of a settled page) into `source`'s screen and marks the
/// tiles it changes. Returns whether anything changed.
pub(in crate::core) fn apply_picture(source: &hird_rdp::ScreenSource, applied: &mut Applied, picture: &[u8]) -> bool {
    let format = match image::guess_format(picture) {
        Ok(f @ (image::ImageFormat::Jpeg | image::ImageFormat::Png)) => f,
        _ => return false,
    };
    let Ok(image) = image::load_from_memory_with_format(picture, format) else { return false };
    let rgba = image.to_rgba8();
    let (Ok(w), Ok(h)) = (u16::try_from(rgba.width()), u16::try_from(rgba.height())) else { return false };
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return false;
    }
    let pixels = rgba.into_raw();
    let jpeg = format == image::ImageFormat::Jpeg;
    let previous = applied.jpeg.take().filter(|(pw, ph, _)| (*pw, *ph) == (w, h));
    let changed = source.with_screen(|screen| {
        if (screen.width, screen.height) != (w, h) || screen.rgba.len() != pixels.len() {
            screen.reset(w, h);
            screen.rgba.copy_from_slice(&pixels);
            return true;
        }
        // A JPEG after another: only the tiles the page changed between them. Otherwise (the
        // first, or a lossless picture): every tile that differs from the screen.
        let base = match (&previous, jpeg) {
            (Some((_, _, old)), true) => old.as_slice(),
            _ => screen.rgba.as_slice(),
        };
        let (wu, hu) = (usize::from(w), usize::from(h));
        let mut tiles = changed_tiles(base, &pixels, wu, hu);
        if jpeg {
            // What a lossless picture showed and no JPEG did goes away with this one.
            for tile in std::mem::take(&mut applied.stale) {
                if !tiles.contains(&tile) {
                    tiles.push(tile);
                }
            }
        } else if let Some((_, _, old)) = &previous {
            applied.stale = tiles.iter().copied().filter(|&t| really_differs(old, &pixels, wu, hu, t)).collect();
        }
        let Some(area) = bounds(&tiles, usize::from(w), usize::from(h)) else { return false };
        for &(tx, ty) in &tiles {
            for y in ty..(ty + TILE).min(usize::from(h)) {
                let row = (y * usize::from(w) + tx) * 4;
                let end = (y * usize::from(w) + (tx + TILE).min(usize::from(w))) * 4;
                screen.rgba[row..end].copy_from_slice(&pixels[row..end]);
            }
        }
        screen.mark(area);
        true
    });
    applied.jpeg = if jpeg { Some((w, h, pixels)) } else { previous };
    changed
}

/// The tiles (their top left corners) where `new` differs from `old`.
fn changed_tiles(old: &[u8], new: &[u8], w: usize, h: usize) -> Vec<(usize, usize)> {
    let mut tiles = Vec::new();
    for ty in (0..h).step_by(TILE) {
        let rows = ty..(ty + TILE).min(h);
        for tx in (0..w).step_by(TILE) {
            let cols = tx * 4..(tx + TILE).min(w) * 4;
            if rows.clone().any(|y| {
                let row = y * w * 4;
                old[row + cols.start..row + cols.end] != new[row + cols.start..row + cols.end]
            }) {
                tiles.push((tx, ty));
            }
        }
    }
    tiles
}

/// The smallest rectangle of whole tiles holding `tiles`.
fn bounds(tiles: &[(usize, usize)], w: usize, h: usize) -> Option<hird_rdp::Rect> {
    let left = tiles.iter().map(|t| t.0).min()?;
    let top = tiles.iter().map(|t| t.1).min()?;
    let right = tiles.iter().map(|t| (t.0 + TILE).min(w)).max()?;
    let bottom = tiles.iter().map(|t| (t.1 + TILE).min(h)).max()?;
    let px = |v: usize| u16::try_from(v).unwrap_or(u16::MAX);
    Some(hird_rdp::Rect { left: px(left), top: px(top), right: px(right), bottom: px(bottom) })
}


impl Core {
    /// `hub/targetBrowser/pictures`: this client's cast takes its pictures on a desktop stream.
    pub(in crate::core) fn browser_pictures_open(&mut self, client: ClientKey, p: &TargetBrowserPicturesParams) -> Result<Value, ErrorObject> {
        if !self.target_cast_owner(&p.target, &p.cast).is_some_and(|c| c == client) {
            return Err(err(ErrorCode::InvalidParams, "unknown cast"));
        }
        // A second request for the same cast replaces the first stream.
        let previous: Vec<StreamId> = self.desktops.browser.iter().filter(|(_, v)| v.target == p.target && v.cast == p.cast).map(|(s, _)| *s).collect();
        self.browser_pictures_drop(|s, _| previous.contains(s));
        let stream = self.next_attach_stream();
        let source = hird_rdp::ScreenSource::default();
        let decode = Arc::new(Decode::default());
        let (worker_source, worker_decode, tx) = (source.clone(), decode.clone(), self.tx.clone());
        let started = std::thread::Builder::new().name("browser-decode".into()).spawn(move || {
            let mut applied = Applied::default();
            loop {
            let jpeg = {
                let mut next = lock(&worker_decode.next);
                loop {
                    if worker_decode.closed.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(j) = next.take() {
                        break j;
                    }
                    next = worker_decode.ready.wait(next).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            if apply_picture(&worker_source, &mut applied, &jpeg) {
                let png = image::guess_format(&jpeg).is_ok_and(|f| f == image::ImageFormat::Png);
                worker_decode.lossless.store(png, Ordering::Release);
            }
            // Decoded, changed or not: the frames taken so far are acknowledged, so `hirdd`
            // captures the next while this one is sent.
            if tx.send(CoreEvent::Desktop(Event::BrowserWake(stream))).is_err() {
                return;
            }
        }});
        if started.is_err() {
            return Err(err(ErrorCode::InternalError, "could not start the picture decoder"));
        }
        self.desktops.browser.insert(stream, BrowserViewer {
            client,
            target: p.target.clone(),
            cast: p.cast.clone(),
            pacing: p.paced_pictures.then(|| pacing::Pictures::adaptive(stream)),
            tiles: tiles::Sender::default(),
            in_flight: 0,
            held: Vec::new(),
            last: None,
            dirty: None,
            source,
            decode,
        });
        // A settled page then comes lossless once, where `hirdd` can (decision
        // `cast-lossless-at-rest`).
        self.browser_cast_lossless(&p.target, &p.cast, true);
        Ok(to_value(&TargetBrowserPicturesResult { stream, paced_pictures: p.paced_pictures }))
    }

    /// A frame of a cast shown as pictures: the hub takes it, decodes it off this thread, and
    /// acknowledges it to `hirdd` (as the client would) once decoded, whatever the viewer is
    /// doing, so the screen holds the newest frame when the viewer can take a picture. Returns
    /// whether the cast is one.
    pub(in crate::core) fn browser_pictures_frame(&mut self, target: &TargetId, params: &Value) -> bool {
        let Some(cast) = params.get("cast").and_then(Value::as_str) else { return false };
        let Some((&stream, v)) = self.desktops.browser.iter_mut().find(|(_, v)| &v.target == target && v.cast == cast) else { return false };
        if let Ok(frame) = serde_json::from_value::<TargetBrowserFrame>(params.clone()) {
            v.held.push(frame.seq);
            match base64::engine::general_purpose::STANDARD.decode(frame.data.as_bytes()) {
                // Acknowledged once decoded (or replaced by a newer frame before it was).
                Ok(jpeg) => {
                    // Kept for the window when the cast leaves this path: a JPEG, which any
                    // window draws, never the lossless PNG.
                    if image::guess_format(&jpeg).is_ok_and(|f| f == image::ImageFormat::Jpeg) {
                        v.last = Some(params.clone());
                    }
                    *lock(&v.decode.next) = Some(jpeg);
                    v.decode.ready.notify_one();
                }
                Err(_) => self.browser_pictures_release(stream),
            }
        }
        true
    }

    /// Asks `hirdd` for (or no longer for) a lossless picture once the cast's page settles,
    /// where its `hirdd` can (decision `cast-lossless-at-rest`).
    fn browser_cast_lossless(&mut self, target: &TargetId, cast: &str, lossless: bool) {
        let able = self.targets.get(target).and_then(|t| t.conn.as_ref())
            .is_some_and(|c| c.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::TargetBrowserLossless)));
        if able {
            self.send::<m::TargetBrowserCastLossless>(target, &hird_protocol::TargetBrowserCastLosslessParams { cast: cast.to_owned(), lossless }, Pending::Ignore);
            self.flush(target);
        }
    }

    /// Whether the viewer can take another picture: fewer than [IN_FLIGHT] undrawn and none
    /// still queued for the link.
    fn browser_viewer_ready(v: &BrowserViewer) -> bool {
        v.in_flight < IN_FLIGHT && !v.pacing.as_ref().is_some_and(pacing::Pictures::queued)
    }

    /// Acknowledges `hirdd`'s frames taken so far.
    fn browser_pictures_release(&mut self, stream: StreamId) {
        let Some(v) = self.desktops.browser.get_mut(&stream) else { return };
        if v.held.is_empty() {
            return;
        }
        let (target, cast) = (v.target.clone(), v.cast.clone());
        for seq in std::mem::take(&mut v.held) {
            self.send::<m::TargetBrowserFrameAck>(&target, &TargetBrowserFrameAckParams { cast: cast.clone(), seq }, Pending::Ignore);
        }
        self.flush(&target);
    }

    /// Sends the viewer what changed since its last picture, unless it cannot take more.
    pub(in crate::core) fn browser_pictures(&mut self, stream: StreamId) {
        let Some(v) = self.desktops.browser.get_mut(&stream) else { return };
        if let Some(rect) = v.source.with_screen(hird_rdp::Screen::take_dirty) {
            v.dirty = Some(union(v.dirty, rect));
        }
        if !Self::browser_viewer_ready(v) {
            return;
        }
        let reader = v.source.reader();
        let lean = v.pacing.as_ref().is_some_and(pacing::Pictures::lean);
        let refine_budget = v.pacing.as_ref().and_then(pacing::Pictures::refine_budget);
        let lossless = v.decode.lossless.swap(false, Ordering::AcqRel);
        if !v.tiles.schedule(stream, &mut v.dirty, reader, &self.tx, lean, refine_budget, lossless) {
            self.browser_pictures_close(stream);
            return;
        }
    }

    /// A frame was decoded into the screen: `hirdd` may capture the next (a newer frame
    /// overwrites the screen; the viewer gets the changed tiles when it can take a picture),
    /// and the viewer gets a picture if it can.
    pub(in crate::core) fn browser_pictures_decoded(&mut self, stream: StreamId) {
        self.browser_pictures_release(stream);
        self.browser_pictures(stream);
    }

    /// A picture was encoded for a browser viewer. Returns whether `stream` is one.
    pub(in crate::core) fn browser_pictures_encoded(&mut self, stream: StreamId, generation: &Arc<()>, output: tiles::Output) -> bool {
        let Some(v) = self.desktops.browser.get_mut(&stream) else { return false };
        if !v.tiles.current(generation) {
            return true;
        }
        let Some(c) = self.clients.get(&v.client) else { return true };
        match v.tiles.finish(output, |frame| match &mut v.pacing { Some(p) => p.send(&c.tx, frame), None => c.tx.opaque_data(stream, frame) }) {
            Some(true) => {
                v.in_flight += 1;
                // A second picture may go while the first is drawn.
                self.browser_pictures(stream);
            }
            Some(false) => self.browser_pictures(stream),
            // No partial picture went out: start over with a whole one.
            None => {
                v.tiles = tiles::Sender::default();
                v.dirty = Some(tiles::FULL);
                self.browser_pictures(stream);
            }
        }
        true
    }

    /// `hub/desktop/frameAck` for a browser stream. Returns whether it was one.
    pub(in crate::core) fn browser_pictures_ack(&mut self, client: ClientKey, stream: StreamId) -> bool {
        let Some(v) = self.desktops.browser.get_mut(&stream) else { return false };
        if v.client != client {
            return true;
        }
        v.in_flight = v.in_flight.saturating_sub(1);
        self.browser_pictures(stream);
        true
    }

    /// A paced fragment's credit for a browser stream. Returns whether it was one.
    pub(in crate::core) fn browser_pictures_credit(&mut self, client: ClientKey, stream: StreamId, bytes: &[u8]) -> bool {
        let Some(v) = self.desktops.browser.get_mut(&stream).filter(|v| v.client == client) else { return false };
        if let Some(p) = &mut v.pacing
            && let Some(c) = self.clients.get(&client)
        {
            p.credit(&c.tx, bytes);
            if !p.queued() && v.in_flight < IN_FLIGHT {
                self.browser_pictures(stream);
            }
        }
        true
    }

    /// `hub/desktop/hide` for a browser stream, the cast ended, or its client left.
    /// The window gets the newest frame at once, so a still page is not left on a stale
    /// picture until it repaints (its acknowledgement of a frame the hub already acknowledged
    /// is ignored by `hirdd`).
    pub(in crate::core) fn browser_pictures_close(&mut self, stream: StreamId) {
        let last = self.desktops.browser.get_mut(&stream).and_then(|v| Some((v.client, v.target.clone(), v.last.take()?)));
        self.browser_pictures_drop(|s, _| *s == stream);
        if let Some((client, target, frame)) = last
            && self.clients.contains_key(&client)
        {
            self.send_to(client, Self::routed_notification(&target, hird_protocol::methods::names::TARGET_BROWSER_FRAME, frame));
        }
    }

    /// The cast ended or its window went: its picture stream goes too.
    pub(in crate::core) fn browser_pictures_cast_gone(&mut self, target: &TargetId, cast: &str) {
        self.browser_pictures_drop(|_, v| &v.target == target && v.cast == cast);
    }

    /// A window detached: its browser picture streams go.
    pub(in crate::core) fn browser_pictures_client_gone(&mut self, client: ClientKey) {
        self.browser_pictures_drop(|_, v| v.client == client);
    }

    /// Removes the viewers `gone` picks, acknowledging the frames they held so `hirdd` goes on.
    fn browser_pictures_drop(&mut self, gone: impl Fn(&StreamId, &BrowserViewer) -> bool) {
        let streams: Vec<StreamId> = self.desktops.browser.iter().filter(|(s, v)| gone(s, v)).map(|(s, _)| *s).collect();
        for stream in streams {
            let Some(v) = self.desktops.browser.remove(&stream) else { continue };
            for seq in &v.held {
                self.send::<m::TargetBrowserFrameAck>(&v.target, &TargetBrowserFrameAckParams { cast: v.cast.clone(), seq: *seq }, Pending::Ignore);
            }
            self.browser_cast_lossless(&v.target, &v.cast, false);
            if !v.held.is_empty() {
                self.flush(&v.target);
            }
        }
    }

    /// Approximate tiles made exact once the page is quiet (the desktop's idle refinement).
    pub(in crate::core) fn browser_pictures_refine(&mut self, now: Instant) {
        let quiet: Vec<StreamId> = self.desktops.browser.iter().filter(|(_, v)| v.in_flight == 0 && v.tiles.ready(now)).map(|(s, _)| *s).collect();
        for stream in quiet {
            self.browser_pictures(stream);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// The caret cycle (decision `cast-lossless-at-rest`): a page of text, its lossless picture,
    /// then a JPEG where only a caret blinked. Only the caret's tile changes on the screen; the
    /// rest stays as the lossless picture had it, though the JPEG's noise differs everywhere.
    #[test]
    fn after_a_lossless_picture_a_jpeg_changes_only_what_the_page_changed() {
        let source = hird_rdp::ScreenSource::default();
        let mut applied = Applied::default();
        // Text-like stripes in every tile: a JPEG rings around them.
        let text = |x: u32, y: u32| if (x / 3 + y / 5) % 4 == 0 { [20, 20, 20] } else { [250, 250, 250] };
        let caret = |x: u32, y: u32| if (300..302).contains(&x) && (150..170).contains(&y) { [0, 0, 0] } else { text(x, y) };
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, text)));
        source.with_screen(|s| s.take_dirty());
        assert!(apply_picture(&source, &mut applied, &png(320, 200, text)), "the lossless picture fixes the noise");
        let exact = source.with_screen(|s| s.rgba.clone());
        source.with_screen(|s| s.take_dirty());
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, caret)));
        let dirty = source.with_screen(|s| s.take_dirty()).unwrap();
        assert_eq!(dirty, hird_rdp::Rect { left: 256, top: 128, right: 320, bottom: 192 }, "the caret's tile only");
        let now = source.with_screen(|s| s.rgba.clone());
        let tile = |x: usize, y: usize| (y * 320 + x) * 4;
        assert_eq!(now[tile(10, 10)..tile(10, 10) + 4], exact[tile(10, 10)..tile(10, 10) + 4], "the rest stays lossless");
        assert_ne!(now[tile(300, 160)..tile(300, 160) + 4], exact[tile(300, 160)..tile(300, 160) + 4], "the caret shows");
        // The caret blinks back: again only its tile, from the JPEG before.
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, text)));
        assert_eq!(source.with_screen(|s| s.take_dirty()), Some(dirty));
    }

    /// A toast a lossless picture caught and no JPEG showed: once it goes, the next JPEG takes
    /// it off the screen though it matches the JPEG before (decision `cast-lossless-at-rest`).
    #[test]
    fn what_only_a_lossless_picture_showed_goes_with_the_next_jpeg() {
        let source = hird_rdp::ScreenSource::default();
        let mut applied = Applied::default();
        let text = |x: u32, y: u32| if (x / 3 + y / 5) % 4 == 0 { [20, 20, 20] } else { [250, 250, 250] };
        let toast = |x: u32, y: u32| if (20..120).contains(&x) && (20..50).contains(&y) { [40, 90, 200] } else { text(x, y) };
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, text)));
        source.with_screen(|s| s.take_dirty());
        assert!(apply_picture(&source, &mut applied, &png(320, 200, toast)), "the lossless picture shows the toast");
        source.with_screen(|s| s.take_dirty());
        // The toast went: the JPEG is the one before, tile for tile.
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, text)));
        let dirty = source.with_screen(|s| s.take_dirty()).expect("the toast's tiles");
        assert!(dirty.left == 0 && dirty.top == 0 && dirty.right >= 128 && dirty.bottom <= 128, "the toast's tiles only: {dirty:?}");
        let px = source.with_screen(|s| { let i = (35 * 320 + 60) * 4; [s.rgba[i], s.rgba[i + 1], s.rgba[i + 2]] });
        assert_ne!(px, [40, 90, 200], "the toast is gone from the screen");
        // Then it is a JPEG after a JPEG again: nothing changed, nothing stale.
        assert!(!apply_picture(&source, &mut applied, &jpeg(320, 200, text)));
    }

    #[test]
    fn a_frame_marks_only_the_tiles_that_changed() {
        let source = hird_rdp::ScreenSource::default();
        let mut applied = Applied::default();
        let plain = |_, _| [200, 200, 200];
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, plain)));
        assert_eq!(source.with_screen(|s| s.take_dirty()), Some(hird_rdp::Rect { left: 0, top: 0, right: 320, bottom: 200 }), "a first frame is all of it");
        assert!(!apply_picture(&source, &mut applied, &jpeg(320, 200, plain)), "the same picture again changes nothing");
        assert_eq!(source.with_screen(|s| s.take_dirty()), None);
        // A dark square in the third tile of the second row.
        let dot = |x: u32, y: u32| if (140..170).contains(&x) && (70..100).contains(&y) { [0, 0, 0] } else { [200, 200, 200] };
        assert!(apply_picture(&source, &mut applied, &jpeg(320, 200, dot)));
        let r = source.with_screen(|s| s.take_dirty()).unwrap();
        assert!(r.left >= 64 && r.right <= 256 && r.top <= 64 && r.bottom <= 192, "only the tiles around the change: {r:?}");
        assert_eq!((r.left % 64, r.top % 64), (0, 0), "whole tiles");
        // A new size starts over.
        assert!(apply_picture(&source, &mut applied, &jpeg(100, 80, plain)));
        assert_eq!(source.with_screen(|s| (s.width, s.height, s.take_dirty())), (100, 80, Some(hird_rdp::Rect { left: 0, top: 0, right: 100, bottom: 80 })));
    }

    #[test]
    fn something_that_is_not_a_jpeg_changes_nothing() {
        let source = hird_rdp::ScreenSource::default();
        assert!(!apply_picture(&source, &mut Applied::default(), b"not a picture"));
        assert_eq!(source.with_screen(|s| (s.width, s.take_dirty())), (0, None));
    }
}
