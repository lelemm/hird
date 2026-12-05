//! P453: a Linux hub run by a systemd unit updates its own binary when a client asks
//! (`hub/update/request`, docs/install.md#updating-a-linux-hub-service).
//!
//! The hub finds the release of the requested build, downloads `yaac-hub-linux-<arch>` next
//! to its binary checking its size and SHA-256 against `manifest.json`, tries it
//! (`--version`), records the update ([`yaac_hub::service_update::Record`]), swaps it in
//! (keeping `bin/yaac.prev`) and exits with status 75 for its unit to start the new build. A user
//! unit without a restart policy gets `Restart=on-failure` from a runtime drop-in first, so a
//! new build that fails is started again and rolls itself back. The new build checks that it
//! answers on its own socket ([`at_start`]). Nothing is retried (invariant 10).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use yaac_hub::host_update::{HostInstaller, HostRelease};
use yaac_hub::hub_service as hs;
use yaac_hub::service_update::{self as su, Record, Scope, Start, State, Unit};
use yaac_hub::transfer::HubAsset;
use yaac_protocol::OpId;
use yaac_protocol::attach::HostUpdateProgress;

use crate::updater::{self, Config};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

type Runner = dyn Fn(&str, &[String]) -> Result<String, String> + Send + Sync;

/// The hub's [`HostInstaller`] when it is the main process of a systemd service and runs
/// `<data>/bin/yaac`.
pub(crate) struct ServiceInstaller {
    config: Config,
    data: PathBuf,
    bin: PathBuf,
    unit: Unit,
    own: String,
    /// `$XDG_RUNTIME_DIR`, for a user unit's drop-in.
    runtime_dir: Option<PathBuf>,
    /// The user's unit directory (`$XDG_CONFIG_HOME/systemd/user`), for adding the rollback
    /// checker to a user unit written without it.
    user_unit_dir: Option<PathBuf>,
    pid: u32,
    run: Arc<Runner>,
    staged: Mutex<Option<Staged>>,
}

struct LinuxRelease {
    hub: HubAsset,
}

/// `bin/yaac.new`, verified; removed if the update does not use it.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl ServiceInstaller {
    /// This process is the hub of a systemd service and runs `<data>/bin/yaac` (not a link).
    pub(crate) fn detect(paths: &yaac_hub::HubPaths, own: &str) -> Option<Self> {
        let unit = su::unit_from_cgroup(&fs::read_to_string("/proc/self/cgroup").ok()?)?;
        let bin = paths.data_dir.join("bin");
        let installed = bin.join(su::CURRENT);
        if installed.is_symlink() || fs::canonicalize(&installed).ok()? != std::env::current_exe().ok()? {
            return None;
        }
        Some(Self {
            config: Config::github(paths.data_dir.join("updates")),
            data: paths.data_dir.clone(),
            bin,
            unit,
            own: own.to_owned(),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from),
            user_unit_dir: yaac_hub::hub_service::LocalService::from_env(paths).map(|s| s.unit_dir),
            pid: std::process::id(),
            run: Arc::new(|program: &str, args: &[String]| crate::wsl_host_update::run(program, args, Some(COMMAND_TIMEOUT))),
            staged: Mutex::new(None),
        })
    }

    fn systemctl(&self, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = self.unit.scope.systemctl().iter().chain(args).map(|s| (*s).to_owned()).collect();
        (self.run)("systemctl", &args)
    }

    /// The unit's restart policy, once it is known that this process is its main process.
    fn restart_policy(&self) -> Result<String, String> {
        let unit = &self.unit.name;
        let shown = self.systemctl(&["show", "--property=MainPID", "--property=Restart", unit])
            .map_err(|e| format!("systemd did not say how {unit} runs: {e}"))?;
        let value = |key: &str| shown.lines().find_map(|l| l.strip_prefix(key)).map(str::trim);
        if value("MainPID=") != Some(&self.pid.to_string()) {
            return Err(format!("This hub is not the main process of {unit}, so it cannot restart on a new build."));
        }
        Ok(value("Restart=").unwrap_or_default().to_owned())
    }

    /// The unit starts the hub again when it exits with status 75: already, or after a runtime
    /// drop-in for a user unit. Only the restart policy is touched (never `KillMode`).
    fn ensure_restart(&self) -> Result<(), String> {
        let unit = self.unit.name.clone();
        if su::restarts_on_failure(&self.restart_policy()?) {
            return Ok(());
        }
        let runtime = match (self.unit.scope, &self.runtime_dir) {
            (Scope::System, _) => return Err(format!(
                "The hub's system service {unit} does not restart on failure, so it would not start the new build. Add Restart=on-failure to it, or update the hub by hand."
            )),
            (Scope::User, None) => return Err("XDG_RUNTIME_DIR is not set, so the hub's user service cannot be told to restart.".into()),
            (Scope::User, Some(runtime)) => runtime,
        };
        let path = su::drop_in_path(runtime, &unit);
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(path.parent().unwrap_or(runtime))?;
            fs::write(&path, su::DROP_IN_TEXT)
        };
        write().map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
        self.systemctl(&["daemon-reload"]).map_err(|e| format!("systemctl --user daemon-reload failed: {e}"))?;
        if su::restarts_on_failure(&self.restart_policy()?) {
            Ok(())
        } else {
            Err(format!("{unit} still does not restart on failure after {}.", path.display()))
        }
    }
}

