//! Projects (docs/05-threads.md#projects): folders the user created, with names the user gave
//! them, and which project a thread belongs to.
//!
//! Projects are stored on the target (`project/list`, `project/create`, …) and each summary
//! says which one its thread belongs to (`ProjectRef.kind` and `id`): the target applies the
//! matching rule. [`project_for`] is the same rule, kept for a target that does not resolve
//! projects itself.

use yaac_protocol::TargetId;

/// Where a folder sits inside a git repository.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepoLocation {
    /// The repository (its shared git directory), on that machine.
    pub repo: String,
    /// The folder relative to its checkout's root: "." for the root, "services/billing".
    pub relative: String,
    /// The checkout's name, when it is not the main one ("feature-x").
    pub checkout: Option<String>,
    /// The checkout's root (its top-level directory), on that machine.
    pub root: String,
}

/// A project the user created.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Project {
    /// Unique across targets in this window: `<target>/<id>`.
    pub id: String,
    /// The target's own id for it (`ProjectId`).
    pub wire_id: String,
    /// The name the user gave it.
    pub name: String,
    /// Its machine.
    pub target: TargetId,
    /// Its folder.
    pub folder: String,
    /// Where that folder sits in a repository, when it is in one.
    pub repo: Option<RepoLocation>,
    /// Whether its `yaacd` discovers threads YAAC did not start in it (P428); `None` from a
    /// `yaacd` that cannot change it, which then has no menu item for it.
    pub discovery: Option<bool>,
    #[serde(default)]
    pub change_folder_supported: bool,
    #[serde(default)]
    pub folder_missing: Option<bool>,
}

/// The project header's item that turns thread discovery off (P428).
pub const DISABLE_DISCOVERY: &str = "Disable thread discovery for this project";
/// The project header's item that turns it back on.
pub const RESUME_DISCOVERY: &str = "Resume thread discovery for this project";
pub const DISCOVERY_PAUSED: &str = "Discovery paused";

impl Project {
    /// The project header's discovery item (P428): its label and the value it sets, or `None`
    /// when this project's `yaacd` cannot change it.
    pub fn discovery_item(&self) -> Option<(&'static str, bool)> {
        self.discovery.map(|on| if on { (DISABLE_DISCOVERY, false) } else { (RESUME_DISCOVERY, true) })
    }
}

impl RepoLocation {
    /// From the wire.
    pub fn from_wire(r: &yaac_protocol::RepoLocation) -> Self {
        Self { repo: r.repo.to_string(), relative: r.relative.clone(), checkout: r.worktree_name.clone(), root: r.root.to_string() }
    }
}

impl Project {
    /// From the wire, on `target`.
    pub fn from_wire(target: &TargetId, p: yaac_protocol::Project) -> Self {
        Self {
            id: format!("{target}/{}", p.id),
            wire_id: p.id.to_string(),
            name: p.name,
            target: target.clone(),
            folder: p.folder.to_string(),
            repo: p.repo.as_ref().map(RepoLocation::from_wire),
            change_folder_supported: p.icon_repo_identity.is_some(),
            folder_missing: p.folder_missing,
            discovery: match p.discovery {
                Some(yaac_protocol::ProjectDiscovery::Enabled) => Some(true),
                Some(yaac_protocol::ProjectDiscovery::Disabled) => Some(false),
                // An older yaacd, or a state this build does not know: nothing to offer.
                Some(yaac_protocol::ProjectDiscovery::Other(_)) | None => None,
            },
        }
    }
}

/// Where a thread runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// The machine.
    pub target: TargetId,
    /// The working directory.
    pub folder: String,
    /// Its place in a repository, when it is in one.
    pub repo: Option<RepoLocation>,
}

fn components(path: &str) -> Vec<&str> {
    path.split(['/', '\\']).filter(|c| !c.is_empty() && *c != ".").collect()
}

/// Whether `inner` is `outer` or inside it, by whole path components.
pub fn contains(outer: &str, inner: &str) -> bool {
    let (o, i) = (components(outer), components(inner));
    o.len() <= i.len() && o.iter().zip(&i).all(|(a, b)| a == b)
}

