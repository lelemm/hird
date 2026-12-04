//! WGL display initialization and extension loading.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{self, CStr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::fmt;
use std::time::{Duration, Instant};

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use windows_sys::Win32::Graphics::Gdi::HDC;

use crate::config::ConfigTemplate;
use crate::display::{AsRawDisplay, DisplayFeatures, GetDisplayExtensions, RawDisplay};
use crate::error::{ErrorKind, Result};
use crate::prelude::*;
use crate::private::Sealed;
use crate::surface::{PbufferSurface, PixmapSurface, SurfaceAttributes, WindowSurface};

use super::config::Config;
use super::context::NotCurrentContext;
use super::surface::Surface;
use super::WglExtra;

use super::dispatch::Wgl;

type LoadedWgl = Result<(Arc<Wgl>, Duration)>;

/// A Windows OpenGL module being loaded on a worker, with no HWND or GL context.
#[derive(Clone)]
pub struct PreparedDriver(Arc<DriverLoad>);

struct DriverLoad {
    task: Mutex<Option<JoinHandle<LoadedWgl>>>,
    result: OnceLock<LoadedWgl>,
}

impl fmt::Debug for PreparedDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedDriver")
            .field("joined", &self.0.result.get().is_some())
            .finish()
    }
}

impl PreparedDriver {
    /// Begin loading an absolute WGL driver path before a display needs it.
    pub fn start(path: PathBuf) -> std::io::Result<Self> {
        let worker = thread::Builder::new().name("wgl-driver".into())
            .spawn(move || load_wgl(Some(&path)))?;
        Ok(Self(Arc::new(DriverLoad {
            task: Mutex::new(Some(worker)),
            result: OnceLock::new(),
        })))
    }

    fn wait(&self) -> LoadedWgl {
        self.0.result.get_or_init(|| {
            let worker = self.0.task.lock().unwrap().take().expect("initialized once");
            worker.join().unwrap_or_else(|_| Err(ErrorKind::InitializationFailed.into()))
        }).clone()
    }
}

fn load_wgl(path: Option<&Path>) -> LoadedWgl {
    let started = Instant::now();
    let wgl = Arc::new(Wgl::load(path)?);
    Ok((wgl, started.elapsed()))
}

enum Driver {
    Path(PathBuf),
    Prepared(PreparedDriver),
}

thread_local! {
    static DRIVER: RefCell<Option<Driver>> = const { RefCell::new(None) };
}

/// Select an absolute WGL driver path, optionally already loading through `prepared`,
/// for displays created by this closure on its thread.
pub fn with_driver<T>(path: &Path, prepared: Option<PreparedDriver>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Driver>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DRIVER.with(|driver| driver.replace(self.0.take()));
        }
    }
    let selected = prepared.map_or_else(|| Driver::Path(path.to_owned()), Driver::Prepared);
    let _restore = Restore(DRIVER.with(|driver| driver.replace(Some(selected))));
    run()
}

pub(crate) fn explicit_driver() -> bool {
    DRIVER.with(|driver| driver.borrow().is_some())
}

/// A WGL display.
#[derive(Debug, Clone)]
pub struct Display {
    pub(crate) inner: Arc<DisplayInner>,
}

impl Display {
    /// Create WGL display.
    ///
    /// The `native_window` is used to perform extension loading. If it's not
    /// passed the OpenGL will be limited to what it can do, though, basic
    /// operations could still be performed.
    ///
    /// The default driver is System32 opengl32.dll. See [`with_driver`].
    ///
    /// # Safety
    ///
    /// The `native_window` must point to the valid platform window and have
    /// valid `hinstance`.
    pub unsafe fn new(
        display: RawDisplayHandle,
        native_window: Option<RawWindowHandle>,
    ) -> Result<Self> {
        if !matches!(display, RawDisplayHandle::Windows(..)) {
            return Err(ErrorKind::NotSupported("provided native display is not supported").into());
        }

        let wait_started = Instant::now();
        let (wgl, load_duration) = DRIVER.with(|driver| match driver.borrow().as_ref() {
            Some(Driver::Path(path)) => load_wgl(Some(path)),
            Some(Driver::Prepared(driver)) => driver.wait(),
            None => load_wgl(None),
        })?;

        let load_wait_duration = wait_started.elapsed();

        // In case native window was provided init extra functions.
        let (wgl_extra, client_extensions) =
            if let Some(RawWindowHandle::Win32(window)) = native_window {
                unsafe {
                    let (wgl_extra, client_extensions) = super::load_extra_functions(
                        &wgl,
                        window.hinstance.unwrap().get() as _,
                        window.hwnd.get() as _,
                    )?;
                    (Some(wgl_extra), client_extensions)
                }
            } else {
                (None, HashSet::new())
            };

        let features = Self::extract_display_features(&client_extensions);

        let inner = Arc::new(DisplayInner { wgl, wgl_extra, features, client_extensions, load_duration, load_wait_duration });

        Ok(Display { inner })
    }

