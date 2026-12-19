//! Dashboard threads in the window (docs/19-dashboards.md): which view a dashboard thread
//! shows, the dashboard's data as the window last heard it, the theme as CSS variables, and
//! what to push to the renderer page — at most ten pushes a second.
// Without the browser host only the view choice and the menu are used.
#![cfg_attr(not(feature = "preview"), allow(dead_code))]
use hird_core::ThreadKey;
use hird_core::dashboards::{self, DashboardChanges, DashboardView};
use hird_core::state::AppState;
use hird_protocol::ThreadSurface;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::theme::Palette;

/// The New menu's row (docs/19): beside Thread and Project.
pub(crate) const NEW_DASHBOARD_ID: &str = "new.dashboard";
pub(crate) const NEW_DASHBOARD_LABEL: &str = "Dashboard";
pub(crate) const NO_DASHBOARD_TARGET: &str = "No machine offers dashboards";
/// The header's two-way switch.
pub(crate) const SWITCH: [(Mode, &str, &str); 2] =
    [(Mode::Dashboard, "Dashboard", "thread.dashboard.switch.dashboard"), (Mode::Chat, "Chat", "thread.dashboard.switch.chat")];
pub(crate) const NO_CEF: &str = "Dashboards need the browser runtime, which this window could not start.";
/// Deltas are coalesced to at most ten pushes a second (invariant 7).
pub(crate) const PUSH_INTERVAL: Duration = Duration::from_millis(100);
/// The browser exists only while a dashboard is visible and closes this long after.
pub(crate) const CLOSE_AFTER: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Dashboard,
    Chat,
}

/// The renderer messages for the watched dashboard (docs/19): the whole state, the published
/// flag, or the changed metrics' whole values (`null`: removed).
pub(crate) fn state_message(view: &DashboardView, theme: Option<&Map<String, Value>>) -> String {
    // Serialized straight from the view: no copy of the values on the UI thread (invariant 7);
    // they are at most 8 MiB (VALUES_MAX_BYTES in hirdd).
    #[derive(serde::Serialize)]
    struct State<'a> {
        kind: &'static str,
        spec: &'a Option<hird_protocol::DashboardSpec>,
        values: &'a std::collections::BTreeMap<String, hird_protocol::DashboardMetricValue>,
        rev: u64,
        published: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        theme: Option<&'a Map<String, Value>>,
    }
    serde_json::to_string(&State { kind: "state", spec: &view.spec, values: &view.values, rev: view.rev, published: view.published, theme })
        .unwrap_or_default()
}

fn delta_message(view: &DashboardView, metrics: &BTreeSet<String>) -> String {
    #[derive(serde::Serialize)]
    struct Delta<'a> {
        kind: &'static str,
        rev: u64,
        values: BTreeMap<&'a String, Option<&'a hird_protocol::DashboardMetricValue>>,
    }
    serde_json::to_string(&Delta { kind: "delta", rev: view.rev, values: view.values_of(metrics).collect() }).unwrap_or_default()
}

/// What the page has, so the next push carries only what changed.
#[derive(Debug, Default)]
pub(crate) struct Sent {
    pub key: Option<ThreadKey>,
    pub theme: Map<String, Value>,
    pub published: Option<bool>,
    pub at: Option<Instant>,
    /// Changes taken from the view but not pushed yet (waiting for the interval).
    pub pending: DashboardChanges,
}

/// The next message for the page, or how long to wait before it may be sent.
#[derive(Debug, PartialEq)]
pub(crate) enum Push {
    /// A message for `hirdDashboard.receive`, serialized.
    Now(String),
    After(Duration),
    Nothing,
}

impl Sent {
    /// Takes what changed in the view and returns the one message that brings the page up to
    /// date: the whole state for another dashboard or a new spec, else the theme, the
    /// published flag, or the changed metrics. Deltas wait for [`PUSH_INTERVAL`] after the
    /// last push.
    pub(crate) fn next(&mut self, view: &mut DashboardView, theme: &Map<String, Value>, now: Instant) -> Push {
        let changes = view.take_changes();
        self.pending.all |= changes.all;
        self.pending.meta |= changes.meta;
        self.pending.metrics.extend(changes.metrics);
        if view.loading {
            return Push::Nothing;
        }
        if self.key.as_ref() != Some(&view.key) {
            *self = Sent { key: Some(view.key.clone()), theme: theme.clone(), published: Some(view.published), at: Some(now), ..Sent::default() };
            return Push::Now(state_message(view, Some(theme)));
        }
        if &self.theme != theme {
            self.theme.clone_from(theme);
            return Push::Now(json!({ "kind": "theme", "theme": theme }).to_string());
        }
        if self.pending.all {
            self.pending = DashboardChanges::default();
            self.published = Some(view.published);
            self.at = Some(now);
            return Push::Now(state_message(view, None));
        }
        if self.published != Some(view.published) {
            self.published = Some(view.published);
            return Push::Now(json!({ "kind": "published", "published": view.published }).to_string());
        }
        self.pending.meta = false;
        if self.pending.metrics.is_empty() {
            return Push::Nothing;
        }
        if let Some(wait) = self.at.and_then(|at| PUSH_INTERVAL.checked_sub(now.saturating_duration_since(at))).filter(|w| !w.is_zero()) {
            return Push::After(wait);
        }
        let metrics = std::mem::take(&mut self.pending.metrics);
        self.at = Some(now);
        Push::Now(delta_message(view, &metrics))
    }
}

