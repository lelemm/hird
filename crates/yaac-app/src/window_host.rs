//! Translate a host's native geometry to the shared fitting policy. The app's text zoom
//! affects egui coordinates, while minimum window size stays in native desktop DIPs.

use egui::{Context, Id, Vec2, ViewportCommand, vec2};
use yaac_core::window_geometry::{self, Rect};

fn minimum(ctx: &Context, size: Vec2) {
    let id = Id::unique("native-minimum-window-size");
    let unchanged = ctx.data_mut(|data| {
        let last = data.get_temp_mut_or_default::<Vec2>(id);
        if *last == size {
            return true;
        }
        *last = size;
        false
    });
    if !unchanged {
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(size));
    }
}

#[cfg(windows)]
pub(crate) fn fit(ctx: &Context, frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let Some(native) = yaac_winsys::WindowGeometry::measure(handle.hwnd) else { return };
    let rect = |r: yaac_winsys::WindowRect| Rect { left: r.left, top: r.top, width: r.width, height: r.height };
    let insets = [(native.visible.width - native.client.width).max(0.0), (native.visible.height - native.client.height).max(0.0)];
    let fitted = window_geometry::fit(rect(native.work), rect(native.visible), insets, native.dpi_scale);
    let scale = f64::from(ctx.pixels_per_point());
    let point = |px: f64| (px / scale) as f32;
    let [min_width, min_height] = fitted.minimum_client;
    minimum(ctx, vec2(point(min_width.floor()), point(min_height.floor())));
    if !native.normal || native.moving_or_sizing || ctx.input(|i| i.pointer.any_down()) {
        return;
    }

    let target = fitted.visible_frame;
    if (target.width - native.visible.width).abs() >= 1.0 || (target.height - native.visible.height).abs() >= 1.0 {
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(
            point((target.width - insets[0]).floor()), point((target.height - insets[1]).floor()),
        )));
    }
    let shift_x = target.left - native.visible.left;
    let shift_y = target.top - native.visible.top;
    if shift_x.abs() >= 1.0 || shift_y.abs() >= 1.0 {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
            point(native.outer.left + shift_x), point(native.outer.top + shift_y),
        )));
    }
}

#[cfg(not(windows))]
pub(crate) fn fit(ctx: &Context, _: &eframe::Frame) {
    // eframe exposes the monitor extent on these hosts. The compositor or window manager
    // owns the usable work area and placement. Applying a global origin is unsafe there.
    if crate::titlebar::compositor_managed() {
        return;
    }
    let Some((monitor, native_scale)) = ctx.input(|i| Some((i.viewport().monitor_size?, i.viewport().native_pixels_per_point?))) else { return };
    let work = Rect { left: 0.0, top: 0.0, width: f64::from(monitor.x), height: f64::from(monitor.y) };
    let units_per_dip = f64::from(native_scale / ctx.pixels_per_point());
    let [width, height] = window_geometry::fit(work, work, [0.0; 2], units_per_dip).minimum_client;
    minimum(ctx, vec2(width as f32, height as f32));
}
