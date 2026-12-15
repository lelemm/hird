//! Attaching the window to the hub (docs/02-architecture.md#processes).
//!
//! The window owns no target connection: it connects to the hub's user-only socket, and
//! everything goes through the attach protocol. [`HubAttach`] is the window's
//! [`HubLink`]: it connects (or starts `hird hub` detached and waits for it to listen) on a
//! background thread, so the UI thread never blocks; messages sent before the connection is
//! up are queued; every arriving message calls the waker, which requests a repaint — there is
//! no polling timer.
//!
//! `hub/hello` has three outcomes, read from [`hird_core::state::HelloOutcome`]:
//!
//! | Outcome | What the window does |
//! | --- | --- |
//! | same build | attached |
//! | window newer | `hub/shutdown` to the old hub, wait for its lock to be released, start this build's hub, attach again ([`HubAttach::restart`]) |
//! | window older | show "update HIRD" and attach to nothing |

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hird_core::link::HubLink;
use hird_hub::HubPaths;
use hird_hub::autostart::Autostart;
use hird_hub::client::HubClient;
use hird_protocol::rpc::Message;

use crate::device_drafts::DeviceDrafts;

/// Called from a background thread whenever something arrives (the window requests a repaint).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Where the hub is and how to start it.
#[derive(Clone, Debug)]
pub struct AttachConfig {
    /// The hub's files (socket, lock, settings).
    pub paths: HubPaths,
    /// The `hird` binary to start as `hird hub`.
    pub exe: PathBuf,
    /// Where the login entry goes; `None` never installs one.
    pub autostart: Option<Autostart>,
    /// How long to wait for a started hub to listen.
    pub start_timeout: Duration,
    /// A hub on another machine, as `host:port` (its Tailscale attach listener,
    /// docs/02-architecture.md#attaching-over-tailscale): the Android client's way in. Such a
    /// hub is never started, stopped or replaced from here; `paths` then only places this
    /// client's own files.
    pub remote: Option<String>,
    /// A hub that moved to one of this PC's targets, reached the way that target is
    /// (docs/15-hub-transfer.md#the-pcs-window): a command whose standard streams reach the
    /// hub (`wsl.exe … hird hub-bridge`, `ssh … hird hub-bridge`). Never started, stopped or
    /// replaced from here, like a remote hub. For a hub in this PC's WSL the bridge's `wsl.exe`
    /// boots the distro when it is stopped, and its system service starts the hub (P416).
    pub bridge: Option<Bridge>,
    /// The identity this route must answer with before attaching.
    pub expected_hub_id: Option<String>,
    /// User-visible device name supplied by the Android embedder.
    pub client_hostname: Option<String>,
    pub startup_dir: Option<PathBuf>,
}

/// A command whose standard streams reach a hub that moved to one of this PC's targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bridge {
    /// `wsl.exe` or `ssh`.
    pub program: std::ffi::OsString,
    pub args: Vec<std::ffi::OsString>,
    /// Who it reaches, for messages (`Ubuntu (WSL)`, `me@box:22`).
    pub label: String,
}

impl Bridge {
    /// The bridge to a hub that moved to the target `via` (`wsl`, `ssh`), with this PC's hub
    /// files `local` (HIRD's own SSH key for that server and its confirmed host keys are kept
    /// there, invariant 12). `None` for any other transport.
    pub fn to(via: &hird_protocol::attach::TargetTransport, local: &HubPaths) -> Option<Self> {
        use hird_protocol::attach::TargetTransport;
        match via {
            TargetTransport::Wsl(w) => {
                let program = std::env::var_os("HIRD_WSL_EXE").filter(|v| !v.is_empty()).unwrap_or_else(|| "wsl.exe".into());
                let args = hird_hub::transfer::wsl_bridge_argv(&w.distro, w.user.as_deref()).into_iter().map(Into::into).collect();
                Some(Self { program, args, label: format!("{} (WSL)", w.distro) })
            }
            TargetTransport::Ssh(t) => {
                let defaults = hird_hub::ssh::SshDefaults::new(&local.data_dir, &local.runtime_dir, None, Vec::new());
                let args = defaults.command_args(t, &hird_hub::transfer::ssh_bridge_remote_for(t));
                Some(Self { program: defaults.ssh_exe, args, label: hird_hub::ssh::Ident::from_transport(t).label() })
            }
            _ => None,
        }
    }

    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args);
        c
    }
}

