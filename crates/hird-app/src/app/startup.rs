use super::*;
use hird_core::sidebar;
#[cfg(feature = "hub")]
use hird_core::state::Selection;

#[cfg(feature = "hub")]
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
#[cfg(feature = "hub")]
use hird_core::startup::{HandoffOrder, MAX_BYTES, MAX_PAGE_BYTES, Order, SavedPage, Snapshot};

#[cfg(feature = "hub")]
const SAVE_INTERVAL: Duration = Duration::from_millis(750);
#[cfg(feature = "hub")]
const PAGE_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(feature = "hub")]
const PAGE_RETRY: Duration = Duration::from_secs(30);
/// How long a saved page's thread must stay unchanged before its page is read again (P617):
/// a busy worker's turns are saved once, not after each of them. A missing page is read at once.
const PAGE_SETTLE: Duration = Duration::from_secs(20);

#[cfg(feature = "hub")]
pub(super) struct Startup {
    loaded: Option<mpsc::Receiver<Option<Snapshot>>>,
    writer: Option<(mpsc::SyncSender<()>, std::thread::JoinHandle<()>)>,
    next: Arc<Mutex<CacheWork>>,
    previews: mpsc::Receiver<(ThreadKey, Option<SavedPage>)>,
    page_index: Option<mpsc::Receiver<PageIndex>>,
    failed_writes: mpsc::Receiver<(ThreadKey, hird_protocol::Timestamp)>,
    page_status: BTreeMap<ThreadKey, (hird_protocol::Timestamp, Option<Instant>)>,
    /// When each saved page's thread was first seen at its current revision.
    page_changed: BTreeMap<ThreadKey, (hird_protocol::Timestamp, Instant)>,
    fetching_page: Option<(ThreadKey, hird_protocol::Timestamp)>,
    next_page_at: Option<Instant>,
    scope: String,
    mirror: Option<(Client, UiPrefs)>,
    selected: Option<ThreadKey>,
    hub_id: Option<String>,
    order: std::cell::RefCell<Option<HandoffOrder>>,
    order_prefs: Option<(sidebar::Grouping, sidebar::Ordering)>,
    published: bool,
    bound: Option<ThreadKey>,
    dirty: bool,
    saved_at: Option<Instant>,
    chat: bool,
    needs: usize,
    retry_inbox_at: Option<Instant>,
}

#[cfg(feature = "hub")]
enum CacheWrite { Save(Box<Snapshot>), Clear }

#[cfg(feature = "hub")]
#[derive(Default)]
struct CacheWork {
    shell: Option<CacheWrite>,
    pages: BTreeMap<ThreadKey, (hird_protocol::Timestamp, SavedPage)>,
    preview: Option<(String, ThreadKey)>,
}

#[cfg(feature = "hub")]
struct PageIndex {
    hub: Option<String>,
    revisions: BTreeMap<String, String>,
}

