//! The new-thread sentence and New worktree (P608, P609; docs/07-ui.md#new-thread).
//!
//! A new thread's empty state reads "Create a thread for ‹project› on ‹machine› in the
//! worktree ‹worktree›" (cross-machine-projects): three inline selectors — the project (one
//! entry per project, whichever machines it is on), the machine (the machines the project is
//! on, a disconnected one disabled with its reason), and the checkouts on that machine — its own
//! first — and **New worktree…** when the project's `hirdd` has the `worktrees` feature. New
//! worktree asks for one name and creates `<the project's checkout>/.wt/<name>` on the branch
//! of that name (`worktree/create`); the draft then starts there. When the target has the
//! `worktreeBase` feature (P613) the dialog also asks what the new branch is **based on**: the
//! project's local and remote branches (`worktree/branches`), narrowed by fuzzy match as the
//! user types, the checkout's own branch chosen first. Everything here reads state and
//! capabilities, never the provider's kind. Renderers (egui and Android) draw this model.

use hird_protocol::{BranchInfo, TargetId, WorktreeBranchesResult};

use crate::dialog_view::{Action, Block, DialogView, DialogWidth, ListView};
use crate::moving::WorktreeChoice;
use crate::state::{AppState, NewThreadDraft};

/// The words before the project selector.
pub const LEAD: &str = "Create a thread for";
/// The words between the project and the machine selectors.
pub const ON: &str = "on";
/// The words between the machine and the worktree selectors.
pub const JOIN: &str = "in the worktree";
/// The project selector before a project is chosen.
pub const CHOOSE_PROJECT: &str = "Choose a project";
/// The worktree selector when the draft's folder is none of the listed checkouts.
pub const CHOOSE_WORKTREE: &str = "Choose a worktree";
/// The worktree menu's last row.
pub const NEW_WORKTREE: &str = "New worktree…";
/// Where new worktrees go, relative to the project's checkout (P609).
pub const WORKTREE_DIR: &str = ".wt";
/// The New worktree dialog's branch filter field and list (P613).
pub const BASE: &str = "base";
pub const BRANCHES: &str = "branches";
/// A branch row's id is this prefix and the branch's full ref ([`full_ref`]).
pub const BRANCH: &str = "branch:";

/// A listed branch's full ref: `refs/heads/<name>` or `refs/remotes/<name>`. A local branch
/// can be named like a remote one (`origin/topic`); the ref tells them apart.
pub fn full_ref(b: &BranchInfo) -> String {
    if b.remote.is_some() { format!("refs/remotes/{}", b.name) } else { format!("refs/heads/{}", b.name) }
}

/// Whether `target`'s `hirdd` lists and creates worktrees now (connected, `worktrees`).
pub fn supported(state: &AppState, target: &TargetId) -> bool {
    state.target(target).is_some_and(|t| t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.worktrees))
}

/// Whether `target`'s `hirdd` lists branches and starts a worktree from one (`worktreeBase`).
pub fn base_supported(state: &AppState, target: &TargetId) -> bool {
    supported(state, target) && state.target(target).is_some_and(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.worktree_base))
}

/// The empty state of a new-thread draft, as data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sentence {
    /// The project selector's text: the project's name, or [`CHOOSE_PROJECT`].
    pub project: String,
    /// A project is chosen.
    pub project_chosen: bool,
    /// The machine selector's text (the draft's machine); `None` before a project is chosen.
    pub machine: Option<String>,
    /// The machine menu: the machines the project is on.
    pub machines: Vec<MachineChoice>,
    /// The worktree selector's text; `None`: no worktree part (no project, or not in git and
    /// nothing listed).
    pub worktree: Option<String>,
    /// The worktree menu: the checkouts, each with whether it is the draft's.
    pub worktrees: Vec<(WorktreeChoice, bool)>,
    /// The menu ends with [`NEW_WORKTREE`].
    pub can_create: bool,
    /// The quiet line under the sentence: the machine and the folder the thread starts in.
    pub detail: Option<String>,
}

