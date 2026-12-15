//! The sidebar (docs/design/screens.md, revision 5): **one flat list** of one-line thread rows
//! under quiet sticky section headers. No tree. "Needs you · N" comes first, "Muted · N" last
//! (collapsed). Grouping is any combination of Machine, Project, and Worktree; whatever is
//! ticked composes the header text, and with nothing ticked there are no headers, newest
//! first (docs/05-threads.md#sidebar-grouping, flattened).

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::attach::ConnectionStatus;
use hird_protocol::{TargetId, ThreadSummary};

use crate::attention::{Attention, AttentionMap, Mark, ThreadDisplay, display, target_mark};
use crate::key::ThreadKey;
use crate::state::AppState;
use crate::time;
use crate::worker_family::{self, Ancestors, Ancestry, Parent};

/// The three grouping checkboxes, plus "Show dismissed" and "Show older". (Archived threads have their own
/// section, D93; there is no "Show archived" switch.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Grouping {
    /// Group by machine (target).
    pub machine: bool,
    /// Group by project.
    pub project: bool,
    /// Group by worktree.
    pub worktree: bool,
    /// Dismissed threads are listed too.
    pub show_dismissed: bool,
    /// Reveal older-session paging and results.
    pub show_older: bool,
}

impl Default for Grouping {
    fn default() -> Self {
        // Each row carries its branch, so sections are per project by default.
        Self { machine: true, project: true, worktree: false, show_dismissed: false, show_older: false }
    }
}

/// Which collapsed sections the user opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Open {
    /// Muted.
    pub muted: bool,
    /// Archived.
    pub archived: bool,
}

/// How rows are ordered inside each group (D116).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Order {
    /// Most recent message first (the default).
    #[default]
    LastMessage,
    /// By title, A to Z (case-insensitive, numbers in natural order).
    AToZ,
    /// By title, Z to A.
    ZToA,
}

impl Order {
    /// All, in menu order.
    pub const ALL: [Order; 3] = [Order::LastMessage, Order::AToZ, Order::ZToA];

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Order::LastMessage => "Last message",
            Order::AToZ => "A → Z",
            Order::ZToA => "Z → A",
        }
    }
}

/// The ordering menu's choices (D116): a window preference, like the grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ordering {
    /// The order inside each group.
    pub order: Order,
    /// Keep unseen finished threads (D114) at the top of their group.
    pub unseen_first: bool,
    /// Keep threads that need the user at the top of their group.
    pub needs_first: bool,
    /// List only running threads (D129) — and, when the two choices above are on, the
    /// threads they float. The open thread always stays listed.
    pub running_only: bool,
    /// Pinned always visible (P610): the Pinned section stays at the top of the list while the
    /// rest scrolls, and a pinned thread is listed whatever the view filters (Show only
    /// running) would hide. A search still filters it; muted, dismissed, settled and archived
    /// threads keep their places.
    pub pinned_visible: bool,
}

impl Default for Ordering {
    fn default() -> Self {
        Self { order: Order::LastMessage, unseen_first: true, needs_first: true, running_only: false, pinned_visible: false }
    }
}

fn at_work(mark: Mark) -> bool {
    matches!(mark, Mark::Running | Mark::Waiting | Mark::Background)
}

/// The unfiltered sidebar and its workers, once per thread, independent of grouping.
/// A turn's unseen bit can outlive the start of a new turn. Count only finished rows.
pub fn activity_counts(state: &AppState, map: &AttentionMap) -> hird_protocol::attach::ActivityCounts {
    let mut counts = hird_protocol::attach::ActivityCounts::default();
    for (key, record) in &state.threads {
        if record.summary.archived || state.is_dismissed(key) { continue; }
        let row = display(state, map, key);
        if at_work(row.mark) {
            if worker_family::is_worker(&record.summary) {
                counts.workers += 1;
            } else {
                counts.running += 1;
            }
        } else if row.unseen && matches!(row.mark, Mark::Idle | Mark::Done | Mark::Failed) {
            counts.unread += 1;
        }
    }
    counts
}

/// Under "Show only running" (D129): running threads (and those waiting on another agent or
/// on their background processes, which are at work), plus whatever the float choices keep
/// at the top.
fn shown_when_running_only(state: &AppState, map: &AttentionMap, key: &ThreadKey, ordering: Ordering) -> bool {
    let d = display(state, map, key);
    at_work(d.mark)
        || (ordering.needs_first && d.attention.is_some())
        || (ordering.unseen_first && d.unseen)
}

/// Compares titles case-insensitively, runs of digits by their value ("t2" before "t10").
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering as O;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return O::Less,
            (Some(_), None) => return O::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let o = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt));
                if o != O::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != O::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// What the right end of a row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowRight {
    /// A relative time ("2h").
    Age(String),
    /// The machine; `muted` adds the word "muted".
    Machine {
        /// Machine name.
        name: String,
        /// The thread is muted.
        muted: bool,
    },
    /// When a timed mute ends ("until 14:30", "until Sat", "until 3 Dec"), in the Muted
    /// section, in the host's local time.
    Until(String),
    /// The worker’s own settings in an ancestry group.
    WorkerFlags(&'static str),
}

/// The second line of a row: what the thread is doing in git. The window draws each part
/// with an icon; every count is shown only when it is not zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line2 {
    /// The provider kind, for the harness logo that starts the line (display only — never
    /// branched on).
    pub kind: Option<String>,
    /// The branch; empty for a folder outside git (the line is then the logo alone).
    pub branch: String,
    /// Files added relative to origin.
    pub added: u32,
    /// Files modified relative to origin.
    pub modified: u32,
    /// Files deleted relative to origin.
    pub deleted: u32,
    /// Commits not pushed.
    pub ahead: u32,
    /// Commits not yet pulled.
    pub behind: u32,
    /// Direct workers.
    pub workers: u32,
}

/// One row: line 1 is a state mark, the title, and one thing on the right; line 2 (when the
/// folder is in git, outside Needs you and Muted) is the branch and compact counts.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadRow {
    /// The thread.
    pub key: ThreadKey,
    /// Title.
    pub title: String,
    /// Mark and attention.
    pub display: ThreadDisplay,
    /// Right-aligned secondary text.
    pub right: RowRight,
    /// The second line.
    pub line2: Option<Line2>,
    /// This is the open thread.
    pub selected: bool,
    /// Muted (drawn in secondary text in the Muted section).
    pub muted: bool,
    /// Archived (listed only under Archived).
    pub archived: bool,
    /// Dismissed (listed only with "Show dismissed").
    pub dismissed: bool,
}

/// What a section is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectionKind {
    /// Special hardware resource coordinators, above Pinned.
    ResourceCoordinators,
    /// "Pinned · N".
    Pinned,
    /// A desktop heading for the project/worktree sections of a target.
    Machine(TargetId),
    /// A group of the chosen grouping.
    Group,
    /// Workers whose parent is unavailable in the current index.
    UnplacedWorkers,
    /// Workers with pending work whose ancestry is archived or unavailable.
    ProtectedWorkers,
    /// Folded group of temporary projects.
    DiscoveredProjects,
    /// A single session disclosure when all grouping levels are off.
    DiscoveredSessions,
    /// "Offline": the groups of targets that are not connected, after the other groups (P621).
    Offline,
    /// "Muted · N", collapsed unless opened.
    Muted,
    /// One global settled disclosure.
    Settled,
    /// "Archived · N", the last, collapsed unless opened.
    Archived,
}

