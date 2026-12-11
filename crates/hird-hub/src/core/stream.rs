//! Fewer bytes for a thread's live events on a slow attach link (P617).
//!
//! - **Catch-up.** The hub keeps a bounded ring of each thread's recently committed events. A
//!   window that subscribes again at a position the ring still covers (a phone back from a
//!   network change) is answered `replay` and sent what it missed, collapsed, instead of a
//!   `reset` that makes it read the whole page again.
//! - **Coalescing.** A window that asked for it (`hub/hello` `streamCoalesceMs`, sent by a
//!   remote attach) gets a thread's `itemDelta` events held for up to that long and merged into
//!   one, and held longer while its link has not drained what was written before (latest
//!   wins). Every other event (a request, an item that starts or completes, a turn boundary,
//!   control) goes out at once, after what was held for its thread.
//!
//! Collapsing keeps the journal's order and never loses content: deltas an item's later full
//! snapshot (`itemCompleted`, `itemUpdated`) replaces are dropped, and adjacent deltas to the
//! same field of the same item are joined. The joined event carries the last sequence number,
//! so the window's position still advances; positions a window sees may have gaps. A join never
//! spans a position the window has read a page at, so a page cannot be applied twice.
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use hird_protocol::{Epoch, ItemId, JournalPosition, Seq, ThreadEvent, ThreadEventParams};

use super::Key;

/// Bytes of events one thread's ring keeps.
const RING_BYTES: usize = 1024 * 1024;
/// Bytes all rings keep; the least recently used ring goes first.
const RINGS_BYTES: usize = 16 * 1024 * 1024;
/// The longest a window's deltas wait for its link to drain before they are sent anyway.
pub(super) const MAX_HOLD: Duration = Duration::from_secs(2);

/// A bounded copy of each thread's latest committed events.
#[derive(Debug, Default)]
pub(super) struct Rings {
    map: HashMap<Key, Ring>,
    bytes: usize,
    clock: u64,
}

#[derive(Debug)]
struct Ring {
    epoch: Epoch,
    /// Events strictly after this are kept.
    base: Seq,
    /// The position after the last event.
    head: Seq,
    events: VecDeque<(usize, ThreadEventParams)>,
    bytes: usize,
    used: u64,
}

impl Rings {
    /// The cache was rebuilt at `at`: nothing before it continues.
    pub(super) fn reset(&mut self, key: &Key, at: JournalPosition) {
        self.forget(key);
        self.clock += 1;
        self.map.insert(key.clone(), Ring { epoch: at.epoch, base: at.seq, head: at.seq, events: VecDeque::new(), bytes: 0, used: self.clock });
    }

    pub(super) fn forget(&mut self, key: &Key) {
        if let Some(ring) = self.map.remove(key) {
            self.bytes -= ring.bytes;
        }
    }

    /// Events the cache committed, which follow `before` (the cache's previous position).
    pub(super) fn push(&mut self, key: &Key, before: Option<JournalPosition>, events: &[ThreadEventParams]) {
        let Some(first) = events.first() else { return };
        let continues = self.map.get(key).is_some_and(|r| {
            r.epoch == first.epoch && before.is_some_and(|b| b.epoch == r.epoch && b.seq == r.head)
        });
        if !continues {
            // Without a known start the ring cannot prove it is complete.
            let Some(before) = before.filter(|b| b.epoch == first.epoch) else {
                self.forget(key);
                return;
            };
            self.reset(key, before);
        }
        self.clock += 1;
        let clock = self.clock;
        let Some(ring) = self.map.get_mut(key) else { return };
        ring.used = clock;
        let mut added = 0;
        for event in events {
            let size = estimate(event);
            ring.head = event.position_after().seq;
            ring.events.push_back((size, event.clone()));
            ring.bytes += size;
            added += size;
        }
        let mut freed = 0;
        while ring.bytes > RING_BYTES {
            let Some((size, old)) = ring.events.pop_front() else { break };
            ring.base = old.position_after().seq;
            ring.bytes -= size;
            freed += size;
        }
        self.bytes = self.bytes + added - freed;
        while self.bytes > RINGS_BYTES {
            let Some(oldest) = self.map.iter().min_by_key(|(_, r)| r.used).map(|(k, _)| k.clone()) else { break };
            self.forget(&oldest);
        }
    }

