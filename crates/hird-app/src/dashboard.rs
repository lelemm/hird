//! Dashboard threads in the window (docs/19-dashboards.md): which view a dashboard thread
//! shows, the dashboard's data as the window last heard it, the theme as CSS variables, and
//! what to push to the renderer page — at most ten pushes a second.
use hird_core::ThreadKey;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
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
pub(crate) const SETTLED: &str = "Settled — no longer updated";
/// Deltas are coalesced to at most ten pushes a second (invariant 7).
pub(crate) const PUSH_INTERVAL: Duration = Duration::from_millis(100);
/// The browser exists only while a dashboard is visible and closes this long after.
pub(crate) const CLOSE_AFTER: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Dashboard,
    Chat,
}

/// One grant in the dashboard's **Access** list: a thread of another project the user allowed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Grant {
    pub id: String,
    pub who: String,
    pub project: String,
    pub machine: String,
}

/// A thread of another project asking to write (docs/19, Who may write). Answered only by the user.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AccessRequest {
    pub id: String,
    pub who: String,
    pub project: String,
    pub machine: String,
    pub reason: String,
}

/// One accepted update in the **Activity** list.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Activity {
    pub who: String,
    pub at: i64,
    pub metrics: Vec<String>,
}

/// The dashboard as the window last heard it from the hub (`hub/dashboard/watch` snapshot,
/// then `delta` and `spec`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Model {
    pub spec: Option<Value>,
    pub values: Map<String, Value>,
    pub rev: u64,
    pub published: bool,
    pub access: Vec<Grant>,
    pub requests: Vec<AccessRequest>,
    pub activity: Vec<Activity>,
}

impl Model {
    pub(crate) fn title(&self) -> Option<&str> {
        self.spec.as_ref()?.get("title")?.as_str()
    }
}

/// What the page has been sent, so the next push carries only what changed.
#[derive(Debug, Default)]
pub(crate) struct Sent {
    pub key: Option<ThreadKey>,
    pub rev: u64,
    pub spec: Option<Value>,
    pub published: bool,
    pub values: Map<String, Value>,
    pub theme: Map<String, Value>,
    pub at: Option<Instant>,
}

/// The next message for the page, or how long to wait before it may be sent.
#[derive(Debug, PartialEq)]
pub(crate) enum Push {
    Now(Value),
    After(Duration),
    Nothing,
}

impl Sent {
    /// Compares the model with what the page has and returns the one message that brings it up
    /// to date: the whole state for another dashboard, else the spec, the published flag, the
    /// theme, or the changed metrics. Deltas wait for [`PUSH_INTERVAL`] after the last push.
    pub(crate) fn next(&mut self, key: &ThreadKey, model: &Model, theme: &Map<String, Value>, now: Instant) -> Push {
        if self.key.as_ref() != Some(key) {
            *self = Sent { key: Some(key.clone()), ..Sent::default() };
            self.rev = model.rev;
            self.spec.clone_from(&model.spec);
            self.published = model.published;
            self.values.clone_from(&model.values);
            self.theme.clone_from(theme);
            self.at = Some(now);
            return Push::Now(json!({ "kind": "state", "spec": model.spec, "values": model.values,
                "rev": model.rev, "published": model.published, "theme": theme }));
        }
        if &self.theme != theme {
            self.theme.clone_from(theme);
            return Push::Now(json!({ "kind": "theme", "theme": theme }));
        }
        if self.spec != model.spec {
            // A new definition redraws everything; its values come with it.
            self.spec.clone_from(&model.spec);
            self.values.clone_from(&model.values);
            self.published = model.published;
            self.rev = model.rev;
            self.at = Some(now);
            return Push::Now(json!({ "kind": "state", "spec": model.spec, "values": model.values,
                "rev": model.rev, "published": model.published }));
        }
        if self.published != model.published {
            self.published = model.published;
            return Push::Now(json!({ "kind": "published", "published": model.published }));
        }
        let changed: BTreeSet<&String> = model.values.iter().filter(|(id, v)| self.values.get(*id) != Some(*v)).map(|(id, _)| id)
            .chain(self.values.keys().filter(|id| !model.values.contains_key(*id)))
            .collect();
        if changed.is_empty() {
            return Push::Nothing;
        }
        if let Some(wait) = self.at.and_then(|at| PUSH_INTERVAL.checked_sub(now.saturating_duration_since(at))).filter(|w| !w.is_zero()) {
            return Push::After(wait);
        }
        let mut values = Map::new();
        for id in changed {
            values.insert(id.clone(), model.values.get(id).cloned().unwrap_or(Value::Null));
        }
        for (id, v) in &values {
            if v.is_null() { self.values.remove(id); } else { self.values.insert(id.clone(), v.clone()); }
        }
        self.rev = model.rev;
        self.at = Some(now);
        Push::Now(json!({ "kind": "delta", "rev": model.rev, "values": values }))
    }
}

