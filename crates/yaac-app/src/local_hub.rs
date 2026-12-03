//! The desktop's per-user choice to run a hub here (P435). Operations that can start or stop
//! the hub run on a worker. The hub owns its settings and stores while running.

use std::io;
use std::time::{Duration, Instant};

use serde_json::json;
use yaac_hub::autostart::{Autostart, autostart_installed, install_autostart, local_hub_wanted, remove_autostart, retire_autostart, save_local_hub_choice};
use yaac_hub::client::HubClient;
use yaac_hub::paths::{ensure_private_dir, moved_tombstone};
use yaac_hub::protocol::{StatusResult, names as ext};
use yaac_hub::settings::Settings;
use yaac_hub::{HubLock, HubPaths, LockError};
use yaac_protocol::attach::names;

use crate::attach::{AttachConfig, spawn_hub};

const STEP: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(25);

pub(crate) fn wanted(config: &AttachConfig) -> Result<bool, String> {
    if moved(&config.paths)? {
        return Ok(false);
    }
    local_hub_wanted(&config.paths, config.autostart.as_ref()).map_err(choice_error)
}

/// The installer and login-setting reconciliation use the same choice. A fresh profile
/// has no desired configuration to apply and takes this path without creating files.
pub(crate) fn sync(config: &AttachConfig, start: bool) -> Result<bool, String> {
    let entry = config.autostart.as_ref().ok_or("cannot locate the hub's login entry")?;
    sync_with(&config.paths, entry, start, || start_detached(config))
}

fn sync_with(paths: &HubPaths, entry: &Autostart, start: bool, spawn: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    if !moved(paths)? && !local_hub_wanted(paths, Some(entry)).map_err(choice_error)? && !autostart_installed(entry) {
        return Ok(false);
    }
    let _operation = operation_lock(paths)?;
    if moved(paths)? || !local_hub_wanted(paths, Some(entry)).map_err(choice_error)? {
        retire_autostart(entry).map_err(|e| e.to_string())?;
        return Ok(false);
    }
    let always = settings(paths)?.is_none_or(|s| s.hub.always);
    if always {
        install_autostart(entry).map_err(|e| e.to_string())?;
        if start {
            spawn()?;
        }
    } else {
        remove_autostart(entry).map_err(|e| e.to_string())?;
    }
    Ok(always)
}

/// Enable this PC, including login launch, and wait for its local socket to answer.
pub(crate) fn activate(config: &AttachConfig) -> Result<(), String> {
    enable(config, Some(|| start_detached(config)))
}

pub(crate) fn enable_at_login(config: &AttachConfig) -> Result<(), String> {
    enable(config, None::<fn() -> _>)
}

/// Explicitly opt in via the CLI, optionally leaving launch to login.
fn enable(config: &AttachConfig, spawn: Option<impl FnOnce() -> Result<(), String>>) -> Result<(), String> {
    if config.is_remote() {
        return Err("Only this PC's hub can be enabled here.".into());
    }
    let paths = &config.paths;
    let entry = config.autostart.as_ref().ok_or("cannot locate the hub's login entry")?;
    let _operation = operation_lock(paths)?;
    require_here(paths)?;
    let hub = local_hub(paths)?;
    require_here(paths)?;
    match &hub {
        LocalHub::Stopped { .. } => {
            if let Some(mut value) = settings(paths)? && !value.hub.always {
                value.hub.always = true;
                value.save(&paths.settings_file()).map_err(|e| e.to_string())?;
            }
        }
        LocalHub::Running(client) => {
            hello(client, crate::BUILD)?;
            request(client, ext::SETTINGS_UPDATE, json!({ "always": true }))?;
        }
    }
    save_local_hub_choice(paths, true).map_err(choice_error)?;
    install_autostart(entry).map_err(|e| e.to_string())?;
    let stopped = matches!(hub, LocalHub::Stopped { .. });
    drop(hub);
    if let Some(spawn) = spawn && stopped {
        spawn()?;
        let deadline = Instant::now() + config.start_timeout;
        loop {
            match HubClient::connect(&paths.socket()) {
                Ok(_) => break,
                Err(e) if Instant::now() >= deadline => return Err(format!("the hub did not start: {e}")),
                Err(_) => std::thread::sleep(POLL),
            }
        }
    }
    Ok(())
}

pub(crate) fn retire(paths: &HubPaths, build: &str) -> Result<(), String> {
    retire_with(paths, &login_entry()?, build)
}