    /// The events after `after` up to `head`, collapsed, when this ring holds every one of them.
    pub(super) fn since(&mut self, key: &Key, epoch: Epoch, after: Seq, head: JournalPosition) -> Option<Vec<ThreadEventParams>> {
        self.clock += 1;
        let ring = self.map.get_mut(key)?;
        if ring.epoch != epoch || head.epoch != epoch || ring.head != head.seq || after < ring.base || after > head.seq {
            return None;
        }
        ring.used = self.clock;
        let missed = ring.events.iter().filter(|(_, e)| e.position_after().seq > after).map(|(_, e)| e.clone()).collect();
        Some(collapse(missed, None))
    }
}

fn estimate(event: &ThreadEventParams) -> usize {
    160 + match &event.event {
        ThreadEvent::ItemDelta(d) => d.delta.len(),
        _ => serde_json::to_vec(&event.event).map_or(1024, |v| v.len()),
    }
}

fn full_snapshot(event: &ThreadEvent) -> Option<&ItemId> {
    match event {
        ThreadEvent::ItemCompleted(e) => Some(&e.item.id),
        ThreadEvent::ItemUpdated(e) => Some(&e.item.id),
        _ => None,
    }
}

/// One thread's events, in order: deltas and replaced snapshots that a later full snapshot of
/// the same item covers are dropped; adjacent deltas to the same field are joined, but never
/// across `barrier` (a position the window read a page at).
pub(super) fn collapse(events: Vec<ThreadEventParams>, barrier: Option<Seq>) -> Vec<ThreadEventParams> {
    let mut last_full: HashMap<ItemId, usize> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        if let Some(id) = full_snapshot(&e.event) {
            last_full.insert(id.clone(), i);
        }
    }
    let mut out: Vec<ThreadEventParams> = Vec::with_capacity(events.len());
    for (i, e) in events.into_iter().enumerate() {
        let replaced = match &e.event {
            ThreadEvent::ItemDelta(d) => last_full.get(&d.item_id).is_some_and(|&at| at > i),
            ThreadEvent::ItemUpdated(u) => last_full.get(&u.item.id).is_some_and(|&at| at > i),
            _ => false,
        };
        if replaced {
            continue;
        }
        if let ThreadEvent::ItemDelta(d) = &e.event
            && let Some(prev) = out.last_mut()
            && prev.epoch == e.epoch
            && !barrier.is_some_and(|b| prev.seq <= b && e.seq > b)
            && let ThreadEvent::ItemDelta(p) = &mut prev.event
            && p.item_id == d.item_id
            && p.field == d.field
        {
            p.delta.push_str(&d.delta);
            prev.seq = e.seq;
            continue;
        }
        out.push(e);
    }
    out
}

/// One window's held deltas.
#[derive(Debug, Default)]
pub(super) struct Outbox {
    /// How long deltas may wait; zero: the window gets every event at once.
    pub(super) window: Duration,
    held: HashMap<Key, Vec<ThreadEventParams>>,
    /// When the oldest held delta arrived.
    since: Option<Instant>,
    /// Thread reads in flight: until their position is known, nothing is joined.
    reads: HashMap<Key, u32>,
    /// The position of the window's latest page of each thread.
    barriers: HashMap<Key, Seq>,
}

impl Outbox {
    pub(super) fn coalesces(&self) -> bool {
        !self.window.is_zero()
    }

    /// An event for this window: what to send now, in order.
    pub(super) fn offer(&mut self, key: &Key, event: ThreadEventParams, now: Instant) -> Vec<ThreadEventParams> {
        let delta = matches!(event.event, ThreadEvent::ItemDelta(_));
        let held = self.held.entry(key.clone()).or_default();
        held.push(event);
        if delta {
            self.since.get_or_insert(now);
            return Vec::new();
        }
        self.take(key)
    }

    /// A thread's held events, collapsed.
    pub(super) fn take(&mut self, key: &Key) -> Vec<ThreadEventParams> {
        let events = self.held.remove(key).unwrap_or_default();
        if self.held.is_empty() {
            self.since = None;
        }
        if self.reads.get(key).is_some_and(|n| *n > 0) {
            return events; // a page's position is not known yet: nothing joined
        }
        collapse(events, self.barriers.get(key).copied())
    }

    /// Whether held deltas are due: past the window and the link drained, or held too long.
    pub(super) fn due(&self, now: Instant, drained: bool) -> bool {
        self.since.is_some_and(|since| {
            let age = now.saturating_duration_since(since);
            (age >= self.window && drained) || age >= MAX_HOLD
        })
    }

