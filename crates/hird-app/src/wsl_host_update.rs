//! P432: a phone updates the Windows install and the Linux systemd hub on the same PC.

use std::fs;
use std::io::{Read, Seek, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::windows_update_record::{Outcome, Record, Step};
use base64::Engine as _;
use hird_hub::host_update::{HostInstaller, HostRelease};
use hird_hub::paths::MovedTombstone;
use hird_hub::service_update as service;
use hird_hub::settings::Settings;
use hird_hub::transfer::HubAsset;
use hird_protocol::OpId;
use hird_protocol::attach::{HubKind, TargetTransport};

use crate::updater::{self, Config, Found, InstallerUi};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const WINDOWS_POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
const ROAMING_APP_DATA: &str =
    "[Console]::WriteLine([Environment]::GetFolderPath('ApplicationData'))";
const LOCAL_APP_DATA: &str =
    "[Console]::WriteLine([Environment]::GetFolderPath('LocalApplicationData'))";

pub(crate) struct WslHostInstaller {
    config: Config,
    bin: PathBuf,
    hub_id: String,
    settings_file: PathBuf,
    run: Arc<Runner>,
    relaunch: Mutex<Option<(String, String)>>,
    record_writer: Mutex<()>,
}

// Passing None is reserved for Setup. Once it has started, keep the Windows target paused
// until we know Setup has released the install folder.
type Runner = dyn Fn(&str, &[String], Option<Duration>) -> Result<String, String> + Send + Sync;

struct WslRelease {
    found: Found,
    hub: HubAsset,
    prepared: Mutex<Option<Prepared>>,
}

struct Prepared {
    data: PathBuf,
    powershell: String,
    windows_hird: String,
    windows_setup: String,
    windows_log: String,
    downloads: tempfile::TempDir,
    hub: StagedHub,
}

struct StagedHub(PathBuf);

impl Drop for StagedHub {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl WslHostInstaller {
    pub(crate) fn detect(paths: &hird_hub::HubPaths, kind: HubKind) -> Option<Self> {
        // The coupled Setup flow is for the verified WSL system service only.
        // A Linux user service can have a Windows target without a Windows HIRD install.
        if kind != HubKind::Wsl {
            return None;
        }
        let settings_file = paths.settings_file();
        let settings = Settings::load(&settings_file).ok().flatten()?;
        windows_target(&settings)?;
        Some(Self {
            config: Config::github(paths.data_dir.join("updates")),
            bin: paths.data_dir.join("bin"),
            hub_id: settings.hub_id?,
            settings_file,
            run: Arc::new(run),
            relaunch: Mutex::new(None),
            record_writer: Mutex::new(()),
        })
    }

    /// The old hub has released its socket and lock by the time it relaunches the window.
    /// The window's usual bridge waits for systemd to start the replacement hub.
    pub(crate) fn relaunch_window(&self) -> Result<(), String> {
        if let Some((powershell, exe)) = self.relaunch.lock().unwrap().take() {
            let script = format!(
                "$exe = {}; Start-Process -FilePath $exe -WorkingDirectory ([IO.Path]::GetDirectoryName($exe))",
                ps_literal(&exe)
            );
            self.powershell(&powershell, &script, Some(COMMAND_TIMEOUT))?;
        }
        Ok(())
    }

    fn command(&self, program: &str, args: &[&str]) -> Result<String, String> {
        (self.run)(
            program,
            &args.iter().map(|s| (*s).into()).collect::<Vec<_>>(),
            Some(COMMAND_TIMEOUT),
        )
    }

    fn powershell(
        &self,
        program: &str,
        script: &str,
        timeout: Option<Duration>,
    ) -> Result<String, String> {
        (self.run)(program, &powershell_args(script), timeout)
    }

    fn require_service(&self) -> Result<(), String> {
        let exe = fs::canonicalize(self.bin.join("hird"))
            .map_err(|e| format!("Cannot locate the WSL hub executable: {e}"))?;
        if std::env::current_exe().ok().as_ref() != Some(&exe) || self.bin.join("hird").is_symlink()
        {
            return Err("The running WSL hub is not the installed bin/hird.".into());
        }
        let properties = self.command(
            "systemctl",
            &[
                "show",
                "--property=MainPID",
                "--property=Restart",
                "--property=KillMode",
                "--property=ExecStartPre",
                "--property=OnFailure",
                "hird-hub.service",
            ],
        )?;
        let pid = format!("MainPID={}", std::process::id());
        if !properties.lines().any(|line| line == pid)
            || !properties.lines().any(|line| line == "Restart=on-failure")
        {
            return Err(
                "The running WSL hub needs its hird-hub.service with Restart=on-failure.".into(),
            );
        }
        if !properties.lines().any(|line| line == "KillMode=process") {
            return Err("Update HIRD for Windows from the desktop window first to migrate the WSL hub service and keep running agents alive.".into());
        }
        if !hird_hub::hub_service::has_guard(&properties) {
            return Err("The WSL service needs its rollback checker. Install an update from the Windows desktop first to migrate the service.".into());
        }
        Ok(())
    }

    fn require_moved(&self, data: &Path) -> Result<(), String> {
        let path = data.join("moved.json");
        let data = fs::read(&path).map_err(|e| {
            format!(
                "Cannot read the Windows hub move record at {}: {e}",
                path.display()
            )
        })?;
        let moved: MovedTombstone = serde_json::from_slice(&data)
            .map_err(|e| format!("Invalid Windows hub move record: {e}"))?;
        self.validate_moved(&moved)
    }

    fn validate_moved(&self, moved: &MovedTombstone) -> Result<(), String> {
        if moved.hub_id != self.hub_id
            || moved_distro(moved).is_none_or(|distro| {
                std::env::var("WSL_DISTRO_NAME")
                    .is_ok_and(|local| !local.eq_ignore_ascii_case(distro))
            })
        {
            return Err("The Windows hub move record does not point to this WSL hub.".into());
        }
        Ok(())
    }

    /// YAAC's Windows move record can be left behind by an offline WSL import. Repair a
    /// missing HIRD record only if Windows already selected this exact hub and distro in HIRD.
    /// A malformed or conflicting HIRD record is never replaced.
    fn ensure_moved(&self, data: &Path, powershell: &str) -> Result<(), String> {
        match fs::symlink_metadata(data.join("moved.json")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return self.require_moved(data),
        }
        let legacy = data.with_file_name("yaac").join("moved.json");
        let bytes = match fs::read(&legacy) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return self.require_moved(data),
            Err(e) => return Err(format!("Cannot read the YAAC move record: {e}")),
        };
        let moved: MovedTombstone = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid YAAC move record: {e}"))?;
        self.validate_moved(&moved)?;
        let roaming = self.powershell(powershell, ROAMING_APP_DATA, Some(COMMAND_TIMEOUT))?;
        let roaming = self.command("wslpath", &["-u", &roaming])?;
        let config = Path::new(&roaming).join("hird/hubs.json");
        recover_move_record(data, &config, &moved, &bytes)?;
        self.require_moved(data)
    }

    fn windows_path(&self, path: &Path) -> Result<String, String> {
        let path = path
            .to_str()
            .ok_or("The Windows path is not valid UTF-8.")?;
        self.command("wslpath", &["-aw", path])
    }

    fn powershell_path(&self) -> String {
        // In a system service PATH can contain only Linux directories.
        self.command("wslpath", &["-u", WINDOWS_POWERSHELL])
            .ok()
            .filter(|path| Path::new(path).is_file())
            .unwrap_or_else(|| "powershell.exe".into())
    }

    fn data_dir(&self) -> &Path {
        self.bin.parent().expect("bin is in the WSL data directory")
    }

    pub(crate) fn settle_service_record(&self) {
        let Ok(_writer) = self.record_writer.try_lock() else { return };
        if let Err(e) = Record::settle_wsl_service(self.data_dir()) {
            eprintln!("hird hub: cannot settle the Windows update record: {e}");
        }
    }

    pub(crate) fn report(&self, own: &str) -> Option<hird_protocol::attach::HostUpdateProgress> {
        let record = Record::read(self.data_dir())?;
        if !record.recent() {
            return Some(record.wsl_report(own, None, None));
        }
        let failure = service::read_record(self.data_dir()).ok().flatten()
            .filter(|r| r.op_id == record.op)
            .and_then(|r| service::report(&r, service::now_ms()))
            .and_then(|p| p.message);
        let windows = record.reached(own).then(|| self.installed_windows_build()).and_then(Result::ok);
        Some(record.wsl_report(own, windows.as_deref(), failure))
    }

    fn installed_windows_build(&self) -> Result<String, String> {
        let settings = Settings::load(&self.settings_file).map_err(|e| e.to_string())?;
        let target = settings.as_ref().and_then(windows_target).ok_or("This hub has no Windows interop target.")?;
        let exe = self.windows_path(Path::new(target))?;
        self.windows_build(&self.powershell_path(), &exe)
    }

    fn windows_build(&self, powershell: &str, exe: &str) -> Result<String, String> {
        let script = format!("& {} --version | Out-String", ps_literal(exe));
        let output = self.powershell(powershell, &script, Some(COMMAND_TIMEOUT))
            .map_err(|e| format!("Could not read the installed Windows HIRD build: {e}"))?;
        Ok(output.strip_prefix("hird ").ok_or("Could not determine the installed Windows build.")?.trim().to_owned())
    }

    fn install_prepared(
        &self,
        prepared: &Prepared,
        release: &HostRelease,
        detail: &WslRelease,
        op: &OpId,
    ) -> Result<(), String> {
        let _writer = self.record_writer.lock().map_err(|_| "the Windows update record writer failed")?;
        let dir = self.data_dir();
        let exe = &prepared.windows_hird;
        let mut record = Record::new(op.clone(), &release.build);
        let setup = prepared.downloads.path().join("setup.exe");
        let installer = detail
            .found
            .manifest
            .installer()
            .ok_or("The release has no Windows installer.")?;
        let mut windows_build = String::new();
        record.run(dir, Step::Preflight, || {
            self.require_moved(&prepared.data)?;
            verify_file(&setup, installer.size, &installer.sha256)?;
            verify_file(&prepared.hub.0, detail.hub.size, &detail.hub.sha256)?;
            windows_build = self.windows_build(&prepared.powershell, exe)?;
            if hird_core::update::build_number(&windows_build) > hird_core::update::build_number(&release.build) {
                return Err(format!("Windows already runs HIRD {windows_build}. Update the WSL hub from a UI on that build."));
            }
            if windows_build != release.build {
                let event = hird_hub::interop::local_daemon_event(Path::new(exe));
                self.powershell(
                    &prepared.powershell,
                    &wait_for_daemons_script(&event),
                    Some(crate::wsl_update::DAEMONS_WAIT + COMMAND_TIMEOUT),
                )
                .map_err(|e| format!("Could not wait for the Windows interop bridge to release HIRD: {e}"))?;
            }
            Ok(())
        })?;
        if windows_build == release.build {
            record.set(dir, Step::Windows, Outcome::Done, None)?;
        } else {
            record.run(dir, Step::Windows, || {
                verify_file(&setup, installer.size, &installer.sha256)?;
                let script = setup_script(&prepared.windows_setup, &prepared.windows_log, exe);
                self.powershell(&prepared.powershell, &script, None).map_err(|e| {
                    format!("Windows Setup did not report success: {e}. Its final state is uncertain. See {} on the PC.", prepared.windows_log)
                })?;
                Ok(())
            })?;
        }
        // Retain the Linux service's backup and record as well: Windows was already serviced
        // and cannot be rolled back here if the Linux binary fails its startup check.
        record.set(dir, Step::Wsl, Outcome::Running, None)?;
        let swap = || -> Result<(), String> {
            verify_file(&prepared.hub.0, detail.hub.size, &detail.hub.sha256)?;
            hird_hub::hub_service::write_guard(&self.bin)
                .map_err(|e| format!("could not install the WSL service rollback checker: {e}"))?;
            service::write_record(
                dir,
                &service::Record {
                    op_id: op.clone(),
                    from: crate::BUILD.to_owned(),
                    to: release.build.clone(),
                    scope: service::Scope::System,
                    unit: hird_hub::transfer::SERVICE_UNIT.into(),
                    state: service::State::Restarting,
                    at_ms: service::now_ms(),
                    message: None,
                },
            )
            .map_err(|e| format!("could not save the WSL service restart record: {e}"))?;
            service::swap(&self.bin, &prepared.hub.0)
                .map_err(|e| format!("the WSL hub could not be replaced: {e}"))
        };
        if let Err(e) = swap() {
            let message = format!(
                "Windows Setup finished. The WSL update stopped because {e}. Choose Update again to recover the WSL hub."
            );
            record.set(dir, Step::Wsl, Outcome::Failed, Some(message.clone()))?;
            if let Ok(Some(previous)) = service::read_record(dir)
                && previous.op_id == *op
            {
                let _ =
                    service::write_record(dir, &previous.moved(service::State::Failed, Some(e)));
            }
            if windows_build != release.build {
                *self.relaunch.lock().unwrap() = Some((prepared.powershell.clone(), exe.clone()));
                let _ = self.relaunch_window();
            }
            return Err(message);
        }
        if windows_build != release.build {
            *self.relaunch.lock().unwrap() = Some((prepared.powershell.clone(), exe.clone()));
        }
        Ok(())
    }
}

impl HostInstaller for WslHostInstaller {
    fn recover_record(&self) {
        self.settle_service_record();
    }

    fn updates_wsl_hub(&self) -> bool {
        true
    }

    fn find(&self, build: &str) -> Result<HostRelease, String> {
        self.require_service()?;
        let found = updater::find_build(&self.config, build)?;
        let hub = updater::hub_from_manifest(&found.manifest, std::env::consts::ARCH)?;
        let installer_size = found
            .manifest
            .installer()
            .ok_or("The release has no Windows installer.")?
            .size;
        let size = installer_size
            .checked_add(hub.size)
            .ok_or("The release's combined size is too large.")?;
        Ok(HostRelease {
            build: build.to_owned(),
            size,
            detail: Box::new(WslRelease {
                found,
                hub,
                prepared: Mutex::new(None),
            }),
        })
    }

    fn download(
        &self,
        release: &HostRelease,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let detail = release
            .detail
            .downcast_ref::<WslRelease>()
            .ok_or("The WSL release is missing.")?;
        let installer = detail
            .found
            .manifest
            .installer()
            .ok_or("The release has no Windows installer.")?;
        let powershell = self.powershell_path();
        let local = self.powershell(&powershell, LOCAL_APP_DATA, Some(COMMAND_TIMEOUT))?;
        let mount = self.command("wslpath", &["-u", &local])?;
        let data = Path::new(&mount).join("hird");
        let settings = Settings::load(&self.settings_file).map_err(|e| e.to_string())?;
        let target = settings
            .as_ref()
            .and_then(windows_target)
            .ok_or("This hub has no Windows interop target.")?;
        if is_staged_windows_bridge(Path::new(target)) {
            return Err("The Windows target points to a staged migration bridge. Point it to the installed Windows HIRD executable before updating this PC.".into());
        }
        let windows_hird = self.windows_path(Path::new(target))?;
        self.ensure_moved(&data, &powershell)?;
        let updates = data.join("updates");
        fs::create_dir_all(&updates)
            .map_err(|e| format!("Cannot create the Windows updates folder: {e}"))?;
        // Keep the Windows window's pending.json and existing download intact.
        let downloads = tempfile::Builder::new()
            .prefix("wsl-phone-")
            .tempdir_in(&updates)
            .map_err(|e| format!("Cannot stage Windows Setup: {e}"))?;
        let setup = downloads.path().join("setup.exe");
        let windows_setup = self.windows_path(&setup)?;
        let windows_log = self.windows_path(&updates.join("install.log"))?;
        fetch_verified(
            &self.config,
            &detail.found.installer_url,
            installer.size,
            &installer.sha256,
            &setup,
            &mut |done, _| progress(done, release.size),
        )
        .map_err(|e| format!("Windows Setup download failed: {e}"))?;

        let staged = tempfile::NamedTempFile::new_in(&self.bin)
            .map_err(|e| format!("Cannot stage the new WSL hub: {e}"))?;
        fetch_verified(
            &self.config,
            &detail.hub.url,
            detail.hub.size,
            &detail.hub.sha256,
            staged.path(),
            &mut |done, _| progress(installer.size + done, release.size),
        )
        .map_err(|e| format!("WSL hub download failed: {e}"))?;
        // Closed before it runs: Linux refuses to execute a file open for writing (ETXTBSY).
        let staged = staged.into_temp_path();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Cannot make the new WSL hub executable: {e}"))?;
        let path = staged
            .to_str()
            .ok_or("The staged hub path is not valid UTF-8.")?;
        let version = self
            .command(path, &["--version"])
            .map_err(|e| format!("The new WSL hub did not run: {e}"))?;
        if version != format!("hird {}", release.build) {
            return Err(format!(
                "The downloaded WSL hub reported {version:?}, expected HIRD {}.",
                release.build
            ));
        }
        let next = self.bin.join("hird.new");
        staged
            .persist_noclobber(&next)
            .map_err(|e| format!("Cannot stage bin/hird.new: {e}"))?;

        *detail.prepared.lock().unwrap() = Some(Prepared {
            data,
            powershell,
            windows_hird,
            windows_setup,
            windows_log,
            downloads,
            hub: StagedHub(next),
        });
        Ok(())
    }

    fn install(&self, release: &HostRelease) -> Result<(), String> {
        self.install_op(release, &OpId::new("wsl-update"))
    }

    fn install_op(&self, release: &HostRelease, op: &OpId) -> Result<(), String> {
        let detail = release
            .detail
            .downcast_ref::<WslRelease>()
            .ok_or("The WSL release is missing.")?;
        let prepared = detail
            .prepared
            .lock()
            .unwrap()
            .take()
            .ok_or("The update was not downloaded.")?;
        self.install_prepared(&prepared, release, detail, op)
    }
}

fn moved_distro(moved: &MovedTombstone) -> Option<&str> {
    match &moved.via {
        Some(TargetTransport::Wsl(wsl)) => Some(wsl.distro.as_str()),
        None => moved.wsl_distro.as_deref(),
        _ => None,
    }
}

fn is_staged_windows_bridge(exe: &Path) -> bool {
    exe.parent().and_then(Path::parent).is_some_and(|path| {
        path.ends_with(".hird/daemon")
    })
}

fn recover_move_record(data: &Path, config: &Path, moved: &MovedTombstone, bytes: &[u8]) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Routes {
        selected: Option<String>,
        hubs: Vec<crate::app::hubs::SavedHub>,
    }

    let not_confirmed = "The YAAC move record was not copied: select this WSL hub in Windows HIRD first.";
    let config = fs::read(config).map_err(|e| format!("{not_confirmed} ({e})"))?;
    let routes: Routes = serde_json::from_slice(&config).map_err(|e| format!("{not_confirmed} ({e})"))?;
    let distro = moved_distro(moved).ok_or(not_confirmed)?;
    let mut selected = routes.hubs.iter().filter(|hub| {
        routes.selected.as_deref() == Some(hub.key().as_str())
    });
    let hub = selected.next().ok_or(not_confirmed)?;
    if selected.next().is_some() {
        return Err(not_confirmed.into());
    }
    if hub.hub_id.as_deref() != Some(moved.hub_id.as_str())
        || !matches!(&hub.via, Some(TargetTransport::Wsl(wsl)) if wsl.distro.eq_ignore_ascii_case(distro))
        || (!moved.address.is_empty() && hub.address.as_deref() != Some(moved.address.as_str()))
    {
        return Err(not_confirmed.into());
    }
    let persist = || -> std::io::Result<()> {
        fs::create_dir_all(data)?;
        let mut file = tempfile::NamedTempFile::new_in(data)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(data.join("moved.json"))?;
        Ok(())
    };
    persist().map_err(|e| format!("Could not copy the verified YAAC move record to HIRD: {e}"))
}

