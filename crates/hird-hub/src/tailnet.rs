//! Attaching over Tailscale (docs/02-architecture.md#attaching-over-tailscale): when the hub
//! setting `tailscaleAttach` ("Allow the Android client over Tailscale") is on, the hub also
//! accepts attaches over TCP on this host's Tailscale addresses, on [`TAILSCALE_ATTACH_PORT`].
//!
//! - It binds **only** the addresses Tailscale reports for this host (IPv4 and IPv6), never a
//!   wildcard address.
//! - It authorises each connection, before reading a byte from it, by asking Tailscale who the
//!   peer is (`tailscale whois`). Only this host's own Tailscale login is accepted; any other
//!   connection is closed at once. There is no pairing and nothing secret is stored.
//! - An accepted connection is an ordinary attach: the same frames, the same methods, and the
//!   same `hub/hello` build rule as the local socket.
//!
//! What Tailscale says is behind [`Tailnet`], so tests use a fake. The real one is
//! [`TailscaleCli`], which runs the `tailscale` command line.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use hird_transport::BoxFuture;

use crate::core::CoreEvent;
use crate::protocol::{RetryingAddress, TailscaleAttach};

/// The TCP port the hub listens on, on its Tailscale addresses only.
pub const TAILSCALE_ATTACH_PORT: u16 = 47_380;

/// How long one `tailscale` command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// The first wait before trying again an address the hub could not bind, or a Tailscale that
/// was not available; each failed try doubles it, up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest wait between tries, and how often Tailscale is asked again for this host's
/// addresses once the hub listens on all of them.
pub const RETRY_MAX: Duration = Duration::from_secs(60);
/// Connections being authorised at once; more are closed at once.
const MAX_PENDING: usize = 8;
/// TCP keepalive on both ends: a phone that sleeps or changes network is noticed within
/// about a minute (idle 30 s, then 3 probes 10 s apart).
pub(crate) const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEPALIVE_PROBES: u32 = 3;

/// TCP keepalive while the client is in the background (P620). Tailscale keeps its own
/// heartbeat (a disco ping every 3 s on a direct path, STUN every 20–26 s) running for 45 s after
/// any packet this host sends, so a probe every 30 s kept both radios awake for good. Nothing
/// inside the tailnet needs a keepalive against NAT (Tailscale and its DERP relay carry the
/// path), so in the background it only finds a dead peer: the hub's end, a phone that vanished
/// without closing, within about 10 minutes; the phone's end, a hub machine that died, within
/// about 5 (a network change is checked at once, P618).
pub const BACKGROUND_KEEPALIVE_IDLE_HUB: Duration = Duration::from_secs(600);
/// The client's end of [`BACKGROUND_KEEPALIVE_IDLE_HUB`].
pub const BACKGROUND_KEEPALIVE_IDLE_CLIENT: Duration = Duration::from_secs(300);

/// Turns on TCP keepalive for an attach over Tailscale (both the hub's and the client's end).
/// Where the platform cannot set the interval or the probe count, its defaults apply.
pub(crate) fn keep_alive(socket: &socket2::SockRef<'_>) -> std::io::Result<()> {
    keep_alive_after(socket, KEEPALIVE_IDLE)
}

/// [`keep_alive`] with the first probe after `idle` of silence.
pub(crate) fn keep_alive_after(socket: &socket2::SockRef<'_>, idle: Duration) -> std::io::Result<()> {
    let keepalive = socket2::TcpKeepalive::new().with_time(idle);
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "windows"))]
    let keepalive = keepalive.with_interval(KEEPALIVE_INTERVAL).with_retries(KEEPALIVE_PROBES);
    #[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "windows")))]
    let _ = (KEEPALIVE_INTERVAL, KEEPALIVE_PROBES);
    socket.set_tcp_keepalive(&keepalive)
}

/// Whether two Tailscale logins are the same. They are e-mail-like names, so case does not
/// matter.
pub(crate) fn same_login(a: &str, b: &str) -> bool {
    !a.is_empty() && !a.eq_ignore_ascii_case(TAGGED_LOGIN) && a.eq_ignore_ascii_case(b)
}