impl ServiceInstaller {
    /// The unit's effective `KillMode` keeps the agents running when the hub exits (P450):
    /// checked before downloading and again right before the swap.
    fn require_kill_mode(&self) -> Result<(), String> {
        let unit = &self.unit.name;
        let shown = self.systemctl(&["show", "--property=KillMode", unit]).map_err(|e| format!("systemd did not say how {unit} stops: {e}"))?;
        if hs::kill_mode_keeps_agents(&shown) {
            return Ok(());
        }
        let fix = match self.unit.scope {
            Scope::User => "Run `yaac hub-service-migrate` on that computer, or add KillMode=process to it.",
            Scope::System => "Add KillMode=process to it.",
        };
        Err(format!("{unit} would stop the running agents when the hub restarts ({}). {fix}", shown.trim()))
    }

    /// The external rollback (P455): the checker script is written from this (old) build, and a
    /// user unit that lacks its hooks gets them from a drop-in. A system unit YAAC installed
    /// carries them already; an older one keeps only the new build's own check.
    fn ensure_guard(&self) -> Result<(), String> {
        hs::write_guard(&self.bin).map_err(|e| format!("Cannot write the hub's rollback checker in {}: {e}", self.bin.display()))?;
        let unit = self.unit.name.clone();
        let shown = || self.systemctl(&["show", "--property=ExecStartPre", "--property=OnFailure", &unit]);
        if shown().is_ok_and(|s| hs::has_guard(&s)) {
            return Ok(());
        }
        let (Scope::User, Some(dir)) = (self.unit.scope, &self.user_unit_dir) else {
            eprintln!("yaac hub: {unit} has no rollback checker; only the new build's own check guards this update");
            return Ok(());
        };
        let data = self.data.to_string_lossy();
        let dropins = dir.join(format!("{unit}.d"));
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(&dropins)?;
            fs::write(dir.join(hs::ROLLBACK_UNIT), hs::rollback_unit(&data, Scope::User, None))?;
            fs::write(dropins.join(hs::GUARD_DROP_IN), hs::guard_drop_in(&data))
        };
        write().map_err(|e| format!("Cannot add the rollback checker to {unit}: {e}"))?;
        self.systemctl(&["daemon-reload"]).map_err(|e| format!("systemctl --user daemon-reload failed: {e}"))?;
        if shown().is_ok_and(|s| hs::has_guard(&s)) {
            Ok(())
        } else {
            Err(format!("The rollback checker is not effective on {unit} after {}.", dropins.join(hs::GUARD_DROP_IN).display()))
        }
    }
}

impl HostInstaller for ServiceInstaller {
    fn restarts_hub(&self) -> bool {
        true
    }

