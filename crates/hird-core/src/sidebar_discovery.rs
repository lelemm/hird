//! Discovery disclosures are a projection of the sidebar's existing eligible rows. They
//! change the view without changing target discovery, thread state, or header action scope.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use hird_protocol::{
    Address, OriginKind, PageCursor, TargetId, ThreadOlderResult, ThreadState, ThreadSummary,
};

use hird_protocol::rpc::{ErrorCode, ErrorObject};

use crate::attention::{AttentionMap, Mark, display};
use crate::key::ThreadKey;
use crate::sidebar::{Grouping, Header, Ordering, Section, SectionKind, ThreadRow};
use crate::state::AppState;

pub const PROJECTS: &str = "discovered-projects";
pub const PROJECTS_TITLE: &str = "Discovered projects";
pub const STRIP_PROJECTS_LABEL: &str = "Discovered";
pub const SESSIONS: &str = "discovered-sessions";

/// One preference value in the attached hub's existing UI state store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub projects_open: bool,
    pub revealed_sections: BTreeSet<String>,
}

impl Prefs {
    pub fn toggle_sessions(&mut self, section: &str) -> bool {
        if self.revealed_sections.remove(section) {
            false
        } else {
            self.revealed_sections.insert(section.to_owned());
            true
        }
    }
}

/// The registered project ID already includes its target. Other sections retain their
/// group identity because they may collect sessions from several projects.
pub fn session_key(section: &Section) -> String {
    section
        .header
        .as_ref()
        .and_then(|header| header.project.as_ref())
        .map_or_else(|| section.id.clone(), |project| format!("g|p:{project}"))
}

impl Prefs {
    pub(crate) fn migrate_project_keys(&mut self) {
        self.revealed_sections = std::mem::take(&mut self.revealed_sections)
            .into_iter()
            .map(|key| {
                if key.starts_with("g|p:") {
                    let end = key.find("|m:").into_iter().chain(key.find("|b:")).min();
                    if let Some(end) = end {
                        return key[..end].to_owned();
                    }
                }
                key
            })
            .collect();
    }
}

/// Extra facts a shared section carries when it splits its discovery rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sessions {
    /// Additional eligible indexed sessions, even while the eye is open.
    pub count: usize,
    pub revealed: bool,
    /// Where the inserted caption goes in the visible row stream.
    pub caption_at: Option<usize>,
    /// A saved project fold is closed, but protected rows still have a visible home.
    pub keeps_rows_when_folded: bool,
    /// The pre-disclosure action scope, in the existing order.
    pub action_keys: Vec<ThreadKey>,
}

pub fn projects_label(count: usize, expanded: bool) -> String {
    if expanded {
        "Hide discovered projects".into()
    } else {
        format!(
            "Show {count} discovered {}",
            if count == 1 { "project" } else { "projects" }
        )
    }
}

/// The session eye's copy, also used by the strip menu and Commander.
pub fn session_label(count: usize, revealed: bool) -> String {
    if revealed {
        "Hide discovered sessions".into()
    } else {
        format!(
            "Show {count} discovered {}",
            if count == 1 { "session" } else { "sessions" }
        )
    }
}

/// The daemon's older-session results belong to one target and project folder even if
/// the registered project's display name changes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OlderScope {
    pub target: TargetId,
    pub folder: String,
}

impl OlderScope {
    pub fn from_header(state: &AppState, header: &Header) -> Option<Self> {
        if let Some((target, folder)) = &header.folder {
            return Some(Self {
                target: target.clone(),
                folder: folder.to_string(),
            });
        }
        let project = state.project(header.project.as_deref()?)?;
        Some(Self {
            target: project.target.clone(),
            folder: project.folder.clone(),
        })
    }
}

/// Pages retrieved in this window. They do not enter the indexed rows or their counts
/// until the user opens or pins a result.
#[derive(Clone, Debug, Default)]
pub struct Older {
    pub rows: Vec<ThreadSummary>,
    pub cursor: Option<PageCursor>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<OlderError>,
}

