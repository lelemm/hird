//! The timeline at the transcript's left edge (D153): one short dash per prompt, evenly
//! spaced, the dashes of what is in view highlighted, so the column reads as a map of where
//! the view is in the conversation. Hovering a dash names its prompt; clicking it scrolls
//! there.
//!
//! Pure: the window measures where each prompt is and where the view is, and asks this module
//! which dashes to draw, which to highlight, and which prompt a pointer or a key goes to.

use std::ops::Range;

use yaac_protocol::{ItemBody, ItemId, TimelinePrompt};

use crate::activity::Block;
use crate::transcript::Transcript;

/// Spacing between dashes when there is room.
pub const PITCH: f32 = 8.0;
/// The closest dashes are drawn; with more prompts than fit, neighbours merge into one dash.
pub const MIN_PITCH: f32 = 3.0;
/// A thread with fewer prompts than this has no timeline.
pub const MIN_ENTRIES: usize = 2;
/// Going to a prompt puts its top this far below the top of the view.
pub const MARGIN: f32 = 16.0;
/// Going to any other item (a request, a message an agent sent, a search hit) puts its top this
/// far below the top of the view — clamped to the scroll extent — and keeps it there while
/// real heights and late rows arrive; sticking to the bottom never overrides it.
pub const ITEM_MARGIN: f32 = 80.0;

/// The offset that shows an item whose top is `top` [`ITEM_MARGIN`] below the view's top.
pub fn item_target(top: f32) -> f32 {
    (top - ITEM_MARGIN).max(0.0)
}
/// The longest prompt title a hover card shows.
pub const TITLE_CHARS: usize = 80;

/// One prompt: a message the user typed, or the task that started a spawned thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The message.
    pub item: ItemId,
    /// Its index in the transcript.
    pub index: usize,
    /// Its first line, ellipsised.
    pub title: String,
    /// When it was sent (seconds since the epoch).
    pub at: Option<i64>,
}

fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = crate::message::one_line(line.trim_start_matches('#').trim());
    if line.chars().count() <= TITLE_CHARS {
        return line;
    }
    let mut s: String = line.chars().take(TITLE_CHARS - 1).collect();
    s.push('…');
    s
}

/// The prompts among the blocks shown, oldest first. A message that is only the harness's
/// context (no bubble) and messages between agents are not prompts.
pub fn entries(t: &Transcript, blocks: &[Block]) -> Vec<Entry> {
    let mut out = Vec::new();
    for b in blocks {
        let (Block::User { index } | Block::Task { index }) = b else { continue };
        let Some(item) = t.items().get(*index) else { continue };
        let text = match &item.body {
            ItemBody::UserMessage(u) if crate::message::context_only(u) => continue,
            ItemBody::UserMessage(u) => {
                let typed = crate::message::copy_text(u);
                if typed.trim().is_empty() { "Attachments".to_owned() } else { typed }
            }
            ItemBody::MeshReceived(r) => r.message.text.clone(),
            ItemBody::ToolCall(c) if c.source == Some(yaac_protocol::ToolCallSource::UserShell) => format!("!{}", c.title),
            _ => continue,
        };
        let at = item.started_at.as_ref().or(item.completed_at.as_ref()).and_then(crate::time::secs);
        out.push(Entry { item: item.id.clone(), index: *index, title: title_of(&text), at });
    }
    out
}

/// One marker on the rail. Only prompts participate in previous / next message navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker<'a> {
    pub item: &'a ItemId,
    pub title: &'a str,
    pub at: Option<i64>,
    pub prompt: Option<usize>,
}

