//! The commands the Windows installer runs (docs/install.md), usable by hand on any platform:
//!
//! ```text
//! hird quit [--wait-for <exe>]   close the window, stop the hub, wait for both to exit
//! hird autostart on|off|status   manage the local hub's login entry
//! hird autostart sync [--start]  apply the wanted hub's login setting and optionally start it
//! hird remove-data               delete HIRD's own host-side folders (settings, cache, keys)
//! hird wsl-hub install|remove    the system service of a hub that moved into this PC's WSL
//!                                (crate::wsl_service)
//! hird local-daemon              this computer's local hirdd bridge on standard streams, for a
//!                                hub in this PC's WSL (hird_hub::interop)
//! hird hub-info                  this computer's hub as JSON: build, its directories, whether
//!                                it runs, whether it moved (hirdd's hubHost on Windows reads it)
//! hird hub-bridge                standard streams to the hub's local socket: how the PC's
//!                                window reaches a hub that moved into WSL or onto an SSH machine
//! ```
//!
//! Every path comes from the same environment the window and the hub read
//! ([`HubPaths::from_env`], [`Autostart::from_env`]), so a test profile (`HIRD_CONFIG_DIR`,
//! `HIRD_DATA_DIR`, `HIRD_RUNTIME_DIR`, `HIRD_AUTOSTART_KEY`) is used throughout and the
//! user's real one is never touched. Nothing here reaches a target: stopping the hub is the
//! ordinary `hub/shutdown` (its stores checkpointed; turns keep running on the targets, whose
//! `hirdd` journals everything, invariant #8).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::json;
use hird_hub::HubPaths;
use hird_hub::autostart::{autostart_installed, remove_autostart};
use hird_hub::client::HubClient;
use hird_protocol::attach::names;

use crate::{attach::AttachConfig, local_hub};

/// How long each step may take.
const STEP: Duration = Duration::from_secs(20);

/// Runs `hird <command> …` if `args` names one of these commands.
pub fn dispatch(args: &[String], build: &str) -> Option<ExitCode> {
    let rest = args.get(1..).unwrap_or_default();
    let code = match args.first().map(String::as_str)? {
        "migration-version" if rest.is_empty() => { println!("{build}"); ExitCode::SUCCESS }
        #[cfg(target_os = "linux")]
        "migration-system-units" if rest.is_empty() => match crate::yaac_import::system_units() {
            Ok(v) => { println!("{v}"); ExitCode::SUCCESS }, Err(e) => {eprintln!("{e}"); ExitCode::FAILURE}
        },
        #[cfg(windows)]
        "migration-runtime" => match rest {
            [archive] => match crate::yaac_import::install_windows_runtime(Path::new(archive)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => { eprintln!("hird migration-runtime: {e}"); ExitCode::FAILURE }
            },
            _ => ExitCode::from(2),
        },
        "migration-service" => match rest {
            [action, mode, enabled] if matches!(action.as_str(),"check"|"start"|"remove") && matches!(enabled.as_str(),"on"|"off") =>
                match crate::yaac_import::service(action, mode, enabled == "on") {
                    Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
                },
            _ => ExitCode::from(2),
        },
        "restore-yaac" if rest.is_empty() => {
            match AttachConfig::from_env().and_then(|config| crate::yaac_restore::restore_local(&config)) {
                Ok(()) => { println!("Copied the YAAC profile to HIRD."); ExitCode::SUCCESS }
                Err(e) => { eprintln!("hird restore-yaac: {e}"); ExitCode::FAILURE }
            }
        },
        "import-yaac" => match rest {
            [dir] => match paths().and_then(|paths| crate::yaac_import::import(&paths, Path::new(dir)).map_err(|e| {
                eprintln!("hird import-yaac: {e}"); ExitCode::FAILURE
            })) { Ok(()) => ExitCode::SUCCESS, Err(code) => code },
            _ => { eprintln!("usage: hird import-yaac <export/hub>"); ExitCode::from(2) }
        },
        "migration-health" | "migration-commit" => {
            let result = HubPaths::from_env().map_err(|e| e.to_string()).and_then(|paths| {
                let client = HubClient::connect(&paths.socket()).map_err(|e| e.to_string())?;
                let hello = client.request_blocking(names::HELLO, json!({"build": build}), STEP).map_err(|e| e.message)?;
                if args[0] == "migration-commit" {
                    let [expected] = rest else {return Err("supply the original hub ID".into());};
                    if hello["hubId"].as_str() != Some(expected) {return Err("different HIRD hub".into());}
                    return client.request_blocking("hub/migration/commit",json!({"hubId":expected}),STEP).map_err(|e|e.message);
                }
                Ok(hello)
            });
            match result { Ok(hello) => { println!("{hello}"); ExitCode::SUCCESS }, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE } }
        }
        "quit" => quit(rest, build),
        "autostart" => autostart(rest),
        #[cfg(target_os = "linux")]
        "hub-service-migrate" if rest.is_empty() => match crate::hubmode::migrate_user_service() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("hird: {e}");
                ExitCode::FAILURE
            }
        },
        hird_hub::transfer::WSL_HUB_COMMAND => crate::wsl_service::run(rest),
        hird_hub::interop::LOCAL_DAEMON_COMMAND => local_daemon(rest),
        "hub-info" => hub_info(rest, build),
        #[cfg(windows)]
        "setup-maintenance" => setup_maintenance(rest, build),
        hird_hub::interop::HUB_BRIDGE_COMMAND => hub_bridge(rest),
        #[cfg(feature = "desktop")]
        "remove-data" => remove_data(),
        _ => return None,
    };
    Some(code)
}