#[cfg(feature = "hub")]
impl Startup {
    pub(super) fn new(config: &AttachConfig, ctx: &egui::Context) -> Self {
        let mut path = config.startup_dir.clone().unwrap_or_else(|| config.paths.data_dir.clone());
        path.push("startup-shell.json");
        let scope = config.remote.clone().unwrap_or_else(|| if config.bridge.is_some() { "bridge" } else { "local" }.into());
        let (loaded_tx, loaded) = mpsc::channel();
        let (save, requests) = mpsc::sync_channel(1);
        let (preview_tx, previews) = mpsc::channel();
        let (page_index_tx, page_index) = mpsc::channel();
        let (failed_write_tx, failed_writes) = mpsc::channel();
        let next = Arc::new(Mutex::new(CacheWork::default()));
        let (pending, expected, address, ctx) = (next.clone(), config.expected_hub_id.clone(), scope.clone(), ctx.clone());
        let icon_cache=(!config.is_remote()).then(||config.paths.data_dir.join("cache.sqlite"));
        let disabled = ctx.data(|data| data.get_temp::<bool>(egui::Id::unique("disable-startup-cache"))).unwrap_or(false);
        let thread = (!disabled).then(|| std::thread::Builder::new().name("hird-startup-cache".into()).spawn(move || {
            let snapshot = (|| {
                let mut bytes = Vec::new();
                std::fs::File::open(&path).ok()?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
                let mut snapshot = Snapshot::decode(&bytes, &address, expected.as_deref());
                // The local cache contains the hub's latest metadata; only the saved read-only
                // shell is enriched, never the live state. The live attach list remains authoritative.
                if let (Some(snapshot),Some(path))=(&mut snapshot,&icon_cache) {
                    if let Some(metadata)=hird_hub::cache::Cache::open_read_only(path).ok()
                        .filter(|c|c.project_icon_hub_id().ok().flatten()==snapshot.hub_id)
                        .and_then(|c|c.project_icon_snapshot().ok().flatten()) {
                        snapshot.project_icons=Some(metadata);
                    }
                }
                if snapshot.is_none() { let _ = std::fs::remove_file(&path); }
                snapshot
            })();
            let pages_dir = path.with_extension("pages");
            let mut last = snapshot.clone().map(Box::new);
            let mut retained = last.as_ref().map(|snapshot| snapshot.thread_keys().collect::<BTreeSet<_>>());
            let _ = loaded_tx.send(snapshot);
            ctx.request_repaint();
            // The worker scans only filenames, after it has delivered the saved shell.
            let mut saved_hub = last.as_ref().and_then(|snapshot| snapshot.hub_id.clone());
            let valid_ids = saved_hub.as_ref().zip(retained.as_ref())
                .map(|(hub, keys)| keys.iter().map(|key| page_id(hub, key)).collect()).unwrap_or_default();
            let mut files = page_files(&pages_dir, &valid_ids);
            let _ = page_index_tx.send(PageIndex { hub: saved_hub.clone(), revisions: files.clone() });
            ctx.request_repaint();
            while requests.recv().is_ok() {
                let Ok(mut pending) = pending.lock() else { break };
                let work = std::mem::take(&mut *pending);
                drop(pending);
                if let Some((hub, key)) = work.preview {
                    let id = page_id(&hub, &key);
                    let page = files.get(&id).and_then(|revision| {
                        read_page_file(&pages_dir.join(page_name(&id, revision)), &hub, &key)
                    });
                    if page.is_none() && let Some(revision) = files.remove(&id) {
                        let _ = std::fs::remove_file(pages_dir.join(page_name(&id, &revision)));
                    }
                    let _ = preview_tx.send((key, page));
                    ctx.request_repaint();
                }
                match work.shell {
                    Some(CacheWrite::Save(mut snapshot)) => {
                        if let Some(previous) = last.as_ref() { snapshot.keep_newest_page(previous); }
                        if last.as_ref() != Some(&snapshot) && let Some(bytes) = snapshot.encode()
                            && write_snapshot(&path, &bytes).is_ok()
                        {
                            if saved_hub != snapshot.hub_id {
                                let _ = std::fs::remove_dir_all(&pages_dir);
                                files.clear();
                                retained = None;
                                saved_hub.clone_from(&snapshot.hub_id);
                            }
                            let keys: BTreeSet<_> = snapshot.thread_keys().collect();
                            if retained.as_ref() != Some(&keys) {
                                if let Some(hub) = &saved_hub { prune_page_files(&pages_dir, hub, &keys, &mut files); }
                                retained = Some(keys);
                            }
                            last = Some(snapshot);
                        }
                    }
                    Some(CacheWrite::Clear) => {
                        let _ = std::fs::remove_file(&path);
                        let _ = std::fs::remove_dir_all(&pages_dir);
                        files.clear();
                        saved_hub = None;
                        retained = None;
                        last = None;
                    }
                    None => {}
                }
                let mut failed = false;
                for (key, (stamp, page)) in work.pages {
                    let result = saved_hub.as_ref().and_then(|hub| {
                        if !retained.as_ref().is_some_and(|keys| keys.contains(&key)) { return None; }
                        let id = page_id(hub, &key);
                        let revision = page_revision(&stamp);
                        let bytes = page.encode()?;
                        write_snapshot(&pages_dir.join(page_name(&id, &revision)), &bytes).ok()?;
                        if let Some(old) = files.insert(id.clone(), revision.clone()).filter(|old| *old != revision) {
                            let _ = std::fs::remove_file(pages_dir.join(page_name(&id, &old)));
                        }
                        Some(())
                    });
                    if result.is_none() {
                        let _ = failed_write_tx.send((key, stamp));
                        failed = true;
                    }
                }
                if failed { ctx.request_repaint(); }
            }
        })).and_then(Result::ok);
        Self {
            loaded: thread.as_ref().map(|_| loaded), writer: thread.map(|thread| (save, thread)), next, previews,
            page_index: Some(page_index), failed_writes, page_status: BTreeMap::new(), page_changed: BTreeMap::new(), fetching_page: None, next_page_at: None,
            scope, mirror: None, selected: None, hub_id: None,
            order: Default::default(), order_prefs: None, published: false, bound: None,
            dirty: true, saved_at: None, chat: false, needs: 0, retry_inbox_at: None,
        }
    }

    pub(super) fn changed(&mut self) { self.dirty = true; }

    pub(super) fn ordering_changed(&mut self) {
        self.order_prefs = None;
        self.changed();
    }

