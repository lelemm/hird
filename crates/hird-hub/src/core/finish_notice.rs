//! "Tell me when it finishes" (P629). The user turns it on in a thread's menu (a thread view's
//! `finishNotice`, kept with pin and mute). When that thread's turn has ended and nothing it
//! started is still going — its own turn, its workers' and their workers', on any target — the
//! hub tells the user once, under the rules agent calls obey:
//!
//! - nothing during a **Do not disturb** range, nothing while a desktop client of the hub had
//!   input in the last two minutes (the user is at the desktop and sees it there);
//! - **Notify**: `hub/notifications/finished` to every window that subscribed to the request
//!   feed (the phone), at once, in the background too; and the native notification on the hub's
//!   computer when it has one;
//! - **Call me**: the phone rings as for an agent's `call_user`, under the hub's **Calls from
//!   agents** policy (the user's own menu choice is the prior authorization *Require prior
//!   authorization* asks for); when the ring is not allowed or cannot be made now, a
//!   notification instead.
//!
//! A thread that needs the user is already announced by its request: it counts as still going
//! here, so it is not announced twice. It stays on until the user turns it off.

use super::*;
use hird_protocol::attach::{FinishNotice, FinishedNotice};

/// Desktop input this recent suppresses the notice (as it suppresses an agent's ring).
const DESKTOP_IDLE: Duration = Duration::from_secs(120);
/// A parent chain longer than this is treated as a loop.
const MAX_DEPTH: usize = 64;
/// Native notifications on the hub's computer kept open at once; the oldest goes first.
const MAX_DESKTOP: usize = 8;

#[derive(Default)]
pub(super) struct FinishWatches {
    /// The watched threads and how to tell the user.
    modes: HashMap<Key, FinishNotice>,
    /// Whether each watched thread's family was still going when last looked at.
    busy: HashMap<Key, bool>,
    /// A thread's state or a watch changed since the last look.
    dirty: bool,
    /// Set while a listing rebuilds the states: looks wait for the tick.
    pub(super) hold: bool,
    /// The last notice id.
    serial: u64,
    /// The native notifications posted, by thread: dropping the sender withdraws one.
    desktop: Vec<(Key, mpsc::UnboundedSender<crate::notify::Notification>)>,
    /// What was told, for tests and the log: (thread, how).
    #[cfg(test)]
    pub(super) told: Vec<(Key, &'static str)>,
}

impl FinishWatches {
    /// Seeds the watches the view store holds at start.
    pub(super) fn load(watched: impl IntoIterator<Item = (Key, FinishNotice)>) -> Self {
        let modes: HashMap<_, _> = watched.into_iter().collect();
        Self { dirty: !modes.is_empty(), modes, ..Default::default() }
    }

    pub(super) fn is_watching(&self, key: &Key) -> bool {
        self.modes.contains_key(key)
    }

}

/// Whether a thread in `state` is still going: running, waiting on others, or needing the user.
fn going(state: &ThreadState) -> bool {
    matches!(state, ThreadState::Running | ThreadState::NeedsAttention | ThreadState::Waiting)
}

impl Core {
    /// The view store changed: the watches follow it.
    pub(super) fn finish_views_changed(&mut self, views: &[ext::ThreadView]) {
        for v in views {
            let key = (v.target.clone(), v.thread_id.clone());
            match &v.finish_notice {
                Some(mode) if !matches!(mode, FinishNotice::Unknown(_)) => {
                    if self.finish.modes.insert(key.clone(), mode.clone()).is_none() {
                        // Turned on: what it is doing now is the base, so a thread already
                        // idle is not announced at once.
                        let busy = self.family_going(&key);
                        self.finish.busy.insert(key, busy);
                    }
                }
                _ => {
                    self.finish.modes.remove(&key);
                    self.finish.busy.remove(&key);
                    self.finish_withdraw(&key);
                }
            }
        }
        self.finish.dirty |= !self.finish.modes.is_empty();
    }

