//! One thread's items, kept in journal order, with the journal position they are valid at.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use hird_protocol::{
    ContextUsage, Control, DeltaField, Item, ItemBody, ItemId, JournalPosition, QueueChange, QueuedMessage, RequestId,
    RequestState, Seq, ThreadEffective, ThreadEvent, ThreadEventParams, TurnId, TurnOrigin, UploadId,
};

/// The target's next history read can supply updates evicted from this buffer.
const MAX_HELD_UPDATES: usize = 128;

/// Normal interactive history page limits (P596). The opening snapshot uses the
/// same item limit and caps the text it retains at the same byte budget.
pub(crate) const PAGE_ITEMS: usize = 120;
pub(crate) const PAGE_BYTES: usize = 64 * 1024;

/// Label at the loaded edge of an opening history window.
pub const PARTIAL_HEAD_LABEL: &str = "Earlier in this turn…";

/// Hover help for a transcript link outside the external browser's supported schemes.
pub const LINK_SCHEME_REASON: &str = "Only HTTP and HTTPS links can open in the browser.";

/// What this window answered, kept so the card can say "You chose …" before the harness
/// confirms. Secret answers are stored masked: the clear text never enters the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAnswer {
    /// A one-line, already masked summary of the answer.
    pub summary: String,
    /// The decision kind word ("Allowed", "Denied", …) for approvals.
    pub verb: Option<String>,
    /// The target saved an answer under this operation ID. Submit checks that answer again.
    pub saved_op: Option<hird_protocol::OpId>,
}

/// This window's `thread/takeOver` (D140): in flight, or refused with the target's reason.
/// Never re-sent on its own; a success clears it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakeOverRequest {
    /// Sent; no answer yet.
    InFlight,
    /// Not taken over, and why.
    Failed(String),
}

/// A reset in progress: `thread/read` pages being collected, and live events held back until
/// the snapshot is complete (they are strictly after its position).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResetLoad {
    /// Items collected so far, newest first, as the pages arrive.
    pub pages: Vec<Item>,
    /// Outstanding requests that may be outside the latest page.
    pub required: Vec<Item>,
    /// Events received while paging.
    pub buffered: Vec<ThreadEventParams>,
    /// Attachments reported gone.
    pub missing: BTreeSet<UploadId>,
    /// Items in later wire pages can already include live events since the first page.
    pub(crate) covered_items: HashMap<ItemId, Seq>,
}

/// Tracks prefetch while the opening viewport is being built.
#[derive(Clone, Debug)]
pub(crate) struct OpeningHistory {
    pub(crate) queued: bool,
    pub(crate) resume_at: std::time::Instant,
    pub(crate) viewport_ready: bool,
    pub(crate) retry_needed: bool,
    /// Rows placed from the live journal while the opening edge was still cut.
    live_rows: Vec<(ItemId, Seq)>,
}

impl OpeningHistory {
    pub(crate) fn new() -> Self {
        Self {
            queued: false,
            // A frame can be skipped even when a renderer is active.
            resume_at: std::time::Instant::now() + std::time::Duration::from_millis(750),
            viewport_ready: false,
            retry_needed: false,
            live_rows: Vec::new(),
        }
    }
}

pub(crate) fn changed_item(event: &ThreadEvent) -> Option<&ItemId> {
    match event {
        ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e) => Some(&e.item.id),
        ThreadEvent::ItemUpdated(e) => Some(&e.item.id),
        ThreadEvent::ItemDelta(e) => Some(&e.item_id),
        ThreadEvent::RequestChanged(e) => Some(&e.item_id),
        _ => None,
    }
}

#[derive(Clone, Debug)]
enum HeldChange {
    Delta(DeltaField, String),
    Request(hird_protocol::RequestChangedEvent),
}

