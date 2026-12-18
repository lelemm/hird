//! Dashboards in the hub (docs/19-dashboards.md):
//!
//! - **Watching.** A window watches at most the one dashboard it shows
//!   (`hub/dashboard/watch`). The hub forwards `dashboard/watch` to the owner's target and
//!   answers the snapshot; it passes each `dashboard/changed` of a watched dashboard to its
//!   watchers as `hub/dashboard/spec` and `hub/dashboard/delta`, and sends `dashboard/unwatch`
//!   when the last watcher leaves. After a reconnect it watches again and pushes the fresh
//!   snapshot (`reset`).
//! - **The index.** `target → thread → summary` of every dashboard, for `dashboard_list`
//!   ([`crate::dashboards`]); a `dashboard/changed` of an unwatched dashboard only updates it
//!   (invariant 7).
//! - **Settled.** The hub-owned **Settled** flag of a dashboard's owner thread is sent to its
//!   target (`dashboard/settled`) when it changes and, for every dashboard, when the target
//!   connects. Each value is sent once per connection.

use super::{ClientKey, Core, CoreEvent, ErrorCode, ErrorObject, HashMap, HashSet, Key, Message, Pending, RpcId, TargetId, ThreadId, Value, attach, err, json, log, methods, parse, to_value};
use hird_protocol::{
    Capability, DashboardChangedParams, DashboardSettledParams, DashboardSnapshot, DashboardThreadParams, HubDashboardDelta, HubDashboardSpec,
    HubDashboardWatchParams, MeshQuery, ThreadSurface,
};

#[derive(Debug, Default)]
pub(super) struct Dashboards {
    pub(super) index: crate::dashboards::Index,
    /// The dashboard each window watches.
    watchers: HashMap<ClientKey, Key>,
    /// The last `published` passed to the watchers of a watched dashboard.
    published: HashMap<Key, bool>,
    /// The Settled flag last sent on the current connection, per dashboard thread.
    settled_sent: HashMap<Key, bool>,
    /// Threads whose flag is being read from the view store.
    settled_reading: HashSet<Key>,
}

impl Core {
    /// Whether `target` is connected and keeps dashboards.
    fn dashboards_allowed(&self, target: &TargetId) -> bool {
        self.targets.get(target).and_then(|t| t.conn.as_ref()).is_some_and(|c| c.ready && c.session.features().is_some_and(|f| f.allows(&Capability::Dashboards)))
    }

    fn target_name(&self, target: &TargetId) -> String {
        self.targets.get(target).map_or_else(|| target.as_str().to_owned(), |t| t.def.name.as_str().to_owned())
    }

    fn dashboard_watchers(&self, key: &Key) -> Vec<ClientKey> {
        self.dashboards.watchers.iter().filter(|(_, k)| *k == key).map(|(c, _)| *c).collect()
    }

    /// `hub/dashboard/watch` and `hub/dashboard/unwatch` from a window.
    pub(super) fn dashboard_request(&mut self, client: ClientKey, id: &RpcId, method: &str, params: Value) -> Option<Result<Value, ErrorObject>> {
        let p = match parse::<HubDashboardWatchParams>(params) {
            Ok(p) => p,
            Err(e) => return Some(Err(e)),
        };
        let key = (p.target.clone(), p.thread.clone());
        if method == attach::names::DASHBOARD_UNWATCH {
            if self.dashboards.watchers.get(&client) == Some(&key) {
                self.dashboards.watchers.remove(&client);
                self.dashboard_release(&key);
            }
            return Some(Ok(json!({})));
        }
        let Some(t) = self.targets.get(&p.target) else {
            return Some(Err(err(ErrorCode::TargetUnknown, "no such target")));
        };
        let name = t.def.name.as_str().to_owned();
        let ready = t.conn.as_ref().is_some_and(|c| c.ready);
        if ready && !self.dashboards_allowed(&p.target) {
            return Some(Err(err(ErrorCode::CapabilityMissing, format!("{name}'s HIRD has no dashboards; update it first."))));
        }
        if let Some(old) = self.dashboards.watchers.insert(client, key.clone())
            && old != key
        {
            self.dashboard_release(&old);
        }
        if !ready {
            // Kept: the dashboard is watched again, and pushed, when the target is back.
            return Some(Err(err(ErrorCode::TargetOffline, format!("{name} is offline."))));
        }
        let params = DashboardThreadParams { thread: p.thread.clone() };
        if !self.send::<methods::DashboardWatch>(&p.target, &params, Pending::DashboardWatch { client, id: id.clone() }) {
            return Some(Err(self.not_connected(&p.target)));
        }
        self.flush(&p.target);
        None
    }