/// The login Tailscale gives every tagged node: shared by all of them, so it names no user.
const TAGGED_LOGIN: &str = "tagged-devices";

/// Whether a Tailscale node description (`Self` of `status`, `Node` of `whois`) has ACL tags.
fn tagged(node: Option<&Value>) -> bool {
    node.and_then(|n| n.get("Tags")).and_then(Value::as_array).is_some_and(|tags| !tags.is_empty())
}

/// This host on the tailnet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThisNode {
    /// Its Tailscale addresses.
    pub addresses: Vec<IpAddr>,
    /// The Tailscale login it belongs to (`LoginName`).
    pub login: String,
}

/// The additional state of a remote attach. A missing socket handle only
/// means that keepalive changes and subsequent path samples are unavailable.
#[derive(Debug)]
pub(crate) struct Remote {
    pub(crate) socket: Option<socket2::Socket>,
    pub(crate) path: Option<PeerPath>,
}

/// A projection of a single Tailscale status read. Addresses are used only
/// to match a live socket, never copied into the diagnostic history.
#[derive(Debug, Default)]
pub struct PeerPaths(std::collections::HashMap<IpAddr, PeerPath>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerPath {
    pub(crate) kind: &'static str,
    pub(crate) handshake_ms: i64,
}

impl PeerPaths {
    pub(crate) fn get(&self, ip: IpAddr) -> Option<PeerPath> {
        self.0.get(&ip).copied()
    }

    fn parse(status: &Value) -> Self {
        let mut paths = Self::default();
        let Some(peers) = status["Peer"].as_object() else { return paths };
        for peer in peers.values() {
            let present = |key: &str| peer[key].as_str().is_some_and(|s| !s.is_empty());
            // Inactive peers also advertise a home DERP region. That alone
            // says nothing about which route carried data.
            let kind = if peer["Active"] != true {
                "unknownPath"
            } else if present("CurAddr") {
                "direct"
            } else if present("Relay") && !present("PeerRelay") {
                "derp"
            } else {
                "unknownPath"
            };
            let handshake_ms = peer["LastHandshake"].as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map_or(0, |date| date.timestamp_millis().max(0));
            if let Some(ips) = peer["TailscaleIPs"].as_array() {
                for ip in ips.iter().filter_map(|v| v.as_str()?.parse().ok()) {
                    paths.0.insert(ip, PeerPath { kind, handshake_ms });
                }
            }
        }
        paths
    }
}

/// What Tailscale knows about this host and its peers.
pub trait Tailnet: Send + Sync {
    /// This host's addresses and login (`tailscale status --json`). An error is a sentence for
    /// the user: Tailscale is missing, stopped, or logged out.
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>>;
    /// Reuse the listener's existing status reads for attach diagnostics.
    fn listener_status(&self) -> BoxFuture<'static, Result<(ThisNode, PeerPaths), String>> {
        let node = self.this_node();
        Box::pin(async move { Ok((node.await?, PeerPaths::default())) })
    }
    /// The Tailscale login of the node at `peer` (`tailscale whois --json`).
    fn login_of(&self, peer: IpAddr) -> BoxFuture<'static, Result<String, String>>;
}

/// The real [`Tailnet`]: the `tailscale` command line.
#[derive(Clone, Debug, Default)]
pub struct TailscaleCli {
    /// The executable. `None`: `tailscale` on `PATH`, then where the installers put it.
    pub exe: Option<OsString>,
}

impl TailscaleCli {
    fn candidates(&self) -> Vec<OsString> {
        if let Some(exe) = &self.exe {
            return vec![exe.clone()];
        }
        let mut out: Vec<OsString> = vec!["tailscale".into()];
        if cfg!(windows) {
            out.push(r"C:\Program Files\Tailscale\tailscale.exe".into());
        }
        if cfg!(target_os = "macos") {
            out.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
        }
        out
    }