/// The project a thread belongs to: first the repository rule (same repository and the
/// thread's relative path inside the project's — whichever checkout it is in), then the folder
/// rule (the deepest project folder containing the thread's folder). `None`: a temporary
/// project.
pub fn project_for<'a>(projects: &'a [Project], loc: &Location) -> Option<&'a Project> {
    let same_machine = projects.iter().filter(|p| p.target == loc.target);
    if let Some(trepo) = &loc.repo {
        let best = same_machine
            .clone()
            .filter_map(|p| {
                let prepo = p.repo.as_ref()?;
                (prepo.repo == trepo.repo && contains(&prepo.relative, &trepo.relative))
                    .then(|| (components(&prepo.relative).len(), p))
            })
            .max_by_key(|(depth, _)| *depth);
        if let Some((_, p)) = best {
            return Some(p);
        }
    }
    let main = loc.repo.as_ref().filter(|repo| repo.checkout.is_some())
        .and_then(|repo| repo.repo.rsplit_once(['/', '\\']))
        .filter(|(_, name)| *name == ".git").map(|(folder, _)| folder);
    same_machine
        .filter(|p| contains(&p.folder, &loc.folder)
            || p.repo.is_none() && main.is_some_and(|folder| contains(&p.folder, folder)))
        .max_by_key(|p| components(&p.folder).len())
}

/// The last folder name, for prefilling "Name" in Create project.
pub fn suggested_name(folder: &str) -> String {
    components(folder).last().map_or_else(|| folder.to_owned(), |s| (*s).to_owned())
}

/// What the Create project dialog shows of its folder browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Browse {
    /// The folder shown.
    pub path: String,
    /// Its parent, to go up.
    pub parent: Option<String>,
    /// Its subfolders: path and name.
    pub folders: Vec<(String, String)>,
    /// Still reading it, or why it could not be read.
    pub note: Option<String>,
    /// Only the first entries came back.
    pub truncated: bool,
}

/// The id of the browser row that goes up a folder.
pub const BROWSE_PARENT: &str = "browse.parent";

pub fn browse_view(state: &crate::state::AppState, target: &TargetId, path: &str) -> Browse {
    use crate::state::FsListingState;
    match state.fs_listings.get(&(target.clone(), path.to_owned())) {
        Some(FsListingState::Ready(list)) => Browse {
            path: list.path.to_string(),
            parent: list.parent.as_ref().map(ToString::to_string),
            folders: list.entries.iter().filter(|entry| entry.kind == yaac_protocol::FsEntryKind::Directory)
                .map(|entry| (entry.path.to_string(), entry.name.clone())).collect(),
            note: None,
            truncated: list.truncated,
        },
        Some(FsListingState::Failed(error)) => Browse { path: path.to_owned(), note: Some(error.clone()), ..Default::default() },
        _ => Browse { path: path.to_owned(), note: Some("Reading the folder…".into()), ..Default::default() },
    }
}