impl AttachConfig {
    /// From the process environment: the hub's paths, this executable, the autostart entry.
    pub fn from_env() -> Result<Self, String> {
        let paths = HubPaths::from_env().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| format!("cannot find the hird binary: {e}"))?;
        // On Linux the login entry is the hub's `systemd --user` unit where the manager answers
        // (P455), else XDG autostart.
        let service = if cfg!(target_os = "linux") { hird_hub::hub_service::LocalService::from_env(&paths) } else { None };
        let autostart = Autostart::from_env(exe.clone()).ok().map(|a| a.with_service(service));
        Ok(Self { paths, exe, autostart, start_timeout: Duration::from_secs(8), remote: None, bridge: None, expected_hub_id: None, client_hostname: None, startup_dir: None })
    }

    /// A hub on another machine at `address` (`host:port`); `paths` holds this client's files.
    pub fn remote(address: String, paths: HubPaths) -> Self {
        Self { paths, exe: PathBuf::new(), autostart: None, start_timeout: Duration::from_secs(10), remote: Some(address), bridge: None, expected_hub_id: None, client_hostname: None, startup_dir: None }
    }

    /// A hub that moved to one of this PC's targets, through `bridge`; `paths` holds this
    /// client's files.
    pub fn bridged(bridge: Bridge, paths: HubPaths) -> Self {
        Self { paths, exe: PathBuf::new(), autostart: None, start_timeout: Duration::from_secs(25), remote: None, bridge: Some(bridge), expected_hub_id: None, client_hostname: None, startup_dir: None }
    }

    /// Whether the hub is not this PC's local one (never started or replaced by this client).
    pub fn is_remote(&self) -> bool {
        self.remote.is_some() || self.bridge.is_some()
    }

    /// What a client of a hub on another machine says when the builds differ: it never
    /// replaces or restarts that hub (docs/14-android.md), so the hub's own advice (send
    /// `hub/shutdown`, update this window) does not apply. `None` for the local hub.
    pub fn mismatch_text(&self) -> Option<String> {
        self.mismatch_text_for(false)
    }

    pub(crate) fn mismatch_text_for(&self, desktop: bool) -> Option<String> {
        if let Some(b) = &self.bridge {
            return Some(format!("The hub on {} is a different HIRD build. Move it back to this PC, or install the same build there.", b.label));
        }
        let address = self.remote.as_deref()?;
        let (hub, client) = if desktop { ("the hub", "this computer") } else { ("the PC", "this phone") };
        Some(format!(
            "The hub on {} is a different HIRD build. Update HIRD on {hub} or on {client} so they match.",
            machine_name(address)
        ))
    }
}

