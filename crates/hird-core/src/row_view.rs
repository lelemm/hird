//! What a renderer paints for a sidebar thread row, a Related-agents row and a sidebar group
//! header — decided once, here, so every renderer paints the same thing (egui from these
//! structs, Android from their JSON).
//!
//! A row's meta line is an ordered list of typed [`MetaItem`]s, each with its drop priority:
//! while the line does not fit, the item with the lowest `drop` leaves first (whole items only;
//! `None` never leaves); after the last droppable item has gone, the branch — the one
//! free-text item — ellipsizes, never below [`BRANCH_MIN_CHARS`] characters and `…`; below
//! that it leaves too, glyph and all (a glyph is never drawn with no text after it). Zero
//! counts are never listed. [`fit`] does all of this from the renderer's widths.

use serde::Serialize;

use crate::agents::{AgentRow, Flow};
use crate::attention::{Mark, ThreadDisplay};
use crate::key::ThreadKey;
use crate::pr::{BadgeHint, PrBadge};
use crate::sidebar::{Line2, RowRight, Section, SectionKind, ThreadRow};
use crate::state::AppState;

/// The leading mark: the thread's state, drawn in the slot (a glyph, or the spinner).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeadMark {
    /// `running`, `needs you`, `done`… (`""` for idle: nothing is drawn).
    pub word: &'static str,
    /// The mark itself, for its glyph and colour.
    #[serde(serialize_with = "mark_name")]
    pub mark: Mark,
    /// Running in fast or ultrafast mode: the quicker spinner in its colour (D125).
    pub fast: bool,
    pub ultrafast: bool,
}

fn mark_name<S: serde::Serializer>(m: &Mark, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(mark_id(*m))
}

/// A mark's stable name: `running`, `needsYou`, `paused`, `waiting`, `background`, `done`,
/// `failed`, `idle`, `offline`, `off`.
pub fn mark_id(m: Mark) -> &'static str {
    match m {
        Mark::Running => "running",
        Mark::NeedsYou => "needsYou",
        Mark::Paused => "paused",
        Mark::Waiting => "waiting",
        Mark::Background => "background",
        Mark::Done => "done",
        Mark::Failed => "failed",
        Mark::Idle => "idle",
        Mark::Offline => "offline",
        Mark::Off => "off",
    }
}

impl LeadMark {
    fn of(d: &ThreadDisplay) -> Self {
        Self { word: d.mark.word(), mark: d.mark, fast: d.fast, ultrafast: d.ultrafast }
    }
}

/// The state word at the end of a dock row's first line. Secondary text, except the
/// attention states — `needs you` and `failed` — which take their mark's colour: the word *is*
/// the state there (the header's state line follows the same rule).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateWord {
    pub text: String,
    /// The mark whose colour the word takes; `None`: secondary.
    #[serde(serialize_with = "opt_mark_name")]
    pub tone: Option<Mark>,
}

fn opt_mark_name<S: serde::Serializer>(m: &Option<Mark>, s: S) -> Result<S::Ok, S::Error> {
    match m {
        Some(m) => s.serialize_str(mark_id(*m)),
        None => s.serialize_none(),
    }
}

impl StateWord {
    fn of(m: Mark) -> Option<Self> {
        let text = m.word();
        (!text.is_empty()).then(|| Self { text: text.to_owned(), tone: matches!(m, Mark::NeedsYou | Mark::Failed).then_some(m) })
    }
}

/// One part of a git summary, with its sign: `+1`, `~6`, `-1`, `↑2`, `↓1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitPart {
    /// `added`, `modified`, `deleted` (in their git colours), `ahead`, `behind` (secondary).
    pub kind: &'static str,
    pub text: String,
}

/// The git summary of a line, in its written order; zero counts are left out.
pub fn git_parts(l: &Line2) -> Vec<GitPart> {
    [("added", l.added, "+"), ("modified", l.modified, "~"), ("deleted", l.deleted, "-"), ("ahead", l.ahead, "↑"), ("behind", l.behind, "↓")]
        .into_iter()
        .filter(|(_, n, _)| *n > 0)
        .map(|(kind, n, sign)| GitPart { kind, text: format!("{sign}{n}") })
        .collect()
}

