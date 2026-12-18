//! Moving threads to another project or worktree (D144) — **on the same machine**.
//!
//! Where a thread is listed is HIRD's own placement, kept by `hirdd` on the target
//! (`thread/move`), apart from the harness's working directory. Where the thread's provider
//! has `threadMoveWorkingDirectory` the agent also works in the new folder from its next turn;
//! without it only the placement changes. Everything here reads capabilities and summaries,
//! never the provider's kind.
//!
//! Three ways in, one model: the Move dialog (a thread's menu, the selection's menu, the
//! Commander), and dropping rows on another group of the sidebar ([`drop_on`]).

use std::collections::BTreeSet;

use hird_protocol::{Capability, TargetId, ThreadState, ThreadSummary};

use crate::key::ThreadKey;
use crate::projects::Project;
use crate::sidebar::{Grouping, Section, SectionKind};
use crate::state::AppState;
use crate::thread_menu::can;

/// The hint over another machine's group while rows are dragged.
pub const OTHER_MACHINE: &str = "A thread cannot move to another machine";

/// Where threads go: a project of their machine and, optionally, one checkout of its
/// repository (its root). `None`: the project's own folder.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Destination {
    /// The project's id on its target.
    pub project: String,
    /// A checkout's root, when one was chosen.
    pub worktree: Option<String>,
}

/// One worktree a project offers: a checkout of its repository that HIRD knows on that
/// machine — the project's own, and those its threads are in or were moved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChoice {
    /// The checkout's root.
    pub root: String,
    /// What the worktree level calls it: a linked checkout's name, or the branch.
    pub label: String,
    /// It is the project's own checkout.
    pub own: bool,
    /// The project's folder in it: where a thread started in this checkout works.
    pub folder: String,
}

fn sep(path: &str) -> char {
    if path.contains('\\') && !path.contains('/') { '\\' } else { '/' }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `root` joined with a `/`-separated relative path ("." is the root itself).
fn join(root: &str, relative: &str) -> String {
    if relative == "." || relative.is_empty() {
        return root.to_owned();
    }
    let s = sep(root);
    let rel: String = relative.split('/').filter(|c| !c.is_empty() && *c != ".").collect::<Vec<_>>().join(&s.to_string());
    format!("{}{s}{rel}", root.trim_end_matches(['/', '\\']))
}

/// The projects of a machine, by name.
pub fn projects_on<'a>(state: &'a AppState, target: &TargetId) -> Vec<&'a Project> {
    let mut v: Vec<&Project> = state.projects.iter().filter(|p| &p.target == target).collect();
    v.sort_by(|a, b| crate::sidebar::natural_cmp(&a.name, &b.name).then_with(|| a.wire_id.cmp(&b.wire_id)));
    v
}

fn project<'a>(state: &'a AppState, target: &TargetId, id: &str) -> Option<&'a Project> {
    state.projects.iter().find(|p| &p.target == target && p.wire_id == id)
}

/// The checkout a thread is listed in: where it was moved, else its own.
fn checkout_of(s: &ThreadSummary) -> Option<String> {
    s.placement.as_ref().and_then(|p| p.worktree.as_ref()).or_else(|| s.repo.as_ref().map(|r| &r.root)).map(ToString::to_string)
}

/// The label of the checkout a thread is listed in.
fn checkout_label(s: &ThreadSummary) -> Option<String> {
    if let Some(p) = &s.placement
        && p.worktree.is_some()
    {
        return p.worktree_name.clone().or_else(|| p.worktree.as_ref().map(|w| basename(w.as_str()).to_owned()));
    }
    s.repo
        .as_ref()
        .and_then(|r| r.worktree_name.clone())
        .or_else(|| s.git.as_ref().and_then(|g| g.branch.clone()))
        .or_else(|| s.worktree.as_ref().and_then(|w| w.branch.clone()))
        .or_else(|| s.branch.clone())
}

