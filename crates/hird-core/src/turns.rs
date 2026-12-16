//! A finished turn collapses into one line (D156): everything the agent did between the
//! prompt and its final message folds into **"Worked for 26s ›"**, with the final message
//! shown in full under it. While the turn runs, or while it waits on the user, nothing is
//! folded. Clicking the line opens the turn's work again; that is view state, kept in
//! [`Opened`] like the other expansions.
//!
//! This module works on the blocks [`crate::activity::blocks`] already made, so the rules of
//! activity lines stay in one place and this one only decides what a finished turn hides.

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::{Item, ItemBody, ItemId, ItemStatus, NoticeKind, RequestState, Timestamp, TurnId, TurnStatus};

use crate::activity::{Block, Expansion};
use crate::key::ThreadKey;
use crate::transcript::Transcript;

/// What the window saw of a turn's start and end (`turnStarted`, `turnCompleted`). A turn read
/// from a snapshot has neither; its end is then inferred from its items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnTimes {
    /// When it started.
    pub started: Option<Timestamp>,
    /// How and when it ended.
    pub ended: Option<TurnEnd>,
}

/// A turn's end, as `turnCompleted` reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnEnd {
    /// How it ended.
    pub status: TurnStatus,
    /// When.
    pub at: Option<Timestamp>,
    /// The error, for a failed turn.
    pub error: Option<String>,
}

/// How a finished turn ended, as the "Worked for" line says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Finished normally.
    Completed,
    /// Stopped by the user, the harness or an update.
    Interrupted,
    /// Failed.
    Failed,
}

/// A finished turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    /// How it ended.
    pub outcome: Outcome,
    /// Its wall-clock duration, when the times are known.
    pub secs: Option<i64>,
    /// The error of a failed turn, shown under the line even while it is collapsed.
    pub error: Option<String>,
}

/// The turns whose work the user opened again, per thread (window view state).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opened {
    turns: BTreeSet<(ThreadKey, TurnId)>,
}

impl Opened {
    /// Whether a turn's work is shown.
    pub fn is_open(&self, key: &ThreadKey, turn: &TurnId) -> bool {
        self.turns.contains(&(key.clone(), turn.clone()))
    }

    /// Open or close a turn's work.
    pub fn toggle(&mut self, key: &ThreadKey, turn: &TurnId) {
        let k = (key.clone(), turn.clone());
        if !self.turns.remove(&k) {
            self.turns.insert(k);
        }
    }

    /// Open every turn of a thread ("Expand all tool lines").
    pub fn open_all(&mut self, key: &ThreadKey, t: &Transcript) {
        for item in t.items() {
            self.turns.insert((key.clone(), item.turn_id.clone()));
        }
    }

    /// Close every turn of a thread ("Collapse all tool lines").
    pub fn close_all(&mut self, key: &ThreadKey) {
        self.turns.retain(|(k, _)| k != key);
    }
}

/// "26s", "4m 12s", "1h 3m", "2d 4h": a turn's wall-clock duration.
pub fn worked_duration(seconds: i64) -> String {
    let s = seconds.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        let (m, r) = (s / 60, s % 60);
        if r == 0 { format!("{m}m") } else { format!("{m}m {r}s") }
    } else if s < 86_400 {
        let (h, m) = (s / 3600, (s % 3600) / 60);
        if m == 0 { format!("{h}h") } else { format!("{h}h {m}m") }
    } else {
        let (d, h) = (s / 86_400, (s % 86_400) / 3600);
        if h == 0 { format!("{d}d") } else { format!("{d}d {h}h") }
    }
}

/// The line a finished turn folds into: "Worked for 26s", "Worked for 26s · interrupted",
/// "Worked for 26s · failed". Under a second, or with no times, it is just "Worked".
pub fn worked_text(f: &Finished) -> String {
    let mut s = match f.secs {
        Some(s) if s >= 1 => format!("Worked for {}", worked_duration(s)),
        _ => "Worked".to_owned(),
    };
    match f.outcome {
        Outcome::Completed => {}
        Outcome::Interrupted => s.push_str(" · interrupted"),
        Outcome::Failed => s.push_str(" · failed"),
    }
    s
}

/// The worked line as every renderer shows it (D156): the turn's text and what opening it
/// shows — "Worked for 3m 18s · 3 steps", "· 1 step"; with no step to show, "· Details".
pub fn worked_label(text: &str, steps: usize) -> String {
    match steps {
        0 => format!("{text} · Details"),
        1 => format!("{text} · 1 step"),
        n => format!("{text} · {n} steps"),
    }
}

/// The worked line as shown now: as [`worked_label`], except that with no step to show the
/// generic ` · Details` appears only while the line is under the pointer or has keyboard
/// focus (`active`).
pub fn worked_label_at(text: &str, steps: usize, active: bool) -> String {
    if steps == 0 && !active { text.to_owned() } else { worked_label(text, steps) }
}

/// An item that still waits on the user: a pending or submitted request. A turn holding one
/// is never finished.
fn waits_on_user(item: &Item) -> bool {
    matches!(&item.body, ItemBody::Request(r) if matches!(r.state, RequestState::Pending | RequestState::Submitted))
}

/// Whether a turn is finished, and how it ended. `None` while it runs or waits on the user.
pub fn finished(t: &Transcript, turn: &TurnId) -> Option<Finished> {
    if t.active_turn.as_ref() == Some(turn) {
        return None;
    }
    let items: Vec<&Item> = t.items().iter().filter(|i| &i.turn_id == turn).collect();
    finished_for_items(t, turn, &items)
}