    /// Time spent loading the driver module and resolving its base WGL symbols.
    pub fn load_duration(&self) -> Duration {
        self.inner.load_duration
    }

    /// Time the window thread waited for the driver module and symbol table.
    pub fn load_wait_duration(&self) -> Duration {
        self.inner.load_wait_duration
    }

    fn extract_display_features(extensions: &HashSet<&'static str>) -> DisplayFeatures {
        let mut features = DisplayFeatures::empty();

        features.set(
            DisplayFeatures::MULTISAMPLING_PIXEL_FORMATS,
            extensions.contains("WGL_ARB_multisample"),
        );

        features.set(
            DisplayFeatures::FLOAT_PIXEL_FORMAT,
            extensions.contains("WGL_ARB_pixel_format_float"),
        );

        features.set(
            DisplayFeatures::SRGB_FRAMEBUFFERS,
            extensions.contains("WGL_ARB_framebuffer_sRGB")
                || extensions.contains("WGL_EXT_framebuffer_sRGB")
                || extensions.contains("WGL_EXT_colorspace"),
        );

        features.set(
            DisplayFeatures::CREATE_ES_CONTEXT,
            extensions.contains("WGL_EXT_create_context_es2_profile")
                || extensions.contains("WGL_EXT_create_context_es_profile"),
        );

        features.set(DisplayFeatures::SWAP_CONTROL, extensions.contains("WGL_EXT_swap_control"));

        features.set(
            DisplayFeatures::CONTEXT_ROBUSTNESS,
            extensions.contains("WGL_ARB_create_context_robustness"),
        );

        features.set(
            DisplayFeatures::CONTEXT_RELEASE_BEHAVIOR,
            extensions.contains("WGL_ARB_context_flush_control"),
        );

        features.set(
            DisplayFeatures::CONTEXT_NO_ERROR,
            extensions.contains("WGL_ARB_create_context_no_error"),
        );

        features
    }
}

impl GlDisplay for Display {
    type Config = Config;
    type NotCurrentContext = NotCurrentContext;
    type PbufferSurface = Surface<PbufferSurface>;
    type PixmapSurface = Surface<PixmapSurface>;
    type WindowSurface = Surface<WindowSurface>;

    unsafe fn find_configs(
        &self,
        template: ConfigTemplate,
    ) -> Result<Box<dyn Iterator<Item = Self::Config> + '_>> {
        unsafe { Self::find_configs(self, template) }
    }

    unsafe fn create_window_surface(
        &self,
        config: &Self::Config,
        surface_attributes: &SurfaceAttributes<WindowSurface>,
    ) -> Result<Self::WindowSurface> {
        unsafe { Self::create_window_surface(self, config, surface_attributes) }
    }

    unsafe fn create_pbuffer_surface(
        &self,
        config: &Self::Config,
        surface_attributes: &SurfaceAttributes<PbufferSurface>,
    ) -> Result<Self::PbufferSurface> {
        unsafe { Self::create_pbuffer_surface(self, config, surface_attributes) }
    }

    unsafe fn create_context(
        &self,
        config: &Self::Config,
        context_attributes: &crate::context::ContextAttributes,
    ) -> Result<Self::NotCurrentContext> {
        unsafe { Self::create_context(self, config, context_attributes) }
    }

    unsafe fn create_pixmap_surface(
        &self,
        config: &Self::Config,
        surface_attributes: &SurfaceAttributes<PixmapSurface>,
    ) -> Result<Self::PixmapSurface> {
        unsafe { Self::create_pixmap_surface(self, config, surface_attributes) }
    }

    fn get_proc_address(&self, addr: &CStr) -> *const ffi::c_void {
        self.inner.wgl.proc_address(addr)
    }

    fn version_string(&self) -> String {
        String::from("WGL")
    }

    fn supported_features(&self) -> DisplayFeatures {
        self.inner.features
    }
}

