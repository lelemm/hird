//! The folder picker (P606, docs/05-threads.md#projects, screen 29a): one dialog, opened over
//! whatever asked for a folder on a target (Create project, Settings → Projects Add project and
//! Change folder), in every renderer.
//!
//! The picker is a pure model: what the user typed, which folder is shown, which is being
//! read. Listings come from the target's `fs/list` ([`AppState::fs_listings`]); the host calls
//! [`FolderPicker::sync`] after any change and asks for the folder it returns. While a folder
//! is read, or after it failed, the last folder that listed stays on screen; a failure is the
//! path field's error, in words for people.
//!
//! A filter field (P614) narrows the folder shown's subfolders by fuzzy match, best first; it
//! opens with the focus, ↑ and ↓ move through the matches, and Enter opens the one under the
//! cursor — or the best one. Going to another folder empties it.
//!
//! Path rules, shared with the folder fields that open it ([`resolve`]): `~`, `~/rest` and
//! `~\rest` are in the target user's home; an empty path is the home folder; `/…`, `\…`,
//! `C:\…` and `\\server\share` are full paths; anything else is relative — to the folder shown
//! in the picker, and refused in a project's Folder field ([`RELATIVE`]).

use hird_protocol::{FsEntryKind, FsListResult, TargetId};

use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, ListView, Value};
use crate::state::{AppState, FsListingState};

/// The dialog host's id of the picker.
pub const DIALOG_ID: &str = "folder-picker";
/// The list row that goes up a folder.
pub const PARENT: &str = "parent";
/// A list row's id is this prefix and the folder's path.
pub const FOLDER: &str = "folder:";
/// The field error of a path that is neither full nor in the home folder.
pub const RELATIVE: &str = "Enter a full path, or one starting with ~";
/// The note under a folder being read.
pub const READING: &str = "Reading the folder…";
/// The filter field's name and placeholder (P614).
pub const FILTER: &str = "filter";
pub const FILTER_PLACEHOLDER: &str = "Type to filter the folders";

// ── Paths ───────────────────────────────────────────────────────────────────────────────────

/// Whether `path` is a full path on some target: `/x`, `\x`, `\\server\share`, `C:\x`, `C:/x`.
pub fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    matches!(b.first(), Some(b'/' | b'\\')) || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
}

/// The separator a folder uses: `\` for a Windows path (no `/` in it), else `/`.
fn separator(folder: &str) -> char {
    if folder.contains('\\') && !folder.contains('/') { '\\' } else { '/' }
}

/// `rest` inside `folder`, joined with the folder's own separator.
pub fn join(folder: &str, rest: &str) -> String {
    let rest = rest.trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        return folder.to_owned();
    }
    let sep = separator(folder);
    if folder.ends_with(['/', '\\']) { format!("{folder}{rest}") } else { format!("{folder}{sep}{rest}") }
}

/// A folder without its trailing separators, except a root's own (`/`, `C:\`).
pub fn trimmed(folder: &str) -> &str {
    let t = folder.trim_end_matches(['/', '\\']);
    if t.is_empty() {
        &folder[..folder.len().min(1)]
    } else if t.len() == 2 && t.as_bytes()[1] == b':' && folder.len() > 2 {
        &folder[..3]
    } else {
        t
    }
}

/// Whether two full paths name the same folder (trailing separators aside).
pub fn same_folder(a: &str, b: &str) -> bool {
    trimmed(a) == trimmed(b)
}

/// The folder above `folder`, by its text; `None` at a root.
pub fn parent_of(folder: &str) -> Option<String> {
    let t = trimmed(folder);
    let cut = t.rfind(['/', '\\'])?;
    let parent = &t[..cut];
    if parent.is_empty() {
        // `/x` → `/`; `\\server` and `/` itself have none.
        return (t.len() > 1 && !t.starts_with("\\\\")).then(|| t[..1].to_owned());
    }
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        return (t.len() > 3).then(|| t[..3].to_owned());
    }
    if parent == "\\" {
        return None;
    }
    Some(parent.to_owned())
}