/// The sentence for `draft`.
pub fn sentence(state: &AppState, draft: &NewThreadDraft) -> Sentence {
    let project = draft.project.as_ref().and_then(|id| state.projects.iter().find(|p| &p.id == id));
    let worktrees = crate::moving::draft_worktrees(state, draft);
    let can_create = project.is_some_and(|p| supported(state, &p.target) && (p.repo.is_some() || !worktrees.is_empty()));
    let worktree = (project.is_some() && (!worktrees.is_empty() || can_create)).then(|| {
        worktrees.iter().find(|(_, selected)| *selected).map_or_else(|| CHOOSE_WORKTREE.to_owned(), |(w, _)| w.label.clone())
    });
    let machine = draft.target.as_ref().map(|t| state.target_name(t));
    let detail = match (machine, &draft.cwd) {
        (Some(m), Some(cwd)) => Some(format!("{m} · {cwd}")),
        (Some(m), None) => Some(m),
        _ => None,
    };
    let machines = project.map(|p| machines(state, p)).unwrap_or_default();
    Sentence {
        project: project.map_or_else(|| CHOOSE_PROJECT.to_owned(), |p| state.project_name(p).to_owned()),
        project_chosen: project.is_some(),
        machine: project.map(|p| state.target_name(&p.target)),
        machines,
        worktree,
        worktrees,
        can_create,
        detail,
    }
}

/// One machine of the draft's machine menu: a registration of the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineChoice {
    pub target: TargetId,
    /// The machine's name.
    pub name: String,
    /// The registration there (window-unique project id): choosing the machine chooses it.
    pub project: String,
    /// The draft is on it.
    pub selected: bool,
    /// Why it cannot be chosen (not connected), in words.
    pub disabled: Option<String>,
}

/// Why a new thread cannot start on `target` now, in words: it is not connected.
pub fn machine_unavailable(state: &AppState, target: &TargetId) -> Option<String> {
    let t = state.target(target)?;
    if t.connected() {
        return None;
    }
    let name = state.target_name(target);
    let word = if !t.entry.enabled {
        t.off_detail().map_or_else(|| "off".to_owned(), str::to_owned)
    } else {
        t.entry.state.detail.clone().unwrap_or_else(|| t.entry.state.status.as_str().to_owned())
    };
    Some(format!("{name} is not connected ({word})"))
}

/// The machines project `p` is on, in the window's target order, `p`'s own selected.
pub fn machines(state: &AppState, p: &crate::projects::Project) -> Vec<MachineChoice> {
    let regs = state.registrations(p);
    let rank = |t: &TargetId| state.targets.iter().position(|r| &r.entry.id == t).unwrap_or(usize::MAX);
    let mut out: Vec<MachineChoice> = regs
        .into_iter()
        .map(|r| MachineChoice {
            target: r.target.clone(),
            name: state.target_name(&r.target),
            project: r.id.clone(),
            selected: r.id == p.id,
            disabled: machine_unavailable(state, &r.target),
        })
        .collect();
    out.sort_by(|a, b| rank(&a.target).cmp(&rank(&b.target)).then_with(|| a.name.cmp(&b.name)).then_with(|| b.selected.cmp(&a.selected)));
    // One row per machine: two registrations of the project on one machine show it once
    // (the draft's own, else the earliest).
    out.dedup_by(|b, a| a.target == b.target);
    out
}

/// One entry of the draft's project menu: a project, whichever machines it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectChoice {
    /// The registration choosing it picks ([`default_registration`]).
    pub id: String,
    pub name: String,
    /// The machines it is on, for the row's detail: `devbox, local`.
    pub machines: String,
    /// The draft is in this project.
    pub selected: bool,
}

/// Each project's latest thread activity, in seconds, and the machine it was on: one pass over
/// the threads for every project. Worked out only when a menu or an action needs it, never on
/// every frame (invariant 7).
pub fn recency(state: &AppState) -> std::collections::HashMap<String, (i64, TargetId)> {
    let mut by_id: std::collections::HashMap<&str, (i64, &TargetId)> = std::collections::HashMap::new();
    for (k, r) in &state.threads {
        let Some(p) = state.project_of_summary(k, &r.summary) else { continue };
        let Some(t) = crate::time::secs(&r.summary.updated_at) else { continue };
        let e = by_id.entry(p.id.as_str()).or_insert((t, &k.target));
        if t > e.0 {
            *e = (t, &k.target);
        }
    }
    let mut out: std::collections::HashMap<String, (i64, TargetId)> = std::collections::HashMap::new();
    for (id, (t, target)) in by_id {
        let Some(p) = state.project(id) else { continue };
        let e = out.entry(p.key()).or_insert((t, target.clone()));
        if t > e.0 {
            *e = (t, target.clone());
        }
    }
    out
}

/// The project's latest thread activity and its machine, for one project.
fn latest_activity(state: &AppState, key: &str) -> Option<(i64, TargetId)> {
    let regs = state.registrations_of_key(key);
    state
        .threads
        .iter()
        .filter(|(k, r)| state.project_of_summary(k, &r.summary).is_some_and(|p| regs.iter().any(|q| q.id == p.id)))
        .filter_map(|(k, r)| crate::time::secs(&r.summary.updated_at).map(|t| (t, k.target.clone())))
        .max_by_key(|(t, _)| *t)
}