    /// Every thread with held events.
    pub(super) fn keys(&self) -> Vec<Key> {
        self.held.keys().cloned().collect()
    }

    pub(super) fn read_started(&mut self, key: &Key) {
        *self.reads.entry(key.clone()).or_default() += 1;
    }

    pub(super) fn read_finished(&mut self, key: &Key, position: Option<JournalPosition>) {
        if let Some(n) = self.reads.get_mut(key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.reads.remove(key);
            }
        }
        if let Some(p) = position {
            self.barriers.insert(key.clone(), p.seq);
        }
    }

    /// The window was just sent a thread's events through `seq` from the ring (a catch-up):
    /// what it held of them is covered, and nothing held later may join across `seq`, or the
    /// replayed text would arrive again under a newer position.
    pub(super) fn replayed(&mut self, key: &Key, seq: Seq) {
        if let Some(held) = self.held.get_mut(key) {
            held.retain(|e| e.seq > seq);
            if held.is_empty() {
                self.held.remove(key);
            }
        }
        if self.held.is_empty() {
            self.since = None;
        }
        let barrier = self.barriers.entry(key.clone()).or_insert(seq);
        *barrier = (*barrier).max(seq);
    }

    pub(super) fn released(&mut self, key: &Key) {
        self.held.remove(key);
        self.barriers.remove(key);
        if self.held.is_empty() {
            self.since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{DeltaField, ItemDeltaEvent, TargetId, ThreadId};
    use serde_json::json;

    fn key() -> Key {
        (TargetId::new("t"), ThreadId::new("th"))
    }

    fn ev(seq: u64, event: serde_json::Value) -> ThreadEventParams {
        serde_json::from_value(json!({ "threadId": "th", "epoch": 1, "seq": seq, "event": event })).unwrap()
    }

    fn delta(seq: u64, item: &str, text: &str) -> ThreadEventParams {
        ev(seq, json!({ "type": "itemDelta", "itemId": item, "field": "text", "delta": text }))
    }

    fn completed(seq: u64, item: &str, text: &str) -> ThreadEventParams {
        ev(seq, json!({ "type": "itemCompleted", "item": { "id": item, "turnId": "u", "status": "completed", "kind": "agentMessage", "text": text } }))
    }

    fn texts(events: &[ThreadEventParams]) -> Vec<(u64, String)> {
        events
            .iter()
            .map(|e| {
                let t = match &e.event {
                    ThreadEvent::ItemDelta(ItemDeltaEvent { delta, field: DeltaField::Text, .. }) => format!("+{delta}"),
                    ThreadEvent::ItemCompleted(_) => "done".into(),
                    other => format!("{other:?}").chars().take(12).collect(),
                };
                (e.seq.0, t)
            })
            .collect()
    }

    #[test]
    fn adjacent_deltas_join_and_keep_the_last_position() {
        let out = collapse(vec![delta(5, "a", "he"), delta(6, "a", "llo"), delta(7, "b", "x"), delta(8, "a", "!")], None);
        assert_eq!(texts(&out), vec![(6, "+hello".into()), (7, "+x".into()), (8, "+!".into())]);
    }

    #[test]
    fn a_later_full_snapshot_replaces_the_deltas_before_it() {
        let out = collapse(vec![delta(5, "a", "he"), delta(6, "b", "x"), delta(7, "a", "llo"), completed(8, "a", "hello")], None);
        assert_eq!(texts(&out), vec![(6, "+x".into()), (8, "done".into())]);
    }

    #[test]
    fn a_join_never_spans_a_read_position() {
        let out = collapse(vec![delta(5, "a", "a"), delta(6, "a", "b"), delta(7, "a", "c")], Some(Seq(6)));
        assert_eq!(texts(&out), vec![(6, "+ab".into()), (7, "+c".into())]);
    }

    #[test]
    fn the_ring_answers_only_a_range_it_holds_whole() {
        let mut rings = Rings::default();
        let k = key();
        let at = |seq| JournalPosition { epoch: Epoch(1), seq: Seq(seq) };
        rings.push(&k, None, &[delta(1, "a", "x")]);
        assert!(rings.since(&k, Epoch(1), Seq(0), at(1)).is_none(), "no known start");
        rings.push(&k, Some(at(1)), &[delta(2, "a", "b"), delta(3, "a", "c")]);
        assert_eq!(texts(&rings.since(&k, Epoch(1), Seq(1), at(3)).unwrap()), vec![(3, "+bc".into())]);
        assert!(rings.since(&k, Epoch(1), Seq(0), at(3)).is_none(), "before the ring");
        assert!(rings.since(&k, Epoch(2), Seq(1), at(3)).is_none(), "another journal");
        assert!(rings.since(&k, Epoch(1), Seq(1), at(4)).is_none(), "the ring is behind the cache");
        assert_eq!(rings.since(&k, Epoch(1), Seq(3), at(3)).unwrap(), vec![]);
        // A gap (the cache moved without the ring) starts the ring again.
        rings.push(&k, Some(at(9)), &[delta(10, "a", "z")]);
        assert!(rings.since(&k, Epoch(1), Seq(3), at(10)).is_none());
        assert_eq!(texts(&rings.since(&k, Epoch(1), Seq(9), at(10)).unwrap()), vec![(10, "+z".into())]);
    }

    #[test]
    fn the_ring_stays_bounded() {
        let mut rings = Rings::default();
        let k = key();
        let big = "x".repeat(64 * 1024);
        rings.reset(&k, JournalPosition { epoch: Epoch(1), seq: Seq(0) });
        for seq in 1..=40 {
            rings.push(&k, Some(JournalPosition { epoch: Epoch(1), seq: Seq(seq - 1) }), &[delta(seq, "a", &big)]);
        }
        assert!(rings.bytes <= RING_BYTES);
        let head = JournalPosition { epoch: Epoch(1), seq: Seq(40) };
        assert!(rings.since(&k, Epoch(1), Seq(1), head).is_none(), "the oldest events are gone");
        assert!(rings.since(&k, Epoch(1), Seq(35), head).is_some());
    }

    #[test]
    fn the_outbox_holds_deltas_and_lets_everything_else_through_in_order() {
        let mut o = Outbox { window: Duration::from_millis(100), ..Default::default() };
        let k = key();
        let t0 = Instant::now();
        assert!(o.offer(&k, delta(1, "a", "x"), t0).is_empty());
        assert!(o.offer(&k, delta(2, "a", "y"), t0).is_empty());
        assert!(!o.due(t0 + Duration::from_millis(50), true));
        assert!(!o.due(t0 + Duration::from_millis(150), false), "the link has not drained");
        assert!(o.due(t0 + Duration::from_millis(150), true));
        assert!(o.due(t0 + MAX_HOLD, false), "held too long");
        let out = o.offer(&k, ev(3, json!({ "type": "turnCompleted", "turnId": "u", "status": "completed" })), t0);
        assert_eq!(out.len(), 2);
        assert_eq!(texts(&out)[0], (2, "+xy".into()));
        assert!(!o.due(t0 + MAX_HOLD, true), "nothing held");
    }

    #[test]
    fn nothing_is_joined_while_a_read_is_in_flight() {
        let mut o = Outbox { window: Duration::from_millis(100), ..Default::default() };
        let k = key();
        let t0 = Instant::now();
        o.read_started(&k);
        o.offer(&k, delta(1, "a", "x"), t0);
        o.offer(&k, delta(2, "a", "y"), t0);
        assert_eq!(o.take(&k).len(), 2);
        o.read_finished(&k, Some(JournalPosition { epoch: Epoch(1), seq: Seq(3) }));
        o.offer(&k, delta(3, "a", "x"), t0);
        o.offer(&k, delta(4, "a", "y"), t0);
        assert_eq!(texts(&o.take(&k)), vec![(3, "+x".into()), (4, "+y".into())]);
    }

    #[test]
    fn a_catch_up_drops_what_it_covers_and_later_deltas_do_not_join_across_it() {
        let mut o = Outbox { window: Duration::from_millis(100), ..Default::default() };
        let k = key();
        let t0 = Instant::now();
        o.offer(&k, delta(5, "a", "x"), t0);
        o.offer(&k, delta(6, "a", "y"), t0);
        // The window resubscribes and the ring replays 5..=6 to it.
        o.replayed(&k, Seq(6));
        assert!(o.keys().is_empty(), "the replay covered what was held");
        o.offer(&k, delta(7, "a", "z"), t0);
        assert_eq!(texts(&o.take(&k)), vec![(7, "+z".into())], "only what came after the replay");
    }
}