impl HeldChange {
    fn apply(self, item: &mut Item) {
        match self {
            Self::Delta(field, delta) => append_delta(&mut item.body, &field, &delta),
            Self::Request(change) => change_request(item, &change),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct HeldUpdate {
    body: Option<(Item, Seq)>,
    changes: Vec<(Seq, HeldChange)>,
    opening_completion: Option<Seq>,
    /// An opening can hold live rows that the older cursor will never return.
    retain_until_loaded: bool,
}

impl HeldUpdate {
    fn last_seq(&self) -> Seq {
        self.changes.last().map(|(seq, _)| *seq)
            .or_else(|| self.body.as_ref().map(|(_, seq)| *seq))
            .unwrap_or_default()
    }

    fn merge(self, item: &mut Item, snapshot_seq: Seq, prefer_body: bool) -> Seq {
        let mut covered = snapshot_seq;
        if let Some((body, seq)) = self.body
            && (seq > snapshot_seq || prefer_body)
        {
            *item = body;
            covered = seq;
        }
        for (seq, change) in self.changes {
            if seq > covered {
                change.apply(item);
                covered = seq;
            }
        }
        covered
    }
}

/// What the chat pane can truthfully tell the user about its first/current page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryStatus<'a> {
    Opening,
    Syncing,
    Ready,
    Offline(&'a str),
    Failed(&'a str),
}

impl<'a> HistoryStatus<'a> {
    pub fn name(self) -> &'static str {
        match self {
            Self::Opening => "opening", Self::Syncing => "syncing", Self::Ready => "ready",
            Self::Offline(_) => "offline", Self::Failed(_) => "failed",
        }
    }

    pub fn detail(self) -> Option<&'a str> {
        match self { Self::Offline(reason) | Self::Failed(reason) => Some(reason), _ => None }
    }
}

/// The open (or recently open) thread's transcript.
#[derive(Clone, Debug, Default)]
pub struct Transcript {
    items: Vec<Item>,
    index: HashMap<ItemId, usize>,
    revs: Vec<u64>,
    covered_items: HashMap<ItemId, Seq>,
    covered_through: Seq,
    /// Updates received before their row is loaded, with the sequence of their last change.
    unplaced_updates: HashMap<ItemId, HeldUpdate>,
    /// Last applied journal position. `None` until the first snapshot or replayed event.
    pub position: Option<JournalPosition>,
    /// Who may act, as the subscription last reported.
    pub control: Option<Control>,
    /// Where it is in use, for the read-only states.
    pub control_holder: Option<String>,
    /// Why the program holding it will not let HIRD take it over now (D140).
    pub take_over_blocked: Option<String>,
    /// This window's **Take over** request, while it is in flight or after it failed.
    pub take_over: Option<TakeOverRequest>,
    /// The running turn, for Stop.
    pub active_turn: Option<TurnId>,
    /// Latest completed turn observed by this subscription.
    pub last_completed_turn: Option<TurnId>,
    /// Effective capabilities and applied settings.
    pub effective: Option<ThreadEffective>,
    /// Context usage, when reported.
    pub context: Option<ContextUsage>,
    /// Uploads reported as no longer on the target.
    pub missing_uploads: BTreeSet<UploadId>,
    /// Who started each turn, when seen live.
    pub turn_origins: BTreeMap<TurnId, TurnOrigin>,
    /// When each turn started and how it ended, when seen live (D156).
    pub turns: BTreeMap<TurnId, crate::turns::TurnTimes>,
    /// A reset being loaded.
    pub loading: Option<ResetLoad>,
    /// The latest failed attempt to open or refresh the live transcript.
    pub history_error: Option<String>,
    /// Cursor immediately before the loaded history window.
    pub older_cursor: Option<String>,
    /// Whether a request for an older page is in flight.
    pub loading_older: bool,
    pub(crate) opening_history: Option<OpeningHistory>,
    /// Turn whose earlier items still lie beyond the opening history edge.
    pub partial_head: Option<TurnId>,
    /// New journaled conversation messages, excluding snapshots and history pages.
    pub message_arrivals: usize,
    /// Cursor and request state at the newer edge of a historical window.
    pub newer_cursor: Option<String>,
    pub loading_newer: bool,
    /// Full prompt metadata, independent of the loaded rows. None for older targets.
    pub prompts: Option<Vec<hird_protocol::TimelinePrompt>>,
    /// Newer settled rows were left behind to keep the window bounded.
    pub history_away: bool,
    /// Answers this window gave.
    pub local_answers: BTreeMap<RequestId, LocalAnswer>,
    /// Local status of dismissals awaiting an authoritative event.
    dismissals: BTreeMap<RequestId, crate::requests::Dismissal>,
    /// User messages queued behind the running turn, in delivery order (D166): from the
    /// subscription's snapshot, then its `queueChanged` events.
    pub queued: Vec<QueuedMessage>,
    /// Queued messages with an edit, cancel or Send now of this window in flight.
    pub queue_busy: BTreeSet<String>,
    /// Messages this window sent whose own item has not arrived, oldest first (D165). Each
    /// has its echo among the items.
    pending: Vec<crate::sending::Pending>,
    /// Bumped on every change, for UI caches.
    pub revision: u64,
    /// A requested explanation, true while its response is pending.
    pub explanations: BTreeMap<RequestId, bool>,
}

impl Transcript {
    /// An empty transcript.
    pub fn new() -> Self {
        Self::default()
    }

    /// The items, oldest first.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The revision of the item at `index` (changes whenever the item does).
    pub fn item_rev(&self, index: usize) -> u64 {
        self.revs.get(index).copied().unwrap_or(0)
    }

    /// The item with this id.
    pub fn item(&self, id: &ItemId) -> Option<&Item> {
        self.index.get(id).map(|&i| &self.items[i])
    }

    /// Index of an item.
    pub fn index_of(&self, id: &ItemId) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// True while an opening buffer may prepend items at the live end.
    pub fn has_opening_edge(&self) -> bool {
        self.opening_history.is_some() || self.partial_head.is_some()
    }

    /// Whether the opening still needs its first visible-frame acknowledgement.
    pub fn opening_viewport_pending(&self) -> bool {
        self.opening_history.as_ref().is_some_and(|opening| !opening.viewport_ready)
    }

    pub(crate) fn finish_opening_if_ready(&mut self) {
        if !self.loading_older && self.partial_head.is_none()
            && self.opening_history.as_ref().is_some_and(|opening| opening.viewport_ready && !opening.queued)
        {
            self.opening_history = None;
        }
    }

    /// Whether another read at the cut needs fresh scroll intent.
    pub fn opening_retry_needed(&self) -> bool {
        self.opening_history.as_ref().is_some_and(|opening| opening.retry_needed)
    }

    pub fn partial_head_label(&self) -> Option<&'static str> {
        self.partial_head.as_ref().map(|_| PARTIAL_HEAD_LABEL)
    }

    /// Whether the transcript has been loaded (snapshot or replay applied).
    pub fn is_loaded(&self) -> bool {
        self.position.is_some() && self.loading.is_none()
    }

    /// Insert or replace an item. A sent message's own item takes the place of its echo
    /// (D165).
    pub fn upsert(&mut self, item: Item, rev: u64) {
        if let ItemBody::Request(r) = &item.body
            && !crate::hints::request_is_open(&r.state)
        {
            self.dismissals.remove(&r.request_id);
            if r.state == RequestState::Dismissed { self.local_answers.remove(&r.request_id); }
        }
        self.unplaced_updates.remove(&item.id);
        let echo = if self.index.contains_key(&item.id) { None } else { self.pending.iter().position(|p| p.matches(&item)) };
        if let Some(n) = echo {
            let p = self.pending.remove(n);
            if let Some(i) = self.index.remove(&p.item) {
                self.index.insert(item.id.clone(), i);
                self.items[i] = item;
                self.revs[i] = rev;
                self.revision = rev;
                return;
            }
        }
        match self.index.get(&item.id) {
            Some(&i) => {
                self.items[i] = item;
                self.revs[i] = rev;
            }
            None => {
                let at = self.wake_position(&item).unwrap_or(self.items.len());
                self.items.insert(at, item);
                self.revs.insert(at, rev);
                for (offset, item) in self.items[at..].iter().enumerate() {
                    self.index.insert(item.id.clone(), at + offset);
                }
            }
        }
        self.revision = rev;
    }

    fn wake_position(&self, item: &Item) -> Option<usize> {
        match crate::wake::anchor(item)? {
            Some(after) => self.index_of(&ItemId::new(after))
                .filter(|&at| self.items[at].turn_id == item.turn_id).map(|at| at + 1),
            None => self.items.iter().position(|other| other.turn_id == item.turn_id),
        }
    }

    /// A cached page may still have its first card write in journal arrival order.
    fn restore_wake_positions(&mut self) {
        for i in 0..self.items.len() {
            let item = &self.items[i];
            let Some(start) = self.wake_position(item).filter(|&at| at < i) else { continue };
            let Some(schedule) = item.id.as_str().strip_prefix("wake-schedule:") else { continue };
            let at = self.items[start..i].iter().rposition(|other| {
                other.turn_id == item.turn_id && crate::wake::tool_schedule(other) == Some(schedule)
            }).map_or_else(|| {
                start + self.items[start..i].iter().take_while(|other| {
                    other.turn_id == item.turn_id && crate::wake::anchor(other) == crate::wake::anchor(item)
                }).count()
            }, |offset| start + offset + 1);
            if at == i { continue; }
            self.items[at..=i].rotate_right(1);
            self.revs[at..=i].rotate_right(1);
            for (offset, item) in self.items[at..=i].iter().enumerate() {
                self.index.insert(item.id.clone(), at + offset);
            }
        }
    }

    /// Replace every item (a snapshot), oldest first. The echoes of sends still in flight stay
    /// at the end, unless the snapshot already holds their message.
    pub fn replace_all(&mut self, mut items: Vec<Item>, rev: u64) {
        self.unplaced_updates.clear();
        self.pending.retain(|p| !items.iter().any(|i| p.matches(i)));
        items.extend(self.pending.iter().map(crate::sending::Pending::item));
        self.index = items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        self.revs = vec![rev; items.len()];
        if !self.dismissals.is_empty() || !self.local_answers.is_empty() {
            for item in &items {
                if let ItemBody::Request(r) = &item.body {
                    if !crate::hints::request_is_open(&r.state) { self.dismissals.remove(&r.request_id); }
                    if r.state == RequestState::Dismissed { self.local_answers.remove(&r.request_id); }
                }
            }
        }
        self.items = items;
        self.restore_wake_positions();
        self.revision = rev;
    }

    // ── Sent messages before their own item (D165) ───────────────────────────────────────

    /// Show a message being sent: its echo at the end of the transcript, in the same frame.
    pub fn add_pending(&mut self, pending: crate::sending::Pending, rev: u64) {
        let item = pending.item();
        self.pending.push(pending);
        self.upsert(item, rev);
    }

    /// The sends whose item has not arrived, oldest first.
    pub fn pending(&self) -> &[crate::sending::Pending] {
        &self.pending
    }

    /// The send an echo stands for.
    pub fn pending_of(&self, item: &ItemId) -> Option<&crate::sending::Pending> {
        self.pending.iter().find(|p| &p.item == item)
    }

    /// The send in flight under this op id.
    pub fn pending_op(&self, op: &hird_protocol::OpId) -> Option<&crate::sending::Pending> {
        self.pending.iter().find(|p| &p.op == op)
    }

    /// Change a send (its state, its op id for a Retry); its echo follows.
    pub fn update_pending(&mut self, op: &hird_protocol::OpId, rev: u64, f: impl FnOnce(&mut crate::sending::Pending)) -> bool {
        let Some(p) = self.pending.iter_mut().find(|p| &p.op == op) else { return false };
        f(p);
        let item = p.item();
        if let Some(&i) = self.index.get(&item.id) {
            self.items[i] = item;
            self.revs[i] = rev;
        }
        self.revision = rev;
        true
    }

    /// Once a send's turn is known: when its message is already here (it came before the
    /// answer, without an op id), the echo goes.
    pub fn settle_pending(&mut self, op: &hird_protocol::OpId, rev: u64) {
        let here = self.pending_op(op).is_some_and(|p| self.items.iter().any(|i| p.matches(i)));
        if here {
            self.remove_pending(op, rev);
        }
    }

    /// Take a send and its echo out of the transcript (Edit, Dismiss, or a message that went
    /// to the queue instead).
    pub fn remove_pending(&mut self, op: &hird_protocol::OpId, rev: u64) -> Option<crate::sending::Pending> {
        let n = self.pending.iter().position(|p| &p.op == op)?;
        let p = self.pending.remove(n);
        if let Some(i) = self.index.remove(&p.item) {
            self.items.remove(i);
            self.revs.remove(i);
            for v in self.index.values_mut() {
                if *v > i {
                    *v -= 1;
                }
            }
        }
        self.revision = rev;
        Some(p)
    }

    /// A new journal invalidates both the old position and snapshots derived from it.
    pub(crate) fn invalidate_position(&mut self) {
        self.position = None;
        self.unplaced_updates.clear();
        self.covered_items.clear();
        self.covered_through = Seq(0);
        self.partial_head = None;
        self.opening_history = None;
    }

    /// Whether an event at this position is new for this transcript.
    pub fn admits(&self, event: &ThreadEventParams) -> bool {
        match self.position {
            None => true,
            Some(pos) => event.epoch == pos.epoch && event.position_after().seq > pos.seq,
        }
    }

    pub(crate) fn snapshot_item_coverage(&self, id: &ItemId) -> Option<Seq> {
        self.covered_items.get(id).copied()
    }

    fn snapshot_covers(&self, event: &ThreadEventParams) -> bool {
        self.position.is_some_and(|position| position.epoch == event.epoch)
            && changed_item(&event.event).and_then(|id| self.covered_items.get(id))
                .is_some_and(|&seq| event.position_after().seq <= seq)
    }

    /// Apply one journaled event. Returns whether anything changed. Events at or before the
    /// current position are ignored (replay overlap), as are events from another epoch (a
    /// reset is needed; the caller re-subscribes).
    pub fn apply(&mut self, event: &ThreadEventParams, rev: u64) -> bool {
        if let Some(load) = &mut self.loading {
            load.buffered.push(event.clone());
            return false;
        }
        if !self.admits(event) {
            return false;
        }
        let position = event.position_after();
        let covered = self.snapshot_covers(event);
        self.position = Some(position);
        if position.seq >= self.covered_through {
            self.covered_items.clear();
        }
        if covered { return false; }
        let new_opening_row = self.partial_head.is_some().then(|| changed_item(&event.event)).flatten()
            .filter(|id| !self.index.contains_key(*id));
        let arrival = match &event.event {
            ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e)
                if matches!(e.item.body, ItemBody::UserMessage(_) | ItemBody::AgentMessage(_))
                    && !self.index.contains_key(&e.item.id) => Some(&e.item.id),
            _ => None,
        };
        self.apply_body(&event.event, position.seq, rev);
        if let Some(id) = new_opening_row
            && self.index.contains_key(id)
            && let Some(opening) = &mut self.opening_history
        {
            opening.live_rows.push((id.clone(), position.seq));
        }
        if arrival.is_some_and(|id| self.index.contains_key(id)) {
            self.message_arrivals += 1;
        }
        self.trim_history();
        self.revision = rev;
        true
    }