fn finished_for_items(t: &Transcript, turn: &TurnId, items: &[&Item]) -> Option<Finished> {
    if t.active_turn.as_ref() == Some(turn) {
        return None;
    }
    if items.is_empty() || items.iter().any(|i| waits_on_user(i)) {
        return None;
    }
    // Something still under way (a command, streaming prose, a wait on another agent). A
    // request's own status does not count: its state says whether it waits.
    if items.iter().any(|i| i.status == ItemStatus::InProgress && !matches!(i.body, ItemBody::Request(_))) {
        return None;
    }
    let times = t.turns.get(turn);
    let end = times.and_then(|x| x.ended.as_ref());
    if end.is_none() {
        // No end seen: the newest turn counts as finished only once the transcript is loaded
        // and no turn is running.
        let last = t.items().last().map(|i| &i.turn_id);
        if last == Some(turn) && (!t.is_loaded() || t.active_turn.is_some()) {
            return None;
        }
    }
    let notice_error = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Notice(n) if n.notice_kind == NoticeKind::Error => Some(crate::message::one_line(&n.text)),
        _ => None,
    });
    // The harness's own record of a stop (D167) says it too, for a turn read from history.
    let interrupted_notice = items.iter().any(|i| matches!(&i.body, ItemBody::Notice(n) if matches!(n.notice_kind, NoticeKind::InterruptedByUpdate | NoticeKind::Interrupted)));
    let outcome = match end.map(|e| &e.status) {
        Some(TurnStatus::Completed) => Outcome::Completed,
        Some(TurnStatus::Interrupted | TurnStatus::InterruptedByUpdate) => Outcome::Interrupted,
        Some(TurnStatus::Failed) => Outcome::Failed,
        Some(TurnStatus::Unknown(_)) | None if notice_error.is_some() => Outcome::Failed,
        Some(TurnStatus::Unknown(_)) | None if interrupted_notice => Outcome::Interrupted,
        Some(TurnStatus::Unknown(_)) | None => Outcome::Completed,
    };
    let error = match outcome {
        Outcome::Failed => end.and_then(|e| e.error.clone()).map(|e| crate::message::one_line(&e)).or(notice_error),
        _ => None,
    };
    // Wall-clock: from the turn's start (or its first timed item) to its end (or the last
    // time any of its items reports).
    let secs = |ts: &Timestamp| crate::time::secs(ts);
    let start = times.and_then(|x| x.started.as_ref()).and_then(secs).or_else(|| items.iter().find_map(|i| i.started_at.as_ref().and_then(secs)));
    let stop = end.and_then(|e| e.at.as_ref()).and_then(secs).or_else(|| {
        items.iter().filter_map(|i| i.completed_at.as_ref().or(i.started_at.as_ref()).and_then(secs)).max()
    });
    let secs = start.zip(stop).map(|(a, b)| b - a).filter(|s| *s >= 0);
    Some(Finished { outcome, secs, error })
}

/// The turn a block belongs to. A fork's inherited history belongs to none: it is never
/// folded.
pub fn block_turn<'a>(b: &Block, t: &'a Transcript) -> Option<&'a TurnId> {
    let of = |i: usize| t.items().get(i).map(|x| &x.turn_id);
    match b {
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Card { index } | Block::Wake { index } | Block::Compaction { index, .. } => of(*index),
        Block::Handoff { .. } | Block::Copy { .. } => None,
        Block::Run { lines } => lines.first().and_then(|l| of(l.index)),
        Block::Folded { first, .. } => t.index_of(first).and_then(of),
        Block::TurnChanges { turn, .. } => t.items().iter().find(|i| &i.turn_id == turn).map(|i| &i.turn_id),
        Block::Worked { turn, .. } => t.items().iter().find(|i| &i.turn_id == turn).map(|i| &i.turn_id),
    }
}

/// The items a block shows.
fn block_ids<'a>(b: &'a Block, t: &'a Transcript) -> Vec<&'a ItemId> {
    match b {
        Block::User { index } | Block::Task { index } | Block::Prose { index } | Block::Card { index } | Block::Wake { index } | Block::Handoff { index } | Block::Compaction { index, .. } => {
            t.items().get(*index).map(|i| &i.id).into_iter().collect()
        }
        Block::Run { lines } => lines.iter().map(|l| &l.id).collect(),
        Block::Folded { first, .. } => vec![first],
        Block::TurnChanges { items, .. } => items.iter().collect(),
        Block::Worked { .. } | Block::Copy { .. } => Vec::new(),
    }
}

/// Blocks that stay visible in a collapsed turn: the prompt, what needs the user, the
/// summary of the files it changed, and any image tool, failed tool call or reported hook problem.
fn always_shown(b: &Block, t: &Transcript) -> bool {
    match b {
        Block::User { .. } | Block::Task { .. } | Block::Wake { .. } | Block::Handoff { .. } | Block::Compaction { .. } | Block::TurnChanges { .. } => true,
        Block::Run { lines } => match lines.as_slice() {
            // A thought splits the groups of a run but folds into the turn's "Worked for".
            [line] => line.mark != crate::activity::LineMark::Thought && t.items().get(line.index).is_some_and(|item| line.stays_visible(item)),
            _ => false,
        },
        Block::Card { index } => t.items().get(*index).is_some_and(|i| match &i.body {
            ItemBody::Request(_) => waits_on_user(i),
            // The budget notice needs the user.
            _ => true,
        }),
        _ => false,
    }
}

