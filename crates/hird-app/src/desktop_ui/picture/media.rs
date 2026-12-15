//! Viewer-local textures. The source and textures are owned by Picture, so
//! changing viewers, hiding, or losing the connection retires both together.
use super::input::Tiles;
#[cfg(feature = "wgpu")]
use crate::desktop_ui::native_video::{Binding, NativeImage, Uploads};
use crossbeam_utils::{
    atomic::AtomicCell,
    sync::{Parker, Unparker},
};
use egui::{Color32, ColorImage, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2};
use hird_core::desktop_media::{
    self as media, MAX_STREAMS, MediaLayer, Placement, Presentation, Synthetic, Viewport,
};
use std::{
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};

// Hide/detach only signals the worker. Retain its handle until it has
// actually left the graphics driver, including the hide-then-quit case.
thread_local! {
    static WORKERS: std::cell::RefCell<Vec<thread::JoinHandle<()>>> = const {std::cell::RefCell::new(Vec::new())};
}

/// Called only after the window event loop (or offscreen run) has finished.
pub(crate) fn finish_video_workers() {
    for worker in WORKERS.take() {
        let _ = worker.join();
    }
}

pub(super) struct Video {
    shared: Arc<Shared>,
    worker: Unparker,
    pub(super) slots: Vec<Slot>,
    desktop_placement: Option<Placement>,
}

#[derive(Default)]
struct Shared {
    pending: [AtomicCell<Option<Box<Change>>>; MAX_STREAMS],
    stopped: AtomicBool,
    sample: AtomicU64,
    #[cfg(feature = "wgpu")]
    projected_width: [std::sync::atomic::AtomicI32; MAX_STREAMS],
    #[cfg(all(test, feature = "wgpu", target_os = "linux"))]
    produced: AtomicU64,
    #[cfg(all(test, feature = "wgpu", target_os = "linux"))]
    pool_peak: AtomicU64,
}

const _: () = assert!(AtomicCell::<Option<Box<Change>>>::is_lock_free());

type Stamp = (u64, Duration, Instant);

enum Change {
    Frame(ColorImage, Stamp),
    #[cfg(feature = "wgpu")]
    Native(NativeImage, Stamp),
    Paused,
    Clear,
}

impl Change {
    fn stamp(&self) -> Option<Stamp> {
        match self {
            Self::Frame(_, stamp) => Some(*stamp),
            #[cfg(feature = "wgpu")]
            Self::Native(_, stamp) => Some(*stamp),
            _ => None,
        }
    }
    fn prepare(frame: &media::Frame) -> Self {
        let size = [frame.width as usize, frame.height as usize];
        // Opaque RGBA needs no alpha conversion. Color32 has stricter
        // alignment than u8, so do the one copy on this worker.
        let image = ColorImage::from_rgba_premultiplied(size, &frame.rgba);
        Self::Frame(image, (frame.sequence, frame.timestamp, frame.ready))
    }
}

impl Shared {
    fn run(&self, ctx: &egui::Context, config: Synthetic, parker: &Parker) {
        let worker = parker.unparker().clone();
        let Ok(mut layer) = MediaLayer::synthetic(config, Arc::new(move || worker.unpark())) else {
            return;
        };
        #[cfg(feature = "wgpu")]
        let mut uploads = Uploads::new(ctx);
        loop {
            parker.park();
            if self.stopped.load(Acquire) {
                return;
            }
            let mut batch: [Option<Change>; MAX_STREAMS] = Default::default();
            for (index, output) in batch.iter_mut().enumerate().take(config.streams) {
                let Some(update) = layer.take(index) else {
                    continue;
                };
                #[cfg(feature = "wgpu")]
                if !matches!(update, Presentation::Frame(_))
                    && let Some(gpu) = &mut uploads
                {
                    gpu.clear(index);
                }
                *output = Some(match update {
                    Presentation::Frame(frame) => {
                        #[cfg(feature = "wgpu")]
                        let change = if let Some(gpu) = &mut uploads {
                            Change::Native(
                                gpu.upload(
                                    index,
                                    &frame,
                                    self.projected_width[index].load(Relaxed),
                                ),
                                (frame.sequence, frame.timestamp, frame.ready),
                            )
                        } else {
                            Change::prepare(&frame)
                        };
                        #[cfg(not(feature = "wgpu"))]
                        let change = Change::prepare(&frame);
                        layer.recycle(index, frame.generation, frame.rgba);
                        change
                    }
                    Presentation::Paused => Change::Paused,
                    Presentation::Clear => Change::Clear,
                });
            }
            #[cfg(feature = "wgpu")]
            if batch.iter().any(|c| matches!(c, Some(Change::Native(..))))
                && uploads.as_mut().is_some_and(|gpu| !gpu.finish())
            {
                for pending in &self.pending {
                    pending.store(Some(Box::new(Change::Clear)));
                }
                ctx.request_repaint();
                return;
            }
            #[cfg(all(test, feature = "wgpu", target_os = "linux"))]
            if let Some(gpu) = &uploads {
                self.pool_peak.fetch_max(gpu.texture_bytes(), Relaxed);
            }
            let mut notify = false;
            for (pending, change) in self.pending.iter().zip(batch) {
                if let Some(update) = change {
                    notify |= pending.swap(Some(Box::new(update))).is_none();
                }
            }
            #[cfg(all(test, feature = "wgpu", target_os = "linux"))]
            self.produced.store(
                (0..config.streams).map(|i| layer.produced(i)).sum(),
                Relaxed,
            );
            if notify {
                // A zero-delay egui request would schedule an extra settling pass.
                ctx.request_repaint_after(Duration::from_nanos(1));
            }
            let us = self.sample.swap(0, Relaxed);
            if us != 0 {
                eprintln!("desktop media ready to texture queue {us} us");
            }
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Release);
        self.worker.unpark();
    }
}