    fn run(&self, args: Vec<String>) -> BoxFuture<'static, Result<Value, String>> {
        let candidates = self.candidates();
        Box::pin(async move {
            for exe in candidates {
                let mut command = tokio::process::Command::new(&exe);
                command.args(&args).stdin(std::process::Stdio::null()).kill_on_drop(true);
                #[cfg(windows)]
                {
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    command.creation_flags(CREATE_NO_WINDOW);
                }
                let output = match tokio::time::timeout(COMMAND_TIMEOUT, command.output()).await {
                    Err(_) => return Err("Tailscale did not answer in time.".to_owned()),
                    Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Ok(Err(e)) => return Err(format!("Cannot run Tailscale: {e}.")),
                    Ok(Ok(output)) => output,
                };
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let line = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("no message").trim().to_owned();
                    return Err(format!("Tailscale failed: {line}"));
                }
                return serde_json::from_slice(&output.stdout).map_err(|e| format!("Tailscale's answer is not JSON: {e}."));
            }
            Err("Tailscale is not installed on this host.".to_owned())
        })
    }
}

impl Tailnet for TailscaleCli {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        Box::pin(async move { parse_status(&run.await?) })
    }

    fn listener_status(&self) -> BoxFuture<'static, Result<(ThisNode, PeerPaths), String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        Box::pin(async move {
            let status = run.await?;
            Ok((parse_status(&status)?, PeerPaths::parse(&status)))
        })
    }

    fn login_of(&self, peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        let run = self.run(vec!["whois".into(), "--json".into(), peer.to_string()]);
        Box::pin(async move { parse_whois(&run.await?) })
    }
}

/// `tailscale status --json` → this node: `Self.TailscaleIPs`, and the login of
/// `User[Self.UserID]`.
pub fn parse_status(status: &Value) -> Result<ThisNode, String> {
    if let Some(state) = status.get("BackendState").and_then(Value::as_str)
        && state != "Running"
    {
        return Err(format!("Tailscale is not running on this host (state: {state})."));
    }
    let me = status.get("Self").ok_or("Tailscale did not describe this host.")?;
    let addresses: Vec<IpAddr> = me
        .get("TailscaleIPs")
        .and_then(Value::as_array)
        .map(|ips| ips.iter().filter_map(Value::as_str).filter_map(|ip| ip.parse().ok()).collect())
        .unwrap_or_default();
    if addresses.is_empty() {
        return Err("Tailscale has no address for this host.".to_owned());
    }
    let user = match me.get("UserID") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err("Tailscale did not say which login this host belongs to.".to_owned()),
    };
    let login = status
        .get("User")
        .and_then(|users| users.get(&user))
        .and_then(|u| u.get("LoginName"))
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
        .ok_or("Tailscale did not say which login this host belongs to.")?;
    Ok(ThisNode { addresses, login: login.to_owned() })
}

/// `tailscale whois --json <ip>` → `UserProfile.LoginName`. A tagged node is refused: its
/// login is shared by every tagged node on the tailnet.
pub fn parse_whois(whois: &Value) -> Result<String, String> {
    if tagged(whois.get("Node")) {
        return Err("the peer is a tagged Tailscale node".to_owned());
    }
    whois
        .pointer("/UserProfile/LoginName")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Tailscale does not know the peer's login.".to_owned())
}

/// Everything the listener needs from the hub.
pub(crate) struct Ctx {
    pub tailnet: Arc<dyn Tailnet>,
    pub port: u16,
    /// The longest wait between tries ([`RETRY_MAX`]).
    pub retry: Duration,
    pub core: mpsc::UnboundedSender<CoreEvent>,
    pub writers: mpsc::UnboundedSender<JoinHandle<()>>,
}

/// Follows the setting until the hub stops: listens while it is on, reports each change of
/// state to the core. Never returns.
pub(crate) async fn run(mut enabled: watch::Receiver<bool>, ctx: Ctx) {
    let ctx = Arc::new(ctx);
    loop {
        if !*enabled.borrow_and_update() {
            report(&ctx, TailscaleAttach::Off);
            if enabled.changed().await.is_err() {
                return std::future::pending().await;
            }
            continue;
        }
        report(&ctx, TailscaleAttach::Starting);
        if !serve(&mut enabled, &ctx).await {
            return std::future::pending().await;
        }
    }
}

fn report(ctx: &Ctx, status: TailscaleAttach) {
    let _ = ctx.core.send(CoreEvent::Tailscale(status));
}

