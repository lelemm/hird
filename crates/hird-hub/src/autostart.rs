//! The local hub choice and its per-user login entry (P435).
//!
//! The application installs the entry when the user enables the local hub or changes its
//! login setting. Linux uses an XDG autostart entry,
//! `$XDG_CONFIG_HOME/autostart/hird-hub.desktop` (else `~/.config/autostart`); the directory
//! is overridable with `HIRD_AUTOSTART_DIR`, or explicitly through [`Autostart::new`], so
//! tests never touch the real one.
//!
//! Windows uses a per-user `Run` registry value, `HIRD hub`, under
//! `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run` — no administrator
//! rights. There [`Autostart::dir`] holds that key's path under `HKEY_CURRENT_USER`, and
//! `HIRD_AUTOSTART_KEY` (or [`Autostart::new`]) moves it to a throwaway key for tests.
//! macOS reports [`AutostartError::Unsupported`].
//!
//! On Linux, when the entry carries a [`LocalService`] and the user's service manager answers,
//! the login entry is the hub's `systemd --user` unit instead (P455,
//! [`crate::hub_service::user_unit`]): installing enables it, removing disables it (the unit
//! stays, so the window can still start the hub), and an XDG entry left from before is
//! migrated to the unit. [`retire_autostart`] removes both for **Remove This PC**.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::HubPaths;
use crate::hub_service::LocalService;

/// Reads the explicit per-profile choice. An older profile has no choice file.
pub fn local_hub_choice(paths: &HubPaths) -> std::io::Result<Option<bool>> {
    let path = paths.config_dir.join("local-hub.json");
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Records the choice atomically. The caller holds the hub lock or owns the running hub.
pub fn save_local_hub_choice(paths: &HubPaths, wanted: bool) -> std::io::Result<()> {
    crate::paths::ensure_private_dir(&paths.config_dir)?;
    let path = paths.config_dir.join("local-hub.json");
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, if wanted { "true\n" } else { "false\n" })?;
    crate::paths::make_private_file(&tmp)?;
    std::fs::rename(tmp, path)
}

/// Before the choice was introduced, hub settings, stores or a login entry identify an
/// existing local hub. An explicit choice takes precedence over all retained data.
pub fn local_hub_wanted(paths: &HubPaths, login_entry: Option<&Autostart>) -> std::io::Result<bool> {
    if let Some(wanted) = local_hub_choice(paths)? {
        return Ok(wanted);
    }
    for file in [paths.settings_file(), paths.cache_file(), paths.drafts_file(), paths.relay_file()] {
        if file.try_exists()? {
            return Ok(true);
        }
    }
    Ok(login_entry.is_some_and(autostart_installed))
}

/// The file name of the entry.
pub const ENTRY_NAME: &str = "hird-hub.desktop";

/// Windows: the per-user key holding programs started at login (under `HKEY_CURRENT_USER`).
pub const WINDOWS_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Windows: the name of the value in that key.
pub const WINDOWS_VALUE_NAME: &str = "HIRD hub";

/// Where the entry goes and what it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Autostart {
    /// The autostart directory (Windows: the registry key under `HKEY_CURRENT_USER`).
    pub dir: PathBuf,
    /// The `hird` binary.
    pub exe: PathBuf,
    /// Arguments (default: `hub --if-wanted`).
    pub args: Vec<String>,
    /// Linux: the hub's `systemd --user` unit, used when the user's manager answers. `None`
    /// (the default, and in tests): the XDG entry only.
    pub service: Option<LocalService>,
}

/// An autostart operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AutostartError {
    /// Not implemented on this platform yet.
    #[error("starting the hub at login is not supported on this platform yet")]
    Unsupported,
    /// The autostart directory could not be determined.
    #[error("cannot determine the autostart directory: set HIRD_AUTOSTART_DIR")]
    NoDir,
    /// I/O.
    #[error("autostart entry {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
}

