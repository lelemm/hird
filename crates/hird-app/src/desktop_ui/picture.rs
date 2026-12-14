//! Decode and prepare only the changed pixels on a worker. One unacknowledged
//! picture (possibly many rectangles) per viewer bounds the queue. Dropping a view drops its receiver.
use super::*;
use hird_protocol::StreamId;
use std::sync::mpsc::{self, Receiver, Sender};

#[cfg(all(test, feature = "wgpu", target_os = "linux"))]
mod bench;
#[cfg(feature = "desktop")]
mod media;
#[cfg(feature = "desktop")]
pub(crate) use media::finish_video_workers;

struct Patch {
    header: DesktopFrame,
    image: egui::ColorImage,
}
fn decode(
    decoder: &mut hird_desktop_codec::Decoder,
    bytes: &[Vec<u8>],
    previous: Option<[usize; 2]>,
) -> Option<Patch> {
    let (header, rgba) = crate::desktop_frame::picture(decoder, bytes)?;
    let [w, h] = [header.width as usize, header.height as usize];
    let size = [header.screen_width as usize, header.screen_height as usize];
    let image = egui::ColorImage::from_rgba_premultiplied([w, h], &rgba);
    // Some servers start a new resolution with a partial refresh. Allocate the
    // backing image once here, before handing it to the window thread.
    if previous != Some(size) && size != [w, h] {
        let mut screen = egui::ColorImage::filled(size, egui::Color32::BLACK);
        for (y, row) in image.pixels.chunks_exact(w).enumerate() {
            let start = (y + header.y as usize) * size[0] + header.x as usize;
            screen.pixels[start..start + w].copy_from_slice(row);
        }
        return Some(Patch {
            header,
            image: screen,
        });
    }
    Some(Patch { header, image })
}
struct Worker {
    send: Sender<Vec<Vec<u8>>>,
    recv: Receiver<Option<Patch>>,
}
impl Worker {
    fn start(ctx: egui::Context) -> Option<Self> {
        let (send, rx) = mpsc::channel::<Vec<Vec<u8>>>();
        let (tx, recv) = mpsc::channel();
        std::thread::Builder::new()
            .name("desktop-picture".into())
            .spawn(move || {
                // Several rows of tiles may already be queued before the UI
                // creates its texture. Only the first allocates a full screen.
                let mut previous = None;
                let mut decoder = Default::default();
                while let Ok(bytes) = rx.recv() {
                    let patch = decode(&mut decoder, &bytes, previous);
                    if let Some(p) = &patch {
                        previous =
                            Some([p.header.screen_width.into(), p.header.screen_height.into()]);
                    }
                    if tx.send(patch).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { send, recv })
    }
}

/// One picture stream's decoder worker and texture, for a pane that shows desktop pictures
/// other than the desktop's own (the browser on the target, P748).
#[derive(Default)]
pub(crate) struct Tiles {
    worker: Option<Worker>,
    texture: Option<egui::TextureHandle>,
}

impl Tiles {
    /// Queues one whole picture's pieces for decoding. False if the decoder could not start.
    pub(crate) fn feed(&mut self, ctx: &egui::Context, pieces: Vec<Vec<u8>>) -> bool {
        if self.worker.is_none() {
            self.worker = Worker::start(ctx.clone());
        }
        self.worker.as_ref().is_some_and(|w| w.send.send(pieces).is_ok())
    }

    /// Applies the pictures decoded so far: how many, and whether one was invalid.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) -> (usize, bool) {
        let mut drawn = 0;
        while let Some(patch) = self.worker.as_ref().and_then(|w| w.recv.try_recv().ok()) {
            if !patch.is_some_and(|p| apply(&mut self.texture, ctx, p, "browser-picture")) {
                return (drawn, true);
            }
            drawn += 1;
        }
        (drawn, false)
    }

    pub(crate) fn texture(&self) -> Option<&egui::TextureHandle> {
        self.texture.as_ref()
    }
}

/// Puts a decoded patch on the texture, making it at a new size. False if it cannot.
fn apply(texture: &mut Option<egui::TextureHandle>, ctx: &egui::Context, p: Patch, name: &str) -> bool {
    let h = p.header;
    let size = [usize::from(h.screen_width), usize::from(h.screen_height)];
    let opts = egui::TextureOptions::LINEAR;
    if let Some(texture) = texture.as_mut().filter(|t| t.size() == size) {
        texture.set_partial([h.x.into(), h.y.into()], p.image, opts);
    } else if size == p.image.size && size.iter().all(|&n| n <= ctx.input(|i| i.max_texture_side)) {
        *texture = Some(ctx.load_texture(name, p.image, opts));
    } else {
        return false;
    }
    true
}

#[derive(Default)]
pub(super) struct Picture {
    stream: Option<StreamId>,
    texture: Option<egui::TextureHandle>,
    worker: Option<Worker>,
    #[cfg(feature = "desktop")]
    media: Option<Box<media::Video>>,
}
impl Picture {
    fn apply(&mut self, ctx: &egui::Context, p: Patch) -> bool {
        apply(&mut self.texture, ctx, p, "desktop")
    }
}

pub(super) fn draw(
    ui: &mut Ui,
    app: &mut HirdApp,
    area: Rect,
    connected: bool,
    block: Option<Rect>,
) -> bool {
    let pic = &mut app.ui.desktop.picture;
    let Some(stream) = app.client.desktops.stream else {
        *pic = Picture::default();
        return false;
    };
    if pic.stream != Some(stream) {
        *pic = Picture {
            stream: Some(stream),
            ..Default::default()
        };
    }
    if !connected {
        pic.texture = None;
        pic.worker = None;
        #[cfg(feature = "desktop")]
        {
            pic.media = None;
        }
        return false;
    }
    while let Some((_, bytes)) = app.client.desktops.take_frame() {
        if pic.worker.is_none() {
            pic.worker = Worker::start(ui.ctx().clone());
        }
        if !pic
            .worker
            .as_ref()
            .is_some_and(|w| w.send.send(bytes).is_ok())
        {
            app.client.desktops.error = Some("Could not start the picture decoder.".into());
            return false;
        }
    }
    #[cfg(feature = "desktop")]
    let first = pic.texture.is_none();
    let mut drawn = 0;
    while let Some(patch) = pic.worker.as_ref().and_then(|w| w.recv.try_recv().ok()) {
        if !patch.is_some_and(|p| pic.apply(ui.ctx(), p)) {
            app.client.desktops.error =
                Some("The picture is invalid or too large for this renderer.".into());
            ui.ctx().request_repaint();
            break;
        }
        drawn += 1;
    }
    let Some(texture) = &pic.texture else {
        return false;
    };
    let screen = texture.size_vec2();
    let rect = paint(
        ui,
        texture,
        area,
        app.ui.desktop.layout.actual,
        &app.ui.desktop.input,
    );
    #[cfg(feature = "desktop")]
    {
        if first {
            pic.media = media::Video::developer(ui.ctx()).map(Box::new);
        }
        if let Some(media) = &mut pic.media {
            app.ui.desktop.input.tiles = media.paint(
                ui,
                area,
                rect,
                texture.size(),
                app.client.state.hub.diagnostic_telemetry == Some(true),
            );
        } else {
            app.ui.desktop.input.tiles = Default::default();
        }
    }
    input::pointer(ui, app, rect, area, screen, block);
    for _ in 0..drawn {
        app.client.desktop_ack(stream);
    }
    true
}

fn paint(
    ui: &Ui,
    texture: &egui::TextureHandle,
    area: Rect,
    actual: bool,
    input: &input::Input,
) -> Rect {
    let screen = texture.size_vec2();
    let fit = (area.size() / screen).min_elem();
    let scale = if actual {
        1. / ui.ctx().pixels_per_point()
    } else {
        fit
    };
    let size = screen * scale * input.zoom.max(1.);
    let pan = (size - area.size()).max(egui::Vec2::ZERO) * input.pan;
    let rect = Rect::from_center_size(area.center() - pan, size);
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 0., egui::Color32::BLACK);
    painter.image(
        texture.id(),
        rect,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        egui::Color32::WHITE,
    );
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_first_frame_is_positioned_once_per_resolution() {
        let mut bytes = vec![];
        DesktopFrame {
            screen_width: 4,
            screen_height: 3,
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        }
        .encode_header(&mut bytes);
        bytes.extend(zstd::bulk::compress(&[255; 16], 1).unwrap());
        for previous in [None, Some([8, 8])] {
            let image = decode(
                &mut Default::default(),
                std::slice::from_ref(&bytes),
                previous,
            )
            .unwrap()
            .image;
            assert_eq!(image.size, [4, 3]);
            for (at, pixel) in image.pixels.iter().enumerate() {
                let expected = if [5, 6, 9, 10].contains(&at) {
                    egui::Color32::WHITE
                } else {
                    egui::Color32::BLACK
                };
                assert_eq!(*pixel, expected);
            }
        }
        let patch = decode(&mut Default::default(), &[bytes], Some([4, 3])).unwrap();
        assert_eq!(patch.image.size, [2, 2]);
        assert_eq!([patch.header.x, patch.header.y], [1, 1]);
    }
}