/// Merge completed boundaries into the rail without altering the full prompt index. The
/// boundary is local to loaded items and follows its preceding loaded prompt (or precedes
/// its next loaded prompt). Use its timestamp if the page has no indexed prompt.
pub fn markers<'a>(transcript: &'a Transcript, prompts: &'a [Entry], blocks: &[Block]) -> Vec<Marker<'a>> {
    let index = transcript.prompts.as_deref();
    let local = |(i, p): (usize, &'a Entry)| Marker { item: &p.item, title: &p.title, at: p.at, prompt: Some(i) };
    let indexed = |(i, p): (usize, &'a TimelinePrompt)| Marker {
        item: &p.item_id, title: &p.title, at: p.at.as_ref().and_then(crate::time::secs), prompt: Some(i),
    };
    let rail: Vec<_> = match index {
        Some(index) => index.iter().enumerate().map(indexed).collect(),
        None => prompts.iter().enumerate().map(local).collect(),
    };
    let boundaries = blocks.iter().filter_map(|block| {
        let Block::Compaction { index, .. } = block else { return None };
        let item = transcript.items().get(*index)?;
        let (title, at, complete) = crate::activity::compaction(item)?;
        complete.then_some((*index, Marker { item: &item.id, title, at, prompt: None }))
    }).collect::<Vec<_>>();
    if boundaries.is_empty() {
        return rail;
    }
    let order: std::collections::BTreeMap<_, _> = rail.iter().enumerate().map(|(i, p)| (p.item, i)).collect();
    let mut after = Vec::with_capacity(rail.len() + boundaries.len());
    let mut next = 0;
    for (index, boundary) in boundaries {
        let split = prompts.partition_point(|p| p.index < index);
        let insert = prompts[..split].iter().rev().find_map(|p| order.get(&p.item).map(|i| i + 1))
            .or_else(|| prompts[split..].iter().find_map(|p| order.get(&p.item).copied()))
            .or_else(|| boundary.at.and_then(|at| rail.iter().position(|p| p.at.is_some_and(|p_at| p_at > at))))
            .unwrap_or(rail.len()).max(next);
        after.extend_from_slice(&rail[next..insert]);
        after.push(boundary);
        next = insert;
    }
    after.extend_from_slice(&rail[next..]);
    after
}

/// One dash: the prompts `first..=last` (one, unless the column is too short for all).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dash {
    /// The first prompt it stands for.
    pub first: usize,
    /// The last.
    pub last: usize,
    /// Its centre, from the top of the column.
    pub y: f32,
}

/// Where the dashes go.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// The dashes, top to bottom.
    pub dashes: Vec<Dash>,
    /// The distance between two dashes.
    pub pitch: f32,
}

/// Lay out `n` prompts in a column `height` tall: evenly spaced at [`PITCH`], closer together
/// when they do not fit, and — below [`MIN_PITCH`] — neighbours merged so each dash stands for
/// an equal share. The dashes sit centred in the column. Fewer than [`MIN_ENTRIES`]: none.
pub fn layout(n: usize, height: f32) -> Layout {
    layout_with_minimum(n, height, MIN_ENTRIES)
}