impl Autostart {
    /// An entry in `dir` running `exe hub --if-wanted`.
    pub fn new(dir: impl Into<PathBuf>, exe: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), exe: exe.into(), args: vec!["hub".into(), "--if-wanted".into()], service: None }
    }

    /// With the hub's user unit (Linux).
    #[must_use]
    pub fn with_service(mut self, service: Option<LocalService>) -> Self {
        self.service = service;
        self
    }

    /// The hub's user unit, when there is one and the user's service manager answers.
    pub fn active_service(&self) -> Option<&LocalService> {
        if cfg!(windows) {
            return None;
        }
        self.service.as_ref().filter(|s| s.available())
    }

    /// From the environment: `HIRD_AUTOSTART_DIR`, else `$XDG_CONFIG_HOME/autostart`, else
    /// `~/.config/autostart`. Windows: `HIRD_AUTOSTART_KEY`, else [`WINDOWS_RUN_KEY`].
    pub fn from_env(exe: impl Into<PathBuf>) -> Result<Self, AutostartError> {
        Self::from_lookup(exe, |k| std::env::var_os(k))
    }

    /// From any variable lookup.
    pub fn from_lookup(exe: impl Into<PathBuf>, lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, AutostartError> {
        let get = |k: &str| lookup(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        if cfg!(windows) {
            return Ok(Self::new(get("HIRD_AUTOSTART_KEY").unwrap_or_else(|| PathBuf::from(WINDOWS_RUN_KEY)), exe));
        }
        let dir = get("HIRD_AUTOSTART_DIR")
            .or_else(|| get("XDG_CONFIG_HOME").map(|d| d.join("autostart")))
            .or_else(|| get("HOME").map(|h| h.join(".config").join("autostart")))
            .ok_or(AutostartError::NoDir)?;
        Ok(Self::new(dir, exe))
    }

    /// The entry's path.
    pub fn entry(&self) -> PathBuf {
        self.dir.join(ENTRY_NAME)
    }

    #[cfg(not(windows))]
    fn desktop_file(&self) -> String {
        let quote = |s: &str| {
            if s.chars().any(|c| c.is_whitespace() || "\"'\\$`".contains(c)) {
                format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`"))
            } else {
                s.to_owned()
            }
        };
        let mut exec = quote(&self.exe.to_string_lossy());
        for arg in &self.args {
            exec.push(' ');
            exec.push_str(&quote(arg));
        }
        format!(
            "[Desktop Entry]\nType=Application\nName=HIRD hub\nComment=Keeps agents on your targets connected\nExec={exec}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
        )
    }
}

impl Autostart {
    /// Windows: the command line stored in the `Run` value, quoted the way Windows splits it.
    #[cfg(windows)]
    fn command_line(&self) -> std::ffi::OsString {
        let quote = |s: &str| {
            if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '"') {
                format!("\"{}\"", s.replace('"', "\\\""))
            } else {
                s.to_owned()
            }
        };
        // The program path is always quoted (it cannot contain `"` on Windows).
        let mut line = format!("\"{}\"", self.exe.to_string_lossy());
        for arg in &self.args {
            line.push(' ');
            line.push_str(&quote(arg));
        }
        line.into()
    }

    #[cfg(windows)]
    fn key(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }
}

#[cfg(windows)]
fn registry_error(key: &str, source: std::io::Error) -> AutostartError {
    AutostartError::Io { path: format!(r"HKEY_CURRENT_USER\{key}\{WINDOWS_VALUE_NAME}"), source }
}

/// Installs (or rewrites) the login entry.
#[cfg(windows)]
pub fn install_autostart(autostart: &Autostart) -> Result<(), AutostartError> {
    let key = autostart.key();
    hird_winsys::registry_set_string(&key, WINDOWS_VALUE_NAME, &autostart.command_line()).map_err(|e| registry_error(&key, e))
}

/// Removes the login entry (nothing to do if it is absent).
#[cfg(windows)]
pub fn remove_autostart(autostart: &Autostart) -> Result<(), AutostartError> {
    let key = autostart.key();
    hird_winsys::registry_delete_value(&key, WINDOWS_VALUE_NAME).map_err(|e| registry_error(&key, e))
}

/// Whether the login entry is installed.
#[cfg(windows)]
pub fn autostart_installed(autostart: &Autostart) -> bool {
    autostart_command(autostart).is_some()
}

/// Windows: the stored command line, if any (diagnostics and tests).
#[cfg(windows)]
pub fn autostart_command(autostart: &Autostart) -> Option<String> {
    hird_winsys::registry_get_string(&autostart.key(), WINDOWS_VALUE_NAME).ok().flatten().map(|v| v.to_string_lossy().into_owned())
}

/// Installs (or rewrites) the login entry: the hub's user unit, enabled, where systemd answers
/// (an XDG entry from before is removed), else the XDG entry.
#[cfg(not(windows))]
pub fn install_autostart(autostart: &Autostart) -> Result<(), AutostartError> {
    if let Some(service) = autostart.active_service() {
        service.install(&autostart.exe, Some(true)).map_err(|e| service_error(service, e))?;
        return remove_xdg_entry(autostart);
    }
    install_xdg_entry(autostart)
}

#[cfg(not(windows))]
fn service_error(service: &LocalService, e: String) -> AutostartError {
    AutostartError::Io { path: service.unit_path().display().to_string(), source: std::io::Error::other(e) }
}

/// Writes the XDG entry.
#[cfg(not(windows))]
pub fn install_xdg_entry(autostart: &Autostart) -> Result<(), AutostartError> {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return Err(AutostartError::Unsupported);
    }
    let path = autostart.entry();
    let io = |source| AutostartError::Io { path: path.display().to_string(), source };
    std::fs::create_dir_all(&autostart.dir).map_err(io)?;
    let tmp = path.with_extension("desktop.tmp");
    std::fs::write(&tmp, autostart.desktop_file()).map_err(io)?;
    std::fs::rename(&tmp, &path).map_err(io)
}

/// Removes the login entry (nothing to do if it is absent): disables the hub's user unit (it
/// stays installed, for the window to start the hub) and removes an XDG entry.
#[cfg(not(windows))]
pub fn remove_autostart(autostart: &Autostart) -> Result<(), AutostartError> {
    if let Some(service) = autostart.active_service().filter(|s| s.installed()) {
        service.install(&autostart.exe, Some(false)).map_err(|e| service_error(service, e))?;
    }
    remove_xdg_entry(autostart)
}

/// **Remove This PC** (the hub has stopped): the login entry and the hub's user unit go; the
/// hub's data (with `<data>/bin/hird`) stays.
pub fn retire_autostart(autostart: &Autostart) -> Result<(), AutostartError> {
    #[cfg(not(windows))]
    if let Some(service) = autostart.active_service() {
        service.remove().map_err(|e| service_error(service, e))?;
    }
    remove_autostart(autostart)
}

/// Removes the XDG entry.
#[cfg(not(windows))]
pub fn remove_xdg_entry(autostart: &Autostart) -> Result<(), AutostartError> {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return Err(AutostartError::Unsupported);
    }
    let path = autostart.entry();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(AutostartError::Io { path: path.display().to_string(), source }),
    }
}