    fn apply_body(&mut self, event: &ThreadEvent, seq: Seq, rev: u64) {
        match event {
            ThreadEvent::TurnStarted(e) => {
                self.active_turn = Some(e.turn_id.clone());
                self.turn_origins.insert(e.turn_id.clone(), e.origin.clone());
                self.turns.entry(e.turn_id.clone()).or_default().started = e.at.clone();
            }
            ThreadEvent::TurnCompleted(e) => {
                self.last_completed_turn = Some(e.turn_id.clone());
                self.turns.entry(e.turn_id.clone()).or_default().ended =
                    Some(crate::turns::TurnEnd { status: e.status.clone(), at: e.at.clone(), error: e.error.clone() });
                if self.active_turn.as_ref() == Some(&e.turn_id) {
                    self.active_turn = None;
                }
            }
            // A recovered item may already have a full body when its original start arrives.
            ThreadEvent::ItemStarted(e) if !self.index.contains_key(&e.item.id)
                && !self.unplaced_updates.get(&e.item.id).is_some_and(|held| held.opening_completion.is_some()) =>
                self.place_item(&e.item, seq, rev, false),
            ThreadEvent::ItemStarted(_) => {}
            ThreadEvent::ItemCompleted(e) if self.defer_opening_completion(&e.item) => {
                self.hold_update(e.item.clone(), seq, true);
            }
            ThreadEvent::ItemCompleted(e) => self.place_item(&e.item, seq, rev, true),
            ThreadEvent::ItemUpdated(e) => {
                let item = &e.item;
                let actionable = matches!(&item.body, ItemBody::Request(r)
                    if matches!(r.state, RequestState::Pending | RequestState::Submitted));
                if self.index.contains_key(&item.id) || actionable || self.pending.iter().any(|p| p.matches(item))
                    || self.is_live_update(item)
                {
                    self.place_item(item, seq, rev, true);
                } else {
                    // Even a loaded turn may have earlier rows beyond the history edge.
                    self.hold_update(item.clone(), seq, false);
                }
            }
            ThreadEvent::ItemDelta(e) => {
                if let Some(&i) = self.index.get(&e.item_id) {
                    append_delta(&mut self.items[i].body, &e.field, &e.delta);
                    self.revs[i] = rev;
                } else if self.partial_head.is_some() || self.unplaced_updates.contains_key(&e.item_id) {
                    self.hold_change(&e.item_id, seq, HeldChange::Delta(e.field.clone(), e.delta.clone()));
                }
            }
            ThreadEvent::RequestChanged(e) => {
                if let Some(&i) = self.index.get(&e.item_id)
                    && matches!(self.items[i].body, ItemBody::Request(_))
                {
                    if !crate::hints::request_is_open(&e.state) {
                        self.dismissals.remove(&e.request_id);
                    }
                    if e.state == RequestState::Dismissed { self.local_answers.remove(&e.request_id); }
                    change_request(&mut self.items[i], e);
                    self.revs[i] = rev;
                } else if self.partial_head.is_some() {
                    self.hold_change(&e.item_id, seq, HeldChange::Request(e.clone()));
                }
            }
            ThreadEvent::ControlChanged(e) => {
                self.control = Some(e.control.clone());
                self.control_holder = e.holder.clone();
                self.take_over_blocked = e.take_over_blocked.clone();
                self.active_turn = e.active_turn.clone();
            }
            ThreadEvent::SettingsChanged(e) => self.effective = Some(e.effective.clone()),
            ThreadEvent::UsageUpdated(e) => {
                if e.context.is_some() {
                    self.context = e.context.clone();
                }
            }
            ThreadEvent::QueueChanged(e) => self.apply_queue(&e.change, &e.entry),
            // SEAM (window package): the stopped state.
            ThreadEvent::HoldChanged(_) | ThreadEvent::Unknown(_) => {}
        }
    }

