//! The dashboard the window shows (docs/19-dashboards.md): the one it watches through the hub
//! (`hub/dashboard/watch`), kept as the latest snapshot plus what changed since the renderer
//! last took it. State only; the app draws it (the bundled renderer in CEF).
//!
//! Nothing here runs or repaints while no dashboard is watched: the hub sends deltas only for
//! the watched dashboard, and only while it is watched.

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::{
    Address, DashboardActivityEntry, DashboardGrant, DashboardMetricValue, DashboardSnapshot, DashboardSpec, HubDashboardDelta,
    HubDashboardSpec, ThreadSurface,
};

use crate::key::ThreadKey;
use crate::state::AppState;

/// The watched dashboard.
#[derive(Clone, Debug, PartialEq)]
pub struct DashboardView {
    /// Its owner thread.
    pub key: ThreadKey,
    /// The first snapshot has not arrived yet.
    pub loading: bool,
    /// Why it could not be watched (the target is offline, or has no dashboards).
    pub error: Option<String>,
    /// The spec; `None` before the owner's first `dashboard_define`.
    pub spec: Option<DashboardSpec>,
    /// Metric id → its current value.
    pub values: BTreeMap<String, DashboardMetricValue>,
    /// The revision of what is held.
    pub rev: u64,
    /// Published; `false` once the owner thread is settled (shown frozen).
    pub published: bool,
    /// The **Access** list.
    pub access: Vec<DashboardGrant>,
    /// The **Activity** list, newest first, once asked for ([`crate::client::Client::dashboard_activity`]).
    pub activity: Option<Vec<DashboardActivityEntry>>,
    /// What changed since [`DashboardView::take_changes`] was last called.
    pub pending: DashboardChanges,
    /// After an error, when the watch may be sent again (once its target is connected).
    pub retry_after: Option<std::time::Instant>,
}

/// What changed in the watched dashboard since the renderer last took it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DashboardChanges {
    /// Push the whole snapshot (first load, reconnect, or a new spec).
    pub all: bool,
    /// Metrics whose value changed or went away.
    pub metrics: BTreeSet<String>,
    /// `published` or the access list changed.
    pub meta: bool,
}

impl DashboardChanges {
    /// Nothing to push.
    pub fn is_empty(&self) -> bool {
        !self.all && self.metrics.is_empty() && !self.meta
    }
}

impl DashboardView {
    /// A view that waits for its snapshot.
    pub fn loading(key: ThreadKey) -> Self {
        Self {
            key,
            loading: true,
            error: None,
            spec: None,
            values: BTreeMap::new(),
            rev: 0,
            published: false,
            access: Vec::new(),
            activity: None,
            pending: DashboardChanges::default(),
            retry_after: None,
        }
    }

    /// The snapshot (`hub/dashboard/watch`'s answer) replaces everything held.
    pub fn apply_snapshot(&mut self, s: DashboardSnapshot) {
        self.loading = false;
        self.error = None;
        self.spec = s.spec;
        self.values = s.values;
        self.rev = s.rev;
        self.published = s.published;
        self.access = s.access;
        self.pending = DashboardChanges { all: true, ..DashboardChanges::default() };
    }

    /// A new spec (`hub/dashboard/spec`). Values the define dropped follow in a delta.
    pub fn apply_spec(&mut self, s: HubDashboardSpec) {
        if s.rev < self.rev {
            return;
        }
        self.spec = Some(s.spec);
        self.rev = s.rev;
        self.pending.all = true;
        // The hub is sending again: whatever failed before has passed.
        self.error = None;
    }

    /// Changed metrics (`hub/dashboard/delta`): each is the metric's whole new value; `None`
    /// removes it. With `reset`, the values are the whole set.
    pub fn apply_delta(&mut self, d: HubDashboardDelta) {
        if d.rev < self.rev {
            return;
        }
        if d.reset {
            self.values.clear();
            self.pending.all = true;
        }
        self.error = None;
        for (metric, value) in d.values {
            match value {
                Some(v) => { self.values.insert(metric.clone(), v); }
                None => { self.values.remove(&metric); }
            }
            self.pending.metrics.insert(metric);
        }
        if self.published != d.published {
            self.published = d.published;
            self.pending.meta = true;
        }
        if let Some(access) = d.access {
            self.access = access;
            self.pending.meta = true;
        }
        self.rev = d.rev;
    }