#[derive(Clone, Debug)]
pub struct OlderError {
    pub reason: String,
    pub retryable: bool,
}

impl From<&ErrorObject> for OlderError {
    fn from(error: &ErrorObject) -> Self {
        Self {
            reason: error.message.clone(),
            retryable: matches!(
                error.code,
                ErrorCode::ProviderUnavailable
                    | ErrorCode::TargetOffline
                    | ErrorCode::NotInitialized
                    | ErrorCode::ConnectionRefused
                    | ErrorCode::OutcomeUnknown
                    | ErrorCode::InternalError
            ),
        }
    }
}

impl Older {
    pub fn can_fetch(&self) -> bool {
        !self.loading
            && self
                .error
                .as_ref()
                .map_or(!self.loaded || self.cursor.is_some(), |error| {
                    error.retryable
                })
    }

    pub(crate) fn finish(&mut self, result: Result<ThreadOlderResult, OlderError>) {
        self.loading = false;
        match result {
            Ok(page) => {
                self.loaded = true;
                let mut known: BTreeSet<_> = self.rows.iter().map(|row| row.id.clone()).collect();
                self.rows.extend(
                    page.threads
                        .into_iter()
                        .filter(|row| known.insert(row.id.clone())),
                );
                self.cursor = page.cursor;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

/// One line displayed under the scoped session list.
pub enum OlderLine {
    Fetch,
    Status(String, bool),
    Result(ThreadKey, String),
}

/// Project the results, status and next action for a visible folder's older sessions.
pub fn older_lines(state: &AppState, section: &Section, query: &str) -> Option<(OlderScope, Vec<OlderLine>)> {
    if section.collapsed || !query.trim().is_empty() {
        return None;
    }
    let header = section.header.as_ref()?;
    let scope = OlderScope::from_header(state, header)?;
    let page = state.sidebar_older.get(&scope);
    let unsupported = older_unsupported(state, &scope);
    let paused = header.project.as_deref().and_then(|id| state.project(id))
        .is_some_and(|project| project.discovery == Some(false));
    let discovered_folder = header.temporary && section.visible_rows().iter().chain(&section.settled_rows).any(|row| {
        state.summary(&row.key).is_some_and(|summary| summary.origin_kind != OriginKind::Hird)
    });
    let discovered_sessions = section.count > 0
        && section.discovery.as_ref().is_some_and(|discovery| discovery.count > 0);
    if page.is_none() && (unsupported || (!paused && !discovered_folder && !discovered_sessions)) {
        return None;
    }
    let mut lines = Vec::new();
    if let Some(page) = page {
        lines.extend(page.rows.iter().filter_map(|summary| {
            let key = ThreadKey::new(scope.target.clone(), summary.id.clone());
            (!state.threads.contains_key(&key)).then(|| {
                let title = if summary.title.trim().is_empty() { summary.id.to_string() }
                    else { summary.title.clone() };
                OlderLine::Result(key, title)
            })
        }));
        if unsupported {
            lines.push(OlderLine::Status(OLDER_UNSUPPORTED.into(), true));
        } else if page.loading {
            lines.push(OlderLine::Status(LOADING_OLDER.into(), false));
        } else if let Some(error) = &page.error {
            lines.push(OlderLine::Status(error.reason.clone(), true));
            if error.retryable {
                lines.push(OlderLine::Fetch);
            }
        } else if page.cursor.is_some() || !page.loaded {
            lines.push(OlderLine::Fetch);
        } else if page.rows.is_empty() {
            lines.push(OlderLine::Status(NO_OLDER.into(), false));
        }
    } else {
        lines.push(OlderLine::Fetch);
    }
    Some((scope, lines))
}


pub fn older_fetch_label(state: &AppState, scope: &OlderScope) -> &'static str {
    let page = state.sidebar_older.get(scope);
    if page.is_some_and(|page| page.error.is_some()) { "Retry" }
    else if page.is_some_and(|page| page.cursor.is_some()) { MORE_OLDER }
    else { SHOW_OLDER }
}

pub const DISCOVERED_CAPTION: &str = "Discovered";

pub fn older_menu_label(state: &AppState, scope: &OlderScope) -> Option<&'static str> {
    let page = state.sidebar_older.get(scope);
    page.is_none_or(|page| page.can_fetch()).then(|| {
        if page.is_some_and(|page| page.error.is_some()) { "Retry older sessions" }
        else if page.is_some_and(|page| page.cursor.is_some()) { MORE_OLDER }
        else { SHOW_OLDER }
    })
}

pub const SHOW_OLDER: &str = "Show older";
pub const MORE_OLDER: &str = "Load more older sessions";
pub const LOADING_OLDER: &str = "Loading older sessions…";
pub const NO_OLDER: &str = "No older sessions";
pub const OLDER_FAILED: &str = "Could not load older sessions";
pub const OLDER_UNSUPPORTED: &str = "This daemon cannot list older sessions.";

pub fn older_unsupported(state: &AppState, scope: &OlderScope) -> bool {
    state
        .target(&scope.target)
        .is_some_and(|target| target.older_sessions_unsupported)
}

pub fn older_unavailable(state: &AppState, scope: &OlderScope) -> Option<&'static str> {
    if older_unsupported(state, scope) {
        return Some(OLDER_UNSUPPORTED);
    }
    if !state
        .target(&scope.target)
        .is_some_and(|target| target.connected())
    {
        Some("This machine is offline.")
    } else {
        None
    }
}

/// A lookup initiated in this window has a finite lifetime. A cached summary alone is not
/// evidence that the current user looked it up.
fn exact_lookup(state: &AppState, key: &ThreadKey) -> bool {
    state.find.as_ref().is_some_and(|find| {
        let query = find.query.trim();
        !query.is_empty()
            && find.results.contains(key)
            && (key.thread.as_str() == query
                || state
                    .summary(key)
                    .and_then(|summary| summary.native_id.as_deref())
                    == Some(query))
    })
}

fn live_state(state: &ThreadState) -> bool {
    matches!(
        state,
        ThreadState::Running | ThreadState::Waiting | ThreadState::NeedsAttention
    )
}

struct Visibility<'a> {
    state: &'a AppState,
    attention: &'a AttentionMap,
    live_roots: BTreeSet<Address>,
    show_dismissed: bool,
}