fn retire_with(paths: &HubPaths, entry: &Autostart, build: &str) -> Result<(), String> {
    let _operation = operation_lock(paths)?;
    require_here(paths)?;
    match local_hub(paths)? {
        LocalHub::Running(client) => {
            hello(&client, build)?;
            let op = yaac_hub::settings::new_id("retire");
            request(&client, ext::LOCAL_RETIRE, json!({ "opId": op }))?;
            drop(client);
            drop(wait_for_hub_lock(paths)?);
        }
        LocalHub::Stopped { _lock } => {
            require_here(paths)?;
            save_local_hub_choice(paths, false).map_err(choice_error)?;
        }
    }
    // The hub has stopped: its user unit goes too (Linux, P455); its data stays.
    retire_autostart(entry).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalHubUsage {
    pub(crate) tailscale_enabled: bool,
    pub(crate) remote_clients: usize,
}

pub(crate) fn usage(paths: &HubPaths, build: &str) -> Result<LocalHubUsage, String> {
    if let Ok(client) = HubClient::connect(&paths.socket()) {
        hello(&client, build)?;
        let status: StatusResult = serde_json::from_value(request(&client, ext::STATUS, json!({}))?).map_err(|e| e.to_string())?;
        return Ok(LocalHubUsage { tailscale_enabled: status.settings.tailscale_attach, remote_clients: status.remote_clients });
    }
    Ok(LocalHubUsage { tailscale_enabled: settings(paths)?.is_some_and(|s| s.hub.tailscale_attach), remote_clients: 0 })
}

fn login_entry() -> Result<Autostart, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the yaac binary: {e}"))?;
    Autostart::from_env(exe).map_err(|e| e.to_string())
}

fn moved(paths: &HubPaths) -> Result<bool, String> {
    move_record(paths).map(|record| record.is_some())
}

fn move_record(paths: &HubPaths) -> Result<Option<yaac_hub::paths::MovedTombstone>, String> {
    moved_tombstone(paths).map_err(|e| format!("cannot read {}: {e}", paths.moved_file().display()))
}

fn require_here(paths: &HubPaths) -> Result<(), String> {
    if let Some(record) = move_record(paths)? {
        Err(format!("This PC's hub moved to {}. Move it back or use Start the hub here again.", record.host_name))
    } else {
        Ok(())
    }
}

fn choice_error(e: io::Error) -> String {
    format!("could not read or write the local hub choice: {e}")
}

fn settings(paths: &HubPaths) -> Result<Option<Settings>, String> {
    Settings::load(&paths.settings_file()).map_err(|e| e.to_string())
}

fn operation_lock(paths: &HubPaths) -> Result<HubLock, String> {
    ensure_private_dir(&paths.runtime_dir).map_err(|e| e.to_string())?;
    HubLock::acquire(&paths.runtime_dir.join("local-hub.lock")).map_err(|e| match e {
        LockError::Held(_) => "Another local hub operation is in progress.".into(),
        e => e.to_string(),
    })
}

enum LocalHub {
    Running(HubClient),
    Stopped { _lock: HubLock },
}

/// A process can hold the lock before it starts listening, or after it stops listening
/// during shutdown. Wait for either the socket or exclusive ownership of its files.
fn local_hub(paths: &HubPaths) -> Result<LocalHub, String> {
    let deadline = Instant::now() + STEP;
    loop {
        match HubLock::acquire(&paths.lock_file()) {
            Ok(lock) => return Ok(LocalHub::Stopped { _lock: lock }),
            Err(LockError::Held(_)) => {
                if let Ok(client) = HubClient::connect(&paths.socket()) {
                    return Ok(LocalHub::Running(client));
                }
            }
            Err(e) => return Err(e.to_string()),
        }
        if Instant::now() >= deadline {
            return Err("This PC's hub holds its lock but is not accepting connections.".into());
        }
        std::thread::sleep(POLL);
    }
}

