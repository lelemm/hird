//! `hird hub`: the headless hub. Nothing here touches a window, the GPU, or fonts — the part
//! that stays running is the small part (docs/02-architecture.md#footprint-budget).
//!
//! `hird hub --reclaim`: **Start the hub here again** after the hub moved to another machine
//! (docs/15-hub-transfer.md): deletes the tombstone (`<data>/moved.json`), then runs the hub.
//! A hub with a tombstone does not start otherwise ([`HubError::Moved`], checked under the
//! hub's lock).

use std::process::ExitCode;

use hird_hub::{HubConfig, HubError, run_hub, run_wanted_hub};

use crate::{attach::AttachConfig, local_hub};

/// Use the ordinary attach connection. This command never starts a hub.
fn print_load(build: &str) -> Result<(), Box<dyn std::error::Error>> {
    use std::time::Duration;
    use serde_json::{Value, json};
    use hird_protocol::attach::{self, ConnectionStatus, HelloResult};

    let timeout = Duration::from_secs(3);
    let paths = hird_hub::HubPaths::from_env()?;
    let client = hird_hub::client::HubClient::connect(&paths.socket())?;
    let hello: HelloResult = serde_json::from_value(
        client.request_blocking(attach::names::HELLO, json!({ "build": build }), timeout)
            .map_err(|error| error.message)?
    )?;
    client.request_blocking(hird_hub::protocol::names::STATUS, json!({}), timeout)
        .map_err(|error| error.message)?;
    let mut daemons = Vec::new();
    for target in hello.targets.iter().filter(|target| target.state.status == ConnectionStatus::Connected) {
        let outcome = client.request_blocking(attach::names::REQUEST, json!({
            "target": target.id,
            "method": hird_protocol::methods::names::DIAGNOSTICS_GET,
            "params": {},
        }), timeout);
        let load = match outcome {
            Ok(result) => result["sections"].as_array().and_then(|sections| {
                sections.iter().find(|section| section["title"] == "load").cloned()
            }).unwrap_or(Value::Null),
            Err(error) => json!({ "errorCode": error.code }),
        };
        daemons.push(json!({ "target": target.id, "load": load }));
    }
    let hub = std::fs::read(paths.data_dir.join("hub-load.json"))
        .ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    println!("{}", serde_json::to_string_pretty(&json!({ "hub": hub, "daemons": daemons }))?);
    Ok(())
}