    fn is_live_update(&self, item: &Item) -> bool {
        if self.history_away || self.newer_cursor.is_some() {
            return false;
        }
        // Use creation time, since a historical card can get a fresh completion timestamp.
        let started_at = |item: &Item| item.started_at.as_ref().and_then(crate::time::secs);
        let started = started_at(item);
        let newer = started.zip(self.items.iter().rev().find_map(started_at)).is_some_and(|(item, last)| item > last);
        let before_window = self.older_cursor.is_some()
            && started.zip(self.items.iter().find_map(started_at)).is_some_and(|(item, first)| item < first);
        // Recovery can publish an in-progress item before its start event. A completed
        // historical row sharing that turn still needs its original position from history.
        let running = self.active_turn.as_ref() == Some(&item.turn_id) && item.status == hird_protocol::ItemStatus::InProgress;
        newer || (running && !before_window)
    }

    fn defer_opening_completion(&self, item: &Item) -> bool {
        self.partial_head.as_ref() == Some(&item.turn_id)
            && !self.index.contains_key(&item.id)
            && !self.pending.iter().any(|pending| pending.matches(item))
            && !matches!(&item.body, ItemBody::Request(request) if crate::hints::request_is_open(&request.state))
            && !self.is_live_update(item)
    }

    fn hold_update(&mut self, item: Item, seq: Seq, opening_completion: bool) {
        let held = self.unplaced_updates.entry(item.id.clone()).or_default();
        held.retain_until_loaded |= self.partial_head.is_some();
        if opening_completion {
            held.opening_completion.get_or_insert(seq);
        }
        if held.body.as_ref().is_none_or(|(_, body_seq)| seq > *body_seq) {
            held.body = Some((item, seq));
            held.changes.retain(|(changed_at, _)| *changed_at > seq);
        }
        self.trim_held_updates();
    }

    fn hold_change(&mut self, id: &ItemId, seq: Seq, change: HeldChange) {
        let held = self.unplaced_updates.entry(id.clone()).or_default();
        if seq <= held.last_seq() { return; }
        held.retain_until_loaded |= self.partial_head.is_some();
        // A snapshot may cover part of this run. Every later change must survive the merge.
        held.changes.push((seq, change));
        self.trim_held_updates();
    }

    fn trim_held_updates(&mut self) {
        if self.partial_head.is_some() || self.unplaced_updates.len() <= MAX_HELD_UPDATES { return; }
        let ordinary = self.unplaced_updates.iter().filter(|(_, held)| !held.retain_until_loaded);
        if ordinary.clone().nth(MAX_HELD_UPDATES).is_some()
            && let Some(id) = ordinary.min_by_key(|(_, held)| held.last_seq()).map(|(id, _)| id.clone())
        {
            self.unplaced_updates.remove(&id);
        }
    }

