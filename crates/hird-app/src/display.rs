//! Starting the window on the chosen renderer, and falling back (D128).
//!
//! Before the window exists the display file is read, a start is planned
//! ([`hird_core::display::plan`]), and a "starting with X" marker is written. The window is then
//! created on X; if eframe returns an error before a first frame (no adapter, no OpenGL context,
//! …) it is created again, in this process, on the plan's fallback — software rendering,
//! Direct3D 12 on WARP on Windows. The first frame clears the marker, so a marker found at the
//! next start means X took the process down, and that start goes straight to software and says
//! why. What actually runs (renderer, backend, adapter, the reason for a fallback) is recorded
//! for Settings; it is never silent.
//!
//! `HIRD_RENDERER=<id>` (or `--renderer <id>`) overrides the stored choice for one start;
//! `HIRD_RENDERER_FAIL=1` makes the first attempt fail, to test the fallback for real.

#[cfg(feature = "desktop")]
use std::cell::RefCell;
use std::path::PathBuf;
#[cfg(feature = "desktop")]
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hird_core::display::{Built, DisplayFile, InUse, Renderer};
#[cfg(feature = "desktop")]
use hird_core::display::{Host, Plan};

/// The renderers compiled into this build.
pub(crate) fn built() -> Built {
    Built {
        glow: cfg!(feature = "glow"),
        wgpu: cfg!(feature = "wgpu"),
        #[cfg(all(windows, feature = "wpf-preview"))]
        wpf: crate::view_controller::wpf_available(),
        #[cfg(not(all(windows, feature = "wpf-preview")))]
        wpf: false,
    }
}

/// Where the display file is kept; `None` keeps nothing (the demo, tests).
#[derive(Clone, Debug, Default)]
pub(crate) struct Store {
    path: Option<PathBuf>,
    /// The newest save asked for; an older background save that runs late is dropped.
    generation: Arc<AtomicU64>,
    lock: Arc<Mutex<()>>,
}

impl Store {
    pub(crate) fn at(path: Option<PathBuf>) -> Self {
        Self { path, ..Self::default() }
    }

    pub(crate) fn load(&self) -> DisplayFile {
        self.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(DisplayFile::default, |t| DisplayFile::parse(&t))
    }

    /// Writes now (before the window exists, or from a worker thread): a temporary file, then
    /// a rename, so a crash never leaves half a file.
    fn write(&self, file: &DisplayFile, generation: u64) {
        let Some(path) = &self.path else { return };
        let Ok(_held) = self.lock.lock() else { return };
        if self.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, file.to_text()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    pub(crate) fn save(&self, file: &DisplayFile) {
        let g = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.write(file, g);
    }

    /// Saves on a short-lived thread: the UI thread never waits on the disk.
    pub(crate) fn save_in_background(&self, file: DisplayFile) {
        if self.path.is_none() {
            return;
        }
        let g = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let store = self.clone();
        let _ = std::thread::Builder::new().name("hird-display-file".into()).spawn(move || store.write(&file, g));
    }
}

pub(crate) const MESA_FALLBACK_NOTICE: &str = "Mesa llvmpipe could not start. Using Direct3D 12 (WARP).";

/// What the window knows about its renderer (the Settings page shows it).
#[derive(Clone, Debug, Default)]
pub(crate) struct DisplayState {
    pub store: Store,
    /// The file as last written (its `renderer` is the choice Settings shows).
    pub file: DisplayFile,
    /// The renderer this start runs on.
    pub in_use: InUse,
    /// The choice this start was planned from (a change needs a restart).
    pub started_with: Renderer,
    first_frame: Arc<AtomicBool>,
}

impl DisplayState {
    /// The first frame was drawn: clear the start marker (off the UI thread).
    pub(crate) fn first_frame(&mut self) {
        if self.first_frame.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.file.starting.take().is_some() {
            self.store.save_in_background(self.file.clone());
        }
    }

    /// Consume a pending startup notice once the footer draws it.
    pub(crate) fn acknowledge_mesa_notice(&mut self) {
        if std::mem::take(&mut self.file.mesa_notice_pending) {
            self.store.save_in_background(self.file.clone());
        }
    }

    /// Settings picked a renderer: stored for the next start (a crash record is forgotten).
    pub(crate) fn choose(&mut self, r: Renderer) {
        self.file.choose(r);
        self.store.save_in_background(self.file.clone());
    }