/// A sticky section header: project · worktree on the left, the machine on the right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// "hird", "hird · feature/protocol", "Needs you · 2", "Muted · 4", or a folder path.
    pub left: String,
    /// A temporary project (a folder with threads but no project yet): italic, dashed mark,
    /// and "Create project…" on right-click.
    pub temporary: bool,
    /// The folder of a temporary project, for Create project.
    pub folder: Option<(TargetId, String)>,
    /// The user project the section is (`projects::Project::id`), for the header's project
    /// items: thread discovery on or off (P428).
    pub project: Option<String>,
    /// The machine.
    pub machine: Option<String>,
    /// The machine's connection, shown only when it is not connected: mark and word.
    pub connection: Option<(Mark, String)>,
    /// The machine's daemon is older (a small warning mark).
    pub older_daemon: bool,
    /// Offer Retry.
    pub retry: bool,
}

/// A section of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    /// Stable id (for collapsing and sticky headers).
    pub id: String,
    /// What it is.
    pub kind: SectionKind,
    /// Its header; `None` when nothing is ticked.
    pub header: Option<Header>,
    /// Collapsed to its header.
    pub collapsed: bool,
    /// Rows in display order. Discovery may hold some of the eligible keys separately.
    pub rows: Vec<ThreadRow>,
    /// Rows in the global Settled disclosure, retained even when folded.
    pub settled_rows: Vec<ThreadRow>,
    /// Rows it holds, collapsed or not.
    pub count: usize,
    /// Unseen threads belonging to this section (including folded groups and children),
    /// for section-level Mark all as read.
    pub unseen_keys: Vec<ThreadKey>,
    /// The split between ordinary and discovered sessions, when this group uses it.
    pub discovery: Option<crate::sidebar_discovery::Sessions>,
}

impl Section {
    pub fn visible_rows(&self) -> &[ThreadRow] {
        if self.collapsed && !self.discovery.as_ref().is_some_and(|d| d.keeps_rows_when_folded) {
            &[]
        } else {
            &self.rows
        }
    }

    pub fn action_keys(&self) -> Vec<ThreadKey> {
        self.discovery.as_ref().map_or_else(
            || self.rows.iter().chain(&self.settled_rows).map(|row| row.key.clone()).collect(),
            |discovery| discovery.action_keys.clone(),
        )
    }
}

/// One entry of the Needs-you list (also Ctrl+J).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouEntry {
    /// The thread.
    pub key: ThreadKey,
    /// Its title.
    pub title: String,
    /// Why.
    pub attention: Attention,
    /// Its target's name.
    pub target_name: String,
    /// Muted (still listed: a blocked thread is never hidden).
    pub muted: bool,
    /// A dialog of the target's inbox (P418), not a thread: `key.thread` is
    /// [`hird_protocol::attach::INBOX_THREAD`] and this names the request. Opening the entry
    /// opens the dialog.
    pub dialog: Option<hird_protocol::RequestId>,
}

fn updated(state: &AppState, key: &ThreadKey) -> i64 {
    state.summary(key).and_then(|s| time::secs(&s.updated_at)).unwrap_or(0)
}

/// Every thread waiting on the user, from all machines, ignoring grouping; most recent first.
/// A blocked thread stays listed when muted, dismissed, or archived.
pub fn needs_you(state: &AppState, map: &AttentionMap, now: i64) -> Vec<NeedsYouEntry> {
    let mut out: Vec<NeedsYouEntry> = map
        .own
        .iter()
        .filter_map(|(key, a)| {
            let s = state.summary(key)?;
            Some(NeedsYouEntry {
                key: key.clone(),
                title: s.title.clone(),
                attention: *a,
                target_name: state.target_name(&key.target),
                muted: state.is_muted(key, now),
                dialog: None,
            })
        })
        .collect();
    out.sort_by(|a, b| updated(state, &b.key).cmp(&updated(state, &a.key)).then_with(|| a.title.cmp(&b.title)));
    // A target's inbox dialogs (P418) come first, under their target: no thread holds them, so
    // nothing else would show them.
    let inbox: Vec<NeedsYouEntry> = state
        .inbox
        .needing_you()
        .into_iter()
        .map(|e| NeedsYouEntry {
            key: ThreadKey::new(e.target.clone(), hird_protocol::ThreadId::new(hird_protocol::attach::INBOX_THREAD)),
            title: crate::dialogs::inbox_title(&e.request).to_owned(),
            attention: Attention::Request(crate::hints::RequestKindWord::of(&e.request.body)),
            target_name: state.target_name(e.target),
            muted: false,
            dialog: Some(e.request.request_id),
        })
        .collect();
    inbox.into_iter().chain(out).collect()
}

fn connection(state: &AppState, target: &TargetId) -> (Option<(Mark, String)>, bool, bool) {
    let Some(t) = state.target(target) else { return (None, false, false) };
    let st = &t.entry.state;
    let older = st.daemon.as_ref().is_some_and(|d| d.older);
    if t.daemon_updating() && st.status != ConnectionStatus::Stopped {
        return (Some((Mark::Running, crate::header::DAEMON_UPDATING.to_owned())), older, false);
    }
    if t.entry.enabled && st.status == ConnectionStatus::Connected {
        return (None, older, false);
    }
    let word = if !t.entry.enabled {
        t.off_detail().map_or_else(|| "off".to_owned(), str::to_owned)
    } else {
        match (&st.status, &st.detail) {
            (ConnectionStatus::Disabled | ConnectionStatus::Stopped, Some(d)) => d.clone(),
            (ConnectionStatus::Disabled, None) => "off".to_owned(),
            (s, Some(d)) => format!("{} · {d}", s.as_str()),
            (s, None) => s.as_str().to_owned(),
        }
    };
    let retry = t.entry.enabled && st.status == ConnectionStatus::Offline;
    (Some((target_mark(state, target), word)), older, retry)
}

fn simple_header(left: String) -> Header {
    Header {
        left,
        machine: None,
        connection: None,
        older_daemon: false,
        retry: false,
        temporary: false,
        folder: None,
        project: None,
    }
}

pub fn machine_fold_key(target: &TargetId) -> String {
    format!("machine:{target}")
}