#[derive(Default)]
pub(super) struct Slot {
    texture: Option<TextureHandle>,
    #[cfg(feature = "wgpu")]
    native: Option<Binding>,
    dimensions: Option<[u32; 2]>,
    tile: Option<Rect>,
    #[cfg(test)]
    pub(super) stamp: Option<Stamp>,
}

fn bounds(r: Rect) -> media::Rect {
    media::Rect {
        x: r.min.x,
        y: r.min.y,
        w: r.width(),
        h: r.height(),
    }
}

fn rect(r: media::Rect) -> Rect {
    Rect::from_min_size(pos2(r.x, r.y), vec2(r.w, r.h))
}

impl Video {
    pub(super) fn developer(ctx: &egui::Context) -> Option<Self> {
        let value = std::env::var("HIRD_DESKTOP_MEDIA").ok()?;
        Self::demo(ctx, &value)
    }

    pub(super) fn demo(ctx: &egui::Context, value: &str) -> Option<Self> {
        let overlay = value == "overlay";
        let streams = if overlay { 1 } else { value.parse().ok()? };
        if !(1..=MAX_STREAMS).contains(&streams) {
            return None;
        }
        Self::new(
            ctx,
            Synthetic {
                streams,
                ..Default::default()
            },
            overlay,
        )
        .ok()
    }

    pub(super) fn new(
        ctx: &egui::Context,
        config: Synthetic,
        overlay: bool,
    ) -> std::io::Result<Self> {
        let ctx = ctx.clone();
        let shared = Arc::<Shared>::default();
        let state = shared.clone();
        let parker = Parker::new();
        let worker = parker.unparker().clone();
        let handle = thread::Builder::new()
            .name("desktop-video".into())
            .spawn(move || state.run(&ctx, config, &parker))?;
        WORKERS.with_borrow_mut(|workers| {
            workers.retain(|w| !w.is_finished());
            workers.push(handle);
        });
        Ok(Self {
            shared,
            worker,
            slots: (0..config.streams).map(|_| Slot::default()).collect(),
            desktop_placement: overlay.then_some(Placement::Desktop {
                rect: media::Rect {
                    x: 128.,
                    y: 96.,
                    w: 640.,
                    h: 360.,
                },
                clip: Some(media::Rect {
                    x: 160.,
                    y: 96.,
                    w: 608.,
                    h: 360.,
                }),
            }),
        })
    }

    #[cfg(all(test, feature = "wgpu", target_os = "linux"))]
    pub(super) fn stats(&self) -> (u64, u64) {
        (
            self.shared.produced.load(Relaxed),
            self.shared.pool_peak.load(Relaxed) / 1024,
        )
    }