fn windows_target(settings: &Settings) -> Option<&str> {
    settings
        .targets
        .iter()
        .find_map(|target| match &target.transport {
            TargetTransport::WindowsInterop(windows) => Some(windows.exe.as_str()),
            _ => None,
        })
}

fn fetch_verified(
    config: &Config,
    url: &str,
    size: u64,
    sha: &str,
    path: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    if config.https_only && !url.starts_with("https://") {
        return Err("The asset address is not HTTPS.".into());
    }
    let actual_sha = updater::fetch(config, url, size, path, progress)?;
    if actual_sha != sha {
        return Err("The download does not match the release's SHA-256.".into());
    }
    Ok(())
}

fn verify_file(path: &Path, size: u64, sha: &str) -> Result<(), String> {
    if updater::hash_file(path)
        .is_ok_and(|(actual_sha, actual_size)| actual_size == size && actual_sha == sha)
    {
        Ok(())
    } else {
        Err(format!(
            "The verified download at {} changed on disk.",
            path.display()
        ))
    }
}

fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn powershell_args(script: &str) -> Vec<String> {
    // Windows PowerShell accepts a UTF-16LE encoded script. WSL's Windows argv conversion
    // then handles no nested quotes, and UTF-8 output makes non-ASCII Windows paths round-trip.
    let script = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}"
    );
    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    [
        "-NoProfile",
        "-NonInteractive",
        "-OutputFormat",
        "Text",
        "-EncodedCommand",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([base64::engine::general_purpose::STANDARD.encode(bytes)])
    .collect()
}