/// Arrange the desktop list, preserving visible groups' IDs and action scopes.
/// Search passes no machine folds so matching rows remain visible.
pub fn desktop_sections(
    state: &AppState,
    grouping: Grouping,
    mut sections: Vec<Section>,
    folded: Option<&std::collections::BTreeSet<String>>,
) -> Vec<Section> {
    let target_of = |s: &Section| {
        let h = s.header.as_ref()?;
        h.folder.as_ref().map(|(target, _)| target)
            .or_else(|| h.project.as_deref().and_then(|id| state.project(id)).map(|p| &p.target))
            .or_else(|| s.rows.first().or_else(|| s.settled_rows.first()).map(|r| &r.key.target))
            .or_else(|| s.discovery.as_ref()?.action_keys.first().map(|k| &k.target))
            .cloned()
    };
    if !grouping.machine {
        if grouping.project {
            for s in &mut sections {
                if s.kind != SectionKind::Group { continue; }
                if let Some(target) = target_of(s) && let Some(h) = &mut s.header {
                    let name = state.target_name(&target);
                    let count = format!(" · {}", s.count);
                    if s.collapsed && let Some(title) = h.left.strip_suffix(&count) {
                        h.left = format!("{title} · {name}{count}");
                    } else {
                        h.left.push_str(&format!(" · {name}"));
                    }
                }
            }
        }
        return sections;
    }
    if !(grouping.project || grouping.worktree) {
        return sections;
    }

    // Keep special sections (including the discovered-projects disclosure) in place.
    // Within each run of groups, machines and their children follow first appearance.
    let mut out = Vec::new();
    let mut pending = Vec::<(TargetId, Vec<Section>)>::new();
    let mut indices = BTreeMap::new();
    let mut scope = "";
    let flush = |pending: &mut Vec<(TargetId, Vec<Section>)>, out: &mut Vec<Section>, scope: &str| {
        for (target, children) in pending.drain(..) {
            let (connection, older_daemon, retry) = connection(state, &target);
            let mut header = simple_header(state.target_name(&target));
            header.connection = connection;
            header.older_daemon = older_daemon;
            header.retry = retry;
            let key = machine_fold_key(&target);
            let collapsed = folded.is_some_and(|folded| folded.contains(&key));
            let unseen_keys = children.iter().flat_map(|c| c.unseen_keys.iter().cloned()).collect();
            out.push(Section {
                id: format!("{scope}{key}"),
                kind: SectionKind::Machine(target),
                header: Some(header),
                collapsed,
                count: children.len(),
                unseen_keys,
                rows: Vec::new(),
                settled_rows: Vec::new(),
                discovery: None,
            });
            if !collapsed { out.extend(children); }
        }
    };
    for mut s in sections {
        if s.kind == SectionKind::Group && let Some(target) = target_of(&s) {
            if let Some(h) = &mut s.header {
                if h.machine.take().is_none() {
                    // With only the worktree level enabled a branchless group was named
                    // after its machine. It now sits under that machine's own heading.
                    h.left = if s.collapsed && s.count > 0 {
                        format!("No worktree · {}", s.count)
                    } else {
                        "No worktree".into()
                    };
                }
                h.connection = None;
                h.older_daemon = false;
                h.retry = false;
            }
            let index = *indices.entry(target.clone()).or_insert_with(|| {
                pending.push((target, Vec::new()));
                pending.len() - 1
            });
            pending[index].1.push(s);
        } else {
            flush(&mut pending, &mut out, scope);
            indices.clear();
            if s.kind == SectionKind::DiscoveredProjects {
                scope = "discovered:";
            }
            out.push(s);
        }
    }
    flush(&mut pending, &mut out, scope);
    out
}

/// The id of the Offline heading, also its fold key.
pub const OFFLINE_ID: &str = "offline";

/// The one target every thread of a group is on, if it has one.
fn group_target(state: &AppState, s: &Section) -> Option<TargetId> {
    let h = s.header.as_ref()?;
    let mut keys = s.rows.iter().chain(&s.settled_rows).map(|r| &r.key.target)
        .chain(s.discovery.iter().flat_map(|d| d.action_keys.iter().map(|k| &k.target)));
    let target = h.folder.as_ref().map(|(target, _)| target)
        .or_else(|| h.project.as_deref().and_then(|id| state.project(id)).map(|p| &p.target))
        .or_else(|| keys.clone().next())?;
    keys.all(|t| t == target).then(|| target.clone())
}

/// P621: without machine headings, the groups whose target is not connected move under one
/// **Offline** heading after the other groups (before Discovered projects and the trailing
/// Muted, Settled and Archived), in their order. `collapsed` folds the heading to itself.
/// With machine headings, each machine's own heading already says it is offline.
pub fn offline_sections(state: &AppState, grouping: Grouping, sections: Vec<Section>, collapsed: bool) -> Vec<Section> {
    if grouping.machine || !(grouping.project || grouping.worktree) {
        return sections;
    }
    let offline = |s: &Section| {
        s.kind == SectionKind::Group
            && group_target(state, s).and_then(|t| state.target(&t)).is_some_and(|t| !t.connected())
    };
    let mut before = Vec::with_capacity(sections.len());
    let mut moved = Vec::new();
    let mut after = Vec::new();
    for s in sections {
        // Discovered projects' folders and everything after them stay where they are.
        if !after.is_empty() || matches!(s.kind, SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions
            | SectionKind::Muted | SectionKind::Settled | SectionKind::Archived) {
            after.push(s);
        } else if offline(&s) {
            moved.push(s);
        } else {
            before.push(s);
        }
    }
    if !moved.is_empty() {
        let unseen_keys = moved.iter().flat_map(|c| c.unseen_keys.iter().cloned()).collect();
        before.push(Section {
            id: OFFLINE_ID.into(),
            kind: SectionKind::Offline,
            header: Some(simple_header("Offline".into())),
            collapsed,
            count: moved.len(),
            unseen_keys,
            rows: Vec::new(),
            settled_rows: Vec::new(),
            discovery: None,
        });
        if !collapsed { before.extend(moved); }
    }
    before.extend(after);
    before
}

fn branch_of(state: &AppState, key: &ThreadKey, s: &ThreadSummary) -> Option<String> {
    let _ = (state, key);
    // Where the user moved it (D144): the checkout it was placed in.
    if let Some(pl) = &s.placement
        && let Some(root) = &pl.worktree
    {
        return pl.worktree_name.clone().or_else(|| root.as_str().trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().map(str::to_owned));
    }
    // A linked worktree is named by its checkout; the main checkout by its branch.
    s.repo
        .as_ref()
        .and_then(|r| r.worktree_name.clone())
        .or_else(|| s.git.as_ref().and_then(|g| g.branch.clone()))
        .or_else(|| s.worktree.as_ref().and_then(|w| w.branch.clone()))
        .or_else(|| s.branch.clone())
}

/// Full location for rows outside their project/worktree grouping.
pub fn history_location(state: &AppState, key: &ThreadKey, section: &Section) -> Option<String> {
    if !matches!(section.kind, SectionKind::Settled | SectionKind::Archived) { return None; }
    let s = state.summary(key)?;
    let project = state.project_of(key).map(|p| p.name.clone())
        .or_else(|| s.project.as_ref().map(|p| p.display_name.clone()))
        .unwrap_or_else(|| s.cwd.to_string());
    let mut parts = vec![project];
    if let Some(worktree) = branch_of(state, key, s).or_else(|| s.worktree.as_ref().and_then(|w| w.path.as_str().trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().map(str::to_owned))) { parts.push(worktree); }
    if let Some(branch) = line2_of(state, key).map(|l| l.branch).filter(|b| !b.is_empty() && !parts.contains(b)) { parts.push(branch); }
    Some(parts.join(" · "))
}

/// A row's second line: the harness logo, then (in git) the branch and the counts.
pub fn line2_of(state: &AppState, key: &ThreadKey) -> Option<Line2> {
    let s = state.summary(key)?;
    let kind = state.provider_of(key).map(|p| p.kind.to_string());
    Some(match &s.git {
        Some(g) => Line2 {
            kind,
            branch: g.branch.clone().or_else(|| s.branch.clone()).unwrap_or_default(),
            added: g.added,
            modified: g.modified,
            deleted: g.deleted,
            ahead: g.ahead,
            behind: g.behind,
            workers: s.children,
        },
        None => Line2 { kind, branch: String::new(), added: 0, modified: 0, deleted: 0, ahead: 0, behind: 0, workers: s.children },
    })
}