/// Fold every finished turn of a transcript's blocks into its "Worked for" line and its final
/// message. A turn stays open when the user opened it, when its files' "show all" is open, or
/// when the item just navigated to (`focus`) is inside its work.
pub fn collapse(t: &Transcript, key: &ThreadKey, blocks: &[Block], opened: &Opened, expansion: &Expansion, focus: Option<&ItemId>) -> Vec<Block> {
    collapse_inner(t, key, blocks, opened, expansion, focus, |_, _| {})
}

/// Collapse the visible blocks and count the activity rows represented by each worked summary.
pub fn collapse_with_step_counts(t: &Transcript, key: &ThreadKey, blocks: &[Block], opened: &Opened, expansion: &Expansion, focus: Option<&ItemId>) -> (Vec<Block>, BTreeMap<TurnId, usize>) {
    let mut counts = BTreeMap::new();
    let blocks = collapse_inner(t, key, blocks, opened, expansion, focus, |turn, steps| {
        counts.insert(turn.clone(), steps);
    });
    (blocks, counts)
}

fn collapse_inner(t: &Transcript, key: &ThreadKey, blocks: &[Block], opened: &Opened, expansion: &Expansion, focus: Option<&ItemId>, mut count_steps: impl FnMut(&TurnId, usize)) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    // Group transcript items by turn once (O(N)) instead of scanning all items for every turn.
    let mut by_turn: std::collections::HashMap<&TurnId, Vec<&Item>> = std::collections::HashMap::new();
    for item in t.items() {
        by_turn.entry(&item.turn_id).or_default().push(item);
    }
    let mut cache: std::collections::HashMap<&TurnId, Option<Finished>> = std::collections::HashMap::with_capacity(by_turn.len());
    let mut i = 0;
    while i < blocks.len() {
        let Some(turn) = block_turn(&blocks[i], t) else {
            out.push(blocks[i].clone());
            i += 1;
            continue;
        };
        // The consecutive blocks of this turn.
        let mut end = i + 1;
        while end < blocks.len() && block_turn(&blocks[end], t) == Some(turn) {
            end += 1;
        }
        let group = &blocks[i..end];
        let fin = cache
            .entry(turn)
            .or_insert_with(|| {
                by_turn
                    .get(turn)
                    .and_then(|items| finished_for_items(t, turn, items))
            })
            .clone();
        i = end;
        let Some(fin) = fin else {
            out.extend(group.iter().cloned());
            continue;
        };
        let last_prose = group.iter().rposition(|b| matches!(b, Block::Prose { .. }));
        let lead = group.iter().take_while(|b| matches!(b, Block::User { .. } | Block::Task { .. })).count();
        let work: Vec<usize> = (lead..group.len()).filter(|&n| Some(n) != last_prose && !always_shown(&group[n], t)).collect();
        // A turn with no prompt of its own (another agent's message started it) is not
        // folded: the message that started it must stay in view.
        if lead == 0 || (work.is_empty() && fin.outcome == Outcome::Completed) {
            out.extend(group.iter().cloned());
            continue;
        }
        let open = opened.is_open(key, turn)
            || expansion.turns.contains(&(key.clone(), turn.clone()))
            || focus.is_some_and(|f| work.iter().any(|&n| block_ids(&group[n], t).contains(&f)));
        out.extend(group[..lead].iter().cloned());
        let steps = work.iter().filter(|&&n| !matches!(group[n], Block::Prose { .. })).count();
        count_steps(turn, steps);
        out.push(Block::Worked { text: worked_text(&fin), failed: fin.outcome == Outcome::Failed, error: fin.error.clone(), expanded: open, turn: turn.clone() });
        for (n, b) in group.iter().enumerate().skip(lead) {
            if open || !work.contains(&n) {
                out.push(b.clone());
            }
        }
    }
    out
}

/// One open collapsible message grouper in a laid-out block list: its header block, the last
/// block of its collapsible body (inclusive), and its nesting depth (`0` for a top-level
/// grouper — an open `Worked` turn or a standalone open `Folded` activity/script group — and
/// `1` for an open `Folded` group nested inside an open `Worked` turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenGroup {
    /// Index of the header block (`Block::Worked` or `Block::Folded`) in `blocks`.
    pub header: usize,
    /// Index of the last block belonging to the group's collapsible body (strictly `> header`).
    pub end: usize,
    /// `0` for outer/standalone groupers, `1` for a `Folded` group nested inside an open `Worked`.
    pub depth: u8,
}

/// Where an active sticky group header sits in scroll-content coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyHeader {
    /// Index of the header block in `blocks`.
    pub header: usize,
    /// Nesting depth (`0` outer, `1` inner).
    pub depth: u8,
    /// Sticky top in scroll-content coordinates.
    pub top: f32,
    /// Height of the header block.
    pub height: f32,
    /// Top of the clip window for this header in scroll-content coordinates (`view_top` for
    /// depth 0, or the depth-0 header's bottom for depth 1 so an inner header tucks cleanly
    /// under its outer header as its body ends).
    pub clip_top: f32,
}

