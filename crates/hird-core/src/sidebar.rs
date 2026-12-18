//! The sidebar (docs/design/screens.md, revision 5): **one flat list** of one-line thread rows
//! under quiet sticky section headers. No tree. "Needs you · N" comes first, "Muted · N" last
//! (collapsed). Grouping is any combination of Project, Machine, and Worktree, always in that
//! order (cross-machine-projects): a project is every registration sharing a P481 repository
//! identity, on whichever machines; whatever is ticked composes the header text, and with
//! nothing ticked there are no headers, newest first (docs/05-threads.md#sidebar-grouping).
//! Grouping by tag stands alone: one section per tag in the tag list's order, then "No tag"
//! (docs/05-threads.md#tags).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use hird_protocol::attach::ConnectionStatus;
use hird_protocol::{TargetId, ThreadSummary};

use crate::attention::{Attention, AttentionMap, Mark, ThreadDisplay, display, target_mark};
use crate::key::ThreadKey;
use crate::state::AppState;
use crate::time;
use crate::worker_family::{self, Ancestors, Ancestry, Parent};

/// The grouping checkboxes — Machine, Project and Worktree, which compose, or Tag, which stands
/// alone — plus "Show dismissed" and "Show older". (Archived threads have their own section,
/// D93; there is no "Show archived" switch.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Grouping {
    /// Group by machine (target).
    pub machine: bool,
    /// Group by project.
    pub project: bool,
    /// Group by worktree.
    pub worktree: bool,
    /// Group by tag: one section per tag, then "No tag"; a thread with several tags is listed
    /// under each. Turning it on turns the three levels above off, and turning one of them on
    /// turns this off ([`Grouping::set`]).
    pub tag: bool,
    /// Dismissed threads are listed too.
    pub show_dismissed: bool,
    /// Reveal older-session paging and results.
    pub show_older: bool,
}

impl Default for Grouping {
    fn default() -> Self {
        // Each row carries its branch, so sections are per project by default.
        Self { machine: true, project: true, worktree: false, tag: false, show_dismissed: false, show_older: false }
    }
}

/// A grouping level of the Group menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Machine,
    Project,
    Worktree,
    Tag,
}

impl Grouping {
    /// Ticks or unticks a level. Tag excludes the other three: ticking it clears them, and
    /// ticking one of them clears Tag.
    pub fn set(&mut self, level: Level, on: bool) {
        match level {
            Level::Machine => self.machine = on,
            Level::Project => self.project = on,
            Level::Worktree => self.worktree = on,
            Level::Tag => self.tag = on,
        }
        if on {
            if level == Level::Tag {
                self.machine = false;
                self.project = false;
                self.worktree = false;
            } else {
                self.tag = false;
            }
        }
    }

    /// Flips a level ([`Grouping::set`]).
    pub fn toggle(&mut self, level: Level) {
        let on = match level {
            Level::Machine => self.machine,
            Level::Project => self.project,
            Level::Worktree => self.worktree,
            Level::Tag => self.tag,
        };
        self.set(level, !on);
    }

    /// Whether any level is ticked (sections have headers).
    pub fn any(&self) -> bool {
        self.machine || self.project || self.worktree || self.tag
    }
}

/// The id prefix of a tag's section (`g|tag:<id>`; "No tag" is `g|tag:`).
pub const TAG_GROUP_PREFIX: &str = "g|tag:";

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
    /// A desktop heading for a project's sections (by its key, `projects::Project::key`):
    /// its machines, or its worktrees (cross-machine-projects).
    Project(String),
    /// A desktop heading for a machine's sections: under a project heading, that project's
    /// worktrees on it; without the project level, everything on it.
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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
    /// The tag the section is (grouping by tag), for its colour mark and description; `None`
    /// for "No tag" and every other section.
    pub tag: Option<String>,
    /// The machine.
    pub machine: Option<String>,
    /// The machine's connection, shown only when it is not connected: mark and word.
    pub connection: Option<(Mark, String)>,
    /// The machine's daemon is older (a small warning mark).
    pub older_daemon: bool,
    /// Offer Retry.
    pub retry: bool,
    /// The project's key while grouping by project (`projects::Project::key`; for a temporary
    /// folder `t:<target>:<folder>`): every section of one project shares it.
    pub identity: Option<String>,
    /// The one machine the section is on, when it is on one.
    pub target: Option<TargetId>,
    /// A registration of the project, whose icon the header draws.
    pub icon: Option<String>,
    /// The section's machine is named by a heading (grouping by machine), so its rows do not
    /// repeat it.
    pub machine_named: bool,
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
    Header { left, ..Header::default() }
}

pub fn machine_fold_key(target: &TargetId) -> String {
    format!("machine:{target}")
}

/// The fold key of a project heading (cross-machine-projects).
pub fn project_fold_key(project: &str) -> String {
    format!("project:{project}")
}

/// The fold key of a machine sub-heading under a project heading.
pub fn project_machine_fold_key(project: &str, target: &TargetId) -> String {
    format!("project:{project}|machine:{target}")
}

/// The key a heading (project, machine) remembers its fold under: its id without the
/// discovered-projects scope. Other sections fold by their id.
pub fn fold_key(section: &Section) -> String {
    match section.kind {
        SectionKind::Project(_) | SectionKind::Machine(_) => {
            section.id.strip_prefix(DISCOVERED_SCOPE).unwrap_or(&section.id).to_owned()
        }
        _ => section.id.clone(),
    }
}

const DISCOVERED_SCOPE: &str = "discovered:";

/// How many sticky headings stand above `section` on the desktop: a project heading over its
/// machines, a machine sub-heading over its worktrees (Project › Machine › Worktree,
/// cross-machine-projects). 0 for a top-level section.
pub fn heading_depth(grouping: Grouping, section: &Section) -> usize {
    let project_heads = grouping.project && (grouping.machine || grouping.worktree);
    let machine_heads = grouping.machine && grouping.worktree;
    match section.kind {
        SectionKind::Machine(_) => usize::from(grouping.project && project_heads),
        SectionKind::Group if section.header.is_some() => usize::from(project_heads) + usize::from(machine_heads),
        _ => 0,
    }
}

/// Whether `section`'s heading names a machine: a machine heading, or (machine is the last
/// level ticked) a group named by its machine. Such a heading is led by the monitor glyph.
pub fn heading_names_machine(grouping: Grouping, section: &Section) -> bool {
    match section.kind {
        SectionKind::Machine(_) => true,
        SectionKind::Group => section.header.is_some() && grouping.machine && !grouping.worktree && !grouping.tag,
        _ => false,
    }
}

/// The project key and the machine of a group (the machine only while grouping by machine).
fn group_keys(state: &AppState, grouping: Grouping, s: &Section) -> Option<(Option<String>, Option<TargetId>)> {
    let h = s.header.as_ref()?;
    let target = || {
        h.target.clone()
            .or_else(|| h.folder.as_ref().map(|(target, _)| target.clone()))
            .or_else(|| h.project.as_deref().and_then(|id| state.project(id)).map(|p| p.target.clone()))
            .or_else(|| s.rows.first().or_else(|| s.settled_rows.first()).map(|r| r.key.target.clone()))
            .or_else(|| s.discovery.as_ref()?.action_keys.first().map(|k| k.target.clone()))
    };
    let project = if grouping.project { Some(h.identity.clone()?) } else { None };
    let machine = if grouping.machine { Some(target()?) } else { None };
    Some((project, machine))
}

/// The heading of a machine: its name and connection (offline, older daemon, Retry).
fn machine_header(state: &AppState, target: &TargetId) -> Header {
    let (connection, older_daemon, retry) = connection(state, target);
    Header { left: state.target_name(target), connection, older_daemon, retry, target: Some(target.clone()), ..Header::default() }
}