/// D115: how a narrow row shares its width. Every mark keeps its room (`marks`, in points,
/// plus `gaps`); the title — or the branch — gets what is left and is ellipsised, down to
/// nothing.
pub fn title_width(row_width: f32, marks: &[f32], gaps: f32) -> f32 {
    (row_width - marks.iter().sum::<f32>() - gaps).max(0.0)
}

/// The user project a thread's target resolved, by wire id and display name.
fn user_project_ref(s: &ThreadSummary) -> Option<(&str, &str)> {
    let p = s.project.as_ref().filter(|p| p.kind == Some(hird_protocol::ProjectKind::User))?;
    let name = p.display_name.trim();
    (!name.is_empty()).then_some((p.id.as_ref()?.as_str(), name))
}

/// The section a thread is listed under, and its header.
fn group_of(state: &AppState, key: &ThreadKey, s: &ThreadSummary, g: Grouping) -> (String, Option<Header>) {
    let mut id = String::from("g");
    let mut left: Vec<String> = Vec::new();
    let mut temporary = false;
    let mut folder = None;
    let mut project = None;
    if g.project {
        match state.project_of(key) {
            Some(p) => {
                id.push_str(&format!("|p:{}", p.id));
                left.push(p.name.clone());
                project = Some(p.id.clone());
            }
            // A user project the target resolved but whose record is not here (its target
            // offline and never listed): its own name, under the project's id, never the folder.
            None if let Some((wire, name)) = user_project_ref(s) => {
                id.push_str(&format!("|p:{}/{wire}", key.target));
                left.push(name.to_owned());
            }
            None => {
                id.push_str(&format!("|t:{}:{}", key.target, s.cwd));
                left.push(s.cwd.to_string());
                temporary = true;
                folder = Some((key.target.clone(), s.cwd.to_string()));
            }
        }
    }
    if g.worktree
        && let Some(b) = branch_of(state, key, s)
    {
        id.push_str(&format!("|b:{b}"));
        left.push(b);
    }
    if g.machine {
        id.push_str(&format!("|m:{}", key.target));
    }
    if !(g.machine || g.project || g.worktree) {
        return (id, None);
    }
    let name = state.target_name(&key.target);
    let (connection, older, retry) = if g.machine { connection(state, &key.target) } else { (None, false, false) };
    let header = if left.is_empty() {
        Header { left: name, machine: None, connection, older_daemon: older, retry, temporary, folder, project }
    } else {
        Header { left: left.join(" · "), machine: g.machine.then_some(name), connection, older_daemon: older, retry, temporary, folder, project }
    };
    (id, Some(header))
}

const RESOURCE_COORDINATORS_ID: &str = "resource-coordinators";

/// The section id that holds a thread, for scrolling to it.
pub fn section_of(state: &AppState, grouping: Grouping, key: &ThreadKey) -> Option<String> {
    let s = state.summary(key)?;
    if state.is_settled(key) && !state.is_unseen(key) && !s.archived { return Some("settled".into()); }
    if s.resource_incident.is_some() && !s.archived { return Some(RESOURCE_COORDINATORS_ID.into()); }
    Some(group_of(state, key, s, grouping).0)
}

/// The view key for an unresolved-parent group, independent of target name or connection.
pub fn unresolved_workers_id(target: Option<&TargetId>) -> String {
    target.map_or_else(|| "workers-with-parent-unavailable".into(), |target| {
        format!("workers-with-parent-unavailable|m:{target}")
    })
}

/// A section's header and its threads.
type Group = (Option<Header>, Vec<ThreadKey>);

/// Whether a worker can be opened from its parent's agents panel.
pub(crate) fn worker_has_parent(state: &AppState, summary: &ThreadSummary) -> bool {
    summary.spawned_by.as_ref().is_some_and(|parent| state.key_of(parent).is_some())
}

/// The chosen order, with the floated threads on top: needs you, then unseen (D116).
pub(crate) fn row_order(state: &AppState, map: &AttentionMap, ordering: Ordering, a: &ThreadKey, b: &ThreadKey) -> std::cmp::Ordering {
    let title = |k: &ThreadKey| state.summary(k).map(|s| s.title.as_str()).unwrap_or("");
    let float = |k: &ThreadKey| {
        let d = display(state, map, k);
        if ordering.needs_first && d.attention.is_some() {
            0
        } else if ordering.unseen_first && d.unseen {
            1
        } else {
            2
        }
    };
    float(a).cmp(&float(b)).then_with(|| match ordering.order {
        Order::LastMessage => updated(state, b).cmp(&updated(state, a)),
        Order::AToZ => natural_cmp(title(a), title(b)),
        Order::ZToA => natural_cmp(title(b), title(a)),
    }).then_with(|| a.cmp(b))
}