/// The window's dashboard state: the view chosen per thread, the lists, the page.
#[derive(Default)]
pub(crate) struct Dashboards {
    /// The view chosen per thread (UI state); a dashboard thread starts on Chat.
    modes: HashMap<ThreadKey, Mode>,
    /// Threads that already switched to Dashboard on their first definition.
    switched: HashSet<ThreadKey>,
    /// The Access and Activity lists, open over the dashboard.
    pub(crate) panel: Option<Panel>,
    #[cfg(feature = "preview")]
    pub(crate) page: Option<crate::dashboard_ui::Page>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Access,
    Activity,
}

impl Dashboards {
    /// The thread's view: what the user chose, else Chat until the first definition, after
    /// which it switches to Dashboard once.
    pub(crate) fn mode(&mut self, state: &AppState, key: &ThreadKey) -> Mode {
        if !dashboards::is_dashboard(state, key) {
            return Mode::Chat;
        }
        let defined = state.dashboard.as_ref().is_some_and(|d| &d.key == key && d.spec.is_some());
        if defined && self.switched.insert(key.clone()) {
            self.modes.insert(key.clone(), Mode::Dashboard);
        }
        self.modes.get(key).copied().unwrap_or(Mode::Chat)
    }

    pub(crate) fn set_mode(&mut self, state: &AppState, key: &ThreadKey, mode: Mode) {
        let defined = state.dashboard.as_ref().is_some_and(|d| &d.key == key && d.spec.is_some());
        if mode == Mode::Dashboard || defined {
            // A choice after the first definition is not undone by the switch.
            self.switched.insert(key.clone());
        }
        self.modes.insert(key.clone(), mode);
        self.panel = None;
    }
}

/// The draft's title: "New dashboard" for a draft started from **New ▸ Dashboard**.
pub(crate) fn draft_title(d: &hird_core::state::NewThreadDraft) -> String {
    hird_core::schedules::draft_title(d).unwrap_or_else(|| {
        if d.surface == Some(ThreadSurface::Dashboard) { "New dashboard" } else { "New thread" }.to_owned()
    })
}

/// Why **New ▸ Dashboard** is disabled, if it is: no connected target keeps dashboards and
/// has an instance with the mesh tools.
pub(crate) fn new_unavailable(state: &AppState) -> Option<&'static str> {
    let ready = state.targets.iter().any(|t| t.connected() && dashboards::supported(state, &t.entry.id)
        && t.providers.iter().any(|p| p.capabilities.contains(&hird_protocol::Capability::MeshTools)));
    (!ready).then_some(NO_DASHBOARD_TARGET)
}

/// The open `dashboardAccess` requests of the owner thread, newest last.
pub(crate) fn access_requests(state: &AppState, key: &ThreadKey) -> Vec<(hird_protocol::RequestId, hird_protocol::DashboardAccessRequest)> {
    let Some(t) = state.transcripts.get(key) else { return Vec::new() };
    t.items().iter().filter_map(|item| match &item.body {
        hird_protocol::ItemBody::Request(r) if hird_core::hints::request_is_open(&r.state) => match &r.body {
            hird_protocol::RequestBody::DashboardAccess(d) => Some((r.request_id.clone(), d.clone())),
            _ => None,
        },
        _ => None,
    }).collect()
}