/// The window's dashboard state: per-thread view choice, the models it heard, the page.
#[derive(Default)]
pub(crate) struct Dashboards {
    /// The view chosen per thread (UI state); a dashboard thread starts on Chat.
    modes: HashMap<ThreadKey, Mode>,
    /// Threads that already switched to Dashboard on their first definition.
    switched: HashSet<ThreadKey>,
    /// Drafts started from **New ▸ Dashboard**.
    pub(crate) drafts: HashSet<u64>,
    /// Dashboards the window watches or was shown (demo and screenshots fill this directly).
    pub(crate) models: HashMap<ThreadKey, Model>,
    /// Threads known to be dashboard threads.
    pub(crate) threads: HashSet<ThreadKey>,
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
    pub(crate) fn is_dashboard(&self, key: &ThreadKey) -> bool {
        self.threads.contains(key) || self.models.contains_key(key)
    }

    /// The thread's view: what the user chose, else Chat until the first definition, after
    /// which it switches to Dashboard once.
    pub(crate) fn mode(&mut self, key: &ThreadKey) -> Mode {
        if !self.is_dashboard(key) {
            return Mode::Chat;
        }
        let defined = self.models.get(key).is_some_and(|m| m.spec.is_some());
        if defined && self.switched.insert(key.clone()) {
            self.modes.insert(key.clone(), Mode::Dashboard);
        }
        self.modes.get(key).copied().unwrap_or(Mode::Chat)
    }

    pub(crate) fn set_mode(&mut self, key: &ThreadKey, mode: Mode) {
        if mode == Mode::Dashboard || self.models.get(key).is_some_and(|m| m.spec.is_some()) {
            // A choice before the first definition does not undo the switch that follows it.
            self.switched.insert(key.clone());
        }
        self.modes.insert(key.clone(), mode);
        self.panel = None;
    }

    /// Marks a thread as a dashboard thread whose spec may not have arrived yet.
    pub(crate) fn mark(&mut self, key: ThreadKey) {
        self.threads.insert(key);
    }
}

/// The draft's title: "New dashboard" for a draft started from **New ▸ Dashboard**.
pub(crate) fn draft_title(app: &crate::app::HirdApp, d: &hird_core::state::NewThreadDraft) -> String {
    hird_core::schedules::draft_title(d).unwrap_or_else(|| {
        if app.dashboards.drafts.contains(&d.id) { "New dashboard" } else { "New thread" }.to_owned()
    })
}

/// Whether a target offers dashboard threads: connected, and its daemon advertises
/// `dashboards` (folded to missing for an older daemon by the dialect).
pub(crate) fn offers(t: &hird_core::state::TargetRecord) -> bool {
    // Until the protocol's `dashboards` feature reaches DaemonSummary, every connected target.
    t.connected()
}

/// Why **New ▸ Dashboard** is disabled, if it is.
pub(crate) fn new_unavailable(state: &hird_core::state::AppState) -> Option<&'static str> {
    (!state.targets.iter().any(offers)).then_some(NO_DASHBOARD_TARGET)
}

/// The user's answer to an access request. The request leaves the bar at once; the owner's
/// `hirdd` journals the answer and the requester is told it as a notice from HIRD.
pub(crate) fn answer_access(app: &mut crate::app::HirdApp, key: &ThreadKey, request: &str, allow: bool) {
    let Some(model) = app.dashboards.models.get_mut(key) else { return };
    let Some(i) = model.requests.iter().position(|r| r.id == request) else { return };
    let r = model.requests.remove(i);
    if allow {
        model.access.push(Grant { id: r.id.clone(), who: r.who, project: r.project, machine: r.machine });
    }
}

