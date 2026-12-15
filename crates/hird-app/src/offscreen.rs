//! `--screenshots <dir> --offscreen`: the screenshot run without a window. The app's frames go
//! through egui's wgpu renderer into a texture of the window's screenshot size (1600 × 1000
//! pixels), so the pictures do not depend on the display (WSLg may offer a monitor narrower
//! than the window). The same [`crate::screenshot::Shots`] drives the scenes; its screenshot
//! requests are answered here from the texture.

use std::process::ExitCode;
use std::sync::Arc;

use eframe::{egui, egui_wgpu, wgpu};

use crate::Launch;
use crate::app::HirdApp;

/// Seconds between frames: Shots waits for both frames and time to let scenes settle.
const FRAME: f64 = 1.0 / 30.0;
/// A run that never ends is stopped.
const MAX_FRAMES: u64 = 200_000;

pub(crate) struct Gpu {
    size: [u32; 2],
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Arc<egui::epaint::mutex::RwLock<egui_wgpu::Renderer>>,
    texture: wgpu::Texture,
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Gpu {
    pub(crate) async fn new(size: [u32; 2], software: bool) -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = if cfg!(windows) { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN | wgpu::Backends::GL };
        let instance = wgpu::Instance::new(descriptor);
        let mut options = wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::LowPower, force_fallback_adapter: software, compatible_surface: None, ..Default::default() };
        let adapter = match instance.request_adapter(&options).await {
            Ok(a) => a,
            Err(_) => {
                options.force_fallback_adapter = false;
                instance.request_adapter(&options).await.map_err(err)?
            }
        };
        #[cfg(test)]
        eprintln!("Adapter {:?}", adapter.get_info().device_type);
        let (device, queue) = adapter.request_device(&wgpu::DeviceDescriptor::default()).await.map_err(err)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("HIRD offscreen screenshot"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let renderer = egui_wgpu::Renderer::new(&device, FORMAT, Default::default());
        Ok(Self { size, device, queue, renderer: Arc::new(egui::epaint::mutex::RwLock::new(renderer)), texture })
    }

    /// Takes the frame's texture changes (every frame, so the font atlas stays whole).
    pub(crate) fn textures(&mut self, delta: &egui::TexturesDelta) {
        for (id, d) in &delta.set {
            for d in d {
                self.renderer.write().update_texture(&self.device, &self.queue, *id, d);
            }
        }
    }

    pub(crate) fn free(&mut self, delta: &egui::TexturesDelta) {
        for id in &delta.free {
            self.renderer.write().free_texture(id);
        }
    }