fn heading(id: String, kind: SectionKind, header: Header, collapsed: bool, children: &[Section]) -> Section {
    let holds = |c: &Section| c.kind == SectionKind::Group || matches!(c.kind, SectionKind::Machine(_)) && c.collapsed;
    Section {
        id,
        kind,
        header: Some(header),
        collapsed,
        // Its groups', and those of a folded machine under it (whose groups are not listed).
        count: children.iter().filter(|c| holds(c)).map(|c| c.count).sum(),
        unseen_keys: children.iter().filter(|c| holds(c)).flat_map(|c| c.unseen_keys.iter().cloned()).collect(),
        rows: Vec::new(),
        settled_rows: Vec::new(),
        discovery: None,
    }
}

/// Arrange the desktop list as **Project › Machine › Worktree** (cross-machine-projects): with
/// two or more levels ticked, each level but the last becomes a heading above the sections it
/// holds — a project heading (icon, the project's name) over its machines' or worktrees'
/// sections, a machine sub-heading (its connection) over its worktrees. Groups keep their ids
/// and action scopes; headings follow their sections' first appearance. Search passes no folds
/// so matching rows remain visible.
pub fn desktop_sections(
    state: &AppState,
    grouping: Grouping,
    sections: Vec<Section>,
    folded: Option<&std::collections::BTreeSet<String>>,
) -> Vec<Section> {
    let levels = usize::from(grouping.project) + usize::from(grouping.machine) + usize::from(grouping.worktree);
    if levels < 2 {
        return sections;
    }
    let project_heads = grouping.project;
    let machine_heads = grouping.machine && grouping.worktree;
    let is_folded = |key: &str| folded.is_some_and(|f| f.contains(key));

    // A run of groups, in first-appearance order: project → machine → groups.
    type Run = Vec<(Option<String>, Vec<(Option<TargetId>, Vec<Section>)>)>;
    let mut out = Vec::new();
    let mut run: Run = Vec::new();
    let mut scope = "";
    let flush = |run: &mut Run, out: &mut Vec<Section>, scope: &str| {
        for (project, machines) in run.drain(..) {
            let mut block = Vec::new();
            for (machine, mut groups) in machines {
                for g in &mut groups {
                    let Some(h) = g.header.as_mut() else { continue };
                    // The group is named by the last level only: its worktree, or (Project ›
                    // Machine) its machine.
                    let count = format!(" · {}", g.count);
                    let folded_count = g.collapsed && g.count > 0 && h.left.ends_with(&count);
                    let bare = if folded_count { &h.left[..h.left.len() - count.len()] } else { h.left.as_str() };
                    let name = if grouping.worktree {
                        // Its branch is the last part of `project · branch`.
                        g.id.find("|b:").map_or_else(|| "No worktree".to_owned(), |_| bare.rsplit(" · ").next().unwrap_or(bare).to_owned())
                    } else if let Some(target) = &machine {
                        state.target_name(target)
                    } else {
                        bare.to_owned()
                    };
                    h.left = if g.collapsed && g.count > 0 { format!("{name}{count}") } else { name };
                    if machine_heads || !grouping.worktree {
                        h.machine = None;
                    }
                    if machine_heads {
                        h.connection = None;
                        h.older_daemon = false;
                        h.retry = false;
                    }
                }
                match (&machine, &project) {
                    (Some(target), _) if machine_heads => {
                        let key = match &project {
                            Some(p) => project_machine_fold_key(p, target),
                            None => machine_fold_key(target),
                        };
                        let mut header = machine_header(state, target);
                        header.identity.clone_from(&project);
                        // The registration on this machine, for its items (P428, P628).
                        header.project = groups.iter().find_map(|g| g.header.as_ref()?.project.clone());
                        header.folder = groups.iter().find_map(|g| g.header.as_ref()?.folder.clone());
                        let collapsed = is_folded(&key);
                        block.push(heading(format!("{scope}{key}"), SectionKind::Machine(target.clone()), header, collapsed, &groups));
                        if !collapsed {
                            block.extend(groups);
                        }
                    }
                    _ => block.extend(groups),
                }
            }
            match project.filter(|_| project_heads) {
                Some(key) => {
                    let first = block.iter().find_map(|s| s.header.as_ref().filter(|_| s.kind == SectionKind::Group));
                    let regs = state.registrations_of_key(&key);
                    let left = regs.first().map(|p| state.project_name(p).to_owned())
                        .or_else(|| first.map(|h| h.left.clone()))
                        .unwrap_or_default();
                    let left = first.filter(|h| h.temporary).and_then(|h| h.folder.as_ref()).map_or(left, |(_, f)| f.clone());
                    let temporary = first.is_some_and(|h| h.temporary);
                    let header = Header {
                        left,
                        temporary,
                        folder: first.filter(|h| h.temporary).and_then(|h| h.folder.clone()),
                        identity: Some(key.clone()),
                        icon: regs.first().map(|p| p.id.clone()),
                        // A registration's own items (P428, P628, Show older) are on its
                        // machine's section under this heading, never here.
                        project: None,
                        target: (regs.len() == 1).then(|| regs[0].target.clone())
                            .or_else(|| first.and_then(|h| h.folder.as_ref().map(|(t, _)| t.clone()))),
                        ..Header::default()
                    };
                    let fold = project_fold_key(&key);
                    let collapsed = is_folded(&fold);
                    out.push(heading(format!("{scope}{fold}"), SectionKind::Project(key), header, collapsed, &block));
                    if !collapsed {
                        out.extend(block);
                    }
                }
                None => out.extend(block),
            }
        }
    };
    for s in sections {
        if s.kind == SectionKind::Group && let Some((project, machine)) = group_keys(state, grouping, &s) {
            let at = match run.iter().position(|(p, _)| *p == project) {
                Some(at) => at,
                None => {
                    run.push((project, Vec::new()));
                    run.len() - 1
                }
            };
            let machines = &mut run[at].1;
            match machines.iter_mut().find(|(m, _)| *m == machine) {
                Some((_, groups)) => groups.push(s),
                None => machines.push((machine, vec![s])),
            }
        } else {
            flush(&mut run, &mut out, scope);
            if s.kind == SectionKind::DiscoveredProjects {
                scope = DISCOVERED_SCOPE;
            }
            out.push(s);
        }
    }
    flush(&mut run, &mut out, scope);
    out
}

/// The collapsed strip's sections (cross-machine-projects): one per project, whichever machines
/// its groups are on — a project's several groups are folded into one section of kind
/// [`SectionKind::Project`], under the project heading's id and fold key, its rows in the chosen
/// order. Other sections are as they are.
pub fn strip_sections(
    state: &AppState,
    map: &AttentionMap,
    grouping: Grouping,
    ordering: Ordering,
    sections: Vec<Section>,
    folded: &std::collections::BTreeSet<String>,
) -> Vec<Section> {
    if !grouping.project || !(grouping.machine || grouping.worktree) {
        return sections;
    }
    // A project with one group keeps it as it is (its id, fold and discovery); only a project
    // whose groups are on several machines (or worktrees) is folded into one.
    let key_of = |s: &Section| (s.kind == SectionKind::Group).then(|| s.header.as_ref()?.identity.clone()).flatten();
    let mut groups: HashMap<String, usize> = HashMap::new();
    for s in &sections {
        if let Some(key) = key_of(s) {
            *groups.entry(key).or_default() += 1;
        }
    }
    let mut out: Vec<Section> = Vec::with_capacity(sections.len());
    let mut at: HashMap<String, usize> = HashMap::new();
    for mut s in sections {
        let key = key_of(&s).filter(|k| groups.get(k).is_some_and(|n| *n > 1));
        let Some(key) = key else {
            out.push(s);
            continue;
        };
        if let Some(&i) = at.get(&key) {
            let base = &mut out[i];
            base.count += s.count;
            base.unseen_keys.append(&mut s.unseen_keys);
            base.rows.append(&mut s.rows);
            base.settled_rows.append(&mut s.settled_rows);
            base.discovery = None;
            continue;
        }
        let fold = project_fold_key(&key);
        if let Some(h) = s.header.as_mut() {
            let regs = state.registrations_of_key(&key);
            if let Some(first) = regs.first() {
                h.left = state.project_name(first).to_owned();
                h.icon = Some(first.id.clone());
            } else {
                h.left = h.left.split(" · ").next().unwrap_or(&h.left).to_owned();
            }
            h.machine = None;
            h.connection = None;
            h.retry = false;
            h.older_daemon = false;
            // Its registrations' own items stay with their machines.
            h.project = None;
            h.target = None;
        }
        s.collapsed = folded.contains(&fold);
        s.id = fold;
        s.kind = SectionKind::Project(key.clone());
        at.insert(key, out.len());
        out.push(s);
    }
    for s in &mut out {
        if matches!(s.kind, SectionKind::Project(_)) {
            sort_by_row_order(state, map, ordering, &mut s.rows, |r| &r.key);
            if s.collapsed {
                s.rows.clear();
            }
        }
    }
    out
}