/// **Revoke** in the Access list: that thread writes no more without asking again.
pub(crate) fn revoke(app: &mut crate::app::HirdApp, key: &ThreadKey, grant: &str) {
    if let Some(model) = app.dashboards.models.get_mut(key) {
        model.access.retain(|g| g.id != grant);
    }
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

/// The fixture dashboard (`--demo`, screenshots): the renderer's own test data.
#[cfg(feature = "preview")]
pub(crate) fn fixture_model(now_ms: i64) -> Model {
    let state = hird_preview::dashboard::fixture_state(now_ms, false);
    Model {
        spec: Some(state["spec"].clone()),
        values: state["values"].as_object().cloned().unwrap_or_default(),
        rev: 1,
        published: true,
        access: vec![Grant { id: "g1".into(), who: "build-bot".into(), project: "infra".into(), machine: "devbox".into() }],
        requests: vec![AccessRequest { id: "r1".into(), who: "release-notes".into(), project: "docs".into(), machine: "arch".into(),
            reason: "Post the number of open doc issues to Open PRs".into() }],
        activity: vec![
            Activity { who: "build-bot on arch".into(), at: now_ms - 30_000, metrics: vec!["build_secs".into(), "open_prs".into()] },
            Activity { who: "ci-watch on arch".into(), at: now_ms - 300_000, metrics: vec!["ci".into()] },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: &str) -> ThreadKey {
        ThreadKey::new("t", n)
    }

    fn model(rev: u64, open: i64) -> Model {
        let mut values = Map::new();
        values.insert("open".into(), json!({ "value": open }));
        values.insert("ci".into(), json!({ "value": { "level": "ok" } }));
        Model { spec: Some(json!({ "title": "T" })), values, rev, published: true, ..Model::default() }
    }

    #[test]
    fn pushes_state_then_only_changed_metrics_at_most_ten_a_second() {
        let theme = Map::new();
        let mut sent = Sent::default();
        let t0 = Instant::now();
        let Push::Now(first) = sent.next(&key("a"), &model(1, 3), &theme, t0) else { panic!() };
        assert_eq!(first["kind"], "state");
        assert_eq!(sent.next(&key("a"), &model(1, 3), &theme, t0), Push::Nothing);
        // A change inside the interval waits; after it, only the changed metric goes.
        let Push::After(wait) = sent.next(&key("a"), &model(2, 4), &theme, t0 + Duration::from_millis(30)) else { panic!() };
        assert_eq!(wait, Duration::from_millis(70));
        let Push::Now(delta) = sent.next(&key("a"), &model(3, 5), &theme, t0 + PUSH_INTERVAL) else { panic!() };
        assert_eq!(delta, json!({ "kind": "delta", "rev": 3, "values": { "open": { "value": 5 } } }));
        // Settling unpublishes: one message, no values.
        let mut settled = model(3, 5);
        settled.published = false;
        assert_eq!(sent.next(&key("a"), &settled, &theme, t0 + PUSH_INTERVAL * 3), Push::Now(json!({ "kind": "published", "published": false })));
        // Another dashboard starts over with its whole state.
        let Push::Now(other) = sent.next(&key("b"), &model(1, 1), &theme, t0 + PUSH_INTERVAL * 4) else { panic!() };
        assert_eq!(other["kind"], "state");
    }

    #[test]
    fn theme_change_is_resent_and_removed_metrics_are_cleared() {
        let mut sent = Sent::default();
        let t0 = Instant::now();
        let light = theme_variables(&crate::theme::Palette::LIGHT, "Inter", "");
        let dark = theme_variables(&crate::theme::Palette::DARK, "Inter", "");
        sent.next(&key("a"), &model(1, 3), &light, t0);
        let Push::Now(theme) = sent.next(&key("a"), &model(1, 3), &dark, t0) else { panic!() };
        assert_eq!(theme["kind"], "theme");
        assert_eq!(theme["theme"]["--hird-series-1"], "#338ced");
        let mut fewer = model(2, 3);
        fewer.values.remove("ci");
        let Push::Now(delta) = sent.next(&key("a"), &fewer, &dark, t0 + PUSH_INTERVAL) else { panic!() };
        assert_eq!(delta["values"], json!({ "ci": null }));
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

    #[test]
    fn starts_on_chat_and_switches_once_on_first_definition() {
        let mut d = Dashboards::default();
        let k = key("a");
        assert_eq!(d.mode(&k), Mode::Chat, "not a dashboard thread");
        d.mark(k.clone());
        assert_eq!(d.mode(&k), Mode::Chat, "no definition yet");
        d.models.insert(k.clone(), model(1, 1));
        assert_eq!(d.mode(&k), Mode::Dashboard, "first definition switches");
        d.set_mode(&k, Mode::Chat);
        assert_eq!(d.mode(&k), Mode::Chat, "the user's choice is kept");
        d.models.insert(k.clone(), model(2, 2));
        assert_eq!(d.mode(&k), Mode::Chat, "only once");
    }
}