/// The worktrees a project offers, its own checkout first: the checkouts its `hirdd` listed
/// (`worktree/list`, P609) — or, until it has listed them, those its threads are in or were
/// moved to. Empty outside git.
pub fn worktrees(state: &AppState, p: &Project) -> Vec<WorktreeChoice> {
    let listed = state.worktrees.get(&p.id).map(Vec::as_slice).unwrap_or_default();
    // Without a repository noted on the project, a listing (a folder that became a repository
    // since) still names its checkouts.
    let (repo_id, own_root) = match (&p.repo, listed.first()) {
        (Some(repo), _) => (Some(repo.repo.clone()), repo.root.clone()),
        (None, Some(main)) => (None, main.root.to_string()),
        (None, None) => return Vec::new(),
    };
    let mut out: Vec<WorktreeChoice> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |out: &mut Vec<WorktreeChoice>, root: String, label: Option<String>, own: bool| {
        if root.is_empty() || !seen.insert(root.clone()) {
            return;
        }
        let label = label.unwrap_or_else(|| basename(&root).to_owned());
        let folder = listed
            .iter()
            .find(|w| w.root.as_str() == root)
            .map_or_else(|| folder_for(p, (!own).then_some(root.as_str())), |w| w.folder.to_string());
        out.push(WorktreeChoice { root, label, own, folder });
    };
    // The project's own checkout, named like the sidebar names it: its checkout name, or the
    // branch a thread there reports, or the branch its `hirdd` listed.
    let own_label = p.repo.as_ref().and_then(|r| r.checkout.clone()).or_else(|| {
        state
            .threads
            .iter()
            .filter(|(k, _)| k.target == p.target)
            .find(|(_, r)| checkout_of(&r.summary).as_deref() == Some(own_root.as_str()))
            .and_then(|(_, r)| checkout_label(&r.summary))
    }).or_else(|| listed.iter().find(|w| w.root.as_str() == own_root).and_then(|w| if w.main { w.branch.clone() } else { None }));
    push(&mut out, own_root, own_label, true);
    let mut others: Vec<(String, Option<String>)> = Vec::new();
    for w in listed {
        // A linked checkout is named by its folder, as the sidebar names it; the main one by
        // its branch.
        let label = if w.main { w.branch.clone() } else { Some(basename(w.root.as_str()).to_owned()) };
        others.push((w.root.to_string(), label));
    }
    // Once `hirdd` has listed the checkouts, git is the authority: a folder an old thread
    // worked in that git no longer lists (a removed worktree) is not offered. Before then,
    // the threads' checkouts stand in for the listing.
    let git_listed = !listed.is_empty();
    for (k, r) in &state.threads {
        if k.target != p.target || git_listed {
            continue;
        }
        let s = &r.summary;
        let same_repo = repo_id.as_ref().is_some_and(|id| s.repo.as_ref().is_some_and(|tr| tr.repo.as_str() == id));
        let placed_here = s.placement.as_ref().is_some_and(|pl| pl.project.as_str() == p.wire_id && pl.worktree.is_some());
        if placed_here {
            others.push((s.placement.as_ref().and_then(|pl| pl.worktree.as_ref()).map(ToString::to_string).unwrap_or_default(), checkout_label(s)));
        } else if same_repo && let Some(tr) = &s.repo {
            others.push((tr.root.to_string(), checkout_label(s)));
        }
    }
    others.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    for (root, label) in others {
        push(&mut out, root, label, false);
    }
    out
}

/// The folder the agent works in after a move to `dest` (under `threadMoveWorkingDirectory`):
/// the project's folder, or the same place in the chosen checkout.
pub fn folder_for(p: &Project, worktree: Option<&str>) -> String {
    match (worktree, &p.repo) {
        (Some(root), Some(repo)) => join(root, &repo.relative),
        _ => p.folder.clone(),
    }
}

/// The checkout picker for a first-message draft, including the selected checkout.
pub fn draft_worktrees(state: &AppState, draft: &crate::state::NewThreadDraft) -> Vec<(WorktreeChoice, bool)> {
    let Some(project) = state.projects.iter().find(|p| Some(&p.id) == draft.project.as_ref()) else {
        return Vec::new();
    };
    worktrees(state, project).into_iter().map(|worktree| {
        let selected = draft.cwd.as_ref().is_some_and(|cwd| cwd.as_str() == worktree.folder);
        (worktree, selected)
    }).collect()
}