/// What a typed path names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// A full path.
    Full(String),
    /// The home folder, or a path in it, while the home folder is not known yet.
    NeedsHome,
    /// Neither full nor in the home folder, and nothing to resolve it against.
    Relative,
}

/// What `input` names on a target whose home folder is `home` (when known), relative paths
/// resolved against `base` (when given).
pub fn resolve(input: &str, home: Option<&str>, base: Option<&str>) -> Resolution {
    let t = input.trim();
    let in_home = |rest: &str| home.map_or(Resolution::NeedsHome, |h| Resolution::Full(join(h, rest)));
    if t.is_empty() || t == "~" {
        in_home("")
    } else if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\")) {
        in_home(rest)
    } else if is_absolute(t) {
        Resolution::Full(t.to_owned())
    } else if let Some(b) = base {
        Resolution::Full(join(b, t))
    } else {
        Resolution::Relative
    }
}

/// The target's home folder, once its listing (`fs/list` with no path) has come back.
pub fn home<'a>(state: &'a AppState, target: &TargetId) -> Option<&'a str> {
    match state.fs_listings.get(&(target.clone(), String::new())) {
        Some(FsListingState::Ready(list)) => Some(list.path.as_str()),
        _ => None,
    }
}

/// The error a project's Folder field shows for `folder`: a relative path (an empty one is
/// not an error, only unfinished).
pub fn folder_error(folder: &str) -> Option<&'static str> {
    (!folder.trim().is_empty() && resolve(folder, Some("/"), None) == Resolution::Relative).then_some(RELATIVE)
}

/// The folder to send for a project's Folder field: `~` and `~/…` resolved when the home folder
/// is known (an older `hirdd` expands only a bare `~`), else as typed.
pub fn for_target(state: &AppState, target: &TargetId, folder: &str) -> String {
    match resolve(folder, home(state, target), None) {
        Resolution::Full(path) => path,
        _ => folder.trim().to_owned(),
    }
}

/// The name a project in `folder` is offered: its last folder name (`~`: the home folder's).
/// Empty while that is not known.
pub fn suggested_name(folder: &str, home: Option<&str>) -> String {
    let path = match resolve(folder, home, None) {
        Resolution::Full(path) => path,
        Resolution::NeedsHome if folder.trim() == "~" => return String::new(),
        _ => folder.trim().to_owned(),
    };
    let t = trimmed(&path);
    t.rsplit(['/', '\\']).find(|c| !c.is_empty() && *c != "~").unwrap_or(t).to_owned()
}

/// Updates a draft's name after its folder changed: only a name that is empty or still the
/// last suggestion follows (a name the user typed is never replaced). `suggested` remembers the
/// suggestion; returns whether the name changed.
pub fn follow_name(name: &mut String, suggested: &mut String, folder: &str, home: Option<&str>) -> bool {
    let next = suggested_name(folder, home);
    if next == *suggested {
        return false;
    }
    let follows = name.trim().is_empty() || *name == *suggested;
    *suggested = next;
    if follows && *name != *suggested {
        name.clone_from(suggested);
        return true;
    }
    false
}

/// A listing failure in words for people: an older `hirdd` says `cannot list /x: ENOENT`.
pub fn describe_error(message: &str) -> String {
    let Some(rest) = message.strip_prefix("cannot list ") else { return message.to_owned() };
    let Some((path, code)) = rest.rsplit_once(": ") else { return message.to_owned() };
    match code {
        "ENOENT" => format!("No folder at {path}"),
        "ENOTDIR" => format!("{path} is not a folder"),
        "EACCES" | "EPERM" => format!("No permission to open {path}"),
        _ => format!("Cannot open {path}: {code}"),
    }
}

// ── The picker ──────────────────────────────────────────────────────────────────────────────