    fn find(&self, build: &str) -> Result<HostRelease, String> {
        let policy = self.restart_policy()?;
        if self.unit.scope == Scope::System && !su::restarts_on_failure(&policy) {
            return Err(format!(
                "The hub's system service {} does not restart on failure, so it would not start the new build. Add Restart=on-failure to it, or update the hub by hand.",
                self.unit.name
            ));
        }
        self.require_kill_mode()?;
        let manifest = updater::find_manifest(&self.config, build)?;
        let hub = updater::hub_from_manifest(&manifest, std::env::consts::ARCH)?;
        Ok(HostRelease { build: build.to_owned(), size: hub.size, detail: Box::new(LinuxRelease { hub }) })
    }

    fn download(&self, release: &HostRelease, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
        let hub = &release.detail.downcast_ref::<LinuxRelease>().ok_or("not a release this updater found")?.hub;
        if self.config.https_only && !hub.url.starts_with("https://") {
            return Err("The hub's address is not HTTPS.".into());
        }
        // Next to the binary it replaces, so the swap is a rename on one file system.
        let staged = tempfile::Builder::new().prefix(".yaac-update-").tempfile_in(&self.bin)
            .map_err(|e| format!("Cannot stage the new hub in {}: {e}", self.bin.display()))?;
        let sha = updater::fetch(&self.config, &hub.url, hub.size, staged.path(), progress)?;
        if sha != hub.sha256 {
            return Err("The downloaded hub does not match the release's SHA-256.".into());
        }
        // Closed before it runs: Linux refuses to execute a file open for writing (ETXTBSY).
        let staged = staged.into_temp_path();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Cannot make the new hub executable: {e}"))?;
        let path = staged.to_str().ok_or("The staged hub's path is not UTF-8.")?;
        let version = (self.run)(path, &["--version".to_owned()]).map_err(|e| format!("The new hub did not run: {e}"))?;
        if version.trim() != format!("yaac {}", release.build) {
            return Err(format!("The downloaded hub reported {version:?}, expected YAAC {}.", release.build));
        }
        let next = self.bin.join(su::STAGED);
        let _ = fs::remove_file(&next);
        staged.persist_noclobber(&next).map_err(|e| format!("Cannot stage bin/{}: {e}", su::STAGED))?;
        *self.staged.lock().map_err(|_| "the updater failed")? = Some(Staged(next));
        Ok(())
    }

    fn install(&self, release: &HostRelease) -> Result<(), String> {
        self.install_op(release, &OpId::new(format!("update-{}", su::now_ms())))
    }

    fn install_op(&self, release: &HostRelease, op: &OpId) -> Result<(), String> {
        let hub = &release.detail.downcast_ref::<LinuxRelease>().ok_or("not a release this updater found")?.hub;
        let staged = self.staged.lock().map_err(|_| "the updater failed")?.take().ok_or("The update was not downloaded.")?;
        if !updater::hash_file(&staged.0).is_ok_and(|(sha, size)| size == hub.size && sha == hub.sha256) {
            return Err(format!("The verified download at {} changed on disk; it was deleted.", staged.0.display()));
        }
        self.ensure_restart()?;
        self.require_kill_mode()?;
        self.ensure_guard()?;
        // Before anything changes: whatever happens next is finished or known to be uncertain.
        let record = Record {
            op_id: op.clone(), from: self.own.clone(), to: release.build.clone(), scope: self.unit.scope,
            unit: self.unit.name.clone(), state: State::Restarting, at_ms: su::now_ms(), message: None,
        };
        su::write_record(&self.data, &record).map_err(|e| format!("Cannot record the update in {}: {e}", self.data.display()))?;
        if let Err(e) = su::swap(&self.bin, &staged.0) {
            let message = format!("The new hub could not replace bin/yaac: {e}");
            let _ = su::write_record(&self.data, &record.moved(State::Failed, Some(message.clone())));
            return Err(message);
        }
        Ok(())
    }
}

/// What `yaac hub` does before it runs, about the last update of its binary.
pub(crate) enum Startup {
    /// Run the hub; check that it answers (the new build); tell clients how a failed update
    /// ended.
    Run { guard: Option<su::Guard>, report: Option<HostUpdateProgress> },
    /// Rolled back: exit so that the unit starts the previous binary.
    Exit(ExitCode),
}