/// Where a thread is listed now, as a destination (`None`: a temporary project).
pub fn current(state: &AppState, key: &ThreadKey) -> Option<Destination> {
    let s = state.summary(key)?;
    let p = state.project_of(key)?;
    // A checkout counts only when it is one of the project's repository.
    let worktree = match (&s.placement, &p.repo, &s.repo) {
        (Some(pl), _, _) => pl.worktree.as_ref().map(ToString::to_string),
        (None, Some(pr), Some(tr)) if tr.repo.as_str() == pr.repo => Some(tr.root.to_string()),
        _ => None,
    };
    Some(Destination { project: p.wire_id.clone(), worktree })
}

/// Whether a thread listed at `now` is already at `dest` (a destination without a worktree is
/// the project's own checkout).
fn already(state: &AppState, target: &TargetId, now: Option<&Destination>, dest: &Destination) -> bool {
    let Some(now) = now else { return false };
    if now.project != dest.project {
        return false;
    }
    let own = project(state, target, &dest.project).and_then(|p| p.repo.as_ref()).map(|r| r.root.clone());
    let a = now.worktree.clone().or_else(|| own.clone());
    let b = dest.worktree.clone().or(own);
    a == b
}

/// Why a thread cannot be moved now; `None`: it can.
pub fn blocked(state: &AppState, key: &ThreadKey) -> Option<&'static str> {
    let Some(s) = state.summary(key) else { return Some("This thread is no longer listed") };
    if s.archived {
        return Some("An archived thread cannot be moved");
    }
    if !can(state, key, &Capability::ThreadMove) {
        return Some("This machine's hirdd cannot move threads yet; update it");
    }
    let connected = state.target(&key.target).is_some_and(|t| t.connected());
    if !connected || state.stopped_distro(&key.target).is_some() {
        return Some("Its machine is not connected");
    }
    if !state.control(key).may_act() {
        return Some("This thread is in use elsewhere");
    }
    None
}

/// Whether a move changes this thread's working directory: its provider can, and the folder
/// differs from the one it works in.
pub fn changes_folder(state: &AppState, key: &ThreadKey, folder: &str) -> bool {
    can(state, key, &Capability::ThreadMoveWorkingDirectory) && state.summary(key).is_some_and(|s| s.cwd.as_str().trim_end_matches(['/', '\\']) != folder.trim_end_matches(['/', '\\']))
}

fn threads(n: usize) -> String {
    if n == 1 { "1 thread".to_owned() } else { format!("{n} threads") }
}

// ── The Move dialog ──────────────────────────────────────────────────────────────────────

/// A project in the dialog's dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectChoice {
    /// Its id on the target.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its folder (the row's second line).
    pub folder: String,
}

/// The Move dialog: Project (the machine's projects), Worktree (optional: the project's
/// checkouts), what will happen to the working directory, Move and Cancel. The machine never
/// changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveDialog {
    /// The threads it moves (those that can be moved), in the order given.
    pub keys: Vec<ThreadKey>,
    /// Their machine.
    pub target: TargetId,
    /// "Move “Fix frame decoder”" or "Move 3 threads".
    pub title: String,
    /// The chosen project (its id).
    pub project: Option<String>,
    /// The chosen checkout's root; `None`: the project's own folder.
    pub worktree: Option<String>,
    /// "1 of 3 is in use elsewhere and stays where it is", when some are left out.
    pub skipped: Option<String>,
    /// Why nothing can be moved (the dialog then offers only Close).
    pub blocked: Option<String>,
}