    fn place_item(&mut self, item: &Item, seq: Seq, rev: u64, completed: bool) {
        let Some(held) = self.unplaced_updates.remove(&item.id) else {
            self.apply_item(item, rev);
            return;
        };
        let mut item = item.clone();
        let retain_until_loaded = held.retain_until_loaded;
        let body_seq = held.merge(&mut item, seq, !completed);
        if self.apply_item(&item, rev) {
            if body_seq > seq {
                self.cover_item_through(&item.id, body_seq);
            }
        } else {
            self.unplaced_updates.insert(item.id.clone(), HeldUpdate {
                body: Some((item, body_seq)),
                retain_until_loaded,
                ..Default::default()
            });
            self.trim_held_updates();
        }
    }

    fn apply_item(&mut self, item: &Item, rev: u64) -> bool {
        if let Some(prompts) = &mut self.prompts
            && let Some(prompt) = hird_protocol::TimelinePrompt::of(item, false)
        {
            if let Some(known) = prompts.iter_mut().find(|p| p.item_id == prompt.item_id) {
                *known = prompt;
            } else {
                prompts.push(prompt);
            }
        }
        if self.history_away && self.newer_cursor.is_some()
            && !self.index.contains_key(&item.id)
            && !matches!(&item.body, ItemBody::Request(_))
            && !self.pending.iter().any(|p| p.matches(item))
        {
            return false;
        }
        self.upsert(item.clone(), rev);
        true
    }

    /// The queue as the subscription reported it (absent: empty).
    pub fn set_queue(&mut self, queued: Option<Vec<QueuedMessage>>, rev: u64) {
        self.queued = queued.unwrap_or_default();
        self.queue_busy.retain(|id| self.queued.iter().any(|q| &q.queue_id == id));
        self.revision = rev;
    }

    /// One change to the queue. Idempotent, so a replay that overlaps the snapshot ends in the
    /// same queue: an entry is replaced in place by its id, or added at the end.
    fn apply_queue(&mut self, change: &QueueChange, entry: &QueuedMessage) {
        match change {
            QueueChange::Added | QueueChange::Updated => match self.queued.iter_mut().find(|q| q.queue_id == entry.queue_id) {
                Some(q) => *q = entry.clone(),
                None => self.queued.push(entry.clone()),
            },
            QueueChange::Removed | QueueChange::Delivered => {
                self.queued.retain(|q| q.queue_id != entry.queue_id);
                self.queue_busy.remove(&entry.queue_id);
            }
            QueueChange::Unknown(_) => {}
        }
    }

    /// Set a request's state locally (optimistic "submitted", or "unknown" after a lost
    /// answer). The harness's own `requestChanged` overrides it when it arrives.
    pub fn set_request_state(&mut self, request_id: &RequestId, state: RequestState, rev: u64) -> bool {
        for (i, item) in self.items.iter_mut().enumerate() {
            if let ItemBody::Request(request) = &mut item.body
                && &request.request_id == request_id
            {
                request.state = state;
                self.revs[i] = rev;
                self.revision = rev;
                return true;
            }
        }
        false
    }

    pub fn dismissal(&self, request: &hird_protocol::RequestItem) -> Option<crate::requests::Dismissal> {
        (request.state == RequestState::Pending).then(|| self.dismissals.get(&request.request_id).copied()).flatten()
    }

    pub(crate) fn set_dismissal(&mut self, id: &RequestId, status: Option<crate::requests::Dismissal>, rev: u64) -> bool {
        let Some(i) = self.items.iter().position(|item| matches!(&item.body,
            ItemBody::Request(r) if &r.request_id == id && r.state == RequestState::Pending)) else { return false };
        if let Some(status) = status {
            self.dismissals.insert(id.clone(), status);
        } else {
            self.dismissals.remove(id);
        }
        self.revs[i] = rev;
        self.revision = rev;
        true
    }

    /// Begin a reset: subsequent events are held until [`Self::finish_reset`].
    pub fn begin_reset(&mut self) {
        self.loading = Some(ResetLoad::default());
        if let Some(opening) = &mut self.opening_history {
            // A failed seek returns to this edge. Its previous page reply may have been ignored.
            opening.queued |= self.loading_older;
        }
        self.loading_older = false;
        self.loading_newer = false;
    }

    pub fn cancel_reset(&mut self, rev: u64) {
        if let Some(load) = self.loading.take() {
            for event in load.buffered {
                self.apply(&event, rev);
            }
        }
    }

    /// Fits the visible history into a bounded window while preserving live requests and drafts.
    pub fn trim_history(&mut self) {
        self.trim_history_from(self.history_away, None);
    }

    fn trim_history_from(&mut self, newest: bool, overlap: Option<&TurnId>) -> bool {
        const WINDOW: usize = 360;
        if self.items.len() <= WINDOW || self.loading_older || self.loading_newer || self.partial_head.is_some() {
            return false;
        }
        let protected = |item: &Item| {
            // Cached questions can still have their initial item status after resolution.
            let active = match &item.body {
                ItemBody::Request(r) => crate::hints::request_is_open(&r.state),
                _ => item.status == hird_protocol::ItemStatus::InProgress,
            };
            active || self.pending.iter().any(|p| p.item == item.id)
        };
        let mut start = 0;
        let mut groups: Vec<_> = self.items.chunk_by(|left, right| left.turn_id == right.turn_id)
            .map(|group| {
                let range = start..start + group.len();
                start = range.end;
                range
            }).collect();
        if newest { groups.reverse(); }
        let mut remaining = self.items.len();
        let mut dropping = BTreeSet::new();
        for group in groups {
            if Some(&self.items[group.start].turn_id) == overlap || remaining - group.len() < WINDOW {
                break;
            }
            // A protected old turn is extra history. Counting it toward the live
            // window could evict a new message on the very event that inserted it.
            if !newest && group.end > self.items.len() - WINDOW {
                break;
            }
            if self.items[group.clone()].iter().any(protected) {
                continue;
            }
            remaining -= group.len();
            dropping.extend(group);
        }
        // Optimistic sends have local IDs. Only target items can anchor the next page.
        let can_anchor = |item: &&Item| !crate::sending::is_echo(&item.id);
        if !newest && !dropping.is_empty()
            && self.older_cursor.as_deref().is_none_or(|c| c.starts_with("history:"))
            && let Some(anchor) = dropping.last().and_then(|i| self.items[i + 1..].iter().find(can_anchor))
        {
            self.older_cursor = Some(format!("history:{}", anchor.id));
        }
        if newest && self.prompts.is_some()
            && let Some(anchor) = dropping.first().and_then(|&i| self.items[..i].iter().rev().find(can_anchor))
        {
            self.newer_cursor = Some(format!("history-newer:{}", anchor.id));
        }
        if dropping.is_empty() { return false; }
        self.retain_history(|i| !dropping.contains(&i));
        true
    }