/// The active palette as the renderer's CSS variables (docs/19, Theme). The categorical series
/// colours are the dataviz reference order, in the step chosen for a light or dark surface;
/// re-sent whenever the palette changes.
pub(crate) fn theme_variables(p: &Palette, font: &str, mono: &str) -> Map<String, Value> {
    let css = |c: egui::Color32| {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("rgba({r}, {g}, {b}, {:.3})", f32::from(a) / 255.0) }
    };
    let family = |name: &str, generic: &str| {
        let name = name.chars().filter(|c| !matches!(c, '"' | '\'' | ';' | '{' | '}' | '<' | '>' | '\\')).collect::<String>();
        if name.trim().is_empty() { generic.to_owned() } else { format!("\"{}\", {generic}", name.trim()) }
    };
    let ui = hird_core::design::text::UI.size;
    let mut vars = Map::new();
    for (name, value) in [
        ("--hird-bg", css(p.bg)),
        ("--hird-surface", css(p.panel)),
        ("--hird-fg", css(p.text)),
        ("--hird-muted", css(p.text2)),
        ("--hird-accent", css(p.primary)),
        ("--hird-border", css(p.border)),
        ("--hird-ok", css(p.done)),
        ("--hird-warn", css(p.needs)),
        ("--hird-error", css(p.failed)),
        ("--hird-info", css(p.running)),
        ("--hird-font", family(font, "system-ui, sans-serif")),
        ("--hird-font-size", format!("{ui}px")),
        ("--hird-mono", family(mono, "ui-monospace, monospace")),
        ("--hird-radius", format!("{}px", hird_core::design::radius::CARD)),
    ] {
        vars.insert(name.into(), Value::String(value));
    }
    let series = if p.dark { SERIES_DARK } else { SERIES_LIGHT };
    for (i, c) in series.iter().enumerate() {
        vars.insert(format!("--hird-series-{}", i + 1), Value::String((*c).into()));
    }
    vars
}

/// Categorical order (blue, orange, aqua, yellow, magenta, green, violet, red), validated for
/// colour-vision deficiency on light and dark surfaces (the dataviz reference palette).
const SERIES_LIGHT: [&str; 8] = ["#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac", "#008a17", "#6a4ce2", "#ec4647"];
const SERIES_DARK: [&str; 8] = ["#338ced", "#e76624", "#00a888", "#d28e05", "#e24d8b", "#0aac23", "#9887ef", "#eb6263"];