/// The picker's state. `fs/list` keys: `""` is the home folder, anything else a full path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderPicker {
    pub target: TargetId,
    /// The path field.
    pub field: String,
    /// The filter field (P614): narrows the subfolders shown.
    pub filter: String,
    /// Changes whenever the picker replaces a field's text (a renderer drops its draft).
    pub revision: u32,
    /// The user edited the field since the picker last set it.
    typed: bool,
    /// A path to go to, before it is resolved (`~/x` waits for the home folder).
    want: Option<String>,
    /// The folder being read or shown.
    at: Option<String>,
    /// The last folder that listed: on screen while another is read, or after it failed.
    shown: Option<String>,
    /// The folder last asked for: a new `at` is asked for afresh.
    asked: Option<String>,
    /// Opening: a folder that does not exist opens at its nearest existing parent.
    seeking: bool,
    /// Why the folder typed could not be opened.
    error: Option<String>,
}

/// What the picker shows: the dialog's content, renderer-neutral.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerView {
    pub field: String,
    /// The filter field.
    pub filter: String,
    pub error: Option<String>,
    /// The folder shown (its full path), when one has listed.
    pub folder: Option<String>,
    /// Its parent, to go up.
    pub parent: Option<String>,
    /// Its subfolders that match the filter, best first: path and name.
    pub folders: Vec<(String, String)>,
    /// Reading, empty, or only the first entries.
    pub note: Option<String>,
    /// The primary: `go` (Go to folder), `open` (Open folder: the best match of the filter) or
    /// `use` (Use this folder), and why it is unavailable.
    pub primary: &'static str,
    pub blocked: Option<String>,
}

/// What pressing the primary did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submit {
    /// The folder chosen: its full path.
    Use(String),
    /// Went to the typed folder (or nothing to do yet).
    Went,
}

impl FolderPicker {
    /// The picker on `target`, opening at `start` (a folder field's text: empty or relative
    /// opens at the home folder; a missing folder at its nearest existing parent).
    pub fn open(target: TargetId, start: &str) -> Self {
        let start = start.trim();
        let start = if folder_error(start).is_some() { "" } else { start };
        Self {
            target,
            field: start.to_owned(),
            filter: String::new(),
            revision: 0,
            typed: false,
            want: Some(start.to_owned()),
            at: None,
            shown: None,
            asked: None,
            seeking: true,
            error: None,
        }
    }

