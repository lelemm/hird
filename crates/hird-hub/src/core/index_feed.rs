//! The thread index as the hub forwards it to its windows (P619).
//!
//! - **Coalescing.** A change that only touches volatile fields ([`VOLATILE`]: activity time,
//!   preview, git, running commands …) waits up to [`HOLD`] with the target's other held
//!   changes and goes out with them, the newest summary of each thread once. Any other change
//!   (state, turn, control, archive, title, a new thread) is urgent: it flushes what the target
//!   holds and goes out at once, after it. Held changes leave in the order the target made them,
//!   so a window's sync token never claims a change it has not received.
//! - **Patches.** A window that asked for `indexPatches` gets a change of a thread it already
//!   holds as `hub/index/patch`: the fields that differ from the summary the hub last sent,
//!   and a hash of the result ([`attach::summary_hash`]).
//! - **Background.** A window in the background (`hub/client/visibility`) gets only changes
//!   that can move its "needs you" count ([`attention_changed`], P620); for a thread whose
//!   change it skipped, the next one is a patch from what it holds (whole, if the hub had sent
//!   it nothing). It gets no
//!   target telemetry, no `hub/index/changed`, and no live events of the threads it has open
//!   (they are named in the answer when it comes back, to subscribe again).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hird_protocol::attach::{self, IndexPatch};
use hird_protocol::methods::names;
use hird_protocol::{SyncToken, TargetId, ThreadId, ThreadRemovedParams, ThreadSummary, ThreadUpdatedParams};
use serde_json::to_value;

use super::{Core, Key};

/// The longest a volatile change waits (at most two index updates a second per target).
pub(super) const HOLD: Duration = Duration::from_millis(500);

/// Summary fields whose change alone may wait for [`HOLD`] and is not sent to a window in the
/// background. Every other field is urgent.
#[cfg(test)]
pub(super) const VOLATILE: &[&str] = &[
    "updatedAt", "preview", "git", "branch", "repo", "runningCommands", "artifacts",
    "related", "linkedChildren", "children", "peers", "wake", "model", "modelOff",
];

#[derive(Default)]
struct HeldTarget {
    /// Held changes in target arrival order; tombstones (`None`) mark replaced entries.
    order: Vec<Option<(ThreadSummary, SyncToken)>>,
    /// Index of each thread's live entry in `order` for O(1) coalescing.
    pos: HashMap<ThreadId, usize>,
}

impl HeldTarget {
    fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    fn push(&mut self, thread: ThreadSummary, token: SyncToken) {
        if let Some(prev) = self.pos.insert(thread.id.clone(), self.order.len()) {
            self.order[prev] = None;
        }
        self.order.push(Some((thread, token)));
    }

    fn remove(&mut self, id: &ThreadId) {
        if let Some(prev) = self.pos.remove(id) {
            self.order[prev] = None;
        }
    }

    fn into_iter(self) -> impl Iterator<Item = (ThreadSummary, SyncToken)> {
        self.order.into_iter().flatten()
    }
}

#[derive(Default)]
pub(super) struct IndexFeed {
    /// The summary each thread had in the last change sent, with its lazily-computed hash.
    pub(super) sent: HashMap<Key, (ThreadSummary, Option<String>)>,
    /// Per target: changes waiting, in the order the target made them (oldest first).
    held: HashMap<TargetId, HeldTarget>,
    /// Per target: when a change last went out.
    last_flush: HashMap<TargetId, Instant>,
}

/// Whether a window in the background needs this change now (P620): it can change the "N need
/// you" count its notifications show — a thread starts or stops needing the user, one that
/// needs the user is taken by another program or let go (a thread held elsewhere is not "needs
/// you" here), or a new thread already needs the user. Everything else — a turn starting and
/// ending, whose writer flips with it, titles, volatile fields — waits until the window comes
/// back and syncs from its token.
///
/// An orchestration root (a thread no agent spawned) only needs its busy/idle and writer
/// flips forwarded when its orchestration budget is exhausted: only then does its
/// `budget_mark` flip between `Reached` (while busy) and `Paused` ("needs you", when idle).
/// Ordinary root threads and workers wait for the foreground sync, avoiding hundreds of
/// cellular radio wakeups per hour while turns run.
pub(super) fn attention_changed(prev: Option<&ThreadSummary>, next: &ThreadSummary, budget_exhausted: bool) -> bool {
    use hird_protocol::ThreadState;
    let needs = |s: &ThreadSummary| s.state == ThreadState::NeedsAttention;
    let busy = |s: &ThreadSummary| matches!(s.state, ThreadState::Running | ThreadState::Waiting);
    let exhausted_root = budget_exhausted && next.spawned_by.is_none();
    match prev {
        None => needs(next),
        Some(prev) => {
            needs(prev) != needs(next)
                || ((needs(next) || exhausted_root) && prev.control.may_act() != next.control.may_act())
                || (exhausted_root && busy(prev) != busy(next))
        }
    }
}

