use super::*;
use yaac_core::sidebar;

#[cfg(feature = "hub")]
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
#[cfg(feature = "hub")]
use yaac_core::startup::{HandoffOrder, MAX_BYTES, Order, Snapshot};

#[cfg(feature = "hub")]
const SAVE_INTERVAL: Duration = Duration::from_millis(750);

#[cfg(feature = "hub")]
pub(super) struct Startup {
    loaded: Option<mpsc::Receiver<Option<Snapshot>>>,
    writer: Option<(mpsc::SyncSender<()>, std::thread::JoinHandle<()>)>,
    next: Arc<Mutex<Option<CacheWrite>>>,
    scope: String,
    mirror: Option<(Client, UiPrefs)>,
    selected: Option<ThreadKey>,
    hub_id: Option<String>,
    order: std::cell::RefCell<Option<HandoffOrder>>,
    order_prefs: Option<(sidebar::Grouping, sidebar::Ordering)>,
    published: bool,
    restored: bool,
    dirty: bool,
    saved_at: Option<Instant>,
    chat: bool,
    needs: usize,
    retry_inbox_at: Option<Instant>,
}

#[cfg(feature = "hub")]
enum CacheWrite { Save(Box<Snapshot>), Clear }

#[cfg(feature = "hub")]
impl Startup {
    pub(super) fn new(config: &AttachConfig, ctx: &egui::Context) -> Self {
        let mut path = config.startup_dir.clone().unwrap_or_else(|| config.paths.data_dir.clone());
        path.push("startup-shell.json");
        let scope = config.remote.clone().unwrap_or_else(|| if config.bridge.is_some() { "bridge" } else { "local" }.into());
        let (loaded_tx, loaded) = mpsc::channel();
        let (save, requests) = mpsc::sync_channel(1);
        let next = Arc::new(Mutex::new(None::<CacheWrite>));
        let (pending, expected, address, ctx) = (next.clone(), config.expected_hub_id.clone(), scope.clone(), ctx.clone());
        let disabled = ctx.data(|data| data.get_temp::<bool>(egui::Id::unique("disable-startup-cache"))).unwrap_or(false);
        let thread = (!disabled).then(|| std::thread::Builder::new().name("yaac-startup-cache".into()).spawn(move || {
            let snapshot = (|| {
                let mut bytes = Vec::new();
                std::fs::File::open(&path).ok()?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
                let snapshot = Snapshot::decode(&bytes, &address, expected.as_deref());
                if snapshot.is_none() { let _ = std::fs::remove_file(&path); }
                snapshot
            })();
            let mut last = snapshot.clone().map(Box::new);
            let _ = loaded_tx.send(snapshot);
            ctx.request_repaint();
            while requests.recv().is_ok() {
                let write = pending.lock().ok().and_then(|mut next| next.take());
                match write {
                    Some(CacheWrite::Save(mut snapshot)) => {
                        if let Some(previous) = last.as_ref() { snapshot.keep_newest_page(previous); }
                        if last.as_ref() != Some(&snapshot) && let Some(bytes) = snapshot.encode()
                            && write_snapshot(&path, &bytes).is_ok()
                        {
                            last = Some(snapshot);
                        }
                    }
                    Some(CacheWrite::Clear) => {
                        let _ = std::fs::remove_file(&path);
                        last = None;
                    }
                    None => {}
                }
            }
        })).and_then(Result::ok);
        Self {
            loaded: thread.as_ref().map(|_| loaded), writer: thread.map(|thread| (save, thread)), next, scope, mirror: None, selected: None, hub_id: None,
            order: Default::default(), order_prefs: None, published: false, restored: false,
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
            *next = Some(write);
            let _ = sender.try_send(());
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
fn write_snapshot(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().expect("client data directory");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    yaac_hub::paths::make_private_file(tmp.path())?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

impl YaacApp {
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
            let mut display = Client::new(Box::new(yaac_core::link::DetachedLink), crate::BUILD, ClientId::new("startup-preview"));
            display.state = snapshot.display();
            let mut prefs = self.ui.prefs();
            for (key, value) in &snapshot.prefs { prefs.load(key, value); }
            startup.selected = snapshot.selected();
            startup.hub_id = snapshot.hub_id;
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
        if !startup.restored {
            startup.restored = true;
            if matches!(self.client.state.selection, yaac_core::state::Selection::None)
                && let Some(key) = startup.selected.as_ref().filter(|key| self.client.state.threads.contains_key(key))
            {
                self.client.restore_startup_thread(key);
                self.ui.history.visit(Place::Thread(key.clone()), None);
                self.ui.scroll_end = true;
            }
        }
        if self.client.state.selected_thread().is_none_or(|key| self.client.startup_history_ready(key)) {
            startup.mirror = None;
        }
    }

    #[cfg(feature = "hub")]
    pub(super) fn startup_handoff(&mut self) {
        self.startup_handoff = Some(self.ctx.cumulative_frame_nr());
        self.startup_revision += 1;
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
            display.state.hub.request_feed.clone_from(&self.client.state.hub.request_feed);
            std::mem::swap(&mut self.client, &mut display);
            self.painting_startup = true;
            let result = paint(self);
            self.painting_startup = false;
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

    pub(crate) fn needs_count(&self, map: &AttentionMap, now: i64) -> usize {
        #[cfg(feature = "hub")]
        if self.startup_stale() && let Some(hub) = &self.hub { return hub.startup.needs; }
        sidebar::needs_you(&self.client.state, map, now).len()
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

    fn cached_app(ctx: &egui::Context) -> (tempfile::TempDir, YaacApp) {
        let root = tempfile::tempdir().unwrap();
        let config = AttachConfig::remote("127.0.0.1:1".into(), yaac_hub::HubPaths::under(root.path()));
        let mut app = crate::app::tests::demo_app(ctx);
        let (mut hub, _) = hub_connection(config, ctx);
        hub.prefs_loaded = true;
        hub.startup.loaded = None;
        hub.startup.published = true;
        hub.startup.needs = 1;
        hub.startup.chat = true;
        let client = Client::new(Box::new(yaac_core::link::DetachedLink), crate::BUILD, ClientId::new("cached"));
        hub.startup.mirror = Some((client, app.ui.prefs()));
        app.hub = Some(hub);
        (root, app)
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
        app.client.state.selection = yaac_core::state::Selection::None;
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