/// The registration a new thread in project `key` starts on (cross-machine-projects): on
/// `from` (the heading or thread New Thread came from) when the project is there; else the
/// machine of the project's latest thread; else the hub's machine when the project is there;
/// else the first machine of its menu.
pub fn default_registration<'a>(state: &'a AppState, key: &str, from: Option<&TargetId>) -> Option<&'a crate::projects::Project> {
    default_registration_with(state, key, from, None)
}

/// [`default_registration`] with the projects' [`recency`] already worked out.
fn default_registration_with<'a>(
    state: &'a AppState,
    key: &str,
    from: Option<&TargetId>,
    recency: Option<&std::collections::HashMap<String, (i64, TargetId)>>,
) -> Option<&'a crate::projects::Project> {
    let regs = state.registrations_of_key(key);
    let on = |t: &TargetId| regs.iter().copied().find(|p| &p.target == t);
    let latest = || match recency {
        Some(r) => r.get(key).map(|(_, t)| t.clone()),
        None => latest_activity(state, key).map(|(_, t)| t),
    };
    from.and_then(on)
        .or_else(|| latest().and_then(|t| on(&t)))
        .or_else(|| state.targets.iter().find(|t| t.hosts_hub()).and_then(|t| on(&t.entry.id)))
        .or_else(|| {
            let first = regs.first()?;
            machines(state, first).first().and_then(|m| on(&m.target))
        })
}

/// The draft's project menu: one entry per project (not by machine), most recent first.
/// Choosing one keeps the draft's machine (`from`) when the project is there.
pub fn projects(state: &AppState, selected: Option<&str>, from: Option<&TargetId>) -> Vec<ProjectChoice> {
    let selected_key = selected.and_then(|id| state.project(id)).map(crate::projects::Project::key);
    let recency = recency(state);
    let mut keys: Vec<String> = Vec::new();
    for p in &state.projects {
        let key = p.key();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut out: Vec<(i64, ProjectChoice)> = keys
        .into_iter()
        .filter_map(|key| {
            let regs = state.registrations_of_key(&key);
            let first = *regs.first()?;
            let chosen = if selected_key.as_deref() == Some(key.as_str()) {
                selected.and_then(|id| state.project(id)).unwrap_or(first)
            } else {
                default_registration_with(state, &key, from, Some(&recency)).unwrap_or(first)
            };
            let mut names: Vec<String> = machines(state, first).into_iter().map(|m| m.name).collect();
            names.dedup();
            Some((
                recency.get(&key).map_or(i64::MIN, |(t, _)| *t),
                ProjectChoice {
                    id: chosen.id.clone(),
                    name: state.project_name(first).to_owned(),
                    machines: names.join(", "),
                    selected: selected_key.as_deref() == Some(key.as_str()),
                },
            ))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    out.into_iter().map(|(_, c)| c).collect()
}

/// Where the New worktree dialog is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The user is typing the name.
    Editing,
    /// `worktree/create` was sent; the answer is awaited.
    Creating,
    /// The target refused, in words; the user can change the name and try again.
    Failed(String),
}

/// The branches a new worktree can start from (`worktree/branches`, P613).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Branches {
    /// The target has no `worktreeBase`: the dialog asks only for the name.
    Unsupported,
    /// Asked; not answered yet.
    Reading,
    Ready(WorktreeBranchesResult),
    /// The target could not list them, in words: the worktree starts from the checkout.
    Failed(String),
}

/// The New worktree dialog (P609): one name, for the folder under `.wt/` and the branch; and,
/// under `worktreeBase`, the branch it is based on (P613).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWorktree {
    /// The draft that starts in the new worktree.
    pub draft: u64,
    /// The project (window-unique id).
    pub project: String,
    /// The name typed so far.
    pub name: String,
    /// Where it is.
    pub status: Status,
    /// The branch filter field: the chosen branch, or what the user typed to find another.
    pub base: String,
    /// The branch it is based on, by its full ref ([`full_ref`]); `None` until the branches
    /// are read (or when they cannot be).
    pub chosen: Option<String>,
    /// The project's branches.
    pub branches: Branches,
    /// The name last suggested from a chosen branch: a name still equal to it (or empty)
    /// follows the next choice.
    pub suggested: String,
    /// Changes whenever the dialog replaces a field's text (a renderer drops its draft).
    pub revision: u32,
}