impl Visibility<'_> {
    fn protected(&self, row: &ThreadRow) -> bool {
        let key = &row.key;
        let Some(summary) = self.state.summary(key) else {
            return false;
        };
        self.attention.of(key).is_some()
            || live_state(&summary.state)
            || matches!(
                display(self.state, self.attention, key).mark,
                Mark::Waiting | Mark::Background
            )
            || (self.state.is_settled(key) && self.state.is_unseen(key))
            || row.selected
            || self.state.is_pinned(key)
            || summary.placement.is_some()
            || (summary.spawned_by.is_some() && summary.subagent.is_none())
            || crate::agents::root_of(self.state, key)
                .is_some_and(|root| self.live_roots.contains(&root))
            || exact_lookup(self.state, key)
            || (self.show_dismissed && row.dismissed)
    }

    fn external(&self, row: &ThreadRow) -> bool {
        self.state
            .summary(&row.key)
            .is_some_and(|s| s.origin_kind != OriginKind::Hird)
    }

    fn off(&self, row: &ThreadRow) -> bool {
        self.state
            .project_of(&row.key)
            .is_some_and(|project| project.discovery == Some(false))
    }
}

fn heading(id: &str, title: &str, kind: SectionKind, count: usize, open: bool) -> Section {
    Section {
        id: id.into(),
        kind,
        header: Some(Header {
            left: title.into(),
            temporary: false,
            folder: None,
            project: None,
            machine: None,
            connection: None,
            older_daemon: false,
            retry: false,
        }),
        collapsed: !open,
        rows: Vec::new(),
        settled_rows: Vec::new(),
        count,
        unseen_keys: Vec::new(),
        discovery: None,
    }
}