    fn retain_history(&mut self, keep: impl Fn(usize) -> bool) {
        let mut index = 0;
        self.items.retain(|_| { let yes = keep(index); index += 1; yes });
        index = 0;
        self.revs.retain(|_| { let yes = keep(index); index += 1; yes });
        self.index = self.items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
    }

    /// Record which items are already up to date past the first page's journal position.
    pub(crate) fn cover_history_items(&mut self, covered: HashMap<ItemId, Seq>) {
        for (id, seq) in covered {
            self.cover_item_through(&id, seq);
        }
    }

    fn cover_item_through(&mut self, id: &ItemId, seq: Seq) {
        self.covered_through = self.covered_through.max(seq);
        let covered = self.covered_items.entry(id.clone()).or_default();
        *covered = (*covered).max(seq);
    }

    fn import_history_item(&mut self, item: &mut Item, snapshot_seq: Seq) {
        let snapshot_seq = self.covered_items.get(&item.id).copied().unwrap_or_default().max(snapshot_seq);
        let covered = merge_held_item(&mut self.unplaced_updates, item, snapshot_seq);
        if self.position.is_none_or(|current| covered > current.seq) && covered > Seq(0) {
            self.cover_item_through(&item.id, covered);
        }
    }

    fn history_items(&mut self, mut items: Vec<Item>, snapshot_seq: Seq) -> Vec<Item> {
        items.retain(|item| !self.index.contains_key(&item.id));
        for item in &mut items {
            self.import_history_item(item, snapshot_seq);
        }
        items.reverse();
        items
    }

    /// Prepend an older page without overwriting records already updated by the live stream.
    pub fn prepend_history(&mut self, items: Vec<Item>, snapshot_seq: Seq, rev: u64) {
        self.prepend_history_at(items, snapshot_seq, rev, false, None);
    }

    /// Extend the opening edge while retaining the live end.
    pub(crate) fn prepend_opening_history(&mut self, items: Vec<Item>, continued: bool, snapshot_seq: Seq, rev: u64) {
        let previous_head = self.partial_head.take();
        self.partial_head = items.last().filter(|_| continued).map(|item| item.turn_id.clone());
        let closed = previous_head.filter(|turn| self.partial_head.as_ref() != Some(turn));
        self.prepend_history_at(items, snapshot_seq, rev, true, closed.as_ref());
    }

    fn prepend_history_at(&mut self, items: Vec<Item>, snapshot_seq: Seq, rev: u64, keep_live_end: bool, closed: Option<&TurnId>) {
        let overlap = self.items.first().map(|item| item.turn_id.clone());
        let mut moved = BTreeSet::new();
        let mut older = Vec::new();
        let mut older_revs = Vec::new();
        for mut item in items.into_iter().rev() {
            if let Some(&index) = self.index.get(&item.id) {
                if !keep_live_end { continue; }
                moved.insert(index);
                older.push(self.items[index].clone());
                older_revs.push(self.revs[index]);
            } else {
                self.import_history_item(&mut item, snapshot_seq);
                older.push(item);
                older_revs.push(rev);
            }
        }
        if older.is_empty() && !keep_live_end {
            self.trim_history();
            return;
        }
        if !moved.is_empty() {
            if let Some(opening) = &mut self.opening_history {
                opening.live_rows.retain(|(id, _)| self.index.get(id).is_some_and(|index| !moved.contains(index)));
            }
            self.retain_history(|index| !moved.contains(&index));
        }
        older.append(&mut self.items);
        older_revs.append(&mut self.revs);
        self.items = older;
        self.revs = older_revs;
        self.index = self.items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        if let Some(closed) = closed {
            self.place_opening_completions(closed, rev);
        }
        self.finish_opening_if_ready();
        self.restore_wake_positions();
        self.revision = rev;
        if self.trim_history_from(!keep_live_end, overlap.as_ref()) && !keep_live_end {
            self.history_away = true;
        }
    }

    fn place_opening_completions(&mut self, turn: &TurnId, rev: u64) {
        let live_rows = self.opening_history.as_mut().map(|opening| std::mem::take(&mut opening.live_rows)).unwrap_or_default();
        // Completions absent from the arriving prefix keep their journal order among live rows.
        let mut completions: Vec<_> = self.unplaced_updates.iter().filter_map(|(id, held)| {
            let (item, _) = held.body.as_ref()?;
            (item.turn_id == *turn).then_some((held.opening_completion?, id.clone()))
        }).collect();
        completions.sort_unstable();
        for (seq, id) in completions {
            let Some(mut held) = self.unplaced_updates.remove(&id) else { continue };
            let Some((mut item, body_seq)) = held.body.take() else { continue };
            held.merge(&mut item, body_seq, false);
            if !self.apply_item(&item, rev) { continue; }
            if matches!(item.body, ItemBody::UserMessage(_) | ItemBody::AgentMessage(_)) {
                self.message_arrivals += 1;
            }
            let later = live_rows.iter().filter(|(_, at)| *at > seq);
            if let Some(from) = self.index_of(&id)
                && let Some(to) = later.clone().filter_map(|(later, _)| self.index_of(later)).find(|&to| to < from)
            {
                self.items[to..=from].rotate_right(1);
                self.revs[to..=from].rotate_right(1);
                for (offset, item) in self.items[to..=from].iter().enumerate() {
                    self.index.insert(item.id.clone(), to + offset);
                }
            }
            if let Some(prompts) = &mut self.prompts
                && let Some(from) = prompts.iter().position(|prompt| prompt.item_id == id)
                && let Some(to) = later.filter_map(|(id, _)| prompts.iter().position(|prompt| &prompt.item_id == id)).find(|&to| to < from)
            {
                prompts[to..=from].rotate_right(1);
            }
        }
    }

    pub fn append_history(&mut self, anchor: &ItemId, items: Vec<Item>, snapshot_seq: Seq, rev: u64) {
        let Some(edge) = self.index_of(anchor) else { return };
        let overlap = self.items[edge].turn_id.clone();
        let items = self.history_items(items, snapshot_seq);
        let count = items.len();
        self.items.splice(edge + 1..edge + 1, items);
        self.revs.splice(edge + 1..edge + 1, std::iter::repeat_n(rev, count));
        self.index = self.items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        self.restore_wake_positions();
        self.revision = rev;
        self.trim_history_from(false, Some(&overlap));
    }