    /// What changed since the last call, for the renderer (which pushes at most 10 times a
    /// second): the whole view, or only these metrics.
    pub fn take_changes(&mut self) -> DashboardChanges {
        std::mem::take(&mut self.pending)
    }

    /// The values of `metrics` only (for a delta push).
    pub fn values_of<'a>(&'a self, metrics: &'a BTreeSet<String>) -> impl Iterator<Item = (&'a String, Option<&'a DashboardMetricValue>)> + 'a {
        metrics.iter().map(|m| (m, self.values.get(m)))
    }

    /// Whether a grant names `caller`.
    pub fn grants(&self, caller: &Address) -> bool {
        self.access.iter().any(|g| &g.caller == caller)
    }
}

/// Whether the thread is a dashboard thread.
pub fn is_dashboard(state: &AppState, key: &ThreadKey) -> bool {
    state.summary(key).is_some_and(|s| s.surface == Some(ThreadSurface::Dashboard))
}

/// Whether `target`'s `hirdd` keeps dashboards (feature `dashboards`).
pub fn supported(state: &AppState, target: &hird_protocol::TargetId) -> bool {
    state.target(target).is_some_and(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.dashboards))
}

/// Whether **New ▸ Dashboard** is offered: some connected target keeps dashboards.
pub fn offered(state: &AppState) -> bool {
    state.targets.iter().any(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.dashboards))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hird-protocol/tests/fixtures").join(name);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_snapshot_then_deltas_track_what_changed() {
        let key = ThreadKey::new(hird_protocol::TargetId::new("t1"), hird_protocol::ThreadId::new("th_release"));
        let mut view = DashboardView::loading(key);
        view.apply_snapshot(serde_json::from_value(fixture("dashboard-snapshot.json")).unwrap());
        assert!(!view.loading);
        assert!(view.take_changes().all);
        assert!(view.take_changes().is_empty());
        view.apply_delta(serde_json::from_value(fixture("dashboard-delta.json")).unwrap());
        assert_eq!(view.values["open_prs"].value, serde_json::json!(6));
        assert!(!view.values.contains_key("notes"), "null removes the value");
        let changes = view.take_changes();
        assert!(!changes.all);
        assert_eq!(changes.metrics.into_iter().collect::<Vec<_>>(), ["notes", "open_prs"]);
        // An older delta is ignored.
        let mut old: HubDashboardDelta = serde_json::from_value(fixture("dashboard-delta.json")).unwrap();
        old.rev = 40;
        old.values.clear();
        old.published = false;
        view.apply_delta(old);
        assert!(view.published);
        assert!(view.take_changes().is_empty());
    }

    #[test]
    fn a_watch_that_failed_recovers_when_the_hub_sends_again() {
        let key = ThreadKey::new(hird_protocol::TargetId::new("t1"), hird_protocol::ThreadId::new("th_release"));
        let mut view = DashboardView::loading(key);
        view.loading = false;
        view.error = Some("the target is offline".into());
        let delta: HubDashboardDelta = serde_json::from_value(fixture("dashboard-delta.json")).unwrap();
        view.apply_delta(delta);
        assert_eq!(view.error, None, "a delta means the watch is alive");
        view.error = Some("again".into());
        let snapshot: hird_protocol::DashboardSnapshot = serde_json::from_value(fixture("dashboard-snapshot.json")).unwrap();
        view.apply_spec(HubDashboardSpec { target: hird_protocol::TargetId::new("t1"), thread: hird_protocol::ThreadId::new("th_release"),
            rev: 100, spec: snapshot.spec.unwrap() });
        assert_eq!(view.error, None, "so does a new spec");
    }
}
