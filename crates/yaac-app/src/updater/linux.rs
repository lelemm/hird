//! Linux desktop installation (P436). A release archive is verified before it is staged,
//! and staged again from the verified archive before replacing the executable.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use rustix::fs::{Access, AtFlags, CWD, FlockOperation, accessat, flock};
use tempfile::{NamedTempFile, TempDir};

use super::{Config, Found, INSTALL_LOG, PENDING, Pending, PendingRead, StartDecision};
use super::{decide_start, fetch, hex, read_pending};
use sha2::{Digest, Sha256};
use yaac_core::update::{Artifact, Manifest};

pub(crate) const PACKAGE_MANAGED: &str = "Updates come from your package manager.";
const ROOT: &str = "yaac-linux-x86_64";
const ARCHIVE: &str = "yaac-linux-x86_64.tar.gz";
const COMPONENT: &str = "desktop-linux-x86_64";
const RESTART: &str = "YAAC_LINUX_UPDATE_RESTART";

fn restart_marker(build: &str) -> String {
    format!("{}:{build}", std::process::id())
}

/// A startup flag such as --hub was already processed by the original window.
pub(super) fn is_restart(build: &str) -> bool {
    std::env::var(RESTART).is_ok_and(|value| value == restart_marker(build))
}

fn reexec(exe: &Path, build: &str) -> io::Error {
    // `exec` only returns on failure; retry briefly on ETXTBSY (see `check_version`).
    let mut tries = 0;
    loop {
        let e = Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env(RESTART, restart_marker(build))
            .exec();
        if e.raw_os_error() != Some(26) || tries >= 50 {
            return e;
        }
        tries += 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

pub(super) fn asset(manifest: &Manifest) -> Result<&Artifact, String> {
    manifest
        .artifacts
        .iter()
        .find(|a| a.component == COMPONENT && a.name == ARCHIVE && a.version == manifest.label())
        .ok_or_else(|| {
            format!(
                "YAAC {} has no Linux desktop archive for x86_64.",
                manifest.label()
            )
        })
}

#[derive(Clone, Debug)]
pub(super) struct Install {
    exe: PathBuf,
    device: u64,
    inode: u64,
    integration: Option<PathBuf>,
}

impl Install {
    pub(super) fn current() -> Result<Self, String> {
        if std::env::consts::ARCH != "x86_64" {
            return Err(
                "YAAC releases have no Linux desktop archive for this architecture.".into(),
            );
        }
        let exe =
            std::env::current_exe().map_err(|e| format!("Cannot find the YAAC executable: {e}"))?;
        let running = fs::metadata("/proc/self/exe")
            .map_err(|e| format!("Cannot inspect the YAAC executable: {e}"))?;
        let home = std::env::var_os("HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        let integration = home
            .filter(|home| exe == home.join(".local/bin/yaac"))
            .map(|home| {
                std::env::var_os("XDG_DATA_HOME")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local/share"))
            });
        let install = Self {
            exe,
            device: running.dev(),
            inode: running.ino(),
            integration,
        };
        install.check_path()?;
        Ok(install)
    }

    /// Two copies sharing an XDG profile each own their pending update and installation lock.
    pub(super) fn updates(&self, root: &Path) -> PathBuf {
        let hash = Sha256::digest(self.exe.as_os_str().as_bytes());
        root.join(format!("linux-{}", hex(&hash[..16])))
    }

    fn check_path(&self) -> Result<(), String> {
        let parent = self.exe.parent().ok_or(PACKAGE_MANAGED)?;
        let meta = fs::symlink_metadata(&self.exe).map_err(|_| PACKAGE_MANAGED)?;
        if !meta.is_file()
            || meta.mode() & 0o6000 != 0
            || meta.mode() & 0o222 == 0
            || accessat(CWD, &self.exe, Access::WRITE_OK, AtFlags::EACCESS).is_err()
            || accessat(
                CWD,
                parent,
                Access::WRITE_OK | Access::EXEC_OK,
                AtFlags::EACCESS,
            )
            .is_err()
        {
            return Err(PACKAGE_MANAGED.into());
        }
        if (meta.dev(), meta.ino()) != (self.device, self.inode) {
            return Err(
                "The YAAC executable changed since this window started. Open YAAC again.".into(),
            );
        }
        Ok(())
    }

    pub(super) fn at_start(&self, dir: &Path, running: &str) -> Option<String> {
        self.start_pending(dir, running, reexec)
    }

    fn start_pending(
        &self,
        dir: &Path,
        running: &str,
        exec: impl FnOnce(&Path, &str) -> io::Error,
    ) -> Option<String> {
        if yaac_core::update::build_number(running).is_none() || !dir.join(PENDING).exists() {
            return None;
        }
        let Ok(_lock) = lock(dir) else { return None };
        match decide_start(running, pending(dir), |p| super::verify(p)) {
            StartDecision::Start => None,
            StartDecision::Discard(why) => {
                eprintln!("yaac: dropping the downloaded update: {why}");
                discard(dir);
                None
            }
            StartDecision::Failed(message) => {
                discard(dir);
                Some(with_log(dir, &message))
            }
            StartDecision::Install(p) => {
                let error = self.attempt(dir, &p, exec);
                discard(dir);
                Some(error)
            }
        }
    }

    pub(super) fn restart(&self, dir: &Path, p: &Pending) -> String {
        let _lock = match lock(dir) {
            Ok(lock) => lock,
            Err(e) => return e,
        };
        if !matches!(pending(dir), PendingRead::Found(on_disk) if on_disk == *p && !on_disk.attempted)
        {
            return "The downloaded YAAC update changed on disk. Download it again.".into();
        }
        let error = self.attempt(dir, p, reexec);
        discard(dir);
        error
    }

    /// A successful exec never returns. The attempt is durable before any install writes.
    fn attempt(
        &self,
        dir: &Path,
        p: &Pending,
        exec: impl FnOnce(&Path, &str) -> io::Error,
    ) -> String {
        let result = (|| {
            write_pending(
                dir,
                &Pending {
                    attempted: true,
                    ..p.clone()
                },
            )
            .map_err(|e| format!("cannot mark the update attempted: {e}"))?;
            fs::write(
                dir.join(INSTALL_LOG),
                format!("Installing YAAC {} to {}\n", p.version, self.exe.display()),
            )
            .map_err(|e| format!("cannot open the update log: {e}"))?;
            // A second profile can have its own download folder but use this same binary.
            let executable = File::open(&self.exe)
                .map_err(|e| format!("cannot open the YAAC executable: {e}"))?;
            let _exe_lock = UpdateLock::acquire(executable)
                .map_err(|e| format!("cannot lock the YAAC executable: {e}"))?;
            self.check_path()?;
            if !super::verify(p) {
                return Err("the downloaded archive changed on disk".into());
            }
            let stage = stage(dir, &p.path, &p.version)?;
            #[cfg(feature = "hub")]
            crate::hubmode::migrate_user_service()?;
            self.replace(&stage)?;
            self.refresh_integration(stage.path(), dir);
            drop(stage);
            Err::<(), _>(format!(
                "could not restart YAAC: {}",
                exec(&self.exe, &p.version)
            ))
        })();
        let message = format!(
            "The update to YAAC {} could not finish: {}.",
            p.version,
            result.unwrap_err()
        );
        log(dir, &message);
        with_log(dir, &message)
    }

    /// The temporary executable is on the same file system as the running one. Rename leaves
    /// the old inode available to any process already running it.
    fn replace(&self, stage: &TempDir) -> Result<(), String> {
        self.check_path()?;
        let staged = stage.path();
        let result = (|| {
            let mut new =
                NamedTempFile::new_in(self.exe.parent().expect("checked executable path"))?;
            io::copy(&mut File::open(staged.join("yaac"))?, &mut new)?;
            let mode = fs::metadata(&self.exe)?.mode() & 0o777;
            new.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
            new.as_file().sync_all()?;
            new.persist(&self.exe)?;
            Ok::<(), io::Error>(())
        })();
        result.map_err(|e| format!("cannot replace {}: {e}", self.exe.display()))
    }

    fn refresh_integration(&self, stage: &Path, dir: &Path) {
        let Some(data) = &self.integration else {
            return;
        };
        for (name, relative) in [
            ("yaac.desktop", "applications/yaac.desktop"),
            ("yaac.svg", "icons/hicolor/scalable/apps/yaac.svg"),
        ] {
            let installed = data.join(relative);
            if !fs::symlink_metadata(&installed).is_ok_and(|m| m.is_file()) {
                continue;
            }
            if let Err(e) = refresh_asset(&stage.join(name), &installed, name == "yaac.desktop") {
                let message = format!("Could not refresh {}: {e}", installed.display());
                log(dir, &message);
                eprintln!("yaac: {message}");
            }
        }
    }
}

fn with_log(dir: &Path, message: &str) -> String {
    format!("{message} See {}.", dir.join(INSTALL_LOG).display())
}

fn log(dir: &Path, message: &str) {
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(INSTALL_LOG))
    {
        let _ = writeln!(file, "{message}");
    }
}

struct UpdateLock(File);

impl UpdateLock {
    fn acquire(file: File) -> io::Result<Self> {
        flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        Ok(Self(file))
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        // A concurrent fork can retain a copy of the descriptor until its child execs.
        // Unlock the shared file description when this operation ends.
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

fn lock(dir: &Path) -> Result<UpdateLock, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("update.lock"))
        .map_err(|e| format!("Cannot open the update lock in {}: {e}", dir.display()))?;
    UpdateLock::acquire(file).map_err(|e| format!("Cannot lock updates in {}: {e}", dir.display()))
}

fn pending(dir: &Path) -> PendingRead {
    match read_pending(dir) {
        PendingRead::Found(p) if p.path != dir.join(ARCHIVE) => {
            PendingRead::Invalid("not a Linux desktop archive".into())
        }
        p => p,
    }
}

fn write_pending(dir: &Path, p: &Pending) -> io::Result<()> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, p).map_err(io::Error::other)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(PENDING))?;
    File::open(dir)?.sync_all()
}