    /// Finish a reset with the complete snapshot (`pages` newest first) and its position; then
    /// apply the held events that are strictly after it.
    pub fn finish_reset(&mut self, position: JournalPosition, rev: u64) {
        let Some(load) = self.loading.take() else { return };
        let mut items = load.pages;
        items.reverse();
        items.extend(load.required);
        let mut held = std::mem::take(&mut self.unplaced_updates);
        held.retain(|_, update| self.position.is_some_and(|p| p.epoch == position.epoch) && update.last_seq() > position.seq);
        let mut covered_items = load.covered_items;
        for item in &mut items {
            let snapshot_seq = covered_items.get(&item.id).copied().unwrap_or(position.seq);
            let covered = merge_held_item(&mut held, item, snapshot_seq);
            if covered > position.seq {
                covered_items.insert(item.id.clone(), covered);
            }
        }
        self.replace_all(items, rev);
        self.unplaced_updates = held;
        self.missing_uploads = load.missing;
        self.position = Some(position);
        self.covered_items = covered_items;
        self.covered_through = self.covered_items.values().copied().max().unwrap_or_default();
        for event in load.buffered {
            self.apply(&event, rev);
        }
    }
}

fn merge_held_item(held: &mut HashMap<ItemId, HeldUpdate>, item: &mut Item, snapshot_seq: Seq) -> Seq {
    match held.remove(&item.id) {
        Some(update) => update.merge(item, snapshot_seq, false),
        None => snapshot_seq,
    }
}

fn change_request(item: &mut Item, change: &hird_protocol::RequestChangedEvent) {
    let ItemBody::Request(request) = &mut item.body else { return };
    request.state = change.state.clone();
    if !crate::hints::request_is_open(&change.state) {
        request.dismissible = None;
        request.dismiss_stops_turn = None;
    } else {
        if change.dismissible.is_some() { request.dismissible = change.dismissible; }
        if change.dismiss_stops_turn.is_some() { request.dismiss_stops_turn = change.dismiss_stops_turn; }
    }
    if change.resolution.is_some() || change.state == RequestState::Dismissed {
        request.resolution = change.resolution.clone();
    } else if change.state == RequestState::Pending {
        // Back to waiting after an automatic approval the harness did not take (P342).
        request.resolution = None;
    }
}

fn append_delta(body: &mut ItemBody, field: &DeltaField, delta: &str) {
    match (body, field) {
        (ItemBody::AgentMessage(m), DeltaField::Text) => m.text.push_str(delta),
        (ItemBody::Reasoning(r), DeltaField::Reasoning) => r.reasoning.push_str(delta),
        (ItemBody::ToolCall(t), DeltaField::Output) => t.output.push_str(delta),
        _ => {}
    }
}


#[cfg(test)]
mod opening_tests {
    use super::*;
    use hird_protocol::{AgentMessageItem, Epoch, ItemDeltaEvent, ItemStatus};

    fn message(id: &str, text: &str) -> Item {
        Item {
            id: id.into(), turn_id: "turn".into(), status: ItemStatus::Completed,
            body: ItemBody::AgentMessage(AgentMessageItem { text: text.into() }),
            started_at: None, completed_at: None,
        }
    }

