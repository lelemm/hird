//! The user's consent, on this device, to let HIRD answer Teams' media offer here (P726).
//! It lives in the client's own data directory beside the device's drafts, never on the hub,
//! so another device's choice can never make this one answer. Reads and writes run off the
//! UI thread; until the file is read the answer is "no".
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The file's name in the client's data directory.
pub(crate) const FILE: &str = "teams-consent.json";

#[derive(Debug, Clone)]
pub(crate) struct Consent {
    path: PathBuf,
    /// What the window shows: `None` until the file was read or the user chose. Never held
    /// during file I/O, so the UI thread cannot wait on the disk.
    granted: Arc<Mutex<Option<bool>>>,
    /// The newest choice's number; a write for an older one is skipped (latest wins).
    latest: Arc<AtomicU64>,
    /// Serializes the writer threads. Only they take it.
    writing: Arc<Mutex<()>>,
}

impl Consent {
    pub(crate) fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let granted = Arc::new(Mutex::new(None));
        let (p, g) = (path.clone(), granted.clone());
        let _ = std::thread::Builder::new().name("teams-consent".into()).spawn(move || {
            let stored = read(&p);
            if let Ok(mut g) = g.lock() {
                g.get_or_insert(stored);
            }
        });
        Self { path, granted, latest: Arc::default(), writing: Arc::default() }
    }

    pub(crate) fn granted(&self) -> bool {
        self.known() == Some(true)
    }

    /// `None` until the stored choice was read or the user chose.
    pub(crate) fn known(&self) -> Option<bool> {
        self.granted.lock().ok().and_then(|g| *g)
    }

    pub(crate) fn set(&mut self, granted: bool) {
        let n = self.latest.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut g) = self.granted.lock() {
            *g = Some(granted);
        }
        let (path, latest, writing) = (self.path.clone(), self.latest.clone(), self.writing.clone());
        let _ = std::thread::Builder::new().name("teams-consent".into()).spawn(move || {
            let Ok(_turn) = writing.lock() else { return };
            // A newer choice has its own writer; let it land last.
            if latest.load(Ordering::SeqCst) == n {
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
