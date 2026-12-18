//! # hird-hub
//!
//! The hub (docs/02-architecture.md#processes, docs/10-agent-mesh.md#the-hub): the headless
//! process on the host that owns the **one connection to each target**, the host cache, the
//! durable draft store, the attach server windows connect to, and the mesh relay queue.
//!
//! ```text
//! window ──attach socket──► hub ──one stream each──► hirdd on every target
//! ```
//!
//! | Module | What |
//! | --- | --- |
//! | [`run_hub`] | The entry point (`hird hub` calls it): one I/O thread, one store thread. |
//! | [`config`] | [`HubConfig`], connector factory, timings. |
//! | [`paths`] | Where files go and the environment variables that move them. |
//! | [`settings`] | `hub.json`: targets (id, name, transport, enabled) and hub settings. |
//! | [`ssh`] | SSH targets: the connector, and Setup, Verify, and Revoke (`hub/ssh/*`). |
//! | [`protocol`] | The hub's additions to `hird_protocol::attach`. |
//! | [`client`] | The window side: connect to the socket, `send` / `try_recv`, never blocking. |
//! | [`cache`] | The disposable SQLite cache; items and position commit together. |
//! | [`drafts`] | The durable draft store (own file, own migrations). |
//! | [`relay`] | The durable mesh relay queue (own file, own migrations). |
//! | [`notify`] | Desktop notifications for pending requests outside the focused window. |
//! | [`host_update`] | Updating HIRD on this computer at a newer phone's request (`hub/update/request`). |
//! | [`service_update`] | A Linux hub run by systemd replacing its own binary: the outcome record, the swap, the check and the rollback (P453). |
//! | [`tailnet`] | Attaching over Tailscale: the listener on this host's Tailscale addresses, and who may attach. |
//! | [`transfer`] | Moving the hub to another machine (`hub/transfer/*`): the binary's hook and the rewritten `hub.json`. |
//!
//! Threads: one tokio current-thread runtime on the calling thread does all I/O and owns all
//! protocol state; one store thread does all SQLite work, in submission order. Nothing else.

mod attach_writer;
pub mod autostart;
pub mod cache;
pub mod client;
pub mod config;
mod conn;
mod core;
pub mod dashboards;
pub mod drafts;
pub mod find;
pub mod host_update;
pub mod hub_service;
pub mod service_update;
pub mod imports;
pub mod interop;
mod limits;
pub mod liveness;
mod load;
mod lock;
pub mod mesh;
mod migrate;
pub mod notify;
pub mod paths;
mod pool;
pub mod protocol;
pub mod relay;
mod server;
pub mod naming;
pub mod settings;
pub mod ssh;
pub mod tailnet;
pub mod tailnet_secrets;
pub mod transfer;
mod transfer_routes;
mod worker;
mod project_icons;
mod retention_journal;

use std::time::Duration;

use tokio::sync::mpsc;

pub use crate::config::{Backoff, ConnectorFactory, DefaultConnectors, DefaultWslLister, HubConfig, TailnetDefaults, WslDefaults, WslLister, embedded_bundle};
pub use crate::core::{ExitReason, UploadLimits};
pub use crate::lock::{HubLock, LockError};
pub use crate::migrate::MigrateError;
pub use crate::paths::HubPaths;
pub use crate::server::ListenError;
use crate::core::{Core, CoreEvent, Loaded};
use crate::settings::Settings;

/// Why `run_hub` returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubExit {
    /// The reason.
    pub reason: ExitReason,
}