    fn listing<'a>(&self, state: &'a AppState, key: &str) -> Option<&'a FsListingState> {
        state.fs_listings.get(&(self.target.clone(), key.to_owned()))
    }

    fn shown_list<'a>(&self, state: &'a AppState) -> Option<&'a FsListResult> {
        match self.listing(state, self.shown.as_deref()?) {
            Some(FsListingState::Ready(list)) => Some(list),
            _ => None,
        }
    }

    /// The folder shown, as a full path.
    pub fn shown_path<'a>(&self, state: &'a AppState) -> Option<&'a str> {
        self.shown_list(state).map(|l| l.path.as_str())
    }

    fn go_to(&mut self, key: String) {
        self.at = Some(key);
        self.asked = None;
    }

    /// Advances after a listing came back or the user acted. Returns a folder to ask the
    /// target for (`fs/list`, afresh), if any.
    pub fn sync(&mut self, state: &AppState) -> Option<String> {
        if let Some(want) = self.want.clone() {
            let t = want.trim();
            if t.is_empty() || t == "~" {
                self.want = None;
                self.go_to(String::new());
            } else {
                let base = self.shown_path(state).map(str::to_owned);
                match resolve(t, home(state, &self.target), base.as_deref()) {
                    Resolution::Full(path) => {
                        self.want = None;
                        self.go_to(path);
                    }
                    Resolution::NeedsHome => match self.listing(state, "") {
                        None => return Some(String::new()),
                        Some(FsListingState::Failed(e)) => {
                            self.want = None;
                            self.seeking = false;
                            self.error = Some(describe_error(e));
                        }
                        _ => {}
                    },
                    Resolution::Relative => {
                        self.want = None;
                        self.error = Some(RELATIVE.to_owned());
                    }
                }
            }
        }
        let at = self.at.clone()?;
        if self.asked.as_ref() != Some(&at) {
            self.asked = Some(at.clone());
            return Some(at);
        }
        match self.listing(state, &at) {
            Some(FsListingState::Ready(list)) => {
                if self.shown.as_ref() != Some(&at) || self.seeking {
                    if self.shown.as_ref() != Some(&at) && !self.filter.is_empty() {
                        // Another folder: the filter was for the last one.
                        self.filter.clear();
                        self.revision += 1;
                    }
                    self.shown = Some(at);
                    self.seeking = false;
                    self.error = None;
                    self.typed = false;
                    if self.field != list.path.as_str() {
                        self.field = list.path.to_string();
                        self.revision += 1;
                    }
                }
                None
            }
            Some(FsListingState::Failed(e)) => {
                let up = if self.seeking { parent_of(&at).filter(|p| *p != at) } else { None };
                if let Some(up) = up {
                    self.go_to(up);
                    return self.sync(state);
                }
                self.seeking = false;
                self.error = Some(describe_error(e));
                // Back to the folder on screen (the field keeps what was typed).
                self.at = self.shown.clone();
                self.asked = self.at.clone();
                None
            }
            _ => None,
        }
    }

    /// The user edited the path field.
    pub fn edit(&mut self, text: &str) {
        if self.field != text {
            self.field = text.to_owned();
            self.typed = true;
            self.error = None;
        }
    }

    /// The user edited the filter field.
    pub fn filter_edit(&mut self, text: &str) {
        text.clone_into(&mut self.filter);
    }

    /// The subfolders of the folder shown that match the filter, best first (all of them, in
    /// the listing's order, while it is empty).
    fn matches<'a>(&self, list: &'a FsListResult) -> Vec<&'a hird_protocol::FsEntry> {
        let dirs = list.entries.iter().filter(|e| e.kind == FsEntryKind::Directory);
        let q = self.filter.trim();
        if q.is_empty() {
            return dirs.collect();
        }
        let mut scored: Vec<_> = dirs.filter_map(|e| Some((crate::commands::fuzzy_score(q, &e.name), e)).filter(|(s, _)| *s > 0)).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        scored.into_iter().map(|(_, e)| e).collect()
    }

    /// Goes to the home folder.
    pub fn home(&mut self) {
        self.error = None;
        self.typed = false;
        self.want = Some("~".to_owned());
    }

    /// Opens a row of the list ([`PARENT`] or [`FOLDER`] and a path): only rows of the folder
    /// shown are accepted. Returns whether it went somewhere.
    pub fn choose(&mut self, state: &AppState, item: &str) -> bool {
        let Some(list) = self.shown_list(state) else { return false };
        let to = if item == PARENT {
            list.parent.as_ref().map(ToString::to_string)
        } else {
            item.strip_prefix(FOLDER).filter(|path| {
                list.entries.iter().any(|e| e.kind == FsEntryKind::Directory && e.path.as_str() == *path)
            }).map(str::to_owned)
        };
        let Some(to) = to else { return false };
        self.error = None;
        self.typed = false;
        if self.field != to {
            self.field.clone_from(&to);
            self.revision += 1;
        }
        self.want = None;
        self.go_to(to);
        true
    }

    fn field_is_shown(&self, state: &AppState) -> bool {
        let Some(shown) = self.shown_path(state) else { return false };
        match resolve(&self.field, home(state, &self.target), Some(shown)) {
            Resolution::Full(path) => same_folder(&path, shown),
            _ => false,
        }
    }

    fn reading(&self) -> bool {
        self.want.is_some() || self.at.is_some() && self.at != self.shown
    }

    /// The primary (Enter): a typed path that is not the folder shown is gone to; else the
    /// folder shown is chosen.
    pub fn submit(&mut self, state: &AppState) -> Submit {
        if self.typed && !self.field_is_shown(state) {
            self.seeking = false;
            self.error = None;
            self.want = Some(self.field.clone());
            return Submit::Went;
        }
        if !self.filter.trim().is_empty() && !self.reading() {
            // Enter in the filter: the best match opens.
            let best = self.shown_list(state).and_then(|l| self.matches(l).first().map(|e| e.path.to_string()));
            if let Some(path) = best {
                self.choose(state, &format!("{FOLDER}{path}"));
                return Submit::Went;
            }
        }
        match self.shown_path(state) {
            Some(path) if !self.reading() => Submit::Use(path.to_owned()),
            _ => Submit::Went,
        }
    }

    /// What to show.
    pub fn view(&self, state: &AppState) -> PickerView {
        let list = self.shown_list(state);
        let reading = self.reading();
        let folders: Vec<(String, String)> = list.map(|l| {
            self.matches(l).into_iter().map(|e| (e.path.to_string(), e.name.clone())).collect()
        }).unwrap_or_default();
        let filtering = !self.filter.trim().is_empty();
        let note = if reading && self.error.is_none() {
            Some(READING.to_owned())
        } else if list.is_some() && folders.is_empty() && filtering {
            Some(format!("No folders match “{}”.", self.filter.trim()))
        } else if list.is_some_and(|l| l.truncated) {
            Some("Only the first entries are shown.".to_owned())
        } else if list.is_some() && folders.is_empty() {
            Some("No folders here.".to_owned())
        } else {
            None
        };
        let go = self.typed && !self.field_is_shown(state);
        let open = !go && filtering && !folders.is_empty();
        let blocked = if go {
            (self.field.trim().is_empty() && list.is_none()).then(|| READING.to_owned())
        } else if list.is_none() {
            Some(self.error.clone().unwrap_or_else(|| READING.to_owned()))
        } else if reading {
            Some(READING.to_owned())
        } else {
            None
        };
        PickerView {
            field: self.field.clone(),
            filter: self.filter.clone(),
            error: self.error.clone(),
            folder: list.map(|l| l.path.to_string()),
            // Parent folder is no match: hidden while filtering, so the best match is first.
            parent: list.and_then(|l| l.parent.as_ref().map(ToString::to_string)).filter(|_| !filtering),
            folders,
            note,
            primary: if go { "go" } else if open { "open" } else { "use" },
            blocked,
        }
    }
}

