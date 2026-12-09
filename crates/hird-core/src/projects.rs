//! Projects (docs/05-threads.md#projects): folders the user created, with names the user gave
//! them, and which project a thread belongs to.
//!
//! Projects are stored on the target (`project/list`, `project/create`, …) and each summary
//! says which one its thread belongs to (`ProjectRef.kind` and `id`): the target applies the
//! matching rule. [`project_for`] is the same rule, kept for a target that does not resolve
//! projects itself.

use hird_protocol::TargetId;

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
    /// Whether its `hirdd` discovers threads HIRD did not start in it (P428); `None` from a
    /// `hirdd` that cannot change it, which then has no menu item for it.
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
    /// when this project's `hirdd` cannot change it.
    pub fn discovery_item(&self) -> Option<(&'static str, bool)> {
        self.discovery.map(|on| if on { (DISABLE_DISCOVERY, false) } else { (RESUME_DISCOVERY, true) })
    }
}

impl RepoLocation {
    /// From the wire.
    pub fn from_wire(r: &hird_protocol::RepoLocation) -> Self {
        Self { repo: r.repo.to_string(), relative: r.relative.clone(), checkout: r.worktree_name.clone(), root: r.root.to_string() }
    }
}

impl Project {
    /// From the wire, on `target`.
    pub fn from_wire(target: &TargetId, p: hird_protocol::Project) -> Self {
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
                Some(hird_protocol::ProjectDiscovery::Enabled) => Some(true),
                Some(hird_protocol::ProjectDiscovery::Disabled) => Some(false),
                // An older hirdd, or a state this build does not know: nothing to offer.
                Some(hird_protocol::ProjectDiscovery::Other(_)) | None => None,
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
            folders: list.entries.iter().filter(|entry| entry.kind == hird_protocol::FsEntryKind::Directory)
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
    use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, Value};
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
        v.body.push(browse_block(b));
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

/// The folder browser of Create project: its rows choose a subfolder, "Use this folder" (`use`)
/// takes the one shown.
fn browse_block(b: &Browse) -> crate::dialog_view::Block {
    use crate::dialog_view::{Block, ListView};
    let mut items: Vec<(String, String)> = Vec::new();
    if b.parent.is_some() {
        items.push((BROWSE_PARENT.into(), "Parent folder".into()));
    }
    items.extend(b.folders.iter().map(|(path, name)| (format!("browse.{path}"), name.clone())));
    let note = b.note.clone().or_else(|| b.truncated.then(|| "Only the first entries are shown.".to_owned()));
    let action = b.note.is_none().then(|| ("use".to_owned(), "Use this folder".to_owned()));
    Block::List(ListView { name: "folders".into(), header: b.path.clone(), action, items, note })
}

/// The selector of Create project's source (`source`): a folder already on the machine
/// (`source.folder`), or a repository to clone (`source.clone`). Offered only when the target
/// can clone (`projectClone`).
pub const SOURCE: &str = "source";
pub const SOURCE_FOLDER: &str = "source.folder";
pub const SOURCE_CLONE: &str = "source.clone";

pub fn source_selector(cloning: bool) -> crate::dialog_view::Block {
    use crate::dialog_view::{Block, MenuEntry, Selector};
    let choices = [(SOURCE_FOLDER, "A folder on the machine", !cloning), (SOURCE_CLONE, "Clone a repository", cloning)];
    let value = choices.iter().find(|c| c.2).map_or("", |c| c.1);
    let menu = choices.iter().map(|(id, label, checked)| MenuEntry::Item { id: (*id).into(), label: (*label).into(), checked: *checked, trailing: None, detail: None, disabled: None }).collect();
    Block::Selector(Selector { name: SOURCE.into(), label: "From".into(), value: value.into(), reason: None, menu, caption: None })
}

/// The folder `git clone` would make for `url`: its last path segment without `.git`
/// (`https://github.com/o/widgets.git` → `widgets`, `git@host:o/r` → `r`,
/// `https://dev.azure.com/o/p/_git/widgets` → `widgets`). Empty when there is none.
pub fn repo_folder_name(url: &str) -> String {
    let u = url.trim().trim_end_matches(['/', '\\']);
    let u = u.strip_suffix(".git").unwrap_or(u).trim_end_matches(['/', '\\']);
    let last = u.rsplit(['/', '\\', ':']).next().unwrap_or("");
    if last.contains('@') || last.is_empty() || last == "." || last == ".." { String::new() } else { last.to_owned() }
}

/// Whether `name` is one folder: not empty, not `.`/`..`, no separator (as `hirdd` checks).
pub fn valid_folder_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// The folder that holds `folder` (`/home/dev/api` → `/home/dev`, `~/x` → `~`); `~` for `~`.
pub fn parent_folder(folder: &str) -> String {
    let f = folder.trim();
    let f = if f.len() > 1 { f.trim_end_matches(['/', '\\']) } else { f };
    if f.is_empty() || f == "~" {
        return "~".into();
    }
    match f.rfind(['/', '\\']) {
        Some(0) => "/".into(),
        Some(i) if f[..i].ends_with(':') => f[..=i].to_owned(),
        Some(i) => f[..i].to_owned(),
        None => "~".into(),
    }
}

/// Where a clone this window asked for stands, as the dialog shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneProgress<'a> {
    Idle,
    Running,
    Failed { message: &'a str, unknown: bool },
}

/// What the clone half of Create project holds.
#[derive(Clone, Copy, Debug)]
pub struct CloneView<'a> {
    pub machine: &'a str,
    pub url: &'a str,
    pub parent: &'a str,
    pub folder_name: &'a str,
    pub name: &'a str,
    pub progress: CloneProgress<'a>,
}