/// Whether `next` differs from `prev` in an urgent field (direct struct comparison, zero
/// allocation; exhaustive destructuring keeps it in lockstep with `ThreadSummary`).
pub(super) fn urgent(prev: Option<&ThreadSummary>, next: &ThreadSummary) -> bool {
    let Some(prev) = prev else { return true };
    let ThreadSummary {
        // Volatile fields (must match `VOLATILE`):
        wake: _,
        preview: _,
        repo: _,
        git: _,
        branch: _,
        model: _,
        model_off: _,
        related: _,
        linked_children: _,
        artifacts: _,
        children: _,
        peers: _,
        updated_at: _,
        running_commands: _,
        // Urgent fields:
        gist,
        schedule,
        resource_incident,
        id,
        instance,
        native_id,
        title,
        cwd,
        project,
        worktree,
        state,
        control,
        control_holder,
        forked_from,
        spawned_by,
        reports_to_parent,
        root,
        origin_kind,
        created_at,
        archived,
        agents,
        hold,
        fast,
        ultrafast,
        placement,
        subagent,
        unavailable,
        permission_mode,
        turn_active,
        surface,
    } = prev;
    gist != &next.gist
        || schedule != &next.schedule
        || resource_incident != &next.resource_incident
        || id != &next.id
        || instance != &next.instance
        || native_id != &next.native_id
        || title != &next.title
        || cwd != &next.cwd
        || project != &next.project
        || worktree != &next.worktree
        || state != &next.state
        || control != &next.control
        || control_holder != &next.control_holder
        || forked_from != &next.forked_from
        || spawned_by != &next.spawned_by
        || reports_to_parent != &next.reports_to_parent
        || root != &next.root
        || origin_kind != &next.origin_kind
        || created_at != &next.created_at
        || archived != &next.archived
        || surface != &next.surface
        || agents != &next.agents
        || hold != &next.hold
        || fast != &next.fast
        || ultrafast != &next.ultrafast
        || placement != &next.placement
        || subagent != &next.subagent
        || unavailable != &next.unavailable
        || permission_mode != &next.permission_mode
        || turn_active != &next.turn_active
}

impl Core {
    /// A target's `thread/updated`, after the cache holds it.
    pub(super) fn index_updated(&mut self, target: TargetId, thread: ThreadSummary, token: SyncToken) {
        // A change the worker reported for a target removed since must not bring its row back.
        if !self.targets.contains_key(&target) {
            return;
        }
        self.dashboards_thread_updated(&target, &thread);
        let key = (target.clone(), thread.id.clone());
        let now = Instant::now();
        let is_urgent = urgent(self.index_feed.sent.get(&key).map(|(s, _)| s), &thread);
        let open = self.index_feed.last_flush.get(&target).is_none_or(|at| now.duration_since(*at) >= HOLD);
        let held = self.index_feed.held.entry(target.clone()).or_default();
        held.push(thread, token);
        if is_urgent || open {
            self.flush_index(&target, now);
        }
    }

    /// A target's `thread/removed`, after the cache holds it.
    pub(super) fn index_removed(&mut self, target: TargetId, removed: ThreadRemovedParams, was_exhausted: bool) {
        if !self.targets.contains_key(&target) {
            return;
        }
        let now = Instant::now();
        if let Some(held) = self.index_feed.held.get_mut(&target) {
            held.remove(&removed.thread_id);
        }
        self.flush_index(&target, now);
        let key = (target.clone(), removed.thread_id.clone());
        self.activity.dirty = true;
        let prev = self.index_feed.sent.remove(&key);
        let prev_needed = prev.as_ref().is_some_and(|(s, _)| {
            s.state == hird_protocol::ThreadState::NeedsAttention
                || (was_exhausted && s.spawned_by.is_none())
        });
        let message = Self::routed_notification(&target, names::THREAD_REMOVED, to_value(&removed).unwrap_or_default());
        for c in self.clients.values_mut().filter(|c| c.hello == super::Hello::Attached) {
            c.index_stale.remove(&key);
            if c.background && !prev_needed {
                continue;
            }
            let _ = c.tx.send(message.clone());
        }
    }

