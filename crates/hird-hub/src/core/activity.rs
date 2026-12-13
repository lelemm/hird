//! Android's ongoing notification (P711). Sample the store only after changes and
//! share the projection across phones. P620 still delivers attention immediately.

use super::{Core, CoreEvent, Hello, log, to_value};
use hird_core::{ThreadKey, attention::AttentionMap, sidebar, state::AppState};
use hird_protocol::{
    attach::{self, ActivityCounts},
    rpc::Message,
};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(30);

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
}

impl Feed {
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
        if !self
            .clients
            .values()
            .any(|c| c.hello == Hello::Attached && c.activity.is_some())
        {
            self.activity = Feed::default();
            return;
        }
        if !self.activity.start(now) {
            return;
        }

        // The patch bases cover only rows changed since hub startup. Read the full
        // cached index on the store worker, including rows that survived a restart.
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

    fn send_activity(&mut self, counts: ActivityCounts) {
        for c in self
            .clients
            .values_mut()
            .filter(|c| c.hello == Hello::Attached)
        {
            if c.activity.as_mut().is_some_and(|a| a.changed(counts)) {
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
}
