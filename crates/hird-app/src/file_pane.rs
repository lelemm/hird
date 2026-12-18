//! Read-only worktree pane. All target access uses the window's existing hub client.
use crate::preview_controller::{Browsers, Pending};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use hird_core::{ThreadKey, attachments::DraftRef, client::Client};
use hird_protocol::{FsReadResult, FsTreeResult, GitFileDiffResult, attach, methods::names};

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TabKind {
    #[default]
    Browser,
    Files,
    Plan,
    Markdown,
    Btw(String),
    File(String),
    Diff(String),
    /// A terminal session ([`crate::terminal::Terminals`]).
    Terminal(u64),
    /// A tab of the thread's browser on its target (P638), by `hirdd`'s tab id; empty: a new
    /// tab there whose address the user has not entered yet.
    TargetBrowser(String),
}

impl TabKind {
    pub(crate) fn path(&self) -> Option<&str> {
        match self {
            Self::File(p) | Self::Diff(p) => Some(p),
            _ => None,
        }
    }
}

pub(crate) enum Document {
    File(hird_code::Highlighted),
    Diff(Box<hird_code::Diff>),
    Notice(String),
}
pub(crate) enum Work {
    File(hird_code::Job<hird_code::Highlighted>),
    Diff(hird_code::Job<hird_code::DiffResult>),
}

#[derive(Default)]
pub(crate) struct FileTree {
    pub(crate) folders: HashMap<String, FsTreeResult>,
    pub(crate) expanded: HashSet<String>,
    pub(crate) show_ignored: bool,
    pub(crate) errors: HashMap<String, String>,
    pending: HashSet<String>,
    due: Option<Instant>,
    last_turn: Option<hird_protocol::TurnId>,
}

impl FileTree {
    pub(crate) fn expand(&mut self, path: &str, on: bool) {
        if on {
            self.expanded.insert(path.to_owned());
        } else {
            self.expanded
                .retain(|p| p != path && !p.strip_prefix(path).is_some_and(|s| s.starts_with('/')));
        }
    }
    pub(crate) fn refresh(&mut self) {
        self.due = None;
    }
    /// Demo screenshots: the tree as loaded, with no refresh due for an hour.
    pub(crate) fn hold(&mut self, turn: Option<hird_protocol::TurnId>) {
        self.due = Some(Instant::now() + Duration::from_secs(3600));
        self.last_turn = turn;
    }
    pub(crate) fn collapse_all(&mut self) {
        self.expanded.clear();
    }
    fn requests(&mut self, now: Instant) -> Vec<String> {
        let refresh = self.due.is_none_or(|t| now >= t);
        if refresh {
            self.due = Some(now + Duration::from_secs(5));
        }
        std::iter::once(String::new())
            .chain(self.expanded.iter().cloned())
            .filter(|p| refresh || (!self.folders.contains_key(p) && !self.errors.contains_key(p)))
            .filter(|p| self.pending.insert(p.clone()))
            .collect()
    }
}

pub(crate) fn supported(client: &Client, key: &ThreadKey) -> bool {
    client.state.target(&key.target).is_some_and(|t| {
        t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.file_view)
    })
}

pub(crate) struct FileRequest {
    key: ThreadKey,
    root: String,
    path: String,
    action: Read,
}

enum Read {
    Folder(u64),
    Text {
        id: u64,
        generation: u64,
        pages: Pages,
        diff: bool,
    },
}

#[derive(Default)]
struct Pages {
    etag: Option<String>,
    old: Option<String>,
    new: Option<String>,
    old_offset: Option<u64>,
    new_offset: Option<u64>,
}
fn append(dest: &mut Option<String>, chunk: Option<String>) {
    if let Some(s) = chunk {
        dest.get_or_insert_with(String::new).push_str(&s);
    }
}

fn root(client: &Client, key: &ThreadKey) -> Option<String> {
    let s = client.state.summary(key)?;
    Some(
        s.worktree
            .as_ref()
            .map(|w| w.path.as_str())
            .or_else(|| client.state.project_of(key).map(|p| p.folder.as_str()))
            .unwrap_or(s.cwd.as_str())
            .to_owned(),
    )
}