/// Run the hub until it exits (idle with nothing attached and `always` off, `hub/shutdown`, a
/// signal, or a move to another machine). `args`: after `hub`.
pub fn run(build: &str, args: &[String]) -> ExitCode {
    let (reclaim, only_if_wanted) = match args {
        [] => (false, false),
        [flag] if flag == "--reclaim" => (true, false),
        [flag] if flag == "--if-wanted" => (false, true),
        [flag] if flag == "--load" => {
            return match print_load(build) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("hird hub: {error}");
                    ExitCode::FAILURE
                }
            };
        }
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
                    eprintln!("hird hub: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {
            eprintln!("usage: hird hub [--activate|--retire|--reclaim|--load]");
            return ExitCode::from(2);
        }
    };
    // A Linux hub run by a systemd unit replaces its own binary (P453). First of all, before
    // anything that could fail: a new build checks that it answers, and one that stopped
    // before it did is rolled back here.
    #[cfg(target_os = "linux")]
    let (check, report) = match hird_hub::HubPaths::from_env() {
        Ok(paths) => match crate::linux_hub_update::at_start(&paths, build) {
            crate::linux_hub_update::Startup::Exit(code) => return code,
            crate::linux_hub_update::Startup::Run { guard, report } => (guard, report),
        },
        Err(_) => (None, None),
    };
    #[cfg_attr(not(any(target_os = "linux", windows)), allow(unused_mut))]
    let mut config = match HubConfig::from_env(build) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hird hub: {e}");
            return ExitCode::FAILURE;
        }
    };
    if reclaim {
        match hird_hub::paths::remove_moved_tombstone(&config.paths) {
            Ok(true) => eprintln!("hird hub: starting the hub here again"),
            Ok(false) => {}
            Err(e) => {
                eprintln!("hird hub: cannot remove {}: {e}", config.paths.moved_file().display());
                return ExitCode::FAILURE;
            }
        }
    }
    #[cfg(target_os = "linux")]
    let kind = running_hub_kind();
    #[cfg(target_os = "linux")]
    if kind == hird_protocol::attach::HubKind::UserUnit && let Err(e) = migrate_user_service() {
        eprintln!("hird hub: {e}");
    }
    // A phone can update a Windows install, including when this PC's hub serves from WSL.
    #[cfg(windows)]
    {
        config.hub_kind = Some(hird_protocol::attach::HubKind::Windows);
        let dir = config.paths.data_dir.join("hub-updates");
        let record_dir = dir.clone();
        let own = build.to_owned();
        config.platform_update_report = Some(std::sync::Arc::new(move || {
            crate::windows_update_record::Record::read(&record_dir).map(|record| record.native_report(&own))
        }));
        config.host_installer = Some(std::sync::Arc::new(crate::updater::HubInstaller::new(crate::updater::Config::github(dir))));
    }
    #[cfg(target_os = "linux")]
    {
        config.hub_kind = Some(kind);
    }
    #[cfg(target_os = "linux")]
    let wsl_installer = crate::wsl_host_update::WslHostInstaller::detect(&config.paths, kind).map(std::sync::Arc::new);
    #[cfg(target_os = "linux")]
    if let Some(installer) = &wsl_installer {
        config.hub_kind = Some(hird_protocol::attach::HubKind::Wsl);
        let own = build.to_owned();
        let reader = installer.clone();
        config.platform_update_report = Some(std::sync::Arc::new(move || reader.report(&own)));
        config.host_installer = Some(installer.clone());
    }
    #[cfg(target_os = "linux")]
    {
        use crate::linux_hub_update as service;
        if wsl_installer.is_none() && let Some(installer) = service::ServiceInstaller::detect(&config.paths, build) {
            config.host_installer = Some(std::sync::Arc::new(installer));
        }
        config.host_update_report = report;
        if let Some(guard) = &check {
            service::start_check(guard.clone(), config.paths.socket(), build, wsl_installer.clone());
        }
    }
    // A hub moved to Linux or WSL uses the headless binary and must be able to move again.
    let dir = config.paths.data_dir.join("updates");
    config.transfer_host = Some(std::sync::Arc::new(crate::updater::HubTransfer::new(crate::updater::Config::github(dir))));
    let result = if only_if_wanted { run_wanted_hub(config) } else { run_hub(config) };
    #[cfg(target_os = "linux")]
    if let Some(code) = check.as_ref().and_then(|guard| crate::linux_hub_update::after_run(guard, &result)) {
        return code;
    }
    match result {
        #[cfg(target_os = "linux")]
        Ok(exit) if exit.reason == hird_hub::ExitReason::HostUpdated => {
            if let Some(installer) = &wsl_installer {
                if let Err(e) = installer.relaunch_window() {
                    eprintln!("hird hub: could not relaunch HIRD for Windows: {e}");
                }
            }
            // The P416 unit restarts on failure, and so does a Linux service hub's unit (P453,
            // with a runtime drop-in where it had no policy). A clean shutdown stays stopped.
            ExitCode::from(hird_hub::service_update::RESTART_EXIT)
        }
        Ok(_) | Err(HubError::LocalHubDisabled) => ExitCode::SUCCESS,
        Err(HubError::AlreadyRunning(e)) => {
            eprintln!("hird hub: another hub is already running ({e})");
            ExitCode::SUCCESS
        }
        Err(e @ HubError::Moved(_)) => {
            eprintln!("hird hub: {e}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hird hub: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A child launched by an agent inherits its hub's cgroup. Only the service main PID
/// owns the unit and may migrate or retire it.
#[cfg(target_os = "linux")]
fn running_hub_kind() -> hird_protocol::attach::HubKind {
    use hird_protocol::attach::HubKind;
    let kind = linux_hub_kind(&std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default(), in_wsl());
    if kind == HubKind::Standalone { return kind; }
    let mut ctl = std::process::Command::new("systemctl");
    if kind == HubKind::UserUnit { ctl.arg("--user"); }
    if ctl.args(["show", "--property=MainPID", "--value", "hird-hub.service"]).output().ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|pid| pid.trim().parse::<u32>().ok()) == Some(std::process::id()) {
        kind
    } else {
        HubKind::Standalone
    }
}

/// What runs this Linux hub (`hub/hello`'s `hubKind`, P455): its unit's manager from its
/// cgroup; a system unit inside WSL is the WSL hub (P416). Anything else is standalone.
#[cfg(target_os = "linux")]
fn linux_hub_kind(cgroup: &str, wsl: bool) -> hird_protocol::attach::HubKind {
    use hird_hub::service_update::{Scope, unit_from_cgroup};
    use hird_protocol::attach::HubKind;
    match unit_from_cgroup(cgroup).map(|u| u.scope) {
        Some(Scope::User) => HubKind::UserUnit,
        Some(Scope::System) if wsl => HubKind::Wsl,
        Some(Scope::System) => HubKind::SystemUnit,
        None => HubKind::Standalone,
    }
}

#[cfg(target_os = "linux")]
fn in_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some_and(|v| !v.is_empty())
        || std::path::Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
        || std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|r| r.to_ascii_lowercase().contains("microsoft"))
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
    let unit = dir.join(hird_hub::transfer::SERVICE_UNIT);
    if !unit.try_exists().map_err(|e| format!("cannot check {}: {e}", unit.display()))? {
        return Ok(());
    }
    let output = std::process::Command::new("sh")
        .args(["-c", &hird_hub::transfer::migrate_service_script(), "sh"])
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::linux_hub_kind;
    use hird_protocol::attach::HubKind;

    #[test]
    fn the_hub_says_what_runs_it() {
        let user = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/hird-hub.service\n";
        assert_eq!(linux_hub_kind(user, false), HubKind::UserUnit);
        assert_eq!(linux_hub_kind(user, true), HubKind::UserUnit);
        let system = "0::/system.slice/hird-hub.service\n";
        assert_eq!(linux_hub_kind(system, true), HubKind::Wsl);
        assert_eq!(linux_hub_kind(system, false), HubKind::SystemUnit);
        assert_eq!(linux_hub_kind("0::/user.slice/user-1000.slice/session-3.scope\n", false), HubKind::Standalone);
        assert_eq!(linux_hub_kind("", true), HubKind::Standalone);
    }
}
