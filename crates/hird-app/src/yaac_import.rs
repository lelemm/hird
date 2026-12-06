//! Import an offline YAAC hub export. The marker fences hub startup across interruption.
use hird_hub::{HubLock, HubPaths, paths::ensure_private_dir};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const CONFIG: &[&str] = &["local-hub.json", "hubs.json", "display.json", "hub.json"];
pub(super) const DATA: &[&str] = &[
    "cache.sqlite",
    "relay.sqlite",
    "drafts.sqlite",
    "project-icons.sqlite",
    "housekeeping.sqlite",
    "ssh",
    "draft-blobs",
    "drafts.json",
    "moved.json",
    "remote-hubs",
];

pub(super) fn regular(path: &Path) -> io::Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    #[cfg(windows)]
    let link = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link || !(meta.is_dir() || meta.is_file()) {
        return Err(io::Error::other(format!(
            "unexpected linked or special entry {}",
            path.display()
        )));
    }
    Ok(meta)
}

fn digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().into())
}

fn collect(dir: &Path, relative: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let path = dir.join(relative);
    if regular(&path)?.is_file() {
        out.push(relative.into());
    } else {
        for child in path.read_dir()? {
            collect(dir, &relative.join(child?.file_name()), out)?;
        }
    }
    Ok(())
}

fn materialize(source: &Path, target: &Path, relative: &Path) -> io::Result<()> {
    let mut dest = target.to_owned();
    for component in relative.parent().unwrap_or(Path::new("")).iter() {
        dest.push(component);
        if dest.try_exists()? {
            regular(&dest)?;
        } else {
            ensure_private_dir(&dest)?;
        }
    }
    let dest = target.join(relative);
    let mut temp = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    if relative == Path::new("hub.json") {
        let mut json: serde_json::Value = serde_json::from_reader(fs::File::open(source)?)?;
        if let Some(records) = json["ssh"].as_array_mut() {
            for entry in records {
                if let Some(kind) = entry.pointer_mut("/record/kind") && *kind == "installedByYaac" {
                    *kind = "installedByHird".into();
                }
            }
        }
        if let Some(targets) = json["targets"].as_array_mut() {
            for target in targets {
                let transport = &mut target["transport"];
                if transport["kind"] == "windowsInterop" {
                    let exe = std::env::var_os("HIRD_WINDOWS_INTEROP_EXE").map(PathBuf::from)
                        .ok_or_else(|| io::Error::other("set HIRD_WINDOWS_INTEROP_EXE to the installed hird.exe path inside WSL"))?;
                    if !exe.is_absolute() || !exe.is_file() {
                        return Err(io::Error::other("Windows HIRD executable not found"));
                    }
                    transport["exe"] = serde_json::json!(exe);
                }
            }
        }
        serde_json::from_value::<hird_hub::settings::Settings>(json.clone())?;
        serde_json::to_writer(&mut temp, &json)?;
    } else {
        io::copy(&mut fs::File::open(source)?, &mut temp)?;
    }
    temp.as_file().sync_all()?;
    if dest.try_exists()? {
        if !regular(&dest)?.is_file() || digest(&dest)? != digest(temp.path())? {
            return Err(io::Error::other(format!("conflict at {}", dest.display())));
        }
    } else {
        temp.persist_noclobber(dest)?;
    }
    Ok(())
}

pub(crate) fn import(paths: &HubPaths, archive: &Path) -> io::Result<()> {
    import_profile(paths, archive, false)
}