    pub(super) fn paint(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        picture: Rect,
        screen: [usize; 2],
        telemetry: bool,
    ) -> Tiles {
        let mut tiles = Tiles::default();
        let view = Viewport {
            area: bounds(area),
            picture: bounds(picture),
            desktop: screen.map(|n| u32::try_from(n).expect("validated desktop dimensions")),
            turns: 0,
        };
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some(update) = self.shared.pending[index].take() {
                let measure = update
                    .stamp()
                    .filter(|(seq, _, _)| telemetry && seq % 300 == 0);
                slot.apply(ui.ctx(), *update);
                if let Some((_, _, ready)) = measure {
                    self.shared.sample.store(
                        u64::try_from(ready.elapsed().as_micros()).unwrap_or(u64::MAX),
                        Relaxed,
                    );
                }
            }
            let Some(dimensions) = slot.dimensions else {
                continue;
            };
            let placement = if let Some(placement) = self.desktop_placement {
                placement
            } else {
                let tile = slot.tile.get_or_insert_with(|| {
                    let size = vec2(16., 9.) * (area.width() / 40.).min(area.height() / 22.5);
                    let offset = vec2(
                        if index % 2 == 0 { 0.05 } else { 0.55 },
                        if index < 2 { 0.05 } else { 0.55 },
                    );
                    Rect::from_min_size(area.min + area.size() * offset, size)
                });
                let (position, dragging) = floating(ui, index, area, *tile);
                *tile = position;
                tiles.bounds[index] = Some(*tile);
                tiles.dragging |= dragging;
                Placement::Floating(bounds(*tile))
            };
            if let Some(mapped) = placement.map(view, dimensions) {
                #[cfg(feature = "wgpu")]
                {
                    let width = if mapped.turns % 2 == 0 {
                        mapped.dest.w
                    } else {
                        mapped.dest.h
                    };
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "Ceil to whole physical pixels; the saturating cast keeps oversized views at full resolution."
                    )]
                    let target = (width * ui.ctx().pixels_per_point()).ceil() as i32;
                    self.shared.projected_width[index].store(target, Relaxed);
                }
                if let Some(id) = slot.id() {
                    draw(ui.painter(), id, mapped);
                } else {
                    let p = ui.painter().with_clip_rect(rect(mapped.clip));
                    p.rect_filled(rect(mapped.dest), 0., ui.visuals().extreme_bg_color);
                    p.text(
                        rect(mapped.clip).center(),
                        egui::Align2::CENTER_CENTER,
                        "Paused",
                        egui::FontId::default(),
                        ui.visuals().weak_text_color(),
                    );
                }
            }
        }
        tiles
    }
}

impl Slot {
    fn id(&self) -> Option<egui::TextureId> {
        #[cfg(feature = "wgpu")]
        if let Some(binding) = &self.native {
            return Some(binding.id);
        }
        self.texture.as_ref().map(TextureHandle::id)
    }

    fn apply(&mut self, ctx: &egui::Context, update: Change) {
        #[cfg(test)]
        {
            self.stamp = update.stamp();
        }
        #[cfg(feature = "wgpu")]
        {
            if let Change::Native(image, _) = update {
                self.dimensions = Some([image.texture.width(), image.texture.height()]);
                self.native = Some(Binding::new(image));
                self.texture = None;
                return;
            }
            self.native = None;
        }
        let Change::Frame(image, _) = update else {
            self.texture = None;
            if matches!(update, Change::Clear) {
                self.dimensions = None;
                self.tile = None;
            }
            return;
        };
        let size = image.size;
        self.dimensions = Some(size.map(|n| u32::try_from(n).expect("validated size")));
        if let Some(texture) = self.texture.as_mut().filter(|t| t.size() == size) {
            texture.set_partial([0, 0], image, TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture("desktop-video", image, TextureOptions::LINEAR));
        }
    }
}

fn floating(ui: &mut Ui, index: usize, area: Rect, tile: Rect) -> (Rect, bool) {
    let mut r = rect(bounds(tile).clamped(bounds(area)));
    let id = ui.scope_id().with(("video", index));
    let drag = ui
        .interact(r, id, egui::Sense::drag())
        .on_hover_cursor(egui::CursorIcon::Grab);
    let handle = Rect::from_min_max(r.max - vec2(20., 20.), r.max);
    let resize = ui
        .interact(handle, id.with("size"), egui::Sense::drag())
        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
    if resize.dragged() {
        let width = (r.width() + resize.drag_delta().x)
            .max(96.)
            .min(area.right() - r.left())
            .min((area.bottom() - r.top()) * 16. / 9.);
        r = Rect::from_min_size(r.min, vec2(width, width * 9. / 16.));
    } else if drag.dragged() {
        r = r.translate(drag.drag_delta());
    }
    (
        rect(bounds(r).clamped(bounds(area))),
        drag.dragged() || drag.drag_stopped() || resize.dragged() || resize.drag_stopped(),
    )
}

