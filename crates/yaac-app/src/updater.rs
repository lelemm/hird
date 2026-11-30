//! The in-app updater (D136, docs/install.md#updating). The window offers updates on Windows and Linux (P436).
//! The WSL hub also uses the release client when the phone requests an update (P432).
//!
//! - **At start**, before the window exists: a verified pending update for a newer build is
//!   installed instead of starting ([`at_start`]); the decision table is
//!   [`yaac_core::update::decide_start`].
//! - **As the window opens and every ten minutes while it runs**, on a worker thread:
//!   one `GET` of the repository's latest GitHub release, then its `manifest.json` ([`check`]).
//!   Network failures are silent. Checks pause while downloading or waiting for restart.
//! - **On request**, on a worker thread: the desktop release asset is downloaded into the updates folder,
//!   its size and SHA-256 checked against the manifest, and only then `pending.json` written
//!   ([`download`]).
//! - **"Restart to update"**: the installer shows progress and runs with `/RELAUNCH` ([`run_installer`])
//!   and the window quits; the installer stops the window and the hub itself (`yaac quit`),
//!   starts the hub again, and then starts YAAC. Linux instead stages the desktop archive,
//!   replaces the executable and re-execs the window without a hub handover.
//!
//! Nothing here reaches a target: targets get the new `yaacd` from the new hub, which carries
//! it (docs/install.md#how-targets-get-the-new-daemon). No personal data is sent: the request
//! carries a generic User-Agent and nothing else.

use std::io::Read;
#[cfg(any(feature = "desktop", feature = "hub"))]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
#[cfg(any(feature = "desktop", feature = "hub"))]
use yaac_core::update::Release;
#[cfg(any(not(target_os = "linux"), feature = "desktop", test))]
use yaac_core::update::{StartDecision, decide_start};
use yaac_core::update::{CheckSchedule, Manifest, Offer, Pending, PendingRead, ReleaseCheck, Throttle, next_check, offer};

#[cfg(all(target_os = "linux", feature = "desktop"))]
mod linux;

#[cfg(all(target_os = "linux", feature = "desktop"))]
pub(crate) use linux::PACKAGE_MANAGED;

#[cfg(all(target_os = "linux", feature = "desktop"))]
pub(crate) fn resuming_linux_window(build: &str) -> bool {
    linux::is_restart(build)
}

/// Whether this build offers updates at all.
pub(crate) const ENABLED: bool = cfg!(all(any(windows, target_os = "linux"), feature = "desktop"));

/// The latest release of the public repository.
pub(crate) const LATEST_URL: &str = "https://api.github.com/repos/lelemm/yaac/releases/latest";

/// Sent with every request: generic, nothing about the user or the machine.
const USER_AGENT: &str = "yaac-updater";

/// The verified update waiting to be installed.
const PENDING: &str = "pending.json";

/// Where the installer writes its log when the updater runs it.
const INSTALL_LOG: &str = "install.log";

/// Where to look and where to keep downloads. Production uses [`Config::github`]; tests point
/// `latest_url` at a local server.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub latest_url: String,
    /// The updates folder (`<data>\updates`, YAAC's own).
    pub dir: PathBuf,
    /// Refuse anything but HTTPS (off only in tests, against a local server).
    pub https_only: bool,
    /// For the release check: connecting, and waiting for each answer.
    pub timeout: Duration,
}

impl Config {
    pub(crate) fn github(dir: PathBuf) -> Self {
        // Development builds only: a local release server for trying updates end to end
        // (`YAAC_DEV_RELEASES_URL=http://127.0.0.1:<port>/releases/latest`). Compiled out of
        // release builds, which only ever ask GitHub over HTTPS.
        #[cfg(debug_assertions)]
        if let Some(url) = std::env::var("YAAC_DEV_RELEASES_URL").ok().filter(|u| u.ends_with("/latest")) {
            return Self { latest_url: url, dir, https_only: false, timeout: Duration::from_secs(10) };
        }
        Self { latest_url: LATEST_URL.to_owned(), dir, https_only: true, timeout: Duration::from_secs(10) }
    }
}

#[cfg(any(feature = "desktop", feature = "hub"))]
fn agent(cfg: &Config, body_timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .https_only(cfg.https_only)
        .timeout_connect(Some(cfg.timeout))
        .timeout_recv_response(Some(cfg.timeout))
        // A stalled transfer fails instead of hanging the worker for good.
        .timeout_per_read(Some(cfg.timeout.max(Duration::from_secs(30))))
        .timeout_recv_body(body_timeout)
        .build()
        .into()
}

/// Why a check found nothing. Shown only in Settings → About → Components.
#[cfg(any(feature = "desktop", feature = "hub"))]
fn describe(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "no answer from GitHub (timed out)".into(),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => "GitHub could not be reached (offline?)".into(),
        other => format!("the release check failed: {other}"),
    }
}

#[derive(Debug)]
struct CheckError {
    message: String,
    reset_at: Option<SystemTime>,
    retry_after: Duration,
}

impl From<String> for CheckError {
    fn from(message: String) -> Self {
        Self { message, reset_at: None, retry_after: Duration::ZERO }
    }
}

impl CheckError {
    fn rate_limit_delay(&self, checked_at: SystemTime) -> Duration {
        let until_reset = self.reset_at.and_then(|at| at.duration_since(checked_at).ok()).unwrap_or_default();
        until_reset.max(self.retry_after)
    }
}

/// The text of a small JSON answer, or why there is none.
#[cfg(any(feature = "desktop", feature = "hub"))]
fn get_text(agent: &ureq::Agent, url: &str, accept: &str) -> Result<String, CheckError> {
    let mut resp = agent.get(url).header("Accept", accept).call().map_err(|e| describe(&e))?;
    let status = resp.status().as_u16();
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok());
    let seconds = |name| header(name).and_then(|s| s.trim().parse().ok()).map(Duration::from_secs);
    let retry_after = seconds("retry-after");
    if status == 429 || (status == 403 && (header("x-ratelimit-remaining") == Some("0") || retry_after.is_some())) {
        return Err(CheckError {
            message: "GitHub's rate limit was reached".into(),
            reset_at: seconds("x-ratelimit-reset").and_then(|s| SystemTime::UNIX_EPOCH.checked_add(s)),
            retry_after: retry_after.unwrap_or_default(),
        });
    }
    if status == 404 {
        return Err("no release has been published yet".to_owned().into());
    }
    if status != 200 {
        return Err(format!("GitHub answered HTTP {status}").into());
    }
    resp.body_mut().with_config().limit(1 << 20).read_to_string().map_err(|e| describe(&e).into())
}

/// What the check found: a release manifest and the desktop asset's download URL
/// (the release's own asset URL when it lists one by that name, else the manifest's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub manifest: Manifest,
    pub installer_url: String,
}

/// The latest release and its manifest. Blocking: run it on a worker.
#[cfg(feature = "desktop")]
fn check(cfg: &Config) -> Result<Found, CheckError> {
    check_asset(cfg, &DesktopInstall::Windows, None)
}