    fn render(&mut self, ctx: &egui::Context, shapes: Vec<egui::epaint::ClippedShape>, ppp: f32) -> (wgpu::CommandEncoder, Vec<wgpu::CommandBuffer>) {
        let paint = ctx.tessellate(shapes, ppp);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.size, pixels_per_point: ppp };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let jobs = self.renderer.write().update_buffers(&self.device, &self.queue, &mut encoder, &paint, &screen);
        let view = self.texture.create_view(&Default::default());
        {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })];
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &attachments, ..Default::default() });
            self.renderer.read().render(&mut pass.forget_lifetime(), &paint, &screen);
        }
        (encoder, jobs)
    }

    fn wait(&self, submission: wgpu::SubmissionIndex, buffer: &wgpu::Buffer) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(err)?;
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .map_err(err)?
            .map_err(err)?;
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn install_video(
        &self,
        ctx: &egui::Context,
    ) -> Arc<crate::desktop_ui::native_video::Gpu> {
        crate::desktop_ui::native_video::install(ctx, &self.device, &self.queue, &self.renderer)
    }

    /// Read only the instrumented rows, with the GPU wait outside UI timing.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn sample(
        &mut self,
        ctx: &egui::Context,
        shapes: Vec<egui::epaint::ClippedShape>,
        ppp: f32,
        rows: &[u32],
    ) -> (std::time::Instant, std::time::Instant, Vec<u8>) {
        let (mut encoder, jobs) = self.render(ctx, shapes, ppp);
        let stride = self.size[0] * 4;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pattern rows"),
            size: u64::from(stride) * rows.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (i, &y) in rows.iter().enumerate() {
            let mut src = self.texture.as_image_copy();
            src.origin.y = y;
            encoder.copy_texture_to_buffer(
                src,
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: i as u64 * u64::from(stride),
                        ..Default::default()
                    },
                },
                wgpu::Extent3d {
                    width: self.size[0],
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        let submission = self
            .queue
            .submit(jobs.into_iter().chain(std::iter::once(encoder.finish())));
        let submitted = std::time::Instant::now();
        self.wait(submission, &buffer).unwrap();
        (
            submitted,
            std::time::Instant::now(),
            buffer.slice(..).get_mapped_range().unwrap().to_vec(),
        )
    }

    /// Paints the frame and reads it back.
    pub(crate) fn picture(&mut self, ctx: &egui::Context, shapes: Vec<egui::epaint::ClippedShape>, ppp: f32) -> Result<egui::ColorImage, String> {
        let (mut encoder, jobs) = self.render(ctx, shapes, ppp);
        let row = self.size[0] * 4;
        let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("HIRD offscreen readback"),
            size: u64::from(stride) * u64::from(self.size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: Some(self.size[1]) } },
            wgpu::Extent3d { width: self.size[0], height: self.size[1], depth_or_array_layers: 1 },
        );
        let submission = self.queue.submit(jobs.into_iter().chain(std::iter::once(encoder.finish())));
        self.wait(submission, &buffer)?;
        let pixels = buffer.slice(..).get_mapped_range().map_err(err)?;
        let size = self.size.map(|axis| axis as usize);
        if stride == row {
            return Ok(egui::ColorImage::from_rgba_unmultiplied(size, &pixels));
        }
        let mut packed = Vec::with_capacity(size[0] * size[1] * 4);
        for scanline in pixels.chunks_exact(stride as usize) {
            packed.extend_from_slice(&scanline[..row as usize]);
        }
        Ok(egui::ColorImage::from_rgba_unmultiplied(size, &packed))
    }
}

/// Runs the screenshot scenes offscreen.
pub(crate) fn run(launch: Launch) -> ExitCode {
    match pollster::block_on(run_async(launch)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hird: offscreen screenshots: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_async(launch: Launch) -> Result<(), String> {
    let size = launch.shots.as_ref().map_or_else(crate::screenshot::window_px, crate::screenshot::Shots::offscreen_pixels);
    let mut gpu = Gpu::new(size, true).await?;
    let ctx = egui::Context::default();
    let mut app = HirdApp::from_ctx(&ctx, launch);
    let native_ppp = 1.0_f32;
    for frame in 0..MAX_FRAMES {
        // The integration's job: the screen in points at the zoom the scene chose.
        let ppp = native_ppp * ctx.zoom_factor();
        let viewport = app.shots.as_ref().and_then(crate::screenshot::Shots::viewport_override)
            .unwrap_or_else(|| egui::vec2(size[0] as f32 / ppp, size[1] as f32 / ppp));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport);
        let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(frame as f64 * FRAME), focused: true, ..Default::default() };
        let v = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
        v.native_pixels_per_point = Some(native_ppp);
        v.focused = Some(true);
        let out = ctx.run_ui(raw, |ui| {
            app.upkeep(ui.ctx());
            app.browsers.finish_file_jobs();
            app.paint_window(ui);
        });
        let egui::FullOutput { shapes, mut textures_delta, viewport_output, pixels_per_point, .. } = out;
        gpu.textures(&textures_delta);
        let mut shots = Vec::new();
        let mut close = false;
        for (_, vp) in viewport_output {
            for cmd in vp.commands {
                match cmd {
                    egui::ViewportCommand::Screenshot(cb) => shots.push(cb),
                    egui::ViewportCommand::Close => close = true,
                    _ => {}
                }
            }
        }
        if !shots.is_empty() {
            let img = Arc::new(gpu.picture(&ctx, shapes, pixels_per_point)?);
            for cb in shots {
                cb.complete(img.clone());
            }
        }
        gpu.free(&textures_delta);
        textures_delta.clear();
        if close {
            return Ok(());
        }
    }
    Err("the scenes did not finish".into())
}