    /// The choice differs from what this start was planned from.
    pub(crate) fn restart_needed(&self) -> bool {
        self.file.renderer != self.started_with
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The wgpu backends and adapter for a renderer; `fail` is the test hook.
#[cfg(feature = "wgpu")]
fn wgpu_options(r: Renderer, fail: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu::{self, Backends, DeviceType};
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    let software = r == Renderer::Software;
    setup.instance_descriptor.backends = match r {
        Renderer::Direct3D12 => Backends::DX12,
        Renderer::Vulkan => Backends::VULKAN,
        Renderer::WgpuGl => Backends::GL,
        // WARP is a Direct3D 12 adapter; elsewhere lavapipe (Vulkan) or llvmpipe (OpenGL).
        Renderer::Software if cfg!(windows) => Backends::DX12,
        Renderer::Software => Backends::VULKAN | Backends::GL,
        Renderer::Auto | Renderer::Glow | Renderer::Mesa | Renderer::WindowsWpf => Backends::PRIMARY | Backends::GL,
    };
    setup.native_adapter_selector = Some(Arc::new(move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
        if fail {
            return Err("HIRD_RENDERER_FAIL is set".to_owned());
        }
        let usable: Vec<&wgpu::Adapter> = adapters.iter().filter(|a| surface.is_none_or(|s| a.is_surface_supported(s))).collect();
        // Hardware first, best first; the CPU adapter only for software (or when it is all
        // there is, and then Settings says "software").
        let rank = |t: DeviceType| match t {
            DeviceType::DiscreteGpu => 0,
            DeviceType::IntegratedGpu => 1,
            DeviceType::VirtualGpu => 2,
            DeviceType::Other => 3,
            DeviceType::Cpu => 4,
        };
        let pick = if software {
            usable.iter().find(|a| a.get_info().device_type == DeviceType::Cpu).copied()
        } else {
            usable.iter().min_by_key(|a| rank(a.get_info().device_type)).copied()
        };
        pick.cloned().ok_or_else(|| {
            let seen: Vec<String> = adapters.iter().map(|a| a.get_info().name).collect();
            if seen.is_empty() {
                "no graphics adapter was found".to_owned()
            } else if software {
                format!("no software adapter among {}", seen.join(", "))
            } else {
                format!("no adapter can draw to the window (found {})", seen.join(", "))
            }
        })
    }));
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..WgpuConfiguration::default() }
}

#[cfg(feature = "desktop")]
fn options_for(r: Renderer, base: &dyn Fn() -> eframe::NativeOptions, fail: bool) -> eframe::NativeOptions {
    let mut o = base();
    match r {
        #[cfg(feature = "glow")]
        Renderer::Glow => o.renderer = eframe::Renderer::Glow,
        #[cfg(feature = "glow")]
        Renderer::Mesa => {
            o.renderer = eframe::Renderer::Glow;
            o.glow_options.vsync = false;
        }
        #[cfg(feature = "wgpu")]
        _ => {
            o.renderer = eframe::Renderer::Wgpu;
            o.wgpu_options = wgpu_options(r, fail);
        }
        #[cfg(not(feature = "wgpu"))]
        _ => {
            let _ = fail;
        }
    }
    o
}

/// The backend wgpu is on, in words.
#[cfg(feature = "wgpu")]
fn backend_name(b: eframe::wgpu::Backend) -> String {
    use eframe::wgpu::Backend;
    match b {
        Backend::Dx12 => "Direct3D 12",
        Backend::Vulkan => "Vulkan",
        Backend::Gl => "OpenGL",
        Backend::Metal => "Metal",
        Backend::BrowserWebGpu => "WebGPU",
        Backend::Noop => "no backend",
    }
    .to_owned()
}

/// What eframe created, read from the creation context.
#[cfg(feature = "desktop")]
fn describe(cc: &eframe::CreationContext<'_>, r: Renderer) -> InUse {
    #[cfg_attr(not(feature = "wgpu"), allow(unused_mut))]
    let mut u = InUse { renderer: r, ..InUse::default() };
    #[cfg(feature = "wgpu")]
    if let Some(rs) = &cc.wgpu_render_state {
        let info = rs.adapter.get_info();
        u.backend = Some(backend_name(info.backend));
        u.adapter = Some(info.name);
        u.software = info.device_type == eframe::wgpu::DeviceType::Cpu;
    }
    #[cfg(not(feature = "wgpu"))]
    let _ = cc;
    u
}

/// An explicit renderer for this start, if any.
#[cfg(feature = "desktop")]
pub(crate) fn renderer_override(arg: Option<&str>) -> Option<Renderer> {
    let over = arg.map(str::to_owned).or_else(|| std::env::var("HIRD_RENDERER").ok());
    over.as_deref().and_then(Renderer::from_id)
}

/// Load the saved choice and plan a start before the window exists.
#[cfg(feature = "desktop")]
pub(crate) fn prepare_start(
    store: &Store, override_renderer: Option<Renderer>, host: Host, built: Built, allow_wpf: bool,
) -> (DisplayFile, Renderer, Plan) {
    let mut file = store.load();
    let wpf = Renderer::WindowsWpf;
    let wpf_available = wpf.offered(host, built);
    if !wpf_available {
        // Old installations can have a WPF choice or crash marker. Preserve any egui markers.
        if file.renderer == wpf {
            file.renderer = Renderer::Auto;
        }
        file.starting = file.starting.filter(|&renderer| renderer != wpf);
        file.crashed = file.crashed.filter(|&renderer| renderer != wpf);
    }
    file.note_unfinished_start();
    let mut choice = override_renderer.unwrap_or(file.renderer);
    if choice == wpf && (!allow_wpf || !wpf_available) {
        choice = Renderer::Auto;
    }
    let plan = hird_core::display::plan(choice, host, built, file.crashed);
    (file, choice, plan)
}

fn software_gl_key() -> egui::Id {
    egui::Id::unique("software_gl")
}

pub(crate) fn software_gl_active(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(software_gl_key())).unwrap_or(false)
}

