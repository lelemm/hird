//! Measurements of a per-monitor-DPI-aware Win32 window, in physical screen pixels.

use std::mem::size_of;
use std::num::NonZeroIsize;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUI_INMOVESIZE, GUITHREADINFO, GetClientRect, GetGUIThreadInfo, GetWindowRect, IsIconic, IsZoomed,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl From<RECT> for WindowRect {
    fn from(r: RECT) -> Self {
        Self {
            left: f64::from(r.left),
            top: f64::from(r.top),
            width: f64::from(r.right) - f64::from(r.left),
            height: f64::from(r.bottom) - f64::from(r.top),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowGeometry {
    pub work: WindowRect,
    pub visible: WindowRect,
    pub outer: WindowRect,
    pub client: WindowRect,
    pub dpi_scale: f64,
    pub normal: bool,
    pub moving_or_sizing: bool,
}

impl WindowGeometry {
    /// The window's current monitor and extents. Call on the window's UI thread.
    pub fn measure(handle: NonZeroIsize) -> Option<Self> {
        let hwnd = handle.get() as HWND;
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>().try_into().ok()?, ..MONITORINFO::default() };
        let mut outer = RECT::default();
        let mut visible = RECT::default();
        let mut client = RECT::default();
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>().try_into().ok()?, ..GUITHREADINFO::default() };
        let bounds_size = size_of::<RECT>().try_into().ok()?;
        // SAFETY: hwnd is an opaque Win32 handle. All output pointers refer to initialized
        // structures of the declared size, valid and exclusively borrowed for each call.
        unsafe {
            let selected = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let dpi = GetDpiForWindow(hwnd);
            if dpi == 0 || IsIconic(hwnd) != 0 || selected.is_null() || GetMonitorInfoW(selected, &mut monitor) == 0
                || GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut client) == 0
            {
                return None;
            }
            if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&raw mut visible).cast(), bounds_size) < 0
                || visible.right <= visible.left || visible.bottom <= visible.top
            {
                visible = outer;
            }
            let moving_or_sizing = GetGUIThreadInfo(GetCurrentThreadId(), &mut gui) != 0
                && gui.flags & GUI_INMOVESIZE != 0;
            Some(Self {
                work: monitor.rcWork.into(),
                visible: visible.into(),
                outer: outer.into(),
                client: client.into(),
                dpi_scale: f64::from(dpi) / 96.0,
                normal: IsZoomed(hwnd) == 0,
                moving_or_sizing,
            })
        }
    }
}