#[cfg(feature = "desktop")]
fn check_asset(cfg: &Config, install: &DesktopInstall, exact: Option<&str>) -> Result<Found, CheckError> {
    let agent = agent(cfg, Some(cfg.timeout * 2));
    let release = match exact {
        #[cfg(target_os = "linux")]
        Some(build) => linux_release(cfg, &agent, build)?,
        #[cfg(not(target_os = "linux"))]
        Some(_) => return Err("exact build lookup is unavailable".to_owned().into()),
        None => Release::parse(&get_text(&agent, &cfg.latest_url, "application/vnd.github+json")?)?,
    };
    let url = release.asset_url(yaac_core::update::MANIFEST_NAME).ok_or_else(|| format!("release {} has no manifest", release.tag_name))?;
    let manifest = Manifest::parse(&get_text(&agent, url, "application/json")?)?;
    if let Some(build) = exact && manifest.label() != build {
        return Err(format!("Release {} contains YAAC {}, expected {build}.", release.tag_name, manifest.label()).into());
    }
    let asset = install.asset(&manifest)?;
    let installer_url = release.asset_url(&asset.name).unwrap_or(&asset.url).to_owned();
    Ok(Found { manifest, installer_url })
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn linux_release(cfg: &Config, agent: &ureq::Agent, build: &str) -> Result<Release, CheckError> {
    let tag = release_tag(build).ok_or_else(|| format!("{build} is not a YAAC release build."))?;
    let base = cfg.latest_url.strip_suffix("/latest").ok_or_else(|| "the release address is not GitHub's".to_owned())?;
    let accept = "application/vnd.github+json";
    match get_text(agent, &format!("{base}/tags/{tag}"), accept) {
        Err(e) if e.message == "no release has been published yet" => {
            // The release workflow also accepts custom tags. Find those by the release title,
            // then check the manifest's exact build just as for the normal tag.
            #[derive(serde::Deserialize)]
            struct NamedRelease {
                name: Option<String>,
                #[serde(flatten)]
                release: Release,
            }
            let list: Vec<NamedRelease> = serde_json::from_str(&get_text(agent, base, accept)?)
                .map_err(|e| format!("not a GitHub release list: {e}"))?;
            let name = format!("YAAC {build}");
            list.into_iter().find(|r| r.name.as_deref() == Some(&name))
                .map(|r| r.release).ok_or_else(|| format!("There is no published release of YAAC {build}.").into())
        }
        other => Ok(Release::parse(&other?)?),
    }
}

#[cfg(not(feature = "desktop"))]
fn check(_: &Config) -> Result<Found, CheckError> {
    Err(NO_CLIENT.to_owned().into())
}

/// The release tag of a build the workflow tagged itself: `0.1.0+1060` → `v0.1.0-build.1060`
/// (docs/install.md#releases). `None` unless it is a release build whose version is plain
/// digits, letters, `.` and `-` (it goes into a URL).
pub(crate) fn release_tag(build: &str) -> Option<String> {
    let (version, id) = build.split_once('+')?;
    let plain = version.starts_with(|c: char| c.is_ascii_digit()) && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    (plain && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| format!("v{version}-build.{id}"))
}

/// The release of exactly `build`, with its manifest and installer (the phone's request,
/// [`HubInstaller`]). Blocking: run it on a worker.
#[cfg(any(feature = "desktop", feature = "hub"))]
pub(crate) fn find_build(cfg: &Config, build: &str) -> Result<Found, String> {
    let (release, manifest) = find_release(cfg, build)?;
    let tag = &release.tag_name;
    let installer = manifest.installer().ok_or_else(|| format!("release {tag} has no installer"))?;
    let installer_url = release.asset_url(&installer.name).unwrap_or(&installer.url).to_owned();
    Ok(Found { manifest, installer_url })
}

/// The release of exactly `build` and its manifest, whatever assets it has (a Linux hub
/// updating itself needs only its own, P453). Blocking: run it on a worker.
#[cfg(all(target_os = "linux", feature = "hub"))]
pub(crate) fn find_manifest(cfg: &Config, build: &str) -> Result<Manifest, String> {
    find_release(cfg, build).map(|(_, manifest)| manifest)
}

#[cfg(any(feature = "desktop", feature = "hub"))]
fn find_release(cfg: &Config, build: &str) -> Result<(Release, Manifest), String> {
    let tag = release_tag(build).ok_or_else(|| format!("{build} is not a YAAC release build."))?;
    let base = cfg.latest_url.strip_suffix("/latest").ok_or("the release address is not GitHub's")?;
    let agent = agent(cfg, Some(cfg.timeout * 2));
    let release = match get_text(&agent, &format!("{base}/tags/{tag}"), "application/vnd.github+json") {
        Err(e) if e.message.contains("no release") => return Err(format!("There is no published release of YAAC {build}.")),
        other => Release::parse(&other.map_err(|e| e.message)?)?,
    };
    let url = release.asset_url(yaac_core::update::MANIFEST_NAME).ok_or_else(|| format!("release {tag} has no manifest"))?;
    let manifest = Manifest::parse(&get_text(&agent, url, "application/json").map_err(|e| e.message)?)?;
    if manifest.label() != build {
        return Err(format!("release {tag} is YAAC {}, not {build}", manifest.label()));
    }
    Ok((release, manifest))
}

#[cfg(not(any(feature = "desktop", feature = "hub")))]
pub(crate) fn find_build(_: &Config, _: &str) -> Result<Found, String> {
    Err(NO_CLIENT.to_owned())
}

// ── The hub's side: a newer phone asks for its build (docs/install.md#updating-from-the-phone) ──

/// What the hub runs for `hub/update/request` on Windows: the same release lookup, download,
/// SHA-256 check and installer as the window's updater, into the same updates folder, with the
/// installer unattended. The hub calls it on a thread of its own.
#[cfg(feature = "hub")]
pub(crate) struct HubInstaller {
    cfg: Config,
    /// The verified download, between [`yaac_hub::host_update::HostInstaller::download`] and
    /// `install`.
    pending: std::sync::Mutex<Option<Pending>>,
}

#[cfg(feature = "hub")]
impl HubInstaller {
    pub(crate) fn new(cfg: Config) -> Self {
        Self { cfg, pending: std::sync::Mutex::new(None) }
    }
}

#[cfg(feature = "hub")]
impl yaac_hub::host_update::HostInstaller for HubInstaller {
    fn find(&self, build: &str) -> Result<yaac_hub::host_update::HostRelease, String> {
        let found = find_build(&self.cfg, build)?;
        let size = found.manifest.installer().map_or(0, |i| i.size);
        Ok(yaac_hub::host_update::HostRelease { build: found.manifest.label(), size, detail: Box::new(found) })
    }

    fn download(&self, release: &yaac_hub::host_update::HostRelease, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
        let found = release.detail.downcast_ref::<Found>().ok_or("not a release this updater found")?;
        let p = download(&self.cfg, found, progress)?;
        *self.pending.lock().map_err(|_| "the updater failed")? = Some(p);
        Ok(())
    }

    fn install(&self, release: &yaac_hub::host_update::HostRelease) -> Result<(), String> {
        self.install_op(release, &yaac_protocol::OpId::new("native-update"))
    }

    fn install_op(&self, release: &yaac_hub::host_update::HostRelease, op: &yaac_protocol::OpId) -> Result<(), String> {
        let p = self.pending.lock().map_err(|_| "the updater failed")?.take().ok_or("nothing is downloaded")?;
        #[cfg(any(windows, target_os = "linux"))]
        {
            use crate::windows_update_record::{Outcome, Record, Step};
            let mut record = Record::new(op.clone(), &release.build);
            record.run(&self.cfg.dir, Step::Preflight, || {
                if p.version == release.build && verify(&p) {
                    Ok(())
                } else {
                    Err("The downloaded Windows installer changed on disk.".into())
                }
            })?;
            record.set(&self.cfg.dir, Step::Windows, Outcome::Running, None)?;
            let result = spawn_installer(&self.cfg.dir, &p, InstallerUi::Unattended, Some(op))
                .and_then(|mut setup| setup.wait().map_err(|e| format!("The Windows Setup outcome is uncertain: {e}")))
                .and_then(|status| {
                    if status.success() {
                        Ok(())
                    } else {
                        Err(format!("Windows Setup exited with {status}. See {}.", self.cfg.dir.join(INSTALL_LOG).display()))
                    }
                });
            match result {
                Ok(()) => record.set(&self.cfg.dir, Step::Windows, Outcome::Done, None),
                Err(e) => {
                    record.set(&self.cfg.dir, Step::Windows, Outcome::Failed, Some(e.clone()))?;
                    Err(e)
                }
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (p, release, op);
            Err("Windows Setup is unavailable on this host.".into())
        }
    }

}

/// What the hub runs to move to another machine (`hub/transfer/*`, docs/15-hub-transfer.md):
/// the Linux hub of exactly this build, from the same release and manifest the updater reads,
/// and this computer's start-at-login turned off once the hub has moved.
#[cfg(feature = "hub")]
pub(crate) struct HubTransfer {
    cfg: Config,
}

#[cfg(feature = "hub")]
impl HubTransfer {
    pub(crate) fn new(cfg: Config) -> Self {
        Self { cfg }
    }
}

#[cfg(feature = "hub")]
impl yaac_hub::transfer::TransferHost for HubTransfer {
    fn hub_asset(&self, build: &str, arch: &str) -> Result<yaac_hub::transfer::HubAsset, String> {
        hub_asset(&self.cfg, build, arch)
    }

    fn stop_autostart(&self) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let entry = yaac_hub::autostart::Autostart::from_env(exe).map_err(|e| e.to_string())?;
        yaac_hub::autostart::remove_autostart(&entry).map_err(|e| e.to_string())
    }

    /// On Windows only: `yaac.exe` as this PC's WSL distros see it.
    fn interop_exe(&self) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        yaac_hub::transfer::windows_to_wsl_path(&exe.to_string_lossy())
    }

    fn install_wsl_service(&self, service: &yaac_hub::transfer::WslService) -> Result<(), String> {
        if !cfg!(windows) {
            return Err("only YAAC for Windows sets up a hub in WSL".into());
        }
        crate::wsl_service::start_install(service)
    }
}

/// The Linux hub binary of exactly `build` for `arch`, as the release manifest of that build lists
/// it: what a transfer hands to `yaacd` on the new machine, and what the window puts into this
/// PC's WSL after an update (P423). An error is a sentence for the user.
#[cfg(feature = "hub")]
pub(crate) fn hub_asset(cfg: &Config, build: &str, arch: &str) -> Result<yaac_hub::transfer::HubAsset, String> {
    let found = find_build(cfg, build)?;
    hub_from_manifest(&found.manifest, arch)
}

#[cfg(feature = "hub")]
pub(crate) fn hub_from_manifest(manifest: &Manifest, arch: &str) -> Result<yaac_hub::transfer::HubAsset, String> {
    let name = yaac_hub::transfer::hub_asset_name(arch);
    let asset = manifest.asset(&name).ok_or_else(|| format!("YAAC {} has no hub for {arch} ({name} is not in its release).", manifest.label()))?;
    Ok(yaac_hub::transfer::HubAsset { url: asset.url.clone(), sha256: asset.sha256.clone(), size: asset.size })
}

