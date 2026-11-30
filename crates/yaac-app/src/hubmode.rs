//! `yaac hub`: the headless hub. Nothing here touches a window, the GPU, or fonts — the part
//! that stays running is the small part (docs/02-architecture.md#footprint-budget).
//!
//! `yaac hub --reclaim`: **Start the hub here again** after the hub moved to another machine
//! (docs/15-hub-transfer.md): deletes the tombstone (`<data>/moved.json`), then runs the hub.
//! A hub with a tombstone does not start otherwise ([`HubError::Moved`], checked under the
//! hub's lock).

use std::process::ExitCode;

use yaac_hub::{HubConfig, HubError, run_hub, run_wanted_hub};

use crate::{attach::AttachConfig, local_hub};

/// Run the hub until it exits (idle with nothing attached and `always` off, `hub/shutdown`, a
/// signal, or a move to another machine). `args`: after `hub`.
pub fn run(build: &str, args: &[String]) -> ExitCode {
    let (reclaim, only_if_wanted) = match args {
        [] => (false, false),
        [flag] if flag == "--reclaim" => (true, false),
        [flag] if flag == "--if-wanted" => (false, true),
        [flag] if flag == "--activate" || flag == "--retire" => {
            let result = AttachConfig::from_env().and_then(|config| {
                if flag == "--activate" {
                    local_hub::activate(&config)
                } else {
                    local_hub::retire(&config.paths, build)
                }
            });
            return match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("yaac hub: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {
            eprintln!("usage: yaac hub [--activate|--retire|--reclaim]");
            return ExitCode::from(2);
        }
    };
    #[cfg_attr(not(any(target_os = "linux", all(windows, feature = "desktop"))), allow(unused_mut))]
    let mut config = match HubConfig::from_env(build) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("yaac hub: {e}");
            return ExitCode::FAILURE;
        }
    };
    if reclaim {
        match yaac_hub::paths::remove_moved_tombstone(&config.paths) {
            Ok(true) => eprintln!("yaac hub: starting the hub here again"),
            Ok(false) => {}
            Err(e) => {
                eprintln!("yaac hub: cannot remove {}: {e}", config.paths.moved_file().display());
                return ExitCode::FAILURE;
            }
        }
    }
    #[cfg(target_os = "linux")]
    if std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|groups| {
        groups.lines().any(|line| line.contains(":/user.slice/") && line.ends_with("/yaac-hub.service"))
    }) && let Err(e) = migrate_user_service() {
        eprintln!("yaac hub: {e}");
    }
    // A phone can update a Windows install, including when this PC's hub serves from WSL.
    #[cfg(all(windows, feature = "desktop"))]
    {
        let dir = config.paths.data_dir.join("updates");
        config.host_installer = Some(std::sync::Arc::new(crate::updater::HubInstaller::new(crate::updater::Config::github(dir))));
    }
    #[cfg(target_os = "linux")]
    let wsl_installer = crate::wsl_host_update::WslHostInstaller::detect(&config.paths).map(std::sync::Arc::new);
    #[cfg(target_os = "linux")]
    if let Some(installer) = &wsl_installer {
        config.host_installer = Some(installer.clone());
    }
    // A hub moved to Linux or WSL uses the headless binary and must be able to move again.
    let dir = config.paths.data_dir.join("updates");
    config.transfer_host = Some(std::sync::Arc::new(crate::updater::HubTransfer::new(crate::updater::Config::github(dir))));
    let result = if only_if_wanted { run_wanted_hub(config) } else { run_hub(config) };
    match result {
        #[cfg(target_os = "linux")]
        Ok(exit) if exit.reason == yaac_hub::ExitReason::HostUpdated => {
            if let Some(installer) = &wsl_installer {
                if let Err(e) = installer.relaunch_window() {
                    eprintln!("yaac hub: could not relaunch YAAC for Windows: {e}");
                }
            }
            // The existing P416 unit restarts on failure. A clean shutdown still stays stopped.
            ExitCode::from(75)
        }
        Ok(_) | Err(HubError::LocalHubDisabled) => ExitCode::SUCCESS,
        Err(HubError::AlreadyRunning(e)) => {
            eprintln!("yaac hub: another hub is already running ({e})");
            ExitCode::SUCCESS
        }
        Err(e @ HubError::Moved(_)) => {
            eprintln!("yaac hub: {e}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("yaac hub: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Upgrade the installed Linux user unit without stopping it. The XDG login launcher
/// is separate. Ordinary desktop installs need no running systemd user manager.
#[cfg(target_os = "linux")]
pub(crate) fn migrate_user_service() -> Result<(), String> {
    use std::path::PathBuf;
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("cannot locate the systemd user unit directory")?;
    let dir = config.join("systemd/user");
    let unit = dir.join(yaac_hub::transfer::SERVICE_UNIT);
    if !unit.try_exists().map_err(|e| format!("cannot check {}: {e}", unit.display()))? {
        return Ok(());
    }
    let output = std::process::Command::new("sh")
        .args(["-c", &yaac_hub::transfer::migrate_service_script(), "sh"])
        .arg(dir)
        .arg("--user")
        .output()
        .map_err(|e| format!("cannot migrate {}: {e}", unit.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("cannot migrate {}: {}", unit.display(), stderr.trim()));
    }
    Ok(())
}
