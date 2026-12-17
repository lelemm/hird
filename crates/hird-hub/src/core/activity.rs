//! Android's ongoing notification (P711). Sample the store only after changes and
//! share the projection across phones. P620 still delivers attention immediately.

use super::{ClientKey, Core, CoreEvent, Hello, log, to_value};
use hird_core::{ThreadKey, attention::AttentionMap, sidebar, state::AppState};
use hird_protocol::{
    Address, MeshBudgetResult, TargetId,
    attach::{self, ActivityCounts},
    rpc::Message,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Above Tailscale's 45 s `sessionActiveTimeout` so background activity updates let
/// Tailscale's 3 s disco heartbeat settle between summaries instead of pinning the radio
/// permanently active.
const INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub(super) struct Subscription {
    sent: Option<ActivityCounts>,
}

impl Subscription {
    fn changed(&mut self, counts: ActivityCounts) -> bool {
        self.sent.replace(counts) != Some(counts)
    }
}

#[derive(Debug, Default)]
pub(super) struct Feed {
    pub(super) dirty: bool,
    pending: bool,
    sampled: Option<Instant>,
    last: Option<ActivityCounts>,
    // Only exhausted roots can affect the sidebar mark. Retain them across phone attaches.
    pub(super) budgets: BTreeMap<Address, MeshBudgetResult>,
}

impl Feed {
    /// Observe the same status replies and changes as the window, without extra requests.
    /// Returns `Some((root, exhausted))` when a root enters or leaves the exhausted set.
    pub(super) fn budget(&mut self, target: &TargetId, value: &serde_json::Value) -> Option<(Address, bool)> {
        let Ok(budget) = serde_json::from_value::<MeshBudgetResult>(value.clone()) else {
            return None;
        };
        if budget.root.target().as_ref() != Some(target) {
            return None;
        }
        let root = budget.root.clone();
        if budget.exhausted {
            let was_exhausted = self.budgets.contains_key(&root);
            self.dirty |= self.budgets.get(&root) != Some(&budget);
            self.budgets.insert(root.clone(), budget);
            (!was_exhausted).then_some((root, true))
        } else {
            let removed = self.budgets.remove(&root).is_some();
            self.dirty |= removed;
            removed.then_some((root, false))
        }
    }

    fn start(&mut self, now: Instant) -> bool {
        if self.pending
            || !self.dirty
            || self
                .sampled
                .is_some_and(|at| now.duration_since(at) < INTERVAL)
        {
            return false;
        }
        self.dirty = false;
        self.pending = true;
        true
    }

    fn finish(&mut self, now: Instant) {
        self.pending = false;
        self.sampled = Some(now);
    }
}

impl Core {
    pub(super) fn activity_tick(&mut self, now: Instant) {
        if !self.activity.dirty || self.activity.pending {
            return;
        }
        let has_subscriber = self
            .clients
            .values()
            .any(|c| c.hello == Hello::Attached && c.activity.is_some());
        if !has_subscriber {
            self.activity.dirty = false;
            self.activity.sampled = None;
            return;
        }
        // Only the initial capability-establishing snapshot goes to foreground clients; after
        // that, foreground clients project activity from their own live sidebar.
        let needed = self.clients.values().any(|c| {
            c.hello == Hello::Attached
                && c.activity.as_ref().is_some_and(|a| a.sent.is_none() || c.background)
        });
        if !needed {
            return;
        }
        if !self.activity.start(now) {
            return;
        }

        // The patch bases cover only rows changed since hub startup. Read the full
        // cached index on the store worker, including rows that survived a restart.
        let budgets = self.activity.budgets.clone();
        let targets = self.entries();
        let current: Vec<_> = self
            .targets
            .iter()
            .filter(|(_, t)| t.conn.as_ref().is_some_and(|c| c.index_synced))
            .map(|(id, _)| id.clone())
            .collect();
        self.worker.submit(move |s| {
            let mut state = AppState::default();
            for target in &targets {
                let rows = match s.cache.threads(&target.id) {
                    Ok(rows) => rows,
                    Err(error) => return Some(CoreEvent::Activity(Err(error.to_string()))),
                };
                for row in rows {
                    state.upsert_summary(&target.id, row);
                }
            }
            state.budgets = budgets;
            state.set_targets(targets);
            for t in &mut state.targets {
                t.commands_current = current.contains(&t.entry.id);
            }
            let views = match s.drafts.views() {
                Ok(views) => views,
                Err(error) => return Some(CoreEvent::Activity(Err(error.to_string()))),
            };
            for view in views {
                let pref = state
                    .view
                    .entry(ThreadKey::new(view.target, view.thread_id))
                    .or_default();
                pref.unseen = view.unseen;
                pref.dismissed = view.dismissed;
            }
            let counts = sidebar::activity_counts(&state, &AttentionMap::compute(&state));
            Some(CoreEvent::Activity(Ok(counts)))
        });
    }

    pub(super) fn activity_ready(&mut self, result: Result<ActivityCounts, String>) {
        match result {
            Ok(counts) => {
                self.activity.finish(Instant::now());
                self.send_activity(counts);
            }
            Err(error) => {
                self.activity.pending = false;
                self.activity.sampled = Some(Instant::now());
                self.activity.dirty = true;
                log(format!("cannot read notification activity: {error}"));
            }
        }
    }

    /// When a subscribed phone enters the background, piggyback the latest activity snapshot
    /// on the visibility burst (zero extra radio wake) or schedule a fresh sample if dirty.
    pub(super) fn activity_on_background(&mut self, client: ClientKey) {
        let Some(c) = self.clients.get_mut(&client) else { return };
        if c.hello != Hello::Attached {
            return;
        }
        let Some(sub) = c.activity.as_mut() else { return };
        if !self.activity.dirty
            && let Some(counts) = self.activity.last
            && sub.changed(counts)
        {
            let _ = c.tx.send(Message::notification(
                attach::names::NOTIFICATIONS_ACTIVITY,
                to_value(&counts),
            ));
        }
    }

    fn send_activity(&mut self, counts: ActivityCounts) {
        self.activity.last = Some(counts);
        for c in self
            .clients
            .values_mut()
            .filter(|c| c.hello == Hello::Attached)
        {
            if c.activity
                .as_mut()
                .is_some_and(|a| (a.sent.is_none() || c.background) && a.changed(counts))
            {
                let _ = c.tx.send(Message::notification(
                    attach::names::NOTIFICATIONS_ACTIVITY,
                    to_value(&counts),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_excludes_an_unseen_paused_root_until_its_budget_is_freed() {
        use serde_json::json;
        let mut feed = Feed::default();
        let mut state = AppState::default();
        let key = ThreadKey::new(TargetId::new("here"), hird_protocol::ThreadId::new("root"));
        state.upsert_summary(
            &key.target,
            serde_json::from_value(json!({
                "id":"root", "instance":"fake", "title":"T", "cwd":"/w", "state":"idle",
                "control":"free", "originKind":"hird", "createdAt":"2026-12-10T00:00:00Z",
                "updatedAt":"2026-12-10T00:00:00Z"
            }))
            .unwrap(),
        );
        state.view.entry(key.clone()).or_default().unseen = true;
        let mut budget = MeshBudgetResult {
            root: key.address(),
            allowance: Default::default(),
            used: Default::default(),
            exhausted: true,
            held: Some(1),
            acted_at: None,
        };
        for (exhausted, unread) in [(true, 0), (false, 1)] {
            budget.exhausted = exhausted;
            feed.budget(&key.target, &json!(budget));
            assert!(std::mem::take(&mut feed.dirty));
            state.budgets = feed.budgets.clone();
            assert_eq!(
                sidebar::activity_counts(&state, &AttentionMap::compute(&state)).unread,
                unread
            );
        }
    }

    #[test]
    fn activity_coalesces_and_never_repeats_an_unchanged_count() {
        let mut feed = Feed::default();
        let mut phone = Subscription::default();
        let now = Instant::now();
        assert!(!feed.start(now));
        feed.dirty = true;
        assert!(feed.start(now));
        feed.dirty = true; // A change while the store is reading survives.
        assert!(!feed.start(now));
        let idle = ActivityCounts::default();
        feed.finish(now);
        assert!(phone.changed(idle));
        assert!(!feed.start(now + INTERVAL - Duration::from_millis(1)));
        assert!(feed.start(now + INTERVAL));
        feed.finish(now + INTERVAL);
        assert!(!phone.changed(idle));
        assert!(Subscription::default().changed(idle));
        assert!(!feed.start(now + INTERVAL * 2));
        feed.dirty = true;
        assert!(feed.start(now + INTERVAL * 2));
        assert!(phone.changed(ActivityCounts { workers: 1, ..idle }));
    }

    #[test]
    fn budget_flips_report_entering_and_leaving_exhausted() {
        use serde_json::json;
        let mut feed = Feed::default();
        let target = TargetId::new("here");
        let root = hird_protocol::Address::new(&target, &hird_protocol::ThreadId::new("root"));
        let mut budget = MeshBudgetResult {
            root: root.clone(),
            allowance: Default::default(),
            used: Default::default(),
            exhausted: false,
            held: None,
            acted_at: None,
        };
        assert_eq!(feed.budget(&target, &json!(budget)), None);
        budget.exhausted = true;
        budget.held = Some(1);
        assert_eq!(feed.budget(&target, &json!(budget)), Some((root.clone(), true)));
        budget.held = Some(2);
        assert_eq!(feed.budget(&target, &json!(budget)), None, "already exhausted");
        budget.exhausted = false;
        budget.held = None;
        assert_eq!(feed.budget(&target, &json!(budget)), Some((root, false)));
        assert_eq!(feed.budget(&target, &json!(budget)), None, "already clear");
    }
}