/// One address the hub listens on.
struct Bound {
    ip: IpAddr,
    local: SocketAddr,
    accept: JoinHandle<()>,
}

/// Listens while the setting stays on. Every Tailscale address of this host that is not bound
/// yet (in use, or not assigned yet because Tailscale came up after the hub) is tried again,
/// waiting longer each time up to `ctx.retry`; once every address is bound, Tailscale is asked
/// again every `ctx.retry` for addresses that appeared or went away. A status is reported only
/// when it changes. Returns when the setting changes: false when the hub is stopping.
async fn serve(enabled: &mut watch::Receiver<bool>, ctx: &Arc<Ctx>) -> bool {
    // Turning the setting off also closes the connections it let in.
    let (stop_tx, stop_rx) = watch::channel(false);
    let pending = Arc::new(AtomicUsize::new(0));
    let mut bound: Vec<Bound> = Vec::new();
    let mut last: Option<TailscaleAttach> = None;
    let first = RETRY_FIRST.min(ctx.retry);
    let mut delay = first;
    let open = loop {
        let node = tokio::select! {
            node = ctx.tailnet.listener_status() => node,
            changed = enabled.changed() => break changed.is_ok(),
        };
        let status = match node {
            // Tailscale did not answer, but the hub already listens: keep what it has.
            Err(reason) if !bound.is_empty() => {
                crate::core::log(format!("Tailscale did not list this host's addresses: {reason}"));
                last.clone().unwrap_or(TailscaleAttach::Starting)
            }
            Err(reason) => TailscaleAttach::Unavailable { reason },
            Ok((node, paths)) => {
                let _ = ctx.core.send(CoreEvent::PeerPaths(paths));
                let wanted: Vec<IpAddr> = node.addresses.into_iter().filter(|ip| !ip.is_unspecified()).collect(); // never a wildcard address
                // An address Tailscale no longer gives this host is not listened on.
                bound.retain(|b| {
                    let keep = wanted.contains(&b.ip);
                    if !keep {
                        b.accept.abort();
                    }
                    keep
                });
                let mut retrying = Vec::new();
                for ip in wanted {
                    if bound.iter().any(|b| b.ip == ip) {
                        continue;
                    }
                    let addr = SocketAddr::new(ip, ctx.port);
                    match listen(addr) {
                        Ok(listener) => {
                            let local = listener.local_addr().unwrap_or(addr);
                            let accept = tokio::spawn(accept_loop(listener, ctx.clone(), stop_rx.clone(), pending.clone()));
                            bound.push(Bound { ip, local, accept });
                        }
                        Err(e) => retrying.push(RetryingAddress { address: addr.to_string(), reason: e.to_string() }),
                    }
                }
                if bound.is_empty() {
                    TailscaleAttach::Unavailable {
                        reason: if retrying.is_empty() {
                            "Tailscale has no address for this host.".to_owned()
                        } else {
                            let each: Vec<String> = retrying.iter().map(|r| format!("{}: {}", r.address, r.reason)).collect();
                            format!("Cannot listen on {}.", each.join("; "))
                        },
                    }
                } else {
                    TailscaleAttach::Listening { addresses: bound.iter().map(|b| b.local.to_string()).collect(), login: node.login, retrying }
                }
            }
        };
        if last.as_ref() != Some(&status) {
            match &status {
                TailscaleAttach::Listening { addresses, retrying, .. } if retrying.is_empty() => {
                    crate::core::log(format!("listening on Tailscale: {}", addresses.join(", ")));
                }
                TailscaleAttach::Listening { addresses, retrying, .. } => {
                    let each: Vec<String> = retrying.iter().map(|r| format!("{} ({})", r.address, r.reason)).collect();
                    crate::core::log(format!("listening on Tailscale: {}; retrying {}", addresses.join(", "), each.join(", ")));
                }
                TailscaleAttach::Unavailable { reason } => crate::core::log(format!("not listening on Tailscale: {reason}")),
                _ => {}
            }
            report(ctx, status.clone());
        }
        let degraded = !matches!(&status, TailscaleAttach::Listening { retrying, .. } if retrying.is_empty());
        last = Some(status);
        let wait = if degraded {
            let wait = delay;
            delay = (delay * 2).min(ctx.retry);
            wait
        } else {
            delay = first;
            ctx.retry
        };
        tokio::select! {
            changed = enabled.changed() => break changed.is_ok(),
            () = tokio::time::sleep(wait) => {}
        }
    };
    for b in bound {
        b.accept.abort();
    }
    let _ = stop_tx.send(true);
    open
}