impl MoveDialog {
    /// The dialog for `keys` (one thread, or a selection in the order shown).
    pub fn new(state: &AppState, keys: &[ThreadKey]) -> Self {
        let machines: BTreeSet<&TargetId> = keys.iter().map(|k| &k.target).collect();
        let target = keys.first().map(|k| k.target.clone()).unwrap_or_else(|| TargetId::new(""));
        let title = match keys {
            [one] => format!("Move “{}”", state.summary(one).map_or_else(|| "this thread".to_owned(), |s| s.title.clone())),
            _ => format!("Move {}", threads(keys.len())),
        };
        let mut d = Self { keys: Vec::new(), target: target.clone(), title, project: None, worktree: None, skipped: None, blocked: None };
        if keys.is_empty() {
            d.blocked = Some("Nothing to move".into());
            return d;
        }
        if machines.len() > 1 {
            d.blocked = Some(format!("These threads are on {} machines. {OTHER_MACHINE}; select threads of one machine.", machines.len()));
            return d;
        }
        let mut skips: Vec<&'static str> = Vec::new();
        for k in keys {
            match blocked(state, k) {
                None => d.keys.push(k.clone()),
                Some(why) => skips.push(why),
            }
        }
        if d.keys.is_empty() {
            d.blocked = Some(skips.first().copied().unwrap_or("Nothing can be moved").to_owned());
            return d;
        }
        if !skips.is_empty() {
            let why = skips[0].trim_start_matches("This thread is ").trim_start_matches("This ");
            d.skipped = Some(format!("{} of {} cannot be moved ({}); {} where {} {}", skips.len(), keys.len(), why.to_lowercase(), if skips.len() == 1 { "it stays" } else { "they stay" }, if skips.len() == 1 { "it" } else { "they" }, if skips.len() == 1 { "is" } else { "are" }));
        }
        let list = projects_on(state, &target);
        if list.is_empty() {
            d.blocked = Some(format!("{} has no projects yet. Create one first.", state.target_name(&target)));
            return d;
        }
        // Preselect the first project that is not where the (first) thread is now.
        let now = current(state, &d.keys[0]);
        d.project = list.iter().find(|p| now.as_ref().is_none_or(|n| n.project != p.wire_id)).or(list.first()).map(|p| p.wire_id.clone());
        d
    }

    /// The machine's projects, for the dropdown.
    pub fn projects(&self, state: &AppState) -> Vec<ProjectChoice> {
        projects_on(state, &self.target).into_iter().map(|p| ProjectChoice { id: p.wire_id.clone(), name: p.name.clone(), folder: p.folder.clone() }).collect()
    }