/// The machines a project is on, by name, for the strip's tooltip: `devbox, local`.
pub fn project_machines(state: &AppState, key: &str) -> String {
    let mut names: Vec<String> = state.registrations_of_key(key).into_iter().map(|p| state.target_name(&p.target)).collect();
    names.dedup();
    names.join(", ")
}

/// The id of the Offline heading, also its fold key.
pub const OFFLINE_ID: &str = "offline";

/// The machines a block of sections is on: its threads' and, for a project, every machine
/// it has a registration on.
fn block_machines<'a>(state: &'a AppState, block: &'a [Section]) -> BTreeSet<&'a TargetId> {
    let mut machines = BTreeSet::new();
    for s in block {
        machines.extend(s.rows.iter().chain(&s.settled_rows).map(|r| &r.key.target));
        if let Some(d) = &s.discovery {
            machines.extend(d.action_keys.iter().map(|k| &k.target));
        }
        if let Some(h) = &s.header {
            machines.extend(h.target.iter());
            machines.extend(h.folder.iter().map(|(t, _)| t));
            if let Some(key) = h.identity.as_deref() {
                machines.extend(state.registrations_of_key(key).into_iter().map(|p| &p.target));
            }
        }
    }
    machines
}

/// P621: a project moves under one **Offline** heading, after the other groups (before
/// Discovered projects and the trailing Muted, Settled and Archived), only when **every**
/// machine it is on is disconnected (cross-machine-projects); otherwise its machine's own
/// sub-heading says so. Without the project level, a machine heading already says it is
/// offline; with neither, a group moves when all of its threads' machines are disconnected.
/// `collapsed` folds the heading to itself.
pub fn offline_sections(state: &AppState, grouping: Grouping, sections: Vec<Section>, collapsed: bool) -> Vec<Section> {
    if !grouping.project && (grouping.machine || !grouping.worktree) {
        return sections;
    }
    let offline = |block: &[Section]| {
        let machines = block_machines(state, block);
        !machines.is_empty() && machines.iter().all(|t| state.target(t).is_some_and(|t| !t.connected()))
    };
    // The identity a section belongs to, when it is part of a project's block.
    let identity = |s: &Section| -> Option<String> {
        match &s.kind {
            SectionKind::Project(key) => Some(key.clone()),
            SectionKind::Machine(_) | SectionKind::Group => s.header.as_ref()?.identity.clone(),
            _ => None,
        }
    };
    let mut before = Vec::with_capacity(sections.len());
    let mut moved = Vec::new();
    let mut after = Vec::new();
    let mut block: Vec<Section> = Vec::new();
    let mut block_key: Option<String> = None;
    let mut blocks = 0;
    let mut close = |block: &mut Vec<Section>, before: &mut Vec<Section>, moved: &mut Vec<Section>| {
        if block.is_empty() {
            return;
        }
        if offline(block) {
            blocks += 1;
            moved.append(block);
        } else {
            before.append(block);
        }
    };
    for s in sections {
        // Discovered projects' folders and everything after them stay where they are.
        if !after.is_empty() || matches!(s.kind, SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions
            | SectionKind::Muted | SectionKind::Settled | SectionKind::Archived) {
            close(&mut block, &mut before, &mut moved);
            after.push(s);
            continue;
        }
        let key = if grouping.project { identity(&s) } else { None };
        let groupish = matches!(s.kind, SectionKind::Group | SectionKind::Project(_) | SectionKind::Machine(_));
        if groupish && key.is_some() && key == block_key && !matches!(s.kind, SectionKind::Project(_)) {
            block.push(s);
            continue;
        }
        close(&mut block, &mut before, &mut moved);
        if groupish && (key.is_some() || s.kind == SectionKind::Group) {
            block_key = key;
            block.push(s);
        } else {
            block_key = None;
            before.push(s);
        }
    }
    close(&mut block, &mut before, &mut moved);
    if !moved.is_empty() {
        let unseen_keys = moved.iter().flat_map(|c| c.unseen_keys.iter().cloned()).collect();
        before.push(Section {
            id: OFFLINE_ID.into(),
            kind: SectionKind::Offline,
            header: Some(simple_header("Offline".into())),
            collapsed,
            count: blocks,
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
    Some(line2_from(state, key, state.summary(key)?))
}

/// [`line2_of`] from the summary already in hand.
fn line2_from(state: &AppState, key: &ThreadKey, s: &ThreadSummary) -> Line2 {
    let kind = state.target(&key.target).and_then(|t| t.provider(&s.instance)).map(|p| p.kind.to_string());
    line2_with_kind(kind, s)
}

fn line2_with_kind(kind: Option<String>, s: &ThreadSummary) -> Line2 {
    match &s.git {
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
    }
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

/// Writes the section id a thread is listed under into `id`, avoiding intermediate allocations:
/// `g|p:<project key>|m:<machine>|b:<worktree>`, each part while its level is ticked, in that
/// order (cross-machine-projects).
fn write_group_id(state: &AppState, key: &ThreadKey, s: &ThreadSummary, g: Grouping, id: &mut String) {
    id.clear();
    id.push('g');
    if g.project {
        match state.project_of_summary(key, s) {
            Some(p) => {
                id.push_str("|p:");
                match &p.identity {
                    Some(identity) => {
                        id.push('@');
                        id.push_str(identity);
                    }
                    None => id.push_str(&p.id),
                }
            }
            None if let Some((wire, _)) = user_project_ref(s) => {
                id.push_str("|p:");
                id.push_str(key.target.as_str());
                id.push('/');
                id.push_str(wire);
            }
            None => {
                id.push_str("|t:");
                id.push_str(key.target.as_str());
                id.push(':');
                id.push_str(s.cwd.as_str());
            }
        }
    }
    if g.machine {
        id.push_str("|m:");
        id.push_str(key.target.as_str());
    }
    if g.worktree
        && let Some(b) = branch_of(state, key, s)
    {
        id.push_str("|b:");
        id.push_str(&b);
    }
}

/// The section a thread is listed under, and its header.
fn group_of(state: &AppState, key: &ThreadKey, s: &ThreadSummary, g: Grouping) -> (String, Option<Header>) {
    group_parts(state, key, s, g, true)
}

/// The section a thread is listed under, without building its header: most threads join a
/// group that already has one.
fn group_id(state: &AppState, key: &ThreadKey, s: &ThreadSummary, g: Grouping) -> String {
    let mut id = String::with_capacity(48);
    write_group_id(state, key, s, g, &mut id);
    id
}

/// The header of a user project's group on `target` (its registration `p` there).
fn project_header(state: &AppState, p: &crate::projects::Project, g: Grouping) -> Header {
    let one_machine = g.machine || p.identity.is_none() || state.registrations(p).len() < 2;
    Header {
        left: state.project_name(p).to_owned(),
        identity: Some(p.key()),
        icon: Some(p.id.clone()),
        // A group on one machine is one registration: its items apply (P428, P628).
        project: one_machine.then(|| p.id.clone()),
        target: one_machine.then(|| p.target.clone()),
        ..Header::default()
    }
}

fn group_parts(state: &AppState, key: &ThreadKey, s: &ThreadSummary, g: Grouping, with_header: bool) -> (String, Option<Header>) {
    let id = group_id(state, key, s, g);
    if !with_header || !(g.machine || g.project || g.worktree) {
        return (id, None);
    }
    let mut header = Header { target: Some(key.target.clone()), ..Header::default() };
    let mut left: Vec<String> = Vec::new();
    if g.project {
        match state.project_of_summary(key, s) {
            Some(p) => {
                header = project_header(state, p, g);
                left.push(header.left.clone());
            }
            // A user project the target resolved but whose record is not here (its target
            // offline and never listed): its own name, under the project's id, never the folder.
            None if let Some((wire, name)) = user_project_ref(s) => {
                header.identity = Some(format!("{}/{wire}", key.target));
                left.push(name.to_owned());
            }
            None => {
                header.identity = Some(format!("t:{}:{}", key.target, s.cwd));
                left.push(s.cwd.to_string());
                header.temporary = true;
                header.folder = Some((key.target.clone(), s.cwd.to_string()));
            }
        }
    }
    if g.worktree
        && let Some(b) = branch_of(state, key, s)
    {
        left.push(b);
    }
    let name = state.target_name(&key.target);
    if g.machine {
        (header.connection, header.older_daemon, header.retry) = connection(state, &key.target);
        header.machine_named = true;
    }
    if left.is_empty() {
        header.left = name;
    } else {
        header.left = left.join(" · ");
        header.machine = g.machine.then_some(name);
    }
    (id, Some(header))
}

const RESOURCE_COORDINATORS_ID: &str = "resource-coordinators";

/// The section id that holds a thread, for scrolling to it.
pub fn section_of(state: &AppState, grouping: Grouping, key: &ThreadKey) -> Option<String> {
    let s = state.summary(key)?;
    if state.is_settled(key) && !state.is_unseen(key) && !s.archived { return Some("settled".into()); }
    if s.resource_incident.is_some() && !s.archived { return Some(RESOURCE_COORDINATORS_ID.into()); }
    if grouping.tag {
        // The first of its tags (it is listed under each).
        return Some(format!("{TAG_GROUP_PREFIX}{}", state.thread_tags(key).first().map_or("", |t| t.id.as_str())));
    }
    Some(group_id(state, key, s, grouping))
}

/// The view key for an unresolved-parent group, independent of target name or connection.
pub fn unresolved_workers_id(target: Option<&TargetId>) -> String {
    target.map_or_else(|| "workers-with-parent-unavailable".into(), |target| {
        format!("workers-with-parent-unavailable|m:{target}")
    })
}

/// A section's header and its borrowed threads (avoiding cloning keys or re-looking up summaries).
type BorrowedGroup<'a> = (Option<Header>, Vec<(&'a ThreadKey, &'a ThreadSummary)>);

/// Whether a worker can be opened from its parent's agents panel.
pub(crate) fn worker_has_parent(state: &AppState, summary: &ThreadSummary) -> bool {
    summary.spawned_by.as_ref().is_some_and(|parent| state.key_of(parent).is_some())
}

/// What [`sort_by_row_order`] compares for one thread, worked out once per row: deriving it
/// inside the comparator looked the thread up several times and parsed its time on every
/// comparison, which made sorting a 5 000-thread group most of a frame. Drawing the row reuses
/// its display and time.
struct RowSortKey<'a> {
    float: u8,
    updated: Option<i64>,
    title: &'a str,
    display: ThreadDisplay,
    summary: Option<&'a ThreadSummary>,
}

fn row_sort_key_with<'a>(
    state: &'a AppState,
    map: &AttentionMap,
    ordering: Ordering,
    key: &ThreadKey,
    summary: Option<&'a ThreadSummary>,
) -> RowSortKey<'a> {
    let d = crate::attention::display_of(state, map, key, summary);
    let float = if ordering.needs_first && d.attention.is_some() {
        0
    } else if ordering.unseen_first && d.unseen {
        1
    } else {
        2
    };
    RowSortKey {
        float,
        updated: summary.and_then(|s| time::secs(&s.updated_at)),
        title: summary.map_or("", |s| s.title.as_str()),
        display: d,
        summary,
    }
}

fn row_sort_key<'a>(state: &'a AppState, map: &AttentionMap, ordering: Ordering, key: &ThreadKey) -> RowSortKey<'a> {
    row_sort_key_with(state, map, ordering, key, state.summary(key))
}

