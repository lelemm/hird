//! Updating YAAC on the hub's computer at the request of a newer client (the phone):
//! `hub/update/request`, part of the attach protocol's frozen core
//! (docs/09-compatibility.md#the-frozen-core, docs/install.md#updating-from-the-phone).
//!
//! The hub accepts requests after hello on each attach route, for a build newer than its
//! own, one at a time and reports progress; finding the release, downloading
//! and verifying the installer, and starting it are a [`HostInstaller`], which the `yaac`
//! binary supplies on Windows, when serving this PC from WSL, and for a Linux hub run by a
//! systemd unit ([`crate::service_update`], P453). A hub without one answers that this host
//! does not support it. Tests supply a fake.
//!
//! Every method of a [`HostInstaller`] blocks; the hub calls them on a thread of its own,
//! never on its I/O thread. Record recovery is done at startup under the hub lock.

/// Reads and reconciles a platform's last durable outcome. Called off the I/O thread.
pub type ReportSource = dyn Fn() -> Option<yaac_protocol::attach::HostUpdateProgress> + Send + Sync;

/// A published release of the requested build, with an installer.
pub struct HostRelease {
    /// Its build, `<version>+<id>`.
    pub build: String,
    /// The installer's size in bytes.
    pub size: u64,
    /// What the installer needs to download it again (the release and manifest it read).
    pub detail: Box<dyn std::any::Any + Send>,
}

impl std::fmt::Debug for HostRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRelease").field("build", &self.build).field("size", &self.size).finish_non_exhaustive()
    }
}

/// Finds, downloads, verifies and starts YAAC's installer on this computer.
pub trait HostInstaller: Send + Sync {
    /// Recover any completed platform outcome before accepting new requests.
    fn recover_record(&self) {}

    /// This update replaces both the Windows install and the running WSL hub. The hub must
    /// pause its Windows interop targets before install and exit for systemd after success.
    fn updates_wsl_hub(&self) -> bool { false }

    /// After a successful [`HostInstaller::install`] the hub exits
    /// ([`crate::ExitReason::HostUpdated`]) so that its service starts the new binary: the WSL
    /// hub (P432) and a Linux hub run by systemd (P453).
    fn restarts_hub(&self) -> bool { self.updates_wsl_hub() }

    /// The published release of exactly `build` (`<version>+<id>`), with an installer asset
    /// in its `manifest.json`. An error is a sentence for the user.
    fn find(&self, build: &str) -> Result<HostRelease, String>;
    /// Downloads the installer, checking its size and SHA-256 against the manifest as it
    /// arrives; `progress(done, total)` for each chunk. Nothing unverified is kept.
    fn download(&self, release: &HostRelease, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String>;
    /// Starts the verified installer without a window. With a Windows hub, the installer
    /// handles the restart. With a WSL hub, this waits for Windows Setup and replaces the
    /// Linux binary before returning success.
    fn install(&self, release: &HostRelease) -> Result<(), String>;

    /// [`HostInstaller::install`] for the request `op` (one tap): an installer that records
    /// the outcome before it changes anything keys the record by it.
    fn install_op(&self, release: &HostRelease, op: &yaac_protocol::OpId) -> Result<(), String> {
        let _ = op;
        self.install(release)
    }
}