/// Whether the login entry is installed: the XDG entry, or the hub's user unit enabled.
#[cfg(not(windows))]
pub fn autostart_installed(autostart: &Autostart) -> bool {
    xdg_entry_installed(autostart) || autostart.active_service().is_some_and(|s| s.installed() && s.enabled())
}

/// Whether the XDG entry is there (a hub to migrate to the unit).
#[cfg(not(windows))]
pub fn xdg_entry_installed(autostart: &Autostart) -> bool {
    autostart.entry().is_file()
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn install_query_remove_in_a_private_directory() {
        let dir = std::env::temp_dir().join(format!("hird-autostart-{}", std::process::id()));
        let a = Autostart::new(dir.join("autostart"), "/opt/My Apps/hird");
        assert!(!autostart_installed(&a));
        install_autostart(&a).unwrap();
        assert!(autostart_installed(&a));
        let text = std::fs::read_to_string(a.entry()).unwrap();
        assert!(text.contains("Exec=\"/opt/My Apps/hird\" hub --if-wanted\n"), "{text}");
        install_autostart(&a).unwrap(); // idempotent
        remove_autostart(&a).unwrap();
        assert!(!autostart_installed(&a));
        remove_autostart(&a).unwrap(); // absent is fine
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn with_a_user_manager_the_login_entry_is_the_hubs_unit_and_an_xdg_entry_migrates() {
        use crate::hub_service::tests::{local, log};
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("hird");
        std::fs::write(&exe, b"window").unwrap();
        let service = local(root.path(), "process");
        let a = Autostart::new(root.path().join("autostart"), &exe).with_service(Some(service.clone()));
        // An XDG entry from before.
        install_xdg_entry(&a).unwrap();
        assert!(autostart_installed(&a));
        install_autostart(&a).unwrap();
        assert!(!xdg_entry_installed(&a), "migrated");
        assert!(service.installed() && service.enabled() && autostart_installed(&a));
        assert_eq!(std::fs::read(service.bin().join("hird")).unwrap(), b"window");
        remove_autostart(&a).unwrap();
        assert!(service.installed() && !service.enabled() && !autostart_installed(&a), "the unit stays for the window to start");
        retire_autostart(&a).unwrap();
        assert!(!service.installed());
        assert!(log(root.path()).contains("--user disable --now hird-hub.service\n"));
        assert!(service.bin().join("hird").is_file(), "data stays");
    }

    #[test]
    fn without_a_user_manager_it_falls_back_to_xdg_autostart() {
        use crate::hub_service::tests::local;
        let root = tempfile::tempdir().unwrap();
        let service = local(root.path(), "process");
        let ctl = service.program.clone();
        // A `systemctl` whose user manager does not answer.
        let text = std::fs::read_to_string(&ctl).unwrap().replace("exit ${FAIL_ENV:-0}", "exit 1");
        hird_executable::write_script(&ctl, text, 0o755).unwrap();
        let a = Autostart::new(root.path().join("autostart"), "/y").with_service(Some(service.clone()));
        install_autostart(&a).unwrap();
        assert!(xdg_entry_installed(&a) && !service.installed());
        retire_autostart(&a).unwrap();
        assert!(!autostart_installed(&a));
    }

    #[test]
    fn the_directory_follows_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(key, _)| *key == k).map(|(_, v)| OsString::from(v))
        };
        let a = Autostart::from_lookup("/y", env(&[("HOME", "/h")])).unwrap();
        assert_eq!(a.entry(), PathBuf::from("/h/.config/autostart/hird-hub.desktop"));
        let a = Autostart::from_lookup("/y", env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/x")])).unwrap();
        assert_eq!(a.dir, PathBuf::from("/x/autostart"));
        let a = Autostart::from_lookup("/y", env(&[("HOME", "/h"), ("HIRD_AUTOSTART_DIR", "/t")])).unwrap();
        assert_eq!(a.dir, PathBuf::from("/t"));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// Runs against a throwaway key, never the real `Run` key.
    #[test]
    fn install_query_remove_under_a_throwaway_key() {
        let key = format!(r"Software\HIRD-test-autostart-{}", std::process::id());
        let a = Autostart::new(&key, r"C:\Program Files\HIRD\hird.exe");
        assert!(!autostart_installed(&a));
        install_autostart(&a).unwrap();
        assert!(autostart_installed(&a));
        assert_eq!(autostart_command(&a).as_deref(), Some(r#""C:\Program Files\HIRD\hird.exe" hub --if-wanted"#));
        install_autostart(&a).unwrap(); // idempotent
        remove_autostart(&a).unwrap();
        assert!(!autostart_installed(&a));
        remove_autostart(&a).unwrap(); // absent is fine
        hird_winsys::registry_delete_tree(&key).unwrap();
        assert!(hird_winsys::registry_get_string(&key, WINDOWS_VALUE_NAME).unwrap().is_none());
    }

    #[test]
    fn the_key_follows_the_environment() {
        let a = Autostart::from_lookup("y.exe", |_| None).unwrap();
        assert_eq!(a.dir, PathBuf::from(WINDOWS_RUN_KEY));
        let a = Autostart::from_lookup("y.exe", |k| (k == "HIRD_AUTOSTART_KEY").then(|| OsString::from(r"Software\T"))).unwrap();
        assert_eq!(a.dir, PathBuf::from(r"Software\T"));
    }
}