// The desktop creates its renderer record before showing the restore offer.
pub(crate) fn import_profile(paths: &HubPaths, archive: &Path, keep_display: bool) -> io::Result<()> {
    let archive = archive.canonicalize()?;
    if archive.file_name() != Some("hub".as_ref()) {
        return Err(io::Error::other(
            "select the completed hub export directory",
        ));
    }
    let mut files = Vec::new();
    let mut hash = Sha256::new();
    for (section, allowed, target) in [
        ("config", CONFIG, &paths.config_dir),
        ("data", DATA, &paths.data_dir),
    ] {
        let src = archive.join(section);
        regular(&src)?;
        for entry in src.read_dir()? {
            let name = entry?.file_name();
            if !name.to_str().is_some_and(|n| allowed.contains(&n)) {
                return Err(io::Error::other("unexpected file in hub export"));
            }
        }
        for name in allowed {
            if keep_display && section == "config" && *name == "display.json" {
                continue;
            }
            let rel = Path::new(name);
            if src
                .join(rel)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }
            let mut entries = Vec::new();
            collect(&src, rel, &mut entries)?;
            entries.sort();
            for entry in entries {
                if section == "config" && entry.components().count() != 1 {
                    return Err(io::Error::other("invalid config entry"));
                }
                hash.update(section);
                hash.update([0]);
                hash.update(entry.as_os_str().as_encoded_bytes());
                hash.update([0]);
                hash.update(digest(&src.join(&entry))?);
                files.push((src.join(&entry), target, entry));
            }
        }
    }
    if files.is_empty() {
        return Err(io::Error::other("empty hub export"));
    }
    for dir in [&paths.config_dir, &paths.data_dir, &paths.runtime_dir] {
        ensure_private_dir(dir)?;
        if dir.canonicalize()?.starts_with(&archive) {
            return Err(io::Error::other("export overlaps destination"));
        }
    }
    let _lock = HubLock::acquire(&paths.lock_file()).map_err(io::Error::other)?;
    let marker = paths.data_dir.join(hird_hub::paths::IMPORT_PENDING);
    let receipt = format!("{:x}", hash.finalize());
    if marker.try_exists()? {
        if fs::read_to_string(&marker)? != receipt {
            return Err(io::Error::other("another import is pending"));
        }
    } else {
        for (allowed, target) in [(CONFIG, &paths.config_dir), (DATA, &paths.data_dir)] {
            for name in allowed {
                if keep_display && *name == "display.json" {
                    continue;
                }
                let dest = target.join(name);
                match dest.symlink_metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                    Ok(_) => {
                        return Err(io::Error::other(format!(
                            "HIRD already has state at {}",
                            dest.display()
                        )));
                    }
                }
            }
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&paths.data_dir)?;
        tmp.write_all(receipt.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&marker)?;
    }
    for (src, target, relative) in files {
        materialize(&src, target, &relative)?;
    }
    fs::remove_file(marker)
}