/// The whole list. `filter` matches title and preview, case-insensitively; `open` expands
/// the Muted and Archived sections. Times are in the host's `zone`.
#[allow(clippy::too_many_arguments, reason = "the sidebar is a function of all of these")]
pub fn sections(state: &AppState, map: &AttentionMap, grouping: Grouping, ordering: Ordering, filter: &str, open: Open, now: i64, zone: time::Zone) -> Vec<Section> {
    let needle = filter.trim().to_lowercase();
    let selected = state.selected_thread();
    let text_matches = |s: &ThreadSummary| needle.is_empty() || s.title.to_lowercase().contains(&needle) || s.preview.to_lowercase().contains(&needle);
    // A native archive may settle while a worker gains a request on another
    // target. Keep the path to that worker visible even if HIRD already saw
    // an archive update for an ancestor.
    let mut request_ancestors = BTreeSet::new();
    for (key, attention) in &map.own {
        if *attention == Attention::BudgetReached { continue; }
        let mut current = key.clone();
        while let Some(parent) = state.summary(&current).and_then(|s| s.spawned_by.as_ref()).and_then(ThreadKey::from_address) {
            if !request_ancestors.insert(parent.clone()) { break; }
            current = parent;
        }
    }
    let protected_root = |key: &ThreadKey| {
        request_ancestors.contains(key) || map.own.get(key).is_some_and(|a| *a != Attention::BudgetReached)
    };
    let matches = |key: &ThreadKey, s: &ThreadSummary| !s.archived && (grouping.show_dismissed || !state.is_dismissed(key)) && text_matches(s);
    let age = |key: &ThreadKey| {
        RowRight::Age(state.summary(key).and_then(|s| time::secs(&s.updated_at)).map(|u| time::short_age(now - u)).unwrap_or_default())
    };
    let row = |key: &ThreadKey, right: RowRight, two_lines: bool| -> ThreadRow {
        let s = state.summary(key);
        // Every row outside Muted has a second line: the harness logo, then (in
        // git) the branch and the counts.
        let line2 = if two_lines { line2_of(state, key) } else { None };
        ThreadRow {
            key: key.clone(),
            title: s.map(|s| s.title.clone()).unwrap_or_default(),
            display: display(state, map, key),
            right,
            line2,
            selected: selected == Some(key),
            muted: state.is_muted(key, now),
            archived: s.is_some_and(|s| s.archived && (worker_family::is_worker(s) || !protected_root(key))),
            dismissed: state.is_dismissed(key),
        }
    };

    let mut out = Vec::new();

    // Resource coordinators, then Pinned, groups, and muted. There is no Needs-you section (D116): a thread that
    // needs the user floats to the top of its own group, and the title row's button (D117)
    // goes to it.
    let mut coordinators: Vec<ThreadKey> = Vec::new();
    let mut pinned: Vec<ThreadKey> = Vec::new();
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut muted: Vec<ThreadKey> = Vec::new();
    let mut archived: Vec<ThreadKey> = Vec::new();
    let mut settled: Vec<ThreadKey> = Vec::new();
    let mut unplaced_workers: BTreeMap<Option<TargetId>, Vec<ThreadKey>> = BTreeMap::new();
    let mut protected_workers = Vec::new();
    let mut ancestors = Ancestors::default();
    for (key, rec) in &state.threads {
        let s = &rec.summary;
        if s.resource_incident.is_some() && !s.archived {
            if text_matches(s) {
                if state.is_settled(key) && map.of(key).is_none() {
                    if !ordering.running_only || selected == Some(key) || shown_when_running_only(state, map, key, ordering) {
                        settled.push(key.clone());
                    }
                } else {
                    coordinators.push(key.clone());
                }
            }
            continue;
        }
        if worker_family::is_worker(s) {
            let kept = worker_family::kept(state, key);
            let (parent, ancestry) = ancestors.of(state, s);
            if (kept || ancestry != Ancestry::Linked) && worker_family::protected(state, map, key) {
                if text_matches(s) {
                    protected_workers.push(key.clone());
                }
                continue;
            }
            if !kept {
                if ancestry != Ancestry::Archived && parent == Some(Parent::Unavailable)
                    && text_matches(s) && (!ordering.running_only || selected == Some(key)
                        || shown_when_running_only(state, map, key, ordering))
                {
                    let parent_target = s.spawned_by.as_ref().and_then(|parent| parent.target());
                    unplaced_workers.entry(parent_target).or_default().push(key.clone());
                }
                // Workers with a listed parent live in its agents panel.
                continue;
            }
        }
        let retain = s.archived && protected_root(key);
        if s.archived && !retain {
            if text_matches(s) && !ordering.running_only {
                archived.push(key.clone());
            }
            continue;
        }
        if !(matches(key, s) || (retain || map.of(key).is_some()) && text_matches(s)) {
            continue;
        }
        // Where it would be listed: muted wins over pinned (a muted pinned thread stays in
        // Muted), and a settled thread stays in the ordinary group until read.
        let to_muted = !state.is_settled(key) && state.is_muted(key, now) && !retain && map.of(key).is_none();
        let to_pinned = !to_muted && !state.is_settled(key) && state.is_pinned(key);
        if ordering.running_only
            && !retain
            && !(ordering.pinned_visible && to_pinned)
            && selected != Some(key)
            && !shown_when_running_only(state, map, key, ordering)
            && !(s.origin_kind != hird_protocol::OriginKind::Hird && map.of(key).is_some())
        {
            continue;
        }
        // Keep completed, unread work visible until the user reads it.
        if state.is_settled(key) && !state.is_unseen(key) && !s.archived {
            settled.push(key.clone());
            continue;
        }
        // A blocked thread is never hidden: a muted (or dismissed) one that needs the user is
        // listed in its group until answered.
        if to_muted {
            muted.push(key.clone());
            continue;
        }
        if to_pinned {
            pinned.push(key.clone());
            continue;
        }
        let (id, header) = group_of(state, key, s, grouping);
        groups.entry(id).or_insert_with(|| (header, Vec::new())).1.push(key.clone());
    }
    let newest_first = |v: &mut Vec<ThreadKey>| v.sort_by(|a, b| updated(state, b).cmp(&updated(state, a)).then_with(|| a.cmp(b)));
    let children = state.threads.keys().any(|k| state.is_unseen(k)).then(|| state.children_index());
    let unseen_of = |keys: &[ThreadKey]| -> Vec<ThreadKey> {
        match &children {
            Some(children) => unseen_with_descendants_index(state, children, keys),
            None => Vec::new(),
        }
    };
    if !coordinators.is_empty() {
        coordinators.sort_by(|a, b| row_order(state, map, ordering, a, b));
        let unseen_keys = unseen_of(&coordinators);
        let rows: Vec<ThreadRow> = coordinators.iter().map(|k| row(k, age(k), true)).collect();
        out.push(Section {
            id: RESOURCE_COORDINATORS_ID.into(),
            kind: SectionKind::ResourceCoordinators,
            header: Some(simple_header(format!("Resource coordination · {}", rows.len()))),
            collapsed: false,
            count: rows.len(),
            unseen_keys,
            discovery: None,
            settled_rows: Vec::new(),
            rows,
        });
    }
    if !pinned.is_empty() {
        pinned.sort_by(|a, b| row_order(state, map, ordering, a, b));
        let unseen_keys = unseen_of(&pinned);
        let rows: Vec<ThreadRow> = pinned.iter().map(|k| row(k, age(k), true)).collect();
        out.push(Section {
            id: "pinned".into(),
            kind: SectionKind::Pinned,
            header: Some(simple_header(format!("Pinned · {}", rows.len()))),
            collapsed: false,
            count: rows.len(),
            unseen_keys,
            discovery: None,
            settled_rows: Vec::new(),
            rows,
        });
    }
    // A project whose thread discovery is off keeps its header when nothing is listed in it,
    // so that it can be turned on again there (P428).
    if grouping.project && needle.is_empty() && !ordering.running_only {
        for p in state.projects.iter().filter(|p| p.discovery == Some(false)) {
            if groups.values().any(|(h, _)| h.as_ref().and_then(|h| h.project.as_ref()) == Some(&p.id)) {
                continue;
            }
            let mut id = format!("g|p:{}", p.id);
            if grouping.machine {
                id.push_str(&format!("|m:{}", p.target));
            }
            let (connection, older, retry) = if grouping.machine { connection(state, &p.target) } else { (None, false, false) };
            let header = Header {
                left: p.name.clone(),
                machine: grouping.machine.then(|| state.target_name(&p.target)),
                connection,
                older_daemon: older,
                retry,
                temporary: false,
                folder: None,
                project: Some(p.id.clone()),
            };
            groups.insert(id, (Some(header), Vec::new()));
        }
    }
    let mut groups: Vec<(String, Group)> = groups.into_iter().collect();
    // Groups follow their most recent thread, whatever the order inside them.
    let latest = |keys: &[ThreadKey]| keys.iter().map(|k| updated(state, k)).max().unwrap_or(0);
    groups.sort_by(|a, b| latest(&b.1.1).cmp(&latest(&a.1.1)).then_with(|| a.0.cmp(&b.0)));
    for (id, (header, mut keys)) in groups {
        keys.sort_by(|a, b| row_order(state, map, ordering, a, b));
        let unseen_keys = unseen_of(&keys);
        let rows: Vec<_> = keys.iter().map(|k| row(k, age(k), true)).collect();
        out.push(Section { id, kind: SectionKind::Group, header, collapsed: false, count: rows.len(), unseen_keys, discovery: None, rows, settled_rows: Vec::new() });
    }
    let worker_section = |kind, id, name: String, mut keys: Vec<ThreadKey>| {
        keys.sort_by(|a, b| row_order(state, map, ordering, a, b));
        let unseen_keys = unseen_of(&keys);
        let rows: Vec<_> = keys.iter().map(|key| {
            let flags = match (state.is_muted(key, now), state.summary(key).is_some_and(|s| s.archived)) {
                (true, true) => Some("muted · archived"),
                (true, false) => Some("muted"),
                (false, true) => Some("archived"),
                (false, false) => None,
            };
            row(key, flags.map_or_else(|| age(key), RowRight::WorkerFlags), true)
        }).collect();
        let count = rows.len();
        Section {
            id,
            collapsed: kind == SectionKind::UnplacedWorkers && needle.is_empty(),
            kind,
            header: Some(simple_header(format!("{name} · {count}"))),
            count,
            unseen_keys,
            rows,
            discovery: None,
            settled_rows: Vec::new(),
        }
    };
    if !protected_workers.is_empty() {
        out.push(worker_section(SectionKind::ProtectedWorkers, "protected-workers".into(), "Workers with pending work".into(), protected_workers));
    }
    for (target, keys) in unplaced_workers {
        let id = unresolved_workers_id(target.as_ref());
        let name = if let Some(target) = target {
            let target_name = state.target_name(&target);
            if state.target(&target).is_some_and(|target| target.connected() && target.commands_current) {
                format!("Parent not found on {target_name}")
            } else {
                format!("Parent unavailable on {target_name}")
            }
        } else {
            "Parent unavailable".into()
        };
        out.push(worker_section(SectionKind::UnplacedWorkers, id, name, keys));
    }
    if !muted.is_empty() {
        newest_first(&mut muted);
        let unseen_keys = unseen_of(&muted);
        let count = muted.len();
        out.push(Section {
            id: "muted".into(),
            kind: SectionKind::Muted,
            header: Some(simple_header(format!("Muted · {count}"))),
            collapsed: !open.muted,
            rows: if open.muted {
                muted
                    .iter()
                    .map(|k| {
                        let right = match state.muted_until(k, now) {
                            Some(u) => RowRight::Until(time::until_label(now, u, zone)),
                            None => age(k),
                        };
                        row(k, right, false)
                    })
                    .collect()
            } else {
                Vec::new()
            },
            count,
            unseen_keys,
            discovery: None,
            settled_rows: Vec::new(),
        });
    }
    if !settled.is_empty() {
        newest_first(&mut settled);
        let unseen_keys = unseen_of(&settled);
        let count = settled.len();
        out.push(Section { id: "settled".into(), kind: SectionKind::Settled, header: None, collapsed: false, count, unseen_keys, rows: Vec::new(), settled_rows: settled.iter().map(|k| row(k, age(k), true)).collect(), discovery: None });
    }
    if !archived.is_empty() {
        newest_first(&mut archived);
        let unseen_keys = unseen_of(&archived);
        let count = archived.len();
        out.push(Section {
            id: "archived".into(),
            kind: SectionKind::Archived,
            header: Some(simple_header(format!("Archived · {count}"))),
            collapsed: !open.archived,
            rows: if open.archived { archived.iter().map(|k| row(k, age(k), true)).collect() } else { Vec::new() },
            count,
            unseen_keys,
            discovery: None,
            settled_rows: Vec::new(),
        });
    }
    out
}