/// A file reference from Markdown, relative to the existing read-only worktree root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLink {
    pub path: String,
    pub line: Option<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct FileLinkContext {
    root: String,
    cwd: String,
}

impl FileLinkContext {
    pub(crate) fn for_thread(client: &Client, key: &ThreadKey) -> Option<Self> {
        supported(client, key).then_some(())?;
        Some(Self {
            root: root(client, key)?,
            cwd: client.state.summary(key)?.cwd.as_str().to_owned(),
        })
    }

    /// Interpret target paths, never the host OS's paths. The daemon independently
    /// checks the real path (including symlinks) against the same root before reading.
    pub(crate) fn resolve(&self, dest: &str) -> Option<FileLink> {
        let mut raw = dest.strip_prefix("file://").filter(|s| s.starts_with('/')).unwrap_or(dest);
        let windows = drive_path(&self.root);
        if windows && raw.starts_with('/') && drive_path(&raw[1..]) {
            raw = &raw[1..];
        }
        let (raw, line) = match raw.rsplit_once("#L") {
            Some((path, suffix)) => (path, Some(line_number(suffix.split('-').next()?)?)),
            None => match raw.rsplit_once(':') {
                Some((path, suffix)) if line_number(suffix).is_some() => (path, line_number(suffix)),
                _ => (raw, None),
            },
        };
        let decode = |s: &str| s.replace('\\', "/");
        let decoded = decode_link_path(raw)?;
        let path = decode(&decoded);
        if path.is_empty() || path.contains(['#', '?']) || path.chars().any(char::is_control) {
            return None;
        }
        let absolute = path.starts_with('/') || (windows && drive_path(&path));
        // A colon is allowed only for a target Windows volume. Skip URI schemes and ADS.
        if path.get(if windows && drive_path(&path) { 2.. } else { 0.. })?.contains(':')
            || path.starts_with("//") || (!windows && decoded.contains('\\')) {
            return None;
        }

        let root = decode(&self.root);
        let cwd = decode(&self.cwd);
        let root_parts = link_parts(&root)?;
        let inside_root = |candidate: &str| {
            let parts = link_parts(candidate)?;
            if parts.len() < root_parts.len() || candidate.starts_with('/') != root.starts_with('/') {
                return None;
            }
            let equal = |a: &&str, b: &&str| if windows { a.eq_ignore_ascii_case(b) } else { a == b };
            parts.iter().zip(&root_parts).all(|(a, b)| equal(a, b))
                .then(|| parts[root_parts.len()..].join("/"))
        };
        let relative = if absolute {
            inside_root(&path)?
        } else {
            let subdir = inside_root(&cwd).unwrap_or_default();
            let path = link_parts(&path)?.join("/");
            if subdir.is_empty() { path } else { format!("{subdir}/{path}") }
        };
        (!relative.is_empty()).then_some(FileLink { path: relative, line })
    }
}

fn drive_path(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b':', b'/' | b'\\', ..] if a.is_ascii_alphabetic())
}

fn line_number(s: &str) -> Option<usize> {
    s.parse::<usize>().ok().filter(|line| *line > 0)
}

fn link_parts(s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            _ => out.push(part),
        }
    }
    Some(out)
}