/// Why Clone cannot be pressed yet, if it cannot.
pub fn clone_blocked(v: &CloneView<'_>) -> Option<&'static str> {
    if v.progress == CloneProgress::Running {
        Some("Cloning…")
    } else if v.url.trim().is_empty() {
        Some("Enter the repository's URL")
    } else if v.parent.trim().is_empty() {
        Some("Choose where to clone it")
    } else if !valid_folder_name(v.folder_name.trim()) {
        Some("Name its folder: one folder, without / or \\")
    } else if v.name.trim().is_empty() {
        Some("Name the project")
    } else {
        None
    }
}

/// Create project from a repository (screen 29, "From: Clone a repository"): the machine; the
/// source selector; the repository's URL (`url`); where it is cloned (`parent`) with Browse…
/// (`browse`) and its folder browser; the clone's folder (`folderName`, the repository's name
/// unless changed); the project's name (`name`); how the clone is going; Clone (`clone`, Enter,
/// unavailable until everything is given and while it runs) and Cancel.
pub fn clone_dialog(c: &CloneView<'_>, browse: Option<&Browse>) -> crate::dialog_view::DialogView {
    use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, Tone, Value};
    let mut v = DialogView::new("create-project", "Create project", DialogWidth::Form);
    v.body.push(Block::fact("Machine", c.machine));
    v.body.push(source_selector(true));
    let field = |name: &str, value: &str, placeholder: &str| Control::Field { name: name.into(), value: value.into(), placeholder: placeholder.into(), lines: 1, width: None, error: None };
    v.body.push(Block::Group {
        label: "Repository".into(),
        value: Value::Controls { controls: vec![field("url", c.url, "https://github.com/owner/repo.git")] },
        caption: Some(format!("GitHub and Azure DevOps sign in with gh or az on {} when they can; any other URL is cloned with git as it is.", c.machine)),
    });
    v.body.push(Block::Group {
        label: "Clone into".into(),
        value: Value::Controls { controls: vec![field("parent", c.parent, "/home/dev/src"), Control::Button { name: "browse".into(), label: "Browse…".into() }] },
        caption: None,
    });
    if let Some(b) = browse {
        v.body.push(browse_block(b));
    }
    let folder = c.folder_name.trim();
    let into = (!c.parent.trim().is_empty() && valid_folder_name(folder)).then(|| format!("Clones into {}/{folder}", c.parent.trim().trim_end_matches(['/', '\\'])));
    v.body.push(Block::Group { label: "Folder".into(), value: Value::Controls { controls: vec![field("folderName", c.folder_name, "repo")] }, caption: into });
    v.body.push(Block::field("Name", "name", c.name, "billing-service"));
    match c.progress {
        CloneProgress::Idle => {}
        CloneProgress::Running => v.body.push(Block::info(format!(
            "Cloning on {}… A big repository can take a while. Closing this leaves the clone running; the project appears when it is done.",
            c.machine
        ))),
        CloneProgress::Failed { message, .. } => v.body.push(Block::Status { tone: Tone::Error, text: message.to_owned() }),
    }
    let label = if matches!(c.progress, CloneProgress::Failed { unknown: true, .. }) { "Check and clone" } else { "Clone" };
    let mut close = Action::cancel();
    if c.progress == CloneProgress::Running {
        close.label = "Close".into();
    }
    v.actions = vec![Action::primary("clone", label).disabled(clone_blocked(c)), close];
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
        let hird = proj("hird", "~/code/hird", Some(("hird.git", ".")));
        let billing = proj("Billing", "~/code/mono/services/billing", Some(("mono.git", "services/billing")));
        let home = proj("Home", "~", None);
        let cases: [(&[Project], Location, Option<&str>); 5] = [
            (std::slice::from_ref(&hird), at("~/code/hird-wt/feature-x", Some(("hird.git", "."))), Some("hird")),
            (std::slice::from_ref(&hird), at("~/.codex/worktrees/a1b2/hird/crates", Some(("hird.git", "crates"))), Some("hird")),
            (std::slice::from_ref(&billing), at("~/wt/hotfix/services/billing/src", Some(("mono.git", "services/billing/src"))), Some("Billing")),
            (std::slice::from_ref(&billing), at("~/wt/hotfix/services/search", Some(("mono.git", "services/search"))), None),
            (&[home, hird.clone()], at("~/code/hird-wt/feature-x", Some(("hird.git", "."))), Some("hird")),
        ];
        for (projects, loc, want) in cases {
            assert_eq!(project_for(projects, &loc).map(|p| p.name.as_str()), want, "{loc:?}");
        }
        // Another machine's projects never match.
        let mut other = at("~/code/hird", None);
        other.target = TargetId::new("elsewhere");
        assert_eq!(project_for(std::slice::from_ref(&hird), &other), None);
        assert_eq!(suggested_name("~/projects/abc/123"), "123");
    }

    #[test]
    fn a_clone_is_named_after_its_repository_and_goes_beside_the_folder() {
        for (url, want) in [
            ("https://github.com/acme/widgets.git", "widgets"),
            ("https://github.com/acme/widgets/", "widgets"),
            ("git@github.com:acme/widgets.git", "widgets"),
            ("https://contoso@dev.azure.com/contoso/Big%20Project/_git/widgets", "widgets"),
            ("/srv/git/widgets.git", "widgets"),
            ("https://github.com/", "github.com"),
            ("git@host:", ""),
            ("", ""),
        ] {
            assert_eq!(repo_folder_name(url), want, "{url}");
        }
        for (folder, want) in [("/home/dev/api", "/home/dev"), ("/home/dev/api/", "/home/dev"), ("/srv", "/"), ("~", "~"), ("~/x", "~"), ("C:\\src\\api", "C:\\src"), ("C:\\api", "C:\\")] {
            assert_eq!(parent_folder(folder), want, "{folder}");
        }
        assert!(valid_folder_name("widgets") && !valid_folder_name("a/b") && !valid_folder_name("..") && !valid_folder_name(" x"));
    }

    #[test]
    fn clone_is_offered_once_everything_is_given_and_not_while_it_runs() {
        let mut c = CloneView { machine: "devbox", url: "", parent: "/home/dev", folder_name: "", name: "", progress: CloneProgress::Idle };
        assert_eq!(clone_blocked(&c), Some("Enter the repository's URL"));
        c.url = "https://github.com/acme/widgets.git";
        c.folder_name = "a/b";
        assert!(clone_blocked(&c).is_some_and(|why| why.starts_with("Name its folder")));
        c.folder_name = "widgets";
        c.name = "widgets";
        assert_eq!(clone_blocked(&c), None);
        let v = clone_dialog(&c, None);
        assert_eq!(v.enter_action(), Some("clone"));
        assert_eq!(v.initial_focus().as_deref(), Some("field.url"));
        let j = serde_json::to_string(&v).unwrap();
        assert!(j.contains("Clones into /home/dev/widgets"), "{j}");
        c.progress = CloneProgress::Running;
        let running = clone_dialog(&c, None);
        assert_eq!(running.enter_action(), None);
        assert_eq!(running.actions[1].label, "Close");
        c.progress = CloneProgress::Failed { message: "lost", unknown: true };
        assert_eq!(clone_dialog(&c, None).actions[0].label, "Check and clone");
    }
}