/// Why `name` cannot be a worktree name, checked before asking the target (which checks
/// again, with git's own rules for the branch).
pub fn invalid_name(name: &str) -> Option<&'static str> {
    let t = name.trim();
    if t.is_empty() {
        return Some("Name the worktree");
    }
    if t == "." || t == ".." || t.starts_with('-') || t.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()) {
        return Some("Use one folder name: letters, digits, - _ or .");
    }
    None
}

impl NewWorktree {
    /// The dialog for `project`'s `draft`, its branches still to be read when `with_base`.
    pub fn new(draft: u64, project: String, with_base: bool) -> Self {
        let branches = if with_base { Branches::Reading } else { Branches::Unsupported };
        Self { draft, project, name: String::new(), status: Status::Editing, base: String::new(), chosen: None, branches, suggested: String::new(), revision: 0 }
    }

    fn listed(&self) -> &[BranchInfo] {
        match &self.branches {
            Branches::Ready(r) => &r.branches,
            _ => &[],
        }
    }

    fn branch(&self, name: &str) -> Option<&BranchInfo> {
        self.listed().iter().find(|b| b.name == name)
    }

    fn by_ref(&self, r: &str) -> Option<&BranchInfo> {
        self.listed().iter().find(|b| full_ref(b) == r)
    }

    /// The chosen branch, as listed.
    pub fn chosen_branch(&self) -> Option<&BranchInfo> {
        self.chosen.as_deref().and_then(|r| self.by_ref(r))
    }

    /// The name is a local branch that exists: it is checked out as it is, from no base.
    fn existing(&self) -> bool {
        let n = self.name.trim();
        self.listed().iter().any(|b| b.remote.is_none() && b.name == n)
    }

    /// What the branch filter is narrowed by: nothing while it shows the chosen branch.
    fn query(&self) -> &str {
        let q = self.base.trim();
        if self.chosen_branch().is_some_and(|b| b.name == q) { "" } else { q }
    }

    /// The branches the filter matches, best first (all of them, in the target's order —
    /// local, then remote, most recent first — while it is not narrowed).
    pub fn matches(&self) -> Vec<&BranchInfo> {
        let q = self.query();
        if q.is_empty() {
            return self.listed().iter().collect();
        }
        let mut scored: Vec<_> = self.listed().iter().filter_map(|b| Some((crate::commands::fuzzy_score(q, &b.name), b)).filter(|(s, _)| *s > 0)).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        scored.into_iter().map(|(_, b)| b).collect()
    }

    /// The target answered `worktree/branches`: the checkout's own branch is chosen first.
    pub fn branches_read(&mut self, result: Result<WorktreeBranchesResult, String>) {
        self.branches = match result {
            Ok(r) => Branches::Ready(r),
            Err(e) => Branches::Failed(e),
        };
        if self.chosen.is_none() && self.base.trim().is_empty() {
            let first = self.listed().iter().find(|b| b.head).or_else(|| self.listed().first()).map(|b| (b.name.clone(), full_ref(b)));
            if let Some((name, r)) = first {
                self.base = name;
                self.chosen = Some(r);
                self.revision += 1;
            }
        }
    }

    /// The user edited the name.
    pub fn edit_name(&mut self, text: &str) {
        if self.status != Status::Creating && self.name != text {
            text.clone_into(&mut self.name);
            self.status = Status::Editing;
        }
    }

    /// The user edited the branch filter.
    pub fn edit_base(&mut self, text: &str) {
        if self.status != Status::Creating && self.base != text {
            text.clone_into(&mut self.base);
            self.status = Status::Editing;
        }
    }

    /// The user chose a row of the branch list ([`BRANCH`] and its full ref). The name follows a
    /// chosen branch (its name without the remote) while it is empty or still the last
    /// suggestion. Returns whether it was a listed branch.
    pub fn choose(&mut self, item: &str) -> bool {
        if self.status == Status::Creating {
            return false;
        }
        let Some(b) = item.strip_prefix(BRANCH).and_then(|r| self.by_ref(r)).cloned() else { return false };
        self.base.clone_from(&b.name);
        self.chosen = Some(full_ref(&b));
        let short = match &b.remote {
            Some(r) => b.name.strip_prefix(r.as_str()).and_then(|s| s.strip_prefix('/')).unwrap_or(&b.name),
            None => &b.name,
        };
        let follows = self.name.trim().is_empty() || self.name == self.suggested;
        // One folder name: `feature/x` is suggested as `feature-x`.
        let short = short.replace(['/', '\\'], "-");
        if follows && invalid_name(&short).is_none() {
            self.name.clone_from(&short);
            self.suggested = short;
        }
        self.status = Status::Editing;
        self.revision += 1;
        true
    }