    /// `key` lost a watcher: when nobody watches it any more, the target stops sending its
    /// changes.
    fn dashboard_release(&mut self, key: &Key) {
        if self.dashboards.watchers.values().any(|k| k == key) {
            return;
        }
        self.dashboards.published.remove(key);
        if self.dashboards_allowed(&key.0) {
            self.send::<methods::DashboardUnwatch>(&key.0, &DashboardThreadParams { thread: key.1.clone() }, Pending::Ignore);
            self.flush(&key.0);
        }
    }

    pub(super) fn dashboards_client_gone(&mut self, client: ClientKey) {
        if let Some(key) = self.dashboards.watchers.remove(&client) {
            self.dashboard_release(&key);
        }
    }

    /// The window's watch answered.
    pub(super) fn dashboard_watch_answered(&mut self, target: &TargetId, client: ClientKey, id: RpcId, outcome: Result<Value, ErrorObject>) {
        let outcome = outcome.and_then(|w| self.decode_typed::<methods::DashboardWatch>(target, w));
        if let Ok(snapshot) = &outcome {
            let key = (target.clone(), snapshot.thread.clone());
            if self.dashboards.watchers.values().any(|k| *k == key) {
                self.dashboards.published.insert(key, snapshot.published);
            }
        }
        self.reply(client, id, outcome.map(|s| to_value(&s)));
    }

    /// A target connected: fill its part of the index, watch again what windows watch there.
    pub(super) fn dashboards_on_ready(&mut self, target: &TargetId) {
        self.dashboards.settled_sent.retain(|k, _| &k.0 != target);
        if !self.dashboards_allowed(target) {
            return;
        }
        self.send::<methods::DashboardList>(target, &hird_protocol::DashboardListParams {}, Pending::DashboardList);
        let watched: HashSet<ThreadId> = self.dashboards.watchers.values().filter(|k| &k.0 == target).map(|k| k.1.clone()).collect();
        for thread in watched {
            self.send::<methods::DashboardWatch>(target, &DashboardThreadParams { thread }, Pending::DashboardRewatch);
        }
        self.flush(target);
    }

    /// A target disconnected: its dashboards are unknown until it is back.
    pub(super) fn dashboards_on_closed(&mut self, target: &TargetId) {
        self.dashboards.index.drop_target(target);
        self.dashboards.settled_sent.retain(|k, _| &k.0 != target);
        self.dashboards.published.retain(|k, _| &k.0 != target);
    }

    pub(super) fn dashboard_list_answered(&mut self, target: &TargetId, outcome: Result<Value, ErrorObject>) {
        match outcome.and_then(|w| self.decode_typed::<methods::DashboardList>(target, w)) {
            Ok(result) => {
                let threads: Vec<ThreadId> = result.dashboards.iter().map(|d| d.thread.clone()).collect();
                self.dashboards.index.replace(target, result.dashboards);
                self.dashboard_settled_read(target, threads);
            }
            Err(e) => log(format!("{target}: dashboard/list failed: {}", e.message)),
        }
    }