    fn chosen<'a>(&self, state: &'a AppState) -> Option<&'a Project> {
        self.project.as_deref().and_then(|id| project(state, &self.target, id))
    }

    /// The chosen project's name.
    pub fn project_label(&self, state: &AppState) -> String {
        self.chosen(state).map_or_else(|| "Choose a project".to_owned(), |p| p.name.clone())
    }

    /// Choose a project (the worktree goes back to the project's own folder).
    pub fn set_project(&mut self, id: &str) {
        if self.project.as_deref() != Some(id) {
            self.project = Some(id.to_owned());
            self.worktree = None;
        }
    }

    /// The chosen project's worktrees (empty outside git: the Worktree field is then off).
    pub fn worktrees(&self, state: &AppState) -> Vec<WorktreeChoice> {
        self.chosen(state).map(|p| worktrees(state, p)).unwrap_or_default()
    }

    /// The Worktree field's text.
    pub fn worktree_label(&self, state: &AppState) -> String {
        let list = self.worktrees(state);
        if list.is_empty() {
            return "None".to_owned();
        }
        match &self.worktree {
            None => list.iter().find(|w| w.own).map_or_else(|| "The project's own folder".to_owned(), |w| format!("{} · the project's own", w.label)),
            Some(root) => list.iter().find(|w| &w.root == root).map_or_else(|| basename(root).to_owned(), |w| w.label.clone()),
        }
    }

    /// Choose a worktree (`None`, or the project's own checkout: the project's folder).
    pub fn set_worktree(&mut self, state: &AppState, root: Option<&str>) {
        let own = self.worktrees(state).into_iter().find(|w| w.own).map(|w| w.root);
        self.worktree = root.filter(|r| Some(*r) != own.as_deref()).map(str::to_owned);
    }

    /// Where the threads go.
    pub fn destination(&self) -> Option<Destination> {
        Some(Destination { project: self.project.clone()?, worktree: self.worktree.clone() })
    }

    /// The folder the agents work in after the move, where their harness can change it.
    pub fn folder(&self, state: &AppState) -> Option<String> {
        self.chosen(state).map(|p| folder_for(p, self.worktree.as_deref()))
    }

    /// The moves Move sends: every thread not already there.
    pub fn moves(&self, state: &AppState) -> Vec<(ThreadKey, Destination)> {
        let Some(dest) = self.destination() else { return Vec::new() };
        self.keys.iter().filter(|k| !already(state, &self.target, current(state, k).as_ref(), &dest)).map(|k| (k.clone(), dest.clone())).collect()
    }

    /// Move is offered: something can be moved and is not already there.
    pub fn can_move(&self, state: &AppState) -> bool {
        self.blocked.is_none() && !self.moves(state).is_empty()
    }

    /// What will happen to the working directory — the capability sentence. One thread:
    /// "The agent will work in <path> from its next turn" or "Only where HIRD lists it
    /// changes; the agent keeps working in <old path>".
    pub fn sentence(&self, state: &AppState) -> String {
        if let Some(b) = &self.blocked {
            return b.clone();
        }
        let Some(folder) = self.folder(state) else { return String::new() };
        let moves = self.moves(state);
        if moves.is_empty() {
            return if self.keys.len() == 1 { "It is already there.".to_owned() } else { "They are already there.".to_owned() };
        }
        let follow: Vec<&ThreadKey> = moves.iter().map(|(k, _)| k).filter(|k| changes_folder(state, k, &folder)).collect();
        let running = moves.iter().any(|(k, _)| follow.contains(&k) && state.summary(k).is_some_and(|s| matches!(s.state, ThreadState::Running | ThreadState::Waiting | ThreadState::NeedsAttention)));
        let tail = if running { " A running turn finishes where it is." } else { "" };
        if let [(k, _)] = moves.as_slice() {
            let cwd = state.summary(k).map(|s| s.cwd.to_string()).unwrap_or_default();
            return if follow.is_empty() {
                format!("Only where HIRD lists it changes; the agent keeps working in {cwd}.")
            } else {
                format!("The agent will work in {folder} from its next turn.{tail}")
            };
        }
        let (n, m) = (follow.len(), moves.len() - follow.len());
        match (n, m) {
            (0, _) => "Only where HIRD lists them changes; the agents keep working in their folders.".to_owned(),
            (_, 0) => format!("The agents will work in {folder} from their next turn.{tail}"),
            _ => format!(
                "{n} {} will work in {folder} from {} next turn. For {m}, only where HIRD lists {} changes; {} keep{} {} folder.{tail}",
                if n == 1 { "agent" } else { "agents" },
                if n == 1 { "its" } else { "their" },
                if m == 1 { "it" } else { "them" },
                if m == 1 { "it" } else { "they" },
                if m == 1 { "s" } else { "" },
                if m == 1 { "its" } else { "their" },
            ),
        }
    }

    /// Whether the move changes some agent's working directory.
    pub fn changes_folder(&self, state: &AppState) -> bool {
        let Some(folder) = self.folder(state) else { return false };
        self.moves(state).iter().any(|(k, _)| changes_folder(state, k, &folder))
    }
    /// The dialog (screens 78, 79) on the dialog host: the machine as a fact (never chosen),
    /// `project` and `worktree` selectors (the worktree's off, with why, when the project has
    /// no other checkout), what happens to the working directory, who is left out, `move`
    /// (Enter) and Cancel — or only Close when nothing can move.
    pub fn view(&self, state: &AppState) -> crate::dialog_view::DialogView {
        use crate::dialog_view::{Action, Block, DialogView, DialogWidth, MenuEntry, Selector};
        let mut v = DialogView::new("move", self.title.clone(), DialogWidth::Form);
        v.body.push(Block::fact("Machine", state.target_name(&self.target)).with_caption(Some("A thread stays on its machine")));
        if let Some(b) = &self.blocked {
            v.body.push(Block::warning(b.clone()));
            v.actions = vec![Action::close()];
            return v;
        }
        let menu = self
            .projects(state)
            .into_iter()
            .map(|c| MenuEntry::Item { checked: self.project.as_deref() == Some(c.id.as_str()), id: format!("move.project.{}", c.id), label: c.name, trailing: None, detail: Some(c.folder), disabled: None })
            .collect();
        v.body.push(Block::Selector(Selector { name: "project".into(), label: "Project".into(), value: self.project_label(state), reason: None, menu, caption: None }));
        let trees = self.worktrees(state);
        let (menu, reason) = if trees.len() > 1 {
            let menu = trees
                .iter()
                .map(|w| MenuEntry::Item {
                    id: format!("move.worktree.{}", if w.own { "own" } else { w.root.as_str() }),
                    label: if w.own { format!("{} · the project's own", w.label) } else { w.label.clone() },
                    checked: if w.own { self.worktree.is_none() } else { self.worktree.as_deref() == Some(w.root.as_str()) },
                    trailing: None,
                    detail: Some(w.root.clone()),
                    disabled: None,
                })
                .collect();
            (menu, None)
        } else {
            (Vec::new(), Some(if trees.is_empty() { "This project is not in git." } else { "HIRD knows no other checkout of this project here." }.to_owned()))
        };
        v.body.push(Block::Selector(Selector { name: "worktree".into(), label: "Worktree".into(), value: self.worktree_label(state), caption: reason.clone(), reason, menu }));
        let sentence = self.sentence(state);
        if !sentence.is_empty() {
            v.body.push(Block::info(sentence));
        }
        if let Some(why) = &self.skipped {
            v.body.push(Block::info(format!("{why}.")));
        }
        // Why Move is off is the sentence above ("It is already there.").
        v.actions = vec![Action::primary("move", "Move").disabled((!self.can_move(state)).then(String::new)), Action::cancel()];
        v
    }

    /// Applies a choice of the `project` or `worktree` selector.
    pub fn choose(&mut self, state: &AppState, item: &str) {
        if let Some(id) = item.strip_prefix("move.project.") {
            self.set_project(id);
        } else if let Some(root) = item.strip_prefix("move.worktree.") {
            self.set_worktree(state, (root != "own").then_some(root));
        }
    }
}