fn cmp_row_sort_keys(ordering: Ordering, (ka, a): (&RowSortKey<'_>, &ThreadKey), (kb, b): (&RowSortKey<'_>, &ThreadKey)) -> std::cmp::Ordering {
    ka.float.cmp(&kb.float).then_with(|| match ordering.order {
        Order::LastMessage => kb.updated.unwrap_or(0).cmp(&ka.updated.unwrap_or(0)),
        Order::AToZ => natural_cmp(ka.title, kb.title),
        Order::ZToA => natural_cmp(kb.title, ka.title),
    }).then_with(|| a.cmp(b))
}

/// Sorts `items` in the chosen order of the thread each one is for, with the floated threads on
/// top: needs you, then unseen (D116); ties by key. Every row's sort key is computed once.
pub(crate) fn sort_by_row_order<T>(state: &AppState, map: &AttentionMap, ordering: Ordering, items: &mut Vec<T>, key: impl Fn(&T) -> &ThreadKey) {
    if items.len() < 2 {
        return;
    }
    let mut keyed: Vec<(RowSortKey<'_>, T)> = items.drain(..).map(|item| (row_sort_key(state, map, ordering, key(&item)), item)).collect();
    keyed.sort_by(|(ka, a), (kb, b)| cmp_row_sort_keys(ordering, (ka, key(a)), (kb, key(b))));
    items.extend(keyed.into_iter().map(|(_, item)| item));
}

/// [`sort_by_row_order`] for borrowed `(key, summary)` pairs: zero `BTreeMap` lookups and zero
/// intermediate `ThreadKey` clones.
fn sorted_refs_by_row_order<'a>(
    state: &'a AppState,
    map: &AttentionMap,
    ordering: Ordering,
    entries: Vec<(&'a ThreadKey, &'a ThreadSummary)>,
) -> Vec<(RowSortKey<'a>, &'a ThreadKey)> {
    let mut keyed: Vec<(RowSortKey<'a>, &'a ThreadKey)> = entries
        .into_iter()
        .map(|(k, s)| (row_sort_key_with(state, map, ordering, k, Some(s)), k))
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| cmp_row_sort_keys(ordering, (ka, a), (kb, b)));
    keyed
}

/// Most recently updated first, then by key: each thread's time is parsed once, not on every
/// comparison.
fn sort_newest_first(state: &AppState, keys: &mut Vec<ThreadKey>) {
    let mut keyed: Vec<(i64, ThreadKey)> = keys.drain(..).map(|k| (updated(state, &k), k)).collect();
    keyed.sort_by(|(ua, a), (ub, b)| ub.cmp(ua).then_with(|| a.cmp(b)));
    keys.extend(keyed.into_iter().map(|(_, k)| k));
}

/// Whether `text.to_lowercase()` contains `needle` (already lowercase), without building the
/// lowercase copy when both are ASCII: the filter tests every thread on every keystroke.
fn contains_lowercased(text: &str, needle: &str) -> bool {
    if text.is_ascii() && needle.is_ascii() {
        let (text, needle) = (text.as_bytes(), needle.as_bytes());
        let Some(&first) = needle.first() else { return true };
        if needle.len() > text.len() {
            return false;
        }
        let first_upper = first.to_ascii_uppercase();
        let rest = &needle[1..];
        let end = text.len() - needle.len();
        let mut i = 0;
        while i <= end {
            let b = text[i];
            if (b == first || b == first_upper)
                && text[i + 1..i + needle.len()].iter().zip(rest).all(|(a, n)| a.to_ascii_lowercase() == *n)
            {
                return true;
            }
            i += 1;
        }
        return false;
    }
    text.to_lowercase().contains(needle)
}