/// Reads `<data>/hub-update.json` and acts on it ([`su::at_start`]).
pub(crate) fn at_start(paths: &yaac_hub::HubPaths, own: &str) -> Startup {
    let (data, bin) = (&paths.data_dir, paths.data_dir.join("bin"));
    let record = match su::read_record(data) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("yaac hub: cannot read {}: {e}", data.join(su::RECORD_FILE).display());
            return Startup::Run { guard: None, report: None };
        }
    };
    let before = record.clone();
    // The service's checker rolled this update back before the old build started (P455).
    let record = match (&record, hs::GuardNote::read(data)) {
        (Some(r), Some(note)) => hs::apply_guard_note(r, &note).or(record),
        _ => record,
    };
    match su::at_start(record, own) {
        Start::Nothing => Startup::Run { guard: None, report: None },
        Start::Check(r) => {
            if let Err(e) = su::write_record(data, &r) {
                eprintln!("yaac hub: cannot record the update check: {e}");
            }
            Startup::Run { guard: Some(su::Guard::new(data.clone(), bin, r)), report: None }
        }
        Start::RollBack(r) => match su::roll_back(&bin) {
            Ok(()) => {
                let _ = su::write_record(data, &r);
                eprintln!("yaac hub: {}", r.message.as_deref().unwrap_or("rolled back"));
                Startup::Exit(ExitCode::from(su::RESTART_EXIT))
            }
            Err(e) => {
                let message = format!("YAAC build {own} stopped before it answered, and going back to the previous build failed ({e}).");
                let failed = r.moved(State::Failed, Some(message));
                let _ = su::write_record(data, &failed);
                Startup::Run { guard: None, report: su::report(&failed, su::now_ms()) }
            }
        },
        Start::Report(r) => {
            if before.as_ref() != Some(&r) {
                let _ = su::write_record(data, &r);
            }
            Startup::Run { guard: None, report: su::report(&r, su::now_ms()) }
        }
    }
}

/// Starts the check that the new build answers on `socket`; a rollback ends the process with
/// status 75 so that the unit starts the previous binary.
#[allow(clippy::exit, reason = "the hub runs on the main thread; only systemd can start the binary it was rolled back to")]
pub(crate) fn start_check(guard: su::Guard, socket: PathBuf, own: &str, wsl: Option<Arc<crate::wsl_host_update::WslHostInstaller>>) {
    let started = su::spawn_check(guard, socket, own.to_owned(), su::CHECK_WITHIN, move |checked| {
        // Best effort on rollback: never wait for another installation's record writer.
        // A subsequent new hub also reconciles under its startup lock.
        if let Some(installer) = wsl {
            installer.settle_service_record();
        }
        match checked {
            su::Checked::RolledBack => {
                eprintln!("yaac hub: the new build did not answer; going back to the previous one");
                std::process::exit(i32::from(su::RESTART_EXIT));
            }
            su::Checked::Failed(why) => eprintln!("yaac hub: {why}"),
            su::Checked::Settled | su::Checked::Succeeded => {}
        }
    });
    if let Err(e) = started {
        eprintln!("yaac hub: cannot check the new build: {e}");
    }
}