/// The machine an address names, for people: `desk.tailnet.ts.net:47380` → `desk`;
/// `[fd7a::1]:47380` or `100.64.0.7:47380` → the address without the port.
pub(crate) fn machine_name(address: &str) -> &str {
    let host = match address.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => address,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let is_ip = host.parse::<std::net::IpAddr>().is_ok();
    if is_ip { host } else { host.split('.').next().filter(|s| !s.is_empty()).unwrap_or(host) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_promoted_wake_candidate_keeps_the_device_consent() {
        let dir = tempfile::tempdir().unwrap();
        let mut old = HubAttach::stuck();
        old.consent = Some(crate::teams_consent::Consent::open(dir.path()));
        old.set_teams_consent(true);
        let mut candidate = HubAttach::stuck();
        assert_eq!(candidate.teams_consent(), Some(false));
        candidate.inherit_consent(&old);
        assert_eq!(candidate.teams_consent(), Some(true));
        candidate.set_teams_consent(false);
        assert_eq!(old.teams_consent(), Some(false), "one consent, shared");
        // A replacement from an attach that has none keeps its own.
        let none = HubAttach::stuck();
        candidate.inherit_consent(&none);
        candidate.set_teams_consent(true);
        assert_eq!(candidate.teams_consent(), Some(true));
    }

    #[test]
    fn a_remote_hubs_build_mismatch_names_the_pc_and_never_suggests_replacing_it() {
        let paths = HubPaths { config_dir: "c".into(), data_dir: "d".into(), runtime_dir: "r".into() };
        let remote = AttachConfig::remote("desk.tailnet.ts.net:47380".into(), paths.clone());
        let text = remote.mismatch_text().unwrap();
        assert_eq!(text, "The hub on desk is a different HIRD build. Update HIRD on the PC or on this phone so they match.");
        assert!(!text.contains("shutdown"));
        assert_eq!(machine_name("100.64.0.7:47380"), "100.64.0.7");
        assert_eq!(machine_name("[fd7a:115c::1]:47380"), "fd7a:115c::1");
        assert_eq!(machine_name("desk"), "desk");
        let local = AttachConfig { paths, exe: PathBuf::new(), autostart: None, start_timeout: Duration::from_secs(1), remote: None, bridge: None, expected_hub_id: None, client_hostname: None, startup_dir: None };
        assert!(local.mismatch_text().is_none());
    }

    #[test]
    fn an_unreachable_hub_is_said_once() {
        // A remote hub that is not listening (a free loopback port; never Tailscale's).
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let paths = HubPaths { config_dir: "c".into(), data_dir: "d".into(), runtime_dir: "r".into() };
        let remote = AttachConfig::remote(format!("127.0.0.1:{port}"), paths);
        let waker: Waker = Arc::new(|| {});
        let Err(why) = connect_or_start(&remote, &waker) else { panic!("nothing listens there") };
        let line = unreachable_line(&why);
        assert_eq!(line.to_lowercase().matches("could not reach the hub").count(), 1, "{line}");
        assert!(line.starts_with("Could not reach the hub: "), "{line}");
        // Whoever composed `why`, the prefix is never doubled.
        assert_eq!(
            unreachable_line("could not reach the hub: Connection refused (os error 111)"),
            "Could not reach the hub: Connection refused (os error 111)"
        );
        assert_eq!(unreachable_line("Could not reach the hub: Could not reach the hub: x"), "Could not reach the hub: x");
        assert_eq!(unreachable_line("the old hub did not exit"), "Could not reach the hub: the old hub did not exit");
    }

    #[test]
    fn the_window_reaches_a_moved_hub_the_way_it_reached_its_target() {
        use hird_protocol::attach::TargetTransport;
        let dir = tempfile::tempdir().unwrap();
        let paths = HubPaths::under(dir.path());
        let wsl: TargetTransport = serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Ubuntu", "user": "dev" })).unwrap();
        let b = Bridge::to(&wsl, &paths).unwrap();
        let args: Vec<String> = b.args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, hird_hub::transfer::wsl_bridge_argv("Ubuntu", Some("dev")));
        let config = AttachConfig::bridged(b, paths.clone());
        assert!(config.is_remote(), "never started or replaced from here");
        assert!(config.mismatch_text().unwrap().contains("Ubuntu (WSL)"));

        // SSH: HIRD's own key for that server when it is here, its known hosts, never prompts.
        let ssh: TargetTransport = serde_json::from_value(serde_json::json!({ "kind": "ssh", "host": "box", "user": "me" })).unwrap();
        let text = |b: &Bridge| b.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let plain = text(&Bridge::to(&ssh, &paths).unwrap());
        assert!(plain.contains(&"BatchMode=yes".to_owned()) && !plain.iter().any(|a| a.starts_with("IdentityFile=")));
        assert!(plain.iter().any(|a| a.contains("known_hosts")));
        assert_eq!(plain.last().unwrap(), &hird_hub::transfer::ssh_bridge_remote());
        let TargetTransport::Ssh(t) = &ssh else { unreachable!() };
        let key = hird_hub::ssh::SshDefaults::new(&paths.data_dir, &paths.runtime_dir, None, Vec::new()).key(&hird_hub::ssh::Ident::from_transport(t));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "k").unwrap();
        let keyed = text(&Bridge::to(&ssh, &paths).unwrap());
        assert!(keyed.iter().any(|a| a.starts_with("IdentityFile=")) && keyed.contains(&"IdentitiesOnly=yes".to_owned()));
        assert!(Bridge::to(&TargetTransport::Local(Default::default()), &paths).is_none());
    }
}