pub(crate) fn animation_delay(ctx: &egui::Context, normal: std::time::Duration) -> std::time::Duration {
    if software_gl_active(ctx) { normal.max(hird_core::display::software_gl::ANIMATION) } else { normal }
}

pub(crate) fn timer_delay(ctx: &egui::Context, normal: std::time::Duration) -> std::time::Duration {
    if software_gl_active(ctx) { normal.max(hird_core::display::software_gl::TIMER) } else { normal }
}

#[cfg(any(test, all(windows, feature = "glow")))]
const MESA_SHA256: &str = "7b3235a70bf390d6b15cd3877fa63d3bd303117f162a329ce48f7af5068a4b3b";

#[cfg(any(test, all(windows, feature = "glow")))]
fn verify_driver(mut file: impl std::io::Read, expected: &str) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Mesa driver SHA-256 mismatch"));
    }
    Ok(())
}

#[cfg(all(windows, feature = "glow"))]
fn open_verified_mesa(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    // Hold a read-only share across the load so other processes cannot write or
    // replace the file between verification and LoadLibraryExW.
    let file = std::fs::OpenOptions::new().read(true).share_mode(1).open(path)?;
    verify_driver(&file, MESA_SHA256)?;
    Ok(file)
}

#[cfg(all(windows, feature = "glow", feature = "wgpu"))]
fn mesa_candidate(choice: Renderer) -> bool {
    use hird_core::display::software_gl::should_try;
    if choice != Renderer::Auto {
        return false;
    }
    static DECISION: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DECISION.get_or_init(|| {
        #[cfg(feature = "renderer-benchmark")]
        let started = std::time::Instant::now();
        let d3d = hird_winsys::hardware_d3d_available();
        #[cfg(feature = "renderer-benchmark")]
        let (dxgi, wgl_started) = (started.elapsed(), std::time::Instant::now());
        let remote = hird_winsys::remote_graphics_session();
        let wgl = (remote || d3d == Some(false)) && eframe::windows_hardware_gl_available();
        #[cfg(feature = "renderer-benchmark")]
        crate::renderer_benchmark::record_detection(dxgi, wgl_started.elapsed());
        should_try(true, d3d, remote, wgl)
    })
}

