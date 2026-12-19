//! How a hub is configured: paths, build, connectors, and timings.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hird_protocol::attach::TargetTransport;
use hird_transport::wsl::{Distro, ListError, list_distros};
use hird_transport::{BoxFuture, Connector, DaemonBundle, LocalConfig, LocalConnector, RuntimeSource, WslConfig, WslConnector};

use crate::notify::{Notifier, SystemNotifier};
use crate::paths::{HubPaths, PathsError};
use crate::settings::TargetDef;
use crate::ssh::SshDefaults;

/// Makes the connector for a target. The default builds a [`LocalConnector`] for local
/// targets and a [`WslConnector`] for WSL targets; SSH targets are built by the hub itself
/// from [`HubConfig::ssh`] (their key and setup state are the hub's); tests supply in-memory
/// daemons.
pub trait ConnectorFactory: Send + Sync {
    /// The connector for this target, or a message to show as the target's state.
    fn connector(&self, target: &TargetDef) -> Result<Arc<dyn Connector>, String>;
}

/// The `hirdd` bundle built into this hub (`daemon/dist/hirdd.mjs` when the hub was built),
/// which stage 0 installs on remote targets that lack its build. `None` when the hub was built
/// without one.
pub fn embedded_bundle() -> Option<DaemonBundle> {
    #[cfg(hird_daemon_bundle)]
    {
        static BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hirdd.mjs"));
        Some(DaemonBundle::new(env!("HIRD_DAEMON_VERSION"), BYTES.to_vec()))
    }
    #[cfg(not(hird_daemon_bundle))]
    None
}

/// How WSL targets are reached.
#[derive(Clone, Debug, Default)]
pub struct WslDefaults {
    /// `wsl.exe` (default: found on `PATH`).
    pub wsl_exe: Option<std::ffi::OsString>,
    /// The bundle to install.
    pub bundle: Option<DaemonBundle>,
    /// Variables stage 0 exports on the target before the daemon starts (`HIRD_` names only).
    pub env: Vec<(String, String)>,
    /// Where a distro with no runtime gets one (`None`: it needs a Node.js 22.16+ of its own).
    pub runtime: Option<RuntimeSource>,
}