/// Binds one Tailscale address. On Unix with `SO_REUSEADDR`, so a connection of an earlier
/// listener still in `TIME_WAIT` never blocks the bind (on Windows that option would let
/// another socket take the port, and `TIME_WAIT` does not block a bind there anyway).
fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let socket = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(1024)
}

async fn accept_loop(listener: TcpListener, ctx: Arc<Ctx>, stop: watch::Receiver<bool>, pending: Arc<AtomicUsize>) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            // Out of descriptors, or similar: do not spin.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if pending.fetch_add(1, Ordering::SeqCst) >= MAX_PENDING {
            pending.fetch_sub(1, Ordering::SeqCst);
            crate::core::log(format!("refused a Tailscale attach from {}: too many waiting", peer.ip()));
            drop(stream);
            continue;
        }
        tokio::spawn(admit(stream, peer, ctx.clone(), stop.clone(), pending.clone()));
    }
}

/// Authorises one connection, then hands it to the attach server. Nothing is read from the
/// connection before Tailscale has named the peer.
async fn admit(stream: TcpStream, peer: SocketAddr, ctx: Arc<Ctx>, mut stop: watch::Receiver<bool>, pending: Arc<AtomicUsize>) {
    let verdict = authorise(ctx.tailnet.as_ref(), peer.ip()).await;
    pending.fetch_sub(1, Ordering::SeqCst);
    let path = match verdict {
        Ok(path) => path,
        Err(reason) => {
            crate::core::log(format!("refused a Tailscale attach from {}: {reason}", peer.ip()));
            drop(stream);
            return;
        }
    };
    if *stop.borrow() {
        return;
    }
    let _ = stream.set_nodelay(true);
    let _ = keep_alive(&socket2::SockRef::from(&stream));
    // A second handle on the socket, to change its keepalive while the client is in the
    // background (P620). It goes with the client when the hub lets it go.
    let socket = second_handle(&stream);
    let (reader, writer) = stream.into_split();
    let stopped = async move {
        let _ = stop.wait_for(|stopped| *stopped).await;
    };
    crate::server::attach(reader, writer, &ctx.core, &ctx.writers, Some(Remote { socket, path }), stopped);
}

/// Another handle on the connection's socket, for its options only.
fn second_handle(stream: &TcpStream) -> Option<socket2::Socket> {
    #[cfg(unix)]
    let owned = std::os::fd::AsFd::as_fd(stream).try_clone_to_owned();
    #[cfg(windows)]
    let owned = std::os::windows::io::AsSocket::as_socket(stream).try_clone_to_owned();
    owned.ok().map(socket2::Socket::from)
}