    fn queue(&mut self, write: CacheWrite) {
        if let Some((sender, _)) = &self.writer && let Ok(mut next) = self.next.lock() {
            if matches!(write, CacheWrite::Clear) { next.pages.clear(); }
            next.shell = Some(write);
            let _ = sender.try_send(());
        }
    }

    fn request_preview(&self, key: &ThreadKey) {
        if let (Some(hub), Some((signal, _))) = (&self.hub_id, &self.writer)
            && let Ok(mut next) = self.next.lock()
        {
            next.preview = Some((hub.clone(), key.clone()));
            let _ = signal.try_send(());
        }
    }

    fn take_loaded(&mut self) -> Option<Snapshot> {
        let loaded = self.loaded.as_ref()?;
        match loaded.try_recv() {
            Err(mpsc::TryRecvError::Empty) => None,
            result => {
                self.loaded = None;
                result.ok().flatten()
            }
        }
    }
}

#[cfg(feature = "hub")]
fn page_id(hub: &str, key: &ThreadKey) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::new().chain_update(hub).chain_update(b"\0").chain_update(key.address().0).finalize())
}

#[cfg(feature = "hub")]
fn page_revision(stamp: &hird_protocol::Timestamp) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(stamp.as_str()))
}

#[cfg(feature = "hub")]
fn page_name(id: &str, revision: &str) -> String { format!("{id}.{revision}.json") }

#[cfg(feature = "hub")]
fn read_page_file(path: &Path, hub: &str, key: &ThreadKey) -> Option<SavedPage> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take((MAX_PAGE_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
    SavedPage::decode(&bytes, hub, key)
}

#[cfg(feature = "hub")]
fn page_files(dir: &Path, valid_ids: &BTreeSet<String>) -> BTreeMap<String, String> {
    let mut files = BTreeMap::<String, String>::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some((id, revision)) = name.to_str().and_then(|name| name.strip_suffix(".json"))
                .and_then(|stem| stem.split_once('.'))
                .filter(|(id, rev)| [*id, *rev].into_iter().all(|value| {
                    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
                }))
            else { continue };
            if !valid_ids.contains(id) {
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
            if let Some(previous) = files.get(id) {
                let previous_path = dir.join(page_name(id, previous));
                let modified = |path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
                if modified(entry.path()) <= modified(previous_path.clone()) {
                    let _ = std::fs::remove_file(entry.path());
                    continue;
                }
                let _ = std::fs::remove_file(previous_path);
            }
            files.insert(id.to_owned(), revision.to_owned());
        }
    }
    files
}

#[cfg(feature = "hub")]
fn prune_page_files(dir: &Path, hub: &str, keys: &BTreeSet<ThreadKey>, files: &mut BTreeMap<String, String>) {
    let ids: BTreeSet<_> = keys.iter().map(|key| page_id(hub, key)).collect();
    files.retain(|id, revision| {
        if ids.contains(id) { return true; }
        let _ = std::fs::remove_file(dir.join(page_name(id, revision)));
        false
    });
}