    /// At start: what the cache says each watched family was doing is the base, so one that
    /// finished while the hub was away is told once the hub hears of it.
    pub(super) fn finish_seed(&mut self) {
        let keys: Vec<Key> = self.finish.modes.keys().cloned().collect();
        for key in keys {
            if let Some(busy) = self.family_state(&key) {
                self.finish.busy.insert(key, busy);
            }
        }
    }

    /// Whether the thread or anything it started (transitively, on any target) is still going.
    /// `None` while the thread's own state is not known.
    fn family_state(&self, key: &Key) -> Option<bool> {
        let own = self.thread_states.get(key)?;
        if going(own) {
            return Some(true);
        }
        Some(self.thread_states.iter().any(|(k, s)| k != key && going(s) && self.descends_from(k, key)))
    }

    fn family_going(&self, key: &Key) -> bool {
        self.family_state(key).unwrap_or(false)
    }

    fn descends_from(&self, k: &Key, ancestor: &Key) -> bool {
        let mut at = k;
        for _ in 0..MAX_DEPTH {
            match self.browser.parents.get(at) {
                Some(parent) if parent == ancestor => return true,
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    }

    /// While a connected target is still listing its index, a family can look finished only
    /// because its running members are not listed yet.
    fn finish_listing(&self) -> bool {
        self.finish.hold || self.targets.values().any(|t| t.conn.as_ref().is_some_and(|c| c.ready && (!c.index_synced || c.sync_full)))
    }

    /// A thread's state changed: its watched ancestors (and itself) are looked at now, so an
    /// end followed at once by a new turn is not missed. During a listing, on the next tick.
    pub(super) fn finish_noted(&mut self, key: &Key) {
        if self.finish.modes.is_empty() {
            return;
        }
        if self.finish_listing() {
            self.finish.dirty = true;
            return;
        }
        let mut at = key.clone();
        for _ in 0..MAX_DEPTH {
            if self.finish.modes.contains_key(&at) {
                self.finish_look(&at);
            }
            match self.browser.parents.get(&at) {
                Some(parent) => at = parent.clone(),
                None => break,
            }
        }
    }

    /// Looks at the watched threads after a listing (the hub's tick).
    pub(super) fn finish_tick(&mut self) {
        if !self.finish.dirty || self.finish_listing() {
            return;
        }
        self.finish.dirty = false;
        let keys: Vec<Key> = self.finish.modes.keys().cloned().collect();
        for key in keys {
            self.finish_look(&key);
        }
    }

    /// Compares a watched family with the last look: from going to stopped, tell the user.
    fn finish_look(&mut self, key: &Key) {
        let Some(now) = self.family_state(key) else { return };
        let before = self.finish.busy.insert(key.clone(), now);
        if now {
            self.finish_withdraw(key);
        } else if before == Some(true) {
            self.finished(key);
        }
    }

    /// The watched thread's family finished: tell the user, if the rules allow it now.
    fn finished(&mut self, key: &Key) {
        let Some(mode) = self.finish.modes.get(key).cloned() else { return };
        let state = self.thread_states.get(key).cloned().unwrap_or(ThreadState::Idle);
        if self.agent_call_quiet_now() {
            log(format!("{}/{}: finished during Do not disturb; not announced", key.0, key.1));
            return;
        }
        if self.desktop_active() {
            log(format!("{}/{}: finished while the desktop is in use; not announced", key.0, key.1));
            return;
        }
        let title = self.index_feed.sent.get(key).map(|(s, _)| attach::one_line(&s.title, 120))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| key.1.to_string());
        let target_name = self.targets.get(&key.0).map(|t| t.def.name.to_string());
        if mode == FinishNotice::Call {
            match self.finish_ring(key, &title, &state) {
                Ok(()) => {
                    #[cfg(test)]
                    self.finish.told.push((key.clone(), "call"));
                    return;
                }
                Err(why) => log(format!("{}/{}: finished; cannot ring ({why}), notifying", key.0, key.1)),
            }
        }
        self.finish.serial += 1;
        let notice = FinishedNotice {
            id: self.finish.serial,
            target: key.0.clone(),
            thread_id: key.1.clone(),
            title,
            state,
            target_name,
            at_ms: now_ms(),
        };
        let message = Message::notification(attach::names::NOTIFICATIONS_FINISHED, to_value(&notice));
        for c in self.clients.values().filter(|c| c.hello == Hello::Attached && c.feed) {
            let _ = c.tx.send(message.clone());
        }
        self.finish_desktop(key, &notice);
        #[cfg(test)]
        self.finish.told.push((key.clone(), "notify"));
    }

    /// A desktop client of this hub had input in the last two minutes.
    fn desktop_active(&self) -> bool {
        self.clients.values().any(|c| c.hello == Hello::Attached
            && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Egui)
            && c.last_user_activity.is_some_and(|t| t.elapsed() < DESKTOP_IDLE))
    }