impl WslDefaults {
    /// From the environment: the bundle is `HIRD_DAEMON_BUNDLE` when set (development), else
    /// [`embedded_bundle`]; `HIRD_TARGET_ENV` (`NAME=value;NAME=value`, `HIRD_` names only)
    /// passes variables to the daemon on remote targets — a development and test hook, for
    /// example a temporary `HIRD_HOME` and the fake provider.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let get = |k: &str| lookup(k).filter(|v| !v.is_empty());
        let bundle = get("HIRD_DAEMON_BUNDLE")
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| DaemonBundle::new(env!("HIRD_DAEMON_VERSION"), bytes))
            .or_else(embedded_bundle);
        let env = get("HIRD_TARGET_ENV")
            .map(|v| {
                v.to_string_lossy()
                    .split(';')
                    .filter_map(|kv| kv.split_once('='))
                    .filter(|(k, _)| k.starts_with("HIRD_") && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        Self { wsl_exe: get("HIRD_WSL_EXE"), bundle, env, runtime: None }
    }
}

/// How tailnet targets are reached (docs/decisions/tailnet-transport.md): the same bundle,
/// variables and runtime as WSL and SSH targets get through stage 0.
#[derive(Clone, Debug)]
pub struct TailnetDefaults {
    /// The port of `hirdd`'s tailnet listener ([`hird_transport::tailnet::TAILNET_PORT`];
    /// tests use another).
    pub port: u16,
    /// The bundle to install.
    pub bundle: Option<DaemonBundle>,
    /// Variables stage 0 exports on the target (`HIRD_` names only).
    pub env: Vec<(String, String)>,
    /// Where a machine with no runtime gets one.
    pub runtime: Option<RuntimeSource>,
}

impl TailnetDefaults {
    /// The connector for one tailnet target, its node resolved through `tailnet` on every
    /// attempt, proving `secret` (the target's, from [`crate::tailnet_secrets`]; without one the
    /// target is not dialled).
    pub(crate) fn connector(&self, t: &hird_protocol::attach::TailnetTransport, secret: Option<hird_transport::tailnet::TailnetSecret>, tailnet: Arc<dyn crate::tailnet::Tailnet>) -> Arc<dyn Connector> {
        use hird_transport::{TailnetConfig, TailnetConnector, TailnetTarget};
        let host = if t.host.trim().is_empty() { t.node.clone() } else { t.host.clone() };
        // `wsl` and `windows` together are refused when the target is added or updated
        // ([`crate::core`]) and never reach a connector.
        let target = match (&t.wsl, &t.windows) {
            (Some(w), _) => TailnetTarget::Wsl { distro: w.distro.clone(), user: w.user.clone() },
            (None, Some(_)) => TailnetTarget::Windows,
            (None, None) => TailnetTarget::Host,
        };
        let resolver = Arc::new(crate::tailnet::NodeAddresses { tailnet, node: t.node.clone(), host: host.clone() });
        let mut config = TailnetConfig::new(host, target, t.node.clone(), secret, resolver, self.bundle.clone());
        config.port = self.port;
        config.env.clone_from(&self.env);
        config.runtime.clone_from(&self.runtime);
        Arc::new(TailnetConnector::new(config))
    }
}

/// Lists the WSL distros installed on this PC (`hub/wsl/distros`). Starts nothing. Tests
/// supply a fixed list.
pub trait WslLister: Send + Sync {
    /// The distros, in the order `wsl.exe` lists them.
    fn list(&self) -> BoxFuture<'static, Result<Vec<Distro>, ListError>>;
}

/// The default lister: `wsl.exe -l -v` on Windows (or the `wsl.exe` of
/// [`WslDefaults::wsl_exe`] anywhere); an empty list on a host that is not Windows.
#[derive(Clone, Debug, Default)]
pub struct DefaultWslLister {
    /// `wsl.exe` (default: found on `PATH`, on Windows only).
    pub wsl_exe: Option<std::ffi::OsString>,
}

impl WslLister for DefaultWslLister {
    fn list(&self) -> BoxFuture<'static, Result<Vec<Distro>, ListError>> {
        let exe = self.wsl_exe.clone().or_else(|| cfg!(windows).then(|| "wsl.exe".into()));
        Box::pin(async move {
            match exe {
                Some(exe) => list_distros(&exe).await,
                None => Ok(Vec::new()),
            }
        })
    }
}

/// The default connector factory.
#[derive(Clone, Debug)]
pub struct DefaultConnectors {
    /// How the local runtime and bundle are found.
    pub local: LocalConfig,
    /// How WSL targets are reached.
    pub wsl: WslDefaults,
}

impl ConnectorFactory for DefaultConnectors {
    fn connector(&self, target: &TargetDef) -> Result<Arc<dyn Connector>, String> {
        match &target.transport {
            TargetTransport::Local(_) => Ok(Arc::new(LocalConnector::new(self.local.clone()))),
            // The hub builds SSH connectors itself, from `HubConfig::ssh`.
            TargetTransport::Ssh(_) => Err("SSH is not configured in this hub".into()),
            // The hub builds tailnet connectors itself, from `HubConfig::tailnet_targets`
            // (their addresses come from its `Tailnet`).
            TargetTransport::Tailnet(_) => Err("Tailscale targets are not configured in this hub".into()),
            TargetTransport::WindowsInterop(w) => {
                if !crate::transfer::running_in_wsl() {
                    return Err("This PC's Windows side is reached only from a hub in its WSL".into());
                }
                Ok(Arc::new(crate::interop::InteropConnector::new(w.exe.clone())))
            }
            TargetTransport::Wsl(w) => {
                if !cfg!(windows) && self.wsl.wsl_exe.is_none() {
                    return Err("WSL targets are reached from a Windows host".into());
                }
                let mut config = WslConfig::new(&w.distro, w.user.clone(), self.wsl.bundle.clone());
                if let Some(exe) = &self.wsl.wsl_exe {
                    config.wsl_exe.clone_from(exe);
                }
                config.env.clone_from(&self.wsl.env);
                config.runtime.clone_from(&self.wsl.runtime);
                Ok(Arc::new(WslConnector::new(config)))
            }
            TargetTransport::Unknown(other) => Err(format!("unknown transport {:?}", other.tag("kind"))),
        }
    }
}

