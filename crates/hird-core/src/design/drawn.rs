//! The few marks that are drawn, not glyphs of [`super::icon`]: their geometry, shared by
//! every renderer. One format: lengths are fractions of the drawing's box `d` (its size in
//! units), points are `[x, y]` in that box with the origin at its centre and y downwards; a
//! stroke has a floor in units. Times are seconds.
//!
//! The provider logos are drawn from their SVG path data (`logos::source` in the app, sent to
//! Android as `logo`), the same data in every renderer; they have no entry here.

use serde_json::{Value, json};

/// The running spinner: a three-quarter arc turning at a steady speed.
pub mod spinner {
    /// The arc's sweep, a fraction of a turn.
    pub const ARC: f32 = 0.75;
    /// Its radius, a fraction of `d` (to the stroke's centre line).
    pub const RADIUS: f32 = 0.38;
    pub const STROKE: f32 = 0.12;
    pub const STROKE_MIN: f32 = 1.5;
    /// Seconds per turn: standard, fast mode (D125), ultrafast.
    pub const PERIOD: f32 = 2.5;
    pub const PERIOD_FAST: f32 = 1.8;
    pub const PERIOD_ULTRAFAST: f32 = 0.35;
}

/// The fast-mode bolt (D125): six corners from the top; filled when on, its outline when off.
pub mod bolt {
    /// Top, left corner, lower notch, bottom tip, right corner, upper notch.
    pub const POINTS: [[f32; 2]; 6] = [[0.186, -0.5], [-0.31, 0.06], [-0.0124, 0.06], [-0.186, 0.5], [0.31, -0.06], [0.0124, -0.06]];
    /// The outline's stroke.
    pub const STROKE: f32 = 0.08;
    pub const STROKE_MIN: f32 = 1.2;
}

/// A temporary project's mark and a pending check: a circle of dashes.
pub mod dashed_circle {
    pub const DASHES: u32 = 8;
    /// Each dash's share of its eighth of the turn.
    pub const DASH: f32 = 0.55;
    pub const RADIUS: f32 = 0.42;
    pub const STROKE: f32 = 0.1;
    pub const STROKE_MIN: f32 = 1.0;
}

/// The table for a renderer that is not Rust.
pub fn metrics() -> Value {
    json!({
        "spinner": {
            "arc": spinner::ARC, "radius": spinner::RADIUS, "stroke": spinner::STROKE, "strokeMin": spinner::STROKE_MIN,
            "period": spinner::PERIOD, "periodFast": spinner::PERIOD_FAST, "periodUltrafast": spinner::PERIOD_ULTRAFAST,
        },
        "bolt": { "points": bolt::POINTS, "stroke": bolt::STROKE, "strokeMin": bolt::STROKE_MIN },
        "dashedCircle": {
            "dashes": dashed_circle::DASHES, "dash": dashed_circle::DASH, "radius": dashed_circle::RADIUS,
            "stroke": dashed_circle::STROKE, "strokeMin": dashed_circle::STROKE_MIN,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bolt_fits_its_box_and_is_symmetric() {
        for [x, y] in bolt::POINTS {
            assert!(x.abs() <= 0.5 && y.abs() <= 0.5);
        }
        // Point-symmetric about the centre: corner i mirrors corner i + 3.
        for i in 0..3 {
            let (a, b) = (bolt::POINTS[i], bolt::POINTS[i + 3]);
            assert!((a[0] + b[0]).abs() < 1e-6 && (a[1] + b[1]).abs() < 1e-6);
        }
        assert_eq!(metrics()["bolt"]["points"][0][1], -0.5);
    }
}