    /// A watched dashboard's snapshot after a reconnect: pushed whole to its watchers.
    pub(super) fn dashboard_rewatch_answered(&mut self, target: &TargetId, outcome: Result<Value, ErrorObject>) {
        let snapshot: DashboardSnapshot = match outcome.and_then(|w| self.decode_typed::<methods::DashboardWatch>(target, w)) {
            Ok(s) => s,
            Err(e) => return log(format!("{target}: dashboard/watch after reconnect failed: {}", e.message)),
        };
        let key = (target.clone(), snapshot.thread.clone());
        let clients = self.dashboard_watchers(&key);
        if clients.is_empty() {
            return;
        }
        self.dashboards.published.insert(key, snapshot.published);
        let spec = snapshot.spec.map(|spec| {
            Message::notification(
                attach::names::DASHBOARD_SPEC,
                to_value(&HubDashboardSpec { target: target.clone(), thread: snapshot.thread.clone(), rev: snapshot.rev, spec }),
            )
        });
        let delta = HubDashboardDelta {
            target: target.clone(),
            thread: snapshot.thread,
            rev: snapshot.rev,
            published: snapshot.published,
            values: snapshot.values.into_iter().map(|(k, v)| (k, Some(v))).collect(),
            reset: true,
            access: Some(snapshot.access),
        };
        let delta = Message::notification(attach::names::DASHBOARD_DELTA, to_value(&delta));
        for client in clients {
            if let Some(spec) = &spec {
                self.send_to(client, spec.clone());
            }
            self.send_to(client, delta.clone());
        }
    }

    /// `dashboard/changed` from a target.
    pub(super) fn dashboard_changed(&mut self, target: &TargetId, params: Value) {
        let Ok(p) = serde_json::from_value::<DashboardChangedParams>(params) else { return };
        let key = (target.clone(), p.thread.clone());
        let present = p.summary.is_some();
        self.dashboards.index.apply(target, &p.thread, p.summary);
        if present && !self.dashboards.settled_sent.contains_key(&key) {
            self.dashboard_settled_read(target, vec![p.thread.clone()]);
        }
        let clients = self.dashboard_watchers(&key);
        if clients.is_empty() {
            return;
        }
        let was = self.dashboards.published.insert(key, p.published);
        let spec = p.spec.map(|spec| {
            Message::notification(attach::names::DASHBOARD_SPEC, to_value(&HubDashboardSpec { target: target.clone(), thread: p.thread.clone(), rev: p.rev, spec }))
        });
        let delta = (p.values.is_some() || p.access.is_some() || was != Some(p.published)).then(|| {
            let delta = HubDashboardDelta {
                target: target.clone(),
                thread: p.thread,
                rev: p.rev,
                published: p.published,
                values: p.values.unwrap_or_default(),
                reset: false,
                access: p.access,
            };
            Message::notification(attach::names::DASHBOARD_DELTA, to_value(&delta))
        });
        for client in clients {
            if let Some(spec) = &spec {
                self.send_to(client, spec.clone());
            }
            if let Some(delta) = &delta {
                self.send_to(client, delta.clone());
            }
        }
    }

    /// `dashboardList`: answered here, from the index.
    pub(super) fn dashboard_list_query(&self, query: &hird_protocol::DashboardListQuery) -> Value {
        let targets: Vec<crate::dashboards::ListedTarget> = self
            .settings
            .targets
            .iter()
            .map(|d| crate::dashboards::ListedTarget { id: d.id.clone(), name: d.name.as_str().to_owned(), answers: self.dashboards_allowed(&d.id) })
            .collect();
        let reply = crate::dashboards::list(&self.dashboards.index, &targets, query);
        to_value(&hird_protocol::MeshQueryResult::DashboardList(reply))
    }