/// Install/start with the startup mode reported by the old hub. Manual hubs remain manual.
pub(crate) fn service(action: &str, mode: &str, enabled: bool) -> Result<(), String> {
    use hird_hub::autostart::Autostart;
    let cfg = crate::attach::AttachConfig::from_env()?;
    let entry = Autostart::from_env(&cfg.exe).map_err(|e| e.to_string())?;
    if action == "check" {
        if hird_hub::autostart::autostart_installed(&entry) {
            return Err("HIRD already has a login registration".into());
        }
        #[cfg(target_os = "linux")]
        if let Some(unit) =
            hird_hub::hub_service::LocalService::from_lookup(&cfg.paths, |k| std::env::var_os(k))
            && (unit.unit_path().exists()
                || unit
                    .unit_dir
                    .join(hird_hub::hub_service::ROLLBACK_UNIT)
                    .exists())
        {
            return Err("HIRD already has a user service".into());
        }
        return Ok(());
    }
    if mode == "userUnit" {
        let unit =
            hird_hub::hub_service::LocalService::from_lookup(&cfg.paths, |k| std::env::var_os(k))
                .ok_or("cannot locate systemd user directory")?;
        if action == "remove" {
            return unit.remove();
        }
        unit.install(&cfg.exe, Some(enabled))?;
        return unit.start();
    }
    if !matches!(mode, "standalone" | "windows") {
        return Err("unsupported startup mode".into());
    }
    if action == "remove" {
        #[cfg(windows)]
        return hird_hub::autostart::remove_autostart(&entry).map_err(|e| e.to_string());
        #[cfg(not(windows))]
        return hird_hub::autostart::remove_xdg_entry(&entry).map_err(|e| e.to_string());
    }
    if enabled {
        #[cfg(windows)]
        hird_hub::autostart::install_autostart(&entry).map_err(|e| e.to_string())?;
        #[cfg(not(windows))]
        hird_hub::autostart::install_xdg_entry(&entry).map_err(|e| e.to_string())?;
    }
    crate::attach::spawn_detached(&cfg.exe, &["hub".into()], &cfg.paths).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
pub(crate) fn system_units() -> Result<serde_json::Value, String> {
    use hird_hub::{hub_service, service_update::Scope};
    let paths = HubPaths::from_env().map_err(|e| e.to_string())?;
    let id = |arg| -> Result<String, String> {
        let out = std::process::Command::new("id")
            .arg(arg)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err("cannot determine hub service account".into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().into())
    };
    let user = id("-un")?;
    let data = paths.data_dir.to_str().ok_or("invalid data path")?;
    let mut environment = vec![
        format!("HIRD_CONFIG_DIR={}", paths.config_dir.display()),
        format!("HIRD_DATA_DIR={data}"),
        format!("HIRD_RUNTIME_DIR={}", paths.runtime_dir.display()),
    ];
    for key in ["HOME", "PATH", "HIRD_HOME"] {
        if let Ok(v) = std::env::var(key) {
            environment.push(format!("{key}={v}"));
        }
    }
    let probe = hird_protocol::HubHostWslService {
        systemd: true,
        uid: id("-u")?.parse().map_err(|_| "invalid uid")?,
        user: user.clone(),
        data_dir: data.into(),
        environment,
    };
    hub_service::write_guard(&paths.data_dir.join("bin")).map_err(|e| e.to_string())?;
    Ok(
        serde_json::json!({"hub":hird_hub::transfer::system_unit(&probe)?, "rollback":hub_service::rollback_unit(data,Scope::System,Some(&user))}),
    )
}

/// Install the authenticated runtime archive alongside this executable, using the same
/// directory layout as Windows Setup. The caller verified the release hash before launch.
#[cfg(windows)]
pub(crate) fn install_windows_runtime(archive: &Path) -> io::Result<()> {
    use std::process::Command;
    let exe = std::env::current_exe()?;
    let bin = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?;
    let dest = bin.join("runtime");
    let checksum = digest(archive)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let receipt = ".hird-release-runtime";
    let probe = |dir: &Path| -> io::Result<()> {
        for name in ["LICENSE-Node.js.txt", "mermaid/render.cjs"] {
            if !dir.join(name).is_file() {
                return Err(io::Error::other(format!("missing runtime file {name}")));
            }
        }
        let out = Command::new(dir.join("node.exe")).current_dir(dir)
            .env_remove("NODE_OPTIONS").env_remove("NODE_PATH")
            .args(["-e", "require('./pty-1.2.0-beta.18/lib/index.js'); if (process.platform !== 'win32' || process.arch !== 'x64') process.exit(1)"])
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        Ok(())
    };
    if dest.try_exists()? {
        if fs::read_to_string(dest.join(receipt))? != checksum {
            return Err(io::Error::other("different HIRD runtime already installed"));
        }
        return probe(&dest);
    }
    let stage = tempfile::tempdir_in(bin)?;
    let root = std::env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::other("missing Windows system directory"))?;
    let out = Command::new(Path::new(&root).join("System32/tar.exe"))
        .arg("-xf")
        .arg(archive.canonicalize()?)
        .arg("-C")
        .arg(stage.path())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    probe(stage.path())?;
    fs::write(stage.path().join(receipt), checksum)?;
    fs::rename(stage.path(), dest)
}