impl PickerView {
    /// The primary's label.
    pub fn primary_label(&self) -> &'static str {
        match self.primary {
            "go" => "Go to folder",
            "open" => "Open folder",
            _ => "Use this folder",
        }
    }

    /// The list's rows: Parent folder, then the subfolders.
    pub fn rows(&self) -> Vec<(String, String)> {
        let mut rows = Vec::with_capacity(self.folders.len() + 1);
        if self.parent.is_some() {
            rows.push((PARENT.to_owned(), "Parent folder".to_owned()));
        }
        rows.extend(self.folders.iter().map(|(path, name)| (format!("{FOLDER}{path}"), name.clone())));
        rows
    }
}

/// The picker on the dialog host (screen 29a): the machine; the path field (`path`, its error
/// the folder that could not be opened) with Home (`home`); the filter (`filter`, focused as it
/// opens, P614); the folder shown and its rows (`folders`: Parent folder, then subfolders — the
/// filter's matches, best first, while it has text; Enter or a click opens one); Go to folder,
/// Open folder or Use this folder (Enter) and Cancel (Esc: back to the dialog that opened it,
/// unchanged).
pub fn dialog(machine: &str, v: &PickerView) -> DialogView {
    let mut d = DialogView::new(DIALOG_ID, "Choose a folder", DialogWidth::Form);
    d.body.push(Block::fact("Machine", machine));
    d.body.push(Block::Group {
        label: "Folder".into(),
        value: Value::Controls {
            controls: vec![
                Control::Field { name: "path".into(), value: v.field.clone(), placeholder: "~/projects".into(), lines: 1, width: None, error: v.error.clone() },
                Control::Button { name: "home".into(), label: "Home".into() },
            ],
        },
        caption: Some("A full path, or one starting with ~. Enter goes to a folder you type.".into()),
    });
    d.body.push(Block::Group {
        label: "Filter".into(),
        value: Value::Controls {
            controls: vec![Control::Field { name: FILTER.into(), value: v.filter.clone(), placeholder: FILTER_PLACEHOLDER.into(), lines: 1, width: None, error: None }],
        },
        caption: None,
    });
    d.body.push(Block::List(ListView {
        name: "folders".into(),
        header: v.folder.clone().unwrap_or_default(),
        action: None,
        items: v.rows(),
        note: v.note.clone(),
        query: Some(FILTER.into()),
        checks: None,
        dots: Vec::new(),
    }));
    d.focus = Some(FILTER.into());
    d.actions = vec![Action::primary(v.primary, v.primary_label()).disabled(v.blocked.clone()), Action::cancel()];
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_resolve_the_home_alias_and_full_paths_on_every_platform() {
        let home = Some("/home/dev");
        assert_eq!(resolve("~", home, None), Resolution::Full("/home/dev".into()));
        assert_eq!(resolve("", home, None), Resolution::Full("/home/dev".into()));
        assert_eq!(resolve("~/code/x", home, None), Resolution::Full("/home/dev/code/x".into()));
        assert_eq!(resolve(" ~/code ", home, None), Resolution::Full("/home/dev/code".into()));
        assert_eq!(resolve("~/x", None, None), Resolution::NeedsHome);
        assert_eq!(resolve("~\\x", Some("C:\\Users\\dev"), None), Resolution::Full("C:\\Users\\dev\\x".into()));
        assert_eq!(resolve("~/x", Some("C:\\Users\\dev"), None), Resolution::Full("C:\\Users\\dev\\x".into()));
        for full in ["/srv", "C:\\code", "c:/code", "\\\\server\\share", "\\code"] {
            assert_eq!(resolve(full, home, None), Resolution::Full(full.into()), "{full}");
        }
        assert_eq!(resolve("code", home, None), Resolution::Relative);
        assert_eq!(resolve("~dev/x", home, None), Resolution::Relative, "~user is not this user's home");
        assert_eq!(resolve("code", home, Some("/srv/")), Resolution::Full("/srv/code".into()));
        assert_eq!(resolve("..", home, Some("C:\\a")), Resolution::Full("C:\\a\\..".into()));
        assert_eq!(folder_error("code"), Some(RELATIVE));
        assert_eq!(folder_error("~/code"), None);
        assert_eq!(folder_error(""), None);
        assert_eq!(folder_error("C:\\x"), None);
    }

    #[test]
    fn parents_and_trailing_separators_keep_roots_intact() {
        assert_eq!(parent_of("/home/dev/"), Some("/home".into()));
        assert_eq!(parent_of("/home"), Some("/".into()));
        assert_eq!(parent_of("/"), None);
        assert_eq!(parent_of("C:\\Users\\dev"), Some("C:\\Users".into()));
        assert_eq!(parent_of("C:\\Users"), Some("C:\\".into()));
        assert_eq!(parent_of("C:\\"), None);
        assert_eq!(parent_of("\\\\server\\share\\x"), Some("\\\\server\\share".into()));
        assert!(same_folder("/home/dev/", "/home/dev"));
        assert!(same_folder("C:\\", "C:\\"));
        assert!(!same_folder("C:\\", "C:"));
        assert_eq!(trimmed("/"), "/");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(join("C:\\", "x"), "C:\\x");
    }

    #[test]
    fn names_follow_the_folder_until_the_user_types_one() {
        assert_eq!(suggested_name("~", Some("/home/dev")), "dev");
        assert_eq!(suggested_name("~", None), "");
        assert_eq!(suggested_name("~/code/billing/", None), "billing");
        assert_eq!(suggested_name("C:\\code\\api", None), "api");
        let (mut name, mut suggested) = (String::new(), String::new());
        assert!(follow_name(&mut name, &mut suggested, "/srv/api", None));
        assert_eq!(name, "api");
        assert!(follow_name(&mut name, &mut suggested, "/srv/web", None));
        assert_eq!(name, "web");
        name = "Mine".into();
        assert!(!follow_name(&mut name, &mut suggested, "/srv/docs", None));
        assert_eq!(name, "Mine", "a typed name stays");
        // Emptied on purpose: refilled only when the folder changes.
        name.clear();
        assert!(!follow_name(&mut name, &mut suggested, "/srv/docs", None));
        assert!(follow_name(&mut name, &mut suggested, "/srv/x", None));
        assert_eq!(name, "x");
    }

    #[test]
    fn older_listing_errors_read_as_sentences() {
        assert_eq!(describe_error("cannot list /x/y: ENOENT"), "No folder at /x/y");
        assert_eq!(describe_error("cannot list /etc/passwd: ENOTDIR"), "/etc/passwd is not a folder");
        assert_eq!(describe_error("cannot list /root: EACCES"), "No permission to open /root");
        assert_eq!(describe_error("No folder at /x"), "No folder at /x");
    }

    fn listed(state: &mut AppState, key: &str, path: &str, parent: Option<&str>, dirs: &[&str]) {
        let entries: Vec<_> = dirs.iter().map(|d| json!({ "name": d, "path": join(path, d), "kind": "directory" })).collect();
        let mut list = json!({ "path": path, "entries": entries });
        if let Some(p) = parent {
            list["parent"] = json!(p);
        }
        state.fs_listings.insert((TargetId::new("m"), key.to_owned()), FsListingState::Ready(serde_json::from_value(list).unwrap()));
    }

    fn failed(state: &mut AppState, key: &str, message: &str) {
        state.fs_listings.insert((TargetId::new("m"), key.to_owned()), FsListingState::Failed(message.into()));
    }

    #[test]
    fn a_missing_start_opens_at_its_nearest_parent() {
        let mut state = AppState::default();
        let mut p = FolderPicker::open(TargetId::new("m"), "/home/dev/new-project");
        assert_eq!(p.sync(&state).as_deref(), Some("/home/dev/new-project"));
        assert_eq!(p.view(&state).note.as_deref(), Some(READING));
        failed(&mut state, "/home/dev/new-project", "No folder at /home/dev/new-project");
        assert_eq!(p.sync(&state).as_deref(), Some("/home/dev"));
        listed(&mut state, "/home/dev", "/home/dev", Some("/home"), &["api"]);
        assert_eq!(p.sync(&state), None);
        let v = p.view(&state);
        assert_eq!(v.folder.as_deref(), Some("/home/dev"));
        assert_eq!(v.field, "/home/dev");
        assert_eq!(v.error, None);
        assert_eq!((v.primary, v.blocked.as_deref()), ("use", None));
        assert_eq!(v.rows(), [(PARENT.into(), "Parent folder".into()), ("folder:/home/dev/api".into(), "api".into())]);
    }

    #[test]
    fn a_relative_or_home_start_opens_at_home() {
        let mut state = AppState::default();
        for start in ["", "~", "code"] {
            let mut p = FolderPicker::open(TargetId::new("m"), start);
            assert_eq!(p.sync(&state).as_deref(), Some(""), "{start}");
        }
        let mut p = FolderPicker::open(TargetId::new("m"), "~/code");
        assert_eq!(p.sync(&state).as_deref(), Some(""), "the home folder first");
        listed(&mut state, "", "/home/dev", Some("/home"), &["code"]);
        assert_eq!(p.sync(&state).as_deref(), Some("/home/dev/code"));
        listed(&mut state, "/home/dev/code", "/home/dev/code", Some("/home/dev"), &[]);
        p.sync(&state);
        let v = p.view(&state);
        assert_eq!(v.field, "/home/dev/code");
        assert_eq!(v.note.as_deref(), Some("No folders here."));
        assert_eq!(p.submit(&state), Submit::Use("/home/dev/code".into()));
    }

    #[test]
    fn typing_goes_and_a_failure_keeps_the_folder_on_screen() {
        let mut state = AppState::default();
        listed(&mut state, "", "/home/dev", Some("/home"), &["api", "web"]);
        let mut p = FolderPicker::open(TargetId::new("m"), "");
        assert_eq!(p.sync(&state).as_deref(), Some(""));
        p.sync(&state);
        p.edit("api");
        assert_eq!(p.view(&state).primary, "go");
        assert_eq!(p.submit(&state), Submit::Went);
        assert_eq!(p.sync(&state).as_deref(), Some("/home/dev/api"), "relative to the folder shown");
        assert_eq!(p.view(&state).folder.as_deref(), Some("/home/dev"), "the old folder stays while it reads");
        failed(&mut state, "/home/dev/api", "cannot list /home/dev/api: EACCES");
        p.sync(&state);
        let v = p.view(&state);
        assert_eq!(v.error.as_deref(), Some("No permission to open /home/dev/api"));
        assert_eq!(v.folder.as_deref(), Some("/home/dev"));
        assert_eq!(v.field, "api", "the field keeps what was typed");
        assert_eq!(v.primary, "go");
        // Typing the folder shown back: Use it.
        p.edit("/home/dev/");
        assert_eq!(p.view(&state).primary, "use");
        assert_eq!(p.submit(&state), Submit::Use("/home/dev".into()));
    }

    #[test]
    fn the_filter_narrows_by_fuzzy_match_and_enter_opens_the_best() {
        let mut state = AppState::default();
        listed(&mut state, "/srv", "/srv", Some("/"), &["hird", "billing-service", "hird-docs", "denotes", "notes"]);
        let mut p = FolderPicker::open(TargetId::new("m"), "/srv");
        p.sync(&state);
        p.sync(&state);
        p.filter_edit("note");
        let v = p.view(&state);
        assert_eq!(v.parent, None, "Parent folder is hidden while filtering");
        assert_eq!(v.rows().iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["notes", "denotes"], "best first: a word's start");
        p.filter_edit("bsvc");
        assert_eq!(p.view(&state).rows().iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["billing-service"], "letters in order");
        assert_eq!((v.primary, v.primary_label()), ("open", "Open folder"));
        p.filter_edit("bill");
        assert_eq!(p.view(&state).rows(), [("folder:/srv/billing-service".into(), "billing-service".into())]);
        p.filter_edit("zzz");
        let v = p.view(&state);
        assert!(v.folders.is_empty());
        assert_eq!(v.note.as_deref(), Some("No folders match “zzz”."));
        assert_eq!(v.primary, "use", "nothing to open: Use this folder");
        // Enter opens the best match and the filter empties once it lists.
        p.filter_edit("note");
        assert_eq!(p.submit(&state), Submit::Went);
        assert_eq!(p.sync(&state).as_deref(), Some("/srv/notes"));
        let before = p.revision;
        listed(&mut state, "/srv/notes", "/srv/notes", Some("/srv"), &[]);
        p.sync(&state);
        assert_eq!(p.filter, "");
        assert!(p.revision > before, "a renderer drops its filter draft");
        assert_eq!(p.view(&state).folder.as_deref(), Some("/srv/notes"));
        // A typed path still goes first.
        p.edit("/srv");
        p.filter_edit("x");
        assert_eq!(p.view(&state).primary, "go");
    }

    #[test]
    fn the_dialog_opens_on_the_filter_that_drives_the_list() {
        let v = dialog("m", &PickerView { filter: "a".into(), ..PickerView::default() });
        assert_eq!(v.initial_focus().as_deref(), Some("field.filter"));
        assert!(v.body.iter().any(|b| matches!(b, Block::List(l) if l.query.as_deref() == Some(FILTER))));
    }

    #[test]
    fn rows_open_only_listed_folders_and_home_returns() {
        let mut state = AppState::default();
        listed(&mut state, "/srv", "/srv", Some("/"), &["a"]);
        let mut p = FolderPicker::open(TargetId::new("m"), "/srv");
        p.sync(&state);
        p.sync(&state);
        assert!(!p.choose(&state, "folder:/etc"));
        assert!(p.choose(&state, "folder:/srv/a"));
        assert_eq!(p.field, "/srv/a");
        assert_eq!(p.view(&state).blocked.as_deref(), Some(READING), "nothing to use until it lists");
        assert_eq!(p.sync(&state).as_deref(), Some("/srv/a"));
        listed(&mut state, "/srv/a", "/srv/a", Some("/srv"), &[]);
        p.sync(&state);
        assert!(p.choose(&state, PARENT));
        assert_eq!(p.sync(&state).as_deref(), Some("/srv"), "a folder seen before is read again");
        p.home();
        assert_eq!(p.sync(&state).as_deref(), Some(""));
    }
}