    /// The hub synced a target itself: what it learned is what the windows will sync to.
    pub(super) fn index_synced(&mut self, target: &TargetId, changed: &[ThreadSummary], removed: &[ThreadId]) {
        self.activity.dirty = true;
        self.flush_index(target, Instant::now());
        for s in changed {
            self.index_feed.sent.insert((target.clone(), s.id.clone()), (s.clone(), None));
        }
        for id in removed {
            self.index_feed.sent.remove(&(target.clone(), id.clone()));
        }
    }

    /// A removed target: nothing it held is sent, and nothing is kept for it.
    pub(super) fn index_target_removed(&mut self, target: &TargetId) {
        self.activity.dirty = true;
        self.index_feed.held.remove(target);
        self.index_feed.last_flush.remove(target);
        self.index_feed.sent.retain(|(t, _), _| t != target);
        for c in self.clients.values_mut() {
            c.index_stale.retain(|(t, _), _| t != target);
        }
    }

    /// Sends every held change whose window has passed.
    pub(super) fn index_tick(&mut self, now: Instant) {
        let due: Vec<TargetId> = self.index_feed.held.iter()
            .filter(|(t, held)| !held.is_empty() && self.index_feed.last_flush.get(*t).is_none_or(|at| now.duration_since(*at) >= HOLD))
            .map(|(t, _)| t.clone())
            .collect();
        for target in due {
            self.flush_index(&target, now);
        }
    }

    /// Sends what `target` holds, oldest first.
    fn flush_index(&mut self, target: &TargetId, now: Instant) {
        let Some(held) = self.index_feed.held.remove(target).filter(|h| !h.is_empty()) else { return };
        self.index_feed.last_flush.insert(target.clone(), now);
        for (thread, token) in held.into_iter() {
            self.send_index_change(target, thread, token);
        }
    }

    fn send_index_change(&mut self, target: &TargetId, thread: ThreadSummary, token: SyncToken) {
        let key = (target.clone(), thread.id.clone());
        let prev = self.index_feed.sent.remove(&key);
        if let Some((prev_summary, prev_hash)) = &prev
            && *prev_summary == thread
        {
            // Nothing in the summary changed (a held change undone): nothing to send.
            self.index_feed.sent.insert(key, (thread, prev_hash.clone()));
            return;
        }
        let hash = attach::summary_hash(&thread);
        if let Some((prev_summary, prev_hash)) = &prev {
            let same_hash = prev_hash.as_deref().map_or_else(|| attach::summary_hash(prev_summary) == hash, |h| h == hash);
            if same_hash {
                self.index_feed.sent.insert(key, (thread, Some(hash)));
                return;
            }
        }
        self.activity.dirty = true;
        let budget_exhausted = thread.spawned_by.is_none()
            && self.activity.budgets.contains_key(&hird_protocol::Address::new(target, &thread.id));
        let attention = attention_changed(prev.as_ref().map(|(s, _)| s), &thread, budget_exhausted);
        let encode_patch_from = |base: &ThreadSummary| -> Option<Arc<[u8]>> {
            let (set, unset) = attach::summary_diff(base, &thread);
            let patch = IndexPatch {
                target: target.clone(),
                thread_id: thread.id.clone(),
                token: token.clone(),
                set,
                unset,
                hash: hash.clone(),
            };
            attach::encode_notification_frames(attach::names::INDEX_PATCH, &patch, Some(0))
                .ok()
                .map(Arc::from)
        };
        let mut shared_patch: Option<Option<Arc<[u8]>>> = None;
        let mut shared_full: Option<Option<Arc<[u8]>>> = None;
        for c in self.clients.values_mut().filter(|c| c.hello == super::Hello::Attached) {
            if c.background && !attention {
                // What it holds stays the base of the change it gets next.
                c.index_stale.entry(key.clone()).or_insert_with(|| prev.as_ref().map(|(p, _)| p.clone()));
                continue;
            }
            match (c.index_stale.remove(&key), &prev) {
                (Some(Some(base)), _) if c.index_patches => {
                    if let Some(frames) = encode_patch_from(&base) {
                        let _ = c.tx.send_preencoded(Cow::Borrowed(attach::names::INDEX_PATCH), frames);
                    }
                }
                (None, Some((prev_summary, _))) if c.index_patches => {
                    let frames = shared_patch.get_or_insert_with(|| encode_patch_from(prev_summary));
                    if let Some(frames) = frames.as_ref() {
                        let _ = c.tx.send_preencoded(Cow::Borrowed(attach::names::INDEX_PATCH), frames.clone());
                    }
                }
                _ => {
                    let frames = shared_full.get_or_insert_with(|| {
                        let params = ThreadUpdatedParams { thread: thread.clone(), token: token.clone(), rev: None };
                        attach::encode_routed_notification_frames(target, names::THREAD_UPDATED, &params, Some(0))
                            .ok()
                            .map(Arc::from)
                    });
                    if let Some(frames) = frames.as_ref() {
                        let _ = c.tx.send_preencoded(Cow::Borrowed(names::THREAD_UPDATED), frames.clone());
                    }
                }
            }
        }
        self.index_feed.sent.insert(key, (thread, Some(hash)));
    }

