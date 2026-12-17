//! The store worker: the one thread that touches SQLite.
//!
//! The I/O thread never blocks on a disk write. It hands each write to this worker as a job;
//! jobs run strictly in the order they were submitted (so a thread's commits never reorder),
//! and each job may hand an event back to the hub core when it finishes — for example "these
//! events are committed; forward them and acknowledge".

use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;
use std::thread::JoinHandle;

use tokio::sync::mpsc::UnboundedSender;

use crate::cache::{Cache, CacheLoad};
use crate::core::CoreEvent;
use crate::drafts::DraftStore;
use crate::relay::RelayQueue;
use crate::load::{Histogram, QueueLoad};

/// The stores the worker owns.
#[derive(Debug)]
pub(crate) struct Stores {
    pub(crate) cache: Cache,
    pub(crate) project_icons: crate::project_icons::Store,
    pub(crate) drafts: DraftStore,
    pub(crate) relay: RelayQueue,
    pub(crate) retention: Option<Result<crate::retention_journal::RetentionJournal, String>>,
    /// `projectThreads` cursors (cross-machine-projects).
    pub(crate) project_listings: crate::mesh::ProjectListings,
}

impl Stores {
    pub(crate) fn retention(&mut self, file: &std::path::Path) -> Result<&crate::retention_journal::RetentionJournal, String> {
        self.retention.get_or_insert_with(|| crate::retention_journal::RetentionJournal::open(file).map_err(|e| e.to_string()))
            .as_ref().map_err(Clone::clone)
    }
    pub(crate) fn checkpoint(&mut self) {
        let _ = self.relay.checkpoint();
        let _ = self.drafts.checkpoint();
        let _ = self.cache.checkpoint();
    }
}

type Job = (Instant, Box<dyn FnOnce(&mut Stores) -> Option<CoreEvent> + Send>);

/// Handle to the worker thread.
#[derive(Debug)]
pub(crate) struct Worker {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<Stores>>,
    queue: Arc<QueueLoad>,
    execution: Arc<Mutex<Histogram>>,
    cache_load: Arc<Mutex<CacheLoad>>,
}

impl Worker {
    /// Starts the worker; completions go to `core`.
    pub(crate) fn start(mut stores: Stores, core: UnboundedSender<CoreEvent>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let queue = Arc::new(QueueLoad::default());
        let execution = Arc::new(Mutex::new(Histogram::default()));
        let cache_load = stores.cache.load_metrics();
        let (jobs_load, service) = (queue.clone(), execution.clone());
        let thread = std::thread::Builder::new().name("hird-hub-store".into()).spawn(move || {
            while let Ok((queued_at, job)) = rx.recv() {
                let started = Instant::now();
                jobs_load.pop(started.duration_since(queued_at));
                let event = job(&mut stores);
                if matches!(&event, Some(CoreEvent::ProjectIconsChanged{..}|CoreEvent::ProjectIconsRemoved{..}))
                    || matches!(&event, Some(CoreEvent::ReplyAndNotify{notify:hird_protocol::rpc::Message::Notification{method,..},..}) if method=="hub/projectIcon/changed") {
                    let _=stores.cache.replace_project_icon_snapshot(stores.project_icons.list());
                }
                if let Ok(mut execution) = service.lock() { execution.record(started.elapsed()); }
                if let Some(event) = event {
                    // The core is gone only while the hub is shutting down.
                    let _ = core.send(event);
                }
            }
            stores
        })?;
        Ok(Self { jobs: Some(tx), thread: Some(thread), queue, execution, cache_load })
    }

    /// Queues a job.
    pub(crate) fn submit(&self, job: impl FnOnce(&mut Stores) -> Option<CoreEvent> + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            self.queue.push();
            if jobs.send((Instant::now(), Box::new(job))).is_err() { self.queue.cancel(); }
        }
    }

    pub(crate) fn load(&self) -> serde_json::Value {
        serde_json::json!({
            "queue": self.queue.snapshot(),
            "execution": self.execution.lock().ok().map(|h| h.snapshot()),
            "cache": self.cache_load.lock().ok().map(|load| load.snapshot()),
        })
    }

    /// Runs every queued job, checkpoints the stores, and stops the worker.
    pub(crate) fn finish(mut self) -> Option<Stores> {
        self.jobs.take();
        let mut stores = self.thread.take()?.join().ok()?;
        stores.checkpoint();
        Some(stores)
    }
}
