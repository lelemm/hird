//! Account usage (D161) in the sidebar's footer and the strip's foot. The model is
//! `hird_core::limits`; this reads it for the Usage and hub button (`ux_side::plan` and
//! `ux_side::usage_cluster`) and its popover (`sidebar::status_popover`).
//!
//! Each account shows one five-segment bar — its tightest window — in the provider's colour
//! (like the logos, D98, an exception to the monochrome rule, looked up from the kind as data,
//! never branched on); its text (`100% · 53m`) only from 80 % consumed. Every window with its
//! reset is in the popover. The countdown repaints at most once a minute, when its text would
//! change.

use std::time::Duration;

use egui::{self, Color32};
use hird_core::limits::Panel;

use crate::app::HirdApp;
use crate::theme::Palette;

/// Provider kind → the bars' colour. Data, looked up. Claude's is its logo's brand orange
/// (D98); Codex's mark has no colour of its own, so the panel uses a blue chosen to reach 3:1
/// on the sidebar in both themes (3.8:1 on #F5F6F8, 4.1:1 on #1B1E24); Antigravity uses its
/// accent teal (3:1+ on both themes). A kind not listed uses the secondary text colour.
const COLOURS: &[(&str, Color32)] = &[
    ("claude", Color32::from_rgb(0xD9, 0x77, 0x57)),
    ("codex", Color32::from_rgb(0x34, 0x78, 0xF6)),
    ("agy", Color32::from_rgb(0x1B, 0x96, 0x78)),
];

pub(crate) fn colour(kind: &str, p: &Palette) -> Color32 {
    COLOURS.iter().find(|(k, _)| *k == kind).map_or(p.text2, |(_, c)| *c)
}

/// The panel at `now`, and the countdown's repaint scheduled. `None`: nothing to show.
fn model(ui: &egui::Ui, app: &mut HirdApp, now: i64) -> Option<Panel> {
    app.client.rate_limits_shown(now);
    let state = &app.client.state;
    let names = |t: &hird_protocol::TargetId| state.target(t).map_or_else(|| t.to_string(), |r| r.entry.name.to_string());
    let panel = hird_core::limits::panel(&state.rate_limits.accounts, &names, now, app.zone);
    if panel.groups.is_empty() {
        return None;
    }
    if let Some(secs) = hird_core::limits::next_change(&state.rate_limits.accounts, now) {
        ui.ctx().request_repaint_after(crate::display::timer_delay(ui.ctx(), Duration::from_secs(u64::try_from(secs).unwrap_or(60))));
    }
    Some(panel)
}

/// The panel at `now` (the footer's Usage and hub button and its popover), its countdown
/// repaint scheduled. `None`: no account reports usage.
pub(crate) fn panel(ui: &egui::Ui, app: &mut HirdApp, now: i64) -> Option<Panel> {
    model(ui, app, now)
}

/// One entry per account: its tightest window.
pub(crate) fn usage(panel: &Panel) -> Vec<crate::ux_side::Usage<'_>> {
    panel
        .groups
        .iter()
        .filter_map(|g| {
            let b = g.tightest_bar()?;
            Some(crate::ux_side::Usage { kind: g.kind.as_str(), percent: b.percent, segments: b.segments, text: &b.text, stale: g.stale })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ux_side::{Hub, plan};

    #[test]
    fn every_account_shows_its_tightest_window() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let now = app.now();
        app.client.rate_limits_shown(now);
        app.pump_demo();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let panel = panel(ui, &mut app, now).expect("the demo reports usage");
            let u = usage(&panel);
            assert_eq!(u.len(), 2, "Claude and Codex, one bar each");
            let claude = u.iter().find(|u| u.kind == "claude").expect("Claude");
            assert_eq!(claude.percent, 100, "its 5h window, used up, is its tightest");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn the_footer_cluster_fills_by_priority_and_stops_before_it_overflows() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let now = app.now();
        app.client.rate_limits_shown(now);
        app.pump_demo();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let panel = panel(ui, &mut app, now).expect("the demo reports usage");
            let u = usage(&panel);
            let tight = u.iter().position(|u| u.percent == 100).expect("a used-up window");
            let hub = Hub { reachable: true, up: 3, down: 1 };
            // Room for the hub mark only.
            let p = plan(ui, &u, hub, 40.0);
            assert!(p.shown.iter().all(|s| !s) && !p.sync && p.width <= 40.0);
            // The hub, the tightest bar and its text; not the other account yet.
            let p = plan(ui, &u, hub, 160.0);
            assert!(p.shown[tight] && p.text == Some(tight) && p.shown.iter().filter(|s| **s).count() == 1 && !p.sync, "{p:?}");
            // Everything, the sync counts last.
            let p = plan(ui, &u, hub, 1000.0);
            assert!(p.shown.iter().all(|s| *s) && p.sync && p.text == Some(tight));
        });
        output.textures_delta.clear();
    }
}
