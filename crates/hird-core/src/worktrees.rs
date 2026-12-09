//! The new-thread sentence and New worktree (P608, P609; docs/07-ui.md#new-thread).
//!
//! A new thread's empty state reads "Create a thread for ‹project› in the worktree
//! ‹worktree›": two inline selectors, the second listing the project's checkouts — its own
//! first — and **New worktree…** when the project's `hirdd` has the `worktrees` feature. New
//! worktree asks for one name and creates `<the project's checkout>/.wt/<name>` on the branch
//! of that name (`worktree/create`); the draft then starts there. Everything here reads state
//! and capabilities, never the provider's kind. Renderers (egui, WPF, Android) draw this model.

use hird_protocol::TargetId;

use crate::dialog_view::{Action, Block, DialogView, DialogWidth};
use crate::moving::WorktreeChoice;
use crate::state::{AppState, NewThreadDraft};

/// The words before the project selector.
pub const LEAD: &str = "Create a thread for";
/// The words between the two selectors.
pub const JOIN: &str = "in the worktree";
/// The project selector before a project is chosen.
pub const CHOOSE_PROJECT: &str = "Choose a project";
/// The worktree selector when the draft's folder is none of the listed checkouts.
pub const CHOOSE_WORKTREE: &str = "Choose a worktree";
/// The worktree menu's last row.
pub const NEW_WORKTREE: &str = "New worktree…";
/// Where new worktrees go, relative to the project's checkout (P609).
pub const WORKTREE_DIR: &str = ".wt";

/// Whether `target`'s `hirdd` lists and creates worktrees now (connected, `worktrees`).
pub fn supported(state: &AppState, target: &TargetId) -> bool {
    state.target(target).is_some_and(|t| t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.worktrees))
}

/// The empty state of a new-thread draft, as data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sentence {
    /// The project selector's text: the project's name, or [`CHOOSE_PROJECT`].
    pub project: String,
    /// A project is chosen.
    pub project_chosen: bool,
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
    Sentence {
        project: project.map_or_else(|| CHOOSE_PROJECT.to_owned(), |p| p.name.clone()),
        project_chosen: project.is_some(),
        worktree,
        worktrees,
        can_create,
        detail,
    }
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

/// The New worktree dialog (P609): one name, for the folder under `.wt/` and the branch.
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
    /// The dialog for this state; `root` is the checkout the worktree goes under.
    pub fn view(&self, root: Option<&str>) -> DialogView {
        let mut v = DialogView::new("new-worktree", "New worktree", DialogWidth::Confirm);
        let name = self.name.trim();
        v.body.push(Block::field("Name", "name", &self.name, "fix-login"));
        let shown = if name.is_empty() { "<name>" } else { name };
        let at = root.map_or_else(|| format!("{WORKTREE_DIR}/{shown}"), |r| format!("{}/{WORKTREE_DIR}/{shown}", r.trim_end_matches(['/', '\\'])));
        v.body.push(Block::info(format!("Created at {at} on the branch {shown} — a new branch from the current checkout unless one of that name exists.")));
        if let Status::Failed(why) = &self.status {
            v.body.push(Block::warning(why.clone()));
        }
        let why = match self.status {
            Status::Creating => Some("Creating the worktree…"),
            _ => invalid_name(&self.name),
        };
        let label = if self.status == Status::Creating { "Creating…" } else { "Create worktree" };
        v.actions = vec![Action::primary("create", label).disabled(why), Action::cancel()];
        v
    }

    /// The checkout the worktree goes under: the project's own.
    pub fn root(&self, state: &AppState) -> Option<String> {
        let p = state.projects.iter().find(|p| p.id == self.project)?;
        crate::moving::worktrees(state, p).into_iter().find(|w| w.own).map(|w| w.root)
    }
}