pub const SETTINGS_LABEL: &str = "Settings";
pub const STATUS_LABEL: &str = "Usage and hub";
pub const USAGE_HEADING: &str = "Usage";
pub const HUB_HEADING: &str = "Hub";
pub const STORY_HEADING: &str = "Play the next moment of the story";
pub const STORY_STREAM: &str = "Stream a reply in this thread";
pub const STORY_UNREAD: &str = "Mark finished agents unread";
pub const STORY_RESET: &str = "Start the story again";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FooterAction {
    Updates,
    Demo,
}

impl FooterAction {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Updates => "status.components",
            Self::Demo => "shell.story",
        }
    }
}

pub fn footer_actions(outdated: usize, demo: bool) -> impl Iterator<Item = (FooterAction, String, Option<&'static str>)> {
    [
        (outdated > 0).then(|| (
            FooterAction::Updates,
            format!("{outdated} to update"),
            Some("Some of HIRD's components are older than this build. Show them"),
        )),
        demo.then(|| (FooterAction::Demo, "Play the story".into(), None)),
    ].into_iter().flatten()
}

/// The footer's hub line (D106): a connection icon — crossed out while the hub cannot be
/// reached — and the targets as counts only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubFooter {
    /// The window is attached to the hub.
    pub reachable: bool,
    /// Enabled targets that are connected.
    pub up: usize,
    /// Enabled targets that are not (hidden when 0).
    pub down: usize,
}

impl HubFooter {
    pub const fn label(self) -> &'static str {
        if self.reachable { "Hub running" } else { "The hub cannot be reached" }
    }

    pub const fn rail_help(self) -> &'static str {
        if self.reachable { "Usage and hub: hub running" } else { "Usage and hub: the hub cannot be reached" }
    }

    pub fn compact_counts(self) -> impl Iterator<Item = String> {
        [Some(format!("↑{}", self.up)), (self.down > 0).then(|| format!("↓{}", self.down))]
            .into_iter().flatten()
    }

    pub fn counts(self) -> String {
        format!("↑{} ↓{}", self.up, self.down)
    }
}

pub fn footer_targets(state: &AppState) -> impl Iterator<Item = String> + '_ {
    state.targets.iter().filter(|t| t.entry.enabled).map(|t| {
        let status = if t.connected() { "connected" } else { "not connected" };
        format!("{} · {status}", t.entry.name)
    })
}

/// The footer's hub line, from the state.
pub fn hub_footer(state: &AppState) -> HubFooter {
    let enabled = state.targets.iter().filter(|t| t.entry.enabled).count();
    let up = state.targets.iter().filter(|t| t.entry.enabled && t.connected()).count();
    HubFooter { reachable: state.hub.attached, up, down: enabled - up }
}

/// Rows must not jump under the pointer (D116): while the user is pointing into the list (or
/// has a row's menu open), a reorder is held back — each section keeps the order it was last
/// shown in, threads new to it go at its end, threads gone from it go — and the chosen order
/// returns once the pointer leaves the list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Steady {
    shown: BTreeMap<String, Vec<ThreadKey>>,
}

impl Steady {
    /// The sections to draw: `fresh` as computed, or, while `hold`, in the order last shown.
    pub fn apply(&mut self, mut fresh: Vec<Section>, hold: bool) -> Vec<Section> {
        if hold {
            for s in &mut fresh {
                let Some(before) = self.shown.get(&s.id) else { continue };
                let rank = |k: &ThreadKey| before.iter().position(|b| b == k).unwrap_or(usize::MAX);
                // A stable sort: new threads keep their fresh order among themselves, at the end.
                if let Some(caption) = s.discovery.as_ref().and_then(|d| d.caption_at) {
                    let (ordinary, discovered) = s.rows.split_at_mut(caption);
                    ordinary.sort_by_key(|r| rank(&r.key));
                    discovered.sort_by_key(|r| rank(&r.key));
                } else {
                    s.rows.sort_by_key(|r| rank(&r.key));
                }
                s.settled_rows.sort_by_key(|r| rank(&r.key));
            }
        }
        self.shown = fresh.iter().map(|s| (s.id.clone(), s.rows.iter().chain(&s.settled_rows).map(|r| r.key.clone()).collect())).collect();
        fresh
    }
}

/// The Needs-you button (D117): each press opens the next thread that needs the user,
/// cycling through those still unresolved, most recent first. A resolved thread leaves the
/// cycle; with none left the button is not drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NeedsCycle {
    last: Option<(ThreadKey, Option<hird_protocol::RequestId>)>,
}