fn decode_link_path(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw.as_bytes()[i] == b'%' && let Some(pair) = raw.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(pair, 16)
        {
            bytes.push(byte);
            i += 3;
        } else {
            bytes.push(raw.as_bytes()[i]);
            i += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

impl Browsers {
    pub(crate) fn set_file_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        if self.file_wake.is_none() {
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
            self.terms.set_wake(wake.clone());
            self.file_wake = Some(wake);
        }
    }
    pub(crate) fn open_file_tab(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        kind: TabKind,
        duplicate: bool,
    ) -> Result<u64, String> {
        if !supported(client, key) || root(client, key).is_none() {
            return Err("Worktree files unavailable".into());
        }
        if kind == TabKind::Browser {
            return Err("Expected a Files, File or Diff tab".into());
        }
        if !duplicate
            && let Some(area) = self.areas.get_mut(key)
            && let Some(t) = area.tabs.iter().find(|t| t.kind == kind)
        {
            area.active = t.id;
            area.chat = false;
            return Ok(t.id);
        }
        let id = self.insert(key);
        let tab = self.tab_mut(key, id).unwrap();
        let basename = kind
            .path()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or("Files");
        tab.title = if matches!(kind, TabKind::Diff(_)) {
            format!("{basename} diff")
        } else {
            basename.into()
        };
        tab.kind = kind;
        self.reload_file(client, key, id);
        Ok(id)
    }
    pub(crate) fn reload_file(&mut self, client: &mut Client, key: &ThreadKey, id: u64) {
        let Some(t) = self.tab_mut(key, id) else {
            return;
        };
        let Some(path) = t.kind.path().map(str::to_owned) else {
            return;
        };
        t.generation += 1;
        t.document = None;
        t.work = None;
        t.error = None;
        let Some(root) = root(client, key).filter(|_| supported(client, key)) else {
            t.loading = false;
            t.error = Some("Target files unavailable".into());
            return;
        };
        t.loading = true;
        let action = Read::Text {
            id,
            generation: t.generation,
            pages: Pages::default(),
            diff: matches!(t.kind, TabKind::Diff(_)),
        };
        self.request_file(
            client,
            FileRequest {
                key: key.clone(),
                root,
                path,
                action,
            },
        );
    }
    fn request_file(&mut self, client: &mut Client, request: FileRequest) {
        let mut params = json!({"root":request.root,"path":request.path});
        let method = match &request.action {
            Read::Folder(_) => names::FS_TREE,
            Read::Text {
                pages, diff: true, ..
            } => {
                if let Some(offset) = pages.old_offset {
                    params["oldOffset"] = json!(offset);
                }
                if let Some(offset) = pages.new_offset {
                    params["newOffset"] = json!(offset);
                }
                names::GIT_FILE_DIFF
            }
            Read::Text { pages, .. } => {
                params["maxBytes"] = json!(4 * 1024 * 1024);
                if let Some(offset) = pages.new_offset {
                    params["offset"] = json!(offset);
                }
                names::FS_READ
            }
        };
        let rpc = client.preview_request(
            attach::names::REQUEST,
            json!({"target":request.key.target,"method":method,"params":params}),
        );
        self.pending.insert(rpc, Pending::File(request));
    }
    pub(crate) fn tick_files(
        &mut self,
        client: &mut Client,
        key: &ThreadKey,
        now: Instant,
    ) -> Option<Duration> {
        if !supported(client, key) {
            return None;
        }
        let root = root(client, key)?;
        let area = self.areas.get_mut(key)?;
        if !area
            .tabs
            .iter()
            .any(|t| t.id == area.active && t.kind == TabKind::Files)
        {
            return None;
        }
        let tree = &mut area.tree;
        let turn = client
            .state
            .transcripts
            .get(key)
            .and_then(|t| t.last_completed_turn.clone());
        if tree.last_turn != turn {
            tree.refresh();
        }
        tree.last_turn = turn;
        let epoch = area.epoch;
        let paths = tree.requests(now);
        let next = tree.due.map(|t| t.saturating_duration_since(now));
        for path in paths {
            self.request_file(
                client,
                FileRequest {
                    key: key.clone(),
                    root: root.clone(),
                    path,
                    action: Read::Folder(epoch),
                },
            );
        }
        next
    }
    pub(crate) fn file_reply(
        &mut self,
        client: &mut Client,
        req: FileRequest,
        result: Result<Value, String>,
    ) {
        let FileRequest {
            key,
            root,
            path,
            action,
        } = req;
        match action {
            Read::Folder(epoch) => {
                let Some(area) = self.areas.get_mut(&key).filter(|a| a.epoch == epoch) else {
                    return;
                };
                let tree = &mut area.tree;
                tree.pending.remove(&path);
                let reply = result.and_then(|v| {
                    serde_json::from_value::<FsTreeResult>(v).map_err(|e| e.to_string())
                });
                match reply {
                    Ok(folder) => {
                        tree.errors.remove(&path);
                        let previous = tree.folders.insert(path.clone(), folder);
                        if let Some(previous) = previous {
                            let next = &tree.folders[&path];
                            let changed: Vec<_> = area
                                .tabs
                                .iter()
                                .filter_map(|t| {
                                    let (dir, name) = t
                                        .kind
                                        .path()?
                                        .rsplit_once('/')
                                        .unwrap_or(("", t.kind.path()?));
                                    if dir != path {
                                        return None;
                                    }
                                    let entry = |f: &FsTreeResult| {
                                        f.entries.iter().find(|e| e.name == name).cloned()
                                    };
                                    (entry(&previous) != entry(next)).then_some(t.id)
                                })
                                .collect();
                            for id in changed {
                                self.reload_file(client, &key, id);
                            }
                        }
                    }
                    Err(e) => {
                        tree.errors.insert(path, e);
                    }
                }
            }
            Read::Text {
                id,
                generation,
                mut pages,
                diff,
            } => {
                let wake = self.file_wake.clone();
                let Some(t) = self
                    .tab_mut(&key, id)
                    .filter(|t| t.generation == generation)
                else {
                    return;
                };
                let apply = (|| -> Result<(), String> {
                    let v = result?;
                    let wake = move || {
                        if let Some(f) = wake {
                            f();
                        }
                    };
                    if diff {
                        let r: GitFileDiffResult =
                            serde_json::from_value(v).map_err(|e| e.to_string())?;
                        pages.check(r.etag)?;
                        append(&mut pages.old, r.old);
                        append(&mut pages.new, r.new);
                        pages.old_offset = r.next_old_offset;
                        pages.new_offset = r.next_new_offset;
                        if r.binary {
                            t.document = Some(Arc::new(Document::Notice("Binary file".into())));
                        } else if pages.old_offset.is_none() && pages.new_offset.is_none() {
                            let input = hird_code::DiffInput {
                                path: path.clone(),
                                old_path: r.old_path.map(|p| p.as_str().into()),
                                old: pages.old.take(),
                                new: pages.new.take(),
                                notice: None,
                            };
                            t.work = Some(Work::Diff(
                                hird_code::spawn_diff(input, wake).map_err(|e| e.to_string())?,
                            ));
                        }
                    } else {
                        let r: FsReadResult =
                            serde_json::from_value(v).map_err(|e| e.to_string())?;
                        pages.check(r.etag)?;
                        append(&mut pages.new, r.text);
                        pages.new_offset = r.next_offset;
                        if r.binary || r.truncated {
                            let why = if r.binary {
                                "Binary file"
                            } else {
                                "File exceeds 4 MiB"
                            };
                            t.document = Some(Arc::new(Document::Notice(format!(
                                "{why} ({} bytes)",
                                r.size
                            ))));
                        } else if pages.new_offset.is_none() {
                            t.work = Some(Work::File(
                                hird_code::spawn_highlight(
                                    path.clone(),
                                    pages.new.take().unwrap_or_default(),
                                    wake,
                                )
                                .map_err(|e| e.to_string())?,
                            ));
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = apply {
                    t.error = Some(e);
                    t.loading = false;
                } else if t.document.is_some() {
                    t.loading = false;
                } else if t.work.is_none() {
                    self.request_file(
                        client,
                        FileRequest {
                            key,
                            root,
                            path,
                            action: Read::Text {
                                id,
                                generation,
                                pages,
                                diff,
                            },
                        },
                    );
                }
            }
        }
    }
    pub(crate) fn finish_file_jobs(&mut self) {
        for t in self
            .areas
            .values_mut()
            .flat_map(|a| a.tabs.iter_mut())
            .filter(|t| t.work.is_some())
        {
            let result = match t.work.as_ref().unwrap() {
                Work::File(j) => j.try_recv().map(Document::File),
                Work::Diff(j) => j.try_recv().map(|d| match d {
                    hird_code::DiffResult::Text(d) => Document::Diff(d),
                    hird_code::DiffResult::Notice(n) => Document::Notice(match n {
                        hird_code::Notice::Binary { size } => format!("Binary file ({size} bytes)"),
                        hird_code::Notice::TooLarge { size } => {
                            format!("File exceeds 4 MiB ({size} bytes)")
                        }
                    }),
                }),
            };
            match result {
                Ok(d) => t.document = Some(Arc::new(d)),
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                Err(e) => t.error = Some(e.to_string()),
            }
            t.work = None;
            t.loading = false;
        }
    }
}
impl Pages {
    fn check(&mut self, etag: String) -> Result<(), String> {
        if self.etag.as_ref().is_some_and(|e| e != &etag) {
            return Err("File changed during loading. Reload to read the current version.".into());
        }
        self.etag = Some(etag);
        Ok(())
    }
}

pub(crate) fn insert_excerpt(
    client: &mut Client,
    key: &ThreadKey,
    caret: usize,
    label: String,
    formatted: String,
) -> bool {
    if !client.state.may_act(key) || client.state.queue_edits.contains_key(key) {
        return false;
    }
    client
        .state
        .drafts
        .entry(key.clone())
        .or_default()
        .insert_excerpt(caret, label, formatted);
    client.draft_changed(&DraftRef::Thread(key.clone()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::demo::{Scenario, threads};

    #[test]
    fn worktree_links_resolve_on_the_target_with_a_line_and_do_not_escape() {
        let wsl = FileLinkContext { root: "/home/user/work/project".into(), cwd: "/home/user/work/project/atlas".into() };
        for (dest, path, line) in [
            ("/home/user/work/project/atlas/src/actions.ts:194", "atlas/src/actions.ts", Some(194)),
            ("src/file%20name.ts#L12-L14", "atlas/src/file name.ts", Some(12)),
            ("file:///home/user/work/project/README.md", "README.md", None),
        ] {
            assert_eq!(wsl.resolve(dest), Some(FileLink { path: path.into(), line }));
        }
        for dest in [
            "../other", "%2e%2e/other", "%5c..%5cother", "/etc/passwd", "/home/user/work/project2/file",
            "#heading", "javascript:alert(1)", "file://other/home/user/work/project/file", "ftp://example.org",
        ] {
            assert!(wsl.resolve(dest).is_none(), "{dest}");
        }
        let win = FileLinkContext { root: "C:\\Work\\Project".into(), cwd: "C:/Work/Project/src".into() };
        assert_eq!(win.resolve("c:/work/project/src/main.rs:18"), Some(FileLink { path: "src/main.rs".into(), line: Some(18) }));
        assert!(win.resolve("D:/Work/Project/src/main.rs").is_none());
        assert!(win.resolve("src/main.rs:stream").is_none());
    }

    /// The demo's side-pane scene serves real `fs/tree`, `fs/read` and `git/fileDiff` answers
    /// through the same requests a target gets (what the Android app draws on the demo).
    #[test]
    fn the_side_pane_scene_serves_a_worktree_files_and_diffs() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = threads::users();
        app.apply(vec![crate::app::Action::Scene(hird_core::demo::Scene::SidePanes)]);
        app.pump_demo();
        app.open(&key, None);
        app.pump_demo();
        assert!(supported(&app.client, &key), "the scene turns the file view on");
        let settle = |app: &mut crate::app::HirdApp| {
            for _ in 0..50 {
                app.pump_demo();
                app.browsers.tick(&mut app.client, Some(&key), Instant::now());
                app.browsers.finish_file_jobs();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let files = app.browsers.open_file_tab(&mut app.client, &key, TabKind::Files, false).unwrap();
        app.browsers.select(&key, files);
        settle(&mut app);
        let root = &app.browsers.areas[&key].tree.folders[""];
        assert!(root.entries.iter().any(|e| e.ignored));
        assert!(root.entries.iter().any(|e| e.changed));
        assert!(root.entries.iter().any(|e| e.kind == hird_protocol::FsTreeEntryKind::Dir && e.changed), "folders are folders");
        let diff = app.browsers.open_file_tab(&mut app.client, &key, TabKind::Diff("services/users/src/handlers.rs".into()), false).unwrap();
        let png = app.browsers.open_file_tab(&mut app.client, &key, TabKind::File("docs/architecture.png".into()), false).unwrap();
        let big = app.browsers.open_file_tab(&mut app.client, &key, TabKind::File("dump.sql".into()), true).unwrap();
        settle(&mut app);
        let mut doc = |id| app.browsers.tab_mut(&key, id).and_then(|t| t.document.clone());
        assert!(matches!(doc(diff).as_deref(), Some(Document::Diff(_))), "a text diff");
        assert!(matches!(doc(png).as_deref(), Some(Document::Notice(n)) if n.contains("Binary")));
        assert!(matches!(doc(big).as_deref(), Some(Document::Notice(_))), "over the limit");
    }

    fn daemon(client: &mut Client, key: &ThreadKey) {
        client
            .state
            .targets
            .iter_mut()
            .find(|t| t.entry.id == key.target)
            .unwrap()
            .entry
            .state
            .daemon = Some(attach::DaemonSummary {
            build: "test".into(),
            older: false,
            can_update: false,
            schema_hash_matches: true,
            port_forward: true,
            file_view: true, file_bytes: true,
            terminal: false,
            budget_time_limit: false,
            project_clone: false, projects_folder: false,
            worktrees: false, target_browser: false, target_browser_suggest: false,
            worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
            terminal_unavailable_reason: None,
        });
    }
    #[test]
    fn tree_is_lazy_and_polls_only_while_visible() {
        let (mut client, _) = crate::app::demo_client(Scenario::Fleet);
        let key = threads::orchestrator();
        daemon(&mut client, &key);
        let mut b = Browsers::default();
        let id = b
            .open_file_tab(&mut client, &key, TabKind::Files, false)
            .unwrap();
        let now = Instant::now();
        b.tick(&mut client, None, now);
        assert!(b.pending.is_empty());
        b.tick(&mut client, Some(&key), now);
        let area = b.areas.get_mut(&key).unwrap();
        assert_eq!(area.tree.pending, HashSet::from([String::new()]));
        area.tree.expand("src", true);
        b.tick(&mut client, Some(&key), now);
        let area = b.areas.get_mut(&key).unwrap();
        assert!(area.tree.pending.contains("src"));
        area.tree.expand("src/deep", true);
        area.tree.expand("src", false);
        assert!(area.tree.expanded.is_empty());
        let file = TabKind::File("src/app.rs".into());
        let original = b
            .open_file_tab(&mut client, &key, file.clone(), false)
            .unwrap();
        let duplicate = b
            .open_file_tab(&mut client, &key, file.clone(), true)
            .unwrap();
        assert_ne!(original, duplicate);
        assert_eq!(
            b.open_file_tab(&mut client, &key, file, false).unwrap(),
            original
        );
        let diff = b
            .open_file_tab(&mut client, &key, TabKind::Diff("src/app.rs".into()), false)
            .unwrap();
        assert_ne!(diff, original);
        assert!(
            b.tick(&mut client, Some(&key), now + Duration::from_secs(8))
                .is_none()
        );
        let other = ThreadKey::new("other", "same");
        let browser = b.insert(&other);
        assert_eq!(b.tab(&other, browser).unwrap().kind, TabKind::Browser);
        assert!(b.tab(&other, id).is_none());
    }
    #[test]
    fn excerpt_inserted_at_unicode_caret_is_sent_as_plain_text() {
        let (mut client, hub) = crate::app::demo_client(Scenario::Fleet);
        let key = threads::billing();
        let draft = client.state.drafts.entry(key.clone()).or_default();
        draft.text = "λ left right".into();
        let code = hird_code::file_excerpt("src/app.rs", Some("rust"), 7..=7, "let x = 4;");
        assert!(insert_excerpt(
            &mut client,
            &key,
            6,
            code.label,
            code.text.clone()
        ));
        assert!(client.state.drafts[&key].text.contains("⟦app.rs:7⟧"));
        assert!(client.send(&key));
        let (_, _, params) = hub
            .requests()
            .into_iter()
            .find(|(_, m, _)| m == "turn/start")
            .unwrap();
        assert_eq!(
            params["input"],
            json!([{"type":"text","text":format!("λ left{} right",code.text)}])
        );
    }
}