// ── Drag and drop ────────────────────────────────────────────────────────────────────────

/// Rows can be dragged to another group only when the grouping has a project or worktree
/// level: grouped by machine alone (or not at all) there is nothing to move to.
pub fn can_drag(grouping: Grouping) -> bool {
    grouping.project || grouping.worktree
}

pub const UNDO: &str = "Undo";
pub const UNDO_HINT: &str = "Put them back where they were";

/// The hit-transparent preview shown when rows are dragged over a destination.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DragGhost {
    pub title: String,
    pub hint: Option<String>,
    pub refused: bool,
    pub hit_test_transparent: bool,
}

pub fn drag_ghost(state: &AppState, keys: &[ThreadKey], drop: &Drop) -> DragGhost {
    let title = match keys {
        [one] => state.summary(one).map_or_else(|| "1 thread".to_owned(), |s| s.title.clone()),
        many => format!("{} threads", many.len()),
    };
    let hint = match drop {
        Drop::Move { label, confirm: true, .. } => Some(format!("Move to {label}…")),
        Drop::Move { label, .. } => Some(format!("Move to {label}")),
        Drop::Refused(why) => Some(why.clone()),
        Drop::Nothing => None,
    };
    DragGhost { title, hint, refused: matches!(drop, Drop::Refused(_)), hit_test_transparent: true }
}

/// What dropping dragged rows on a section does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drop {
    /// Nothing: not a group (Pinned, Muted, Archived), or the rows' own group.
    Nothing,
    /// Not allowed: the reason, shown as the hint with the not-allowed cursor.
    Refused(String),
    /// Move these threads there. `label` names the group ("api", "hird · feature-x");
    /// `confirm`: some agent's working directory changes, so ask first.
    Move {
        /// The threads, in the order given (those already there and those that cannot be
        /// moved are left out).
        keys: Vec<ThreadKey>,
        /// Where.
        to: Destination,
        /// The group's name.
        label: String,
        /// Ask first: a working directory changes.
        confirm: bool,
    },
}