fn discard(dir: &Path) {
    let _ = fs::remove_file(dir.join(PENDING));
    let _ = fs::remove_file(dir.join(ARCHIVE));
}

pub(super) fn download(
    install: &Install,
    cfg: &Config,
    found: &Found,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Pending, String> {
    download_with(install, &cfg.dir, found, |size, path| {
        fetch(cfg, &found.installer_url, size, path, progress)
    })
}

fn download_with(
    install: &Install,
    dir: &Path,
    found: &Found,
    fetch_archive: impl FnOnce(u64, &Path) -> Result<String, String>,
) -> Result<Pending, String> {
    install.check_path()?;
    let asset = asset(&found.manifest)?;
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let _lock = lock(dir)?;
    let tmp = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    if fetch_archive(asset.size, tmp.path())? != asset.sha256 {
        return Err("the download does not match the release's SHA-256".into());
    }
    let version = found.manifest.label();
    let _stage = stage(dir, tmp.path(), &version)?;
    let path = dir.join(ARCHIVE);
    discard(dir);
    tmp.persist(&path).map_err(|e| e.to_string())?;
    let p = Pending {
        build: found.manifest.build,
        version,
        path,
        sha256: asset.sha256.clone(),
        size: asset.size,
        attempted: false,
    };
    if let Err(e) = write_pending(dir, &p) {
        discard(dir);
        return Err(format!("cannot write {PENDING}: {e}"));
    }
    Ok(p)
}

fn stage(dir: &Path, archive: &Path, build: &str) -> Result<TempDir, String> {
    let staging =
        tempfile::tempdir_in(dir).map_err(|e| format!("cannot create a staging directory: {e}"))?;
    unpack(archive, staging.path())
        .map_err(|e| format!("cannot extract the Linux desktop archive: {e}"))?;
    check_version(&staging.path().join("yaac"), build)?;
    Ok(staging)
}

fn unpack(archive: &Path, dir: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        if path == Path::new(ROOT) && entry.header().entry_type().is_dir() {
            continue;
        }
        let name = path.strip_prefix(ROOT).ok().and_then(|p| p.to_str());
        let (name, limit, mode) = match name {
            Some("yaac") => ("yaac", 1024 * 1024 * 1024, 0o755),
            Some("yaac.desktop") => ("yaac.desktop", 1024 * 1024, 0o644),
            Some("yaac.svg") => ("yaac.svg", 1024 * 1024, 0o644),
            // These are for manual installs. The updater has its own replacement path.
            Some("install.sh" | "uninstall.sh")
                if entry.header().entry_type().is_file() && entry.size() <= 1024 * 1024 => continue,
            _ => return Err(io::Error::other(format!("unexpected path in the archive: {}", path.display()))),
        };
        if !entry.header().entry_type().is_file() || entry.size() > limit {
            return Err(io::Error::other(format!("invalid archive entry {name}")));
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))?;
        io::copy(&mut entry, &mut file)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    for name in ["yaac", "yaac.desktop", "yaac.svg"] {
        if !dir.join(name).is_file() {
            return Err(io::Error::other(format!(
                "{name} is missing from the archive"
            )));
        }
    }
    Ok(())
}