impl GetDisplayExtensions for Display {
    fn extensions(&self) -> &HashSet<&'static str> {
        &self.inner.client_extensions
    }
}

impl AsRawDisplay for Display {
    fn raw_display(&self) -> RawDisplay {
        RawDisplay::Wgl
    }
}

impl Sealed for Display {}

pub(crate) struct DisplayInner {
    /// Client WGL extensions.
    pub(super) wgl: Arc<Wgl>,

    /// Extra functions used by the impl.
    pub(crate) wgl_extra: Option<WglExtra>,

    pub(crate) features: DisplayFeatures,

    pub(crate) client_extensions: HashSet<&'static str>,

    load_duration: Duration,
    load_wait_duration: Duration,
}

impl fmt::Debug for DisplayInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Display")
            .field("features", &self.features)
            .field("extensions", &self.client_extensions)
            .finish()
    }
}

pub(crate) fn load_extensions(hdc: HDC, wgl_extra: &WglExtra) -> HashSet<&'static str> {
    let address = unsafe {
        if wgl_extra.GetExtensionsStringARB.is_loaded() {
            wgl_extra.GetExtensionsStringARB(hdc as *const _)
        } else if wgl_extra.GetExtensionsStringEXT.is_loaded() {
            wgl_extra.GetExtensionsStringEXT()
        } else {
            return HashSet::new();
        }
    };
    if address.is_null() {
        return HashSet::new();
    }
    // The public glutin API returns static extension names. Intern each distinct name
    // so the returned strings remain valid after the driver is unloaded.
    static INTERNED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let Ok(extensions) = (unsafe { CStr::from_ptr(address) }).to_str() else {
        return HashSet::new();
    };
    let mut names = INTERNED.lock().unwrap();
    extensions.split_ascii_whitespace().map(|name| {
        if let Some(&existing) = names.iter().find(|&&existing| existing == name) {
            existing
        } else {
            let stored: &'static str = Box::leak(name.to_owned().into_boxed_str());
            names.push(stored);
            stored
        }
    }).collect()
}

/// Probe the system WGL driver's window pixel format and ability to bind a context.
pub fn system_hardware_available() -> bool {
    use windows_sys::Win32::Graphics::{Gdi as gdi, OpenGL as gl};
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    let Ok(wgl) = Wgl::load(None) else { return false };
    let class = [83, 84, 65, 84, 73, 67, 0]; // Win32's built-in STATIC class
    unsafe {
        let window = wm::CreateWindowExW(
            0, class.as_ptr(), std::ptr::null(), wm::WS_POPUP,
            0, 0, 1, 1, 0, 0, 0, std::ptr::null_mut(),
        );
        if window == 0 {
            return false;
        }
        let dc = gdi::GetDC(window);
        let hardware = super::config::choose_dummy_pixel_format(&wgl, dc)
            .is_ok_and(|(format, descriptor)| {
                let accelerated = descriptor.dwFlags & gl::PFD_GENERIC_FORMAT == 0
                    || descriptor.dwFlags & gl::PFD_GENERIC_ACCELERATED != 0;
                if !accelerated || (wgl.set_pixel_format)(dc, format, &descriptor) == 0 {
                    return false;
                }
                let previous = (wgl.get_current_context)();
                let previous_dc = (wgl.get_current_dc)();
                let context = (wgl.create_context)(dc);
                if context.is_null() {
                    return false;
                }
                let usable = if (wgl.make_current)(dc, context) != 0 {
                    let query = wgl.proc_address(c"glGetString");
                    let hardware = if query.is_null() {
                        false
                    } else {
                        let get_string: unsafe extern "system" fn(u32) -> *const std::ffi::c_char =
                            std::mem::transmute(query);
                        let renderer = get_string(gl::GL_RENDERER);
                        !renderer.is_null() && {
                            let name = CStr::from_ptr(renderer).to_string_lossy().to_ascii_lowercase();
                            !["llvmpipe", "softpipe", "swrast", "swiftshader", "gdi generic", "basic render"]
                                .iter().any(|software| name.contains(software))
                        }
                    };
                    (wgl.make_current)(previous_dc, previous);
                    hardware
                } else {
                    false
                };
                (wgl.delete_context)(context);
                usable
            });
        gdi::ReleaseDC(window, dc);
        wm::DestroyWindow(window);
        hardware
    }
}
