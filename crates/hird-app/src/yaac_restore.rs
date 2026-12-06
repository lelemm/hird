//! Desktop first-run restoration. Both applications keep their own copies.
use hird_hub::{HubLock, HubPaths, paths::ensure_private_dir};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
};

use crate::{
    attach::AttachConfig,
    yaac_import::{self, CONFIG, DATA, regular},
};

const STAGING: &str = "restore-from-yaac";

fn old_hub_paths() -> Option<HubPaths> {
    let defaults = HubPaths::from_lookup(|key| {
        (!key.starts_with("HIRD_"))
            .then(|| env::var_os(key))
            .flatten()
    })
    .ok()?;
    let get = |key| {
        env::var_os(key)
            .filter(|x| !x.is_empty())
            .map(PathBuf::from)
    };
    let custom = get("YAAC_DATA_DIR");
    let data_dir = custom
        .clone()
        .unwrap_or_else(|| defaults.data_dir.with_file_name("yaac"));
    let runtime_dir = get("YAAC_RUNTIME_DIR").unwrap_or_else(|| {
        if custom.is_none()
            && let Some(runtime) = get("XDG_RUNTIME_DIR")
        {
            runtime.join("yaac")
        } else {
            data_dir.join("run")
        }
    });
    Some(HubPaths {
        config_dir: get("YAAC_CONFIG_DIR")
            .unwrap_or_else(|| defaults.config_dir.with_file_name("yaac")),
        data_dir,
        runtime_dir,
    })
}