#[cfg(feature = "hub")]
fn write_snapshot(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().expect("client data directory");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    hird_hub::paths::make_private_file(tmp.path())?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

impl HirdApp {
    pub(crate) fn startup_stale(&self) -> bool {
        self.painting_startup
    }

    pub(super) fn startup_input_blocked(&self) -> bool {
        self.startup_stale() || self.startup_loading()
            || self.startup_handoff == Some(self.ctx.cumulative_frame_nr())
    }

    pub(crate) fn startup_loading(&self) -> bool {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub { return hub.startup.loaded.is_some(); }
        false
    }

    pub(crate) fn startup_revision(&self) -> u64 { self.startup_revision }

    pub(crate) fn startup_ready(&self) -> bool {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub {
            return hub.prefs_loaded && !self.startup_loading() && !self.startup_frame_pending()
                && !self.startup_stale() && self.client.startup_index_ready();
        }
        self.demo.is_some()
    }

    pub(crate) fn startup_frame_pending(&self) -> bool {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub {
            return hub.startup.mirror.is_some();
        }
        false
    }

    #[cfg(feature = "hub")]
    pub(super) fn startup_upkeep(&mut self) {
        let Some(hub) = &mut self.hub else { return };
        let startup = &mut hub.startup;
        if let Some((key, page)) = self.client.take_startup_page()
            && let Some((asked, revision)) = startup.fetching_page.take()
            && asked == key
        {
            let retry_at = page.is_none().then(|| Instant::now() + PAGE_RETRY);
            startup.page_status.insert(key.clone(), (revision.clone(), retry_at));
            if let Some(page) = page
                && self.client.state.threads.get(&key).is_some_and(|record| !record.summary.archived)
                && let Some((signal, _)) = &startup.writer
                && let Ok(mut next) = startup.next.lock()
            {
                next.pages.insert(key, (revision, page));
                let _ = signal.try_send(());
            }
        }
        while let Ok((key, revision)) = startup.failed_writes.try_recv() {
            if let Some((saved, retry)) = startup.page_status.get_mut(&key) && *saved == revision {
                *retry = Some(Instant::now() + PAGE_RETRY);
            }
        }
        while let Ok((key, page)) = startup.previews.try_recv() {
            if page.is_none() { startup.page_status.remove(&key); }
            if startup.selected.as_ref() == Some(&key)
                && let Some((display, _)) = &mut startup.mirror
                && let Some(page) = page
            {
                page.show(&mut display.state, &key);
            }
        }
        let live = &self.client.state;
        if matches!(live.hub.outcome, HelloOutcome::Rejected(_) | HelloOutcome::HubOutdated { .. } | HelloOutcome::WindowOutdated { .. }) {
            if matches!(live.hub.outcome, HelloOutcome::Rejected(_)) && (startup.loaded.is_some() || startup.mirror.is_some()) {
                startup.queue(CacheWrite::Clear);
            }
            startup.loaded = None;
            startup.mirror = None;
            startup.chat = false;
            startup.order_prefs = None;
            return;
        }
        if let Some(snapshot) = startup.take_loaded() {
            let mut display = Client::new(Box::new(hird_core::link::DetachedLink), crate::BUILD, ClientId::new("startup-preview"));
            *display.state = snapshot.display();
            let mut prefs = self.ui.prefs();
            for (key, value) in &snapshot.prefs { prefs.load(key, value); }
            startup.selected = snapshot.selected();
            let needs_page = !snapshot.has_selected_page();
            startup.hub_id = snapshot.hub_id;
            if needs_page && let Some(key) = &startup.selected { startup.request_preview(key); }
            *startup.order.get_mut() = Some(HandoffOrder::new(snapshot.order));
            startup.order_prefs = Some((prefs.grouping, prefs.ordering));
            startup.chat = snapshot.chat;
            startup.needs = snapshot.needs;
            startup.mirror = Some((display, prefs));
        }
        if live.hub.attached && startup.hub_id.is_some() && startup.hub_id != live.hub.hub_id {
            startup.queue(CacheWrite::Clear);
            startup.mirror = None;
            startup.selected = None;
            startup.order_prefs = None;
            startup.chat = false;
            startup.hub_id = None;
        }
        if self.client.startup_inbox_needs_retry() {
            let now = Instant::now();
            let at = *startup.retry_inbox_at.get_or_insert(now + Duration::from_secs(2));
            if now >= at {
                startup.retry_inbox_at = None;
                self.client.retry_startup_inbox();
            } else {
                self.ctx.request_repaint_after(at - now);
            }
        }
        if startup.mirror.is_none() || !hub.prefs_loaded || !self.client.startup_index_ready() {
            return;
        }
        if !startup.published {
            self.ctx.request_repaint();
            return;
        }
        if self.client.state.selection == Selection::None
            || (startup.bound.is_some() && self.client.state.selected_thread() == startup.bound.as_ref())
        {
            let selected = startup.selected.as_ref().filter(|key| {
                self.client.state.threads.get(*key).is_some_and(|record| !record.summary.archived)
            });
            if selected != startup.bound.as_ref() {
                if let Some(key) = selected {
                    self.client.restore_startup_thread(key);
                } else {
                    self.client.state.selection = Selection::None;
                }
                startup.bound = selected.cloned();
            }
        }
        if self.client.state.selected_thread().is_none_or(|key| self.client.startup_history_ready(key)) {
            if let Some(key) = startup.bound.as_ref() {
                self.ui.history.visit(Place::Thread(key.clone()), None);
                self.ui.scroll_end = true;
            }
            startup.mirror = None;
        }
    }

    pub(crate) fn saved_scroll_ui<R>(
        ui: &mut egui::Ui,
        saved: bool,
        area: egui::Rect,
        label: &'static str,
        draw: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        let builder = egui::UiBuilder::new().max_rect(area);
        if saved {
            let mut saved_ui = egui::Ui::new(ui.ctx().clone(), ui.scope_id().with(label), builder.layer_id(ui.layer_id()).style(ui.style().clone()));
            saved_ui.set_clip_rect(area.intersect(ui.clip_rect()));
            draw(&mut saved_ui)
        } else {
            ui.scope_builder(builder.id_salt(label), draw).inner
        }
    }

    pub(crate) fn saved_row_input(ui: &egui::Ui, hit: egui::Rect, key: &ThreadKey, title: &str) {
        let id = egui::Id::unique(("startup-row", key));
        let mut input = egui::Ui::new(ui.ctx().clone(), id, egui::UiBuilder::new().layer_id(ui.layer_id()).max_rect(hit));
        input.set_clip_rect(ui.clip_rect());
        let response = input.interact(hit, id.with("open"), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
        if response.clicked() {
            ui.ctx().data_mut(|data| data.insert_temp(egui::Id::unique("startup-preview"), Some(key.clone())));
        }
    }

    /// Switch a saved conversation locally. The live selection is reconciled independently.
    pub(crate) fn preview_startup_thread(&mut self, key: &ThreadKey) -> bool {
        #[cfg(feature = "hub")]
        if let Some(startup) = self.hub.as_mut().map(|hub| &mut hub.startup)
            && let Some((display, _)) = &mut startup.mirror
            && display.state.threads.contains_key(key)
        {
            display.state.selection = Selection::Thread(key.clone());
            startup.selected = Some(key.clone());
            startup.chat = true;
            if !display.state.transcripts.contains_key(key) { startup.request_preview(key); }
            self.ui.scroll_end = true;
            self.ctx.request_repaint();
            return true;
        }
        let _ = key;
        false
    }

    #[cfg(feature = "hub")]
    fn refresh_saved_pages(&mut self) {
        if self.client.background() { return; }
        let Some(startup) = self.hub.as_mut().map(|hub| &mut hub.startup) else { return };
        if startup.writer.is_none() || startup.saved_at.is_none() || startup.fetching_page.is_some()
            || startup.mirror.is_some() || !self.client.startup_index_ready() || self.client.state.hub.reconnecting
        { return; }
        if let Some(incoming) = &startup.page_index {
            match incoming.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Ok(index) => {
                    if let Some(hub) = index.hub.as_ref().filter(|hub| Some(*hub) == self.client.state.hub.hub_id.as_ref()) {
                        startup.page_status.extend(self.client.state.threads.iter().filter_map(|(key, record)| {
                            let stamp = &record.summary.updated_at;
                            (!record.summary.archived && index.revisions.get(&page_id(hub, key)).is_some_and(|rev| *rev == page_revision(stamp)))
                                .then(|| (key.clone(), (stamp.clone(), None)))
                        }));
                    }
                }
                _ => {}
            }
            startup.page_index = None;
        }
        let now = Instant::now();
        if let Some(next) = startup.next_page_at.filter(|at| *at > now) {
            self.ctx.request_repaint_after(next - now);
            return;
        }
        let mut next_retry = None;
        startup.page_status.retain(|key, _| self.client.state.threads.get(key).is_some_and(|record| !record.summary.archived));
        startup.page_changed.retain(|key, (stamp, _)| startup.page_status.get(key).is_some_and(|(saved, _)| saved != stamp)
            && self.client.state.threads.get(key).is_some_and(|record| &record.summary.updated_at == stamp));
        // A running thread changes again soon: its page is saved once its turn settles (P617).
        let candidate = self.client.state.threads.iter().filter(|(_, record)| !record.summary.archived)
            .filter(|(_, record)| record.summary.state != hird_protocol::ThreadState::Running)
            .filter(|(key, record)| {
                match startup.page_status.get(*key) {
                    Some((revision, retry_at)) if revision == &record.summary.updated_at => match retry_at {
                        Some(at) if *at <= now => true,
                        Some(at) => {
                            next_retry = Some(next_retry.map_or(*at, |previous: Instant| previous.min(*at)));
                            false
                        }
                        None => false,
                    },
                    None => true,
                    Some(_) => {
                        let stamp = &record.summary.updated_at;
                        let seen = startup.page_changed.entry((*key).clone()).or_insert_with(|| (stamp.clone(), now));
                        if &seen.0 != stamp {
                            *seen = (stamp.clone(), now);
                        }
                        let due = seen.1 + PAGE_SETTLE;
                        if due > now {
                            next_retry = Some(next_retry.map_or(due, |previous: Instant| previous.min(due)));
                        }
                        due <= now
                    }
                }
            })
            .max_by(|(_, a), (_, b)| a.summary.updated_at.cmp(&b.summary.updated_at))
            .map(|(key, record)| (key.clone(), record.summary.updated_at.clone()));
        if let Some((key, revision)) = candidate {
            // A thread this window holds live is saved from its transcript, without a read.
            // In the background neither is current nor cheap (P620): it waits for the
            // foreground, where it is still due.
            if !self.client.background() && (self.client.startup_page_from_live(&key) || self.client.read_startup_page(&key)) {
                startup.fetching_page = Some((key, revision));
                startup.next_page_at = Some(now + PAGE_INTERVAL);
            }
        } else if let Some(next) = next_retry {
            self.ctx.request_repaint_after(next - now);
        }
    }

    #[cfg(feature = "hub")]
    pub(super) fn startup_handoff(&mut self) {
        self.startup_handoff = Some(self.ctx.cumulative_frame_nr());
        self.startup_revision += 1;
        if self.ui.platform == hird_core::input::Platform::Android {
            self.ui.focus_composer = false;
        }
        #[cfg(feature = "desktop")]
        if let Ok(mut queue) = crate::input_queue::on(&self.ctx).lock() {
            queue.expire_startup_input();
        }
        self.md.clear();
        self.ui.heights.clear();
    }

    pub(crate) fn with_startup<R>(&mut self, paint: impl FnOnce(&mut Self) -> R) -> R {
        #[cfg(feature = "hub")]
        if let Some((mut display, prefs)) = self.hub.as_mut().and_then(|h| h.startup.mirror.take()) {
            let live_prefs = self.ui.prefs();
            self.ui.load_prefs(&prefs);
            display.state.hub.last_error.clone_from(&self.client.state.hub.last_error);
            display.state.hub.offer_recovery = self.client.state.hub.offer_recovery;
            display.state.hub.request_feed.clone_from(&self.client.state.hub.request_feed);
            self.painting_hub_recovery = self.hub_recovery();
            std::mem::swap(&mut self.client, &mut display);
            self.painting_startup = true;
            let result = paint(self);
            self.painting_startup = false;
            self.painting_hub_recovery = None;
            std::mem::swap(&mut self.client, &mut display);
            self.ui.load_prefs(&live_prefs);
            if let Some(hub) = &mut self.hub {
                hub.startup.published = true;
                hub.startup.mirror = Some((display, prefs));
            }
            return result;
        }
        paint(self)
    }

    pub(crate) fn apply_startup_order(&self, sections: &mut [sidebar::Section]) {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub
            && hub.startup.order_prefs == Some((self.ui.grouping, self.ui.ordering))
        {
            if let Some(order) = hub.startup.order.borrow_mut().as_mut() {
                order.apply(sections, self.startup_stale());
            }
        }
        let _ = sections;
    }

    /// Whether [`HirdApp::apply_startup_order`] may still change the sidebar or its own state:
    /// while it does, the sidebar is projected afresh every frame ([`crate::sidebar_cache`]).
    pub(crate) fn startup_order_active(&self) -> bool {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub
            && hub.startup.order_prefs == Some((self.ui.grouping, self.ui.ordering))
        {
            return hub.startup.order.borrow().as_ref().is_some_and(HandoffOrder::active);
        }
        false
    }

    pub(crate) fn needs_count(&self, map: &AttentionMap, now: i64) -> usize {
        #[cfg(feature = "hub")]
        if self.startup_stale() && let Some(hub) = &self.hub { return hub.startup.needs; }
        sidebar::needs_you(&self.client.state, map, now).len() + self.client.desktops.needs().count()
    }

    pub(crate) fn startup_chat(&self) -> bool {
        #[cfg(feature = "hub")]
        if let Some(hub) = &self.hub { return hub.startup.chat; }
        false
    }

    pub(crate) fn startup_surface(&mut self, _chat: bool) {
        #[cfg(feature = "hub")]
        if let Some(hub) = &mut self.hub && hub.startup.chat != _chat {
            hub.startup.chat = _chat;
            hub.startup.changed();
        }
    }

    pub(super) fn clear_startup(&mut self) {
        #[cfg(feature = "hub")]
        if let Some(hub) = &mut self.hub {
            hub.startup.dirty = false;
            hub.startup.saved_at = None;
            hub.startup.page_status.clear();
            hub.startup.page_changed.clear();
            hub.startup.queue(CacheWrite::Clear);
        }
    }

    /// The native controller can drain its cache writer on shutdown. The egui frame loop
    /// always queues writes without waiting.
    pub(crate) fn finish_startup(&mut self) {
        self.save_startup(true);
        #[cfg(feature = "hub")]
        if let Some((sender, thread)) = self.hub.as_mut().and_then(|hub| hub.startup.writer.take()) {
            drop(sender);
            let _ = thread.join();
        }
    }

    pub(crate) fn save_startup(&mut self, _force: bool) {
        #[cfg(feature = "hub")]
        {
            if !_force { self.refresh_saved_pages(); }
            let Some(hub) = &self.hub else { return };
            let startup = &hub.startup;
            if startup.writer.is_none() || startup.loaded.is_some() || startup.mirror.is_some() || !startup.dirty || !hub.prefs_loaded
                || !self.client.startup_index_ready()
                || self.client.state.selected_thread().is_some_and(|key| !self.client.startup_history_ready(key))
            { return; }
            if !_force && let Some(when) = startup.saved_at {
                let delay = SAVE_INTERVAL.saturating_sub(when.elapsed());
                if !delay.is_zero() {
                    self.ctx.request_repaint_after(delay);
                    return;
                }
            }
            let prefs = self.ui.prefs();
            let attention = AttentionMap::compute(&self.client.state);
            let now = self.now();
            let sections = crate::sidebar::sections_for_query(self, &attention, now, "");
            let snapshot = Snapshot::capture(startup.scope.clone(), &self.client.state, &prefs, Order::capture(&sections), startup.chat, now);
            let startup = &mut self.hub.as_mut().expect("attached hub").startup;
            startup.dirty = false;
            startup.saved_at = Some(Instant::now());
            startup.queue(CacheWrite::Save(Box::new(snapshot)));
        }
    }
}

#[cfg(all(test, feature = "hub"))]
mod tests {
    use super::*;

    fn cached_app(ctx: &egui::Context) -> (tempfile::TempDir, HirdApp) {
        let root = tempfile::tempdir().unwrap();
        let config = AttachConfig::remote("127.0.0.1:1".into(), hird_hub::HubPaths::under(root.path()));
        let mut app = crate::app::tests::demo_app(ctx);
        let (mut hub, _) = hub_connection(config, ctx);
        hub.prefs_loaded = true;
        hub.startup.loaded = None;
        hub.startup.published = true;
        hub.startup.needs = 1;
        hub.startup.chat = true;
        let client = Client::new(Box::new(hird_core::link::DetachedLink), crate::BUILD, ClientId::new("cached"));
        hub.startup.mirror = Some((client, app.ui.prefs()));
        app.hub = Some(hub);
        (root, app)
    }

    #[test]
    fn a_stalled_saved_hub_can_be_switched_without_acting_on_the_cached_client() {
        use crate::app::{Action, DeskHubs, Surface, hubs::{SavedHub, SavedHubs}};
        let ctx = egui::Context::default();
        let (dir, mut app) = cached_app(&ctx);
        let saved = |address: &str, label: &str| SavedHub {
            address: Some(address.into()), label: Some(label.into()), ..Default::default()
        };
        let mut desk = DeskHubs::for_test(SavedHubs::in_memory(vec![
            saved("127.0.0.1:1", "Old Hub"), saved("127.0.0.1:2", "Other Hub")
        ], 0));
        desk.local = crate::app::hub_views::tests::local(dir.path());
        app.desk_hubs = Some(desk);
        app.client.state.hub.attached = false;
        app.hub.as_mut().unwrap().recovery_after = std::time::Instant::now();
        assert_eq!(app.surface(), Surface::HubRecovery);
        assert!(app.hub_recovery().unwrap().contains("Old Hub"));
        app.with_startup(|app| {
            assert!(app.startup_stale());
            assert_eq!(app.surface(), Surface::HubRecovery);
            assert!(app.hub_recovery_action(&Action::SelectHub(1)));
            assert!(!app.hub_recovery_action(&Action::ClearCache));
            app.deferred_hub_recovery.push(Action::SelectHub(1));
            assert_eq!(app.hub_address(), Some("127.0.0.1:1"));
        });
        app.apply_deferred_hub_recovery();
        assert_eq!(app.hub_address(), Some("127.0.0.1:2"));
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.selected, 1);
        assert!(!app.startup_stale());
        assert!(!app.startup_frame_pending());
    }

    #[test]
    fn page_index_discards_unlisted_keys_and_ignores_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let saved = ThreadKey::new("target", "live");
        let archived = ThreadKey::new("target", "archived");
        let hub = "saved-hub";
        let revision = page_revision(&hird_protocol::Timestamp::new("2026-12-04T00:00:00Z"));
        let live_id = page_id(hub, &saved);
        let archived_path = dir.path().join(page_name(&page_id(hub, &archived), &revision));
        let live_path = dir.path().join(page_name(&live_id, &revision));
        let old_path = dir.path().join(page_name(&live_id, &page_revision(&hird_protocol::Timestamp::new("old"))));
        let allowed = BTreeSet::from([live_id.clone()]);
        write_snapshot(&archived_path, b"test").unwrap();
        write_snapshot(&live_path, b"test").unwrap();
        write_snapshot(&old_path, b"test").unwrap();

        let files = page_files(dir.path(), &allowed);
        assert_eq!(files.keys().collect::<Vec<_>>(), [&live_id]);
        assert!(!archived_path.exists());
        let remaining = dir.path().join(page_name(&live_id, &files[&live_id]));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(read_page_file(&remaining, hub, &saved).is_none());
        std::fs::remove_file(remaining).unwrap();
        assert!(page_files(dir.path(), &allowed).is_empty());
    }

    #[test]
    fn the_saved_row_can_be_clicked_inside_a_disabled_shell() {
        let ctx = egui::Context::default();
        let key = ThreadKey::new("fixture", "saved");
        let hit = egui::Rect::from_min_size(egui::pos2(12.0, 12.0), egui::vec2(80.0, 28.0));
        for pressed in [None, Some(true), Some(false)] {
            let events = pressed.map(|pressed| {
                vec![
                    egui::Event::PointerMoved(hit.center()),
                    egui::Event::PointerButton { pos: hit.center(), button: egui::PointerButton::Primary,
                        pressed, modifiers: egui::Modifiers::NONE },
                ]
            }).unwrap_or_default();
            let mut frame = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.disable();
                HirdApp::saved_row_input(ui, hit, &key, "Saved thread");
            });
            frame.textures_delta.clear();
        }
        let opened = ctx.data(|data| data.get_temp::<Option<ThreadKey>>(egui::Id::unique("startup-preview")));
        assert_eq!(opened, Some(Some(key)));
    }

    #[test]
    fn starting_a_saved_preview_cannot_select_a_live_thread() {
        let ctx = egui::Context::default();
        let (_root, mut app) = cached_app(&ctx);
        app.client.state.selection = Selection::None;
        let key = ThreadKey::new("fixture", "old");
        let summary = serde_json::from_value(serde_json::json!({
            "id": "old", "instance": "fixture", "title": "Old thread",
            "cwd": "/fixture", "state": "idle", "control": "free", "originKind": "hird",
            "createdAt": "2026-12-04T00:00:00Z", "updatedAt": "2026-12-04T00:00:00Z"
        })).unwrap();
        let (display, _) = app.hub.as_mut().unwrap().startup.mirror.as_mut().unwrap();
        display.state.upsert_summary(&key.target, summary);
        assert!(app.preview_startup_thread(&key));
        assert_eq!(app.client.state.selection, Selection::None);
        app.with_startup(|app| assert_eq!(app.client.state.selected_thread(), Some(&key)));
        app.client.state.hub.attached = true;
        app.client.state.hub.inbox_loaded = true;
        app.startup_upkeep();
        assert!(!app.startup_frame_pending());
        assert_eq!(app.client.state.selection, Selection::None);
    }

    #[test]
    fn rejected_hello_removes_the_saved_shell_and_exposes_recovery() {
        let ctx = egui::Context::default();
        let (_root, mut app) = cached_app(&ctx);
        app.client.state.hub.outcome = HelloOutcome::Rejected("This address answered as a different hub.".into());
        app.client.state.hub.attached = false;
        assert!(app.startup_frame_pending());
        app.startup_upkeep();
        assert!(!app.startup_frame_pending());
        assert!(!app.startup_chat());
        assert!(app.hub_unreachable());
    }

    #[test]
    fn inbox_count_stays_visible_until_the_fresh_inbox_is_applied() {
        let ctx = egui::Context::default();
        let (_root, mut app) = cached_app(&ctx);
        app.client.state.hub.inbox_loaded = false;
        app.client.state.hub.attached = true;
        app.client.state.selection = hird_core::state::Selection::None;
        app.startup_upkeep();
        assert!(app.startup_frame_pending());
        app.with_startup(|app| assert_eq!(app.needs_count(&AttentionMap::compute(&app.client.state), 0), 1));

        app.client.state.hub.inbox_loaded = true;
        app.startup_upkeep();
        assert!(!app.startup_frame_pending());
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn the_collapsed_sidebar_paints_the_saved_inbox_only_badge() {
        let ctx = egui::Context::default();
        let (_root, mut app) = cached_app(&ctx);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(52.0, 600.0));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            app.with_startup(|app| {
                let map = AttentionMap::compute(&app.client.state);
                assert!(sidebar::needs_you(&app.client.state, &map, 0).is_empty());
                let _ = crate::strip::show(ui, app, &map, 0, rect, 32.0, false, false, None, &mut Vec::new());
            });
        });
        fn has_one(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text() == "1",
                egui::Shape::Vec(shapes) => shapes.iter().any(has_one),
                _ => false,
            }
        }
        output.textures_delta.clear();
        assert!(output.shapes.iter().any(|shape| has_one(&shape.shape)));
    }

    #[cfg(unix)]
    #[test]
    fn startup_replaces_an_existing_file_with_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("startup-shell.json");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_snapshot(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