/// The connection's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    /// Connecting, or starting the hub.
    Connecting,
    /// Connected.
    Connected,
    /// The hub could not be reached or started; the message says why.
    Failed(String),
    /// The connection closed (the hub exited).
    Closed,
}

#[derive(Default)]
struct Slot {
    client: Option<HubClient>,
    error: Option<String>,
    /// The window-side choices read from the cache file's `ui_state` once connected.
    prefs: Option<Vec<(String, serde_json::Value)>>,
    device_drafts: Option<DeviceDrafts>,
}

/// The window's link to the hub.
pub struct HubAttach {
    slot: Arc<Mutex<Slot>>,
    outbox: VecDeque<Message>,
    /// The device-local Teams consent (P726), beside the device's drafts.
    consent: Option<crate::teams_consent::Consent>,
}

impl std::fmt::Debug for HubAttach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubAttach").field("status", &self.status()).finish_non_exhaustive()
    }
}

/// Starts `hird hub` detached: its own process group, no terminal, the resolved paths passed
/// explicitly so it uses exactly the files the window looks at.
pub fn spawn_hub(config: &AttachConfig) -> std::io::Result<()> {
    // Linux with a user manager: the hub runs as its unit (P455), never as the window's child.
    #[cfg(target_os = "linux")]
    if let Some(entry) = &config.autostart
        && let Some(service) = entry.active_service()
    {
        return crate::local_hub::start_service(config, entry, service).map_err(std::io::Error::other);
    }
    spawn_detached(&config.exe, &["hub".into(), "--if-wanted".into()], &config.paths)
}

/// Starts `exe args…` detached from the window, with the hub's profile (`HIRD_CONFIG_DIR`,
/// `HIRD_DATA_DIR`, `HIRD_RUNTIME_DIR`): `hird hub`, or `hird wsl-hub install` after a move into WSL.
pub fn spawn_detached(exe: &std::path::Path, args: &[String], paths: &hird_hub::HubPaths) -> std::io::Result<()> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env("HIRD_CONFIG_DIR", &paths.config_dir)
        .env("HIRD_DATA_DIR", &paths.data_dir)
        .env("HIRD_RUNTIME_DIR", &paths.runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    let mut child = {
        // No console, its own process group (a Ctrl+C in the window's terminal does not reach
        // it), and out of the window's job when the job allows it, so closing whatever started
        // the window does not take the hub down with it.
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        match cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB).spawn() {
            Ok(child) => child,
            // The job does not allow breaking away.
            Err(_) => cmd.creation_flags(flags).spawn()?,
        }
    };
    #[cfg(not(windows))]
    let mut child = cmd.spawn()?;
    // Reap it if it exits while the window still runs (the hub normally outlives the window).
    std::thread::Builder::new().name("hird-hub-reaper".into()).spawn(move || {
        let _ = child.wait();
    })?;
    Ok(())
}

fn connect(config: &AttachConfig, waker: &Waker) -> std::io::Result<HubClient> {
    let w = waker.clone();
    if let Some(bridge) = &config.bridge {
        return HubClient::connect_command(bridge.command(), move || w());
    }
    match &config.remote {
        Some(address) => connect_remote(address, waker),
        None => HubClient::connect_with_waker(&config.paths.socket(), move || w()),
    }
}