/// Downloads the Linux hub of exactly `build` for `arch` ([`hub_asset`]) into `dir` (emptied
/// first), checking its size and SHA-256 as it comes in. Returns the verified file and what it
/// was checked against. Blocking: run it on a worker.
#[cfg(feature = "hub")]
pub(crate) fn download_hub(cfg: &Config, build: &str, arch: &str, dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<(PathBuf, yaac_hub::transfer::HubAsset), String> {
    let asset = hub_asset(cfg, build, arch)?;
    if cfg.https_only && !asset.url.starts_with("https://") {
        return Err("the hub's address is not HTTPS".into());
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let name = yaac_hub::transfer::hub_asset_name(arch);
    let (path, part) = (dir.join(&name), dir.join(format!("{name}.part")));
    let result = fetch(cfg, &asset.url, asset.size, &part, progress).and_then(|sha256| {
        if sha256 != asset.sha256 {
            return Err("the download does not match the release's SHA-256".into());
        }
        std::fs::rename(&part, &path).map_err(|e| e.to_string())
    });
    match result {
        Ok(()) => Ok((path, asset)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(dir);
            Err(e)
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// SHA-256 of a file, and its size.
pub(crate) fn hash_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((hex(&h.finalize()), n))
}

/// Writes `pending.json` through a temporary file, so a crash leaves the old one or none.
fn write_pending(dir: &Path, p: &Pending) -> std::io::Result<()> {
    let tmp = dir.join("pending.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(p).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, dir.join(PENDING))
}

/// What is in the updates folder.
pub(crate) fn read_pending(dir: &Path) -> PendingRead {
    let text = match std::fs::read(dir.join(PENDING)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PendingRead::Missing,
        Err(e) => return PendingRead::Invalid(e.to_string()),
    };
    match serde_json::from_slice::<Pending>(&text) {
        // Only an installer in the updates folder itself is ever run.
        Ok(p) if p.path.parent() != Some(dir) => PendingRead::Invalid(format!("{} is not in the updates folder", p.path.display())),
        Ok(p) => PendingRead::Found(p),
        Err(e) => PendingRead::Invalid(e.to_string()),
    }
}

/// Whether the installer on disk is still the one that was verified.
pub(crate) fn verify(p: &Pending) -> bool {
    hash_file(&p.path).is_ok_and(|(sha, size)| size == p.size && sha == p.sha256)
}

/// Deletes the pending update and every download in the updates folder (the install log
/// stays, for a failure to be looked into).
pub(crate) fn discard(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.filter_map(Result::ok) {
        let name = e.file_name().to_string_lossy().into_owned();
        if name != INSTALL_LOG && name != "windows-update.json" {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A pending update already downloaded and verified for this release, if there is one.
fn already_downloaded(dir: &Path, m: &Manifest) -> Option<Pending> {
    match read_pending(dir) {
        PendingRead::Found(p) if p.build == m.build && !p.attempted && m.installer().is_some_and(|i| i.sha256 == p.sha256) && verify(&p) => Some(p),
        _ => None,
    }
}

/// Downloads the installer into the updates folder, checking it against the manifest as it
/// comes in, and writes `pending.json` once it matches. `progress(done, total)` is called for
/// every chunk. Blocking: run it on a worker.
pub(crate) fn download(cfg: &Config, found: &Found, progress: &mut dyn FnMut(u64, u64)) -> Result<Pending, String> {
    let installer = found.manifest.installer().ok_or("the release has no installer")?;
    if cfg.https_only && !found.installer_url.starts_with("https://") {
        return Err("the installer's address is not HTTPS".into());
    }
    std::fs::create_dir_all(&cfg.dir).map_err(|e| format!("cannot create {}: {e}", cfg.dir.display()))?;
    // One download at a time in the folder: anything earlier goes.
    discard(&cfg.dir);
    let path = cfg.dir.join(&installer.name);
    let part = cfg.dir.join(format!("{}.part", installer.name));
    let result = (|| {
        let sha256 = fetch(cfg, &found.installer_url, installer.size, &part, progress)?;
        if sha256 != installer.sha256 {
            return Err("the download does not match the release's SHA-256".into());
        }
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        let pending = Pending { build: found.manifest.build, version: found.manifest.label(), path: path.clone(), sha256: installer.sha256.clone(), size: installer.size, attempted: false };
        write_pending(&cfg.dir, &pending).map_err(|e| format!("cannot write {PENDING}: {e}"))?;
        Ok(pending)
    })();
    if result.is_err() {
        discard(&cfg.dir);
    }
    result
}

/// Downloads `url` into `part` (at most `size` bytes, exactly `size` expected) and returns its
/// SHA-256 in hex.
#[cfg(any(feature = "desktop", feature = "hub"))]
pub(crate) fn fetch(cfg: &Config, url: &str, size: u64, part: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<String, String> {
    let mut resp = agent(cfg, None).get(url).call().map_err(|e| describe(&e))?;
    if resp.status().as_u16() != 200 {
        return Err(format!("the download answered HTTP {}", resp.status().as_u16()));
    }
    let body = resp.body_mut().with_config().limit(size.saturating_add(1)).reader();
    save_download(body, size, part, progress)
}

#[cfg(any(feature = "desktop", feature = "hub"))]
fn save_download(mut body: impl Read, size: u64, part: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<String, String> {
    let mut file = std::fs::File::create(part).map_err(|e| format!("cannot write {}: {e}", part.display()))?;
    let mut h = Sha256::new();
    let mut done = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    progress(0, size);
    loop {
        let k = body.read(&mut buf).map_err(|e| format!("the download stopped: {e}"))?;
        if k == 0 {
            break;
        }
        done += k as u64;
        if done > size {
            return Err("the download is larger than the release says".into());
        }
        h.update(&buf[..k]);
        file.write_all(&buf[..k]).map_err(|e| format!("cannot write {}: {e}", part.display()))?;
        progress(done, size);
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    if done != size {
        return Err(format!("the download ended early ({done} of {size} bytes)"));
    }
    Ok(hex(&h.finalize()))
}

/// A build without desktop or hub features has no HTTPS client.
#[cfg(not(any(feature = "desktop", feature = "hub")))]
pub(crate) fn fetch(_: &Config, _: &str, _: u64, _: &Path, _: &mut dyn FnMut(u64, u64)) -> Result<String, String> {
    Err(NO_CLIENT.into())
}

#[cfg(not(feature = "desktop"))]
const NO_CLIENT: &str = "this build has no updater";

/// How the installer is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallerUi {
    /// "Restart to update" in the window: Setup shows its progress (`/SILENT`).
    Progress,
    /// The hub, asked by the phone: nobody may be at the computer (`/VERYSILENT`).
    Unattended,
}

/// The installer's arguments: silent, no reboot, and `/RELAUNCH`, which starts YAAC (the
/// window, and with it the hub) once setup has finished (installer/yaac.iss).
pub(crate) fn installer_args(ui: InstallerUi, log: &Path) -> Vec<String> {
    let quiet = match ui {
        InstallerUi::Progress => "/SILENT",
        InstallerUi::Unattended => "/VERYSILENT",
    };
    [quiet, "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/RELAUNCH"].into_iter().map(str::to_owned).chain([format!("/LOG={}", log.display())]).collect()
}

/// Starts the installer with visible progress, to start YAAC again when it is done (`/RELAUNCH`), and
/// returns at once. It is marked attempted first, so a failed install is never run again.
pub(crate) fn run_installer(dir: &Path, p: &Pending) -> Result<(), String> {
    #[cfg(feature = "hub")]
    if let Some(data) = dir.parent().filter(|d| d.join(crate::wsl_update::MARKER).is_file()) {
        use crate::windows_update_record::{Outcome, Record, Step};
        if let Some(mut record) = Record::read(data).filter(|r| r.preflight == Some(Outcome::Done)) {
            record.build.clone_from(&p.version);
            record.set(data, Step::Windows, Outcome::Running, None)?;
            return spawn_installer(dir, p, InstallerUi::Progress, None).map(drop).map_err(|error| {
                let _ = record.set(data, Step::Windows, Outcome::Failed, Some(error.clone()));
                error
            });
        }
    }
    spawn_installer(dir, p, InstallerUi::Progress, None).map(drop)
}

fn spawn_installer(dir: &Path, p: &Pending, ui: InstallerUi, native_hub_op: Option<&yaac_protocol::OpId>) -> Result<std::process::Child, String> {
    if !matches!(read_pending(dir), PendingRead::Found(on_disk) if on_disk == *p && !on_disk.attempted) {
        return Err("The pending Windows installer changed or was already attempted.".into());
    }
    if !verify(p) {
        return Err("The verified Windows Setup changed on disk.".into());
    }
    write_pending(dir, &Pending { attempted: true, ..p.clone() }).map_err(|e| format!("cannot write {PENDING}: {e}"))?;
    let mut cmd = std::process::Command::new(&p.path);
    cmd.args(installer_args(ui, &dir.join(INSTALL_LOG))).current_dir(dir);
    if let Some(op) = native_hub_op {
        cmd.arg(format!("/HUBUPDATE={}", op.as_str()));
    }
    #[cfg(windows)]
    {
        // Out of the window's job when the job allows it: the installer outlives this window.
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        if let Ok(child) = cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB).spawn() {
            return Ok(child);
        }
        cmd.creation_flags(0);
        if !verify(p) {
            return Err("The verified Windows Setup changed on disk.".into());
        }
    }
    cmd.spawn().map_err(|e| format!("could not start the installer: {e}"))
}

/// What the Windows startup does about updates.
#[cfg(any(not(target_os = "linux"), test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AtStart {
    /// Start the window; the message (an update that did not install) is shown once.
    Continue(Option<String>),
    /// The installer was started: exit without opening the window.
    Exit,
}

/// Run before the window opens: installs a verified pending update for a newer build instead
/// of starting, and cleans up one that is spent, older, or not intact. `before_install` runs
/// first (this PC's hub in WSL is stopped, P423); when it fails the installer is not run, the
/// update stays downloaded, and why is said.
#[cfg(any(not(target_os = "linux"), test))]
pub(crate) fn at_start(dir: &Path, running: &str, before_install: impl FnOnce() -> Result<(), String>) -> AtStart {
    match decide_start(running, read_pending(dir), verify) {
        StartDecision::Start => AtStart::Continue(None),
        StartDecision::Discard(why) => {
            eprintln!("yaac: dropping the downloaded update: {why}");
            discard(dir);
            AtStart::Continue(None)
        }
        StartDecision::Failed(msg) => {
            discard(dir);
            AtStart::Continue(Some(format!("{msg} The installer's log is {}.", dir.join(INSTALL_LOG).display())))
        }
        StartDecision::Install(p) => match before_install() {
            // Kept, not attempted: "Restart to update" offers it again.
            Err(e) => AtStart::Continue(Some(format!("The update to YAAC {} was not installed: {e}", p.version))),
            Ok(()) => install_at_start(dir, &p),
        },
    }
}

#[cfg(any(not(target_os = "linux"), test))]
fn install_at_start(dir: &Path, p: &Pending) -> AtStart {
    match run_installer(dir, p) {
        Ok(()) => AtStart::Exit,
        Err(e) => {
            discard(dir);
            AtStart::Continue(Some(format!("The update to YAAC {} could not be installed: {e}", p.version)))
        }
    }
}

// ── The window's side ───────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum DesktopInstall {
    Windows,
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    Linux(linux::Install),
}

impl DesktopInstall {
    fn asset<'a>(&self, manifest: &'a Manifest) -> Result<&'a yaac_core::update::Artifact, String> {
        match self {
            Self::Windows => manifest.installer().ok_or_else(|| "the release has no installer".into()),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Self::Linux(_) => linux::asset(manifest),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DownloadSource {
    Latest(Found),
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    Hub(String),
}

impl DownloadSource {
    fn label(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Latest(found) => found.manifest.label().into(),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Self::Hub(build) => build.as_str().into(),
        }
    }

    pub(crate) fn version(&self) -> &str {
        match self {
            Self::Latest(found) => &found.manifest.version,
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Self::Hub(build) => build,
        }
    }
}

/// Where the update stands, for the title row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Nothing to offer.
    Idle,
    /// A newer release: the update icon.
    Available(Found),
    /// The mini progress bar.
    Downloading { source: DownloadSource, done: u64, total: u64 },
    /// Verified and waiting: "Restart to update".
    Ready(Pending),
    /// "Restart to update" was clicked and this PC's hub in WSL is being stopped first (P423);
    /// the installer runs once it has.
    StoppingHub { pending: Pending, label: String },
    /// The download failed; clicking tries again.
    Failed { source: DownloadSource, message: String },
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    Installing(String),
}

#[derive(Clone, Copy)]
pub(crate) enum CaptionAction {
    Download,
    Install,
}

pub(crate) struct Caption {
    pub tooltip: String,
    pub action: Option<CaptionAction>,
    pub progress: f64,
}

impl Phase {
    fn busy(&self) -> bool {
        match self {
            Self::Downloading { .. } | Self::StoppingHub { .. } => true,
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Self::Installing(_) => true,
            _ => false,
        }
    }

    pub(crate) fn caption(&self) -> Option<Caption> {
        let (tooltip, action, progress) = match self {
            Self::Idle => return None,
            Self::Available(found) => return Some(latest_caption(found)),
            Self::Downloading { source, done, total } => {
                let progress = if *total == 0 { 0.0 } else { (*done as f64 / *total as f64).clamp(0.0, 1.0) };
                let percent = done.saturating_mul(100).checked_div(*total).unwrap_or(0).min(100);
                (format!("Downloading YAAC {} · {percent}%", source.label()), None, progress)
            }
            Self::Ready(pending) => (format!("YAAC {} is downloaded · Restart to update", pending.version), Some(CaptionAction::Install), 0.0),
            Self::StoppingHub { pending, label } => (format!("Stopping the hub in {label} to install YAAC {}…", pending.version), None, 0.0),
            Self::Failed { source, message } => (format!("The download of YAAC {} failed: {message} · Try again", source.label()), Some(CaptionAction::Download), 0.0),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Self::Installing(build) => (format!("Installing YAAC {build}…"), None, 1.0),
        };
        Some(Caption { tooltip, action, progress })
    }
}

fn latest_caption(found: &Found) -> Caption {
    Caption {
        tooltip: format!("YAAC {} is available · Download", found.manifest.label()),
        action: Some(CaptionAction::Download),
        progress: 0.0,
    }
}

enum Msg {
    Checked(Result<Found, CheckError>, Option<Pending>, SystemTime),
    Progress(u64, u64),
    Downloaded(Result<Pending, String>),
    RefreshDeferred,
    WslSetupStarted(Result<(), String>),
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    InstallFailed { error: String, ready: Option<Pending> },
}

enum Request {
    Refresh,
    Download(DownloadSource),
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    Install(Pending, Box<dyn FnOnce() -> Result<(), String> + Send>),
}

/// The window's updater: what the title row and Settings show, and the workers behind them.
pub(crate) struct Updater {
    cfg: Option<Config>,
    install: DesktopInstall,
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    hub_build: Option<String>,
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    latest: Option<Found>,
    pub check: ReleaseCheck,
    pub last_checked: Option<SystemTime>,
    pub phase: Phase,
    /// An update that did not install, shown once in a dialog.
    pub notice: Option<String>,
    build: &'static str,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    requests: Option<mpsc::Sender<Request>>,
    pub(crate) refreshing: bool,
    /// The installer was started after the hub in WSL stopped: the window quits.
    quit: bool,
    /// The hub in WSL was stopped (or not) and the installer did not start: the window attaches
    /// again.
    reattach: bool,
}

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater").field("check", &self.check).field("phase", &self.phase).finish_non_exhaustive()
    }
}

impl Updater {
    /// An updater that never checks, and why (shown in Components).
    pub(crate) fn off(why: &str) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cfg: None,
            install: DesktopInstall::Windows,
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            hub_build: None,
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            latest: None,
            check: ReleaseCheck::Off(why.to_owned()), last_checked: None, phase: Phase::Idle, notice: None, build: crate::BUILD, tx, rx, requests: None, refreshing: false, quit: false, reattach: false }
    }

    /// An updater for this build that will check `cfg` once the window is up ([`Self::start`]).
    pub(crate) fn new(cfg: Config, build: &'static str, notice: Option<String>) -> Self {
        let mut u = Self::off("");
        if yaac_core::update::build_number(build).is_none() {
            u.check = ReleaseCheck::Off("this is a development build; it is not updated from releases".into());
        } else {
            u.cfg = Some(cfg);
            u.check = ReleaseCheck::Checking;
        }
        u.build = build;
        u.notice = notice;
        u
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn for_linux(root: &Path, build: &'static str, local_selected: bool) -> Self {
        let install = match linux::Install::current() {
            Ok(install) => install,
            Err(e) => return Self::off(&e),
        };
        let dir = install.updates(root);
        // A relaunch on This PC would run the local hub's normal build handover.
        let notice = if local_selected { None } else { install.at_start(&dir, build) };
        let mut updater = Self::new(Config::github(dir), build, notice);
        updater.install = DesktopInstall::Linux(install);
        updater
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn is_linux(&self) -> bool {
        matches!(self.install, DesktopInstall::Linux(_))
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn follow_hub(&mut self, remote: bool, hub: Option<&str>) -> bool {
        let target = if self.cfg.is_some() && self.is_linux() {
            hub_update_target(self.build, remote, hub)
        } else {
            None
        };
        if self.hub_build.as_deref() != target {
            self.hub_build = target.map(str::to_owned);
        }
        target.is_some()
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn package_managed(&self) -> bool {
        matches!(&self.check, ReleaseCheck::Off(reason) if reason == PACKAGE_MANAGED)
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn hub_caption(&self) -> Option<Caption> {
        self.hub_build.as_ref()?;
        self.caption()
    }

    /// An exact hub offer takes precedence over the latest release, even if a different
    /// release was already downloaded. An operation already in flight is allowed to finish.
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    fn hub_offer(&self) -> Option<&str> {
        let build = self.hub_build.as_deref()?;
        match &self.phase {
            Phase::Ready(p) if p.version == build => None,
            Phase::Failed { source: DownloadSource::Hub(failed), .. } if failed == build => None,
            phase if phase.busy() => None,
            _ => Some(build),
        }
    }

    pub(crate) fn caption(&self) -> Option<Caption> {
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        {
            if let Some(build) = self.hub_offer() {
                return Some(Caption { tooltip: format!("The hub runs YAAC {build}. Update this window to {build} · Download"), action: Some(CaptionAction::Download), progress: 0.0 });
            }
            if self.stale_hub_failure() {
                return self.latest_offer().map(latest_caption);
            }
        }
        self.phase.caption()
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    fn stale_hub_failure(&self) -> bool {
        matches!(&self.phase, Phase::Failed { source: DownloadSource::Hub(build), .. } if self.hub_build.as_ref() != Some(build))
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    fn latest_offer(&self) -> Option<&Found> {
        self.latest.as_ref().filter(|f| offer(self.build, f.manifest.build) == Offer::Newer)
    }

    fn latest_phase(build: &str, found: Found) -> Phase {
        if offer(build, found.manifest.build) == Offer::Newer { Phase::Available(found) } else { Phase::Idle }
    }

    /// Starts the updater worker. It waits until a check is due or a download is requested.
    pub(crate) fn start(&mut self, ctx: &egui::Context) {
        self.start_with_clock(ctx, Instant::now);
    }

    fn start_with_clock(&mut self, ctx: &egui::Context, now: impl FnMut() -> Instant + Send + 'static) {
        let Some(cfg) = self.cfg.clone() else { return };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let build = self.build;
        let install = self.install.clone();
        let (send, requests) = mpsc::channel();
        match std::thread::Builder::new().name("yaac-updater".into()).spawn(move || {
            run_worker(&cfg, &install, build, &requests, now, |msg| {
                if tx.send(msg).is_ok() {
                    ctx.request_repaint();
                }
            });
        }) {
            Ok(_) => self.requests = Some(send),
            Err(e) => self.check = ReleaseCheck::Unavailable(format!("could not start the update worker: {e}")),
        }
    }

    /// Takes the worker's results, including while the window is in the tray.
    pub(crate) fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Checked(result, ready, checked_at) => {
                    self.refreshing = false;
                    self.last_checked = Some(checked_at);
                    match result {
                        Ok(found) => {
                            self.check = ReleaseCheck::Latest { version: found.manifest.version.clone(), build: found.manifest.build };
                            // A click during the check queues the installer the user chose.
                            #[cfg(all(target_os = "linux", feature = "desktop"))]
                            {
                                self.latest = Some(found.clone());
                                // Keep an exact-build error visible until the user retries.
                                if matches!(&self.phase, Phase::Failed { source: DownloadSource::Hub(_), .. }) && !self.stale_hub_failure() {
                                    continue;
                                }
                            }
                            if !self.phase.busy() {
                                self.phase = ready.map_or_else(|| Self::latest_phase(self.build, found), Phase::Ready);
                            }
                        }
                        Err(error) => self.check = ReleaseCheck::Unavailable(error.message),
                    }
                }
                Msg::Progress(d, t) => {
                    if let Phase::Downloading { done, total, .. } = &mut self.phase {
                        (*done, *total) = (d, t);
                    }
                }
                Msg::Downloaded(Ok(p)) => self.phase = Phase::Ready(p),
                Msg::Downloaded(Err(message)) => {
                    if let Phase::Downloading { source, .. } = &self.phase {
                        self.phase = Phase::Failed { source: source.clone(), message };
                    }
                }
                Msg::RefreshDeferred => self.refreshing = false,
                #[cfg(all(target_os = "linux", feature = "desktop"))]
                Msg::InstallFailed { error, ready } => {
                    self.notice = Some(error);
                    self.phase = ready.map_or_else(|| self.latest.clone().map_or(Phase::Idle, |found| Self::latest_phase(self.build, found)), Phase::Ready);
                }
                Msg::WslSetupStarted(result) => {
                    let Phase::StoppingHub { pending, .. } = &self.phase else { continue };
                    let pending = pending.clone();
                    match result {
                        Ok(()) => self.quit = true,
                        Err(e) => {
                            self.notice = Some(e);
                            self.reattach = true;
                        }
                    }
                    self.phase = Phase::Ready(pending);
                }
            }
        }
    }

    /// Check now on the existing worker, subject to the server's retry delay.
    pub(crate) fn refresh(&mut self) {
        if self.refreshing || self.phase.busy() || matches!(self.phase, Phase::Ready(_))
            || matches!(self.check, ReleaseCheck::Checking)
        {
            return;
        }
        if let Some(send) = &self.requests {
            self.refreshing = send.send(Request::Refresh).is_ok();
        }
    }

    /// Queues the offered download on the updater worker.
    pub(crate) fn download(&mut self) {
        let Some(requests) = &self.requests else { return };
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        let exact = self.hub_offer().map(|build| DownloadSource::Hub(build.to_owned()));
        #[cfg(not(all(target_os = "linux", feature = "desktop")))]
        let exact: Option<DownloadSource> = None;
        let source = exact.or_else(|| {
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            if self.stale_hub_failure() {
                return self.latest_offer().cloned().map(DownloadSource::Latest);
            }
            match &self.phase {
                Phase::Available(found) => Some(DownloadSource::Latest(found.clone())),
                Phase::Failed { source, .. } => Some(source.clone()),
                _ => None,
            }
        });
        let Some(source) = source else { return };
        let total = match &source {
            DownloadSource::Latest(found) => self.install.asset(&found.manifest).map_or(0, |a| a.size),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            DownloadSource::Hub(_) => 0,
        };
        if requests.send(Request::Download(source.clone())).is_ok() {
            self.phase = Phase::Downloading { source, done: 0, total };
        } else {
            self.phase = Phase::Failed { source, message: "the update worker has stopped".into() };
        }
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(crate) fn restart_linux(&mut self, flush: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
        let (Some(requests), Phase::Ready(p)) = (&self.requests, &self.phase) else { return Err("no update is ready".into()) };
        if self.hub_offer().is_some() {
            return Err("Download the hub's build to update this window.".into());
        }
        requests.send(Request::Install(p.clone(), Box::new(flush))).map_err(|_| "the update worker has stopped")?;
        self.phase = Phase::Installing(p.version.clone());
        Ok(())
    }

    /// Runs the downloaded installer; the caller then quits the window.
    pub(crate) fn install(&mut self) -> Result<(), String> {
        let (Some(cfg), Phase::Ready(p)) = (&self.cfg, &self.phase) else { return Err("no update is ready".into()) };
        run_installer(&cfg.dir, p)
    }

    /// "Restart to update" while this PC's hub runs in WSL (`label`, P423): `stop` runs on a
    /// worker, and only when it succeeds is the installer started; then [`Self::take_quit`]
    /// says so. When it fails the update stays ready, why is the notice, and
    /// [`Self::take_reattach`] says so.
    pub(crate) fn install_after(&mut self, ctx: &egui::Context, label: String, stop: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
        let (Some(cfg), Phase::Ready(p)) = (&self.cfg, &self.phase) else { return Err("no update is ready".into()) };
        let dir = cfg.dir.clone();
        let pending = p.clone();
        let for_worker = pending.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("yaac-update-stop-hub".into())
            .spawn(move || {
                let result = stop().and_then(|()| run_installer(&dir, &for_worker));
                let _ = tx.send(Msg::WslSetupStarted(result));
                ctx.request_repaint();
            })
            .map_err(|e| format!("could not stop the hub in {label}: {e}"))?;
        self.phase = Phase::StoppingHub { pending, label };
        Ok(())
    }

    /// The installer has started: quit the window (once).
    pub(crate) fn take_quit(&mut self) -> bool {
        std::mem::take(&mut self.quit)
    }

    /// The update did not start after stopping the hub in WSL: attach again (once).
    pub(crate) fn take_reattach(&mut self) -> bool {
        std::mem::take(&mut self.reattach)
    }

    /// Where releases are read from, for a release build on Windows.
    pub(crate) fn config(&self) -> Option<&Config> {
        match &self.install {
            DesktopInstall::Windows => self.cfg.as_ref(),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            DesktopInstall::Linux(_) => None,
        }
    }

    /// The width the title row gives the update item (0 when there is none).
    pub(crate) fn title_width(&self) -> f32 {
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        {
            if self.hub_offer().is_some() {
                return TITLE_W;
            }
            if self.stale_hub_failure() {
                return if self.latest_offer().is_some() { TITLE_W } else { 0.0 };
            }
        }
        if matches!(self.phase, Phase::Idle) { 0.0 } else { TITLE_W }
    }
}

/// Runs both network operations in order. While a verified installer is pending the worker
/// waits for the window to exit. A download requested during a check runs after it finishes.
fn run_worker(
    cfg: &Config,
    install: &DesktopInstall,
    build: &str,
    requests: &mpsc::Receiver<Request>,
    mut now: impl FnMut() -> Instant,
    notify: impl Fn(Msg),
) {
    use mpsc::RecvTimeoutError::{Disconnected, Timeout};

    let mut last_check = None;
    let mut rate_limit = Duration::ZERO;
    let mut pending = false;
    loop {
        let time = now();
        let schedule = next_check(build, time, last_check, pending, rate_limit);
        let request = match schedule {
            CheckSchedule::Paused => requests.recv().map_err(|_| Disconnected),
            CheckSchedule::Wait(remaining) => requests.recv_timeout(remaining),
            CheckSchedule::Due => requests.recv_timeout(Duration::ZERO),
        };
        match request {
            Ok(Request::Download(source)) => {
                let started = Instant::now();
                let mut throttle = Throttle::default();
                let mut progress = |done, total| {
                    if throttle.should_show(done, total, started.elapsed().as_secs_f64()) {
                        notify(Msg::Progress(done, total));
                    }
                };
                let result = (|| {
                    let found = match source {
                        DownloadSource::Latest(found) => found,
                        #[cfg(all(target_os = "linux", feature = "desktop"))]
                        DownloadSource::Hub(build) => check_asset(cfg, install, Some(&build)).map_err(|e| e.message)?,
                    };
                    match install {
                        DesktopInstall::Windows => download(cfg, &found, &mut progress),
                        #[cfg(all(target_os = "linux", feature = "desktop"))]
                        DesktopInstall::Linux(install) => linux::download(install, cfg, &found, &mut progress),
                    }
                })();
                pending = result.is_ok();
                notify(Msg::Downloaded(result));
                continue;
            }
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            Ok(Request::Install(update, flush)) => {
                let DesktopInstall::Linux(install) = install else { continue };
                let result = flush();
                pending = result.is_err();
                let error = result.err().unwrap_or_else(|| install.restart(&cfg.dir, &update));
                notify(Msg::InstallFailed { error, ready: pending.then_some(update) });
                continue;
            }
            Ok(Request::Refresh) if pending || (rate_limit > Duration::ZERO
                && last_check.is_some_and(|last| now().saturating_duration_since(last) < rate_limit)) => {
                notify(Msg::RefreshDeferred);
                continue;
            }
            Ok(Request::Refresh) => {}
            Err(Timeout) if schedule == CheckSchedule::Due => {}
            Err(Timeout) => continue,
            Err(Disconnected) => break,
        }
        let found = match install {
            DesktopInstall::Windows => check(cfg),
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            DesktopInstall::Linux(_) => check_asset(cfg, install, None),
        };
        let ready = match (&found, install) {
            (Ok(f), DesktopInstall::Windows) if offer(build, f.manifest.build) == Offer::Newer => already_downloaded(&cfg.dir, &f.manifest),
            _ => None,
        };
        pending = ready.is_some();
        let checked_at = SystemTime::now();
        last_check = Some(now());
        rate_limit = found.as_ref().err().map_or(Duration::ZERO, |e| e.rate_limit_delay(checked_at));
        notify(Msg::Checked(found, ready, checked_at));
    }
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn hub_update_target<'a>(running: &str, remote: bool, hub: Option<&'a str>) -> Option<&'a str> {
    let build = hub.filter(|_| remote)?;
    (release_tag(build).is_some() && yaac_core::update::offers_host_update(build, Some(running))).then_some(build)
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
pub(crate) fn older_hub_message(hub: &str) -> String {
    format!("The hub runs YAAC {hub} and is older than this window. Update the hub to YAAC {} to connect.", crate::BUILD)
}

/// Confirmation shared by egui, WPF and the Android update row.
pub(crate) fn hub_update_confirmation(pc: &str, build: &str, kind: Option<yaac_protocol::attach::HubKind>) -> String {
    use yaac_protocol::attach::HubKind;
    let action = match kind {
        Some(HubKind::Windows) => "Windows Setup replaces the shared Windows window and hub executable.",
        Some(HubKind::Wsl) => "Windows Setup updates YAAC for Windows if needed. The WSL service then switches to the verified Linux hub binary.",
        Some(HubKind::UserUnit | HubKind::SystemUnit) => "The hub's service switches to the verified binary and restores the previous build if the new hub fails to answer.",
        _ => "The hub installs the verified build using its host's updater.",
    };
    format!("{pc} downloads YAAC {build} from GitHub and checks it against the release. {action} \
        Running turns keep going on the targets. This device reconnects when the hub answers.")
}

/// The update item's width in the title row.
pub(crate) const TITLE_W: f32 = 40.0;

#[cfg(test)]
pub(crate) mod tests {
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;

    type Routes = Vec<(String, u16, Vec<u8>)>;
    /// Each request's path and User-Agent.
    type Log = Arc<Mutex<Vec<(String, Option<String>)>>>;

    /// A tiny HTTP/1.1 server on 127.0.0.1. `routes` gets the server's own base URL (so the
    /// release can point at the manifest and the manifest at the installer) and maps a path to
    /// a status and a body. Every request's path and User-Agent are logged.
    pub(crate) struct Server {
        pub(crate) base: String,
        log: Log,
        routes: Arc<Mutex<Routes>>,
    }

    pub(crate) fn serve(routes: impl FnOnce(&str) -> Routes) -> Server {
        serve_with_headers(routes, "")
    }

    fn serve_with_headers(routes: impl FnOnce(&str) -> Routes, headers: &'static str) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Arc::new(Mutex::new(routes(&base)));
        let active_routes = routes.clone();
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                let mut agent = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.eq_ignore_ascii_case("user-agent")
                    {
                        agent = Some(v.trim().to_owned());
                    }
                }
                seen.lock().unwrap().push((path.clone(), agent));
                let (status, body) = active_routes.lock().unwrap().iter().find(|(p, _, _)| *p == path).map_or((404, b"not found".to_vec()), |(_, s, b)| (*s, b.clone()));
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        Server { base, log, routes }
    }

    const LATEST: &str = "/repos/lelemm/yaac/releases/latest";
    const SETUP: &str = "YAAC-Setup-0.1.0-build.7.exe";

    pub(crate) fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    fn manifest(base: &str, build: u64, size: usize, sha256: &str) -> String {
        serde_json::json!({
            "schema": 1, "version": "0.1.0", "build": build, "tag": "v0.1.0", "releasedAt": "2026-11-21T12:00:00.000Z",
            "artifacts": [
                { "name": SETUP, "component": "installer", "version": format!("0.1.0+{build}"), "size": size, "sha256": sha256, "url": format!("{base}/from-manifest/{SETUP}") },
                { "name": "yaac.exe", "component": "app", "version": format!("0.1.0+{build}"), "size": 3, "sha256": sha(b"abc"), "url": format!("{base}/yaac.exe") }
            ]
        })
        .to_string()
    }

    fn release(base: &str) -> String {
        serde_json::json!({
            "tag_name": "v0.1.0",
            "assets": [
                { "name": "manifest.json", "browser_download_url": format!("{base}/download/manifest.json") },
                { "name": SETUP, "browser_download_url": format!("{base}/download/{SETUP}") }
            ]
        })
        .to_string()
    }

    /// A fake release host: the latest release, its manifest (build 7, saying `claimed` for
    /// the installer), and the installer's bytes.
    fn fake_host(installer: &'static [u8], claimed: Option<String>) -> Server {
        serve(move |b| {
            let sha256 = claimed.unwrap_or_else(|| sha(installer));
            vec![
                (LATEST.to_owned(), 200, release(b).into_bytes()),
                ("/download/manifest.json".to_owned(), 200, manifest(b, 7, installer.len(), &sha256).into_bytes()),
                (format!("/download/{SETUP}"), 200, installer.to_vec()),
            ]
        })
    }

    fn config(server: &Server, dir: &Path) -> Config {
        Config { latest_url: format!("{}{LATEST}", server.base), dir: dir.to_path_buf(), https_only: false, timeout: Duration::from_secs(5) }
    }

    const BYTES: &[u8] = b"pretend this is an Inno Setup installer";

    #[test]
    fn check_download_verify_and_the_pending_file_end_to_end() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let server = fake_host(BYTES, None);
        let cfg = config(&server, &dir);
        let found = check(&cfg).unwrap();
        assert_eq!(found.manifest.build, 7);
        assert_eq!(offer("0.1.0+6", found.manifest.build), Offer::Newer);
        assert_eq!(found.installer_url, format!("{}/download/{SETUP}", server.base), "the release's own asset URL is preferred");
        let mut calls = Vec::new();
        let p = download(&cfg, &found, &mut |d, t| calls.push((d, t))).unwrap();
        assert_eq!(calls.first(), Some(&(0, BYTES.len() as u64)));
        assert_eq!(calls.last(), Some(&(BYTES.len() as u64, BYTES.len() as u64)));
        assert_eq!(p.path, dir.join(SETUP));
        assert_eq!(std::fs::read(&p.path).unwrap(), BYTES);
        assert_eq!(p.sha256, sha(BYTES));
        assert!(!p.attempted);
        assert!(verify(&p));
        // pending.json is what was returned, and no partial file is left.
        assert_eq!(read_pending(&dir), PendingRead::Found(p.clone()));
        assert!(!dir.join(format!("{SETUP}.part")).exists());
        // Found again at the next check, so it is not downloaded twice.
        assert_eq!(already_downloaded(&dir, &found.manifest), Some(p));
        // Every request said only the generic User-Agent.
        let log = server.log.lock().unwrap().clone();
        let setup = format!("/download/{SETUP}");
        assert_eq!(log.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), [LATEST, "/download/manifest.json", setup.as_str()]);
        assert!(log.iter().all(|(_, a)| a.as_deref() == Some(USER_AGENT)));
    }

    #[test]
    fn the_hub_finds_exactly_the_phones_build_and_installs_it_unattended() {
        use yaac_hub::host_update::HostInstaller as _;
        assert_eq!(release_tag("0.1.0+1060").as_deref(), Some("v0.1.0-build.1060"));
        assert_eq!(release_tag("0.1.0+dev.ab"), None);
        assert_eq!(release_tag("0.1.0/../x+7"), None);
        let args = installer_args(InstallerUi::Unattended, Path::new("u/install.log"));
        assert!(args.contains(&"/VERYSILENT".to_owned()) && args.contains(&"/RELAUNCH".to_owned()) && !args.contains(&"/SILENT".to_owned()), "{args:?}");
        assert!(installer_args(InstallerUi::Progress, Path::new("l")).contains(&"/SILENT".to_owned()));

        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let server = serve(|b| vec![
            ("/repos/lelemm/yaac/releases/tags/v0.1.0-build.7".to_owned(), 200, release(b).into_bytes()),
            ("/download/manifest.json".to_owned(), 200, manifest(b, 7, BYTES.len(), &sha(BYTES)).into_bytes()),
            (format!("/download/{SETUP}"), 200, BYTES.to_vec()),
        ]);
        let hub = HubInstaller::new(config(&server, &dir));
        // Not published: said so, nothing downloaded.
        assert!(hub.find("0.1.0+8").unwrap_err().contains("no published release"));
        // A development build has no release.
        assert!(hub.find("0.1.0+dev").is_err());
        let release = hub.find("0.1.0+7").unwrap();
        assert_eq!((release.build.as_str(), release.size), ("0.1.0+7", BYTES.len() as u64));
        let mut last = (0, 0);
        hub.download(&release, &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(last, (BYTES.len() as u64, BYTES.len() as u64));
        let PendingRead::Found(p) = read_pending(&dir) else { panic!("verified and pending") };
        assert!(verify(&p) && !p.attempted);
        // Starting it marks it attempted first (here it is no executable, so it fails to start).
        let started = hub.install(&release);
        let PendingRead::Found(after) = read_pending(&dir) else { panic!("still there") };
        assert!(after.attempted);
        if cfg!(unix) {
            assert!(started.is_err());
        }
        // One download, one install: never again without a new download.
        assert!(hub.install(&release).unwrap_err().contains("nothing is downloaded"));
    }

    #[test]
    fn a_download_that_does_not_match_the_manifest_leaves_nothing() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let server = fake_host(BYTES, Some(sha(b"something else")));
        let cfg = config(&server, &dir);
        let found = check(&cfg).unwrap();
        let err = download(&cfg, &found, &mut |_, _| {}).unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");
        assert_eq!(read_pending(&dir), PendingRead::Missing);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "the bad file is deleted");
        // A size that differs is refused too.
        let server = serve(|b| {
            vec![
                (LATEST.to_owned(), 200, release(b).into_bytes()),
                ("/download/manifest.json".to_owned(), 200, manifest(b, 7, BYTES.len() + 5, &sha(BYTES)).into_bytes()),
                (format!("/download/{SETUP}"), 200, BYTES.to_vec()),
            ]
        });
        let cfg = config(&server, &dir);
        let found = check(&cfg).unwrap();
        let err = download(&cfg, &found, &mut |_, _| {}).unwrap_err();
        assert!(err.contains("early"), "{err}");
        assert_eq!(read_pending(&dir), PendingRead::Missing);
    }

    #[test]
    fn no_release_offline_and_rate_limits_are_reasons_not_errors_to_show() {
        let t = tempfile::tempdir().unwrap();
        let none = serve(|_| Vec::new());
        assert!(check(&config(&none, t.path())).unwrap_err().message.contains("no release"));
        let limited = serve(|_| vec![(LATEST.to_owned(), 429, b"{}".to_vec())]);
        assert!(check(&config(&limited, t.path())).unwrap_err().message.contains("rate limit"));
        let limited = serve_with_headers(
            |_| vec![(LATEST.to_owned(), 403, b"{}".to_vec())],
            "x-ratelimit-remaining: 0\r\nx-ratelimit-reset: 1900\r\nretry-after: 700\r\n",
        );
        let error = check(&config(&limited, t.path())).unwrap_err();
        let checked_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        assert_eq!(error.rate_limit_delay(checked_at), Duration::from_secs(900));
        assert_eq!(error.rate_limit_delay(checked_at + Duration::from_secs(300)), Duration::from_secs(700));
        // Nothing listening.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cfg = Config { latest_url: format!("http://127.0.0.1:{port}{LATEST}"), dir: t.path().into(), https_only: false, timeout: Duration::from_secs(2) };
        assert!(check(&cfg).is_err());
        // Production refuses plain HTTP.
        let server = fake_host(BYTES, None);
        let cfg = Config { https_only: true, ..config(&server, t.path()) };
        assert!(check(&cfg).is_err());
    }

    fn pending_in(dir: &Path, build: u64, attempted: bool) -> Pending {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(SETUP);
        std::fs::write(&path, BYTES).unwrap();
        let p = Pending { build, version: format!("0.1.0+{build}"), path, sha256: sha(BYTES), size: BYTES.len() as u64, attempted };
        write_pending(dir, &p).unwrap();
        p
    }

    #[test]
    fn at_start_spent_or_broken_updates_are_cleaned_up_and_failures_said_once() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        // None: start.
        assert_eq!(at_start(&dir, "0.1.0+6", || Ok(())), AtStart::Continue(None));
        // The update went in (this is its build): cleaned up, start.
        pending_in(&dir, 7, true);
        assert_eq!(at_start(&dir, "0.1.0+7", || Ok(())), AtStart::Continue(None));
        assert_eq!(read_pending(&dir), PendingRead::Missing);
        assert!(!dir.join(SETUP).exists());
        // Unreadable: cleaned up, start.
        std::fs::write(dir.join(PENDING), "{ not json").unwrap();
        assert_eq!(at_start(&dir, "0.1.0+6", || Ok(())), AtStart::Continue(None));
        assert_eq!(read_pending(&dir), PendingRead::Missing);
        // Changed on disk since it was verified: never run.
        let p = pending_in(&dir, 7, false);
        std::fs::write(&p.path, b"tampered").unwrap();
        assert_eq!(at_start(&dir, "0.1.0+6", || Ok(())), AtStart::Continue(None));
        assert_eq!(read_pending(&dir), PendingRead::Missing);
        // Pointing outside the updates folder: refused.
        let mut p = pending_in(&dir, 7, false);
        p.path = t.path().join("elsewhere.exe");
        write_pending(&dir, &p).unwrap();
        assert!(matches!(read_pending(&dir), PendingRead::Invalid(_)));
        // The installer ran and this build is still older: start, with the message, once.
        pending_in(&dir, 7, true);
        let AtStart::Continue(Some(msg)) = at_start(&dir, "0.1.0+6", || Ok(())) else { panic!("a message") };
        assert!(msg.contains("0.1.0+7"), "{msg}");
        assert_eq!(at_start(&dir, "0.1.0+6", || Ok(())), AtStart::Continue(None), "said once");
        // A development build leaves a pending update alone.
        pending_in(&dir, 7, false);
        assert_eq!(at_start(&dir, "0.1.0+dev.ab", || Ok(())), AtStart::Continue(None));
        assert!(matches!(read_pending(&dir), PendingRead::Found(_)));
    }

    #[test]
    fn running_the_installer_marks_the_update_attempted_first() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let p = pending_in(&dir, 7, false);
        // Not an executable here: starting it fails, but the mark is already written, so the
        // next start does not try again.
        let err = run_installer(&dir, &p);
        let PendingRead::Found(after) = read_pending(&dir) else { panic!("still there") };
        assert!(after.attempted);
        if cfg!(unix) {
            assert!(err.is_err());
            // A newer verified update that cannot be started: start the window, say why.
            pending_in(&dir, 7, false);
            assert!(matches!(at_start(&dir, "0.1.0+6", || Ok(())), AtStart::Continue(Some(_))));
            assert_eq!(read_pending(&dir), PendingRead::Missing);
        }
    }

    #[test]
    fn at_start_the_hub_in_wsl_is_stopped_before_the_installer_runs() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        // It could not be stopped: the installer is not run, the update stays as it was.
        let p = pending_in(&dir, 7, false);
        let AtStart::Continue(Some(msg)) = at_start(&dir, "0.1.0+6", || Err("the hub in WSL (Ubuntu) could not be stopped: x".into())) else { panic!("a message") };
        assert!(msg.contains("0.1.0+7 was not installed") && msg.contains("could not be stopped"), "{msg}");
        assert_eq!(read_pending(&dir), PendingRead::Found(p), "not attempted, still verified");
        // Nothing to install: nothing is stopped.
        let mut stopped = false;
        assert_eq!(at_start(&dir, "0.1.0+7", || { stopped = true; Ok(()) }), AtStart::Continue(None));
        assert!(!stopped);
        // Stopped: then the installer runs (here it is no executable, so it fails to start).
        pending_in(&dir, 7, false);
        let mut stopped = false;
        let r = at_start(&dir, "0.1.0+6", || { stopped = true; Ok(()) });
        assert!(stopped);
        if cfg!(unix) {
            assert!(matches!(r, AtStart::Continue(Some(ref m)) if m.contains("could not be installed")), "{r:?}");
        }
    }

    #[test]
    fn restart_to_update_waits_for_the_hub_in_wsl_to_stop() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let ctx = egui::Context::default();
        let wait = |u: &mut Updater| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while matches!(u.phase, Phase::StoppingHub { .. }) {
                assert!(Instant::now() < deadline, "timed out: {u:?}");
                std::thread::sleep(Duration::from_millis(5));
                u.poll();
            }
        };
        let cfg = Config { latest_url: "http://127.0.0.1:9/x".into(), dir: dir.clone(), https_only: false, timeout: Duration::from_secs(1) };
        let mut u = Updater::new(cfg, "0.1.0+6", None);
        assert!(u.install_after(&ctx, "Ubuntu (WSL)".into(), || Ok(())).is_err(), "nothing is ready");
        let p = pending_in(&dir, 7, false);
        u.phase = Phase::Ready(p.clone());
        // It could not be stopped: still ready, why is said, attach again; no installer.
        u.install_after(&ctx, "Ubuntu (WSL)".into(), || Err("the hub in WSL (Ubuntu) could not be stopped".into())).unwrap();
        let caption = u.phase.caption().unwrap();
        assert!(caption.tooltip.contains("Stopping the hub in Ubuntu (WSL)") && caption.action.is_none(), "{}", caption.tooltip);
        u.refresh();
        assert!(!u.refreshing, "no check while stopping");
        wait(&mut u);
        assert_eq!(u.phase, Phase::Ready(p.clone()));
        assert!(u.notice.take().unwrap().contains("could not be stopped"));
        assert!(u.take_reattach() && !u.take_reattach(), "once");
        assert!(!u.take_quit());
        assert_eq!(read_pending(&dir), PendingRead::Found(p.clone()), "not attempted");
        // Stopped: the installer is started (marked attempted first). Here it is no executable.
        u.install_after(&ctx, "Ubuntu (WSL)".into(), || Ok(())).unwrap();
        wait(&mut u);
        let PendingRead::Found(after) = read_pending(&dir) else { panic!("still there") };
        assert!(after.attempted);
        if cfg!(unix) {
            assert!(u.notice.is_some() && u.take_reattach() && !u.take_quit());
        }
    }

    #[test]
    fn the_hub_for_wsl_is_the_windows_builds_own_and_verified() {
        const HUB: &[u8] = b"pretend this is the Linux hub";
        let manifest_with = |b: &str, sha256: &str| {
            let mut m: serde_json::Value = serde_json::from_str(&manifest(b, 7, BYTES.len(), &sha(BYTES))).unwrap();
            m["artifacts"].as_array_mut().unwrap().push(serde_json::json!({
                "name": "yaac-hub-linux-x86_64", "component": "hub-linux-x86_64", "version": "0.1.0+7", "size": HUB.len(), "sha256": sha256, "url": format!("{b}/hub")
            }));
            m.to_string().into_bytes()
        };
        let routes = |claimed: Option<String>| move |b: &str| vec![
            ("/repos/lelemm/yaac/releases/tags/v0.1.0-build.7".to_owned(), 200, release(b).into_bytes()),
            ("/download/manifest.json".to_owned(), 200, manifest_with(b, &claimed.unwrap_or_else(|| sha(HUB)))),
            ("/hub".to_owned(), 200, HUB.to_vec()),
        ];
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("wsl-hub-update");
        let server = serve(routes(None));
        let cfg = config(&server, &t.path().join("updates"));
        let mut last = (0, 0);
        let (file, asset) = download_hub(&cfg, "0.1.0+7", "x86_64", &dir, &mut |d, n| last = (d, n)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), HUB);
        assert_eq!((asset.sha256.as_str(), asset.size), (sha(HUB).as_str(), HUB.len() as u64));
        assert_eq!(last, (HUB.len() as u64, HUB.len() as u64));
        assert_eq!(asset, hub_asset(&cfg, "0.1.0+7", "x86_64").unwrap(), "the transfer's lookup");
        std::fs::remove_dir_all(&dir).unwrap();
        // Not published for that arch, or not that build: said, nothing kept.
        assert!(download_hub(&cfg, "0.1.0+7", "aarch64", &dir, &mut |_, _| {}).unwrap_err().contains("no hub for aarch64"));
        assert!(download_hub(&cfg, "0.1.0+8", "x86_64", &dir, &mut |_, _| {}).is_err());
        assert!(!dir.exists());
        // A mismatch is refused and deleted.
        let server = serve(routes(Some(sha(b"other"))));
        let cfg = config(&server, &t.path().join("updates"));
        assert!(download_hub(&cfg, "0.1.0+7", "x86_64", &dir, &mut |_, _| {}).unwrap_err().contains("SHA-256"));
        assert!(!dir.exists());
    }

    #[test]
    fn manual_refresh_checks_without_waiting_for_the_schedule() {
        let t = tempfile::tempdir().unwrap();
        let server = fake_host(BYTES, None);
        let ctx = egui::Context::default();
        let mut u = Updater::new(config(&server, &t.path().join("updates")), "0.1.0+7", None);
        let now = Instant::now();
        u.start_with_clock(&ctx, move || now);
        let wait = |u: &mut Updater, build| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !matches!(u.check, ReleaseCheck::Latest { build: n, .. } if n == build) {
                assert!(Instant::now() < deadline, "timed out: {u:?}");
                std::thread::sleep(Duration::from_millis(10));
                u.poll();
            }
        };
        wait(&mut u, 7);
        {
            let mut routes = server.routes.lock().unwrap();
            let (_, _, body) = routes.iter_mut().find(|(path, _, _)| path == "/download/manifest.json").unwrap();
            *body = manifest(&server.base, 8, BYTES.len(), &sha(BYTES)).into_bytes();
        }
        u.refresh();
        assert!(u.refreshing);
        u.refresh();
        wait(&mut u, 8);
        assert!(!u.refreshing);
        assert!(matches!(u.phase, Phase::Available(_)));
        assert_eq!(server.log.lock().unwrap().len(), 4, "one startup check and one manual check");
    }

    #[test]
    fn the_window_picks_up_a_new_release_on_schedule_and_downloads_it() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("updates");
        let server = fake_host(BYTES, None);
        let ctx = egui::Context::default();
        let mut u = Updater::new(config(&server, &dir), "0.1.0+7", None);
        assert_eq!(u.check, ReleaseCheck::Checking);
        assert!(u.title_width() < 1.0);
        let initial_time = Instant::now();
        let (advance, advance_clock) = mpsc::channel();
        let mut reads = 0;
        u.start_with_clock(&ctx, move || {
            reads += 1;
            match reads {
                // The startup check is due immediately and completes at the initial time.
                1 | 2 => initial_time,
                // Hold the worker before it computes the next deadline until the new
                // release has been published and ten minutes have passed on the test clock.
                3 => advance_clock.recv_timeout(Duration::from_secs(10)).unwrap() - Duration::from_millis(1),
                _ => initial_time + yaac_core::update::CHECK_INTERVAL,
            }
        });
        let wait = |u: &mut Updater, done: &dyn Fn(&Updater) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(u) {
                assert!(Instant::now() < deadline, "timed out: {u:?}");
                std::thread::sleep(Duration::from_millis(10));
                u.poll();
            }
        };
        wait(&mut u, &|u| !matches!(u.check, ReleaseCheck::Checking));
        assert_eq!(u.check, ReleaseCheck::Latest { version: "0.1.0".into(), build: 7 });
        assert_eq!(u.phase, Phase::Idle);
        let first_checked = u.last_checked.expect("startup check completion");
        {
            let mut routes = server.routes.lock().unwrap();
            let (_, _, body) = routes.iter_mut().find(|(path, _, _)| path == "/download/manifest.json").unwrap();
            *body = manifest(&server.base, 8, BYTES.len(), &sha(BYTES)).into_bytes();
        }
        advance.send(initial_time + yaac_core::update::CHECK_INTERVAL).unwrap();
        wait(&mut u, &|u| matches!(u.check, ReleaseCheck::Latest { build: 8, .. }));
        assert!(matches!(&u.phase, Phase::Available(f) if f.manifest.build == 8));
        assert!(u.title_width() > 0.0);
        assert!(u.last_checked.is_some_and(|at| at >= first_checked));
        {
            let log = server.log.lock().unwrap();
            assert_eq!(log.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), [LATEST, "/download/manifest.json", LATEST, "/download/manifest.json"]);
            assert!(log.iter().all(|(_, agent)| agent.as_deref() == Some(USER_AGENT)));
        }
        u.download();
        assert!(matches!(u.phase, Phase::Downloading { .. }));
        wait(&mut u, &|u| !matches!(u.phase, Phase::Downloading { .. }));
        let Phase::Ready(p) = &u.phase else { panic!("ready: {u:?}") };
        assert_eq!(p.build, 8);
        assert!(verify(p));
        // The next window start finds it downloaded already.
        let mut again = Updater::new(config(&server, &dir), "0.1.0+7", None);
        again.start(&ctx);
        wait(&mut again, &|u| !matches!(u.check, ReleaseCheck::Checking));
        assert!(matches!(again.phase, Phase::Ready(_)));
        // The same build, or a development build: nothing offered.
        let mut same = Updater::new(config(&server, &dir), "0.1.0+8", None);
        same.start(&ctx);
        wait(&mut same, &|u| !matches!(u.check, ReleaseCheck::Checking));
        assert_eq!(same.phase, Phase::Idle);
        let mut dev = Updater::new(config(&server, &dir), "0.1.0+dev.ab", None);
        dev.start(&ctx);
        assert!(matches!(dev.check, ReleaseCheck::Off(_)));
        assert!(dev.requests.is_none());
        assert!(dev.last_checked.is_none());
    }
}