/// What dropping `dragged` on `section` does, under `grouping`. Drop on a project's section
/// (its heading, a machine of it, or a group) = move to that project's registration **on the
/// threads' own machine** (cross-machine-projects), and to the group's checkout when grouping
/// by worktree and the group is on that machine. A thread never changes machine: when the
/// project has no registration there, the drop is refused in words.
pub fn drop_on(state: &AppState, grouping: Grouping, section: &Section, dragged: &[ThreadKey]) -> Drop {
    let droppable = matches!(section.kind, SectionKind::Group | SectionKind::Project(_) | SectionKind::Machine(_));
    if !can_drag(grouping) || !droppable || dragged.is_empty() {
        return Drop::Nothing;
    }
    let machines: BTreeSet<&TargetId> = dragged.iter().map(|k| &k.target).collect();
    let [machine] = machines.into_iter().collect::<Vec<_>>()[..] else { return Drop::Refused(OTHER_MACHINE.to_owned()) };
    // Every dragged row already in this group: nothing happens.
    if section.kind == SectionKind::Group
        && dragged.iter().all(|k| crate::sidebar::section_of(state, grouping, k).as_deref() == Some(section.id.as_str()))
    {
        return Drop::Nothing;
    }
    const NOT_A_PROJECT: &str = "This folder is not a project yet; create a project for it first";
    let action_keys = section.action_keys();
    let identity = section.header.as_ref().and_then(|h| h.identity.clone()).filter(|_| grouping.project);
    let key = match identity {
        Some(key) if key.starts_with("t:") => return Drop::Refused(NOT_A_PROJECT.to_owned()),
        Some(key) => key,
        None => {
            // Without the project level: the one project the group's threads are in.
            if section.kind != SectionKind::Group {
                return Drop::Nothing;
            }
            let mut projects = BTreeSet::new();
            for k in &action_keys {
                match state.project_of(k) {
                    Some(p) => {
                        projects.insert(p.key());
                    }
                    None => return Drop::Refused(NOT_A_PROJECT.to_owned()),
                }
            }
            let mut projects = projects.into_iter();
            match (projects.next(), projects.next()) {
                (Some(key), None) => key,
                (None, _) => return Drop::Nothing,
                (Some(_), Some(_)) => return Drop::Refused("This group holds several projects; drop on one of them".to_owned()),
            }
        }
    };
    let registrations = state.registrations_of_key(&key);
    let Some(first) = registrations.first() else { return Drop::Nothing };
    let name = state.project_name(first).to_owned();
    let Some(p) = registrations.iter().copied().find(|p| &p.target == machine) else {
        return Drop::Refused(format!("{name} is not on {}. {OTHER_MACHINE}", state.target_name(machine)));
    };
    let pid = p.wire_id.clone();
    let mut label = name;
    let mut worktree = None;
    let rows: Vec<&ThreadKey> = action_keys.iter().filter(|k| &k.target == machine).collect();
    // A worktree group names one checkout, on its machine: another machine's cannot be one of
    // this thread's.
    let worktree_group = grouping.worktree && section.kind == SectionKind::Group && p.repo.is_some();
    // (A worktree group's id carries its worktree, `|b:`; "No worktree" has none.)
    let elsewhere = grouping.worktree && section.kind == SectionKind::Group && rows.is_empty()
        && !action_keys.is_empty() && section.id.contains("|b:");
    if elsewhere {
        return Drop::Refused(format!("This worktree is on another machine; drop on {label} or its machine"));
    }
    // A heading (project, machine) or a group without a checkout of its own names only the
    // project: a thread already in it stays where it is, in its own checkout.
    // "No worktree" (no `|b:` in its id), or a group whose rows report no checkout, names no
    // checkout either.
    let checkout_group = worktree_group && !rows.is_empty() && section.id.contains("|b:");
    let mut project_only = !checkout_group;
    if checkout_group {
        let roots: BTreeSet<Option<String>> = rows.iter().map(|k| state.summary(k).and_then(checkout_of)).collect();
        if roots.len() != 1 {
            return Drop::Refused("This group holds several checkouts; drop on one of them".to_owned());
        }
        match roots.into_iter().next() {
            Some(Some(root)) => {
                let wl = rows.iter().find_map(|k| state.summary(k).and_then(checkout_label)).unwrap_or_else(|| basename(&root).to_owned());
                label = format!("{label} · {wl}");
                let own = p.repo.as_ref().map(|r| r.root.clone());
                worktree = (Some(&root) != own.as_ref()).then_some(root);
            }
            _ => project_only = true,
        }
    }
    let to = Destination { project: pid, worktree };
    let mut keys = Vec::new();
    let mut why = None;
    for k in dragged {
        let now = current(state, k);
        if crate::sidebar::section_of(state, grouping, k).as_deref() == Some(section.id.as_str())
            || already(state, machine, now.as_ref(), &to)
            || project_only && now.as_ref().is_some_and(|n| n.project == to.project)
        {
            continue;
        }
        match blocked(state, k) {
            None => keys.push(k.clone()),
            Some(w) => why = why.or(Some(w)),
        }
    }
    if keys.is_empty() {
        return why.map_or(Drop::Nothing, |w| Drop::Refused(w.to_owned()));
    }
    let folder = folder_for(p, to.worktree.as_deref());
    let confirm = keys.iter().any(|k| changes_folder(state, k, &folder));
    Drop::Move { keys, to, label, confirm }
}