    /// The native notification on the hub's computer. Open brings up a window when none is
    /// attached. It is withdrawn when the thread runs again or the watch is turned off.
    fn finish_desktop(&mut self, key: &Key, notice: &FinishedNotice) {
        let Some(notifier) = self.cfg.notifier.clone() else { return };
        let settings = self.settings.hub.notifications;
        if !settings.enabled {
            return;
        }
        self.finish_withdraw(key);
        if self.finish.desktop.len() >= MAX_DESKTOP {
            self.finish.desktop.remove(0);
        }
        let on = notice.target_name.as_deref().map(|n| format!(" · on {n}")).unwrap_or_default();
        let shown = crate::notify::Notification {
            // Far from the request reminder's revisions, which count up from 1.
            revision: u64::MAX / 2 + notice.id,
            play_sound: settings.sound,
            title: format!("{} finished", notice.title),
            body: format!("{}{on}", state_word(&notice.state)),
            decisions: false,
            settings,
        };
        let (updates, receiver) = mpsc::unbounded_channel();
        let tx = self.tx.clone();
        let destination = key.clone();
        notifier.show(shown, Box::new(move |_, action| {
            if action != "dismiss" {
                let _ = tx.send(CoreEvent::FinishedOpen(destination.clone()));
            }
        }), receiver);
        self.finish.desktop.push((key.clone(), updates));
    }

    fn finish_withdraw(&mut self, key: &Key) {
        self.finish.desktop.retain(|(k, _)| k != key);
    }

    /// Open on a finished notice of the hub's computer: the thread opens in a desktop window,
    /// which shows and focuses itself (a hidden or minimised one too), or in one launched when
    /// none is attached — the path a request's Open takes. The location names no request: the
    /// window opens the thread itself.
    pub(super) fn finished_open(&mut self, key: Key) {
        let (target, thread_id) = key;
        self.open_notification(attach::NotificationOpen {
            location: attach::RequestLocation { target, thread_id, request_id: hird_protocol::RequestId::new("") },
            item_id: hird_protocol::ItemId::new(""),
            error: None,
        });
    }

    /// A thread is gone: its watch goes with its view entry; nothing is announced.
    pub(super) fn finish_thread_removed(&mut self, key: &Key) {
        self.finish.modes.remove(key);
        self.finish.busy.remove(key);
        self.finish_withdraw(key);
        // A removed worker may have been the last one still going in a watched family: look
        // again on the next tick (its lineage is gone already, so not through its parents).
        self.finish.dirty |= !self.finish.modes.is_empty();
    }

    /// A target was removed: its watches go.
    pub(super) fn finish_target_removed(&mut self, target: &TargetId) {
        self.finish.modes.retain(|(t, _), _| t != target);
        self.finish.busy.retain(|(t, _), _| t != target);
        self.finish.desktop.retain(|((t, _), _)| t != target);
        // Its threads may have been workers of watched threads elsewhere.
        self.finish.dirty |= !self.finish.modes.is_empty();
    }
}

/// The state a finished thread ended in, as the notice reads it.
pub(super) fn state_word(state: &ThreadState) -> &'static str {
    match state {
        ThreadState::Failed => "Failed",
        ThreadState::Stopped => "Stopped",
        _ => "Done",
    }
}
