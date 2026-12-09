//! The timeline at the transcript's left edge (D153): one short dash per prompt, evenly
//! spaced, the dashes of what is in view highlighted, so the column reads as a map of where
//! the view is in the conversation. Hovering a dash names its prompt; clicking it scrolls
//! there.
//!
//! Pure: the window measures where each prompt is and where the view is, and asks this module
//! which dashes to draw, which to highlight, and which prompt a pointer or a key goes to.

use std::ops::Range;

use hird_protocol::{ItemBody, ItemId, TimelinePrompt};

use crate::activity::Block;
use crate::transcript::Transcript;

/// Spacing between dashes when there is room.
pub const PITCH: f32 = 8.0;
/// Legacy Android pitch, pending adoption of the windowed rail.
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
            ItemBody::ToolCall(c) if c.source == Some(hird_protocol::ToolCallSource::UserShell) => format!("!{}", c.title),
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

/// Logical points in the rail, measured from its upper left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub const WINDOW_PITCH: f32 = 12.0;
pub const MORE: &str = "+";
pub const SCROLL_LABEL: &str = "Scroll message timeline";
pub const EARLIER_PROMPTS: [&str; 2] = ["earlier prompt", "earlier prompts"];
pub const LATER_PROMPTS: [&str; 2] = ["later prompt", "later prompts"];
pub const EARLIER_MARKS: [&str; 2] = ["earlier mark", "earlier marks"];
pub const LATER_MARKS: [&str; 2] = ["later mark", "later marks"];
const SCROLL_GUTTER: f32 = 9.0;
const SCROLL_REST: f32 = 2.0;
const SCROLL_ACTIVE: f32 = 4.0;

/// The transcript viewport. Ordinals refer to prompts, without compaction boundaries.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub prompts: Range<usize>,
    pub at_start: bool,
    pub at_end: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub bounds: Rect,
    pub label: String,
    pub start: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollbar {
    pub track: Rect,
    pub thumb: Rect,
    pub active_thumb: Rect,
    last_start: usize,
}