fn apply_fold(section: &mut Section, folded: &BTreeSet<String>) {
    if section.header.is_some()
        && matches!(section.kind, SectionKind::Pinned | SectionKind::Group)
        && folded.contains(&section.id)
    {
        section.collapsed = true;
        if section.kind == SectionKind::Group
            && section.count > 0
            && let Some(header) = &mut section.header
        {
            header.left = format!("{} · {}", header.left, section.count);
        }
    }
}

fn split_group(
    mut section: Section,
    presence: &Visibility<'_>,
    prefs: &Prefs,
    folded: &BTreeSet<String>,
) -> (Section, Vec<ThreadRow>) {
    let action_keys = section.action_keys();
    let mut ordinary = Vec::new();
    let mut hidden = Vec::new();
    let mut keep_while_folded = false;
    for row in std::mem::take(&mut section.rows) {
        if !presence.external(&row) {
            ordinary.push((row, false));
        } else if presence.protected(&row) {
            ordinary.push((row, true));
            keep_while_folded = true;
        } else if !presence.off(&row) {
            hidden.push(row);
        }
    }
    section.count = ordinary.len() + section.settled_rows.len();
    apply_fold(&mut section, folded);
    let reveal = prefs.revealed_sections.contains(&session_key(&section));
    section.rows = ordinary
        .into_iter()
        .filter(|(_, keep)| !section.collapsed || !keep_while_folded || *keep)
        .map(|(row, _)| row)
        .collect();
    let caption_at =
        (!section.collapsed && reveal && !section.rows.is_empty() && !hidden.is_empty())
            .then_some(section.rows.len());
    section.discovery = Some(Sessions {
        count: hidden.len(),
        revealed: reveal && !section.collapsed,
        caption_at,
        keeps_rows_when_folded: keep_while_folded,
        action_keys,
    });
    (section, hidden)
}

