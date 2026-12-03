//! Desktop window fitting in the host's coordinate system. The host converts the measured
//! work area, visible frame and client size to a common unit before using this policy.

use crate::design::shell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub minimum_client: [f64; 2],
    pub visible_frame: Rect,
}

/// `units_per_dip` is 1 for DIPs or the native DPI scale for physical coordinates.
/// Insets count only the visible part of the frame outside the client.
pub fn fit(work: Rect, frame: Rect, visible_insets: [f64; 2], units_per_dip: f64) -> Placement {
    let fit_axis = |start: f64, span: f64, initial: f64, size: f64, inset: f64, nominal: f32| {
        let room = span.max(0.0);
        let inset = inset.clamp(0.0, room);
        let minimum = (f64::from(nominal) * units_per_dip).min(room - inset);
        let extent = size.clamp(minimum + inset, room);
        (initial.clamp(start, start + (room - extent)), extent, minimum)
    };
    let (left, width, min_width) = fit_axis(work.left, work.width, frame.left, frame.width, visible_insets[0], shell::WINDOW_MIN_WIDTH);
    let (top, height, min_height) = fit_axis(work.top, work.height, frame.top, frame.height, visible_insets[1], shell::WINDOW_MIN_HEIGHT);
    Placement { minimum_client: [min_width, min_height], visible_frame: Rect { left, top, width, height } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f64, top: f64, width: f64, height: f64) -> Rect {
        Rect { left, top, width, height }
    }

    #[test]
    fn nominal_minimum_and_normal_frame_fit_the_selected_work_area() {
        let work = rect(-960.0, 40.0, 960.0, 740.0);
        let input = rect(-1500.0, -200.0, 1440.0, 900.0);
        let result = fit(work, input, [0.0; 2], 1.0);
        assert_eq!(result, Placement { minimum_client: [720.0, 600.0], visible_frame: work });
        assert_eq!(fit(work, result.visible_frame, [0.0; 2], 1.0), result);
        let input = rect(-40.0, 720.0, 760.0, 630.0);
        assert_eq!(fit(work, input, [0.0; 2], 1.0).visible_frame, rect(-760.0, 150.0, 760.0, 630.0));
    }

    #[test]
    fn clamps_each_axis_independently_at_native_dpi_with_visible_frame_insets() {
        let work = rect(0.0, -660.0, 1000.0, 640.0);
        let result = fit(work, rect(0.0, -660.0, 250.0, 200.0), [12.0, 8.0], 1.25);
        assert_eq!(result.minimum_client, [900.0, 632.0]);
        assert_eq!(result.visible_frame, rect(0.0, -660.0, 912.0, 640.0));
    }
}
