//! Dashboards (docs/19-dashboards.md): the window watches the one dashboard it shows
//! (`hub/dashboard/watch`), applies the hub's `hub/dashboard/spec` and `hub/dashboard/delta`,
//! asks the owner's target for the **Activity** list, and revokes **Access** grants. Pending
//! `dashboardAccess` requests are ordinary requests of the owner thread, answered like any
//! other (`request/respond`, `dashboardAccess { allow }`).

use serde_json::{Value, json};
use hird_protocol::attach;
use hird_protocol::methods::names as m;
use hird_protocol::rpc::ErrorObject;
use hird_protocol::{Address, DashboardActivityResult, DashboardSnapshot, HubDashboardDelta, HubDashboardSpec, TargetId, ThreadSurface};

use super::{Call, Client};
use crate::dashboards::DashboardView;
use crate::key::ThreadKey;

impl Client {
    /// **New ▸ Dashboard**: a new-thread composer with the dashboard surface chosen.
    pub fn new_dashboard(&mut self, target: Option<TargetId>, cwd: Option<hird_protocol::TargetPath>) -> u64 {
        let id = match target {
            Some(t) => self.new_thread(t, cwd),
            None => self.blank_thread(),
        };
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.surface = Some(ThreadSurface::Dashboard);
        }
        id
    }

    /// Watch `key`'s dashboard, replacing any other. Watching the one already watched does
    /// nothing, except after an error: once its target is connected again (and a few seconds
    /// have passed), the watch is sent again, so a dashboard opened while its machine was
    /// offline comes back by itself.
    pub fn dashboard_watch(&mut self, key: &ThreadKey) {
        if let Some(view) = self.state.dashboard.as_ref().filter(|d| &d.key == key) {
            // One watch in flight at a time: not while one is loading, and not before the pause.
            let retry = view.error.is_some()
                && !view.loading
                && view.retry_after.is_none_or(|at| std::time::Instant::now() >= at)
                && self.state.target(&key.target).is_some_and(|t| t.connected());
            if !retry {
                return;
            }
            if let Some(view) = self.state.dashboard.as_mut() {
                view.loading = true;
                view.retry_after = Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
            }
            self.send_dashboard_watch(key);
            return;
        }
        self.dashboard_unwatch();
        self.state.dashboard = Some(DashboardView::loading(key.clone()));
        self.send_dashboard_watch(key);
    }

    fn send_dashboard_watch(&mut self, key: &ThreadKey) {
        let params = json!({ "target": key.target, "thread": key.thread });
        self.request(attach::names::DASHBOARD_WATCH, params, Call::DashboardWatch(key.clone()));
    }

    /// Stop watching (the dashboard is no longer visible).
    pub fn dashboard_unwatch(&mut self) {
        let Some(view) = self.state.dashboard.take() else { return };
        let params = json!({ "target": view.key.target, "thread": view.key.thread });
        self.request(attach::names::DASHBOARD_UNWATCH, params, Call::DashboardIgnore);
    }

    /// Ask the owner's target for the watched dashboard's **Activity** (last 200 updates).
    pub fn dashboard_activity(&mut self) {
        let Some(key) = self.state.dashboard.as_ref().map(|d| d.key.clone()) else { return };
        let target = key.target.clone();
        self.routed(&target, m::DASHBOARD_ACTIVITY, json!({ "thread": key.thread }), Call::DashboardActivity(key));
    }

    /// Revoke a thread's **Access** grant on the watched dashboard. Sent once (invariant 10);
    /// the change arrives as a delta.
    pub fn dashboard_revoke(&mut self, caller: &Address) {
        let Some(key) = self.state.dashboard.as_ref().map(|d| d.key.clone()) else { return };
        let op = self.op_id();
        let params = json!({ "opId": op, "thread": key.thread, "caller": caller, "allow": false });
        self.routed(&key.target, m::DASHBOARD_ACCESS_ANSWER, params, Call::DashboardIgnore);
    }

    /// After a (new) hub's hello: watch the shown dashboard again.
    pub(super) fn rewatch_dashboard(&mut self) {
        let Some(key) = self.state.dashboard.as_ref().map(|d| d.key.clone()) else { return };
        if let Some(view) = self.state.dashboard.as_mut() {
            view.loading = true;
        }
        self.send_dashboard_watch(&key);
    }

    pub(super) fn on_dashboard_result(&mut self, call: Call, result: Value) {
        match call {
            Call::DashboardWatch(key) => {
                let Ok(snapshot) = serde_json::from_value::<DashboardSnapshot>(result) else { return };
                if let Some(view) = self.state.dashboard.as_mut().filter(|d| d.key == key) {
                    view.apply_snapshot(snapshot);
                }
            }
            Call::DashboardActivity(key) => {
                let Ok(list) = serde_json::from_value::<DashboardActivityResult>(result) else { return };
                if let Some(view) = self.state.dashboard.as_mut().filter(|d| d.key == key) {
                    view.activity = Some(list.entries);
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_dashboard_error(&mut self, call: Call, error: &ErrorObject) {
        if let Call::DashboardWatch(key) = call
            && let Some(view) = self.state.dashboard.as_mut().filter(|d| d.key == key)
        {
            view.loading = false;
            view.error = Some(error.message.clone());
            view.retry_after = Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
        }
    }

    pub(super) fn on_dashboard_spec(&mut self, params: Value) {
        let Ok(spec) = serde_json::from_value::<HubDashboardSpec>(params) else { return };
        let key = ThreadKey::new(spec.target.clone(), spec.thread.clone());
        if let Some(view) = self.state.dashboard.as_mut().filter(|d| d.key == key) {
            view.apply_spec(spec);
        }
    }

    pub(super) fn on_dashboard_delta(&mut self, params: Value) {
        let Ok(delta) = serde_json::from_value::<HubDashboardDelta>(params) else { return };
        let key = ThreadKey::new(delta.target.clone(), delta.thread.clone());
        if let Some(view) = self.state.dashboard.as_mut().filter(|d| d.key == key) {
            view.apply_delta(delta);
        }
    }
}