/// `wsl.exe` for a hub inside WSL (interop): Windows' own, else `wsl.exe` on `PATH`. `None`
/// outside WSL.
fn wsl_exe_in_wsl() -> Option<std::ffi::OsString> {
    if !crate::transfer::running_in_wsl() {
        return None;
    }
    let system = std::path::Path::new("/mnt/c/Windows/System32/wsl.exe");
    Some(if system.is_file() { system.into() } else { "wsl.exe".into() })
}

#[cfg(target_os = "linux")]
struct LinuxConnectors {
    defaults: DefaultConnectors,
    local: hird_transport::local::LinuxLocalConnector,
}

#[cfg(target_os = "linux")]
impl ConnectorFactory for LinuxConnectors {
    fn connector(&self, target: &TargetDef) -> Result<Arc<dyn Connector>, String> {
        match &target.transport {
            TargetTransport::Local(_) => Ok(Arc::new(self.local.clone())),
            _ => self.defaults.connector(target),
        }
    }
}

/// Reconnection backoff: capped exponential.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    /// First delay.
    pub initial: Duration,
    /// Cap.
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { initial: Duration::from_millis(500), max: Duration::from_secs(30) }
    }
}

/// Everything `run_hub` needs.
#[derive(Clone)]
pub struct HubConfig {
    /// This build (`hub/hello` compares it with the window's).
    pub build: String,
    /// Where files go.
    pub paths: HubPaths,
    /// Makes each target's connector.
    pub connectors: Arc<dyn ConnectorFactory>,
    /// Overrides the idle period from the settings file (tests).
    pub idle_exit: Option<Duration>,
    /// Reconnection backoff.
    pub backoff: Backoff,
    /// How often committed positions are acknowledged (`thread/ack`).
    pub ack_interval: Duration,
    /// How often an idle connection is pinged.
    pub ping_interval: Duration,
    /// How often target telemetry is read while some window is in the foreground (P619).
    pub telemetry_interval: Duration,
    /// A connection that has sent nothing for this long is dropped and reconnected.
    pub dead_after: Duration,
    /// How long a disconnected client's voice call is retained (overridden by tests).
    pub voice_call_grace: Duration,
    /// Maximum wait for the target to confirm an old call ended before resume.
    pub voice_call_stop_limit: Duration,
    /// Cap on cached transcript bytes (least-recently-used threads are evicted beyond it).
    pub cache_cap_bytes: u64,
    /// Cap on the bytes read when a thread's transcript is rebuilt after a `reset`.
    pub rebuild_cap_bytes: u64,
    /// Answer a window's first page of a thread the hub holds live and current from the cache
    /// instead of the target (P617). On by default; off to measure the difference.
    pub cache_reads: bool,
    /// Add the default local target on first run. On Windows, also add it to existing settings
    /// from builds that lacked a native daemon.
    pub seed_local_target: bool,
    /// On first run, the `always` setting written to `hub.json` (default `true`: the hub
    /// runs always and starts at login; `false` is the idle-exit mode).
    pub first_run_always: bool,
    /// Serve the `hub/debug/*` methods (tests only).
    pub test_methods: bool,
    /// This host's name, sent in `initialize`.
    pub host_name: String,
    /// The WSL distro this hub runs in, if any ([`crate::naming::this_wsl_distro`]): its own
    /// target is then named `<distro> on <host>` (P441). `None` in [`HubConfig::new`].
    pub wsl_distro: Option<String>,
    /// Stop cleanly on SIGINT / SIGTERM (off in tests that run several hubs in one process).
    pub handle_signals: bool,
    /// A relayed message undelivered this long earns its sender a passive notice
    /// (docs/10-agent-mesh.md#local-limits: 15 minutes).
    pub undelivered_notice: Duration,
    /// How often the relay is swept for such messages.
    pub notice_sweep: Duration,
    /// Desktop notifications for pending requests outside the focused window. `None`:
    /// off (the default of [`HubConfig::new`], and so of tests).
    pub notifier: Option<Arc<dyn Notifier>>,
    /// Upload limits (docs/06-attachments.md).
    pub uploads: crate::UploadLimits,
    /// Threads in the worker pool that reads and hashes files for uploads.
    pub pool_threads: usize,
    /// How SSH targets are reached and set up (`hub/ssh/*`). `None`: SSH targets stay offline
    /// with a message (the default of [`HubConfig::new`]; [`HubConfig::from_env`] sets it).
    pub ssh: Option<Arc<SshDefaults>>,
    /// Lists the installed WSL distros (`hub/wsl/distros`).
    pub wsl_distros: Arc<dyn WslLister>,
    /// How tailnet targets are reached; their addresses come from [`HubConfig::tailnet`].
    /// `None`: tailnet targets stay offline with a message (the default of
    /// [`HubConfig::new`]; [`HubConfig::from_env`] sets it).
    pub tailnet_targets: Option<Arc<TailnetDefaults>>,
    /// What Tailscale says about this host and its peers, for attaching over Tailscale
    /// (the `tailscale` command line by default; tests supply a fake).
    pub tailnet: Arc<dyn crate::tailnet::Tailnet>,
    /// The port of the Tailscale attach listener ([`crate::tailnet::TAILSCALE_ATTACH_PORT`];
    /// tests use `0`, any free port).
    pub tailscale_port: u16,
    /// The longest wait between tries of the Tailscale listener: binding an address it is not
    /// listening on yet, and asking Tailscale again for this host's addresses
    /// ([`crate::tailnet::RETRY_MAX`]; tests shorten it).
    pub tailscale_retry: std::time::Duration,
    /// Installs another HIRD build on this computer when a newer phone asks
    /// (`hub/update/request`, [`crate::host_update`]). `None`: this host does not support it
    /// (the default; the `hird` binary supplies one on Windows).
    pub host_installer: Option<Arc<dyn crate::host_update::HostInstaller>>,
    /// How the last update of this hub's binary failed, told to each client after its
    /// `hub/hello` for a while ([`crate::service_update::report`], P453). `None`: nothing to say.
    pub host_update_report: Option<hird_protocol::attach::HostUpdateProgress>,
    /// What runs this hub, said in `hub/hello` (`hubKind`). `None`: not said.
    pub hub_kind: Option<hird_protocol::attach::HubKind>,
    /// Re-read the Windows or WSL install outcome and current versions before reporting it.
    pub platform_update_report: Option<Arc<crate::host_update::ReportSource>>,
    /// Finds this build's Linux hub in its release and turns start-at-login off, for moving the
    /// hub to another machine (`hub/transfer/*`, [`crate::transfer`]). `None`: this hub cannot
    /// move (the default; the `hird` binary supplies one).
    pub transfer_host: Option<Arc<dyn crate::transfer::TransferHost>>,
}