pub(crate) fn wait_for_hub_lock(paths: &HubPaths) -> Result<HubLock, String> {
    let deadline = Instant::now() + STEP;
    loop {
        match HubLock::acquire(&paths.lock_file()) {
            Ok(lock) => return Ok(lock),
            Err(LockError::Held(_)) if Instant::now() < deadline => std::thread::sleep(POLL),
            Err(LockError::Held(_)) => return Err("the hub did not exit".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn hello(client: &HubClient, build: &str) -> Result<(), String> {
    request(client, names::HELLO, json!({ "build": build })).map(|_| ())
}

fn request(client: &HubClient, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    client.request_blocking(method, params, STEP).map_err(|e| e.message)
}

/// Linux: starts this PC's hub as its `systemd --user` unit (P455). Installs the unit first,
/// migrating an XDG login entry to it (enabled at login, like the entry was). `bin/yaac` becomes
/// this build when there is none, or when it is an older build and no update of it is waiting
/// to be checked; a hub that updated itself past this window is kept (the window then updates
/// itself, docs/17-updates.md rule 3).
#[cfg(target_os = "linux")]
pub(crate) fn start_service(config: &AttachConfig, entry: &Autostart, service: &yaac_hub::hub_service::LocalService) -> Result<(), String> {
    let migrate = yaac_hub::autostart::xdg_entry_installed(entry);
    let pending = yaac_hub::hub_service::record_pending(&config.paths.data_dir);
    let replace = !pending && replaces_hub_binary(&service.bin().join(yaac_hub::service_update::CURRENT), crate::BUILD);
    service.place_binary(&config.exe, replace)?;
    service.install(&config.exe, migrate.then_some(true))?;
    if migrate {
        yaac_hub::autostart::remove_xdg_entry(entry).map_err(|e| e.to_string())?;
    }
    service.start()
}

/// The hub binary at `hub` should become `own`: it is missing, unreadable, or not newer.
#[cfg(target_os = "linux")]
fn replaces_hub_binary(hub: &std::path::Path, own: &str) -> bool {
    if !hub.is_file() {
        return true;
    }
    let Ok(out) = std::process::Command::new(hub).arg("--version").stdin(std::process::Stdio::null()).output() else { return true };
    let text = String::from_utf8_lossy(&out.stdout);
    match text.trim().strip_prefix("yaac ") {
        Some(theirs) if theirs == own => false,
        Some(theirs) => !yaac_core::update::offers_host_update(theirs, Some(own)),
        None => true,
    }
}

fn start_detached(config: &AttachConfig) -> Result<(), String> {
    spawn_hub(config).map_err(|e| format!("could not start the hub: {e}"))
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use std::cell::Cell;
    use yaac_hub::autostart::local_hub_choice;

    fn profile() -> (tempfile::TempDir, AttachConfig) {
        let root = tempfile::tempdir().unwrap();
        let paths = HubPaths::under(root.path());
        #[cfg(windows)]
        let login: std::path::PathBuf = format!(r"Software\YAAC-test-{}", root.path().file_name().unwrap().to_string_lossy()).into();
        #[cfg(not(windows))]
        let login = root.path().join("autostart");
        let exe = std::env::current_exe().unwrap();
        let autostart = Some(Autostart::new(login, &exe));
        (root, AttachConfig { paths, exe, autostart, start_timeout: STEP, remote: None, bridge: None, expected_hub_id: None })
    }

    #[test]
    fn fresh_install_does_nothing_even_with_start() {
        let (root, config) = profile();
        let entry = config.autostart.as_ref().unwrap();
        assert!(!sync_with(&config.paths, entry, true, || panic!("fresh install started a hub")).unwrap());
        assert!(!autostart_installed(entry));
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn sync_preserves_legacy_local_hubs_and_their_login_setting() {
        let (_root, config) = profile();
        let paths = &config.paths;
        let entry = config.autostart.as_ref().unwrap();
        let launches = Cell::new(0);
        let spawn = || {
            launches.set(launches.get() + 1);
            Ok(())
        };
        install_autostart(entry).unwrap();
        assert!(wanted(&config).unwrap());
        let mut separate_profile = config.clone();
        separate_profile.autostart = None;
        assert!(!wanted(&separate_profile).unwrap(), "a profile without a configured login entry does not adopt it");
        assert!(sync_with(paths, entry, true, spawn).unwrap());
        assert_eq!(launches.get(), 1);
        remove_autostart(entry).unwrap();

        ensure_private_dir(&paths.config_dir).unwrap();
        let mut settings = Settings::first_run(false, true);
        settings.save(&paths.settings_file()).unwrap();
        assert!(local_hub_wanted(paths, Some(entry)).unwrap());
        assert!(sync_with(paths, entry, false, spawn).unwrap());
        assert_eq!(launches.get(), 1);
        assert!(sync_with(paths, entry, true, spawn).unwrap());
        assert_eq!(launches.get(), 2);

        settings.hub.always = false;
        settings.save(&paths.settings_file()).unwrap();
        assert!(local_hub_wanted(paths, Some(entry)).unwrap());
        assert!(!sync_with(paths, entry, true, spawn).unwrap());
        assert!(!autostart_installed(entry));
        assert_eq!(launches.get(), 2);
    }

    type HubThread = std::thread::JoinHandle<Result<yaac_hub::HubExit, yaac_hub::HubError>>;

    struct TestHub {
        socket: std::path::PathBuf,
        thread: Option<HubThread>,
    }

    impl TestHub {
        fn join(mut self) -> std::thread::Result<Result<yaac_hub::HubExit, yaac_hub::HubError>> {
            self.thread.take().unwrap().join()
        }
    }

    impl Drop for TestHub {
        fn drop(&mut self) {
            let Some(thread) = self.thread.take() else { return };
            let deadline = Instant::now() + Duration::from_secs(8);
            while !thread.is_finished() && Instant::now() < deadline {
                if let Ok(client) = HubClient::connect(&self.socket) {
                    let timeout = Duration::from_millis(300);
                    let _ = client.request_blocking("hub/hello", json!({"build": crate::BUILD}), timeout);
                    let _ = client.request_blocking("hub/shutdown", json!({}), timeout);
                }
                std::thread::sleep(POLL);
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }

    #[test]
    fn retire_stops_a_real_hub_and_keeps_its_data_then_enable_starts_it_again() {
        let (_root, config) = profile();
        let paths = &config.paths;
        let entry = config.autostart.as_ref().unwrap();
        ensure_private_dir(&paths.config_dir).unwrap();
        Settings::first_run(false, false).save(&paths.settings_file()).unwrap();
        let launch = || {
            let connector = yaac_hub::DefaultConnectors {
                local: yaac_transport::LocalConfig::from_lookup(std::path::Path::new("."), |_| None),
                wsl: yaac_hub::WslDefaults::default(),
            };
            let mut hub = yaac_hub::HubConfig::new(crate::BUILD, paths.clone(), std::sync::Arc::new(connector));
            hub.seed_local_target = false;
            hub.handle_signals = false;
            // A failed assertion drops the attach clients. Let this test profile's hub
            // exit promptly even when the retirement path was not reached.
            hub.idle_exit = Some(Duration::from_secs(8));
            TestHub {
                socket: paths.socket(),
                thread: Some(std::thread::spawn(move || yaac_hub::run_wanted_hub(hub))),
            }
        };
        let start = || {
            let mut thread = None;
            enable(&config, Some(|| {
                thread = Some(launch());
                Ok(())
            })).unwrap();
            thread.unwrap()
        };

        let hub = start();
        let settings_before = std::fs::read(paths.settings_file()).unwrap();
        assert!(autostart_installed(entry));
        assert_eq!(usage(paths, crate::BUILD).unwrap().remote_clients, 0);
        assert!(!usage(paths, crate::BUILD).unwrap().tailscale_enabled);
        retire_with(paths, entry, crate::BUILD).unwrap();
        assert_eq!(hub.join().unwrap().unwrap().reason, yaac_hub::ExitReason::Shutdown);
        assert!(HubClient::connect(&paths.socket()).is_err());
        assert_eq!(local_hub_choice(paths).unwrap(), Some(false));
        assert!(!wanted(&config).unwrap());
        assert!(!autostart_installed(entry));
        assert_eq!(std::fs::read(paths.settings_file()).unwrap(), settings_before);
        for store in [paths.cache_file(), paths.drafts_file(), paths.relay_file()] {
            assert!(store.is_file());
        }
        assert!(!sync_with(paths, entry, true, || panic!("installer started a retired hub")).unwrap());
        assert!(matches!(launch().join().unwrap(), Err(yaac_hub::HubError::LocalHubDisabled)));

        let hub = start();
        assert!(HubClient::connect(&paths.socket()).is_ok());
        assert!(wanted(&config).unwrap());
        assert!(autostart_installed(entry));
        assert_eq!(std::fs::read(paths.settings_file()).unwrap(), settings_before);
        retire_with(paths, entry, crate::BUILD).unwrap();
        assert_eq!(hub.join().unwrap().unwrap().reason, yaac_hub::ExitReason::Shutdown);
    }

    #[test]
    fn a_move_record_prevents_retirement_and_automatic_startup() {
        let (_root, config) = profile();
        let paths = &config.paths;
        let entry = config.autostart.as_ref().unwrap();
        ensure_private_dir(&paths.data_dir).unwrap();
        save_local_hub_choice(paths, true).unwrap();
        install_autostart(entry).unwrap();
        yaac_hub::paths::write_moved_tombstone(paths, &yaac_hub::paths::MovedTombstone {
            hub_id: "test-hub".into(),
            host_name: "Ubuntu (WSL)".into(),
            address: String::new(),
            at_ms: 0,
            wsl_distro: Some("Ubuntu".into()),
            via: None,
        }).unwrap();
        let reason = retire_with(paths, entry, crate::BUILD).unwrap_err();
        assert!(reason.contains("moved to Ubuntu (WSL)"), "{reason}");
        assert_eq!(local_hub_choice(paths).unwrap(), Some(true));
        assert!(paths.moved_file().is_file());
        assert!(autostart_installed(entry));
        assert!(!sync_with(paths, entry, true, || panic!("installer started a moved hub")).unwrap());
        assert!(!autostart_installed(entry));
    }
}