/// Project only the empty-query main list. The Finder and active search keep their full
/// baseline scope. The returned sections carry both their visible rows and header action keys.
pub fn project(
    mut sections: Vec<Section>,
    state: &AppState,
    attention: &AttentionMap,
    grouping: Grouping,
    ordering: Ordering,
    prefs: &Prefs,
    folded: &BTreeSet<String>,
    searching: bool,
) -> Vec<Section> {
    if searching {
        return sections;
    }
    let live_roots = state
        .threads
        .iter()
        .filter(|(_, record)| live_state(&record.summary.state))
        .filter_map(|(key, _)| crate::agents::root_of(state, key))
        .collect();
    let visibility = Visibility {
        state,
        attention,
        live_roots,
        show_dismissed: grouping.show_dismissed,
    };
    let mut normal = Vec::with_capacity(sections.len());
    let mut temporary = Vec::new();
    let mut trailing = Vec::new();
    let mut all_hidden = Vec::new();
    // A worktree grouping can place the same temporary folder into multiple sections. If
    // one needs promotion the folder belongs to the normal side only, with no idle siblings
    // leaking into the aggregate. Coalesce its sections by target and folder first.
    if grouping.project && grouping.worktree {
        let folders: BTreeSet<_> = sections
            .iter()
            .filter_map(|section| {
                section
                    .rows
                    .iter().chain(&section.settled_rows)
                    .any(|row| visibility.external(row))
                    .then_some(section.header.as_ref()?.folder.as_ref()?)
                    .cloned()
            })
            .collect();
        let mut by_folder = BTreeMap::new();
        let mut merged: Vec<Section> = Vec::new();
        for mut section in sections {
            if let Some(header) = &mut section.header
                && let Some((target, folder)) = &header.folder
                && folders.contains(&(target.clone(), folder.clone()))
            {
                if let Some(&at) = by_folder.get(&(target.clone(), folder.clone())) {
                    let base: &mut Section = &mut merged[at];
                    base.count += section.count;
                    base.unseen_keys.extend(section.unseen_keys);
                    base.rows.extend(section.rows);
                    base.settled_rows.extend(section.settled_rows);
                    continue;
                }
                by_folder.insert((target.clone(), folder.clone()), merged.len());
                section.id = format!("g|t:{target}:{folder}");
                if grouping.machine {
                    section.id.push_str(&format!("|m:{target}"));
                }
                header.left = folder.clone();
            }
            merged.push(section);
        }
        for at in by_folder.into_values() {
            merged[at].settled_rows.sort_by(|a, b| crate::sidebar::row_order(state, attention, ordering, &a.key, &b.key));
            merged[at].rows.sort_by(|a, b| {
                crate::sidebar::row_order(state, attention, ordering, &a.key, &b.key)
            });
        }
        sections = merged;
    }
    for mut section in sections {
        if matches!(section.kind, SectionKind::Muted | SectionKind::Settled | SectionKind::Archived) {
            trailing.push(section);
            continue;
        }
        // Worker sections have their own visibility and are never part of discovery.
        if section.kind == SectionKind::UnplacedWorkers && folded.contains(&section.id) {
            section.collapsed = !section.collapsed;
        }
        if matches!(section.kind, SectionKind::ResourceCoordinators | SectionKind::UnplacedWorkers | SectionKind::ProtectedWorkers) {
            normal.push(section);
            continue;
        }
        let external = section.rows.iter().any(|row| visibility.external(row));
        if !external {
            apply_fold(&mut section, folded);
            normal.push(section);
            continue;
        }
        if section.kind == SectionKind::Pinned {
            apply_fold(&mut section, folded);
            if section.collapsed {
                let action_keys = section.action_keys();
                section.rows.retain(|row| visibility.external(row));
                section.discovery = Some(Sessions {
                    count: 0,
                    revealed: false,
                    caption_at: None,
                    keeps_rows_when_folded: true,
                    action_keys,
                });
            }
            normal.push(section);
            continue;
        }
        let is_temporary = section
            .header
            .as_ref()
            .is_some_and(|header| header.temporary);
        if is_temporary
            && section.settled_rows.is_empty()
            && section
                .rows
                .iter()
                .all(|row| visibility.external(row) && !visibility.protected(row))
        {
            apply_fold(&mut section, folded);
            temporary.push(section);
            continue;
        }
        let (mut section, hidden) = split_group(section, &visibility, prefs, folded);
        if section.header.is_none() {
            all_hidden.extend(hidden);
        } else if !section.collapsed && section.discovery.as_ref().is_some_and(|d| d.revealed) {
            section.rows.extend(hidden);
        }
        if section.header.is_some() || !section.rows.is_empty() || !section.settled_rows.is_empty() {
            normal.push(section);
        }
    }
    if !temporary.is_empty() {
        let folders: BTreeSet<_> = temporary
            .iter()
            .filter_map(|section| section.header.as_ref()?.folder.as_ref())
            .collect();
        let unseen_keys = temporary.iter().flat_map(|s| s.unseen_keys.iter().cloned()).collect();
        let mut head = heading(
            PROJECTS,
            PROJECTS_TITLE,
            SectionKind::DiscoveredProjects,
            folders.len(),
            prefs.projects_open,
        );
        head.unseen_keys = unseen_keys;
        normal.push(head);
        if prefs.projects_open {
            normal.extend(temporary);
        }
    }
    if !all_hidden.is_empty() {
        let open = prefs.revealed_sections.contains(SESSIONS);
        let hidden_keys: Vec<_> = all_hidden.iter().map(|r| r.key.clone()).collect();
        let unseen_keys = crate::sidebar::unseen_with_descendants(state, &hidden_keys);
        let mut section = heading(
            SESSIONS,
            "Discovered sessions",
            SectionKind::DiscoveredSessions,
            all_hidden.len(),
            open,
        );
        section.unseen_keys = unseen_keys;
        if open {
            section.rows = all_hidden;
        }
        normal.push(section);
    }
    normal.extend(trailing);
    normal
}