/// The confirmation of a drop that changes a working directory: "Move 2 threads to api?" and
/// the same sentence as the Move dialog.
pub fn drop_dialog(state: &AppState, keys: &[ThreadKey], to: &Destination) -> MoveDialog {
    let mut d = MoveDialog::new(state, keys);
    d.project = Some(to.project.clone());
    d.worktree = to.worktree.clone();
    d
}

// ── What a move leaves behind ────────────────────────────────────────────────────────────

/// The bottom bar after a move that needed no confirmation: "Moved 2 threads to api · Undo".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveNotice {
    /// "Moved 2 threads to api".
    pub text: String,
    /// Undo: each thread back where it was (`None`: where its folder puts it).
    pub undo: Vec<(ThreadKey, Option<Destination>)>,
}

/// What Undo sends for a thread: its placement before the move (`None`: it had none, so the
/// placement is forgotten and its folder decides again).
pub fn undo_of(state: &AppState, key: &ThreadKey) -> Option<Destination> {
    let s = state.summary(key)?;
    let pl = s.placement.as_ref()?;
    Some(Destination { project: pl.project.to_string(), worktree: pl.worktree.as_ref().map(ToString::to_string) })
}

/// The notice for moving `keys` to the group or project called `label`.
pub fn notice(state: &AppState, keys: &[ThreadKey], label: &str) -> MoveNotice {
    let text = match keys {
        [one] => format!("Moved “{}” to {label}", state.summary(one).map_or_else(|| "the thread".to_owned(), |s| s.title.clone())),
        _ => format!("Moved {} to {label}", threads(keys.len())),
    };
    MoveNotice { text, undo: keys.iter().map(|k| (k.clone(), undo_of(state, k))).collect() }
}

/// The name of a destination: "api", or "api · feature-x" with a worktree.
pub fn label(state: &AppState, target: &TargetId, to: &Destination) -> String {
    let Some(p) = project(state, target, &to.project) else { return to.project.clone() };
    match &to.worktree {
        None => p.name.clone(),
        Some(root) => {
            let wl = worktrees(state, p).into_iter().find(|w| &w.root == root).map_or_else(|| basename(root).to_owned(), |w| w.label);
            format!("{} · {wl}", p.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_join_with_the_targets_separator() {
        assert_eq!(join("/srv/wt", "."), "/srv/wt");
        assert_eq!(join("/srv/wt/", "services/billing"), "/srv/wt/services/billing");
        assert_eq!(join("C:\\wt", "services/billing"), "C:\\wt\\services\\billing");
        assert_eq!(basename("/srv/wt/hotfix/"), "hotfix");
    }
}