    /// Why a dashboard query to `dest` is refused here, if it is.
    pub(super) fn dashboard_query_refused(&self, dest: &TargetId, query: &MeshQuery) -> Option<ErrorObject> {
        let owner = match query {
            MeshQuery::DashboardGet(q) => &q.dashboard,
            MeshQuery::DashboardUpdate(q) => &q.dashboard,
            MeshQuery::DashboardRequestAccess(q) => &q.dashboard,
            _ => return None,
        };
        if owner.target().as_ref() != Some(dest) {
            return Some(err(ErrorCode::InvalidParams, format!("the dashboard {owner} is not on the target the query was sent to")));
        }
        let conn = self.targets.get(dest).and_then(|t| t.conn.as_ref())?;
        if !conn.ready || conn.session.features().is_some_and(|f| f.allows(&Capability::Dashboards)) {
            return None;
        }
        Some(err(ErrorCode::CapabilityMissing, format!("{}'s HIRD has no dashboards; update it first.", self.target_name(dest))))
    }

    // ── Settled ──────────────────────────────────────────────────────────────────────────

    /// Read the Settled flags of `threads` (dashboards of `target`) and send each one the
    /// target was not told yet.
    fn dashboard_settled_read(&mut self, target: &TargetId, threads: Vec<ThreadId>) {
        let threads: Vec<ThreadId> = threads.into_iter().filter(|t| self.dashboards.settled_reading.insert((target.clone(), t.clone()))).collect();
        if threads.is_empty() {
            return;
        }
        let target = target.clone();
        self.worker.submit(move |s| {
            let views = match s.drafts.views() {
                Ok(v) => v,
                Err(e) => return Some(CoreEvent::StoreError(e.to_string())),
            };
            let flags = threads
                .into_iter()
                .map(|th| {
                    let settled = views.iter().any(|v| v.target == target && v.thread_id == th && v.settled);
                    (th, settled)
                })
                .collect();
            Some(CoreEvent::DashboardSettled { target, flags })
        });
    }

    pub(super) fn dashboard_settled_read_done(&mut self, target: &TargetId, flags: Vec<(ThreadId, bool)>) {
        for (thread, settled) in flags {
            self.dashboards.settled_reading.remove(&(target.clone(), thread.clone()));
            self.dashboard_settled_send(target, thread, settled);
        }
        self.flush(target);
    }

    /// Send `settled` unless the target was told that already on this connection.
    fn dashboard_settled_send(&mut self, target: &TargetId, thread: ThreadId, settled: bool) {
        let key = (target.clone(), thread.clone());
        if self.dashboards.settled_sent.get(&key) == Some(&settled) || !self.dashboards_allowed(target) {
            return;
        }
        if self.send::<methods::DashboardSettled>(target, &DashboardSettledParams { thread, settled }, Pending::DashboardSettled) {
            self.dashboards.settled_sent.insert(key, settled);
        }
    }

    /// Views changed: tell each dashboard's target its owner's Settled flag, when it changed.
    pub(super) fn dashboards_views_changed(&mut self, views: &[crate::protocol::ThreadView]) {
        let mut touched = HashSet::new();
        for v in views {
            let key = (v.target.clone(), v.thread_id.clone());
            let dashboard = self.dashboards.index.contains(&key.0, &key.1) || self.dashboards.settled_sent.contains_key(&key);
            if dashboard && self.dashboards.settled_sent.get(&key) != Some(&v.settled) {
                self.dashboard_settled_send(&key.0, key.1, v.settled);
                touched.insert(key.0);
            }
        }
        for t in touched {
            self.flush(&t);
        }
    }

    /// A thread's summary arrived: a dashboard thread not yet told its flag is told now (one
    /// started before its dashboard was defined).
    pub(super) fn dashboards_thread_updated(&mut self, target: &TargetId, thread: &hird_protocol::ThreadSummary) {
        if thread.surface.as_ref() != Some(&ThreadSurface::Dashboard) {
            return;
        }
        let key = (target.clone(), thread.id.clone());
        if self.dashboards.settled_sent.contains_key(&key) || !self.dashboards_allowed(target) {
            return;
        }
        self.dashboard_settled_read(target, vec![thread.id.clone()]);
    }
}