    fn cut_opening() -> Transcript {
        let mut t = Transcript::new();
        t.replace_all(vec![message("end", "End")], 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(1) });
        t.partial_head = Some("turn".into());
        t.opening_history = Some(OpeningHistory::new());
        t
    }

    fn journal_event(seq: u64, event: ThreadEvent) -> ThreadEventParams {
        ThreadEventParams { thread_id: "thread".into(), epoch: Epoch(1), seq: Seq(seq), event }
    }

    #[test]
    fn completing_the_cut_retains_all_completion_only_rows_past_the_latest_cursor() {
        let mut t = cut_opening();
        for seq in 2..=130 {
            let item = message(&format!("live-{seq}"), "Live completion");
            t.apply(&journal_event(seq, ThreadEvent::ItemCompleted(hird_protocol::ItemEvent { item })), seq);
        }
        t.prepend_opening_history(vec![message("prefix", "Prefix")], false, Seq(1), 131);

        assert!(t.partial_head.is_none());
        let expected = ["prefix".to_owned(), "end".to_owned()].into_iter().chain((2..=130).map(|seq| format!("live-{seq}")));
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(expected));
        assert_eq!(t.message_arrivals, 129);
    }

    #[test]
    fn an_ordinary_older_snapshot_does_not_drop_any_newer_held_deltas() {
        let mut t = Transcript::new();
        t.replace_all(vec![message("latest", "Latest")], 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(1) });
        t.older_cursor = Some("history:latest".into());
        t.apply(&journal_event(2, ThreadEvent::ItemUpdated(hird_protocol::ItemUpdatedEvent {
            item: message("older", "Body"), through_seq: None,
        })), 2);
        for seq in 3..=131 {
            t.apply(&journal_event(seq, ThreadEvent::ItemDelta(ItemDeltaEvent {
                item_id: "older".into(), field: DeltaField::Text,
                delta: if seq == 3 { " first" } else { "!" }.into(),
            })), seq);
        }

        assert!(t.item(&"older".into()).is_none());
        t.prepend_history(vec![message("older", "Body")], Seq(2), 132);
        let ItemBody::AgentMessage(ref got) = t.item(&"older".into()).unwrap().body else { panic!("expected message") };
        assert_eq!(got.text, format!("Body first{}", "!".repeat(128)));
    }

    #[test]
    fn completion_then_delayed_start_keeps_the_first_journal_position() {
        let mut t = cut_opening();
        let recovered = message("recovered", "Recovered");
        let next = serde_json::from_value(serde_json::json!({
            "id": "next", "turnId": "next-turn", "kind": "userMessage", "status": "completed",
            "parts": [{ "type": "text", "text": "Next prompt" }],
        })).unwrap();
        let started = Item { status: ItemStatus::InProgress, ..recovered.clone() };
        t.apply(&journal_event(2, ThreadEvent::ItemCompleted(hird_protocol::ItemEvent { item: recovered })), 2);
        t.apply(&journal_event(3, ThreadEvent::ItemCompleted(hird_protocol::ItemEvent { item: next })), 3);
        t.apply(&journal_event(4, ThreadEvent::ItemStarted(hird_protocol::ItemEvent { item: started })), 4);
        t.prepend_opening_history(vec![message("prefix", "Prefix")], false, Seq(1), 5);

        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["prefix", "end", "recovered", "next"]));
        assert_eq!(t.item(&"recovered".into()).unwrap().status, ItemStatus::Completed);
    }

    #[test]
    fn opening_chunks_preserve_row_identity_and_replay_uncovered_edits() {
        let mut t = Transcript::new();
        t.replace_all(vec![message("end", "End")], 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(5) });
        t.partial_head = Some("turn".into());
        t.opening_history = Some(OpeningHistory::new());
        assert_eq!(t.partial_head_label(), Some(PARTIAL_HEAD_LABEL));
        let original_row_rev = t.revs[0];

        let delta = ThreadEventParams {
            thread_id: "thread".into(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemDelta(ItemDeltaEvent {
                item_id: "start".into(), field: DeltaField::Text, delta: "!".into(),
            }),
        };
        t.apply(&delta, 2);
        t.prepend_opening_history(vec![message("middle", "Middle")], true, Seq(5), 3);
        assert_eq!(t.partial_head_label(), Some(PARTIAL_HEAD_LABEL));
        t.prepend_opening_history(vec![message("start", "Start")], false, Seq(5), 4);
        assert_eq!(t.partial_head_label(), None);
        assert_eq!(t.index_of(&"end".into()), Some(2));
        assert_eq!(t.revs[2], original_row_rev);
        assert_eq!(t.message_arrivals, 0);
        assert!(matches!(&t.items()[0].body, ItemBody::AgentMessage(m) if m.text == "Start!"));
    }

    #[test]
    fn an_opening_snapshot_and_held_deltas_observe_the_same_row_watermark() {
        let mut t = Transcript::new();
        t.replace_all(vec![message("end", "End")], 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(5) });
        t.partial_head = Some("turn".into());
        t.opening_history = Some(OpeningHistory::new());
        t.apply(&ThreadEventParams {
            thread_id: "thread".into(), epoch: Epoch(1), seq: Seq(6),
            event: ThreadEvent::ItemUpdated(hird_protocol::ItemUpdatedEvent {
                item: message("start", "Older"), through_seq: None,
            }),
        }, 2);
        for (seq, delta) in [(7, " covered"), (8, " once")] {
            t.apply(&ThreadEventParams {
                thread_id: "thread".into(), epoch: Epoch(1), seq: Seq(seq),
                event: ThreadEvent::ItemDelta(ItemDeltaEvent {
                    item_id: "start".into(), field: DeltaField::Text, delta: delta.into(),
                }),
            }, seq);
        }
        t.prepend_opening_history(vec![message("start", "Current covered")], false, Seq(7), 9);
        assert!(matches!(&t.items()[0].body, ItemBody::AgentMessage(message) if message.text == "Current covered once"));
        assert!(t.unplaced_updates.is_empty());
    }

    #[test]
    fn completing_a_cut_places_imported_and_live_completions_at_their_edges() {
        let mut t = Transcript::new();
        t.replace_all(vec![message("end", "End")], 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(5) });
        t.partial_head = Some("turn".into());
        t.opening_history = Some(OpeningHistory::new());

        t.prompts = Some(Vec::new());
        let live = serde_json::from_value(serde_json::json!({
            "id": "live", "turnId": "turn", "kind": "userMessage", "status": "completed",
            "parts": [{ "type": "text", "text": "New prompt" }],
        })).unwrap();
        for (seq, item) in [(6, message("start", "Updated start")), (7, live)] {
            t.apply(&ThreadEventParams {
                thread_id: "thread".into(), epoch: Epoch(1), seq: Seq(seq),
                event: ThreadEvent::ItemCompleted(hird_protocol::ItemEvent { item }),
            }, seq);
        }
        assert_eq!(t.items().len(), 1);
        assert_eq!(t.message_arrivals, 0);

        t.prepend_opening_history(vec![message("start", "Earlier snapshot")], false, Seq(5), 8);
        assert!(t.items().iter().map(|item| item.id.as_str()).eq(["start", "end", "live"]));
        assert!(matches!(&t.items()[0].body, ItemBody::AgentMessage(message) if message.text == "Updated start"));
        assert_eq!(t.message_arrivals, 1);
        assert_eq!(t.prompts.as_ref().unwrap()[0].item_id.as_str(), "live");
        assert!(t.unplaced_updates.is_empty());
    }

}

#[cfg(test)]
mod held_update_tests {
    use super::*;
    use hird_protocol::{AgentMessageItem, Epoch, ItemEvent, ItemStatus, ItemUpdatedEvent, ThreadId};

    fn item(n: usize) -> Item {
        Item {
            id: format!("row-{n}").into(),
            turn_id: format!("turn-{n}").into(),
            status: ItemStatus::Completed,
            body: ItemBody::AgentMessage(AgentMessageItem { text: String::new() }),
            started_at: None,
            completed_at: None,
        }
    }

    fn event(seq: u64, event: ThreadEvent) -> ThreadEventParams {
        ThreadEventParams { thread_id: ThreadId::new("t"), epoch: Epoch(1), seq: Seq(seq), event }
    }

    #[test]
    fn only_unloaded_updates_use_the_bounded_buffer() {
        let mut t = Transcript::new();
        t.replace_all(vec![item(0)], 1);
        let updated = |n, seq| event(seq, ThreadEvent::ItemUpdated(ItemUpdatedEvent { item: item(n), through_seq: None }));
        t.apply(&updated(0, 1), 1);
        assert!(t.unplaced_updates.is_empty());

        for n in 1..=MAX_HELD_UPDATES + 1 {
            t.apply(&updated(n, n as u64 + 1), n as u64 + 1);
        }
        assert_eq!(t.unplaced_updates.len(), MAX_HELD_UPDATES);
        assert!(!t.unplaced_updates.contains_key(&item(1).id));
        assert!(t.unplaced_updates.contains_key(&item(MAX_HELD_UPDATES + 1).id));
        assert_eq!(t.items().len(), 1);

        let recovered = item(MAX_HELD_UPDATES + 1);
        t.prepend_history(vec![recovered.clone()], Seq(1), 200);
        assert!(!t.unplaced_updates.contains_key(&recovered.id));
        assert_eq!(t.items().first(), Some(&recovered));
        for n in 300..660 {
            t.apply(&event(n as u64, ThreadEvent::ItemCompleted(ItemEvent { item: item(n) })), n as u64);
        }
        assert!(t.item(&recovered.id).is_none());
        assert!(!t.unplaced_updates.contains_key(&recovered.id));
        assert_eq!(t.unplaced_updates.len(), MAX_HELD_UPDATES - 1);
    }
}