/// A pull request on a row: a bare, bold, focusable link (`#33290`), its state after it when
/// it is not simply open, and `+2` when the branch has more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrItem {
    pub number: u64,
    /// The link's text: `#33290`.
    pub text: String,
    /// `draft`, `merged`, `closed`; `None` for an open one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
    /// `checks failing`, `checks running`; `None` when passing or unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<&'static str>,
    /// The branch's other pull requests (`+2`).
    pub more: usize,
    /// Usable here (the forge CLI is there and signed in); otherwise the reason is its tooltip.
    pub enabled: bool,
}

impl PrItem {
    /// From a badge with a primary pull request.
    pub fn of(b: &PrBadge) -> Option<Self> {
        let p = b.primary.as_ref()?;
        let state = match b.hint {
            Some(BadgeHint::Draft) => Some("draft"),
            Some(BadgeHint::Merged) => Some("merged"),
            Some(BadgeHint::Closed) => Some("closed"),
            None => None,
        };
        let checks = match b.checks {
            Some(hird_protocol::ChecksState::Failing) => Some("checks failing"),
            Some(hird_protocol::ChecksState::Pending) => Some("checks running"),
            _ => None,
        };
        Some(Self { number: p.number, text: format!("#{}", p.number), state, checks, more: b.others.len(), enabled: b.enabled })
    }

    /// The words after the link: `merged`, `draft · checks running`, `+1`.
    pub fn tail(&self) -> String {
        let more = (self.more > 0).then(|| format!("+{}", self.more));
        [self.state.map(str::to_owned), self.checks.map(str::to_owned), more].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// The fewest characters of a branch shown before its `…`.
pub const BRANCH_MIN_CHARS: usize = 6;

/// What a meta item is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum MetaKind {
    /// The provider's glyph (from its kind; an unknown kind's fallback from its name).
    Provider { kind: Option<String>, name: Option<String> },
    /// The branch glyph and the branch; the one item that ellipsizes.
    Branch { name: String },
    Location { name: String },
    /// The git summary, its parts in their git colours.
    Git { parts: Vec<GitPart> },
    /// The people glyph and the count.
    Workers { count: u32 },
    /// The link (`#33290`); its state words are the next item.
    Pr(PrItem),
    /// A pull request's state words after its link: `merged`, `draft · checks running`, `+1`.
    PrState { text: String },
    Model { name: String },
    /// The monitor glyph and the machine (target) the thread runs on.
    Target { name: String },
    /// A schedule's run (P627): the clock glyph and the schedule's name.
    Schedule { name: String },
}

/// One item of a meta line and when it leaves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaItem {
    #[serde(flatten)]
    pub kind: MetaKind,
    /// Lower leaves first while the line does not fit; `None` never leaves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop: Option<u8>,
}

fn item(kind: MetaKind, drop: Option<u8>) -> MetaItem {
    MetaItem { kind, drop }
}

/// A row, as every renderer paints it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowView {
    pub title: String,
    /// The title in the secondary colour (a muted thread, a finished agent).
    pub quiet: bool,
    /// Unread (U2): the title bold, the dot in its own slot.
    pub unread: bool,
    pub lead: LeadMark,
    /// Read-only (D140): the lock, a 12 glyph 4 after the title, secondary. The leading slot
    /// holds state marks only and the title's edge never moves; the title is cut before the
    /// lock, which never leaves.
    pub locked: bool,
    /// Forked from another thread: the fork glyph after the title (and after the lock).
    pub forked: bool,
    /// "Tell me when it finishes" is on (P629): a quiet bell after the title (and after the
    /// fork glyph).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bell: bool,
    /// A message on its way to or from the open thread: the mesh arrow before the state word
    /// (`out` while sending, `in` while receiving).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow: Option<&'static str>,
    /// The state word (dock rows).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<StateWord>,
    /// The first line's trailing text: the age (`2m`), `devbox · muted`, `until 14:30`. `⋯`
    /// takes its place on hover and focus when the row has a menu.
    pub trailing: String,
    /// The second line of a dock row: what it is doing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
    /// The meta line; empty: the row has none (a sidebar row without one is 32 high).
    pub meta: Vec<MetaItem>,
    /// Right-aligned at the end of the meta line, under the trailing text (sidebar rows: the
    /// worker count).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_trailing: Option<MetaItem>,
    /// It has a menu (`⋯`, right-click).
    pub menu: bool,
    /// The open thread's own row (Siblings): selected and inert.
    pub is_self: bool,
}