impl std::fmt::Debug for HubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubConfig").field("build", &self.build).field("paths", &self.paths).finish_non_exhaustive()
    }
}

/// The repository root used to find the daemon bundle during development: `HIRD_ROOT`, else
/// the current directory.
pub fn default_root() -> PathBuf {
    std::env::var_os("HIRD_ROOT").filter(|v| !v.is_empty()).map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// This machine's host name, best effort.
pub fn host_name() -> String {
    machine_hostname().unwrap_or_else(|| "host".to_owned())
}

/// The operating system's machine name, if available.
pub fn machine_hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .filter(|s| !s.is_empty())
}

/// How this computer's own `hirdd` is started: [`LocalConfig::from_env`], and on an installed
/// Windows build its packaged runtime and bundle, copied into versioned data directories
/// first. The Windows hub uses it, and so does `hird.exe local-daemon` for a hub that moved
/// into this PC's WSL.
pub fn local_config(paths: &HubPaths) -> LocalConfig {
    let mut local = LocalConfig::from_env(&default_root());
    if cfg!(windows) && let Some(install) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_path_buf)) {
        let home = std::env::var_os("HIRD_HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(|profile| PathBuf::from(profile).join(".hird")))
            .unwrap_or_else(|| paths.data_dir.clone());
        local = local.with_env("HIRD_HOME", &home);
        // `hubHost` on Windows runs this `hird.exe` (`hub-info`, `autostart sync --start`) to
        // take a moved hub back (docs/15-hub-transfer.md#to-this-pcs-windows).
        if let Ok(exe) = std::env::current_exe() {
            local = local.with_env("HIRD_EXE", exe);
        }
        let runtime = install.join("runtime").join("node.exe");
        if std::env::var_os("HIRD_RUNTIME").is_none_or(|v| v.is_empty()) && runtime.is_file() {
            let dest = home.join("runtime").join(format!("node-{}", hird_transport::runtime::PINNED_NODE)).join("node.exe");
            local.install_files.push((runtime, dest.clone()));
            let pty = "pty-1.2.0-beta.18";
            let packaged = install.join("runtime").join(pty);
            if packaged.is_dir() {
                local.install_files.push((packaged, dest.parent().unwrap().join(pty)));
            }
            local.runtime = dest.into_os_string();
        }
        let bundle = install.join("hirdd.mjs");
        if std::env::var_os("HIRD_DAEMON_BUNDLE").is_none_or(|v| v.is_empty()) && bundle.is_file() {
            let build = env!("HIRD_DAEMON_VERSION");
            let dest = home.join("daemon").join(build).join("hirdd.mjs");
            local.install_files.push((bundle, dest.clone()));
            local.bundle = dest;
            local.build = Some(build.to_owned());
        }
    }
    local
}