/// The hub could not start (or failed while running).
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// Another hub is running for this user. The caller should attach to it instead.
    #[error(transparent)]
    AlreadyRunning(LockError),
    /// The lock file could not be used.
    #[error(transparent)]
    Lock(LockError),
    /// This hub moved to another machine (`<data>/moved.json`, docs/15-hub-transfer.md): it
    /// does not start here until the tombstone is removed (`hird hub --reclaim`).
    #[error("this hub moved to {} ({}); start it here again with `hird hub --reclaim`", .0.host_name, .0.address)]
    Moved(paths::MovedTombstone),
    /// An automatic launch was requested for a disabled or unconfigured local hub.
    #[error("the local hub has not been enabled on this computer")]
    LocalHubDisabled,
    /// The local hub choice could not be read.
    #[error("cannot read the local hub choice: {0}")]
    LocalHubChoice(std::io::Error),
    /// The tombstone could not be read.
    #[error("cannot read {path}: {source}")]
    Tombstone {
        /// The file.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// A directory could not be created.
    #[error("cannot create {path}: {source}")]
    Dir {
        /// The directory.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// The settings file.
    #[error(transparent)]
    Settings(#[from] settings::SettingsError),
    /// The cache could not be opened even after rebuilding it.
    #[error(transparent)]
    Cache(#[from] cache::CacheError),
    /// The draft store (it is never dropped; a newer schema refuses to start).
    #[error(transparent)]
    Drafts(#[from] drafts::DraftsError),
    /// The relay queue (it is never dropped; a newer schema refuses to start).
    #[error(transparent)]
    Relay(#[from] relay::RelayError),
    #[error("project icon library: {0}")]
    ProjectIcons(String),
    /// The attach socket.
    #[error(transparent)]
    Listen(#[from] ListenError),
    /// The runtime or a thread.
    #[error("hub runtime: {0}")]
    Runtime(#[from] std::io::Error),
}

/// Runs a hub until it is idle long enough, asked to stop (`hub/shutdown`), or signalled.
/// Blocks the calling thread, which becomes the hub's one I/O thread.
///
/// Fails at once with [`HubError::AlreadyRunning`] if another hub holds the lock.
pub fn run_hub(config: HubConfig) -> Result<HubExit, HubError> {
    run(config, false)
}

/// Automatic launch from a desktop window or the login entry. Checks the user's choice
/// under the hub lock so a launch queued before retirement cannot start after it.
pub fn run_wanted_hub(config: HubConfig) -> Result<HubExit, HubError> {
    run(config, true)
}

fn run(config: HubConfig, only_if_wanted: bool) -> Result<HubExit, HubError> {
    let paths = config.paths.clone();
    for dir in [&paths.config_dir, &paths.data_dir, &paths.runtime_dir] {
        paths::ensure_private_dir(dir).map_err(|source| HubError::Dir { path: dir.display().to_string(), source })?;
    }
    let lock = HubLock::acquire(&paths.lock_file()).map_err(|e| match e {
        LockError::Held(_) => HubError::AlreadyRunning(e),
        LockError::Io { .. } => HubError::Lock(e),
    })?;
    if paths.data_dir.join(paths::IMPORT_PENDING).try_exists()? {
        return Err(std::io::Error::other("YAAC import incomplete: resume hird import-yaac with the same export").into());
    }
    // Under the lock: a hub that moved away never starts here again by itself.
    match paths::moved_tombstone(&paths) {
        Ok(Some(moved)) => return Err(HubError::Moved(moved)),
        Ok(None) => {}
        Err(source) => return Err(HubError::Tombstone { path: paths.moved_file().display().to_string(), source }),
    }

    if only_if_wanted {
        let login = std::env::current_exe().ok().and_then(|exe| autostart::Autostart::from_env(exe).ok());
        if !autostart::local_hub_wanted(&paths, login.as_ref()).map_err(HubError::LocalHubChoice)? {
            return Err(HubError::LocalHubDisabled);
        }
    }

    if let Some(installer) = &config.host_installer {
        installer.recover_record();
    }

    let settings_file = paths.settings_file();
    let mut settings = match Settings::load(&settings_file)? {
        Some(settings) => settings,
        None => Settings::first_run(config.seed_local_target, config.first_run_always),
    };
    if cfg!(windows) && config.seed_local_target {
        settings.ensure_local_target();
    }
    // A hub moved into this PC's WSL before P429 kept the Windows target's seeded `local`.
    settings.name_windows_target();
    // This hub's own target is named after this machine, never `local` (P441).
    settings.name_own_targets(&config.host_name, config.wsl_distro.as_deref());
    if settings.client_id.is_none() {
        settings.client_id = Some(hird_protocol::ClientId::new(settings::new_id("c")));
    }
    if settings.hub_id.is_none() {
        settings.hub_id = Some(settings::new_id("h"));
    }
    settings.save(&settings_file)?;

    let mut cache = cache::Cache::open(&paths.cache_file())?;
    let mut drafts = drafts::DraftStore::open(&paths.drafts_file())?;
    let relay = relay::RelayQueue::open(&paths.relay_file())?;
    let retention = match paths.retention_file().try_exists() {
        Ok(false) => None,
        Ok(true) => Some(retention_journal::RetentionJournal::open(&paths.retention_file()).map_err(|error| error.to_string())),
        Err(error) => Some(Err(error.to_string())),
    };
    let recovered = match &retention {
        None => Ok((Vec::new(), None, Vec::new())),
        Some(Ok(journal)) => (|| {
            Ok((
                journal.interrupted()?,
                journal.latest_report()?,
                journal.recover_viewers(core::now_ms())?,
            ))
        })()
        .map_err(|error: retention_journal::Error| error.to_string()),
        Some(Err(error)) => Err(error.clone()),
    };
    let (interrupted, latest_family_retention, retention_viewers, retention_problem) =
        match recovered {
            Ok((operations, report, viewers)) => (operations, report, viewers, None),
            Err(error) => {
                eprintln!("family retention journal could not be checked: {error}");
                (Vec::new(), None, Vec::new(), Some(error))
            }
        };
    // Operations that were in flight when the previous hub stopped have an unknown outcome.
    drafts.mark_all_uncertain()?;
    // Rows of targets that no longer exist (removed while the cache was being written).
    let known: Vec<_> = settings.targets.iter().map(|t| t.id.clone()).collect();
    let loaded = Loaded {
        positions: cache.positions()?.into_iter().filter(|(t, _, _)| known.contains(t)).collect(),
        tokens: cache.sync_tokens()?.into_iter().filter(|(t, _)| known.contains(t)).collect(),
        states: cache.thread_states()?.into_iter().filter(|(t, _, _, _)| known.contains(t)).collect(),
        in_flight: relay.in_flight()?,
        kept: drafts.views()?.into_iter().filter(|v| known.contains(&v.target) && v.keeps()).map(|v| (v.target, v.thread_id)).collect(),
        unseen: drafts.views()?.into_iter().filter(|v| known.contains(&v.target) && v.unseen).map(|v| (v.target, v.thread_id)).collect(),
        watched: drafts.views()?.into_iter().filter(|v| known.contains(&v.target))
            .filter_map(|v| Some((v.target, v.thread_id, v.finish_notice?))).collect(),
        rate_limits: limits::RateLimitBook::from_stored(cache.ui_state(limits::STORE_KEY).ok().flatten()).only(&known),
        interrupted,
        latest_family_retention,
        retention_viewers,
        retention_problem,
    };
    let _ = cache.checkpoint();

    let mut project_icons = project_icons::Store::open(&paths.data_dir.join("project-icons.sqlite")).map_err(HubError::ProjectIcons)?;
    let removed: std::collections::BTreeSet<_> = project_icons.list().bindings.into_iter().map(|b| b.registration.target).filter(|t| !known.contains(t)).collect();
    for target in removed { project_icons.reconcile(&target,&[]).map_err(HubError::ProjectIcons)?; }
    for target in &known { project_icons.restore_target(&mut cache,target).map_err(HubError::ProjectIcons)?; }
    // One name per project (cross-machine-projects): once, over every registration known.
    project_icons.migrate_names().map_err(HubError::ProjectIcons)?;
    cache.set_project_icon_hub_id(settings.hub_id.as_deref())?;
    cache.replace_project_icon_snapshot(project_icons.list())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let reason = runtime.block_on(async move {
        let listener = server::Listener::bind(&paths.socket())?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let worker = worker::Worker::start(worker::Stores { cache, drafts, relay, retention, project_icons, project_listings: Default::default() }, tx.clone())?;
        let core_handles_signals = config.handle_signals;
        let tailnet = config.tailnet.clone();
        let tailscale_port = config.tailscale_port;
        let tailscale_retry = config.tailscale_retry;
        let pool = pool::Pool::start(config.pool_threads, &tx)?;
        let mut core = Core::new(config, settings, worker, pool, tx.clone(), loaded);
        let (writers_tx, mut writers_rx) = mpsc::unbounded_channel();
        let reason = {
            let tailscale = tailnet::run(core.tailscale_switch(), tailnet::Ctx { tailnet, port: tailscale_port, retry: tailscale_retry, core: tx.clone(), writers: writers_tx.clone() });
            tokio::pin!(tailscale);
            let serve = server::serve(&listener, tx.clone(), writers_tx);
            tokio::pin!(serve);
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let handle_signals = core_handles_signals;
            let signals = signals(tx.clone(), handle_signals);
            tokio::pin!(signals);
            let mut serving = true;
            loop {
                tokio::select! {
                    () = &mut serve, if serving => serving = false,
                    () = &mut signals => {}
                    () = &mut tailscale => {}
                    event = rx.recv() => match event {
                        Some(event) => {
                            core.observe_queue_depth(rx.len());
                            core.handle(event);
                        }
                        None => break ExitReason::Signal,
                    },
                    _ = tick.tick() => core.tick(),
                }
                if let Some(reason) = core.exit.clone() {
                    break reason;
                }
            }
        };
        crate::core::log(format!("loop ended: {reason:?}"));
        listener.remove();
        let (worker, clients) = core.finish();
        drop(clients);
        // Drain all clients concurrently, including the final hub/moved or shutdown answer.
        let drain = async {
            while let Ok(writer) = writers_rx.try_recv() {
                let _ = writer.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
        // Give aborted supervisors a moment to drop their streams (killing the children).
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(rx);
        let _ = tokio::task::spawn_blocking(move || worker.finish()).await;
        crate::core::log("worker finished");
        Ok::<_, HubError>(reason)
    })?;
    drop(runtime);
    drop(lock);
    Ok(HubExit { reason })
}

/// Tells the core when SIGINT or SIGTERM arrives. Never resolves.
async fn signals(core: mpsc::UnboundedSender<CoreEvent>, enabled: bool) {
    if !enabled {
        return std::future::pending().await;
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_err() {
            return std::future::pending().await;
        }
    }
    let _ = core.send(CoreEvent::Signal);
    std::future::pending::<()>().await;
}