fn wait_for_daemons_script(event: &str) -> String {
    let event = ps_literal(event);
    let seconds = crate::wsl_update::DAEMONS_WAIT.as_secs();
    // Windows PowerShell can return 1 after a caught OpenExisting error when the script just ends.
    format!(
        r#"
$timer = [Diagnostics.Stopwatch]::StartNew()
while ($true) {{
    try {{ $event = [Threading.EventWaitHandle]::OpenExisting({event}) }}
    catch [Threading.WaitHandleCannotBeOpenedException] {{ exit 0 }}
    $event.Dispose()
    if ($timer.Elapsed.TotalSeconds -ge {seconds}) {{
        throw 'hird.exe local-daemon still holds the Windows install'
    }}
    Start-Sleep -Milliseconds 100
}}
"#
    )
}

fn setup_script(setup: &str, log: &str, hird: &str) -> String {
    let mut args = updater::installer_args(InstallerUi::Unattended, Path::new(log));
    // Setup would relaunch the window before the WSL hub could exit. Relaunch after that
    // exit instead, so the new window cannot enter the desktop's P423 refresh path.
    args.retain(|arg| arg != "/RELAUNCH");
    let log_arg = args.last_mut().unwrap();
    *log_arg = format!("\"{log_arg}\"");
    let args = ps_literal(&args.join(" "));
    let setup = ps_literal(setup);
    let hird = ps_literal(hird);
    format!(
        r#"
$installer = {setup}
$dir = [IO.Path]::GetDirectoryName({hird})
$arguments = {args} + ' /DIR="' + $dir + '"'
$setup = Start-Process -FilePath $installer -WorkingDirectory ([IO.Path]::GetDirectoryName($installer)) -ArgumentList $arguments -WindowStyle Hidden -PassThru
$setup.WaitForExit()
if ($setup.ExitCode -ne 0) {{ throw "Setup exited with code $($setup.ExitCode)" }}
"#
    )
}