/// Accepts the peer only when its login is this host's own.
pub(crate) async fn authorise(tailnet: &dyn Tailnet, peer: IpAddr) -> Result<Option<PeerPath>, String> {
    let checks = async { tokio::join!(tailnet.listener_status(), tailnet.login_of(peer)) };
    let (me, them) = tokio::time::timeout(COMMAND_TIMEOUT, checks).await.map_err(|_| "Tailscale did not answer in time".to_owned())?;
    let ((me, paths), them) = (me?, them?);
    if !same_login(&me.login, &them) {
        return Err("another Tailscale login".to_owned());
    }
    Ok(paths.get(peer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnostics_project_paths_and_handshakes_only() {
        let paths = PeerPaths::parse(&json!({"Peer":{
            "one":{"Active":true,"CurAddr":"endpoint","Relay":"location","TailscaleIPs":["100.1.2.1","::1"],
                   "LastHandshake":"2026-01-01T00:00:00.123Z"},
            "two":{"Active":true,"Relay":"location","TailscaleIPs":["100.1.2.2"],"LastHandshake":"0001-01-01T00:00:00Z"},
            "three":{"TailscaleIPs":["100.1.2.3"],"LastHandshake":"bad"},
            "idle":{"Active":false,"CurAddr":"","Relay":"sao","TailscaleIPs":["100.1.2.4"]}
        }}));
        let path = |ip: &str| paths.get(ip.parse().unwrap()).unwrap();
        assert_eq!(path("100.1.2.1"), PeerPath { kind:"direct", handshake_ms:1_767_225_600_123 });
        assert_eq!(path("::1"), path("100.1.2.1"));
        assert_eq!(path("100.1.2.2"), PeerPath { kind:"derp", handshake_ms:0 });
        assert_eq!(path("100.1.2.3"), PeerPath { kind:"unknownPath", handshake_ms:0 });
        assert_eq!(path("100.1.2.4").kind, "unknownPath");
    }

    #[test]
    fn status_names_this_node() {
        let status = json!({
            "BackendState": "Running",
            "Self": { "UserID": 6150179426259323_u64, "TailscaleIPs": ["100.91.112.95", "fd7a:115c:a1e0::37:7061"] },
            "User": { "6150179426259323": { "LoginName": "me@example.com" } }
        });
        let node = parse_status(&status).unwrap();
        assert_eq!(node.login, "me@example.com");
        assert_eq!(node.addresses, vec!["100.91.112.95".parse::<IpAddr>().unwrap(), "fd7a:115c:a1e0::37:7061".parse().unwrap()]);
    }

    #[test]
    fn status_refuses_a_stopped_or_anonymous_node() {
        assert!(parse_status(&json!({ "BackendState": "Stopped", "Self": {} })).unwrap_err().contains("Stopped"));
        assert!(parse_status(&json!({ "BackendState": "Running", "Self": { "TailscaleIPs": [] } })).is_err());
        assert!(parse_status(&json!({ "Self": { "UserID": 1, "TailscaleIPs": ["100.1.2.3"] }, "User": {} })).is_err());
    }

    #[test]
    fn logins_compare_without_case() {
        assert!(same_login("Me@Example.com", "me@example.COM"));
        assert!(!same_login("me@example.com", "you@example.com"));
        assert!(!same_login("", ""));
        assert!(!same_login("tagged-devices", "tagged-devices"));
    }

    #[test]
    fn tagged_nodes_are_refused() {
        assert!(parse_whois(&json!({ "Node": { "Tags": ["tag:ci"] }, "UserProfile": { "LoginName": "tagged-devices" } })).is_err());
        // A tagged host still knows its addresses (the hub move uses them); its login, shared
        // by every tagged node, admits nobody.
        let status = json!({
            "BackendState": "Running",
            "Self": { "UserID": 1, "TailscaleIPs": ["100.91.112.95"], "Tags": ["tag:server"] },
            "User": { "1": { "LoginName": "tagged-devices" } }
        });
        let me = parse_status(&status).unwrap();
        assert!(!same_login(&me.login, "tagged-devices"));
    }

    #[test]
    fn keepalive_is_set_on_a_tcp_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let sock = socket2::SockRef::from(&stream);
        keep_alive(&sock).unwrap();
        assert!(sock.keepalive().unwrap());
        #[cfg(any(target_os = "android", target_os = "linux"))]
        {
            assert_eq!(sock.tcp_keepalive_time().unwrap(), KEEPALIVE_IDLE);
            assert_eq!(sock.tcp_keepalive_interval().unwrap(), KEEPALIVE_INTERVAL);
            assert_eq!(sock.tcp_keepalive_retries().unwrap(), KEEPALIVE_PROBES);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_listener_reuses_addresses_in_time_wait() {
        let listener = listen(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        assert!(socket2::SockRef::from(&listener).reuse_address().unwrap());
    }

    #[test]
    fn whois_reads_the_login() {
        assert_eq!(parse_whois(&json!({ "Node": {}, "UserProfile": { "ID": 1, "LoginName": "me@example.com" } })).unwrap(), "me@example.com");
        assert!(parse_whois(&json!({ "Node": {} })).is_err());
        assert!(parse_whois(&json!({ "UserProfile": { "LoginName": "" } })).is_err());
    }
}