    /// Enter, or Create worktree: whether to create now. A branch filter that does not show the
    /// chosen branch first chooses its best match (exactly named, else the best fuzzy one) —
    /// only while the branches are listed: otherwise what was typed there is not a choice and
    /// the worktree starts from the checkout.
    pub fn submit(&mut self) -> bool {
        if matches!(self.branches, Branches::Ready(_)) && !self.query().is_empty() {
            let q = self.base.trim().to_owned();
            let pick = self.branch(&q).or_else(|| self.matches().first().copied()).map(|b| format!("{BRANCH}{}", full_ref(b)));
            if let Some(item) = pick {
                self.choose(&item);
            }
            return false;
        }
        self.blocked().is_none()
    }

    /// Why Create worktree is unavailable.
    pub fn blocked(&self) -> Option<&'static str> {
        if self.status == Status::Creating {
            return Some("Creating the worktree…");
        }
        if let Some(why) = invalid_name(&self.name) {
            return Some(why);
        }
        match &self.branches {
            Branches::Reading if !self.existing() => Some("Reading the branches…"),
            Branches::Ready(r) if !r.branches.is_empty() && !self.existing() && (self.chosen.is_none() || !self.query().is_empty()) => {
                Some("Choose the branch to start from")
            }
            _ => None,
        }
    }

    /// The branch to send as `worktree/create`'s `base`: the chosen one's full ref, unless the
    /// name is an existing local branch (checked out as it is) or the target cannot take one.
    pub fn base_to_send(&self) -> Option<String> {
        if !matches!(self.branches, Branches::Ready(_)) || self.existing() {
            return None;
        }
        self.chosen.clone()
    }

    /// The dialog for this state; `root` is the checkout the worktree goes under.
    pub fn view(&self, root: Option<&str>) -> DialogView {
        let mut v = DialogView::new("new-worktree", "New worktree", if self.branches == Branches::Unsupported { DialogWidth::Confirm } else { DialogWidth::Form });
        let name = self.name.trim();
        v.body.push(Block::field("Name", "name", &self.name, "fix-login"));
        let shown = if name.is_empty() { "<name>" } else { name };
        let at = root.map_or_else(|| format!("{WORKTREE_DIR}/{shown}"), |r| format!("{}/{WORKTREE_DIR}/{shown}", r.trim_end_matches(['/', '\\'])));
        if self.branches != Branches::Unsupported {
            v.body.push(Block::field("Based on", BASE, &self.base, "Type to filter the branches"));
            let items = self.matches().into_iter().map(|b| {
                let label = if b.head { format!("{} · current", b.name) } else { b.name.clone() };
                (format!("{BRANCH}{}", full_ref(b)), label)
            }).collect::<Vec<_>>();
            let note = match &self.branches {
                Branches::Reading => Some("Reading the branches…".to_owned()),
                Branches::Failed(e) => Some(format!("{e} The worktree starts from the current checkout.")),
                Branches::Ready(r) if r.branches.is_empty() => Some("No branches yet.".to_owned()),
                Branches::Ready(_) if items.is_empty() => Some(format!("No branches match “{}”.", self.query())),
                Branches::Ready(r) if r.truncated => Some("Only the first branches are listed.".to_owned()),
                _ => None,
            };
            v.body.push(Block::List(ListView { name: BRANCHES.into(), header: "Local and remote branches".into(), action: None, items, note, query: Some(BASE.into()), checks: None, dots: Vec::new() }));
        }
        let from = self.base_to_send().and_then(|_| self.chosen_branch()).map(|b| b.name.clone());
        let info = match (self.existing(), from.filter(|_| self.query().is_empty())) {
            (true, _) => format!("Created at {at} on the existing branch {shown}."),
            (false, Some(base)) => format!("Created at {at} on a new branch {shown}, from {base}."),
            (false, None) => format!("Created at {at} on the branch {shown} — a new branch from the current checkout unless one of that name exists."),
        };
        v.body.push(Block::info(info));
        if let Status::Failed(why) = &self.status {
            v.body.push(Block::warning(why.clone()));
        }
        let label = if self.status == Status::Creating { "Creating…" } else { "Create worktree" };
        v.actions = vec![Action::primary("create", label).disabled(self.blocked()), Action::cancel()];
        v
    }

    /// The checkout the worktree goes under: the project's own.
    pub fn root(&self, state: &AppState) -> Option<String> {
        let p = state.projects.iter().find(|p| p.id == self.project)?;
        crate::moving::worktrees(state, p).into_iter().find(|w| w.own).map(|w| w.root)
    }
}