    /// `hub/index/get`: the base of the thread's next patch.
    pub(super) fn index_get(&mut self, client: super::ClientKey, thread: &attach::ThreadRef) -> attach::IndexGetResult {
        let key = (thread.target.clone(), thread.thread_id.clone());
        if let Some(c) = self.clients.get_mut(&client) {
            c.index_stale.remove(&key);
        }
        attach::IndexGetResult { thread: self.index_feed.sent.get(&key).map(|(s, _)| s.clone()) }
    }

    /// When a root's orchestration budget becomes exhausted, any background client that skipped
    /// its recent `Running -> Done` or `control` change needs the current summary so its
    /// `budget_mark` reflects "needs you" immediately.
    pub(super) fn flush_stale_root_for_background(&mut self, target: &TargetId, thread_id: &ThreadId) {
        let key = (target.clone(), thread_id.clone());
        let Some((thread, cached_hash)) = self.index_feed.sent.get(&key) else { return };
        let token = self.tokens.get(target).cloned().unwrap_or_default();
        let hash = cached_hash.clone().unwrap_or_else(|| attach::summary_hash(thread));
        for c in self.clients.values_mut().filter(|c| c.hello == super::Hello::Attached && c.background) {
            let Some(stale_base) = c.index_stale.remove(&key) else { continue };
            match stale_base {
                Some(base) if c.index_patches => {
                    let (set, unset) = attach::summary_diff(&base, thread);
                    let patch = IndexPatch {
                        target: target.clone(),
                        thread_id: thread.id.clone(),
                        token: token.clone(),
                        set,
                        unset,
                        hash: hash.clone(),
                    };
                    if let Ok(frames) = attach::encode_notification_frames(attach::names::INDEX_PATCH, &patch, Some(0)) {
                        let _ = c.tx.send_preencoded(Cow::Borrowed(attach::names::INDEX_PATCH), Arc::from(frames));
                    }
                }
                _ => {
                    let params = ThreadUpdatedParams { thread: thread.clone(), token: token.clone(), rev: None };
                    if let Ok(frames) = attach::encode_routed_notification_frames(target, names::THREAD_UPDATED, &params, Some(0)) {
                        let _ = c.tx.send_preencoded(Cow::Borrowed(names::THREAD_UPDATED), Arc::from(frames));
                    }
                }
            }
        }
    }

