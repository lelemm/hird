//! The user's consent, on this device, to let HIRD answer Teams' media offer here (P726).
//! It lives in the client's own data directory beside the device's drafts, never on the hub,
//! so another device's choice can never make this one answer. Reads and writes run off the
//! UI thread; until the file is read the answer is "no".
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The file's name in the client's data directory.
pub(crate) const FILE: &str = "teams-consent.json";

#[derive(Debug, Default)]
struct State {
    /// `None` until the file was read or the user chose.
    granted: Option<bool>,
    /// The newest choice's number; an older write never lands after a newer one.
    written: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Consent {
    path: PathBuf,
    state: Arc<Mutex<State>>,
    next: u64,
}

impl Consent {
    pub(crate) fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let state = Arc::new(Mutex::new(State::default()));
        let (p, s) = (path.clone(), state.clone());
        let _ = std::thread::Builder::new().name("teams-consent".into()).spawn(move || {
            let granted = read(&p);
            if let Ok(mut g) = s.lock() {
                g.granted.get_or_insert(granted);
            }
        });
        Self { path, state, next: 0 }
    }

    pub(crate) fn granted(&self) -> bool {
        self.state.lock().is_ok_and(|g| g.granted == Some(true))
    }

    pub(crate) fn set(&mut self, granted: bool) {
        self.next += 1;
        let n = self.next;
        if let Ok(mut g) = self.state.lock() {
            g.granted = Some(granted);
        }
        let (path, state) = (self.path.clone(), self.state.clone());
        let _ = std::thread::Builder::new().name("teams-consent".into()).spawn(move || {
            // Hold the lock across the write so writes are ordered and only the newest lands.
            if let Ok(mut g) = state.lock()
                && n > g.written
            {
                g.written = n;
                let _ = write(&path, granted);
            }
        });
    }
}

fn read(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v["teamsCalls"] == true)
}

fn write(path: &Path, granted: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::json!({ "teamsCalls": granted }).to_string())?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn consent_is_off_by_default_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Consent::open(dir.path());
        assert!(!c.granted());
        c.set(true);
        assert!(c.granted());
        wait(|| read(&dir.path().join(FILE)));
        let again = Consent::open(dir.path());
        wait(|| again.granted());
        let mut again = again;
        again.set(false);
        wait(|| !read(&dir.path().join(FILE)));
    }
}