impl NeedsCycle {
    /// The thread to open now, given the threads that need the user (as [`needs_you`] lists
    /// them); `None` when there are none.
    pub fn next(&mut self, waiting: &[NeedsYouEntry]) -> Option<ThreadKey> {
        self.next_entry(waiting).map(|e| e.key)
    }

    /// The entry to open now: a thread, or an inbox dialog ([`NeedsYouEntry::dialog`]).
    pub fn next_entry(&mut self, waiting: &[NeedsYouEntry]) -> Option<NeedsYouEntry> {
        if waiting.is_empty() {
            self.last = None;
            return None;
        }
        let at = self
            .last
            .as_ref()
            .and_then(|(k, d)| waiting.iter().position(|e| &e.key == k && &e.dialog == d))
            .map_or(0, |i| (i + 1) % waiting.len());
        let entry = waiting[at].clone();
        self.last = Some((entry.key.clone(), entry.dialog.clone()));
        Some(entry)
    }

    /// The button's tooltip: "Next thread that needs you (N)".
    pub fn tooltip(count: usize) -> String {
        format!("Next thread that needs you ({count})")
    }
}

/// One entry in the navigation menu when the sidebar header cannot fit all three controls.
pub struct NavigationEntry {
    pub id: &'static str,
    pub command: crate::commands::Cmd,
    pub label: String,
    pub enabled: bool,
}

pub fn navigation_entries(back: bool, forward: bool, needs: usize) -> [NavigationEntry; 3] {
    use crate::commands::Cmd;
    [
        NavigationEntry { id: "nav.back", command: Cmd::Back, label: "Back".into(), enabled: back },
        NavigationEntry { id: "nav.forward", command: Cmd::Forward, label: "Forward".into(), enabled: forward },
        NavigationEntry { id: "nav.needsNext", command: Cmd::NeedsNext, label: NeedsCycle::tooltip(needs.max(1)), enabled: needs > 0 },
    ]
}

/// The New button's menu (P607): **Thread**, then **Project** with one entry per target.
/// Choosing a target opens Create project on it.
pub const NEW_THREAD_ID: &str = "new.thread";
pub const NEW_THREAD_LABEL: &str = "Thread";
pub const NEW_PROJECT_ID: &str = "new.project";
pub const NEW_PROJECT_LABEL: &str = "Project";
/// The New button's tooltip and accessible description.
pub const NEW_TIP: &str = "New thread or project";
/// Label for global and section-level Mark all as read.
pub const MARK_ALL_READ: &str = "Mark all as read";
/// Every thread currently marked unseen, across all targets, groups, and workers — including
/// threads whose target's list has not loaded yet (the mark lives in the view preferences).
/// Collects keys; call it on click, and use [`unseen_count`] to decide visibility per frame.
pub fn all_unseen_keys(state: &AppState) -> Vec<ThreadKey> {
    state.view.iter().filter(|(_, v)| v.unseen).map(|(k, _)| k.clone()).collect()
}
/// How many threads [`all_unseen_keys`] would return, without allocating.
pub fn unseen_count(state: &AppState) -> usize {
    state.view.values().filter(|v| v.unseen).count()
}
/// Collects unseen threads among `roots` and all their descendant workers (including nested
/// sub-workers and harness subagents), skipping workers explicitly kept as standalone threads
/// (which belong to their own sidebar section).
pub(crate) fn unseen_with_descendants_index(
    state: &AppState,
    children: &BTreeMap<hird_protocol::Address, Vec<ThreadKey>>,
    roots: &[ThreadKey],
) -> Vec<ThreadKey> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<(ThreadKey, bool)> = roots.iter().cloned().map(|k| (k, true)).collect();
    while let Some((key, is_root)) = stack.pop() {
        // A kept worker reached as a child belongs to its own section; skip it without
        // marking it seen, so its own root entry (it may be a root of this same section)
        // still walks it and its descendants.
        if !is_root && worker_family::kept(state, &key) {
            continue;
        }
        if !seen.insert(key.clone()) {
            continue;
        }
        if state.is_unseen(&key) {
            out.push(key.clone());
        }
        if let Some(kids) = children.get(&key.address()) {
            for kid in kids {
                if !seen.contains(kid) {
                    stack.push((kid.clone(), false));
                }
            }
        }
    }
    out
}
/// Convenience wrapper when no prebuilt `children_index` is in scope.
pub(crate) fn unseen_with_descendants(state: &AppState, roots: &[ThreadKey]) -> Vec<ThreadKey> {
    if roots.is_empty() || !state.threads.keys().any(|k| state.is_unseen(k)) {
        return Vec::new();
    }
    let children = state.children_index();
    unseen_with_descendants_index(state, &children, roots)
}
/// Tooltip for the global Mark all as read icon button.
pub fn mark_all_read_tooltip(count: usize) -> String {
    if count > 0 { format!("{MARK_ALL_READ} ({count})") } else { MARK_ALL_READ.to_owned() }
}
/// Why **Project** has no targets to offer.
pub const NO_TARGETS: &str = "Add a machine in Settings first";

/// One target under **Project** in the New menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewProjectTarget {
    pub target: TargetId,
    /// The target's display name.
    pub label: String,
    /// Why it cannot be chosen now: its off detail, or "Offline". `None` when connected.
    pub reason: Option<String>,
}

impl NewProjectTarget {
    /// The menu action id: `new.project:<target>`.
    pub fn id(&self) -> String {
        format!("{NEW_PROJECT_ID}:{}", self.target)
    }
}

/// The targets offered under **Project**, in the hub's order. A target must be connected: the
/// dialog browses its folders.
pub fn new_project_targets(state: &AppState) -> Vec<NewProjectTarget> {
    state
        .targets
        .iter()
        .map(|t| NewProjectTarget {
            target: t.entry.id.clone(),
            label: t.entry.name.to_string(),
            reason: (!t.connected()).then(|| t.off_detail().map_or_else(|| "Offline".to_owned(), str::to_owned)),
        })
        .collect()
}

/// The target a `new.project:<target>` action names, when it is still offered and connected.
pub fn new_project_choice(state: &AppState, id: &str) -> Option<TargetId> {
    let target = id.strip_prefix(NEW_PROJECT_ID)?.strip_prefix(':')?;
    new_project_targets(state).into_iter().find(|t| t.target.as_str() == target && t.reason.is_none()).map(|t| t.target)
}

#[cfg(test)]
mod new_menu_tests {
    use hird_protocol::TargetId;
    use hird_protocol::attach::TargetEntry;
    use serde_json::json;

    use crate::state::AppState;

    fn entry(id: &str, name: &str, enabled: bool, status: &str, detail: Option<&str>) -> TargetEntry {
        let state = json!({ "status": status, "detail": detail });
        serde_json::from_value(json!({ "id": id, "name": name, "transport": { "kind": "local" }, "enabled": enabled, "state": state })).unwrap()
    }