/// Ask a saved address its identity without starting a hub or opening any SSH/WSL bridge.
pub(crate) fn probe_hub(config: &AttachConfig) -> Option<hird_protocol::attach::HelloResult> {
    if config.bridge.is_some() {
        return None;
    }
    let waker: Waker = Arc::new(|| {});
    let link = connect(config, &waker).ok()?;
    let result = link.request_blocking(
        hird_protocol::attach::names::HELLO,
        serde_json::json!({ "build": crate::BUILD }),
        Duration::from_secs(3),
    ).ok()?;
    serde_json::from_value(result).ok()
}

/// Observe an inactive saved route without launching the hub or opening a target bridge.
pub(crate) fn probe_build(config: &AttachConfig) -> Option<String> {
    if config.bridge.is_some() {
        return None;
    }
    let waker: Waker = Arc::new(|| {});
    let link = connect(config, &waker).ok()?;
    match link.request_blocking(
        hird_protocol::attach::names::HELLO,
        serde_json::json!({ "build": crate::BUILD }),
        Duration::from_secs(3),
    ) {
        Ok(result) => {
            let hello: hird_protocol::attach::HelloResult = serde_json::from_value(result).ok()?;
            config.expected_hub_id.as_ref().is_none_or(|id| hello.hub_id.as_ref() == Some(id)).then_some(hello.build)
        }
        Err(e) if e.code.as_str() == hird_hub::protocol::codes::WINDOW_OUTDATED => hird_core::update::refused_by_build(&e.message),
        Err(_) => None,
    }
}