fn daemon_home(brand: &str) -> Option<PathBuf> {
    env::var_os(format!("{brand}_HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            env::var_os(var)
                .map(|home| PathBuf::from(home).join(format!(".{}", brand.to_ascii_lowercase())))
        })
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if regular(from)?.is_file() {
        fs::copy(from, to)?;
    } else {
        ensure_private_dir(to)?;
        for child in fs::read_dir(from)? {
            let child = child?;
            copy_tree(&child.path(), &to.join(child.file_name()))?;
        }
    }
    Ok(())
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn copy_hub(source: &HubPaths, archive: &Path) -> io::Result<()> {
    let config = archive.join("config");
    let data = archive.join("data");
    ensure_private_dir(&config)?;
    ensure_private_dir(&data)?;
    for name in CONFIG {
        let from = source.config_dir.join(name);
        if present(&from)? {
            copy_tree(&from, &config.join(name))?;
        }
    }
    for name in DATA {
        let from = source.data_dir.join(name);
        if !present(&from)? {
            continue;
        }
        let to = data.join(name);
        if name.ends_with(".sqlite") {
            if !regular(&from)?.is_file() {
                return Err(io::Error::other(format!(
                    "Expected a database at {}",
                    from.display()
                )));
            }
            hird_hub::transfer::snapshot_file(&from, &to).map_err(io::Error::other)?;
        } else if *name == "remote-hubs" {
            // Only device drafts belong to the portable profile.
            if !regular(&from)?.is_dir() {
                return Err(io::Error::other("Invalid YAAC remote-hubs directory"));
            }
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                if !regular(&entry.path())?.is_dir() {
                    return Err(io::Error::other("Invalid YAAC remote profile"));
                }
                let draft = entry.path().join(crate::device_drafts::FILE);
                if present(&draft)? {
                    let dir = to.join(entry.file_name());
                    ensure_private_dir(&dir)?;
                    copy_tree(&draft, &dir.join(crate::device_drafts::FILE))?;
                }
            }
        } else {
            copy_tree(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_daemon(config: &AttachConfig, work: &Path) -> io::Result<()> {
    let Some(source) = daemon_home("YAAC").filter(|p| p.join("state.json").is_file()) else {
        return Ok(());
    };
    let dest = daemon_home("HIRD")
        .ok_or_else(|| io::Error::other("Cannot locate the HIRD daemon profile"))?;
    let bundle = hird_hub::config::embedded_bundle()
        .ok_or_else(|| io::Error::other("This HIRD build does not contain a daemon bundle"))?;
    let script = work.join("hirdd.mjs");
    fs::write(&script, &bundle.bytes)?;
    let packaged = config
        .exe
        .parent()
        .map(|p| p.join("runtime/node.exe"))
        .filter(|p| p.is_file());
    let runtime = env::var_os("HIRD_RUNTIME")
        .or_else(|| packaged.map(PathBuf::into_os_string))
        .unwrap_or_else(|| "node".into());
    let result = Command::new(runtime)
        .args([
            script.as_os_str(),
            "restore-yaac-home".as_ref(),
            source.as_os_str(),
        ])
        .env("HIRD_HOME", dest)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .output()
        .map_err(|e| {
            io::Error::other(format!("Could not start Node.js for the daemon copy: {e}"))
        })?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        return Err(io::Error::other(format!(
            "Could not copy the YAAC daemon. Close YAAC and let its work finish before retrying. {}",
            detail.lines().next().unwrap_or_default()
        )));
    }
    Ok(())
}

fn restore(source: &HubPaths, config: &AttachConfig) -> io::Result<()> {
    let dest = &config.paths;
    for path in [
        &source.config_dir,
        &source.data_dir,
        &source.runtime_dir,
        &dest.config_dir,
        &dest.data_dir,
        &dest.runtime_dir,
    ] {
        if present(path)? && !regular(path)?.is_dir() {
            return Err(io::Error::other("Invalid YAAC or HIRD profile directory"));
        }
    }
    for a in [&source.config_dir, &source.data_dir, &source.runtime_dir] {
        for b in [&dest.config_dir, &dest.data_dir, &dest.runtime_dir] {
            let a = a.canonicalize().unwrap_or_else(|_| a.clone());
            let b = b.canonicalize().unwrap_or_else(|_| b.clone());
            if a.starts_with(&b) || b.starts_with(&a) {
                return Err(io::Error::other(
                    "YAAC and HIRD profile directories overlap",
                ));
            }
        }
    }
    // A live YAAC hub may still have write-ahead journals and an attached daemon.
    ensure_private_dir(&source.runtime_dir)?;
    let _old = HubLock::acquire(&source.lock_file()).map_err(|e| {
        io::Error::other(format!(
            "Close the YAAC hub before copying its profile. {e}"
        ))
    })?;
    let work = dest.data_dir.join(STAGING);
    if present(&work)? {
        regular(&work)?;
    }
    ensure_private_dir(&work)?;
    let _restore = HubLock::acquire(&work.join("copy.lock")).map_err(io::Error::other)?;
    let archive = work.join("hub");
    if !present(&archive)? {
        for (dir, names) in [(&dest.config_dir, CONFIG), (&dest.data_dir, DATA)] {
            for name in names {
                if *name != "display.json" && present(&dir.join(name))? {
                    return Err(io::Error::other(
                        "HIRD already has a profile. Its files were kept.",
                    ));
                }
            }
        }
        let scratch = tempfile::tempdir_in(&work)?;
        copy_hub(source, scratch.path())?;
        // Fail before importing either profile if it references an old Windows executable.
        if let Ok(settings) = fs::read(scratch.path().join("config/hub.json")) {
            let settings: serde_json::Value = serde_json::from_slice(&settings)?;
            if settings["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["transport"]["kind"] == "windowsInterop")
                && env::var_os("HIRD_WINDOWS_INTEROP_EXE")
                    .map(PathBuf::from)
                    .is_none_or(|p| !p.is_absolute() || !p.is_file())
            {
                return Err(io::Error::other(
                    "This WSL hub needs the installed Windows HIRD bridge. Set HIRD_WINDOWS_INTEROP_EXE to its path in WSL, then retry.",
                ));
            }
        }
        copy_daemon(config, scratch.path())?;
        let temp_archive = scratch.path().join("ready");
        fs::create_dir(&temp_archive)?;
        fs::rename(scratch.path().join("config"), temp_archive.join("config"))?;
        fs::rename(scratch.path().join("data"), temp_archive.join("data"))?;
        fs::rename(temp_archive, &archive)?;
    }
    yaac_import::import_profile(dest, &archive, true)?;
    // A retained copy is useful for recovery; a small completion marker keeps it
    // from being offered again after a successful restore.
    fs::write(work.join("done"), b"copied")?;
    Ok(())
}

pub(crate) fn restore_local(config: &AttachConfig) -> Result<(), String> {
    let offer = Offer::detect(&config.paths)
        .ok_or("No eligible YAAC profile was found, or HIRD already has a profile.")?;
    restore(&offer.source, config).map_err(|e| e.to_string())
}

pub(crate) struct Offer {
    source: HubPaths,
    pending: Option<mpsc::Receiver<Result<(), String>>>,
    error: Option<String>,
}

impl Offer {
    pub(crate) fn detect(dest: &HubPaths) -> Option<Self> {
        let source = old_hub_paths()?;
        let work = dest.data_dir.join(STAGING);
        if work.join("done").exists() {
            return None;
        }
        let resuming = work.join("hub").is_dir();
        if !resuming
            && (CONFIG
                .iter()
                .any(|name| *name != "display.json" && dest.config_dir.join(name).exists())
                || DATA.iter().any(|name| dest.data_dir.join(name).exists()))
        {
            return None;
        }
        (CONFIG
            .iter()
            .any(|name| *name != "display.json" && source.config_dir.join(name).is_file())
            || resuming)
            .then_some(Self {
                source,
                pending: None,
                error: None,
            })
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, config: &AttachConfig) -> bool {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(())) => return true,
                Ok(Err(error)) => self.error = Some(error),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("The copy was interrupted.".into())
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label("Copying the YAAC profile…");
                    return false;
                }
            }
            self.pending = None;
        }
        ui.heading("Restore from YAAC");
        ui.label("Copy settings, saved hubs and local data to HIRD. Finish active work and close the YAAC hub first.");
        if let Some(error) = &self.error {
            ui.label(error);
        }
        if ui.button("Copy YAAC profile").clicked() {
            let config = config.clone();
            let source = self.source.clone();
            let ctx = ui.ctx().clone();
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(restore(&source, &config).map_err(|error| error.to_string()));
                ctx.request_repaint();
            });
        }
        false
    }

    pub(crate) fn copying(&self) -> bool {
        self.pending.is_some()
    }
}
