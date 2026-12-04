//! Opening a URL in the host's default browser (D119: the host only opens URLs; everything
//! else about pull requests runs on the target). Never on the UI thread: a worker thread runs
//! `ShellExecuteW` (Windows), `open` (macOS), or `xdg-open` (Linux and other Unix), and only
//! `http`/`https` URLs are passed on.

/// Whether `url` may be opened.
pub(crate) fn openable(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.chars().any(char::is_control)
}

/// Used for a confirmed link in an isolated snapshot on an embedded browser host.
pub(crate) fn open_confirmed(url: &str) {
    #[cfg(feature = "desktop")]
    open(url);
    #[cfg(not(feature = "desktop"))]
    if openable(url) {
        let url = url.to_owned();
        std::thread::spawn(move || {
            if let Err(error) = crate::platform::open_browser_url(&url) {
                eprintln!("could not open the confirmed link in a browser: {error}");
            }
        });
    }
}

/// Opens `url` in the background; a failure is only logged (the user sees nothing open and
/// can use Copy link).
pub(crate) fn open(url: &str) {
    if !openable(url) {
        return;
    }
    #[cfg(test)]
    if let Some(hooks) = crate::platform::test_hooks() {
        let _ = hooks.open_url(url);
        return;
    }
    let url = url.to_owned();
    let spawned = std::thread::Builder::new().name("open-url".into()).spawn(move || {
        if let Err(e) = open_now(&url) {
            eprintln!("could not open {url}: {e}");
        }
    });
    if let Err(e) = spawned {
        eprintln!("could not open a URL: {e}");
    }
}

#[cfg(all(windows, feature = "desktop"))]
fn open_now(url: &str) -> std::io::Result<()> {
    yaac_winsys::open_url(url)
}

#[cfg(all(target_os = "macos", feature = "desktop"))]
fn open_now(url: &str) -> std::io::Result<()> {
    std::process::Command::new("open").arg(url).status().map(|_| ())
}

#[cfg(all(unix, not(target_os = "macos"), feature = "desktop"))]
fn open_now(url: &str) -> std::io::Result<()> {
    use std::process::Stdio;
    // The child is waited for here, on the worker thread, so it never lingers as a zombie.
    std::process::Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|_| ())
}

/// Without the desktop pieces (Android) the embedder opens it (`platform::PlatformHooks`).
#[cfg(not(feature = "desktop"))]
fn open_now(url: &str) -> std::io::Result<()> {
    crate::platform::open_url(url)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_web_urls_are_opened() {
        assert!(super::openable("https://github.com/lelemm/yaac/pull/1"));
        assert!(!super::openable("file:///etc/passwd"));
        assert!(!super::openable("calc.exe"));
        assert!(!super::openable("https://x\n--flag"));
    }
}