/// Resolves `host:port` (a Tailscale name or an address) and connects to the first address
/// that answers.
fn connect_remote(address: &str, waker: &Waker) -> std::io::Result<HubClient> {
    use std::net::ToSocketAddrs;
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, format!("{address} has no address"));
    for addr in address.to_socket_addrs()? {
        let w = waker.clone();
        match HubClient::connect_tcp(addr, move || w()) {
            Ok(c) => return Ok(c),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The line the window shows when it cannot attach: "Could not reach the hub: " and why, once,
/// even when `why` already starts that way.
pub(crate) fn unreachable_line(why: &str) -> String {
    const PREFIX: &str = "could not reach the hub";
    let mut why = why.trim();
    while why.len() >= PREFIX.len() && why.is_char_boundary(PREFIX.len()) && why[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        why = why[PREFIX.len()..].trim_start_matches(':').trim_start();
    }
    format!("Could not reach the hub: {why}")
}

/// Connects to a running hub, or starts one and waits for it to listen.
fn connect_or_start(config: &AttachConfig, waker: &Waker) -> Result<HubClient, String> {
    if config.is_remote() {
        // Another machine's hub: connect or say why; it is never started from here.
        // Only why: the window says "Could not reach the hub: …" itself ([`unreachable_line`]).
        return connect(config, waker).map_err(|e| e.to_string());
    }
    if let Ok(c) = connect(config, waker) {
        return Ok(c);
    }
    // The hub moved back here, and `hirdd` is placing its files: they remove the tombstone
    // and start it. Never start a hub that has moved (it would refuse anyway).
    if config.paths.moved_file().is_file() {
        let deadline = Instant::now() + config.start_timeout * 3;
        while config.paths.moved_file().is_file() {
            if Instant::now() >= deadline {
                return Err("the hub moved away from this PC".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let deadline = Instant::now() + config.start_timeout;
        loop {
            match connect(config, waker) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
    }
    if !crate::local_hub::wanted(config)? {
        return Err("The local hub has not been enabled on this computer.".into());
    }
    spawn_hub(config).map_err(|e| format!("could not start the hub: {e}"))?;
    let deadline = Instant::now() + config.start_timeout;
    loop {
        match connect(config, waker) {
            Ok(c) => return Ok(c),
            Err(e) if Instant::now() >= deadline => return Err(format!("the hub did not start: {e}")),
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Waits until no hub holds the lock (the old one has exited), up to `timeout`.
fn wait_for_lock(config: &AttachConfig, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(lock) = hird_hub::HubLock::acquire(&config.paths.lock_file()) {
            drop(lock);
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn read_prefs(config: &AttachConfig) -> Vec<(String, serde_json::Value)> {
    let Ok(cache) = hird_hub::cache::Cache::open_read_only(&config.paths.cache_file()) else { return Vec::new() };
    hird_core::prefs::keys::ALL
        .iter()
        .filter_map(|k| cache.ui_state(k).ok().flatten().map(|v| ((*k).to_owned(), v)))
        .collect()
}

impl HubAttach {
    /// Connect (or start the hub) in the background.
    pub fn start(config: AttachConfig, waker: Waker) -> Self {
        Self::launch(config, waker, false, false)
    }

    /// Connect and load this device's draft store on the attach thread.
    pub(crate) fn start_with_drafts(config: AttachConfig, waker: Waker) -> Self {
        Self::launch(config, waker, false, true)
    }

    /// After the old hub answered `hub/shutdown`: wait for it to let go of its lock, start this
    /// build's hub, and connect to it.
    pub fn restart(config: AttachConfig, waker: Waker) -> Self {
        Self::launch(config, waker, true, false)
    }

    fn launch(config: AttachConfig, waker: Waker, after_shutdown: bool, load_drafts: bool) -> Self {
        let consent = Some(crate::teams_consent::Consent::open(&config.paths.data_dir));
        let slot: Arc<Mutex<Slot>> = Arc::default();
        let s = slot.clone();
        let spawned = std::thread::Builder::new().name("hird-attach".into()).spawn(move || {
            if after_shutdown && (config.is_remote() || !wait_for_lock(&config, config.start_timeout)) {
                if let Ok(mut g) = s.lock() {
                    g.error = Some("the old hub did not exit".into());
                }
                waker();
                return;
            }
            let device_drafts = load_drafts.then(|| DeviceDrafts::open(&config.paths.data_dir));
            let outcome = connect_or_start(&config, &waker);
            // The window reads the cache file directly (read-only); the hub is its only writer.
            // A remote hub's cache is on its own machine: nothing is read here.
            let prefs = if config.is_remote() { Vec::new() } else { read_prefs(&config) };
            if let Ok(mut g) = s.lock() {
                g.prefs = Some(prefs);
                g.device_drafts = device_drafts;
                match outcome {
                    Ok(c) => g.client = Some(c),
                    Err(e) => g.error = Some(e),
                }
            }
            waker();
        });
        if let Err(e) = spawned
            && let Ok(mut g) = slot.lock()
        {
            g.error = Some(format!("could not start a thread: {e}"));
        }
        Self { slot, outbox: VecDeque::new(), consent }
    }

    /// Race only a TCP attach. A connect alone is insufficient (a proxy or
    /// stale route may accept and then stall). The candidate cannot take a
    /// view lease or see user data before it wins and the client sends hello.
    pub(crate) fn wake_candidate(address: String, waker: Waker) -> Self {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let target = Arc::downgrade(&slot);
        let spawned = std::thread::Builder::new().name("hird-wake".into()).spawn(move || {
            let client = connect_remote(&address, &waker).ok().filter(|link| {
                target.strong_count() > 0 && link.request_blocking(
                    hird_protocol::attach::names::PING, serde_json::json!({}), Duration::from_secs(3),
                ).is_ok()
            });
            if let Some(slot) = target.upgrade() && let Ok(mut g) = slot.lock() {
                g.client = client;
                if g.client.is_none() { g.error = Some("wake probe failed".into()); }
                drop(g);
                waker();
            }
        });
        if let Err(e) = spawned && let Ok(mut g) = slot.lock() { g.error = Some(e.to_string()); }
        Self { slot, outbox: VecDeque::new(), consent: None }
    }

    /// Keep this device's Teams consent across a replaced attach to the same hub (a wake
    /// candidate is created without one).
    pub(crate) fn inherit_consent(&mut self, from: &HubAttach) {
        if from.consent.is_some() {
            self.consent.clone_from(&from.consent);
        }
    }

    pub(crate) fn screen_woke(&self) {
        if let Ok(g) = self.slot.lock() && let Some(c) = &g.client { c.screen_woke(); }
    }

    pub(crate) fn waking(&self) -> bool {
        self.slot.lock().is_ok_and(|g| g.client.as_ref().is_some_and(HubClient::waking))
    }

    pub(crate) fn retire_for_wake(&self) -> Option<Duration> {
        self.slot.lock().ok()?.client.as_ref()?.retire_for_wake()
    }

    /// An attempt that never ends (tests: a connect stuck on a path that went away).
    #[cfg(test)]
    pub(crate) fn stuck() -> Self {
        Self { slot: Arc::default(), outbox: VecDeque::new(), consent: None }
    }

    /// Where the connection is.
    pub fn status(&self) -> LinkStatus {
        let Ok(g) = self.slot.lock() else { return LinkStatus::Failed("internal error".into()) };
        match (&g.client, &g.error) {
            (Some(c), _) if c.is_connected() => LinkStatus::Connected,
            (Some(_), _) => LinkStatus::Closed,
            (None, Some(e)) => LinkStatus::Failed(e.clone()),
            (None, None) => LinkStatus::Connecting,
        }
    }

    pub(crate) fn phone_link(&self, mobile_vpn: bool, enabled: bool, events: &mut Vec<hird_protocol::attach::DiagnosticEvent>) {
        if let Ok(g) = self.slot.lock() && let Some(c) = &g.client {
            c.phone_link(mobile_vpn, enabled, events);
        }
    }

    /// Probe the link now (P618): back in view if it has been quiet a while, after a network
    /// change whatever it was doing. A dead one closes within seconds instead of when TCP
    /// gives up. Nothing for a local socket.
    pub(crate) fn check_link(&self, network_changed: bool) {
        if let Ok(g) = self.slot.lock()
            && let Some(c) = &g.client
        {
            c.check_link(network_changed);
        }
    }

    /// How long the link's probe has gone unanswered (P618): `None` when none is out.
    pub(crate) fn link_unanswered_for(&self) -> Option<std::time::Duration> {
        self.slot.lock().ok().and_then(|g| g.client.as_ref().and_then(HubClient::link_unanswered_for))
    }

    /// The window is in the background or back (P620): the link's keepalive follows.
    pub(crate) fn set_background(&self, background: bool) {
        if let Ok(g) = self.slot.lock()
            && let Some(c) = &g.client
        {
            c.set_background(background);
        }
    }

    /// The persisted window-side choices, once (after the connection is up).
    pub fn take_prefs(&mut self) -> Option<Vec<(String, serde_json::Value)>> {
        self.slot.lock().ok()?.prefs.take()
    }

    pub(crate) fn take_device_drafts(&mut self) -> Option<DeviceDrafts> {
        self.slot.lock().ok()?.device_drafts.take()
    }

    fn flush(&mut self) {
        let Ok(g) = self.slot.lock() else { return };
        let Some(c) = &g.client else { return };
        while let Some(m) = self.outbox.pop_front() {
            if c.send(m).is_err() {
                break;
            }
        }
    }
}

impl HubLink for HubAttach {
    fn send(&mut self, message: Message) {
        self.outbox.push_back(message);
        self.flush();
    }

    fn poll(&mut self) -> Option<Message> {
        self.flush();
        let g = self.slot.lock().ok()?;
        // Restore drafts before the reply to hub/hello can open a composer.
        if g.device_drafts.is_some() {
            return None;
        }
        g.client.as_ref()?.try_recv()
    }

    fn send_data(&mut self, stream: hird_protocol::StreamId, bytes: Vec<u8>) {
        // Ordered after any control message already queued for the hub.
        self.flush();
        if let Ok(g) = self.slot.lock()
            && let Some(c) = &g.client
        {
            let _ = c.send_data(stream, bytes);
        }
    }

    fn start_relay(&mut self, stream: hird_protocol::StreamId, calls: bool) -> bool {
        self.slot.lock().is_ok_and(|g| g.client.as_ref().is_some_and(|c| c.start_relay(stream, calls)))
    }

    fn stop_relay(&mut self, stream: hird_protocol::StreamId) {
        if let Ok(g) = self.slot.lock() && let Some(c) = &g.client { c.stop_relay(stream); }
    }

    fn relay_view(&mut self, stream: hird_protocol::StreamId) -> Option<hird_core::desktop_relay::RelayView> {
        self.slot.lock().ok()?.client.as_ref()?.relay_view(stream)
    }

    fn teams_consent(&mut self) -> Option<bool> {
        match &self.consent {
            Some(c) => c.known(),
            None => Some(false),
        }
    }

    fn set_teams_consent(&mut self, granted: bool) {
        if let Some(c) = &mut self.consent {
            c.set(granted);
        }
    }

    fn pace_pictures(&mut self, stream: Option<hird_protocol::StreamId>) -> bool {
        self.slot.lock().is_ok_and(|g| g.client.as_ref().is_some_and(|c| c.pace_pictures(stream)))
    }

    fn pace_stream(&mut self, stream: hird_protocol::StreamId, on: bool) -> bool {
        self.slot.lock().is_ok_and(|g| g.client.as_ref().is_some_and(|c| c.pace_stream(stream, on)))
    }

    fn poll_data(&mut self) -> Option<(hird_protocol::StreamId, Vec<u8>)> {
        let g = self.slot.lock().ok()?;
        g.client.as_ref()?.try_recv_data()
    }
}

/// A [`HubLink`] that shares one [`HubAttach`] with the window, which also needs to see the
/// connection's status.
#[derive(Clone, Debug)]
pub struct SharedAttach(pub Arc<Mutex<HubAttach>>);

impl HubLink for SharedAttach {
    fn send(&mut self, message: Message) {
        if let Ok(mut a) = self.0.lock() {
            a.send(message);
        }
    }

    fn poll(&mut self) -> Option<Message> {
        self.0.lock().ok()?.poll()
    }

    fn send_data(&mut self, stream: hird_protocol::StreamId, bytes: Vec<u8>) {
        if let Ok(mut a) = self.0.lock() {
            a.send_data(stream, bytes);
        }
    }

    fn start_relay(&mut self, stream: hird_protocol::StreamId, calls: bool) -> bool {
        self.0.lock().is_ok_and(|mut a| a.start_relay(stream, calls))
    }

    fn stop_relay(&mut self, stream: hird_protocol::StreamId) {
        if let Ok(mut a) = self.0.lock() { a.stop_relay(stream); }
    }

    fn relay_view(&mut self, stream: hird_protocol::StreamId) -> Option<hird_core::desktop_relay::RelayView> {
        self.0.lock().ok()?.relay_view(stream)
    }

    fn teams_consent(&mut self) -> Option<bool> {
        self.0.lock().ok()?.teams_consent()
    }

    fn set_teams_consent(&mut self, granted: bool) {
        if let Ok(mut a) = self.0.lock() { a.set_teams_consent(granted); }
    }

    fn pace_pictures(&mut self, stream: Option<hird_protocol::StreamId>) -> bool {
        self.0.lock().is_ok_and(|mut a| a.pace_pictures(stream))
    }

    fn pace_stream(&mut self, stream: hird_protocol::StreamId, on: bool) -> bool {
        self.0.lock().is_ok_and(|mut a| a.pace_stream(stream, on))
    }

    fn poll_data(&mut self) -> Option<(hird_protocol::StreamId, Vec<u8>)> {
        self.0.lock().ok()?.poll_data()
    }
}