/// Find every open collapsible message grouper (`Block::Worked` and open `Block::Folded`
/// activity/script runs) in `blocks`, together with the inclusive end index of its collapsible
/// body and its nesting depth.
pub fn open_groups(blocks: &[Block], t: &Transcript) -> Vec<OpenGroup> {
    let mut out = Vec::new();
    let mut worked_end: Option<usize> = None;
    for (i, b) in blocks.iter().enumerate() {
        if worked_end.is_some_and(|end| i > end) {
            worked_end = None;
        }
        match b {
            Block::Worked { turn, expanded: true, .. } => {
                let mut turn_end = i + 1;
                while turn_end < blocks.len() {
                    if matches!(blocks[turn_end], Block::Copy { .. }) {
                        turn_end += 1;
                        continue;
                    }
                    // TurnChanges (and any diffs grouped under it) sits outside the Worked fold.
                    if matches!(blocks[turn_end], Block::TurnChanges { .. })
                        || block_turn(&blocks[turn_end], t) != Some(turn)
                    {
                        break;
                    }
                    turn_end += 1;
                }
                let last_prose = (i + 1..turn_end).rev().find(|&k| matches!(blocks[k], Block::Prose { .. }));
                if let Some(end) = (i + 1..turn_end).rev().find(|&k| {
                    !matches!(blocks[k], Block::Copy { .. }) && Some(k) != last_prose && !always_shown(&blocks[k], t)
                }) {
                    out.push(OpenGroup { header: i, end, depth: 0 });
                    worked_end = Some(end);
                }
            }
            // An open fold is followed by its own run. Its first line may not be `first`: a
            // file change moved under the turn's **Changed N files** leaves the run.
            Block::Folded { first, last_index, .. }
                if matches!(blocks.get(i + 1), Some(Block::Run { lines }) if lines.first().is_some_and(|l|
                    t.index_of(first).is_some_and(|start| (start..=*last_index).contains(&l.index)))) =>
            {
                let depth = u8::from(worked_end.is_some_and(|end| i < end));
                out.push(OpenGroup { header: i, end: i + 1, depth });
            }
            Block::TurnChanges { expanded: true, .. }
                if matches!(blocks.get(i + 1), Some(Block::Run { lines }) if !lines.is_empty()) =>
            {
                out.push(OpenGroup { header: i, end: i + 1, depth: 0 });
            }
            _ => {}
        }
    }
    out
}

/// Compute the sticky group headers (at most one per depth: outer `Worked` / top-level `Folded`
/// and nested `Folded`) visible at scroll offset `view_top`.
pub fn sticky_headers(groups: &[OpenGroup], tops: &[f32], heights: &[f32], view_top: f32) -> [Option<StickyHeader>; 2] {
    let bounds = |g: &OpenGroup| {
        let top = tops[g.header];
        let height = heights[g.header];
        let bottom = (tops[g.end] + heights[g.end]).max(top + height);
        (top, height, bottom)
    };
    let mut out = [None, None];
    let outer = groups.iter().find(|g| {
        if g.depth != 0 {
            return false;
        }
        let (top, _, bottom) = bounds(g);
        top < view_top && bottom > view_top
    });
    if let Some(outer) = outer {
        let (_, h0, b0) = bounds(outer);
        let y0 = view_top.min(b0 - h0);
        let slot1 = y0 + h0;
        out[0] = Some(StickyHeader {
            header: outer.header,
            depth: 0,
            top: y0,
            height: h0,
            clip_top: view_top,
        });
        if let Some(inner) = groups.iter().find(|g| {
            if g.depth != 1 || g.header <= outer.header || g.end > outer.end {
                return false;
            }
            let (top, _, bottom) = bounds(g);
            top < slot1 && bottom > slot1
        }) {
            let (_, h1, b1) = bounds(inner);
            let y1 = slot1.min(b1 - h1);
            out[1] = Some(StickyHeader {
                header: inner.header,
                depth: 1,
                top: y1,
                height: h1,
                clip_top: slot1.max(view_top),
            });
        }
    }
    out
}

#[cfg(test)]
mod label_tests {
    use super::worked_label;