/// A sidebar thread row of `section`. Meta line: provider glyph · branch · git summary · the
/// pull request; the worker count at its end, under the trailing text. Narrow, the pull
/// request's state words leave first, then its number, then the git summary; then the branch
/// ellipsizes.
pub fn sidebar_row(state: &AppState, section: &Section, row: &ThreadRow) -> RowView {
    let trailing = match &row.right {
        RowRight::Age(a) => a.clone(),
        RowRight::Machine { name, muted } => if *muted { format!("{name} · muted") } else { name.clone() },
        RowRight::Until(u) => u.clone(),
        RowRight::WorkerFlags(flags) => (*flags).to_owned(),
    };
    let pr = crate::pr::badge_of(state, &row.key).as_ref().and_then(PrItem::of);
    let forked = state.summary(&row.key).is_some_and(|s| s.forked_from.is_some());
    let (meta, meta_trailing) = match &row.line2 {
        Some(l) => {
            let mut m = vec![item(MetaKind::Provider { kind: l.kind.clone(), name: provider_name(state, &row.key) }, None)];
            // Every row names its machine (cross-machine-projects), unless the right end or a
            // heading above it does.
            let named = section.header.as_ref().is_some_and(|h| h.machine_named);
            if !named && !matches!(row.right, RowRight::Machine { .. }) {
                m.push(item(MetaKind::Target { name: state.target_name(&row.key.target) }, None));
            }
            // A schedule's run is told from other threads by the clock and its schedule (P627).
            if let Some(name) = crate::schedules::run_of(state, &row.key) {
                m.push(item(MetaKind::Schedule { name }, Some(3)));
            }
            if let Some(name) = crate::sidebar::history_location(state, &row.key, section) {
                m.push(item(MetaKind::Location { name }, None));
            } else if !l.branch.is_empty() {
                m.push(item(MetaKind::Branch { name: l.branch.clone() }, None));
            }
            let parts = git_parts(l);
            if !parts.is_empty() {
                m.push(item(MetaKind::Git { parts }, Some(2)));
            }
            if let Some(pr) = pr {
                // The pull request leaves first: its state words, then its number.
                let tail = pr.tail();
                m.push(item(MetaKind::Pr(pr), Some(1)));
                if !tail.is_empty() {
                    m.push(item(MetaKind::PrState { text: tail }, Some(0)));
                }
            }
            (m, (l.workers > 0).then(|| item(MetaKind::Workers { count: l.workers }, None)))
        }
        None => (Vec::new(), None),
    };
    RowView {
        title: row.title.clone(),
        quiet: section.kind == SectionKind::Muted,
        unread: row.display.unseen,
        lead: LeadMark::of(&row.display),
        locked: row.display.read_only,
        forked,
        bell: state.finish_notice(&row.key).is_some(),
        flow: None,
        state: None,
        trailing,
        doing: None,
        meta,
        meta_trailing,
        menu: true,
        is_self: false,
    }
}

fn provider_name(state: &AppState, key: &ThreadKey) -> Option<String> {
    state.provider_of(key).map(|p| p.display_name.clone())
}

/// What a dock row's second line says: the request it waits on, in a sentence (`Waiting for
/// your approval`), or what it did last.
pub fn doing(row: &AgentRow) -> String {
    let did = row.last_action.clone();
    match row.origin.as_ref().filter(|_| row.subagent) {
        Some(o) if row.display.attention.is_none() => format!("{o} · {did}"),
        _ => did,
    }
}