pub(crate) fn run(
    program: &str,
    args: &[String],
    timeout: Option<Duration>,
) -> Result<String, String> {
    // File handles keep output readable even if a Windows child inherits them after launch.
    let mut out = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut err = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(out.try_clone().map_err(|e| e.to_string())?)
        .stderr(err.try_clone().map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|e| format!("Cannot run {program}: {e}"))?;
    let status = if let Some(timeout) = timeout {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("Cannot wait for {program}: {e}"))?
            {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{program} did not finish within {} seconds",
                    timeout.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    } else {
        child
            .wait()
            .map_err(|e| format!("Cannot wait for {program}: {e}"))?
    };
    if status.success() {
        return read_command_output(&mut out);
    }
    let diagnostic = read_command_output(&mut err)?;
    let diagnostic = if diagnostic.is_empty() { read_command_output(&mut out)? } else { diagnostic };
    let reason = if diagnostic.is_empty() { String::new() } else { format!(": {diagnostic}") };
    Err(format!("{program} exited with {status}{reason}"))
}

fn read_command_output(pipe: &mut fs::File) -> Result<String, String> {
    pipe.rewind().map_err(|e| e.to_string())?;
    let mut output = Vec::new();
    pipe.take(64 * 1024)
        .read_to_end(&mut output)
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&output).trim_start_matches('\u{feff}').trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::tests::{serve, sha};

    const BUILD: &str = "0.1.0+1066";
    const WINDOWS_HIRD: &str = r"C:\Users\O'Connor\HIRD\hird.exe";
    const WINDOWS_LOG: &str = r"C:\Users\O'Connor\AppData\Local\hird\updates\install log.txt";

    #[test]
    fn windows_target_does_not_select_setup_for_a_wsl_user_service() {
        let root = tempfile::tempdir().unwrap();
        let paths = hird_hub::HubPaths::under(root.path());
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.settings_file(), serde_json::json!({
            "hubId": "hub-1",
            "targets": [{
                "id": "windows",
                "name": "Windows",
                "enabled": true,
                "transport": {"kind": "windowsInterop", "exe": "/home/me/windows-node-bridge"}
            }]
        }).to_string()).unwrap();

        assert!(WslHostInstaller::detect(&paths, HubKind::UserUnit).is_none());
        assert!(WslHostInstaller::detect(&paths, HubKind::Standalone).is_none());
        assert!(WslHostInstaller::detect(&paths, HubKind::Wsl).is_some());
    }

    struct Fixture {
        _root: tempfile::TempDir,
        data: PathBuf,
        updater: WslHostInstaller,
        scripts: Arc<Mutex<Vec<String>>>,
    }

    fn decode(args: &[String]) -> String {
        assert_eq!(
            &args[..5],
            [
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-EncodedCommand"
            ]
        );
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&args[5])
            .unwrap();
        let script: Vec<_> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16(&script).unwrap()
    }

    impl Fixture {
        fn new(fail: Option<&'static str>, version: &'static str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let bin = root.path().join("bin");
            let data = root.path().join("windows/hird");
            fs::create_dir_all(&bin).unwrap();
            fs::create_dir_all(data.join("updates")).unwrap();
            fs::write(bin.join("hird"), b"old hub").unwrap();
            fs::write(data.join("updates/pending.json"), b"desktop pending").unwrap();
            fs::write(data.join("moved.json"), serde_json::to_vec(&serde_json::json!({
                "hubId": "hub-1", "wslDistro": std::env::var("WSL_DISTRO_NAME").unwrap_or_else(|_| "Ubuntu".into()), "address": "", "hostName": "PC", "atMs": 0
            })).unwrap()).unwrap();
            let scripts = Arc::new(Mutex::new(Vec::new()));
            let (root_path, recorded, old_hub) =
                (root.path().to_owned(), scripts.clone(), bin.join("hird"));
            let run = Arc::new(
                move |program: &str, args: &[String], timeout: Option<Duration>| {
                    if program == "wslpath" {
                        assert!(timeout.is_some());
                        return Ok(match args[0].as_str() {
                            "-u" if args[1] == WINDOWS_POWERSHELL => {
                                "/missing/powershell.exe".into()
                            }
                            "-u" => {
                                assert_eq!(args[1], r"C:\Users\O'Connor\AppData\Local");
                                root_path.join("windows").display().to_string()
                            }
                            "-aw" if args[1].ends_with("hird.exe") => WINDOWS_HIRD.into(),
                            "-aw" if args[1].ends_with("install.log") => WINDOWS_LOG.into(),
                            "-aw" if args[1].ends_with("setup.exe") => {
                                r"C:\O'Connor\HIRD Update\setup.exe".into()
                            }
                            _ => panic!("unexpected wslpath {args:?}"),
                        });
                    }
                    if args == ["--version"] {
                        assert_eq!(fs::read(program).unwrap(), b"new hub");
                        assert_eq!(
                            fs::metadata(program).unwrap().permissions().mode() & 0o777,
                            0o755
                        );
                        return Ok(version.into());
                    }
                    assert_eq!(program, "powershell.exe");
                    let script = decode(args);
                    recorded.lock().unwrap().push(script.clone());
                    if script.contains(LOCAL_APP_DATA) {
                        return Ok(r"C:\Users\O'Connor\AppData\Local".into());
                    }
                    if script.contains("OpenExisting") {
                        assert_eq!(
                            timeout,
                            Some(crate::wsl_update::DAEMONS_WAIT + COMMAND_TIMEOUT)
                        );
                        assert!(script.contains(&hird_hub::interop::local_daemon_event(
                            Path::new(WINDOWS_HIRD)
                        )));
                        assert!(script.contains("catch [Threading.WaitHandleCannotBeOpenedException] { exit 0 }"));
                        assert!(script.contains("local-daemon still holds"));
                        return if fail == Some("wait") {
                            Err("local-daemon still holds the Windows install".into())
                        } else {
                            Ok(String::new())
                        };
                    }
                    if script.contains("--version | Out-String") {
                        return Ok(if fail == Some("already") {
                            format!("hird {BUILD}")
                        } else {
                            "hird 0.1.0+1065".into()
                        });
                    }
                    if script.contains("WaitForExit") {
                        assert_eq!(
                            fs::read(&old_hub).unwrap(),
                            b"old hub",
                            "swap waits for Setup"
                        );
                        assert_eq!(timeout, None);
                        return if fail == Some("setup") {
                            Err("Setup exited with code 5".into())
                        } else {
                            Ok(String::new())
                        };
                    }
                    let expected: &[u8] = if fail == Some("swap") {
                        b"old hub"
                    } else {
                        b"new hub"
                    };
                    assert_eq!(fs::read(&old_hub).unwrap(), expected);
                    assert!(script.contains(
                        r"$exe = 'C:\Users\O''Connor\HIRD\hird.exe'; Start-Process -FilePath $exe"
                    ));
                    Ok(String::new())
                },
            );
            let settings_file = root.path().join("hub.json");
            let mut settings = Settings::first_run(false, true);
            settings.targets.push(hird_hub::settings::TargetDef {
                id: hird_protocol::TargetId::new("windows"),
                name: hird_protocol::TargetName::new("Windows"),
                enabled: true,
                transport: TargetTransport::WindowsInterop(
                    hird_protocol::attach::WindowsInteropTransport {
                        exe: "/mnt/c/HIRD/hird.exe".into(),
                    },
                ),
                extra: Default::default(),
            });
            settings.save(&settings_file).unwrap();
            let updater = WslHostInstaller {
                config: Config {
                    https_only: false,
                    ..Config::github(data.join("updates"))
                },
                bin,
                hub_id: "hub-1".into(),
                settings_file,
                run,
                relaunch: Mutex::new(None),
            record_writer: Mutex::new(()),
            };
            Self {
                _root: root,
                data,
                updater,
                scripts,
            }
        }

        fn download(&self, broken_digest: bool) -> Result<HostRelease, String> {
            let setup = b"Windows Setup";
            let hub = b"new hub";
            let server = serve(|_| {
                vec![
                    ("/installer".into(), 200, setup.to_vec()),
                    ("/hub".into(), 200, hub.to_vec()),
                ]
            });
            let url = &server.base;
            let setup_hash = sha(setup);
            let hub_hash = if broken_digest {
                "0".repeat(64)
            } else {
                sha(hub)
            };
            let detail = WslRelease {
                found: Found {
                    manifest: hird_core::update::Manifest::parse(&serde_json::json!({
                        "schema": 1, "version": "0.1.0", "build": 1066, "tag": "v0.1.0-build.1066", "releasedAt": "", "artifacts": [{
                            "name": "setup.exe", "component": "installer", "version": BUILD, "url": format!("{url}/installer"), "sha256": setup_hash, "size": setup.len()
                        }]
                    }).to_string()).unwrap(),
                    installer_url: format!("{url}/installer"),
                },
                hub: HubAsset { url: format!("{url}/hub"), sha256: hub_hash, size: hub.len() as u64 },
                prepared: Mutex::new(None),
            };
            let release = HostRelease {
                build: BUILD.into(),
                size: (setup.len() + hub.len()) as u64,
                detail: Box::new(detail),
            };
            let mut progress = Vec::new();
            let result = self
                .updater
                .download(&release, &mut |done, total| progress.push((done, total)));
            assert_eq!(progress.first(), Some(&(0, release.size)));
            assert_eq!(progress.last(), Some(&(release.size, release.size)));
            assert!(progress.windows(2).all(|p| p[0].0 <= p[1].0));
            result.map(|()| release)
        }

        fn assert_clean(&self, hub: &[u8]) {
            assert_eq!(fs::read(self.updater.bin.join("hird")).unwrap(), hub);
            assert!(!self.updater.bin.join("hird.new").exists());
            let updates = self.data.join("updates");
            assert_eq!(
                fs::read(updates.join("pending.json")).unwrap(),
                b"desktop pending"
            );
            assert_eq!(fs::read_dir(updates).unwrap().count(), 1);
            self.updater.require_moved(&self.data).unwrap();
        }
    }

    #[test]
    fn setup_starts_detached_after_the_bridge_exits_and_hub_is_swapped_after_setup() {
        let fixture = Fixture::new(None, "hird 0.1.0+1066");
        let release = fixture.download(false).unwrap();
        assert_eq!(
            fs::read(fixture.updater.bin.join("hird.new")).unwrap(),
            b"new hub"
        );
        fixture.updater.install(&release).unwrap();
        fixture.assert_clean(b"new hub");
        {
            let scripts = fixture.scripts.lock().unwrap();
            assert_eq!(scripts.len(), 4);
            assert!(scripts[1].contains("--version | Out-String"));
            assert!(scripts[2].contains("OpenExisting"));
            let setup = &scripts[3];
            assert!(setup.contains(r"$installer = 'C:\O''Connor\HIRD Update\setup.exe'"));
            assert!(setup.contains(r#"/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- "/LOG=C:\Users\O''Connor\AppData\Local\hird\updates\install log.txt""#));
            assert!(setup.contains("Start-Process -FilePath $installer"));
            assert!(setup.contains("-WindowStyle Hidden -PassThru"));
            for forbidden in ["-Verb", "-NoNewWindow", "/RELAUNCH"] {
                assert!(!setup.contains(forbidden));
            }
        }
        fixture.updater.relaunch_window().unwrap();
        fixture.updater.relaunch_window().unwrap();
        assert_eq!(fixture.scripts.lock().unwrap().len(), 5);
    }

    #[test]
    fn wait_and_setup_failures_keep_the_old_hub_and_do_not_relaunch() {
        for (fail, reason, calls) in [
            ("wait", "local-daemon still holds", 3),
            ("setup", "Setup exited with code 5", 4),
        ] {
            let fixture = Fixture::new(Some(fail), "hird 0.1.0+1066");
            let release = fixture.download(false).unwrap();
            let error = fixture.updater.install(&release).unwrap_err();
            assert!(error.contains(reason), "{error}");
            fixture.updater.relaunch_window().unwrap();
            fixture.assert_clean(b"old hub");
            assert_eq!(fixture.scripts.lock().unwrap().len(), calls);
        }
    }

    #[test]
    fn a_failed_wsl_swap_reports_windows_success_and_leaves_the_previous_hub() {
        let fixture = Fixture::new(Some("swap"), "hird 0.1.0+1066");
        let release = fixture.download(false).unwrap();
        fs::create_dir(fixture.updater.bin.join("hird.prev")).unwrap();
        let error = fixture.updater.install(&release).unwrap_err();
        assert!(error.starts_with("Windows Setup finished."));
        assert!(error.contains("Choose Update again"));
        fixture.assert_clean(b"old hub");
        let record = Record::read(fixture.updater.data_dir()).unwrap();
        assert_eq!(record.windows, Some(Outcome::Done));
        assert_eq!(record.wsl, Some(Outcome::Failed));
    }

    #[test]
    fn recovery_repairs_the_wsl_binary_without_rerunning_completed_windows_setup() {
        let fixture = Fixture::new(Some("already"), "hird 0.1.0+1066");
        let release = fixture.download(false).unwrap();
        fixture.updater.install(&release).unwrap();
        fixture.assert_clean(b"new hub");
        assert!(
            !fixture
                .scripts
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.contains("OpenExisting") || s.contains("WaitForExit"))
        );
        let record = Record::read(fixture.updater.data_dir()).unwrap();
        assert_eq!(record.windows, Some(Outcome::Done));
        assert_eq!(record.wsl, Some(Outcome::Running));
    }

    #[test]
    fn report_probes_the_installed_windows_binary_after_a_separate_wsl_recovery() {
        for (mode, phase, text) in [
            ("already", "succeeded", "are up to date"),
            ("wait", "failed", "Windows still needs"),
        ] {
            let fixture = Fixture::new(Some(mode), "hird 0.1.0+1066");
            let dir = fixture.updater.data_dir();
            let mut record = Record::new(OpId::new("failed-setup"), BUILD);
            record.set(dir, Step::Preflight, Outcome::Failed, Some("legacy Powershell error".into())).unwrap();
            let report = fixture.updater.report(BUILD).unwrap();
            assert_eq!(report.phase, phase);
            assert!(report.message.unwrap().contains(text));
            assert_eq!(fixture.scripts.lock().unwrap().len(), 1, "only read the Windows executable version");
            assert_eq!(Record::read(dir).unwrap().message.as_deref(), Some("legacy Powershell error"));
        }
    }

    #[test]
    fn a_failing_windows_command_can_report_its_error_on_stdout() {
        let error = run("/bin/sh", &["-c".into(), "echo bridge-diagnostic; exit 1".into()], Some(COMMAND_TIMEOUT)).unwrap_err();
        assert!(error.ends_with(": bridge-diagnostic"), "{error}");
    }

    #[test]
    fn bad_digest_wrong_build_or_changed_download_cannot_start_setup() {
        for (bad_hash, version, reason) in [
            (true, "hird 0.1.0+1066", "SHA-256"),
            (false, "hird 0.1.0+1064", "reported"),
        ] {
            let fixture = Fixture::new(None, version);
            assert!(fixture.download(bad_hash).unwrap_err().contains(reason));
            fixture.assert_clean(b"old hub");
            assert_eq!(fixture.scripts.lock().unwrap().len(), 1);
        }
        let fixture = Fixture::new(None, "hird 0.1.0+1066");
        let release = fixture.download(false).unwrap();
        fs::write(fixture.updater.bin.join("hird.new"), b"tampered").unwrap();
        assert!(
            fixture
                .updater
                .install(&release)
                .unwrap_err()
                .contains("changed on disk")
        );
        fixture.assert_clean(b"old hub");
        assert_eq!(fixture.scripts.lock().unwrap().len(), 1);
    }

    #[test]
    fn legacy_move_repair_requires_the_matching_selected_hird_route() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("hubs.json");
        let moved: MovedTombstone = serde_json::from_value(serde_json::json!({
            "hubId": "hub-1", "wslDistro": "Ubuntu", "address": "100.68.99.0:47380",
            "hostName": "PC", "atMs": 1
        })).unwrap();
        let bytes = serde_json::to_vec(&moved).unwrap();
        let data = root.path().join("hird");
        let mut routes = serde_json::json!({
            "selected": "wsl:ubuntu",
            "hubs": [{ "hubId": "other", "address": "100.68.99.0:47380",
                       "via": { "kind": "wsl", "distro": "Ubuntu" } }]
        });
        let save = |value: &serde_json::Value| fs::write(&config, value.to_string()).unwrap();
        save(&routes);
        assert!(recover_move_record(&data, &config, &moved, &bytes).is_err());
        assert!(!data.exists());

        routes["hubs"][0]["hubId"] = "hub-1".into();
        routes["selected"] = "local".into();
        save(&routes);
        assert!(recover_move_record(&data, &config, &moved, &bytes).is_err());
        assert!(!data.exists());

        routes["selected"] = "wsl:ubuntu".into();
        save(&routes);
        recover_move_record(&data, &config, &moved, &bytes).unwrap();
        let dest = data.join("moved.json");
        assert_eq!(fs::read(&dest).unwrap(), bytes);
        fs::write(&dest, b"existing HIRD record").unwrap();
        assert!(recover_move_record(&data, &config, &moved, &bytes).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"existing HIRD record");
    }

    #[test]
    fn staged_windows_bridge_is_not_an_installer_destination() {
        assert!(is_staged_windows_bridge(Path::new(
            "/mnt/c/Users/Example/.hird/daemon/0.1.0+1003/hird.exe"
        )));
        assert!(!is_staged_windows_bridge(Path::new(
            "/mnt/c/Users/Example/AppData/Local/Programs/HIRD/hird.exe"
        )));
    }

    #[test]
    fn windows_must_still_point_to_this_hub_before_setup() {
        let fixture = Fixture::new(None, "hird 0.1.0+1066");
        let release = fixture.download(false).unwrap();
        fs::remove_file(fixture.data.join("moved.json")).unwrap();
        assert!(
            fixture
                .updater
                .install(&release)
                .unwrap_err()
                .contains("Windows hub move record")
        );
        assert_eq!(
            fs::read(fixture.updater.bin.join("hird")).unwrap(),
            b"old hub"
        );
        assert!(!fixture.updater.bin.join("hird.new").exists());
        assert_eq!(fixture.scripts.lock().unwrap().len(), 1);
    }
}
