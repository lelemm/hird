//! Native video storage for the active wgpu renderer only. Upload on the
//! worker and register the completed texture on the renderer's UI thread.
use eframe::{egui_wgpu::Renderer, wgpu};
use egui::{Context, Id, TextureId, epaint::mutex::RwLock};
use hird_core::desktop_media::{Frame, MAX_STREAMS, half, reduction};
use std::sync::{Arc, Weak};

pub(crate) struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Arc<RwLock<Renderer>>,
}

fn key() -> Id {
    Id::unique("desktop-video-gpu")
}

// Picture and other background jobs retain Context clones after the
// window closes. None should become the last owner of a graphics device.
pub(crate) fn install(
    ctx: &Context,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Arc<RwLock<Renderer>>,
) -> Arc<Gpu> {
    let owner = Arc::new(Gpu {
        device: device.clone(),
        queue: queue.clone(),
        renderer: renderer.clone(),
    });
    ctx.data_mut(|d| d.insert_temp(key(), Arc::downgrade(&owner)));
    owner
}

pub(super) struct NativeImage {
    gpu: Arc<Gpu>,
    pub(super) texture: Arc<wgpu::Texture>,
}

pub(super) struct Uploads {
    gpu: Arc<Gpu>,
    pool: [Vec<Arc<wgpu::Texture>>; MAX_STREAMS],
    generations: [Option<u64>; MAX_STREAMS],
    previous: Option<wgpu::SubmissionIndex>,
    scratch: Vec<u8>,
}

impl Uploads {
    pub(super) fn new(ctx: &Context) -> Option<Self> {
        Some(Self {
            gpu: ctx.data(|d| d.get_temp::<Weak<Gpu>>(key()))?.upgrade()?,
            pool: Default::default(),
            generations: Default::default(),
            previous: None,
            scratch: Vec::new(),
        })
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn texture_bytes(&self) -> u64 {
        self.pool
            .iter()
            .flatten()
            .map(|t| u64::from(t.width()) * u64::from(t.height()) * 4)
            .sum()
    }

    pub(super) fn clear(&mut self, index: usize) {
        self.pool[index].clear();
        self.scratch = Vec::new();
    }

    pub(super) fn upload(&mut self, index: usize, f: &Frame, projected_width: i32) -> NativeImage {
        // Only reduce when the destination cannot use the finer samples.
        // The first frame and actual-size views upload at source resolution.
        let factor = reduction(f.width, f.height, projected_width);
        let rgba = if factor == 1 {
            &f.rgba[..]
        } else {
            let len = f.rgba.len() / 4;
            let extra = if factor == 4 { len / 4 } else { 0 };
            self.scratch.resize(len + extra, 0);
            let (first, second) = self.scratch.split_at_mut(len);
            half(&f.rgba, first, f.width as usize);
            if factor == 4 {
                half(first, second, f.width as usize / 2);
                &*second
            } else {
                &*first
            }
        };
        let size = wgpu::Extent3d {
            width: f.width / factor,
            height: f.height / factor,
            depth_or_array_layers: 1,
        };
        let pool = &mut self.pool[index];
        if self.generations[index].replace(f.generation) != Some(f.generation)
            || pool.first().is_some_and(|t| t.size() != size)
        {
            pool.clear();
        }
        // At most three pins outside the pool (on screen, being bound and
        // pending) plus the upload in progress. A texture is writable only
        // when all pins are gone. In particular the one painted by egui
        // stays pinned through the UI queue submit and until replacement.
        let texture = if let Some(t) = pool.iter().find(|t| Arc::strong_count(t) == 1) {
            t.clone()
        } else {
            let texture = Arc::new(self.gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("desktop-video"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }));
            pool.push(texture.clone());
            texture
        };
        self.gpu.queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: None,
            },
            size,
        );
        NativeImage {
            gpu: self.gpu.clone(),
            texture,
        }
    }

    // Submit before publication. Queue order protects reads on the UI
    // submission. Wait only for the previous batch to bound staging memory
    // even if presentation stops. The UI never waits for this fence.
    pub(super) fn finish(&mut self) -> bool {
        let Some(submission) = self.previous.replace(self.gpu.queue.submit([])) else {
            return true;
        };
        self.gpu
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(std::time::Duration::from_secs(2)),
            })
            .is_ok()
    }
}

pub(super) struct Binding {
    pub(super) id: TextureId,
    renderer: Arc<RwLock<Renderer>>,
    _texture: Arc<wgpu::Texture>,
}

impl Binding {
    pub(super) fn new(image: NativeImage) -> Self {
        let NativeImage { gpu, texture } = image;
        let id = gpu.renderer.write().register_native_texture(
            &gpu.device,
            &texture.create_view(&Default::default()),
            wgpu::FilterMode::Linear,
        );
        Self {
            id,
            renderer: gpu.renderer.clone(),
            _texture: texture,
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.renderer.write().free_texture(&self.id);
    }
}