/// A Related-agents row at `now`. Line 1: title · state word + age; line 2: [`doing`]; meta
/// line: provider glyph · branch · git summary · workers · the pull request · model · target.
/// Narrow, the target leaves first, then the model, the workers, the pull request's state
/// words (its number stays), the git summary; then the branch ellipsizes; the title last.
pub fn agent_row(state: &AppState, row: &AgentRow, now: i64) -> RowView {
    let mut meta = vec![item(MetaKind::Provider { kind: row.kind.clone(), name: row.provider.clone() }, None)];
    if let Some(l) = &row.git {
        if !l.branch.is_empty() {
            meta.push(item(MetaKind::Branch { name: l.branch.clone() }, None));
        }
        let parts = git_parts(l);
        if !parts.is_empty() {
            meta.push(item(MetaKind::Git { parts }, Some(4)));
        }
        if l.workers > 0 {
            meta.push(item(MetaKind::Workers { count: l.workers }, Some(2)));
        }
    }
    if let Some(pr) = row.open_key().and_then(|k| crate::pr::badge_of(state, k)).as_ref().and_then(PrItem::of) {
        let tail = pr.tail();
        meta.push(item(MetaKind::Pr(pr), None));
        if !tail.is_empty() {
            meta.push(item(MetaKind::PrState { text: tail }, Some(3)));
        }
    }
    if let Some(m) = row.model.as_ref().filter(|m| !m.is_empty()) {
        meta.push(item(MetaKind::Model { name: m.clone() }, Some(1)));
    }
    if !row.target.is_empty() {
        // Every worker row names its machine (cross-machine-projects): it never leaves.
        meta.push(item(MetaKind::Target { name: row.target.clone() }, None));
    }
    RowView {
        title: row.title.clone(),
        quiet: row.finished,
        unread: row.display.unseen,
        lead: LeadMark::of(&row.display),
        locked: row.display.read_only,
        forked: false,
        bell: false,
        flow: row.flow.map(|f| match f {
            Flow::Sending => "out",
            Flow::Receiving => "in",
        }),
        state: StateWord::of(row.display.mark),
        trailing: row.activity_age(now).unwrap_or_default(),
        doing: Some(doing(row)),
        meta,
        meta_trailing: None,
        menu: row.open_key().is_some() && !row.is_self,
        is_self: row.is_self,
    }
}

/// A sidebar group header (G1), as every renderer paints it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderView {
    /// The group's name, without a count.
    pub name: String,
    /// What it holds; written after the name (` · 3`) only while folded.
    pub count: usize,
    /// Folded: its rows are not listed.
    pub folded: bool,
    /// The whole header toggles (an empty group does not).
    pub toggles: bool,
    /// A temporary project: the dashed mark after the name (and the count).
    pub temporary: bool,
    /// Trailing: the target, `staging · offline` when not connected.
    pub target: String,
    /// The target's daemon is older: the warning glyph before the target.
    pub older: bool,
    /// Offer `Retry` (a small quiet button at the end).
    pub retry: bool,
    /// The connection's whole word (`offline · last seen 3h`), for the tooltip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions: Option<DiscoveredSessionsView>,
}

/// The separate control for eligible sessions in a group header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSessionsView {
    pub count: usize,
    pub revealed: bool,
    pub accessible_name: String,
}

/// The header of `section`; `toggles` comes from the window (a search hides the toggles).
pub fn header(section: &Section, toggles: bool) -> Option<HeaderView> {
    let h = section.header.as_ref()?;
    let suffix = format!(" · {}", section.count);
    let name = h.left.strip_suffix(&suffix).unwrap_or(&h.left).to_owned();
    let word = h.connection.as_ref().map(|(_, w)| w.split(" · ").next().unwrap_or(w).to_owned());
    let machine = h.machine.clone().unwrap_or_default();
    let target = match word {
        Some(w) if machine.is_empty() => w,
        Some(w) => format!("{machine} · {w}"),
        None => machine,
    };
    Some(HeaderView {
        name,
        count: section.count,
        folded: section.collapsed
            || (!matches!(section.kind, SectionKind::DiscoveredProjects | SectionKind::Project(_) | SectionKind::Machine(_) | SectionKind::Offline) && section.discovery.is_none() && section.visible_rows().is_empty() && section.settled_rows.is_empty()),
        toggles: toggles && (section.count > 0 || section.discovery.as_ref().is_some_and(|d| d.count > 0)),
        temporary: h.temporary,
        target,
        older: h.older_daemon,
        retry: h.retry,
        connection_detail: h.connection.as_ref().map(|(_, w)| w.clone()),
        sessions: section.discovery.as_ref().filter(|d| d.count > 0).map(|d| DiscoveredSessionsView {
            count: d.count,
            revealed: d.revealed,
            accessible_name: crate::sidebar_discovery::session_label(d.count, d.revealed),
        }),
    })
}

/// How a meta line fits: the items kept, and how much the branch gives up.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub keep: Vec<bool>,
    /// Width the branch's name gives up (it ellipsizes); 0 when it fits.
    pub branch_cut: f32,
}