    #[test]
    fn the_worked_line_says_how_many_steps_it_holds() {
        assert_eq!(worked_label("Worked for 3m 18s", 3), "Worked for 3m 18s · 3 steps");
        assert_eq!(worked_label("Worked for 26s", 1), "Worked for 26s · 1 step");
        assert_eq!(worked_label("Worked for 26s · failed", 0), "Worked for 26s · failed · Details");
        assert_eq!(super::worked_label_at("Worked for 26s", 0, false), "Worked for 26s");
        assert_eq!(super::worked_label_at("Worked for 26s", 0, true), "Worked for 26s · Details");
        assert_eq!(super::worked_label_at("Worked for 26s", 2, false), "Worked for 26s · 2 steps");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build::{agent as say, approval, decision, notice, reasoning, tool, with_state};
    use crate::time::timestamp;
    use hird_protocol::{DecisionKind, Epoch, InputPart, JournalPosition, Seq, TargetId, ThreadId, ToolKind, UserMessageItem};

    fn key() -> ThreadKey {
        ThreadKey::new(TargetId::new("local"), ThreadId::new("t"))
    }

    fn item(id: &str, turn: &str, status: ItemStatus, body: ItemBody, at: Option<(i64, i64)>) -> Item {
        Item {
            id: ItemId::new(id),
            turn_id: TurnId::new(turn),
            status,
            body,
            started_at: at.map(|(a, _)| timestamp(a)),
            completed_at: at.map(|(_, b)| timestamp(b)),
        }
    }

    fn user(id: &str, turn: &str, at: i64) -> Item {
        item(id, turn, ItemStatus::Completed, ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::text("Fix it")], op_id: None, sent_from: None }), Some((at, at)))
    }

    fn agent(id: &str, turn: &str, at: i64) -> Item {
        item(id, turn, ItemStatus::Completed, say("Done."), Some((at, at)))
    }

    fn thought(id: &str, turn: &str, a: i64, b: i64) -> Item {
        item(id, turn, ItemStatus::Completed, reasoning("Hm"), Some((a, b)))
    }

    fn command(id: &str, turn: &str, status: ItemStatus) -> Item {
        item(id, turn, status, tool(ToolKind::Command, "Ran `cargo test`", Some(0), "ok"), None)
    }

    fn transcript(items: Vec<Item>) -> Transcript {
        let mut t = Transcript::new();
        t.replace_all(items, 1);
        t.position = Some(JournalPosition { epoch: Epoch(1), seq: Seq(1) });
        t
    }

    fn shown(t: &Transcript, opened: &Opened) -> Vec<Block> {
        let state = state_with(t);
        let map = crate::attention::AttentionMap::compute(&state);
        let bl = crate::activity::blocks(&state, &map, &key(), &Expansion::default());
        collapse(t, &key(), &bl, opened, &Expansion::default(), None)
    }

    fn state_with(t: &Transcript) -> crate::state::AppState {
        let mut s = crate::state::AppState::default();
        s.transcripts.insert(key(), t.clone());
        s
    }

    fn kinds(b: &[Block]) -> Vec<String> {
        b.iter()
            .map(|b| match b {
                Block::User { .. } => "user".to_owned(),
                Block::Prose { .. } => "prose".to_owned(),
                Block::Run { lines } => format!("run{}", lines.len()),
                Block::Worked { text, expanded, .. } => format!("{text}{}", if *expanded { " (open)" } else { "" }),
                Block::Card { .. } => "card".to_owned(),
                Block::Wake { .. } => "wake".to_owned(),
                Block::TurnChanges { .. } => "changes".to_owned(),
                Block::Folded { .. } => "folded".to_owned(),
                Block::Task { .. } => "task".to_owned(),
                Block::Handoff { .. } => "handoff".to_owned(),
                Block::Compaction { .. } => "compaction".to_owned(),
                Block::Copy { .. } => "copy".to_owned(),
            })
            .collect()
    }

    #[test]
    fn compaction_splits_activity_runs_and_stays_visible_outside_worked_fold() {
        let mut items = worked_turn();
        items.insert(2, item("compact", "t1", ItemStatus::Completed,
            notice(NoticeKind::Compaction, "Context compacted", None), None));
        let t = transcript(items);
        let mut opened = Opened::default();
        let closed = shown(&t, &opened);
        assert!(matches!(&closed[..], [Block::User { .. }, Block::Worked { expanded: false, .. },
            Block::Compaction { index: 2, summary: None }, Block::Prose { .. }]));
        opened.toggle(&key(), &"t1".into());
        let expanded = shown(&t, &opened);
        let separator = expanded.iter().position(|b| matches!(b, Block::Compaction { index: 2, .. })).unwrap();
        assert!(matches!(&expanded[separator - 1], Block::Run { lines } if lines.last().unwrap().index == 1));
        // (the command after it is its script group of one)
        assert!(matches!(&expanded[separator + 1], Block::Folded { first, .. } if first == &t.items()[3].id));
    }

    #[test]
    fn a_hook_warning_stays_visible_when_successful_work_is_folded() {
        let mut items = worked_turn();
        let mut warning = notice(NoticeKind::Warning, "Stop hook blocked · ×2",
            Some(serde_json::json!({ "hookEvent": "Stop" })));
        if let ItemBody::Notice(notice) = &mut warning {
            notice.body = Some("The hook script could not be opened.".into());
        }
        items.insert(3, item("hook", "t1", ItemStatus::Completed, warning, None));
        let t = transcript(items);
        assert_eq!(finished(&t, &"t1".into()).unwrap().outcome, Outcome::Completed);
        let closed = shown(&t, &Opened::default());
        assert!(closed.iter().any(|block| matches!(block, Block::Run { lines }
            if lines.len() == 1 && lines[0].text == "Stop hook blocked · ×2")));
        let ItemBody::Notice(notice) = &t.items()[3].body else { panic!("expected a notice") };
        assert_eq!(crate::activity::notice_detail(notice), Some("The hook script could not be opened."));
    }

    #[test]
    fn image_tools_split_runs_and_survive_a_finished_turn_fold() {
        use hird_protocol::{ToolImage, UploadId};

        for (kind, title, has_preview) in [
            (ToolKind::Other, "Read file", true),
            (ToolKind::Mcp, "Screenshot", true),
            (ToolKind::Command, "Render", true),
            (ToolKind::FileChange, "Edit with preview", true),
            (ToolKind::Image, "Native image", false),
            (ToolKind::Other, "Generate image", false),
            (ToolKind::Other, "View image", false),
        ] {
            let mut image = command("image", "t1", ItemStatus::Completed);
            let ItemBody::ToolCall(tool) = &mut image.body else { unreachable!() };
            tool.tool = kind;
            tool.title = title.into();
            if tool.tool == ToolKind::FileChange {
                tool.output = "--- a/test.txt\n+++ b/test.txt\n@@ -1 +1 @@\n-before\n+after\n".into();
            }
            if has_preview {
                tool.images.push(ToolImage { upload_id: UploadId::new("preview"), name: "image.png".into(), incidental: false });
            }
            let mut items = vec![user("u", "t1", 1000)];
            items.extend((0..7).map(|n| command(&format!("before-{n}"), "t1", ItemStatus::Completed)));
            items.push(image);
            items.extend((0..7).map(|n| command(&format!("after-{n}"), "t1", ItemStatus::Completed)));
            items.push(agent("m", "t1", 1026));
            let mut t = transcript(items);
            t.active_turn = Some("t1".into());
            let state = state_with(&t);
            let map = crate::attention::AttentionMap::compute(&state);
            let mut expansion = Expansion::default();
            let blocks = crate::activity::blocks(&state, &map, &key(), &expansion);
            assert!(matches!(&blocks[..], [
                Block::User { .. }, Block::Folded { count: 7, .. },
                Block::Run { lines }, Block::Folded { count: 7, .. }, Block::Prose { .. }
            ] if lines.len() == 1 && lines[0].id.as_str() == "image" && !lines[0].failed), "{title}: {blocks:?}");
            expansion.toggle_run(&key(), &"before-0".into());
            expansion.toggle_run(&key(), &"after-0".into());
            expansion.toggle_line(&key(), &"image".into());
            let opened_runs = crate::activity::blocks(&state, &map, &key(), &expansion);
            assert!(matches!(&opened_runs[2], Block::Run { lines }
                if lines.len() == 1 && lines[0].id.as_str() == "image" && lines[0].expanded));
            crate::activity::collapse_all(&state, &key(), &mut expansion);

            t.active_turn = None;
            let only_image = transcript(vec![t.items()[0].clone(), t.items()[8].clone(), t.items().last().unwrap().clone()]);
            assert_eq!(kinds(&shown(&only_image, &Opened::default())), ["user", "run1", "prose"]);
            let (closed, counts) = collapse_with_step_counts(&t, &key(), &blocks, &Opened::default(), &expansion, None);
            assert!(matches!(&closed[..], [Block::User { .. }, Block::Worked { expanded: false, .. },
                Block::Run { lines }, Block::Prose { .. }] if lines.len() == 1 && lines[0].id.as_str() == "image"));
            assert_eq!(counts[&TurnId::new("t1")], 2, "the exposed image is not a worked step");
            let mut opened = Opened::default();
            opened.toggle(&key(), &"t1".into());
            let expanded = collapse(&t, &key(), &blocks, &opened, &expansion, None);
            assert!(matches!(&expanded[3], Block::Run { lines } if lines.len() == 1 && lines[0].id.as_str() == "image"));
        }
    }

    fn worked_turn() -> Vec<Item> {
        vec![
            user("u", "t1", 1000),
            thought("r", "t1", 1001, 1004),
            command("c", "t1", ItemStatus::Completed),
            agent("m1", "t1", 1010),
            command("c2", "t1", ItemStatus::Completed),
            agent("m2", "t1", 1026),
        ]
    }

    #[test]
    fn durations_read_like_a_stopwatch() {
        assert_eq!(worked_duration(0), "0s");
        assert_eq!(worked_duration(26), "26s");
        assert_eq!(worked_duration(60), "1m");
        assert_eq!(worked_duration(252), "4m 12s");
        assert_eq!(worked_duration(3780), "1h 3m");
        assert_eq!(worked_duration(7200), "2h");
        assert_eq!(worked_duration(86_400 + 4 * 3600 + 59), "1d 4h");
        let f = |outcome, secs| worked_text(&Finished { outcome, secs, error: None });
        assert_eq!(f(Outcome::Completed, Some(26)), "Worked for 26s");
        assert_eq!(f(Outcome::Interrupted, Some(26)), "Worked for 26s · interrupted");
        assert_eq!(f(Outcome::Failed, Some(252)), "Worked for 4m 12s · failed");
        assert_eq!(f(Outcome::Completed, None), "Worked");
        assert_eq!(f(Outcome::Completed, Some(0)), "Worked");
    }

    #[test]
    fn a_running_turn_stays_expanded() {
        let mut t = transcript(worked_turn());
        t.active_turn = Some(TurnId::new("t1"));
        assert_eq!(kinds(&shown(&t, &Opened::default())), ["user", "run1", "folded", "prose", "folded", "prose"]);
        // Something still under way keeps it open even without a live turn.
        let mut items = worked_turn();
        items.push(command("c3", "t1", ItemStatus::InProgress));
        let t = transcript(items);
        assert!(finished(&t, &TurnId::new("t1")).is_none());
    }

    #[test]
    fn a_completed_turn_is_one_line_and_its_final_message() {
        let t = transcript(worked_turn());
        assert_eq!(kinds(&shown(&t, &Opened::default())), ["user", "Worked for 26s", "prose"]);
        let Block::Prose { index } = shown(&t, &Opened::default())[2] else { panic!() };
        assert_eq!(t.items()[index].id.as_str(), "m2", "the final message, not an interim one");
    }

    #[test]
    fn the_line_counts_the_activity_rows_it_folds() {
        let t = transcript(worked_turn());
        // A thought, a command, another command and an interim message are folded (a thought
        // splits its run): the message is not a step.
        let state = state_with(&t);
        let map = crate::attention::AttentionMap::compute(&state);
        let expansion = Expansion::default();
        let blocks = crate::activity::blocks(&state, &map, &key(), &expansion);
        let (blocks, counts) = collapse_with_step_counts(&t, &key(), &blocks, &Opened::default(), &expansion, None);
        let Block::Worked { turn, .. } = &blocks[1] else { panic!() };
        assert_eq!(counts[turn], 3);
    }

    #[test]
    fn clicking_the_line_opens_the_work_and_again_closes_it() {
        let t = transcript(worked_turn());
        let mut o = Opened::default();
        o.toggle(&key(), &TurnId::new("t1"));
        assert_eq!(kinds(&shown(&t, &o)), ["user", "Worked for 26s (open)", "run1", "folded", "prose", "folded", "prose"]);
        o.toggle(&key(), &TurnId::new("t1"));
        assert_eq!(kinds(&shown(&t, &o)), ["user", "Worked for 26s", "prose"]);
        o.open_all(&key(), &t);
        assert!(o.is_open(&key(), &TurnId::new("t1")));
        o.close_all(&key());
        assert!(!o.is_open(&key(), &TurnId::new("t1")));
    }

    #[test]
    fn the_live_end_gives_the_outcome_and_the_duration() {
        let mut t = transcript(worked_turn());
        t.turns.insert(
            TurnId::new("t1"),
            TurnTimes { started: Some(timestamp(995)), ended: Some(TurnEnd { status: TurnStatus::Interrupted, at: Some(timestamp(1247)), error: None }) },
        );
        assert_eq!(kinds(&shown(&t, &Opened::default()))[1], "Worked for 4m 12s · interrupted");
        t.turns.get_mut(&TurnId::new("t1")).unwrap().ended = Some(TurnEnd { status: TurnStatus::Failed, at: Some(timestamp(1021)), error: Some("model overloaded".into()) });
        let b = shown(&t, &Opened::default());
        let Block::Worked { text, failed, error, .. } = &b[1] else { panic!() };
        assert_eq!(text, "Worked for 26s · failed");
        assert!(*failed);
        assert_eq!(error.as_deref(), Some("model overloaded"), "the error stays visible");
    }

    #[test]
    fn an_error_notice_marks_an_older_turn_failed() {
        let mut items = worked_turn();
        items.push(item("n", "t1", ItemStatus::Completed, notice(NoticeKind::Error, "Rate limited", None), None));
        let f = finished(&transcript(items), &TurnId::new("t1")).unwrap();
        assert_eq!(f.outcome, Outcome::Failed);
        assert_eq!(f.error.as_deref(), Some("Rate limited"));
    }

    #[test]
    fn the_harness_record_of_a_stop_marks_a_turn_from_history_interrupted() {
        // D167: Claude Code's "[Request interrupted by user]" arrives as an `interrupted` notice
        // in the turn it stopped; a turn read from history has no live end.
        let mut items = vec![user("u", "t1", 1000), thought("r", "t1", 1001, 1004), command("c", "t1", ItemStatus::Failed)];
        items.push(item("x", "t1", ItemStatus::Completed, notice(NoticeKind::Interrupted, "Interrupted during a tool call", None), None));
        let t = transcript(items);
        assert_eq!(finished(&t, &TurnId::new("t1")).unwrap().outcome, Outcome::Interrupted);
        assert_eq!(kinds(&shown(&t, &Opened::default())), ["user", "Worked for 4s · interrupted", "run1"]);
        // Opened, it is a quiet line of its own with the stop mark, never a user bubble.
        let mut o = Opened::default();
        o.toggle(&key(), &TurnId::new("t1"));
        let b = shown(&t, &o);
        let Some(Block::Run { lines }) = b.last() else { panic!("{b:?}") };
        let last = lines.last().unwrap();
        assert_eq!((last.mark, last.text.as_str(), last.failed), (crate::activity::LineMark::Interrupted, "Interrupted during a tool call", false));
    }

    #[test]
    fn a_turn_waiting_on_the_user_is_not_finished() {
        let mut items = worked_turn();
        let req = |state| with_state(approval("r1", "rm -rf target", "/w", vec![decision("allow", "Allow", DecisionKind::Allow)]), state, None);
        items.insert(3, item("q", "t1", ItemStatus::InProgress, req(RequestState::Pending), None));
        let t = transcript(items.clone());
        assert!(finished(&t, &TurnId::new("t1")).is_none());
        assert!(kinds(&shown(&t, &Opened::default())).contains(&"card".to_owned()));
        // Answered, it folds with the rest of the work.
        items[3] = item("q", "t1", ItemStatus::Completed, req(RequestState::Resolved), None);
        assert_eq!(kinds(&shown(&transcript(items), &Opened::default())), ["user", "Worked for 26s", "prose"]);
    }

    #[test]
    fn the_newest_turn_without_an_end_waits_for_the_transcript() {
        let mut t = transcript(worked_turn());
        t.position = None;
        assert!(finished(&t, &TurnId::new("t1")).is_none(), "not loaded yet");
        // An older turn is finished once a newer one exists.
        let mut items = worked_turn();
        items.push(user("u2", "t2", 2000));
        let mut t = transcript(items);
        t.active_turn = Some(TurnId::new("t2"));
        assert!(finished(&t, &TurnId::new("t1")).is_some());
        assert!(finished(&t, &TurnId::new("t2")).is_none());
    }

    #[test]
    fn a_turn_another_agent_started_is_not_folded() {
        // No prompt in this turn: it began with a message from another agent, which must stay
        // in view (it is activity, not a user message).
        let items: Vec<Item> = worked_turn().into_iter().skip(1).collect();
        let t = transcript(items);
        assert!(finished(&t, &TurnId::new("t1")).is_some());
        assert!(!kinds(&shown(&t, &Opened::default())).iter().any(|k| k.starts_with("Worked")));
    }

    #[test]
    fn a_turn_with_nothing_to_hide_is_left_alone() {
        let t = transcript(vec![user("u", "t1", 0), agent("m", "t1", 3)]);
        assert_eq!(kinds(&shown(&t, &Opened::default())), ["user", "prose"]);
    }

    #[test]
    fn the_item_navigated_to_opens_its_turn() {
        let t = transcript(worked_turn());
        let state = state_with(&t);
        let map = crate::attention::AttentionMap::compute(&state);
        let bl = crate::activity::blocks(&state, &map, &key(), &Expansion::default());
        let focus = ItemId::new("c2");
        let b = collapse(&t, &key(), &bl, &Opened::default(), &Expansion::default(), Some(&focus));
        assert_eq!(kinds(&b)[1], "Worked for 26s (open)");
    }

    #[test]
    fn open_groups_tracks_worked_and_nested_or_standalone_folded_runs() {
        // Finished turn with 8 commands (> FOLD_AFTER) + final answer.
        let mut items = vec![user("u1", "t1", 1000)];
        for n in 1..=8 {
            items.push(command(&format!("c{n}"), "t1", ItemStatus::Completed));
        }
        items.push(agent("a1", "t1", 1020));
        // Active turn with 8 commands (no Worked wrapper; Folded is top-level).
        items.push(user("u2", "t2", 2000));
        for n in 1..=8 {
            items.push(command(&format!("d{n}"), "t2", ItemStatus::Completed));
        }
        let mut t = transcript(items);
        t.active_turn = Some(TurnId::new("t2"));
        let state = state_with(&t);
        let map = crate::attention::AttentionMap::compute(&state);

        // Both collapsed: no open sticky groups.
        let closed_exp = Expansion::default();
        let closed_bl = crate::activity::blocks_with_wakes(&state, &map, &key(), &closed_exp);
        let closed_bl = collapse(&t, &key(), &closed_bl, &Opened::default(), &closed_exp, None);
        let closed_bl = crate::activity::with_open_run_headers(&state, &map, &key(), &closed_exp, closed_bl);
        assert!(open_groups(&closed_bl, &t).is_empty());

        // Open t1's Worked + t1's Folded (nested depth 1) + t2's standalone Folded (depth 0).
        let mut opened = Opened::default();
        opened.toggle(&key(), &TurnId::new("t1"));
        let mut exp = Expansion::default();
        exp.toggle_run(&key(), &ItemId::new("c1"));
        exp.toggle_run(&key(), &ItemId::new("d1"));
        let bl = crate::activity::blocks_with_wakes(&state, &map, &key(), &exp);
        let bl = collapse(&t, &key(), &bl, &opened, &exp, None);
        let bl = crate::activity::with_open_run_headers(&state, &map, &key(), &exp, bl);
        // Layout: [User(u1), Worked(t1), Folded(c1), Run(c1..c8), Prose(a1), User(u2), Folded(d1), Run(d1..d8)]
        let groups = open_groups(&bl, &t);
        assert_eq!(groups, vec![
            OpenGroup { header: 1, end: 3, depth: 0 }, // Worked stops before Prose(a1) at index 4
            OpenGroup { header: 2, end: 3, depth: 1 }, // Folded(c1) nested inside Worked
            OpenGroup { header: 6, end: 7, depth: 0 }, // Standalone Folded(d1)
        ]);
    }

    #[test]
    fn sticky_headers_pins_stacks_and_pushes_out_cleanly() {
        let groups = vec![
            OpenGroup { header: 1, end: 4, depth: 0 }, // Worked: top 100, h 28, body ends at 600
            OpenGroup { header: 2, end: 3, depth: 1 }, // Nested Folded: top 130, h 28, body ends at 400
        ];
        let tops = [0.0, 100.0, 130.0, 158.0, 450.0];
        let heights = [80.0, 28.0, 28.0, 242.0, 150.0]; // end of 3 = 400, end of 4 = 600

        // Before reaching outer header: nothing sticky.
        assert_eq!(sticky_headers(&groups, &tops, &heights, 100.0), [None, None]);

        // Scrolled past outer header, before inner reaches slot1 (128): only outer sticks.
        assert_eq!(sticky_headers(&groups, &tops, &heights, 101.0), [
            Some(StickyHeader { header: 1, depth: 0, top: 101.0, height: 28.0, clip_top: 101.0 }),
            None,
        ]);

        // Inside inner body: both stick (outer at 200..228, inner at 228..256).
        assert_eq!(sticky_headers(&groups, &tops, &heights, 200.0), [
            Some(StickyHeader { header: 1, depth: 0, top: 200.0, height: 28.0, clip_top: 200.0 }),
            Some(StickyHeader { header: 2, depth: 1, top: 228.0, height: 28.0, clip_top: 228.0 }),
        ]);

        // Inner body nearing end (400): inner slides up behind outer (clipped at slot1 = 390).
        assert_eq!(sticky_headers(&groups, &tops, &heights, 362.0), [
            Some(StickyHeader { header: 1, depth: 0, top: 362.0, height: 28.0, clip_top: 362.0 }),
            Some(StickyHeader { header: 2, depth: 1, top: 372.0, height: 28.0, clip_top: 390.0 }),
        ]);

        // Past inner body (slot1 = 400): inner gone, outer still pinned.
        assert_eq!(sticky_headers(&groups, &tops, &heights, 372.0), [
            Some(StickyHeader { header: 1, depth: 0, top: 372.0, height: 28.0, clip_top: 372.0 }),
            None,
        ]);

        // Outer body nearing end (600): outer slides out smoothly.
        assert_eq!(sticky_headers(&groups, &tops, &heights, 582.0), [
            Some(StickyHeader { header: 1, depth: 0, top: 572.0, height: 28.0, clip_top: 582.0 }),
            None,
        ]);

        // Past outer body (600): nothing sticky.
        assert_eq!(sticky_headers(&groups, &tops, &heights, 600.0), [None, None]);
    }
}