/// The hub stopped while the new build was still being checked.
pub(crate) fn after_run(guard: &su::Guard, result: &Result<yaac_hub::HubExit, yaac_hub::HubError>) -> Option<ExitCode> {
    if !guard.pending() {
        return None;
    }
    match result {
        Err(yaac_hub::HubError::AlreadyRunning(_)) => {
            guard.another_hub();
            None
        }
        Err(e) => match guard.fail(&format!("stopped before it answered ({e})")) {
            su::Checked::RolledBack => Some(ExitCode::from(su::RESTART_EXIT)),
            _ => None,
        },
        // Stopped (a signal, idle) before the check ran: the next start of this build rolls back.
        Ok(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::tests::{serve, sha};

    const OLD: &str = "0.1.0+1063";
    const NEW: &str = "0.1.0+1066";

    struct Fixture {
        root: tempfile::TempDir,
        installer: ServiceInstaller,
        calls: Arc<Mutex<Vec<String>>>,
    }

    /// `restart`: what `systemctl show` says before and after a daemon-reload.
    fn fixture(scope: Scope, restart: [&'static str; 2], version: &'static str) -> Fixture {
        fixture_with(scope, restart, version, "process")
    }

    fn fixture_with(scope: Scope, restart: [&'static str; 2], version: &'static str, kill_mode: &'static str) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let bin = data.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("yaac"), b"old hub").unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (log, reloaded) = (calls.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let data_dir = data.clone();
        let run = Arc::new(move |program: &str, args: &[String]| -> Result<String, String> {
            if args == ["--version"] {
                assert_eq!(fs::metadata(program).unwrap().permissions().mode() & 0o777, 0o755);
                assert!(!data_dir.join(su::RECORD_FILE).exists(), "nothing is recorded before the new build is tried");
                return Ok(version.into());
            }
            assert_eq!(program, "systemctl");
            log.lock().unwrap().push(args.join(" "));
            if args.last().is_some_and(|a| a == "daemon-reload") {
                reloaded.store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(String::new());
            }
            if args.iter().any(|a| a == "--property=KillMode") {
                return Ok(format!("KillMode={kill_mode}\n"));
            }
            if args.iter().any(|a| a == "--property=ExecStartPre") {
                let guarded = data_dir.parent().unwrap().join("units/yaac-hub.service.d").join(hs::GUARD_DROP_IN).exists();
                return Ok(if guarded { "ExecStartPre={ argv[]=/bin/sh /d/bin/yaac-hub-guard pre /d }\nOnFailure=yaac-hub-rollback.service\n".into() } else { "ExecStartPre=\nOnFailure=\n".into() });
            }
            let policy = restart[usize::from(reloaded.load(std::sync::atomic::Ordering::SeqCst))];
            Ok(format!("MainPID=4242\nRestart={policy}\n"))
        });
        let installer = ServiceInstaller {
            config: Config { https_only: false, ..Config::github(data.join("updates")) },
            data: data.clone(),
            bin,
            unit: Unit { scope, name: "yaac-hub.service".into() },
            own: OLD.into(),
            runtime_dir: Some(root.path().join("run")),
            user_unit_dir: Some(root.path().join("units")),
            pid: 4242,
            run,
            staged: Mutex::new(None),
        };
        Fixture { root, installer, calls }
    }

    impl Fixture {
        fn release(&self, server: &crate::updater::tests::Server, digest: Option<String>) -> HostRelease {
            let hub = HubAsset { url: format!("{}/hub", server.base), sha256: digest.unwrap_or_else(|| sha(b"new hub")), size: 7 };
            HostRelease { build: NEW.into(), size: 7, detail: Box::new(LinuxRelease { hub }) }
        }

        fn bin(&self, name: &str) -> Option<Vec<u8>> {
            fs::read(self.installer.bin.join(name)).ok()
        }

        fn record(&self) -> Option<Record> {
            su::read_record(&self.installer.data).unwrap()
        }

        fn drop_in(&self) -> PathBuf {
            su::drop_in_path(&self.root.path().join("run"), "yaac-hub.service")
        }
    }

    fn server() -> crate::updater::tests::Server {
        serve(|_| vec![("/hub".into(), 200, b"new hub".to_vec())])
    }

    #[test]
    fn a_user_unit_is_staged_verified_recorded_swapped_and_given_a_restart_policy() {
        let f = fixture(Scope::User, ["no", "on-failure"], "yaac 0.1.0+1066");
        let server = server();
        let release = f.release(&server, None);
        let mut progress = Vec::new();
        f.installer.download(&release, &mut |done, total| progress.push((done, total))).unwrap();
        assert_eq!(progress.last(), Some(&(7, 7)));
        assert_eq!(f.bin("yaac.new").as_deref(), Some(&b"new hub"[..]));
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"old hub"[..]), "nothing changes before install");

        f.installer.install_op(&release, &OpId::new("op-1".to_owned())).unwrap();
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"new hub"[..]));
        assert_eq!(f.bin("yaac.prev").as_deref(), Some(&b"old hub"[..]));
        assert_eq!(f.bin("yaac.new"), None);
        let r = f.record().unwrap();
        assert_eq!((r.state, r.from.as_str(), r.to.as_str(), r.scope, r.op_id.as_str()), (State::Restarting, OLD, NEW, Scope::User, "op-1"));
        assert_eq!(fs::read_to_string(f.drop_in()).unwrap(), su::DROP_IN_TEXT);
        assert_eq!(*f.calls.lock().unwrap(), [
            "--user show --property=MainPID --property=Restart yaac-hub.service",
            "--user daemon-reload",
            "--user show --property=MainPID --property=Restart yaac-hub.service",
            "--user show --property=KillMode yaac-hub.service",
            "--user show --property=ExecStartPre --property=OnFailure yaac-hub.service",
            "--user daemon-reload",
            "--user show --property=ExecStartPre --property=OnFailure yaac-hub.service",
        ]);
        // The external rollback: the checker from this (old) build, and the hooks on the unit.
        assert_eq!(fs::read_to_string(f.installer.bin.join(hs::GUARD_FILE)).unwrap(), hs::GUARD_SCRIPT);
        let data = f.installer.data.to_string_lossy().into_owned();
        let units = f.root.path().join("units");
        assert_eq!(fs::read_to_string(units.join("yaac-hub.service.d").join(hs::GUARD_DROP_IN)).unwrap(), hs::guard_drop_in(&data));
        assert_eq!(fs::read_to_string(units.join(hs::ROLLBACK_UNIT)).unwrap(), hs::rollback_unit(&data, Scope::User, None));
    }

    #[test]
    fn a_unit_whose_kill_mode_would_stop_the_agents_is_refused_before_the_download_and_the_swap() {
        let f = fixture_with(Scope::User, ["on-failure", "on-failure"], "yaac 0.1.0+1066", "control-group");
        let e = f.installer.find(NEW).err().unwrap();
        assert!(e.contains("would stop the running agents") && e.contains("hub-service-migrate"), "{e}");
        let server = server();
        let release = f.release(&server, None);
        f.installer.download(&release, &mut |_, _| {}).unwrap();
        let e = f.installer.install_op(&release, &OpId::new("op-k".to_owned())).unwrap_err();
        assert!(e.contains("KillMode=process"), "{e}");
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"old hub"[..]));
        assert!(f.record().is_none(), "refused before anything was recorded");
    }

    #[test]
    fn the_old_build_reports_what_the_services_checker_rolled_back() {
        let root = tempfile::tempdir().unwrap();
        let paths = yaac_hub::HubPaths::under(root.path());
        fs::create_dir_all(paths.data_dir.join("bin")).unwrap();
        let record = Record {
            op_id: OpId::new("op-g".to_owned()), from: OLD.into(), to: NEW.into(), scope: Scope::User,
            unit: "yaac-hub.service".into(), state: State::Restarting, at_ms: su::now_ms(), message: None,
        };
        su::write_record(&paths.data_dir, &record).unwrap();
        fs::write(paths.data_dir.join(hs::GUARD_NOTE), "op=op-g\nstarts=2\nrolledBack=did not start or stopped before it answered\n").unwrap();
        let Startup::Run { guard: None, report: Some(report) } = at_start(&paths, OLD) else { panic!("reported") };
        assert!(report.message.unwrap().contains("build 1066 did not start or stopped before it answered, so the hub's service went back to build 1063"));
        assert_eq!(su::read_record(&paths.data_dir).unwrap().unwrap().state, State::RolledBack);
    }

    #[test]
    fn a_system_unit_that_restarts_on_failure_is_used_as_it_is() {
        let f = fixture(Scope::System, ["on-failure", "on-failure"], "yaac 0.1.0+1066");
        let server = server();
        let release = f.release(&server, None);
        f.installer.download(&release, &mut |_, _| {}).unwrap();
        f.installer.install_op(&release, &OpId::new("op-2".to_owned())).unwrap();
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"new hub"[..]));
        assert!(!f.drop_in().exists());
        assert_eq!(*f.calls.lock().unwrap(), [
            "show --property=MainPID --property=Restart yaac-hub.service",
            "show --property=KillMode yaac-hub.service",
            "show --property=ExecStartPre --property=OnFailure yaac-hub.service",
        ]);
        assert_eq!(f.record().unwrap().scope, Scope::System);
    }

    #[test]
    fn a_system_unit_without_a_restart_policy_or_another_main_process_is_refused_before_the_download() {
        let f = fixture(Scope::System, ["no", "no"], "yaac 0.1.0+1066");
        let e = f.installer.find(NEW).err().unwrap();
        assert!(e.contains("Restart=on-failure"), "{e}");
        let mut f = fixture(Scope::User, ["on-failure", "on-failure"], "yaac 0.1.0+1066");
        f.installer.pid = 1;
        let e = f.installer.find(NEW).err().unwrap();
        assert!(e.contains("not the main process"), "{e}");
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"old hub"[..]));
        assert!(f.record().is_none());
    }

    #[test]
    fn a_bad_digest_a_wrong_build_or_a_changed_download_changes_nothing() {
        for (digest, version, why) in [(Some("0".repeat(64)), "yaac 0.1.0+1066", "SHA-256"), (None, "yaac 0.1.0+1064", "reported")] {
            let f = fixture(Scope::User, ["on-failure", "on-failure"], version);
            let server = server();
            let e = f.installer.download(&f.release(&server, digest), &mut |_, _| {}).unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(fs::read_dir(&f.installer.bin).unwrap().count(), 1, "only bin/yaac is left");
            assert!(f.record().is_none());
        }
        let f = fixture(Scope::User, ["on-failure", "on-failure"], "yaac 0.1.0+1066");
        let server = server();
        let release = f.release(&server, None);
        f.installer.download(&release, &mut |_, _| {}).unwrap();
        fs::write(f.installer.bin.join("yaac.new"), b"tampere").unwrap();
        let e = f.installer.install_op(&release, &OpId::new("op-3".to_owned())).unwrap_err();
        assert!(e.contains("changed on disk"), "{e}");
        assert_eq!(f.bin("yaac").as_deref(), Some(&b"old hub"[..]));
        assert_eq!(f.bin("yaac.new"), None);
        assert!(f.record().is_none(), "refused before anything was recorded");
    }

    #[test]
    fn the_new_build_checks_itself_and_a_second_start_rolls_back() {
        let root = tempfile::tempdir().unwrap();
        let paths = yaac_hub::HubPaths::under(root.path());
        let bin = paths.data_dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("yaac"), b"new hub").unwrap();
        fs::write(bin.join("yaac.prev"), b"old hub").unwrap();
        let record = Record {
            op_id: OpId::new("op-4".to_owned()), from: OLD.into(), to: NEW.into(), scope: Scope::User,
            unit: "yaac-hub.service".into(), state: State::Restarting, at_ms: su::now_ms(), message: None,
        };
        su::write_record(&paths.data_dir, &record).unwrap();
        // No update for the old build in a Restarting record is a report, not a check.
        let Startup::Run { guard: Some(guard), report: None } = at_start(&paths, NEW) else { panic!("the new build checks") };
        assert!(guard.pending());
        assert_eq!(su::read_record(&paths.data_dir).unwrap().unwrap().state, State::Checking);
        // It stopped before it answered; systemd starts it again: back to the old build.
        let Startup::Exit(_) = at_start(&paths, NEW) else { panic!("rolled back") };
        assert_eq!(fs::read(bin.join("yaac")).unwrap(), b"old hub");
        let rolled = su::read_record(&paths.data_dir).unwrap().unwrap();
        assert_eq!(rolled.state, State::RolledBack);
        // The old build starts and reports it to every client.
        let Startup::Run { guard: None, report: Some(report) } = at_start(&paths, OLD) else { panic!("reported") };
        assert_eq!((report.build.as_str(), report.phase.as_str()), (NEW, "failed"));
        assert!(report.message.unwrap().contains("went back to build 1063"));
        // An error the hub stops with while checking rolls back at once.
        fs::write(bin.join("yaac"), b"new hub").unwrap();
        fs::write(bin.join("yaac.prev"), b"old hub").unwrap();
        let guard = su::Guard::new(paths.data_dir.clone(), bin.clone(), record.moved(State::Checking, None));
        let failed: Result<yaac_hub::HubExit, _> = Err(yaac_hub::HubError::Runtime(std::io::Error::other("boom")));
        assert!(after_run(&guard, &failed).is_some());
        assert_eq!(fs::read(bin.join("yaac")).unwrap(), b"old hub");
    }
}