/// Fits a meta line `room` wide, given each item's width (`width(item)`), the gap between
/// items, and the narrowest the branch may become (`branch_min`: its glyph, the gap, six
/// characters and `…`). Whole items leave by their drop priority, lowest first, while the line
/// is too wide; then the branch ellipsizes, down to `branch_min`; below that it leaves too.
pub fn fit(items: &[MetaItem], room: f32, gap: f32, width: impl Fn(&MetaItem) -> f32, branch_min: f32) -> Fit {
    let mut keep = vec![true; items.len()];
    let total = |keep: &[bool]| -> f32 {
        let ws: Vec<f32> = items.iter().zip(keep).filter(|(_, k)| **k).map(|(it, _)| width(it)).collect();
        ws.iter().sum::<f32>() + gap * ws.len().saturating_sub(1) as f32
    };
    let mut order: Vec<(u8, usize)> = items.iter().enumerate().filter_map(|(i, it)| it.drop.map(|d| (d, i))).collect();
    order.sort_unstable();
    for (_, i) in order {
        if total(&keep) <= room {
            break;
        }
        keep[i] = false;
    }
    let mut branch_cut = 0.0;
    let over = total(&keep) - room;
    if over > 0.0
        && let Some(b) = items.iter().position(|it| matches!(it.kind, MetaKind::Branch { .. } | MetaKind::Location { .. }))
        && keep[b]
    {
        let w = width(&items[b]);
        if w - over >= branch_min.min(w) {
            branch_cut = over;
        } else {
            keep[b] = false;
        }
    }
    Fit { keep, branch_cut }
}

/// The first line of the dock's *Spawned by* section, one caption row: `Spawned by you`, or
/// `Spawned by` and the parent as a link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnedByView {
    /// `Spawned by you`, or `Spawned by` before the link.
    pub text: String,
    /// The parent agent: its title (the link) and the thread it opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip)]
    pub key: Option<ThreadKey>,
    /// `root: …` when the orchestration's root is not the parent (a second caption line).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

/// The *Spawned by* line of a panel.
pub fn spawned_by(panel: &crate::agents::AgentsPanel) -> SpawnedByView {
    let root = panel.root.as_ref().map(|(t, _)| format!("root: {t}"));
    match &panel.spawned_by {
        crate::agents::SpawnedBy::You => SpawnedByView { text: "Spawned by you".into(), link: None, key: None, root },
        crate::agents::SpawnedBy::Agent(p) => SpawnedByView { text: "Spawned by".into(), link: Some(p.title.clone()), key: p.open_key().cloned(), root },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widths(it: &MetaItem) -> f32 {
        match &it.kind {
            MetaKind::Provider { .. } => 12.0,
            MetaKind::Branch { name } => 16.0 + name.len() as f32 * 6.0,
            _ => 40.0,
        }
    }

    #[test]
    fn items_leave_by_their_drop_priority_and_never_the_undroppable() {
        let items = vec![
            item(MetaKind::Provider { kind: None, name: None }, None),
            item(MetaKind::Branch { name: "main".into() }, None),
            item(MetaKind::Workers { count: 2 }, Some(2)),
            item(MetaKind::Model { name: "m".into() }, Some(1)),
            item(MetaKind::Target { name: "t".into() }, Some(0)),
        ];
        assert_eq!(fit(&items, 1000.0, 8.0, widths, 30.0).keep, vec![true; 5]);
        // A little too narrow: the target leaves.
        let all: f32 = items.iter().map(widths).sum::<f32>() + 8.0 * 4.0;
        assert_eq!(fit(&items, all - 1.0, 8.0, widths, 30.0).keep, vec![true, true, true, true, false]);
        // Narrower than the droppable items: they leave, then the branch ellipsizes (main is
        // 40 wide: 12 + 8 + 40 = 60; at 55 it gives up 5).
        let f = fit(&items, 55.0, 8.0, widths, 30.0);
        assert_eq!(f.keep, vec![true, true, false, false, false]);
        assert_eq!(f.branch_cut, 5.0);
        // Narrower than the branch's minimum: it leaves, glyph and all.
        let f = fit(&items, 30.0, 8.0, widths, 30.0);
        assert_eq!(f.keep, vec![true, false, false, false, false]);
    }

    #[test]
    fn the_pull_request_says_its_state_after_the_link() {
        let p = PrItem { number: 33290, text: "#33290".into(), state: Some("merged"), checks: None, more: 1, enabled: true };
        assert_eq!(p.tail(), "merged · +1");
        let json = serde_json::to_value(item(MetaKind::Pr(p), None)).expect("serializes");
        assert_eq!(json["type"], "pr");
        assert_eq!(json["text"], "#33290");
        assert!(json.get("drop").is_none());
    }
}