impl HubConfig {
    /// A configuration from the process environment: [`HubPaths::from_env`], the local
    /// connector from `HIRD_RUNTIME` / `HIRD_DAEMON_BUNDLE` relative to [`default_root`].
    pub fn from_env(build: impl Into<String>) -> Result<Self, PathsError> {
        let paths = HubPaths::from_env()?;
        let local = local_config(&paths);
        let mut wsl = WslDefaults::from_lookup(|k| std::env::var_os(k));
        // A hub that moved into WSL reaches the PC's other distros through `wsl.exe` (interop).
        if wsl.wsl_exe.is_none() {
            wsl.wsl_exe = wsl_exe_in_wsl();
        }
        let runtime = RuntimeSource::pinned(Some(paths.data_dir.join("runtime-cache")));
        wsl.runtime = Some(runtime.clone());
        let mut ssh = SshDefaults::new(&paths.data_dir, &paths.runtime_dir, wsl.bundle.clone(), wsl.env.clone());
        ssh.runtime = Some(runtime.clone());
        let tailnet_targets = TailnetDefaults { port: hird_transport::tailnet::TAILNET_PORT, bundle: wsl.bundle.clone(), env: wsl.env.clone(), runtime: Some(runtime.clone()) };
        let lister = DefaultWslLister { wsl_exe: wsl.wsl_exe.clone() };
        let defaults = DefaultConnectors { local, wsl };
        let connectors: Arc<dyn ConnectorFactory> = {
            #[cfg(target_os = "linux")]
            if ["HIRD_RUNTIME", "HIRD_DAEMON_BUNDLE", "HIRD_ROOT"].iter().all(|key| std::env::var_os(key).is_none_or(|v| v.is_empty()))
                && let Some(bundle) = defaults.wsl.bundle.clone()
            {
                Arc::new(LinuxConnectors {
                    local: hird_transport::local::LinuxLocalConnector { bundle, runtime, env: defaults.wsl.env.clone() },
                    defaults,
                })
            } else {
                Arc::new(defaults)
            }
            #[cfg(not(target_os = "linux"))]
            Arc::new(defaults)
        };
        let mut config = Self::new(build, paths, connectors);
        config.wsl_distros = Arc::new(lister);
        config.ssh = Some(Arc::new(ssh));
        config.tailnet_targets = Some(Arc::new(tailnet_targets));
        config.notifier = Some(Arc::new(SystemNotifier));
        config.wsl_distro = crate::naming::this_wsl_distro();
        Ok(config)
    }