impl Scrollbar {
    /// Map the top of the dragged thumb to a window start.
    pub fn start_at(self, top: f32) -> usize {
        let travel = self.track.height - self.thumb.height;
        if travel <= 0.0 {
            return 0;
        }
        let fraction = ((top - self.track.y) / travel).clamp(0.0, 1.0);
        (fraction * self.last_start as f32).round() as usize
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rail {
    /// Indices in the complete, mixed list of prompt and boundary markers.
    pub window: Range<usize>,
    pub layout: Layout,
    pub highlighted: Range<usize>,
    pub cells: Vec<Cell>,
    pub earlier: Option<Page>,
    pub later: Option<Page>,
    pub scrollbar: Option<Scrollbar>,
    pub marks: Rect,
}

/// Keeps manual rail browsing until a transcript navigation explicitly resumes following.
/// While following, keep the previous window when it still contains the viewport.
#[derive(Debug, Default)]
pub struct Window {
    start: usize,
    initialized: bool,
    browsing: bool,
}

impl Window {
    pub fn browse(&mut self, start: usize) {
        self.start = start;
        self.browsing = true;
    }

    /// Returns whether manual browsing was active.
    pub fn follow(&mut self) -> bool {
        std::mem::take(&mut self.browsing)
    }

    /// Scroll in logical points. A nonzero discrete wheel event always steps at least one mark.
    pub fn wheel(&mut self, rail: &Rail, points: f32) -> bool {
        let Some(scrollbar) = rail.scrollbar else { return false };
        if points == 0.0 {
            return false;
        }
        let step = (points.abs() / WINDOW_PITCH).round().max(1.0) as usize;
        let start = if points > 0.0 { rail.window.start.saturating_add(step) }
            else { rail.window.start.saturating_sub(step) }.min(scrollbar.last_start);
        if start == rail.window.start {
            return false;
        }
        self.browse(start);
        true
    }

    /// Arrow / Home / End navigation through the rail brings an offscreen cursor into it.
    pub fn reveal(&mut self, rail: &Rail, marker: usize) {
        if !rail.window.contains(&marker) {
            self.browse(self.start.min(marker).max((marker + 1).saturating_sub(rail.window.len())));
        }
    }

    pub fn describe(&mut self, markers: &[Marker<'_>], height: f32, view: &View) -> Rail {
        let count = markers.len();
        if height <= 0.0 || count == 0 || (count < MIN_ENTRIES && markers[0].prompt.is_some()) {
            return Rail::default();
        }
        let initial = !std::mem::replace(&mut self.initialized, true);
        let overflow = count as f32 * WINDOW_PITCH > height;
        // Leave room for both page buttons throughout browsing, so the capacity stays
        // constant when only one button remains at either end.
        let band = if overflow { COLUMN.min(height / 3.0) } else { 0.0 };
        let dash_height = height - 2.0 * band;
        let capacity = ((dash_height / WINDOW_PITCH).floor() as usize).clamp(1, count);
        let last_start = count - capacity;
        self.start = self.start.min(last_start);
        let in_view = |marker: &Marker<'_>| marker.prompt.is_some_and(|i| view.prompts.contains(&i));
        let highlighted = markers.iter().position(in_view)
            .zip(markers.iter().rposition(in_view)).map_or(0..0, |(first, last)| first..last + 1);
        if !self.browsing {
            let preferred = if view.at_end {
                last_start
            } else if view.at_start {
                0
            } else if initial && !highlighted.is_empty() {
                highlighted.start.saturating_sub(capacity.saturating_sub(highlighted.len()) / 2)
            } else {
                self.start
            };
            self.start = if highlighted.is_empty() {
                preferred.min(last_start)
            } else {
                // Compaction marks can extend past the first or last visible prompt. The
                // transcript edge is a preference within the starts that keep prompts visible.
                let high = highlighted.start.min(last_start);
                let low = highlighted.end.saturating_sub(capacity).min(high);
                preferred.clamp(low, high)
            };
        }
        let window = self.start..self.start + capacity;
        let top = (height - WINDOW_PITCH * (capacity - 1) as f32) / 2.0;
        let layout = Layout {
            dashes: window.clone().enumerate().map(|(i, marker)| Dash {
                first: marker, last: marker, y: top + WINDOW_PITCH * i as f32,
            }).collect(),
            pitch: WINDOW_PITCH,
        };
        let mark_width = if last_start > 0 { COLUMN - SCROLL_GUTTER } else { COLUMN };
        let mut cells = cells_with_band(&layout, band, dash_height, mark_width.min(dash_height));
        // The first and last marks can be a few points outside the centred cells when
        // the available height does not divide evenly into hit targets.
        if let Some(first) = cells.first_mut() {
            let start = (top - WINDOW_PITCH / 2.0).max(band).min(first.top);
            first.height += first.top - start;
            first.top = start;
        }
        if let Some(last) = cells.last_mut() {
            let end = (height - top + WINDOW_PITCH / 2.0).min(height - band);
            last.height = last.height.max(end - last.top);
        }
        let page = |hidden: &[Marker<'_>], y, prompt_labels: [&str; 2], mark_labels: [&str; 2], start| {
            if hidden.is_empty() {
                return None;
            }
            let first_prompt = hidden.iter().find_map(|marker| marker.prompt);
            let last_prompt = hidden.iter().rev().find_map(|marker| marker.prompt);
            let (count, labels) = first_prompt.zip(last_prompt).map_or((hidden.len(), mark_labels),
                |(first, last)| (last - first + 1, prompt_labels));
            Some(Page { bounds: Rect { x: 0.0, y, width: mark_width, height: band },
                label: format!("{count} {}", labels[if count == 1 { 0 } else { 1 }]), start })
        };
        let earlier = page(&markers[..window.start], 0.0, EARLIER_PROMPTS, EARLIER_MARKS, window.start.saturating_sub(capacity));
        let later = page(&markers[window.end..], height - band, LATER_PROMPTS, LATER_MARKS, window.end.min(last_start));
        let scrollbar = (last_start > 0).then(|| {
            let track = Rect { x: mark_width, y: 0.0, width: SCROLL_GUTTER, height };
            let length = (height * capacity as f32 / count as f32)
                .clamp(crate::design::scroll::THUMB_MIN.min(height / 2.0), height);
            let y = (height - length) * (window.start as f32 / last_start as f32);
            let thumb = |width| Rect { x: track.x + (track.width - width) / 2.0, y, width, height: length };
            Scrollbar { track, thumb: thumb(SCROLL_REST), active_thumb: thumb(SCROLL_ACTIVE), last_start }
        });
        let marks = Rect { x: 0.0, y: band, width: mark_width, height: dash_height };
        Rail { window, layout, highlighted, cells, earlier, later, scrollbar, marks }
    }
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

/// Legacy Android geometry, pending adoption of the windowed rail. Lay out `n` prompts in a column `height` tall: evenly spaced at [`PITCH`], closer together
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
    pub height: f32,
}

pub fn cells(layout: &Layout, height: f32) -> Vec<Cell> {
    cells_with_band(layout, 0.0, height, COLUMN)
}

fn cells_with_band(layout: &Layout, band: f32, height: f32, size: f32) -> Vec<Cell> {
    let len = layout.dashes.len();
    if len == 0 || size <= 0.0 || height < size {
        return Vec::new();
    }
    let span = layout.dashes[len - 1].y - layout.dashes[0].y;
    let count = ((span / size).floor() as usize + 1).min((height / size).floor() as usize);
    let top = band + (height - count as f32 * size) / 2.0;
    let mut first = 0;
    (0..count).filter_map(|cell| {
        let start = top + cell as f32 * size;
        let end = if cell + 1 == count { len } else { layout.dashes.partition_point(|dash| dash.y < start + size) };
        if first == end {
            return None;
        }
        let cell = Cell {
            dashes: first..end,
            prompts: layout.dashes[first].first..layout.dashes[end - 1].last + 1,
            top: start,
            height: size,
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
    use hird_protocol::{Address, InputPart, MeshMessageKind, MeshPeer, TargetId, TextRole, ThreadId, UserMessageItem};

    fn rail_with(count: usize, test: impl FnOnce(&[Marker<'_>])) {
        let ids: Vec<_> = (0..count).map(|i| ItemId::new(format!("prompt-{i}"))).collect();
        let markers: Vec<_> = ids.iter().enumerate().map(|(i, item)| Marker {
            item, title: "", at: None, prompt: Some(i),
        }).collect();
        test(&markers);
    }

    fn rail_view(first: usize, end: usize) -> View {
        View { prompts: first..end, at_start: false, at_end: false }
    }

    #[test]
    fn a_short_rail_shows_every_prompt_without_paging() {
        rail_with(5, |markers| {
            let rail = Window::default().describe(markers, 100.0, &rail_view(2, 4));
            assert_eq!(rail.window, 0..5);
            assert_eq!(rail.highlighted, 2..4);
            assert!(rail.earlier.is_none() && rail.later.is_none() && rail.scrollbar.is_none());
            assert!(rail.layout.dashes.iter().enumerate().all(|(i, d)| d.first == i && d.last == i));
        });
    }

    #[test]
    fn a_long_rail_at_the_bottom_only_offers_earlier_prompts() {
        rail_with(100, |markers| {
            let view = View { at_end: true, ..rail_view(97, 100) };
            let rail = Window::default().describe(markers, 304.0, &view);
            assert_eq!(rail.window, 80..100);
            assert_eq!(rail.earlier.unwrap().label, "80 earlier prompts");
            assert!(rail.later.is_none());
            let bar = rail.scrollbar.unwrap();
            assert_eq!(bar.thumb.y + bar.thumb.height, bar.track.height);
        });
    }

    #[test]
    fn a_long_rail_in_the_middle_offers_earlier_and_later_prompts() {
        rail_with(100, |markers| {
            let rail = Window::default().describe(markers, 304.0, &rail_view(49, 51));
            assert_eq!(rail.window, 40..60);
            assert_eq!(rail.earlier.unwrap().label, "40 earlier prompts");
            assert_eq!(rail.later.unwrap().label, "40 later prompts");
            let bar = rail.scrollbar.unwrap();
            assert_eq!(bar.start_at(bar.thumb.y), 40);
            assert_eq!(bar.start_at(-10.0), 0);
            assert_eq!(bar.start_at(400.0), 80);
        });
    }

    #[test]
    fn a_long_rail_at_the_top_only_offers_later_prompts() {
        rail_with(100, |markers| {
            let view = View { at_start: true, ..rail_view(0, 3) };
            let rail = Window::default().describe(markers, 304.0, &view);
            assert_eq!(rail.window, 0..20);
            assert!(rail.earlier.is_none());
            assert_eq!(rail.later.unwrap().label, "80 later prompts");
            assert_eq!(rail.scrollbar.unwrap().thumb.y, 0.0);
        });
    }

    #[test]
    fn paging_moves_the_window_and_a_transcript_scroll_resumes_following() {
        rail_with(100, |markers| {
            let mut window = Window::default();
            let view = View { at_end: true, ..rail_view(97, 100) };
            let rail = window.describe(markers, 304.0, &view);
            window.browse(rail.earlier.unwrap().start);
            let rail = window.describe(markers, 304.0, &view);
            assert_eq!(rail.window, 60..80);
            assert_eq!(rail.highlighted, 97..100);
            assert_eq!(rail.later.unwrap().start, 80);
            assert!(window.follow());
            let rail = window.describe(markers, 304.0, &rail_view(46, 50));
            assert_eq!(rail.window, 46..66);
            let rail = window.describe(markers, 304.0, &rail_view(49, 52));
            assert_eq!(rail.window, 46..66, "following leaves a window that still fits in place");
        });
    }

    #[test]
    fn a_resize_keeps_the_last_prompt_visible_before_trailing_compactions() {
        rail_with(104, |markers| {
            let mut markers = markers.to_vec();
            for marker in &mut markers[100..] {
                marker.prompt = None;
            }
            let mut window = Window::default();
            let view = View { at_end: true, ..rail_view(99, 100) };
            assert_eq!(window.describe(&markers, 304.0, &view).window, 84..104);
            let rail = window.describe(&markers, 100.0, &view);
            assert_eq!(rail.highlighted, 99..100);
            assert_eq!(rail.window, 99..102);
        });
    }

    #[test]
    fn appended_output_does_not_reset_manual_browsing() {
        rail_with(101, |markers| {
            let mut window = Window::default();
            let view = View { at_end: true, ..rail_view(99, 100) };
            let rail = window.describe(&markers[..100], 304.0, &view);
            window.browse(rail.earlier.unwrap().start);
            let live_view = View { at_end: true, ..rail_view(100, 101) };
            assert_eq!(window.describe(markers, 304.0, &live_view).window, 60..80);
            assert!(window.follow());
            assert_eq!(window.describe(markers, 304.0, &live_view).window, 81..101);
        });
    }

    #[test]
    fn a_resize_changes_the_window_at_fixed_pitch() {
        rail_with(100, |markers| {
            let mut window = Window::default();
            let view = View { at_end: true, ..rail_view(97, 100) };
            let rail = window.describe(markers, 304.0, &view);
            let taller = window.describe(markers, 424.0, &view);
            assert_eq!(taller.window, 70..100);
            assert_eq!(taller.layout.dashes.len(), rail.layout.dashes.len() + 10);
            assert_eq!(taller.layout.dashes[1].y - taller.layout.dashes[0].y, WINDOW_PITCH);
            assert!(taller.later.is_none());
            for height in [40.0, 70.0, 316.0, 424.0] {
                let rail = window.describe(markers, height, &view);
                for cell in &rail.cells {
                    assert!(rail.layout.dashes[cell.dashes.clone()].iter()
                        .all(|dash| (cell.top..=cell.top + cell.height).contains(&dash.y)));
                }
            }
        });
    }

    #[test]
    fn completed_boundaries_join_the_rail_without_changing_prompt_ordinals() {
        use crate::demo::build::notice;
        use hird_protocol::{ItemStatus, NoticeKind};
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
            done("ctx", "t2", hird_protocol::ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::text_as("reminder", TextRole::Context, None)], op_id: None, sent_from: None })),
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