/// Create project (screen 29) on the dialog host: the machine as a fact; the folder (`folder`)
/// with Browse… (`browse`) and, when open, the folder browser (`folders`: its rows choose a
/// subfolder, "Use this folder" (`use`) takes the one shown); "Use the repository root"
/// (`root`) when the folder is inside one; the name (`name`); how many threads move into it;
/// Create project (Enter, unavailable until both are given) and Cancel.
#[allow(clippy::too_many_arguments, reason = "the dialog's draft, given as plain values")]
pub fn create_dialog(machine: &str, folder: &str, name: &str, repo_root: Option<&str>, moving: usize, browse: Option<&Browse>) -> crate::dialog_view::DialogView {
    use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, ListView, Value};
    let mut v = DialogView::new("create-project", "Create project", DialogWidth::Form);
    v.body.push(Block::fact("Machine", machine));
    v.body.push(Block::Group {
        label: "Folder".into(),
        value: Value::Controls {
            controls: vec![
                Control::Field { name: "folder".into(), value: folder.into(), placeholder: "/home/dev/project".into(), lines: 1, width: None, error: None },
                Control::Button { name: "browse".into(), label: "Browse…".into() },
            ],
        },
        caption: Some("Prefilled from the thread's folder. Shorten it if the project is a parent folder.".into()),
    });
    if let Some(b) = browse {
        let mut items: Vec<(String, String)> = Vec::new();
        if b.parent.is_some() {
            items.push((BROWSE_PARENT.into(), "Parent folder".into()));
        }
        items.extend(b.folders.iter().map(|(path, name)| (format!("browse.{path}"), name.clone())));
        let note = b.note.clone().or_else(|| b.truncated.then(|| "Only the first entries are shown.".to_owned()));
        let action = b.note.is_none().then(|| ("use".to_owned(), "Use this folder".to_owned()));
        v.body.push(Block::List(ListView { name: "folders".into(), header: b.path.clone(), action, items, note }));
    }
    if let Some(root) = repo_root.filter(|r| *r != folder) {
        v.body.push(Block::Button { name: "root".into(), label: "Use the repository root".into(), caption: Some(root.to_owned()) });
    }
    v.body.push(Block::field("Name", "name", name, "billing-service"));
    let noun = if moving == 1 { "thread" } else { "threads" };
    v.body.push(Block::info(format!("{moving} {noun} in this folder will move into the project.")));
    let why = if folder.trim().is_empty() {
        Some("Choose a folder")
    } else if name.trim().is_empty() {
        Some("Name the project")
    } else {
        None
    };
    v.actions = vec![Action::primary("create", "Create project").disabled(why), Action::cancel()];
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proj(name: &str, folder: &str, repo: Option<(&str, &str)>) -> Project {
        Project {
            id: name.to_owned(),
            wire_id: name.to_owned(),
            name: name.to_owned(),
            target: TargetId::new("m"),
            folder: folder.to_owned(),
            repo: repo.map(|(r, rel)| RepoLocation { repo: r.to_owned(), relative: rel.to_owned(), checkout: None, root: String::new() }),
            discovery: Some(true),
            change_folder_supported: true,
            folder_missing: None,
        }
    }

    fn at(folder: &str, repo: Option<(&str, &str)>) -> Location {
        Location {
            target: TargetId::new("m"),
            folder: folder.to_owned(),
            repo: repo.map(|(r, rel)| RepoLocation { repo: r.to_owned(), relative: rel.to_owned(), checkout: Some("wt".into()), root: String::new() }),
        }
    }

    #[test]
    fn the_deepest_containing_folder_wins() {
        let home_and_abc = [proj("~", "~", None), proj("abc", "~/projects/abc", None)];
        let abc = [proj("abc", "~/projects/abc", None)];
        let cases: [(&[Project], &str, Option<&str>); 4] = [
            (&home_and_abc, "~/projects/abc/123", Some("abc")),
            (&home_and_abc, "~/projects", Some("~")),
            (&abc, "~/projects/abc/123/src", Some("abc")),
            (&abc, "~/other", None),
        ];
        for (projects, folder, want) in cases {
            assert_eq!(project_for(projects, &at(folder, None)).map(|p| p.name.as_str()), want, "{folder}");
        }
        // Whole components only: abc does not contain abcdef.
        assert_eq!(project_for(&abc, &at("~/projects/abcdef", None)), None);
    }

    #[test]
    fn a_repository_match_beats_an_outer_folder() {
        let yaac = proj("yaac", "~/code/yaac", Some(("yaac.git", ".")));
        let billing = proj("Billing", "~/code/mono/services/billing", Some(("mono.git", "services/billing")));
        let home = proj("Home", "~", None);
        let cases: [(&[Project], Location, Option<&str>); 5] = [
            (std::slice::from_ref(&yaac), at("~/code/yaac-wt/feature-x", Some(("yaac.git", "."))), Some("yaac")),
            (std::slice::from_ref(&yaac), at("~/.codex/worktrees/a1b2/yaac/crates", Some(("yaac.git", "crates"))), Some("yaac")),
            (std::slice::from_ref(&billing), at("~/wt/hotfix/services/billing/src", Some(("mono.git", "services/billing/src"))), Some("Billing")),
            (std::slice::from_ref(&billing), at("~/wt/hotfix/services/search", Some(("mono.git", "services/search"))), None),
            (&[home, yaac.clone()], at("~/code/yaac-wt/feature-x", Some(("yaac.git", "."))), Some("yaac")),
        ];
        for (projects, loc, want) in cases {
            assert_eq!(project_for(projects, &loc).map(|p| p.name.as_str()), want, "{loc:?}");
        }
        // Another machine's projects never match.
        let mut other = at("~/code/yaac", None);
        other.target = TargetId::new("elsewhere");
        assert_eq!(project_for(std::slice::from_ref(&yaac), &other), None);
        assert_eq!(suggested_name("~/projects/abc/123"), "123");
    }
}