    /// A configuration with default timings.
    pub fn new(build: impl Into<String>, paths: HubPaths, connectors: Arc<dyn ConnectorFactory>) -> Self {
        Self {
            build: build.into(),
            paths,
            connectors,
            idle_exit: None,
            backoff: Backoff::default(),
            ack_interval: Duration::from_secs(5),
            ping_interval: Duration::from_secs(15),
            telemetry_interval: Duration::from_secs(5),
            dead_after: Duration::from_secs(45),
            voice_call_grace: Duration::from_secs(120),
            voice_call_stop_limit: Duration::from_secs(15),
            cache_cap_bytes: 256 * 1024 * 1024,
            rebuild_cap_bytes: 8 * 1024 * 1024,
            cache_reads: true,
            seed_local_target: true,
            first_run_always: true,
            test_methods: false,
            host_name: host_name(),
            wsl_distro: None,
            handle_signals: true,
            undelivered_notice: Duration::from_secs(15 * 60),
            notice_sweep: Duration::from_secs(60),
            notifier: None,
            uploads: crate::UploadLimits::default(),
            pool_threads: 2,
            ssh: None,
            wsl_distros: Arc::new(DefaultWslLister::default()),
            tailnet_targets: None,
            tailnet: Arc::new(crate::tailnet::TailscaleCli::default()),
            tailscale_port: crate::tailnet::TAILSCALE_ATTACH_PORT,
            tailscale_retry: crate::tailnet::RETRY_MAX,
            host_installer: None,
            host_update_report: None,
            hub_kind: None,
            platform_update_report: None,
            transfer_host: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::attach::{TailnetTransport, WslTransport};

    fn def(transport: TargetTransport) -> TargetDef {
        TargetDef { id: hird_protocol::TargetId::new("t1"), name: hird_protocol::TargetName::new("box"), transport, enabled: true, default_tier: None, extra: serde_json::Map::new() }
    }

    #[test]
    fn tailnet_connectors_are_the_hubs_own() {
        let defaults = DefaultConnectors { local: LocalConfig::from_env(std::path::Path::new(".")), wsl: WslDefaults::default() };
        let t = TailnetTransport { node: "nBox11CNTRL".into(), host: "box.tail0.ts.net".into(), wsl: None, windows: None };
        let message = defaults.connector(&def(TargetTransport::Tailnet(t.clone()))).err().expect("not built by the factory");
        assert!(message.contains("not configured"), "{message}");

        let tailnet = TailnetDefaults { port: 1, bundle: Some(DaemonBundle::new("0.1.0+7", b"x".to_vec())), env: Vec::new(), runtime: None };
        let tailscale: Arc<dyn crate::tailnet::Tailnet> = Arc::new(crate::tailnet::TailscaleCli::default());
        let host = tailnet.connector(&t, None, tailscale.clone());
        assert_eq!(host.describe(), "tailnet: box.tail0.ts.net over Tailscale port 1 <stage 0>");
        assert_eq!(host.daemon_build().as_deref(), Some(DaemonBundle::new("0.1.0+7", b"x".to_vec()).build.as_str()));
        let distro = TailnetTransport { wsl: Some(WslTransport { distro: "Ubuntu".into(), user: None }), ..t };
        assert!(tailnet.connector(&distro, None, tailscale).describe().contains("Ubuntu on box.tail0.ts.net"));
    }
}