/// The whole list. `filter` matches title and preview, case-insensitively; `open` expands
/// the Muted and Archived sections. Times are in the host's `zone`.
#[allow(clippy::too_many_arguments, reason = "the sidebar is a function of all of these")]
pub fn sections(state: &AppState, map: &AttentionMap, grouping: Grouping, ordering: Ordering, filter: &str, open: Open, now: i64, zone: time::Zone) -> Vec<Section> {
    let needle = filter.trim().to_lowercase();
    let selected = state.selected_thread();
    let text_matches = |s: &ThreadSummary| needle.is_empty() || contains_lowercased(&s.title, &needle) || contains_lowercased(&s.preview, &needle);
    // Precompute provider kind labels once (typically 1–4 providers) instead of scanning targets
    // and formatting `p.kind.to_string()` on every thread row.
    let provider_kinds: HashMap<(&TargetId, &hird_protocol::InstanceId), String> = state
        .targets
        .iter()
        .flat_map(|t| t.providers.iter().map(move |p| ((&t.entry.id, &p.instance), p.kind.to_string())))
        .collect();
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
    let age_at = |updated: Option<i64>| RowRight::Age(updated.map(|u| time::short_age(now - u)).unwrap_or_default());
    let age = |key: &ThreadKey| age_at(state.summary(key).and_then(|s| time::secs(&s.updated_at)));
    let has_views = !state.view.is_empty();
    let row_with = |key: &ThreadKey, s: Option<&ThreadSummary>, shown: ThreadDisplay, right: RowRight, two_lines: bool| -> ThreadRow {
        // Every row outside Muted has a second line: the harness logo, then (in
        // git) the branch and the counts.
        let line2 = if two_lines {
            s.map(|s| {
                let kind = provider_kinds.get(&(&key.target, &s.instance)).cloned();
                line2_with_kind(kind, s)
            })
        } else {
            None
        };
        ThreadRow {
            key: key.clone(),
            title: s.map(|s| s.title.clone()).unwrap_or_default(),
            display: shown,
            right,
            line2,
            selected: selected == Some(key),
            muted: has_views && state.is_muted(key, now),
            archived: s.is_some_and(|s| s.archived && (worker_family::is_worker(s) || !protected_root(key))),
            dismissed: has_views && state.is_dismissed(key),
        }
    };
    let row = |key: &ThreadKey, right: RowRight, two_lines: bool| {
        let s = state.summary(key);
        row_with(key, s, crate::attention::display_of(state, map, key, s), right, two_lines)
    };
    // Sorted rows reuse the display and time their sort worked out, without cloning keys first.
    let sorted_rows_from_refs = |entries: Vec<(&ThreadKey, &ThreadSummary)>| -> Vec<ThreadRow> {
        sorted_refs_by_row_order(state, map, ordering, entries)
            .into_iter()
            .map(|(k, key)| row_with(key, k.summary, k.display, age_at(k.updated), true))
            .collect()
    };

    let mut out = Vec::new();

    // Resource coordinators, then Pinned, groups, and muted. There is no Needs-you section (D116): a thread that
    // needs the user floats to the top of its own group, and the title row's button (D117)
    // goes to it.
    let mut coordinators: Vec<(&ThreadKey, &ThreadSummary)> = Vec::new();
    let mut pinned: Vec<(&ThreadKey, &ThreadSummary)> = Vec::new();
    let mut groups: BTreeMap<String, BorrowedGroup<'_>> = BTreeMap::new();
    let mut muted: Vec<ThreadKey> = Vec::new();
    let mut archived: Vec<ThreadKey> = Vec::new();
    let mut settled: Vec<ThreadKey> = Vec::new();
    let mut unplaced_workers: BTreeMap<Option<TargetId>, Vec<ThreadKey>> = BTreeMap::new();
    let mut protected_workers = Vec::new();
    let mut ancestors = Ancestors::default();
    let mut id_buf = String::with_capacity(48);
    for (key, rec) in &state.threads {
        let s = &rec.summary;
        if s.resource_incident.is_some() && !s.archived {
            if text_matches(s) {
                if state.is_settled(key) && map.of(key).is_none() {
                    if !ordering.running_only || selected == Some(key) || shown_when_running_only(state, map, key, ordering) {
                        settled.push(key.clone());
                    }
                } else {
                    coordinators.push((key, s));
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
        let is_settled = has_views && state.is_settled(key);
        let to_muted = !is_settled && has_views && state.is_muted(key, now) && !retain && map.of(key).is_none();
        let to_pinned = !to_muted && !is_settled && has_views && state.is_pinned(key);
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
        if is_settled && !state.is_unseen(key) && !s.archived {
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
            pinned.push((key, s));
            continue;
        }
        if grouping.tag {
            let tags = state.thread_tags(key);
            if tags.is_empty() {
                groups.entry(TAG_GROUP_PREFIX.to_owned())
                    .or_insert_with(|| (Some(simple_header("No tag".into())), Vec::new()))
                    .1.push((key, s));
            }
            for tag in tags {
                groups.entry(format!("{TAG_GROUP_PREFIX}{}", tag.id))
                    .or_insert_with(|| (Some(Header { tag: Some(tag.id.clone()), ..simple_header(tag.name.clone()) }), Vec::new()))
                    .1.push((key, s));
            }
            continue;
        }
        write_group_id(state, key, s, grouping, &mut id_buf);
        if let Some(group) = groups.get_mut(id_buf.as_str()) {
            group.1.push((key, s));
        } else {
            let (id, header) = group_of(state, key, s, grouping);
            groups.insert(id, (header, vec![(key, s)]));
        }
    }
    let newest_first = |v: &mut Vec<ThreadKey>| sort_newest_first(state, v);
    let has_any_unseen = state.view.iter().any(|(k, v)| v.unseen && state.threads.contains_key(k));
    let children = has_any_unseen.then(|| state.children_index());
    let unseen_of = |keys: &[ThreadKey]| -> Vec<ThreadKey> {
        match &children {
            Some(children) => unseen_with_descendants_index(state, children, keys),
            None => Vec::new(),
        }
    };
    // The same, for rows already sorted: their keys in their order.
    let unseen_of_rows = |rows: &[ThreadRow]| -> Vec<ThreadKey> {
        let Some(children) = &children else {
            return Vec::new();
        };
        if children.is_empty() {
            return rows.iter().filter(|r| state.is_unseen(&r.key)).map(|r| r.key.clone()).collect();
        }
        unseen_of(&rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>())
    };
    if !coordinators.is_empty() {
        let rows = sorted_rows_from_refs(coordinators);
        let unseen_keys = unseen_of_rows(&rows);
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
        let rows = sorted_rows_from_refs(pinned);
        let unseen_keys = unseen_of_rows(&rows);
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
            let mut id = format!("g|p:{}", p.key());
            if grouping.machine {
                id.push_str("|m:");
                id.push_str(p.target.as_str());
            }
            let prefix = format!("{id}|");
            if groups.contains_key(&id) || groups.keys().any(|k| k.starts_with(&prefix)) {
                continue;
            }
            let mut header = project_header(state, p, grouping);
            if grouping.machine {
                header.machine = Some(state.target_name(&p.target));
                (header.connection, header.older_daemon, header.retry) = connection(state, &p.target);
            }
            groups.insert(id, (Some(header), Vec::new()));
        }
    }
    // Sort each group once (parsing `updated_at` ONCE per thread) and derive the group's latest
    // timestamp from the same pass.
    let mut built_groups: Vec<(i64, String, Option<Header>, Vec<ThreadRow>)> = Vec::with_capacity(groups.len());
    for (id, (header, entries)) in groups {
        let mut keyed: Vec<(RowSortKey<'_>, &ThreadKey)> = entries
            .into_iter()
            .map(|(k, s)| (row_sort_key_with(state, map, ordering, k, Some(s)), k))
            .collect();
        let latest = keyed.iter().filter_map(|(rk, _)| rk.updated).max().unwrap_or(0);
        keyed.sort_by(|(ka, a), (kb, b)| cmp_row_sort_keys(ordering, (ka, a), (kb, b)));
        let rows: Vec<ThreadRow> = keyed
            .into_iter()
            .map(|(k, key)| row_with(key, k.summary, k.display, age_at(k.updated), true))
            .collect();
        built_groups.push((latest, id, header, rows));
    }
    let ordered: Vec<(i64, String, Option<Header>, Vec<ThreadRow>)> = if grouping.tag {
        // The tag list's order, then "No tag" (its id is the bare prefix).
        let rank = |id: &str| {
            let tag = id.strip_prefix(TAG_GROUP_PREFIX).unwrap_or(id);
            if tag.is_empty() { usize::MAX } else { state.tags.iter().position(|t| t.id == tag).unwrap_or(usize::MAX - 1) }
        };
        built_groups.sort_by(|a, b| rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.1.cmp(&b.1)));
        built_groups
    } else {
        // A project's sections stay together, and within it each machine's (cross-machine-projects):
        // projects by their latest activity, then machines, then groups.
        let cluster = |h: &Option<Header>| -> (String, Option<TargetId>) {
            let h = h.as_ref();
            (
                h.filter(|_| grouping.project).and_then(|h| h.identity.clone()).unwrap_or_default(),
                h.filter(|_| grouping.machine).and_then(|h| h.target.clone()),
            )
        };
        let mut project_latest: HashMap<String, i64> = HashMap::new();
        let mut machine_latest: HashMap<(String, Option<TargetId>), i64> = HashMap::new();
        for (latest, _, header, _) in &built_groups {
            let (project, machine) = cluster(header);
            let p = project_latest.entry(project.clone()).or_insert(i64::MIN);
            *p = (*p).max(*latest);
            let m = machine_latest.entry((project, machine)).or_insert(i64::MIN);
            *m = (*m).max(*latest);
        }
        let mut keyed: Vec<_> = built_groups.into_iter().map(|g| {
            let (project, machine) = cluster(&g.2);
            let pl = project_latest[&project];
            let ml = machine_latest[&(project.clone(), machine.clone())];
            ((std::cmp::Reverse(pl), project, std::cmp::Reverse(ml), machine), g)
        }).collect();
        keyed.sort_by(|(ka, a), (kb, b)| ka.cmp(kb).then_with(|| b.0.cmp(&a.0)).then_with(|| a.1.cmp(&b.1)));
        keyed.into_iter().map(|(_, g)| g).collect()
    };
    for (_, id, header, rows) in ordered {
        let unseen_keys = unseen_of_rows(&rows);
        out.push(Section { id, kind: SectionKind::Group, header, collapsed: false, count: rows.len(), unseen_keys, discovery: None, rows, settled_rows: Vec::new() });
    }
    let worker_section = |kind, id, name: String, mut keys: Vec<ThreadKey>| {
        sort_by_row_order(state, map, ordering, &mut keys, |k| k);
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

/// Attempts an O(1) / O(log N) in-place update of a single thread's row in `sections` after
/// an in-place [`AppState::upsert_summary`] with `structure_unchanged == true`. Returns
/// `Some(((sec_idx, new_row_idx), layout_changed))` if `sections` now matches a fresh projection
/// (where `layout_changed` is `false` when the key order and row height did not change), or
/// `None` if a full projection is needed.
pub fn try_update_single_summary(
    state: &AppState,
    map: &AttentionMap,
    ordering: Ordering,
    now: i64,
    key: &ThreadKey,
    sections: &mut [Section],
    row_pos: Option<(usize, usize)>,
) -> Option<((usize, usize), bool)> {
    let s = state.summary(key)?;
    if s.origin_kind != hird_protocol::OriginKind::Hird {
        return None;
    }
    // Locate the section and row index for `key` (O(1) via hint, else scan).
    let (sec_idx, row_idx) = match row_pos {
        Some((si, ri)) if sections.get(si).and_then(|sec| sec.rows.get(ri)).is_some_and(|r| &r.key == key) => (si, ri),
        _ => sections.iter().enumerate().find_map(|(si, sec)| {
            sec.rows.iter().position(|r| &r.key == key).map(|ri| (si, ri))
        })?,
    };
    let sec = &sections[sec_idx];
    if sec.kind != SectionKind::Group {
        return None;
    }
    // Grouped by tag, a thread with several tags is listed under each: rebuild, so every copy of
    // its row agrees. A thread with one tag (or none) has one row and keeps the fast path.
    if sec.id.starts_with(TAG_GROUP_PREFIX) && state.view.get(key).is_some_and(|v| v.tags.len() >= 2) {
        return None;
    }
    let run_len = sec.discovery.as_ref().and_then(|d| d.caption_at).unwrap_or(sec.rows.len());
    if row_idx >= run_len {
        return None;
    }
    let updated_secs = time::secs(&s.updated_at);
    // Check whether updating this thread's timestamp could reorder `Group` sections.
    let new_ts = updated_secs.unwrap_or(0);
    if sec_idx > 0
        && let Some(prev_sec) = sections.get(sec_idx - 1)
        && prev_sec.kind == SectionKind::Group
    {
        let prev_max = prev_sec.rows.first().map_or(0, |r| updated(state, &r.key));
        if new_ts >= prev_max {
            return None;
        }
    }
    if let Some(next_sec) = sections.get(sec_idx + 1)
        && next_sec.kind == SectionKind::Group
        && row_idx == 0
    {
        let next_max = next_sec.rows.first().map_or(0, |r| updated(state, &r.key));
        if new_ts <= next_max {
            return None;
        }
    }

    let sec = &mut sections[sec_idx];
    let old_two_lines = sec.rows[row_idx].line2.is_some();
    let rk = row_sort_key_with(state, map, ordering, key, Some(s));
    let new_row = ThreadRow {
        key: key.clone(),
        title: s.title.clone(),
        display: rk.display,
        right: RowRight::Age(rk.updated.map(|u| time::short_age(now - u)).unwrap_or_default()),
        line2: Some(line2_from(state, key, s)),
        selected: state.selected_thread() == Some(key),
        muted: state.is_muted(key, now),
        archived: sec.rows[row_idx].archived,
        dismissed: state.is_dismissed(key),
    };
    let height_changed = old_two_lines != new_row.line2.is_some();
    sec.rows[row_idx] = new_row;

    // Bubble the single updated row into sorted position within `sec.rows[..run_len]`.
    let mut idx = row_idx;
    while idx > 0 {
        let prev_key = &sec.rows[idx - 1].key;
        let prev_rk = row_sort_key(state, map, ordering, prev_key);
        if cmp_row_sort_keys(ordering, (&rk, key), (&prev_rk, prev_key)) == std::cmp::Ordering::Less {
            sec.rows.swap(idx - 1, idx);
            idx -= 1;
        } else {
            break;
        }
    }
    while idx + 1 < run_len {
        let next_key = &sec.rows[idx + 1].key;
        let next_rk = row_sort_key(state, map, ordering, next_key);
        if cmp_row_sort_keys(ordering, (&rk, key), (&next_rk, next_key)) == std::cmp::Ordering::Greater {
            sec.rows.swap(idx, idx + 1);
            idx += 1;
        } else {
            break;
        }
    }
    // If this section carries discovery metadata and the row moved, fall back to a full rebuild
    // so `action_keys` stays in exact pre-disclosure order.
    if sec.discovery.is_some() && idx != row_idx {
        return None;
    }
    let layout_changed = height_changed || idx != row_idx;
    Some(((sec_idx, idx), layout_changed))
}

/// Rows must not jump under the pointer (D116): while the user is pointing into the list (or
/// has a row's menu open), a reorder is held back — each section keeps the order it was last
/// shown in, threads new to it go at its end, threads gone from it go — and the chosen order
/// returns once the pointer leaves the list.
#[derive(Clone, Debug, Default)]
pub struct Steady {
    shown: BTreeMap<String, Vec<ThreadKey>>,
    /// Cached key → position maps matching `shown`, rebuilt only when a section's key list changes.
    places: BTreeMap<String, HashMap<ThreadKey, usize>>,
    /// O(1) fast-path memo for [`Steady::apply_shared_gen`] (stores pointer + generation, never
    /// a strong `Rc`, so the cache keeps refcount 1 for in-place updates).
    memo: Option<(usize, u64, bool)>,
}

impl PartialEq for Steady {
    fn eq(&self, other: &Self) -> bool {
        self.shown == other.shown
    }
}

impl Eq for Steady {}

impl Steady {
    /// The sections to draw: `fresh` as computed, or, while `hold`, in the order last shown.
    pub fn apply(&mut self, mut fresh: Vec<Section>, hold: bool) -> Vec<Section> {
        self.memo = None;
        if hold {
            for s in &mut fresh {
                let Some(before) = self.shown.get(&s.id) else { continue };
                if before.len() == s.rows.len() + s.settled_rows.len()
                    && before.iter().eq(s.rows.iter().chain(&s.settled_rows).map(|r| &r.key))
                {
                    continue;
                }
                let places = self.places_for(&s.id);
                let rank = |k: &ThreadKey| places.get(k).copied().unwrap_or(usize::MAX);
                // A stable sort: new threads keep their fresh order among themselves, at the end.
                for rows in Self::held_runs(s) {
                    if !rows.is_sorted_by_key(|r| rank(&r.key)) {
                        rows.sort_by_cached_key(|r| rank(&r.key));
                    }
                }
            }
        }
        self.remember(&fresh);
        fresh
    }

    /// [`Steady::apply`] on sections shared with a cache: the same result, copied only when
    /// holding actually moves a row.
    pub fn apply_shared(&mut self, fresh: std::rc::Rc<Vec<Section>>, hold: bool) -> std::rc::Rc<Vec<Section>> {
        self.memo = None;
        if hold && fresh.iter().any(|s| self.would_move(s)) {
            return std::rc::Rc::new(self.apply(std::rc::Rc::unwrap_or_clone(fresh), true));
        }
        self.remember(&fresh);
        fresh
    }

    /// [`Steady::apply_shared`] with a monotonically increasing cache version, returning
    /// immediately in O(1) when the same cached sections are redrawn without change.
    pub fn apply_shared_version(&mut self, fresh: std::rc::Rc<Vec<Section>>, version: u64, hold: bool) -> std::rc::Rc<Vec<Section>> {
        let ptr = std::rc::Rc::as_ptr(&fresh) as usize;
        if self.memo == Some((ptr, version, hold)) {
            return fresh;
        }
        let out = self.apply_shared(fresh, hold);
        if std::rc::Rc::as_ptr(&out) as usize == ptr {
            self.memo = Some((ptr, version, hold));
        }
        out
    }

    fn places_for(&mut self, id: &str) -> &HashMap<ThreadKey, usize> {
        if !self.places.contains_key(id) {
            let before = &self.shown[id];
            let mut map = HashMap::with_capacity(before.len());
            for (at, key) in before.iter().enumerate() {
                map.entry(key.clone()).or_insert(at);
            }
            self.places.insert(id.to_owned(), map);
        }
        &self.places[id]
    }

    /// The runs of rows a hold sorts, each on its own: the ordinary rows, the discovered ones
    /// after the caption, and the settled ones.
    fn held_runs(s: &mut Section) -> impl Iterator<Item = &mut [ThreadRow]> {
        let caption = s.discovery.as_ref().and_then(|d| d.caption_at);
        let (ordinary, discovered) = match caption {
            Some(at) => {
                let (ordinary, discovered) = s.rows.split_at_mut(at);
                (ordinary, Some(discovered))
            }
            None => (&mut s.rows[..], None),
        };
        std::iter::once(ordinary).chain(discovered).chain(std::iter::once(&mut s.settled_rows[..]))
    }

    /// Whether holding `s` would move a row: a stable sort leaves rows already in rank order
    /// where they are.
    fn would_move(&mut self, s: &Section) -> bool {
        let Some(before) = self.shown.get(&s.id) else { return false };
        if before.len() == s.rows.len() + s.settled_rows.len()
            && before.iter().eq(s.rows.iter().chain(&s.settled_rows).map(|r| &r.key))
        {
            return false;
        }
        let places = self.places_for(&s.id);
        let rank = |r: &ThreadRow| places.get(&r.key).copied().unwrap_or(usize::MAX);
        let caption = s.discovery.as_ref().and_then(|d| d.caption_at);
        let (ordinary, discovered) = match caption {
            Some(at) => s.rows.split_at(at),
            None => (&s.rows[..], &[][..]),
        };
        [ordinary, discovered, &s.settled_rows[..]].iter().any(|rows| !rows.is_sorted_by_key(rank))
    }

    /// Remember the order shown. A section shown as before keeps its list rather than cloning
    /// every key again on every frame.
    fn remember(&mut self, fresh: &[Section]) {
        // Fast path: if every section id and key sequence already matches `self.shown`, nothing
        // needs to be rebuilt or cloned.
        if self.shown.len() == fresh.len()
            && fresh.iter().all(|s| {
                self.shown.get(&s.id).is_some_and(|before| {
                    before.len() == s.rows.len() + s.settled_rows.len()
                        && before.iter().eq(s.rows.iter().chain(&s.settled_rows).map(|r| &r.key))
                })
            })
        {
            return;
        }
        let mut shown = std::mem::take(&mut self.shown);
        let mut old_places = std::mem::take(&mut self.places);
        for s in fresh {
            let keys = s.rows.iter().chain(&s.settled_rows).map(|r| &r.key);
            let unchanged = shown.get(&s.id).is_some_and(|before| {
                before.len() == s.rows.len() + s.settled_rows.len() && before.iter().eq(keys.clone())
            });
            let list = if unchanged {
                if let Some(p) = old_places.remove(&s.id) {
                    self.places.insert(s.id.clone(), p);
                }
                shown.remove(&s.id).unwrap_or_default()
            } else {
                keys.cloned().collect()
            };
            self.shown.insert(s.id.clone(), list);
        }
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
    if children.is_empty() {
        return roots.iter().filter(|k| state.is_unseen(k)).cloned().collect();
    }
    let mut out = Vec::new();
    let mut seen: BTreeSet<&ThreadKey> = BTreeSet::new();
    let mut stack: Vec<(&ThreadKey, bool)> = roots.iter().map(|k| (k, true)).collect();
    while let Some((key, is_root)) = stack.pop() {
        // A kept worker reached as a child belongs to its own section; skip it without
        // marking it seen, so its own root entry (it may be a root of this same section)
        // still walks it and its descendants.
        if !is_root && worker_family::kept(state, key) {
            continue;
        }
        if !seen.insert(key) {
            continue;
        }
        if state.is_unseen(key) {
            out.push(key.clone());
        }
        if let Some(kids) = children.get(&key.address()) {
            for kid in kids {
                if !seen.contains(kid) {
                    stack.push((kid, false));
                }
            }
        }
    }
    out
}
/// Convenience wrapper when no prebuilt `children_index` is in scope.
pub(crate) fn unseen_with_descendants(state: &AppState, roots: &[ThreadKey]) -> Vec<ThreadKey> {
    if roots.is_empty() || !state.view.iter().any(|(k, v)| v.unseen && state.threads.contains_key(k)) {
        return Vec::new();
    }
    let children = state.children_index();
    unseen_with_descendants_index(state, &children, roots)
}
/// The envelope beside New opens Updates (updates-gist); its **Mark all as read** does what
/// the envelope once did.
pub const UPDATES: &str = "Updates";
/// Tooltip for the envelope that opens Updates, with how many cards it holds.
pub fn updates_tooltip(count: usize) -> String {
    if count > 0 { format!("{UPDATES} ({count})") } else { UPDATES.to_owned() }
}

/// Whether `key` has a card in the desktop's Updates (updates-gist): it is unread or waits for
/// the user, and a worker only while it waits (its parent's gist consolidates its work).
pub fn in_updates(state: &AppState, map: &AttentionMap, key: &ThreadKey) -> bool {
    let Some(s) = state.summary(key) else { return false };
    let waiting = map.own.contains_key(key);
    (waiting || state.is_unseen(key)) && (waiting || s.spawned_by.is_none())
}

/// How many cards the desktop's Updates would show ([`in_updates`]), without allocating: the
/// envelope is drawn only while it is not zero. From the marks and the attention map the frame
/// already has.
pub fn updates_count(state: &AppState, map: &AttentionMap) -> usize {
    let unread = state.view.iter()
        .filter(|(k, v)| v.unseen && !map.own.contains_key(*k) && in_updates(state, map, k))
        .count();
    unread + map.own.keys().filter(|k| state.summary(k).is_some()).count()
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
mod row_order_tests {
    use super::*;

    use crate::client::Client;
    use crate::demo::{DEMO_CLIENT, DemoHub, Scenario};
    use hird_protocol::ClientId;

    const NOW: i64 = 1_795_197_600;

    #[test]
    fn the_ascii_filter_matches_as_lowercasing_did() {
        for (text, needle) in [("Refactor The Reducer", "the r"), ("abc", ""), ("", "a"), ("ÀBC déf", "bc d"), ("İstanbul", "i̇st"), ("ab", "abc"), ("AaAaB", "aab")] {
            assert_eq!(contains_lowercased(text, needle), text.to_lowercase().contains(needle), "{text:?} {needle:?}");
        }
    }

    /// The comparator the sidebar used before its sort keys were computed once per row.
    fn reference_order(state: &AppState, map: &AttentionMap, ordering: Ordering, a: &ThreadKey, b: &ThreadKey) -> std::cmp::Ordering {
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

    /// Sorting by keys computed once per row gives exactly the order the per-comparison
    /// comparator gave, for every ordering choice, with ties in time and title.
    #[test]
    fn precomputed_row_keys_sort_as_the_comparator_did() {
        let hub = DemoHub::new(Scenario::Fleet, NOW);
        let mut client = Client::new(Box::new(hub.clone()), "test", ClientId::new(DEMO_CLIENT));
        client.set_warm(hub.all_threads());
        DemoHub::apply_seams(&mut client.state);
        for _ in 0..10_000 {
            if !client.pump() && !hub.tick() {
                break;
            }
        }
        let (target, template) = {
            let (key, record) = client.state.threads.iter().next().expect("the demo has threads");
            (key.target.clone(), record.summary.clone())
        };
        for index in 0..400_i64 {
            let mut thread = template.clone();
            thread.id = ThreadKey::new(target.clone(), format!("order-{index:03}").as_str()).thread;
            // Repeated times and titles, so the later keys break ties.
            thread.title = format!("Thread {}", (index * 37) % 50);
            thread.spawned_by = None;
            thread.root = None;
            thread.archived = false;
            thread.updated_at = time::timestamp(NOW - (index * 7_919) % 40 * 60);
            let key = ThreadKey::new(target.clone(), thread.id.clone());
            client.state.upsert_summary(&target, thread);
            if index % 3 == 0 {
                client.state.view.entry(key).or_default().unseen = true;
            }
        }
        let state = &client.state;
        let map = AttentionMap::compute(state);
        let keys: Vec<ThreadKey> = state.threads.keys().rev().cloned().collect();
        assert!(keys.iter().any(|k| map.of(k).is_some()), "some threads need the user");
        assert!(keys.iter().any(|k| display(state, &map, k).unseen), "some threads are unseen");
        for order in [Order::LastMessage, Order::AToZ, Order::ZToA] {
            for (needs_first, unseen_first) in [(true, true), (true, false), (false, true), (false, false)] {
                let ordering = Ordering { order, needs_first, unseen_first, ..Ordering::default() };
                let mut expected = keys.clone();
                expected.sort_by(|a, b| reference_order(state, &map, ordering, a, b));
                let mut got = keys.clone();
                sort_by_row_order(state, &map, ordering, &mut got, |k| k);
                assert_eq!(got, expected, "{ordering:?}");
            }
        }
        let mut expected = keys.clone();
        expected.sort_by(|a, b| updated(state, b).cmp(&updated(state, a)).then_with(|| a.cmp(b)));
        let mut got = keys;
        sort_newest_first(state, &mut got);
        assert_eq!(got, expected, "newest first");

        // The held order (D116) is the one the linear search gave: last shown first, new rows
        // after in their fresh order.
        let fresh = sections(state, &map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, time::Zone::UTC);
        let mut steady = Steady::default();
        let mut shown = fresh.clone();
        for section in &mut shown {
            section.rows.reverse();
            section.rows.truncate(section.rows.len() * 2 / 3);
            section.settled_rows.reverse();
        }
        steady.apply(shown, false);
        let before = steady.shown.clone();
        let held = steady.apply(fresh.clone(), true);
        let mut expected = fresh;
        for section in &mut expected {
            let Some(before) = before.get(&section.id) else { continue };
            let rank = |k: &ThreadKey| before.iter().position(|b| b == k).unwrap_or(usize::MAX);
            match section.discovery.as_ref().and_then(|d| d.caption_at) {
                Some(caption) => {
                    let (ordinary, discovered) = section.rows.split_at_mut(caption);
                    ordinary.sort_by_key(|r| rank(&r.key));
                    discovered.sort_by_key(|r| rank(&r.key));
                }
                None => section.rows.sort_by_key(|r| rank(&r.key)),
            }
            section.settled_rows.sort_by_key(|r| rank(&r.key));
        }
        assert!(held.iter().any(|s| s.rows.len() > 100), "a large section is held");
        assert_eq!(held, expected, "held order");

        // Shared sections (the window's cache) give what `apply` gives, and stay shared
        // when the hold moves nothing.
        let fresh_again = |state: &AppState, map: &AttentionMap| sections(state, map, Grouping::default(), Ordering::default(), "", Open::default(), NOW, time::Zone::UTC);
        let shown_again = |fresh: &[Section]| {
            let mut shown = fresh.to_vec();
            for section in &mut shown {
                section.rows.reverse();
                section.rows.truncate(section.rows.len() * 2 / 3);
                section.settled_rows.reverse();
            }
            shown
        };
        let shared = std::rc::Rc::new(fresh_again(state, &map));
        let mut by_value = Steady::default();
        let mut by_ref = Steady::default();
        by_value.apply(shown_again(&shared), false);
        by_ref.apply(shown_again(&shared), false);
        let a = by_value.apply((*shared).clone(), true);
        let b = by_ref.apply_shared(shared.clone(), true);
        assert_eq!(*b, a, "a moving hold");
        assert!(!std::rc::Rc::ptr_eq(&b, &shared), "a hold that moves rows copies");
        assert_eq!(by_ref, by_value);
        let again = by_ref.apply_shared(std::rc::Rc::new(a.clone()), true);
        assert_eq!(*again, by_value.apply(a.clone(), true), "a hold that moves nothing");
        assert_eq!(by_ref, by_value);
        let a = std::rc::Rc::new(a);
        assert!(std::rc::Rc::ptr_eq(&by_ref.apply_shared(a.clone(), true), &a), "a still hold stays shared");
        assert!(std::rc::Rc::ptr_eq(&by_ref.apply_shared(shared.clone(), false), &shared), "no hold stays shared");
        assert_eq!(*by_ref.apply_shared(shared.clone(), false), by_value.apply((*shared).clone(), false));
        assert_eq!(by_ref, by_value);
    }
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