fn paths() -> Result<HubPaths, ExitCode> {
    HubPaths::from_env().map_err(|e| {
        eprintln!("hird: {e}");
        ExitCode::FAILURE
    })
}

fn quit(args: &[String], build: &str) -> ExitCode {
    let wait_for = match args {
        [] => None,
        [flag, exe] if flag == "--wait-for" => Some(PathBuf::from(exe)),
        _ => {
            eprintln!("usage: hird quit [--wait-for <exe>]");
            return ExitCode::from(2);
        }
    };
    let paths = match paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    let mut ok = true;
    // The window first: it could otherwise start a hub again.
    #[cfg(windows)]
    if let Err(e) = quit_window(&paths) {
        eprintln!("hird quit: {e}");
        ok = false;
    }
    if let Err(e) = stop_hub(&paths, build) {
        eprintln!("hird quit: {e}");
        ok = false;
    }
    // A hub that moved into this PC's WSL runs as a service there and is left alone; only a
    // keeper of an earlier build (P414) is stopped, with its hub.
    if let Err(e) = crate::wsl_service::stop_legacy_keeper(&paths) {
        eprintln!("hird quit: {e}");
        ok = false;
    }
    if let Some(exe) = wait_for
        && !wait_until_replaceable(&exe, STEP)
    {
        eprintln!("hird quit: {} is still in use", exe.display());
        ok = false;
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Signals the window's quit event and waits for its single-instance event to disappear (the
/// window process has ended). No window: nothing to do.
#[cfg(windows)]
fn quit_window(paths: &HubPaths) -> Result<(), String> {
    let name = crate::tray::instance_name(paths);
    match hird_winsys::signal_named_event(&format!("{name}-quit")) {
        Ok(false) => return Ok(()),
        Ok(true) => {}
        Err(e) => return Err(format!("cannot ask the window to close: {e}")),
    }
    let deadline = Instant::now() + STEP;
    while hird_winsys::named_event_exists(&name) {
        if Instant::now() >= deadline {
            return Err("the window did not close".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// `hub/shutdown` to the running hub, then waits for it to release its lock. No hub: nothing
/// to do.
fn stop_hub(paths: &HubPaths, build: &str) -> Result<(), String> {
    let Ok(client) = HubClient::connect(&paths.socket()) else { return Ok(()) };
    // The same build, or an older hub, accepts `hub/shutdown` after the hello; a newer hub
    // refuses it (an older build never replaces a newer hub, N14), which is reported. The
    // installer runs this with the installed executable, the hub's own build.
    let _ = client.request_blocking(names::HELLO, json!({ "build": build }), STEP);
    client.request_blocking(names::SHUTDOWN, json!({}), STEP).map_err(|e| format!("the hub refused to stop: {}", e.message))?;
    local_hub::wait_for_hub_lock(paths).map(drop)
}

/// Waits until `exe` can be opened for writing (no running process maps it any more). A
/// missing file is replaceable.
fn wait_until_replaceable(exe: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match std::fs::OpenOptions::new().write(true).open(exe) {
            Ok(_) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) if Instant::now() >= deadline => return false,
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn autostart(args: &[String]) -> ExitCode {
    let usage = || {
        eprintln!("usage: hird autostart on|off|status | hird autostart sync [--start]");
        ExitCode::from(2)
    };
    let (cmd, start) = match args {
        [cmd] => (cmd.as_str(), false),
        [cmd, flag] if cmd == "sync" && flag == "--start" => (cmd.as_str(), true),
        _ => return usage(),
    };
    if !matches!(cmd, "on" | "off" | "status" | "sync") {
        return usage();
    }
    let result = AttachConfig::from_env().and_then(|config| {
        #[cfg(target_os = "linux")]
        if cmd == "sync" {
            crate::hubmode::migrate_user_service()?;
        }
        let entry = config.autostart.as_ref().ok_or("cannot locate the hub's login entry")?;
        match cmd {
            "on" => local_hub::enable_at_login(&config).map(|()| true),
            "off" => remove_autostart(entry).map(|()| false).map_err(|e| e.to_string()),
            "status" => Ok(autostart_installed(entry)),
            "sync" => local_hub::sync(&config, start),
            _ => unreachable!(),
        }
    });
    match result {
        Ok(on) => {
            println!("{}", if on { "on" } else { "off" });
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hird autostart: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `hird local-daemon`: this computer's local `hirdd connect` bridge on this process's
/// standard streams, started as the hub here would start it. A hub that moved into this PC's
/// WSL reaches the PC's Windows target this way, through interop.
fn local_daemon(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("usage: hird local-daemon");
        return ExitCode::from(2);
    }
    let paths = match paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    // Held while this process runs: the window's updater waits for every one of this install to
    // be gone before its installer replaces hird.exe (P423).
    #[cfg(windows)]
    let _running = std::env::current_exe().ok().and_then(|exe| hird_winsys::listen_named_event(&hird_hub::interop::local_daemon_event(&exe)).ok());
    let release = || {
        #[cfg(windows)]
        return hird_winsys::named_event_exists(hird_hub::interop::SETUP_BRIDGE_RELEASE);
        #[cfg(not(windows))]
        false
    };
    match hird_hub::interop::serve_local_daemon(hird_hub::config::local_config(&paths), release) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hird local-daemon: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Executed by the per-user installer from its temporary directory.
#[cfg(windows)]
fn setup_maintenance(args: &[String], build: &str) -> ExitCode {
    let Ok(paths) = paths() else { return ExitCode::FAILURE };
    let hub = crate::wsl_update::WslHub::of_this_pc(&paths);
    let result: Result<(), String> = match args {
        [action, op, status] if action == "native-update" => {
            use crate::windows_update_record::{Outcome, Record, Step};
            let dir = paths.data_dir.join("hub-updates");
            match (Record::read(&dir), status.as_str()) {
                (Some(mut record), "done" | "failed") if record.op.as_str() == op && record.build == build => {
                    let (outcome, message) = if status == "done" {
                        (Outcome::Done, None)
                    } else {
                        (Outcome::Failed, Some(format!("Windows Setup ended before completion. See {}.", dir.join("install.log").display())))
                    };
                    record.set(&dir, Step::Windows, outcome, message)
                }
                _ => Err("the update record does not match this Setup run".into()),
            }
        }
        [action, output] if action == "distro" => std::fs::write(output, hub.as_ref().map_or("", |h| h.distro.as_str())).map_err(|e| e.to_string()),
        [action] if action == "remove-wsl" => match hub {
            Some(hub) => crate::wsl_service::remove(&hub.distro),
            None => Ok(()),
        },
        [action, exe] if action == "release" => {
            use crate::wsl_update::{DAEMONS_WAIT, SystemWsl, stop_for_update};
            let exe = std::path::Path::new(exe);
            let event = hird_hub::interop::local_daemon_event(exe);
            let until = Instant::now() + Duration::from_secs(3);
            while hird_winsys::named_event_exists(&event) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
            }
            // An installed bridge from before the release gate needs the P423 service stop.
            if hird_winsys::named_event_exists(&event) && let Some(hub) = hub {
                let ops = SystemWsl::for_install(&paths, None, Some(exe.to_owned()));
                if let Err(e) = stop_for_update(&hub, build, &paths.data_dir, &ops, DAEMONS_WAIT) {
                    eprintln!("hird setup-maintenance: {e}");
                    return ExitCode::FAILURE;
                }
                return ExitCode::from(3);
            }
            wait_until_replaceable(exe, STEP).then_some(()).ok_or_else(|| format!("{} is still in use", exe.display()))
        }
        [action] if action == "restore-wsl" => match hub {
            Some(hub) => crate::wsl_update::resume_after_setup(&paths, &hub),
            None => Ok(()),
        },
        _ => Err("invalid Setup maintenance command".into()),
    };
    if let Err(e) = result {
        eprintln!("hird setup-maintenance: {e}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn remove_data() -> ExitCode {
    let paths = match paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    if HubClient::connect(&paths.socket()).is_ok() {
        eprintln!("hird remove-data: the hub is running; run `hird quit` first");
        return ExitCode::FAILURE;
    }
    let mut ok = true;
    let separate_runtime = !paths.runtime_dir.starts_with(&paths.data_dir);
    let mut dirs = vec![paths.config_dir, paths.data_dir];
    if separate_runtime {
        dirs.push(paths.runtime_dir);
    }
    for dir in dirs {
        match removable(&dir) {
            Ok(false) => {}
            Ok(true) => match std::fs::remove_dir_all(&dir) {
                Ok(()) => println!("removed {}", dir.display()),
                Err(e) => {
                    eprintln!("hird remove-data: {}: {e}", dir.display());
                    ok = false;
                }
            },
            Err(why) => {
                eprintln!("hird remove-data: left {} alone: {why}", dir.display());
                ok = false;
            }
        }
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Whether `dir` is HIRD's own folder and may be deleted whole: `Ok(false)` when it does not
/// exist; an error when it does not look like HIRD's (a variable pointing somewhere else).
fn removable(dir: &Path) -> Result<bool, String> {
    if !dir.exists() {
        return Ok(false);
    }
    if !dir.is_dir() {
        return Err("not a directory".into());
    }
    if dir.components().count() < 3 {
        return Err("too close to the root of the file system".into());
    }
    let named_hird = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("hird"));
    let has_ours = ["hub.json", "local-hub.json", "display.json", "cache.sqlite", "drafts.sqlite", "relay.sqlite", "hub.lock"].iter().any(|f| dir.join(f).exists());
    if named_hird || has_ours { Ok(true) } else { Err("it holds none of HIRD's files".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hirds_own_folders_are_removable() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(removable(&t.path().join("missing")), Ok(false));
        let other = t.path().join("documents");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("notes.txt"), "x").unwrap();
        assert!(removable(&other).is_err(), "a folder without HIRD's files is left alone");
        std::fs::write(other.join("hub.json"), "{}").unwrap();
        assert_eq!(removable(&other), Ok(true));
        let named = t.path().join("hird");
        std::fs::create_dir(&named).unwrap();
        assert_eq!(removable(&named), Ok(true));
        assert!(removable(Path::new("/")).is_err());
    }

    #[test]
    fn a_free_file_is_replaceable_and_a_missing_one_too() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("hird.exe");
        assert!(wait_until_replaceable(&f, Duration::ZERO));
        std::fs::write(&f, "x").unwrap();
        assert!(wait_until_replaceable(&f, Duration::ZERO));
    }

    /// `hird quit` against a stand-in window: it holds the single-instance event and listens on
    /// the quit event as the real one does, and lets go of both when asked.
    #[cfg(windows)]
    #[test]
    fn quit_closes_a_listening_window_and_waits_for_it() {
        let t = tempfile::tempdir().unwrap();
        let paths = HubPaths::under(t.path());
        let name = crate::tray::instance_name(&paths);
        assert!(!hird_winsys::named_event_exists(&name));
        assert!(quit_window(&paths).is_ok(), "no window: nothing to do");
        let hird_winsys::InstanceClaim::First(instance) = hird_winsys::claim_window_instance(&name).unwrap() else { panic!("claimed") };
        let quit = hird_winsys::listen_named_event(&format!("{name}-quit")).unwrap();
        let window = std::thread::spawn(move || {
            assert!(quit.wait());
            std::thread::sleep(Duration::from_millis(200));
            drop((instance, quit));
        });
        assert!(hird_winsys::named_event_exists(&name));
        quit_window(&paths).unwrap();
        assert!(!hird_winsys::named_event_exists(&name), "quit returns once the window has let go");
        window.join().unwrap();
    }
}

/// `hird hub-info`: one line of JSON about this computer's hub, for `hirdd` (`hubHost` on
/// Windows places a moved hub's files where this hub reads them, and starts it as this hub):
/// `{build, configDir, dataDir, runtimeDir, running, moved}`.
fn hub_info(args: &[String], build: &str) -> ExitCode {
    if !args.is_empty() {
        eprintln!("usage: hird hub-info");
        return ExitCode::from(2);
    }
    let paths = match paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    println!("{}", hub_info_json(&paths, build, HubClient::connect(&paths.socket()).is_ok()));
    ExitCode::SUCCESS
}

fn hub_info_json(paths: &HubPaths, build: &str, running: bool) -> serde_json::Value {
    json!({
        "build": build,
        "configDir": paths.config_dir,
        "dataDir": paths.data_dir,
        "runtimeDir": paths.runtime_dir,
        "running": running,
        "moved": paths.moved_file().is_file(),
    })
}

/// `hird hub-bridge`: this process's standard streams to the hub's local socket, byte for byte
/// (run by the PC's window through `wsl.exe` or `ssh`, docs/15-hub-transfer.md#the-pcs-window).
fn hub_bridge(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("usage: hird hub-bridge");
        return ExitCode::from(2);
    }
    let paths = match paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    match hird_hub::interop::serve_hub_bridge(&paths.socket(), hird_hub::interop::BRIDGE_WAIT) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hird hub-bridge: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod info_tests {
    use super::*;

    #[test]
    fn hub_info_names_the_hubs_directories() {
        let dir = tempfile::tempdir().unwrap();
        let paths = HubPaths::under(dir.path());
        let v = hub_info_json(&paths, "0.1.0+1059", false);
        assert_eq!(v["build"], "0.1.0+1059");
        assert_eq!(v["dataDir"], json!(paths.data_dir));
        assert_eq!(v["configDir"], json!(paths.config_dir));
        assert_eq!(v["running"], false);
        assert_eq!(v["moved"], false);
    }
}