    /// P607: Project lists every target by name; an offline or turned-off one is shown,
    /// disabled, with why, and cannot be chosen.
    #[test]
    fn new_menu_offers_project_on_each_target() {
        let mut s = AppState::new();
        assert!(super::new_project_targets(&s).is_empty());
        s.set_targets(vec![
            entry("a", "arch", true, "connected", None),
            entry("b", "devbox", true, "offline", None),
            entry("c", "laptop", false, "disabled", Some("Turned off when the hub moved")),
        ]);
        let targets = super::new_project_targets(&s);
        let rows: Vec<_> = targets.iter().map(|t| (t.id(), t.label.as_str(), t.reason.as_deref())).collect();
        assert_eq!(rows, [
            ("new.project:a".to_owned(), "arch", None),
            ("new.project:b".to_owned(), "devbox", Some("Offline")),
            ("new.project:c".to_owned(), "laptop", Some("Turned off when the hub moved")),
        ]);
        assert_eq!(super::new_project_choice(&s, "new.project:a"), Some(TargetId::new("a")));
        assert_eq!(super::new_project_choice(&s, "new.project:b"), None, "offline: not chosen");
        assert_eq!(super::new_project_choice(&s, "new.project:zz"), None, "gone: not chosen");
        assert_eq!(super::new_project_choice(&s, "new.thread"), None);
    }
}

#[cfg(test)]
mod moved_off_tests {
    use serde_json::json;
    use hird_protocol::TargetId;
    use hird_protocol::attach::TargetEntry;

    use crate::attention::Mark;
    use crate::state::AppState;

    const WHY: &str = "Turned off when the hub moved to tower: On my-pc: reachable only by a hub on that PC. Turn it back on, or set a route to it.";

    fn entry(id: &str, name: &str, transport: serde_json::Value, enabled: bool, state: serde_json::Value) -> TargetEntry {
        serde_json::from_value(json!({ "id": id, "name": name, "transport": transport, "enabled": enabled, "state": state })).unwrap()
    }

    /// P441: a target the hub's move turned off says so, and why, wherever it appears — never
    /// a bare "off" or "offline". One the user turned off stays "off".
    #[test]
    fn a_target_the_hubs_move_turned_off_says_why_everywhere() {
        let mut s = AppState::new();
        s.set_targets(vec![
            entry("hub", "tower", json!({ "kind": "local" }), true, json!({ "status": "connected" })),
            entry("win", "LAPTOP-LEANDRO", json!({ "kind": "windowsInterop", "exe": "/mnt/c/HIRD/hird.exe" }), false, json!({ "status": "disabled", "detail": WHY })),
            entry("box", "box", json!({ "kind": "ssh", "host": "box" }), false, json!({ "status": "disabled", "detail": WHY })),
            entry("deb", "Debian on LAPTOP-LEANDRO", json!({ "kind": "wsl", "distro": "Debian" }), false, json!({ "status": "disabled" })),
        ]);
        let id = |s: &str| TargetId::new(s);

        // Sidebar: the machine's header.
        let (mark_word, _, retry) = super::connection(&s, &id("win"));
        assert_eq!(mark_word.map(|(_, w)| w).as_deref(), Some(WHY));
        assert!(!retry, "nothing to retry: it is off");
        assert_eq!(super::connection(&s, &id("deb")).0.map(|(_, w)| w).as_deref(), Some("off"));

        // Settings → Targets: the Windows row and the SSH row.
        let v = crate::settings::targets_view(&s);
        assert_eq!(v.local.as_ref().map(|l| l.0.as_str()), Some("hub"));
        assert!(s.target(&id("hub")).unwrap().hosts_hub() && !s.target(&id("win")).unwrap().hosts_hub(), "the hub's machine is a badge, not a name");
        let win = &v.windows[0];
        assert_eq!((win.mark, win.line.as_str()), (Mark::Off, format!("Off · {WHY}").as_str()));
        let ssh = &v.ssh[0];
        assert_eq!(ssh.line, format!("Off · {WHY}"));

        // The composer, starting a thread there.
        assert_eq!(crate::header::composer_connection_notice(&s, &id("win")).as_deref(), Some(format!("Target LAPTOP-LEANDRO: {WHY}").as_str()));
        assert_eq!(crate::header::composer_connection_notice(&s, &id("deb")), None, "turned off by the user: the composer says nothing new");
    }
}

/// Bounds of an anchored surface, in logical points.
#[derive(Clone, Copy)]
pub struct SurfaceRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Place a measured surface below its anchor, flipping it above when needed.
pub fn anchored_surface(window: SurfaceRect, anchor: SurfaceRect, size: [f32; 2], right_aligned: bool) -> [f32; 2] {
    use crate::design::space;
    let [width, height] = size;
    let gap = if anchor.width == 0.0 && anchor.height == 0.0 { 0.0 } else { space::XS };
    let bottom = window.top + window.height - space::S;
    let mut y = anchor.top + anchor.height + gap;
    if y + height > bottom {
        y = anchor.top - gap - height;
    }
    let x = if right_aligned { anchor.left + anchor.width - width } else { anchor.left };
    [
        x.min(window.left + window.width - space::S - width).max(window.left + space::S),
        y.min(bottom - height).max(window.top + space::S),
    ]
}

pub struct UsagePopover {
    pub content_width: f32,
    pub max_content_height: f32,
    pub body_position: Option<[f32; 2]>,
}

pub fn usage_popover(body: Option<SurfaceRect>) -> UsagePopover {
    use crate::design::{space, usage};
    let room = 2.0 * usage::POPOVER_BODY_INSET;
    let Some(body) = body else {
        return UsagePopover { content_width: usage::POPOVER, max_content_height: f32::INFINITY, body_position: None };
    };
    UsagePopover {
        content_width: (body.width - room).clamp(1.0, usage::POPOVER),
        max_content_height: (body.height - room).max(1.0),
        body_position: Some([body.left + space::S, body.top + space::S]),
    }
}

#[cfg(test)]
mod mark_all_read_tests {
    use std::collections::BTreeMap;

    use crate::key::ThreadKey;
    use crate::state::AppState;

    /// A worker kept as a thread in its parent's own section is still marked read with the
    /// section, and so is its own worker, whichever of the two roots is walked first.
    #[test]
    fn kept_worker_in_its_parents_section_is_covered_in_either_order() {
        let mut s = AppState::new();
        let (parent, kept, grandchild) = (ThreadKey::new("a", "p"), ThreadKey::new("a", "k"), ThreadKey::new("a", "g"));
        for k in [&kept, &grandchild] {
            s.view.entry(k.clone()).or_default().unseen = true;
        }
        s.view.entry(kept.clone()).or_default().kept_as_thread = true;
        let children = BTreeMap::from([(parent.address(), vec![kept.clone()]), (kept.address(), vec![grandchild.clone()])]);
        for roots in [vec![kept.clone(), parent.clone()], vec![parent.clone(), kept.clone()]] {
            let mut out = super::unseen_with_descendants_index(&s, &children, &roots);
            out.sort();
            assert_eq!(out, vec![grandchild.clone(), kept.clone()], "roots {roots:?}");
        }
        // Reached only as a child (its own section is elsewhere), the kept worker is skipped.
        assert!(super::unseen_with_descendants_index(&s, &children, std::slice::from_ref(&parent)).is_empty());
    }

    /// Global mark-all covers threads whose target's list has not loaded (unindexed).
    #[test]
    fn global_unseen_includes_unindexed_threads() {
        let mut s = AppState::new();
        let k = ThreadKey::new("later", "t");
        s.view.entry(k.clone()).or_default().unseen = true;
        assert_eq!(super::all_unseen_keys(&s), vec![k]);
        assert_eq!(super::unseen_count(&s), 1);
    }
}