/// The fixture dashboard (`--demo`, screenshots): the renderer's own test data as a snapshot.
#[cfg(feature = "preview")]
pub(crate) fn fixture_snapshot(key: &ThreadKey, now_ms: i64) -> hird_protocol::DashboardSnapshot {
    let state = hird_preview::dashboard::fixture_state(now_ms, false);
    let mut values = Map::new();
    for (id, v) in state["values"].as_object().into_iter().flatten() {
        // The fixture names writers by title and machine; the wire has an address and a label.
        let label = v["updatedBy"].as_object().map(|by| format!("\"{}\" on {}", by["title"].as_str().unwrap_or("agent"), by["machine"].as_str().unwrap_or("arch")));
        values.insert(id.clone(), json!({ "value": v["value"], "updatedAt": v["updatedAt"],
            "updatedBy": format!("{}/fixture-{id}", key.target), "updatedByLabel": label }));
    }
    serde_json::from_value(json!({ "thread": key.thread, "spec": state["spec"], "values": values, "rev": 7, "published": true,
        "access": [{ "caller": format!("{}/build-bot", key.target), "label": "\"build-bot\" on devbox", "project": "infra", "grantedAt": now_ms - 3_600_000 }] }))
        .expect("the fixture matches the wire types")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: &str) -> ThreadKey {
        ThreadKey::new("t", n)
    }

    fn view(k: &ThreadKey, rev: u64, open: i64) -> DashboardView {
        let mut v = DashboardView::loading(k.clone());
        v.apply_snapshot(serde_json::from_value(json!({ "thread": k.thread, "spec": { "title": "T", "metrics": {}, "layout": [] }, "rev": rev, "published": true,
            "values": { "open": { "value": open, "updatedAt": 1, "updatedBy": "t/w" }, "ci": { "value": { "level": "ok" }, "updatedAt": 1, "updatedBy": "t/w" } } })).unwrap());
        v
    }

    fn delta(rev: u64, values: Value, published: bool) -> hird_protocol::HubDashboardDelta {
        serde_json::from_value(json!({ "target": "t", "thread": "a", "rev": rev, "values": values, "published": published })).unwrap()
    }

    #[test]
    fn pushes_state_then_only_changed_metrics_at_most_ten_a_second() {
        let theme = Map::new();
        let mut sent = Sent::default();
        let t0 = Instant::now();
        let mut v = DashboardView::loading(key("a"));
        assert_eq!(sent.next(&mut v, &theme, t0), Push::Nothing, "nothing before the snapshot");
        let mut v = view(&key("a"), 1, 3);
        let Push::Now(first) = sent.next(&mut v, &theme, t0) else { panic!() };
        let first: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(first["kind"], "state");
        assert_eq!(first["values"]["open"]["value"], 3);
        assert_eq!(sent.next(&mut v, &theme, t0), Push::Nothing);
        // A change inside the interval waits; after it, only the changed metrics go.
        v.apply_delta(delta(2, json!({ "open": { "value": 4, "updatedAt": 2, "updatedBy": "t/w" } }), true));
        let Push::After(wait) = sent.next(&mut v, &theme, t0 + Duration::from_millis(30)) else { panic!() };
        assert_eq!(wait, Duration::from_millis(70));
        v.apply_delta(delta(3, json!({ "ci": null }), true));
        let Push::Now(d) = sent.next(&mut v, &theme, t0 + PUSH_INTERVAL) else { panic!() };
        let d: Value = serde_json::from_str(&d).unwrap();
        assert_eq!(d["kind"], "delta");
        assert_eq!(d["values"]["open"]["value"], 4);
        assert!(d["values"]["ci"].is_null());
        assert_eq!(sent.next(&mut v, &theme, t0 + PUSH_INTERVAL * 2), Push::Nothing);
        // Settling unpublishes: one message.
        v.apply_delta(delta(4, json!({}), false));
        assert_eq!(sent.next(&mut v, &theme, t0 + PUSH_INTERVAL * 3), Push::Now(json!({ "kind": "published", "published": false }).to_string()));
        // Another dashboard starts over with its whole state.
        let mut other = view(&key("b"), 1, 1);
        let Push::Now(o) = sent.next(&mut other, &theme, t0 + PUSH_INTERVAL * 4) else { panic!() };
        let o: Value = serde_json::from_str(&o).unwrap();
        assert_eq!(o["kind"], "state");
    }

    #[test]
    fn theme_change_is_resent() {
        let mut sent = Sent::default();
        let t0 = Instant::now();
        let light = theme_variables(&crate::theme::Palette::LIGHT, "Inter", "");
        let dark = theme_variables(&crate::theme::Palette::DARK, "Inter", "");
        let mut v = view(&key("a"), 1, 3);
        sent.next(&mut v, &light, t0);
        let Push::Now(theme) = sent.next(&mut v, &dark, t0) else { panic!() };
        let theme: Value = serde_json::from_str(&theme).unwrap();
        assert_eq!(theme["kind"], "theme");
        assert_eq!(theme["theme"]["--hird-series-1"], "#338ced");
    }

    #[test]
    fn theme_names_every_variable_from_the_palette() {
        for p in [crate::theme::Palette::LIGHT, crate::theme::Palette::DARK] {
            let vars = theme_variables(&p, "Inter\"; x", "Iosevka");
            for name in hird_preview_names() {
                assert!(vars.contains_key(*name), "{name}");
            }
            assert_eq!(vars["--hird-font"], "\"Inter x\", system-ui, sans-serif");
            assert_eq!(vars["--hird-mono"], "\"Iosevka\", ui-monospace, monospace");
            assert!((1..=8).all(|i| vars.contains_key(&format!("--hird-series-{i}"))));
        }
    }

    fn hird_preview_names() -> &'static [&'static str] {
        &["--hird-bg", "--hird-surface", "--hird-fg", "--hird-muted", "--hird-accent", "--hird-border", "--hird-ok",
          "--hird-warn", "--hird-error", "--hird-info", "--hird-font", "--hird-font-size", "--hird-mono", "--hird-radius"]
    }

    /// The whole state of a dashboard at its value budget (8 MiB) is serialized on the UI
    /// thread when it opens or gets a new spec. Timing only: `--ignored`.
    #[test]
    #[ignore = "timing; run with --ignored"]
    fn an_eight_mib_state_serializes_within_a_frame_or_two() {
        let mut v = view(&key("a"), 1, 3);
        let row = "x".repeat(1000);
        for m in 0..16 {
            let items: Vec<Value> = (0..500).map(|i| json!({ "text": row, "at": i })).collect();
            v.values.insert(format!("m{m}"), serde_json::from_value(json!({ "value": items, "updatedAt": 1, "updatedBy": "t/w" })).unwrap());
        }
        let t = Instant::now();
        let s = state_message(&v, None);
        let took = t.elapsed();
        eprintln!("{} bytes in {took:?}", s.len());
        assert!(s.len() > 7 * 1024 * 1024);
        if std::env::var_os("CI").is_none() {
            assert!(took < Duration::from_millis(40), "{took:?}");
        }
    }
}