fn draw(painter: &egui::Painter, id: egui::TextureId, mapped: media::Mapped) {
    painter
        .with_clip_rect(rect(mapped.clip))
        .add(mesh(id, mapped));
}

fn mesh(id: egui::TextureId, mapped: media::Mapped) -> egui::Mesh {
    let mut mesh = egui::Mesh::with_texture(id);
    mesh.add_rect_with_uv(
        rect(mapped.dest),
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        Color32::WHITE,
    );
    for vertex in &mut mesh.vertices {
        for _ in 0..mapped.turns {
            vertex.uv = pos2(vertex.uv.y, 1. - vertex.uv.x);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32) -> media::Frame {
        media::Frame {
            generation: 1,
            sequence: 1,
            timestamp: Duration::ZERO,
            ready: Instant::now(),
            width,
            height,
            format: media::PixelFormat::Rgba8Opaque,
            rgba: vec![255; (width * height * 4) as usize],
        }
    }

    #[test]
    fn quarter_turns_rotate_texture_inside_the_mapped_bounds() {
        let dest = media::Rect {
            x: 10.,
            y: 15.,
            w: 50.,
            h: 80.,
        };
        for (turns, uv) in [
            (0, pos2(0., 0.)),
            (1, pos2(0., 1.)),
            (2, pos2(1., 1.)),
            (3, pos2(1., 0.)),
        ] {
            let m = mesh(
                egui::TextureId::Managed(1),
                media::Mapped {
                    dest,
                    clip: dest,
                    turns,
                },
            );
            let tl = m.vertices.iter().find(|v| v.pos == pos2(10., 15.)).unwrap();
            assert_eq!(tl.uv, uv);
        }
    }

    #[test]
    fn move_reuse_resize_pause_clear() {
        let ctx = egui::Context::default();
        let mut slot = Slot::default();
        let frame1 = frame(32, 16);
        let first = Change::prepare(&frame1);
        let Change::Frame(ref image, _) = first else {
            unreachable!()
        };
        let ptr = image.pixels.as_ptr();
        slot.apply(&ctx, first);
        let id = slot.texture.as_ref().unwrap().id();
        let deltas = || {
            let mut delta = ctx.tex_manager().write().take_delta();
            (
                std::mem::take(&mut delta.set),
                std::mem::take(&mut delta.free),
            )
        };
        let updates = deltas();
        let egui::ImageData::Color(first) = &updates.0[&id][0].image;
        assert_eq!(first.pixels.as_ptr(), ptr);
        slot.apply(&ctx, Change::prepare(&frame(32, 16)));
        assert_eq!(deltas().0[&id][0].pos, Some([0, 0]));
        slot.apply(&ctx, Change::prepare(&frame(16, 32)));
        assert!(deltas().1.contains(&id));
        let id = slot.texture.as_ref().unwrap().id();
        slot.apply(&ctx, Change::Paused);
        assert!(deltas().1.contains(&id));
        assert_eq!(slot.dimensions, Some([16, 32]));
        assert!(slot.texture.is_none());
        slot.apply(&ctx, Change::Clear);
        assert!(slot.dimensions.is_none());
    }

    #[test]
    fn tile_can_move_and_resize_without_changing_area() {
        use egui::{Event, PointerButton};
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(pos2(0., 0.), vec2(500., 400.));
        let mut tile = Rect::from_min_size(pos2(30., 30.), vec2(160., 90.));
        let mut pass = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    events,
                    ..Default::default()
                },
                |ui| {
                    tile = floating(ui, 0, area, tile).0;
                },
            );
            out.textures_delta.clear();
            tile
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        let start = pass(vec![]);
        for (p, resizing) in [(start.center(), false), (start.max + vec2(18., 18.), true)] {
            pass(vec![Event::PointerMoved(p)]);
            pass(vec![button(p, true)]);
            let moved = p + vec2(20., 20.);
            pass(vec![Event::PointerMoved(moved)]);
            let result = pass(vec![button(moved, false)]);
            assert_eq!(result.min, start.min + vec2(20., 20.));
            assert_eq!(result.width(), if resizing { 180. } else { 160. });
        }
    }
}