    /// `hub/client/visibility`.
    pub(super) fn client_visibility(&mut self, client: super::ClientKey, params: attach::ClientVisibilityParams) -> attach::ClientVisibilityResult {
        let attach::ClientVisibilityParams { background, resume } = params;
        let Some(c) = self.clients.get_mut(&client) else { return Default::default() };
        let was = std::mem::replace(&mut c.background, background);
        c.follow_background();
        if background {
            // Not caught up yet and away again: still a gap to report on the next return.
            let resuming: Vec<_> = c.resuming.drain().collect();
            c.missed_events.extend(resuming);
            if !was {
                self.activity_on_background(client);
            }
            return Default::default();
        }
        if !was {
            return Default::default();
        }
        // Back in the foreground: it syncs the index from its token, so nothing it skipped is
        // owed to it whole any more.
        c.index_stale.clear();
        // Their live events stay held until the window's resubscription has sent the catch-up
        // (`hold`), so nothing newer than the gap arrives ahead of it.
        let mut missed: Vec<_> = c.missed_events.drain().filter(|key| c.subs.contains(key)).collect();
        c.resuming.extend(missed.iter().cloned());
        // A visibility hint can only shorten a replay the client is already
        // owed. It cannot subscribe to a new thread or bypass a reset.
        if let Some(view) = resume {
            let key = (view.target, view.thread_id);
            if let Some(index) = missed.iter().position(|k| *k == key)
                && self.replay_since(client, &key, view.position)
            {
                missed.swap_remove(index);
                if let Some(c) = self.clients.get_mut(&client) { c.resuming.remove(&key); }
            }
        }
        let mut resubscribe: Vec<attach::ThreadRef> = missed.into_iter()
            .map(|(target, thread_id)| attach::ThreadRef { target, thread_id })
            .collect();
        resubscribe.sort_by(|a, b| (&a.target, &a.thread_id).cmp(&(&b.target, &b.thread_id)));
        self.send_telemetry_snapshots(client);
        self.flush_missed_background(client);
        attach::ClientVisibilityResult { resubscribe }
    }

    /// Whether any attached window in the foreground shows target telemetry.
    pub(super) fn telemetry_wanted(&self) -> bool {
        self.clients.values().any(|c| c.hello == super::Hello::Attached && !c.background)
    }
}

#[cfg(test)]
mod tests {
    use super::attention_changed;
    use hird_protocol::ThreadSummary;

    fn row(state: &str, spawned_by: Option<&str>) -> ThreadSummary {
        let mut v = serde_json::json!({ "id": "t1", "instance": "fake", "title": "T", "cwd": "/w", "state": state,
            "control": "free", "originKind": "hird", "createdAt": "2026-12-10T00:00:00Z", "updatedAt": "2026-12-10T00:00:00Z" });
        if let Some(parent) = spawned_by {
            v["spawnedBy"] = serde_json::json!(parent);
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn urgent_matches_summary_diff_against_volatile() {
        let base = row("idle", None);
        let mut volatile_only = base.clone();
        volatile_only.preview = "new preview".into();
        volatile_only.updated_at = "2026-12-11T00:00:00Z".into();
        volatile_only.branch = Some("feat".into());
        volatile_only.children = 3;
        volatile_only.peers = 2;
        assert!(!super::urgent(Some(&base), &volatile_only));
        let (set, unset) = hird_protocol::attach::summary_diff(&base, &volatile_only);
        assert!(!set.keys().chain(unset.iter()).any(|k| !super::VOLATILE.contains(&k.as_str())));

        let mut title_changed = base.clone();
        title_changed.title = "Renamed".into();
        assert!(super::urgent(Some(&base), &title_changed));
        let (set, unset) = hird_protocol::attach::summary_diff(&base, &title_changed);
        assert!(set.keys().chain(unset.iter()).any(|k| !super::VOLATILE.contains(&k.as_str())));

        let mut state_changed = base.clone();
        state_changed.state = hird_protocol::ThreadState::Running;
        assert!(super::urgent(Some(&base), &state_changed));
    }

    #[test]
    fn only_an_exhausted_roots_end_of_turn_reaches_a_background_window() {
        // An ordinary root (budget not exhausted) does not wake a background phone on turn flips.
        assert!(!attention_changed(Some(&row("running", None)), &row("done", None), false));
        assert!(!attention_changed(Some(&row("done", None)), &row("running", None), false));
        // An exhausted root's Running -> Done turns its budget mark into "paused" (needs you).
        assert!(attention_changed(Some(&row("running", None)), &row("done", None), true));
        assert!(attention_changed(Some(&row("done", None)), &row("running", None), true));
        // A worker's turn flips stay held back even if budget_exhausted were passed; only "needs you" moves the count.
        let worker = Some("tcadadcac6b0f07345f094192/hird-parent");
        assert!(!attention_changed(Some(&row("running", worker)), &row("done", worker), false));
        assert!(!attention_changed(Some(&row("running", worker)), &row("done", worker), true));
        assert!(attention_changed(Some(&row("running", worker)), &row("needsAttention", worker), false));
        // Unchanged busy-ness is not news for an exhausted root either.
        assert!(!attention_changed(Some(&row("done", None)), &row("idle", None), true));
    }
}