pub fn marker_layout(markers: &[Marker<'_>], height: f32) -> Layout {
    let minimum = if markers.iter().any(|marker| marker.prompt.is_none()) { 1 } else { MIN_ENTRIES };
    layout_with_minimum(markers.len(), height, minimum)
}

fn layout_with_minimum(n: usize, height: f32, minimum: usize) -> Layout {
    if n < minimum || height <= 0.0 {
        return Layout::default();
    }
    #[allow(clippy::cast_precision_loss, reason = "counts of prompts are far below 2^24")]
    let fit = height / n as f32;
    let (m, pitch) = if fit >= MIN_PITCH {
        (n, fit.min(PITCH))
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a positive height in points")]
        let m = ((height / MIN_PITCH).floor() as usize).max(1);
        (m, MIN_PITCH)
    };
    #[allow(clippy::cast_precision_loss, reason = "a few hundred dashes")]
    let top = (height - pitch * (m - 1) as f32) / 2.0;
    let dashes = (0..m)
        .map(|i| {
            let first = i * n / m;
            let last = ((i + 1) * n / m).max(first + 1) - 1;
            #[allow(clippy::cast_precision_loss, reason = "a few hundred dashes")]
            let y = top + pitch * i as f32;
            Dash { first, last, y }
        })
        .collect();
    Layout { dashes, pitch }
}

pub const LABEL: &str = "Message timeline";
pub const GROUP_TITLE: &str = "Prompts";
pub const MIXED_GROUP_TITLE: &str = "Timeline";
pub const JUMP_BAND: f32 = crate::design::control::HEIGHT_SMALL + crate::design::space::M;
pub const JUMP_LATEST: &str = "Latest messages";
pub const JUMP_BOTTOM: &str = "Jump to bottom";
pub const JUMP_ONE: &str = "1 new message";
pub const JUMP_NEW_SUFFIX: &str = " new messages";
pub const JUMP_INSET: f32 = crate::design::space::M - crate::design::space::S;
pub const COLUMN: f32 = crate::design::row::ICON_HIT;
pub const END_INSET: f32 = crate::design::row::ACTIVITY;
pub const DASH: f32 = 7.0;
pub const DASH_LIT: f32 = 12.0;
pub const BOUNDARY_WIDTH: f32 = 5.0;
pub const BOUNDARY_HEIGHT: f32 = 3.0;

pub const MARK_LEFT: f32 = crate::design::space::S;
pub const MARK_GAP: f32 = crate::design::space::XS;
pub const MARK_STROKE: f32 = crate::design::space::HAIR * 1.5;
pub const MUTED_DASH: f32 = 0.55;
pub const MUTED_BOUNDARY: f32 = 0.45;

pub fn boundary_x(has_prompt: bool) -> f32 {
    MARK_LEFT + if has_prompt { DASH_LIT + MARK_GAP } else { 0.0 }
}

pub fn group_title(markers: &[Marker<'_>]) -> &'static str {
    if markers.iter().any(|entry| entry.prompt.is_none()) { MIXED_GROUP_TITLE } else { GROUP_TITLE }
}

pub fn card_detail(stamp: Option<&str>, more: usize) -> String {
    let mut detail = stamp.unwrap_or_default().to_owned();
    if more > 0 {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(&format!("and {more} more"));
    }
    detail
}

/// A focusable pointer cell contains one or more adjacent dashes.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub dashes: Range<usize>,
    pub prompts: Range<usize>,
    pub top: f32,
}

pub fn cells(layout: &Layout, height: f32) -> Vec<Cell> {
    let len = layout.dashes.len();
    if len == 0 || height < COLUMN {
        return Vec::new();
    }
    let span = layout.dashes[len - 1].y - layout.dashes[0].y;
    let count = ((span / COLUMN).floor() as usize + 1).min((height / COLUMN).floor() as usize);
    let top = (height - count as f32 * COLUMN) / 2.0;
    let mut first = 0;
    (0..count).filter_map(|cell| {
        let start = top + cell as f32 * COLUMN;
        let end = if cell + 1 == count { len } else { layout.dashes.partition_point(|dash| dash.y < start + COLUMN) };
        if first == end {
            return None;
        }
        let cell = Cell {
            dashes: first..end,
            prompts: layout.dashes[first].first..layout.dashes[end - 1].last + 1,
            top: start,
        };
        first = end;
        Some(cell)
    }).collect()
}

/// The prompts in view: prompt `k` covers the transcript from its top (`tops[k]`) to the next
/// prompt's top; those overlapping `view_top..view_bottom` are in view.
pub fn visible(tops: &[f32], view_top: f32, view_bottom: f32) -> Range<usize> {
    if tops.is_empty() {
        return 0..0;
    }
    let first = tops.iter().rposition(|&t| t <= view_top).unwrap_or(0);
    let end = tops.iter().rposition(|&t| t < view_bottom).map_or(first + 1, |l| l + 1).max(first + 1);
    first..end
}

/// Whether a dash stands for a prompt in view.
pub fn lit(d: &Dash, in_view: &Range<usize>) -> bool {
    d.first < in_view.end && in_view.start <= d.last
}

/// The dash under a pointer `y` points below the column's top, if any: the nearest one within
/// half a pitch (at least 4 points, so a dense column is still easy to hit).
pub fn dash_at(l: &Layout, y: f32) -> Option<usize> {
    let reach = (l.pitch / 2.0).max(4.0);
    l.dashes
        .iter()
        .enumerate()
        .map(|(i, d)| (i, (d.y - y).abs()))
        .filter(|(_, dist)| *dist <= reach)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Where the view scrolls to show a prompt whose top is at `top`.
pub fn scroll_target(top: f32) -> f32 {
    (top - MARGIN).max(0.0)
}

/// The prompt "Go to previous message" goes to: the start of the prompt the view is in, or —
/// when the view is already at its start — the one before.
pub fn prev(tops: &[f32], view_top: f32) -> Option<usize> {
    tops.iter().rposition(|&t| scroll_target(t) < view_top - 1.0)
}

/// The prompt "Go to next message" goes to: the first one below the view's top.
pub fn next(tops: &[f32], view_top: f32) -> Option<usize> {
    tops.iter().position(|&t| scroll_target(t) > view_top + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build::{agent, done, message, received, user};
    use yaac_protocol::{Address, InputPart, MeshMessageKind, MeshPeer, TargetId, TextRole, ThreadId, UserMessageItem};

    #[test]
    fn completed_boundaries_join_the_rail_without_changing_prompt_ordinals() {
        use crate::demo::build::notice;
        use yaac_protocol::{ItemStatus, NoticeKind};
        let mut transcript = Transcript::new();
        let mut running = done("in-progress", "second", notice(NoticeKind::Compaction, "Compacting context…", None));
        running.status = ItemStatus::InProgress;
        transcript.replace_all(vec![
            done("first", "first", user("First question", &[], &[])),
            done("between", "first", notice(NoticeKind::Compaction, "Context compacted", None)),
            done("second", "second", user("Second question", &[], &[])),
            running,
            done("mid-turn", "second", notice(NoticeKind::Compaction, "Context compacted", None)),
        ], 1);
        let blocks = vec![Block::User { index: 0 }, Block::Compaction { index: 1, summary: None },
            Block::User { index: 2 }, Block::Compaction { index: 3, summary: None }, Block::Compaction { index: 4, summary: None }];
        let prompts = entries(&transcript, &blocks);
        let ids = |markers: Vec<Marker<'_>>| markers.into_iter().map(|marker| (marker.item.as_str().to_owned(), marker.prompt)).collect::<Vec<_>>();
        let expected = [("first", Some(0)), ("between", None), ("second", Some(1)), ("mid-turn", None)];
        assert_eq!(ids(markers(&transcript, &prompts, &blocks)), expected.map(|(id, n)| (id.to_owned(), n)));
        transcript.prompts = Some(["earlier", "first", "second", "later"].into_iter().map(|id| TimelinePrompt {
            item_id: id.into(), title: id.into(), at: None,
        }).collect());
        let expected = [("earlier", Some(0)), ("first", Some(1)), ("between", None), ("second", Some(2)), ("mid-turn", None), ("later", Some(3))];
        assert_eq!(ids(markers(&transcript, &prompts, &blocks)), expected.map(|(id, n)| (id.to_owned(), n)));
        assert_eq!(prompts.len(), 2);
    }

    #[test]
    fn one_dash_per_prompt_evenly_spaced_and_centred() {
        let l = layout(5, 100.0);
        assert_eq!(l.dashes.len(), 5);
        assert!((l.pitch - PITCH).abs() < f32::EPSILON);
        let ys: Vec<f32> = l.dashes.iter().map(|d| d.y).collect();
        assert_eq!(ys, [34.0, 42.0, 50.0, 58.0, 66.0]);
        assert!(l.dashes.iter().enumerate().all(|(i, d)| d.first == i && d.last == i));
        assert!(layout(1, 100.0).dashes.is_empty(), "hidden below two prompts");
        assert!(layout(0, 100.0).dashes.is_empty());
    }

    #[test]
    fn pointer_cells_are_disjoint_and_cover_every_prompt() {
        for n in [2, 31, 33, 72, 5015] {
            for height in [64., 100., 210., 470.] {
                let geometry = layout(n, height);
                let cells = cells(&geometry, height);
                assert_eq!(cells.first().unwrap().prompts.start, 0);
                assert_eq!(cells.last().unwrap().prompts.end, n);
                assert!(cells.windows(2).all(|c| c[0].top + COLUMN <= c[1].top && c[0].prompts.end == c[1].prompts.start));
            }
        }
    }

    #[test]
    fn a_dense_thread_compresses_then_merges() {
        // 60 prompts in 300 points: closer together, still one each.
        let l = layout(60, 300.0);
        assert_eq!(l.dashes.len(), 60);
        assert!((l.pitch - 5.0).abs() < 1e-4);
        assert!(l.dashes.last().unwrap().y <= 300.0);
        // 5000 prompts: 100 dashes, each an equal share, covering every prompt once.
        let l = layout(5000, 300.0);
        assert_eq!(l.dashes.len(), 100);
        assert_eq!(l.dashes[0].first, 0);
        assert_eq!(l.dashes.last().unwrap().last, 4999);
        for w in l.dashes.windows(2) {
            assert_eq!(w[0].last + 1, w[1].first);
        }
        assert!(l.dashes.iter().all(|d| d.last - d.first + 1 == 50));
        // Uneven shares still cover everything.
        let l = layout(101, 30.0);
        assert_eq!(l.dashes.len(), 10);
        assert_eq!(l.dashes.last().unwrap().last, 100);
    }

    #[test]
    fn what_is_in_view_is_highlighted() {
        let tops = [0.0, 400.0, 900.0, 1000.0, 2000.0];
        assert_eq!(visible(&tops, 0.0, 300.0), 0..1);
        assert_eq!(visible(&tops, 450.0, 950.0), 1..3);
        assert_eq!(visible(&tops, 950.0, 1500.0), 2..4);
        assert_eq!(visible(&tops, 2500.0, 3000.0), 4..5);
        assert_eq!(visible(&[], 0.0, 100.0), 0..0);
        let l = layout(5, 100.0);
        let lit_now: Vec<bool> = l.dashes.iter().map(|d| lit(d, &(1..3))).collect();
        assert_eq!(lit_now, [false, true, true, false, false]);
        // A merged dash is lit when any of its prompts is in view.
        let l = layout(5000, 300.0);
        assert!(lit(&l.dashes[1], &(99..100)));
        assert!(!lit(&l.dashes[1], &(100..101)));
    }

    #[test]
    fn the_pointer_finds_the_nearest_dash() {
        let l = layout(5, 100.0);
        assert_eq!(dash_at(&l, 42.0), Some(1));
        assert_eq!(dash_at(&l, 45.5), Some(1));
        assert_eq!(dash_at(&l, 46.5), Some(2));
        assert_eq!(dash_at(&l, 10.0), None);
        assert_eq!(dash_at(&l, 80.0), None);
        let dense = layout(60, 120.0);
        assert!(dense.pitch < 8.0);
        assert!(dash_at(&dense, dense.dashes[30].y + 1.0) == Some(30));
    }

    #[test]
    fn previous_and_next_message() {
        let tops = [12.0, 400.0, 900.0];
        // Reading inside the second prompt: back goes to its start, then to the first.
        assert_eq!(prev(&tops, 500.0), Some(1));
        assert_eq!(prev(&tops, 400.0 - MARGIN), Some(0));
        assert_eq!(prev(&tops, 0.0), None);
        assert_eq!(next(&tops, 0.0), Some(1));
        assert_eq!(next(&tops, 400.0 - MARGIN), Some(2));
        assert_eq!(next(&tops, 900.0 - MARGIN), None);
    }

    #[test]
    fn prompts_are_the_users_messages_and_a_spawned_threads_task() {
        let mut t = Transcript::new();
        let a = Address::new(&TargetId::new("local"), &ThreadId::new("o"));
        let b = Address::new(&TargetId::new("local"), &ThreadId::new("w"));
        let peer = MeshPeer { address: a.clone(), title: None, provider: None, model: None, target_name: None, reachable: None };
        let long = "x".repeat(200);
        let items = vec![
            done("task", "t0", received(message("m", &a, &b, MeshMessageKind::Message, "Migrate users.\nThen report.", crate::time::timestamp(5)), peer)),
            done("u1", "t1", user("## Why does decode() drop\nthe last frame?", &[], &[])),
            done("a1", "t1", agent("Because.")),
            done("ctx", "t2", yaac_protocol::ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::text_as("reminder", TextRole::Context, None)], op_id: None, sent_from: None })),
            done("u2", "t3", user(&long, &[], &[])),
        ];
        t.replace_all(items, 1);
        let blocks = vec![
            Block::Task { index: 0 },
            Block::User { index: 1 },
            Block::Prose { index: 2 },
            Block::User { index: 3 },
            Block::User { index: 4 },
        ];
        let e = entries(&t, &blocks);
        let titles: Vec<&str> = e.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles[..2], ["Migrate users.", "Why does decode() drop"]);
        assert_eq!(e.len(), 3, "a context-only message is not a prompt");
        assert_eq!(e[2].title.chars().count(), TITLE_CHARS);
        assert!(e[2].title.ends_with('…'));
        assert_eq!(e[1].index, 1);
    }
}