/// Runs the window to its end on the planned renderer, falling back once. `base` builds the
/// options every attempt shares.
#[cfg(feature = "desktop")]
pub(crate) fn run_window(base: &dyn Fn() -> eframe::NativeOptions, plan: &Plan, choice: Renderer, mut file: DisplayFile, store: &Store, launch: crate::Launch) -> ExitCode {
    #[cfg(all(windows, feature = "glow", feature = "wgpu"))]
    let software_session = mesa_candidate(choice);
    #[cfg(not(all(windows, feature = "glow", feature = "wgpu")))]
    let software_session = false;
    let software_plan = software_session.then(|| hird_core::display::software_gl::plan(file.crashed));
    let plan = software_plan.as_ref().unwrap_or(plan);
    let host = Host::current();
    let fail_first = env_flag("HIRD_RENDERER_FAIL");
    let launch = RefCell::new(Some(launch));
    let mut why = plan.skipped.clone();
    let attempts = std::iter::once(plan.first).chain(plan.fallback).chain(plan.last);
    for (i, r) in attempts.enumerate() {
        let mesa = r == Renderer::Mesa;
        let label = r.label(host);
        let fail = fail_first && i == 0;
        file.starting = Some(r);
        store.save(&file);
        #[cfg(all(windows, feature = "wpf-preview"))]
        if r == Renderer::WindowsWpf {
            let frontend = if fail {
                Err(std::io::Error::other("HIRD_RENDERER_FAIL is set"))
            } else {
                crate::view_controller::WpfFrontend::start(launch.borrow().as_ref().expect("the WPF window has not started"))
            };
            match frontend {
                Ok(frontend) => {
                    let mut launch = launch.borrow_mut().take().expect("the WPF window has not started");
                    launch.display = DisplayState {
                        store: store.clone(), file: file.clone(), started_with: choice, first_frame: Arc::default(),
                        in_use: InUse { renderer: r, software: true, fell_back: why, ..InUse::default() },
                    };
                    return match frontend.run(launch) {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(e) => { eprintln!("hird: WPF window: {e}"); ExitCode::FAILURE }
                    };
                }
                Err(e) => {
                    eprintln!("hird: {} failed to start: {e}", r.label(host));
                    why = Some(format!("{} failed to start: {e}", r.label(host)));
                    continue;
                }
            }
        }
        let first_frame = Arc::new(AtomicBool::new(false));
        let (ff, reason, f) = (first_frame.clone(), why.clone(), file.clone());
        let created = std::cell::Cell::new(false);
        let mut options = options_for(r, base, fail);
        #[cfg(all(windows, feature = "glow"))]
        let _verified_driver;
        if mesa {
            use hird_core::display::software_gl::{FRAME, INPUT_BURST_GAP};
            let driver = std::env::current_exe()
                .and_then(|exe| exe.parent().map(|dir| dir.join("renderers").join("mesa-26.3.1").join("opengl32.dll"))
                    .ok_or_else(|| std::io::Error::other("HIRD executable directory is unavailable")));
            let driver = match driver {
                Ok(driver) => driver,
                Err(err) => {
                    eprintln!("hird: {label} failed to start: {err}");
                    why = Some(format!("{label} failed to start: {err}"));
                    continue;
                }
            };
            #[cfg(all(windows, feature = "glow"))]
            {
                _verified_driver = match open_verified_mesa(&driver) {
                    Ok(file) => file,
                    Err(error) => {
                        eprintln!("hird: {label} verification failed: {error}");
                        why = Some(format!("{label} verification failed: {error}"));
                        continue;
                    }
                };
            }
            options.software_gl = Some(eframe::SoftwareGl {
                driver,
                frame_interval: FRAME,
                input_burst_gap: INPUT_BURST_GAP,
                startup_observer: None,
                synthetic_input: None,
            });
            #[cfg(all(windows, feature = "renderer-benchmark"))]
            if let Some(settings) = &mut options.software_gl {
                crate::renderer_benchmark::observe(settings);
            }
        }
        let result = eframe::run_native(
            "HIRD",
            options,
            Box::new(|cc| {
                #[cfg(all(windows, feature = "renderer-benchmark"))]
                crate::renderer_benchmark::app_start();
                if fail && (r == Renderer::Glow || mesa) {
                    return Err("HIRD_RENDERER_FAIL is set".into());
                }
                let mut launch = launch.borrow_mut().take().ok_or("the window was already created")?;
                let mut in_use = describe(cc, r);
                if mesa {
                    cc.egui_ctx.data_mut(|data| data.insert_temp(software_gl_key(), true));
                    in_use.adapter = Some("Mesa llvmpipe".into());
                    in_use.backend = Some("OpenGL".into());
                    in_use.software = true;
                }
                in_use.fell_back = reason;
                if software_session && r == Renderer::Software && (f.mesa_notice_pending || i > 0) {
                    cc.egui_ctx.data_mut(|data| data.insert_temp(egui::Id::unique("mesa_fell_back"), true));
                }
                eprintln!("hird: renderer {}", hird_core::display::in_use_line(&in_use, host));
                launch.display = DisplayState { store: store.clone(), file: f, in_use, started_with: choice, first_frame: ff };
                created.set(true);
                #[cfg(all(windows, feature = "renderer-benchmark"))]
                let benchmark_renderer = launch.display.in_use.clone();
                let app = crate::app::HirdApp::new(cc, launch);
                #[cfg(all(windows, feature = "renderer-benchmark"))]
                let app = {
                    let mut app = app;
                    crate::renderer_benchmark::prepare(cc, &mut app, choice, &benchmark_renderer);
                    app
                };
                Ok(Box::new(app))
            }),
        );
        match result {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) if !created.get() && !first_frame.load(Ordering::SeqCst) => {
                eprintln!("hird: {label} failed to start: {e}");
                why = Some(format!("{label} failed to start: {e}"));
            }
            Err(e) if mesa && !first_frame.load(Ordering::SeqCst) => {
                // The durable starting marker was written before Mesa initialization.
                // Preserve it so the next launch skips Mesa and offers recovery once.
                eprintln!("hird: Mesa failed before presenting its first application frame: {e}");
                return ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("hird: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    // Nothing could start; that was not a crash, so the next start tries again.
    file.starting = None;
    store.save(&file);
    eprintln!("hird: no renderer could start");
    ExitCode::FAILURE
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[cfg(feature = "glow")]
    #[test]
    fn mesa_disables_swap_interval_waits_without_changing_native_glow() {
        let base = || {
            let mut options = eframe::NativeOptions::default();
            options.glow_options.vsync = true;
            options
        };
        assert!(!options_for(Renderer::Mesa, &base, false).glow_options.vsync);
        assert!(options_for(Renderer::Glow, &base, false).glow_options.vsync);
    }

    #[test]
    fn altered_mesa_bytes_are_rejected_before_loading() {
        use sha2::{Digest, Sha256};

        let original = b"fixture driver";
        let expected = format!("{:x}", Sha256::digest(original));
        assert!(verify_driver(&original[..], &expected).is_ok());
        let error = verify_driver(&b"altered driver"[..], &expected).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(MESA_SHA256.len(), 64);
    }

    #[test]
    fn software_wakeups_use_shared_animation_and_timer_rates() {
        use hird_core::display::software_gl::{ANIMATION, TIMER};
        let ctx = egui::Context::default();
        let fast = Duration::from_millis(33);
        let slow = Duration::from_secs(60);
        assert_eq!(animation_delay(&ctx, fast), fast);
        assert_eq!(timer_delay(&ctx, fast), fast);
        ctx.data_mut(|data| data.insert_temp(software_gl_key(), true));
        assert_eq!(animation_delay(&ctx, fast), ANIMATION);
        assert_eq!(timer_delay(&ctx, fast), TIMER);
        assert_eq!(timer_delay(&ctx, slow), slow);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn migrating_wpf_keeps_an_unfinished_mesa_start() {
        let built = Built { glow: true, wgpu: true, wpf: false };
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("display.json");
        std::fs::write(&path, r#"{"renderer":"windows-wpf","starting":"mesa","crashed":"windows-wpf"}"#).unwrap();
        let (file, choice, _) =
            prepare_start(&Store::at(Some(path)), None, Host::Windows, built, true);
        assert_eq!(choice, Renderer::Auto);
        assert_eq!(file.crashed, Some(Renderer::Mesa));
        assert!(file.mesa_notice_pending);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn saved_windows_wpf_preference_starts_with_egui() {
        let built = Built { glow: true, wgpu: true, wpf: false };
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("display.json");
        let store = Store::at(Some(path.clone()));

        for id in ["windows-wpf", "windows-compat"] {
            std::fs::write(&path, format!(r#"{{"renderer":"{id}","starting":"{id}","crashed":"{id}"}}"#)).unwrap();
            let (file, choice, plan) = prepare_start(&store, None, Host::Windows, built, true);

            assert_eq!(file, DisplayFile::default());
            assert!(!file.mesa_notice_pending);
            assert_eq!(choice, Renderer::Auto);
            assert_eq!(plan.first, Renderer::WgpuGl);
            assert_eq!(plan.fallback, Some(Renderer::Software));
            assert_eq!(plan.skipped, None);
        }
    }
}