fn check_version(exe: &Path, build: &str) -> Result<(), String> {
    let mut out = tempfile::tempfile().map_err(|e| e.to_string())?;
    // A file just written can briefly be "Text file busy" (ETXTBSY): a process another
    // thread forks at that moment inherits the write descriptor until it execs. Retry the
    // spawn for a short while rather than failing the update (seen in the full test run).
    let mut tries = 0;
    let mut child = loop {
        let spawned = Command::new(exe)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(out.try_clone().map_err(|e| e.to_string())?)
            .spawn();
        match spawned {
            Ok(child) => break child,
            Err(e) if e.raw_os_error() == Some(26) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("cannot run the staged YAAC --version: {e}")),
        }
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the staged YAAC --version timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    use std::io::Seek;
    out.rewind().map_err(|e| e.to_string())?;
    let mut version = String::new();
    out.take(1024)
        .read_to_string(&mut version)
        .map_err(|e| e.to_string())?;
    if !status.success() || version.trim_end_matches(['\r', '\n']) != format!("yaac {build}") {
        return Err(format!(
            "expected yaac {build} from the staged executable, got {version:?} ({status})"
        ));
    }
    Ok(())
}

fn refresh_asset(source: &Path, installed: &Path, launcher: bool) -> io::Result<()> {
    let mut content = fs::read(source)?;
    if launcher {
        // The installation guide lets users set an absolute Exec path.
        let old = fs::read_to_string(installed)?;
        if let Some(exec) = old.lines().find(|line| line.starts_with("Exec=")) {
            let new = String::from_utf8(content).map_err(io::Error::other)?;
            if let Some(default) = new.lines().find(|line| line.starts_with("Exec=")) {
                content = new.replacen(default, exec, 1).into_bytes();
            } else {
                content = new.into_bytes();
            }
        }
    }
    let mut file = NamedTempFile::new_in(installed.parent().expect("desktop asset has a parent"))?;
    file.write_all(&content)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    file.persist(installed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::tests::{serve, sha};
    use crate::updater::{
        CaptionAction, DesktopInstall, Phase, Updater, check_asset, run_worker,
        save_download,
    };

    fn install(root: &Path) -> Install {
        let exe = root.join("bin/yaac");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"old executable").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o750)).unwrap();
        let meta = fs::metadata(&exe).unwrap();
        Install {
            exe,
            device: meta.dev(),
            inode: meta.ino(),
            integration: Some(root.join("share")),
        }
    }

    fn archive(build: u64) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, bytes) in [
            (
                "yaac",
                format!("#!/bin/sh\nprintf '%s\\n' 'yaac 0.1.0+{build}'\n"),
            ),
            (
                "yaac.desktop",
                "[Desktop Entry]\nName=YAAC\nExec=yaac\n".to_owned(),
            ),
            ("yaac.svg", "<svg/>".to_owned()),
            ("install.sh", "#!/bin/sh\nexit 99\n".to_owned()),
            ("uninstall.sh", "#!/bin/sh\nexit 99\n".to_owned()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(bytes.len() as u64);
            tar.append_data(&mut header, format!("{ROOT}/{name}"), bytes.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn published_archive_skips_manual_scripts() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join(ARCHIVE);
        fs::write(&package, archive(1080)).unwrap();
        let staged = tempfile::tempdir().unwrap();
        unpack(&package, staged.path()).unwrap();
        assert!(staged.path().join("yaac").is_file());
        assert!(!staged.path().join("install.sh").exists());
        assert!(!staged.path().join("uninstall.sh").exists());
    }

    fn manifest(base: &str, build: u64, bytes: &[u8]) -> Manifest {
        let mut manifest = Manifest::parse(include_str!(
            "../../../../scripts/testdata/manifest.sample.json"
        ))
        .unwrap();
        manifest.build = build;
        let version = manifest.label();
        manifest.artifacts.push(Artifact {
            name: ARCHIVE.into(),
            component: COMPONENT.into(),
            version,
            size: bytes.len() as u64,
            sha256: sha(bytes),
            url: format!("{base}/archive/{build}"),
        });
        manifest
    }

    #[test]
    fn finishing_an_operation_releases_the_lock_with_an_inherited_descriptor_open() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock(dir.path()).unwrap();
        let inherited = held.0.try_clone().unwrap();
        assert!(lock(dir.path()).is_err());
        drop(held);
        let _next = lock(dir.path()).unwrap();
        drop(inherited);
    }

    #[test]
    fn verifies_download_size_hash_and_staged_version_before_publishing_pending() {
        let root = tempfile::tempdir().unwrap();
        let install = install(root.path());
        let bytes = archive(9);
        let dir = root.path().join("updates");
        let manifest = manifest("https://example.invalid", 9, &bytes);
        let mut found = Found {
            installer_url: asset(&manifest).unwrap().url.clone(),
            manifest,
        };
        let download = |found: &Found| {
            download_with(&install, &dir, found, |size, path| {
                save_download(bytes.as_slice(), size, path, &mut |_, _| {})
            })
        };
        let index = found.manifest.artifacts.len() - 1;
        found.manifest.artifacts[index].size += 1;
        let error = download(&found).unwrap_err();
        assert!(error.contains("ended early"), "{error}");
        found.manifest.artifacts[index].size -= 1;
        found.manifest.artifacts[index].sha256 = sha(b"wrong archive");
        let error = download(&found).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        found.manifest.artifacts[index].sha256 = sha(&bytes);
        found.manifest.build = 10;
        found.manifest.artifacts[index].version = "0.1.0+10".into();
        let error = download(&found).unwrap_err();
        assert!(error.contains("expected yaac 0.1.0+10"), "{error}");
        assert!(matches!(pending(&dir), PendingRead::Missing));
        assert!(!dir.join(ARCHIVE).exists());

        found.manifest.build = 9;
        found.manifest.artifacts[index].version = "0.1.0+9".into();
        let update = download(&found).unwrap();
        assert!(matches!(pending(&dir), PendingRead::Found(p) if p == update));
        assert_eq!(fs::read(&update.path).unwrap(), bytes);
    }

    #[test]
    fn startup_attempt_marks_pending_then_atomically_replaces_the_executable_and_assets() {
        let root = tempfile::tempdir().unwrap();
        let install = install(root.path());
        let mut running = File::open(&install.exe).unwrap();
        let share = install.integration.as_ref().unwrap();
        let desktop = share.join("applications/yaac.desktop");
        let icon = share.join("icons/hicolor/scalable/apps/yaac.svg");
        fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        fs::create_dir_all(icon.parent().unwrap()).unwrap();
        fs::write(&desktop, "Exec=/home/me/.local/bin/yaac\n").unwrap();
        fs::write(&icon, "old icon").unwrap();
        let dir = root.path().join("updates");
        fs::create_dir(&dir).unwrap();
        let bytes = archive(9);
        let update = Pending {
            build: 9,
            version: "0.1.0+9".into(),
            path: dir.join(ARCHIVE),
            sha256: sha(&bytes),
            size: bytes.len() as u64,
            attempted: false,
        };
        fs::write(&update.path, bytes).unwrap();
        write_pending(&dir, &update).unwrap();

        let error = install
            .start_pending(&dir, "0.1.0+8", |path, build| {
                assert_eq!(path, install.exe);
                assert!(matches!(pending(&dir), PendingRead::Found(p) if p.attempted));
                assert_ne!(fs::metadata(path).unwrap().ino(), install.inode);
                assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o750);
                assert_eq!(build, "0.1.0+9");
                check_version(path, build).unwrap();
                let mut old = String::new();
                running.read_to_string(&mut old).unwrap();
                assert_eq!(old, "old executable");
                io::Error::other("injected exec failure")
            })
            .unwrap();
        assert!(error.contains("install.log"));
        assert!(
            fs::read_to_string(dir.join(INSTALL_LOG))
                .unwrap()
                .contains("injected exec failure")
        );
        assert!(
            fs::read_to_string(desktop)
                .unwrap()
                .contains("Name=YAAC\nExec=/home/me/.local/bin/yaac")
        );
        assert_eq!(fs::read_to_string(icon).unwrap(), "<svg/>");
        assert!(
            install
                .start_pending(&dir, "0.1.0+8", |_, _| panic!("retried install"))
                .is_none()
        );
    }

    #[test]
    fn startup_reports_a_previously_attempted_update_once() {
        let root = tempfile::tempdir().unwrap();
        let install = install(root.path());
        let dir = root.path();
        let update = Pending {
            build: 9,
            version: "0.1.0+9".into(),
            path: dir.join(ARCHIVE),
            sha256: sha(b"unused"),
            size: 6,
            attempted: true,
        };
        write_pending(dir, &update).unwrap();
        assert!(
            install
                .start_pending(dir, "0.1.0+dev", |_, _| panic!("development install"))
                .is_none()
        );
        assert!(matches!(pending(dir), PendingRead::Found(p) if p == update));
        let launch = || install.start_pending(dir, "0.1.0+8", |_, _| panic!("retried install"));
        assert!(launch().unwrap().contains("install.log"));
        assert!(launch().is_none());
        assert_eq!(fs::read(&install.exe).unwrap(), b"old executable");
    }

    #[test]
    fn a_non_writable_executable_is_package_managed() {
        let root = tempfile::tempdir().unwrap();
        let install = install(root.path());
        fs::set_permissions(&install.exe, fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(install.check_path().unwrap_err(), PACKAGE_MANAGED);
    }

    #[test]
    fn remote_hub_offer_downloads_its_exact_asset_even_when_latest_is_newer() {
        let root = tempfile::tempdir().unwrap();
        let install = DesktopInstall::Linux(install(root.path()));
        let bytes = archive(9);
        let server = serve(|base| {
            let release = |build: u64| {
                serde_json::json!({
                "tag_name": format!("v0.1.0-build.{build}"),
                "assets": [
                    { "name": "manifest.json", "browser_download_url": format!("{base}/manifest/{build}") },
                    { "name": ARCHIVE, "browser_download_url": format!("{base}/archive/{build}") },
                ],
            }).to_string().into_bytes()
            };
            let manifest = |build| serde_json::to_vec(&manifest(base, build, &bytes)).unwrap();
            vec![
                ("/releases/latest".into(), 200, release(12)),
                ("/manifest/12".into(), 200, manifest(12)),
                ("/releases/tags/v0.1.0-build.9".into(), 200, release(9)),
                ("/manifest/9".into(), 200, manifest(9)),
                ("/archive/9".into(), 200, bytes.clone()),
            ]
        });
        let cfg = Config {
            latest_url: format!("{}/releases/latest", server.base),
            dir: root.path().join("updates"),
            https_only: false,
            timeout: Duration::from_secs(2),
        };
        let latest = check_asset(&cfg, &install, None).unwrap();
        assert_eq!(latest.manifest.build, 12);
        assert_eq!(latest.installer_url, format!("{}/archive/12", server.base));
        let mut updater = Updater::new(cfg, "0.1.0+8", None);
        updater.install = install;
        updater.phase = Phase::Available(latest);
        let (send, requests) = std::sync::mpsc::channel();
        updater.requests = Some(send);
        assert!(updater.follow_hub(Some("0.1.0+9"), false));
        let caption = updater.caption().unwrap();
        assert!(matches!(caption.action, Some(CaptionAction::Download)));
        assert_eq!(caption.tooltip, "Update YAAC (this window) to build 9");
        updater.download();
        assert!(matches!(updater.phase, Phase::Downloading { .. }));

        // Run the queued request to completion. Closing the sender also ends the worker
        // once the results have been delivered, with no timeout tied to the test machine.
        drop(updater.requests.take());
        run_worker(
            updater.cfg.as_ref().unwrap(),
            &updater.install,
            updater.build,
            &requests,
            Instant::now,
            |msg| {
                updater.tx.send(msg).unwrap();
            },
        );
        updater.poll();
        assert!(
            matches!(&updater.phase, Phase::Ready(p) if p.version == "0.1.0+9"),
            "{updater:?}"
        );
        assert!(matches!(
            updater.caption().unwrap().action,
            Some(CaptionAction::Install)
        ));
    }
}
