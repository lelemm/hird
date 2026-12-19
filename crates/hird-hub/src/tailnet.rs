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

/// What a read of Tailscale says when the `tailscale` command did not answer within its
/// timeout: Tailscale may well be running, only slow.
pub const SLOW: &str = "Tailscale did not answer in time.";
/// The first wait before trying again an address the hub could not bind, or a Tailscale that
/// was not available; each failed try doubles it, up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest wait between tries, and how often Tailscale is asked again for this host's
/// addresses once the hub listens on all of them.
pub const RETRY_MAX: Duration = Duration::from_secs(60);
/// Connections being authorised at once; more are closed at once.
const MAX_PENDING: usize = 8;
/// TCP keepalive on both ends while the window is in the foreground: below Tailscale's 45 s
/// `sessionActiveTimeout`, so the path to the hub stays warm while the user is looking. At
/// 90 s (android-battery) every pause longer than 45 s let the path go cold and the next send
/// or open waited for it ([foreground-keepalive](../../../docs/decisions/foreground-keepalive.md)).
/// A dead link in front is noticed within about a minute (30 s, then 3 probes 10 s apart).
pub(crate) const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEPALIVE_PROBES: u32 = 3;

/// TCP keepalive while the client is in the background (P620). Tailscale keeps its own
/// heartbeat (a disco ping every 3 s on a direct path, STUN every 20–26 s) running for 45 s after
/// any packet this host sends, so frequent probes keep both radios awake. Nothing inside the
/// tailnet needs a keepalive against NAT (Tailscale and its DERP relay carry the path), and
/// screen-on (P703) and network changes (P618) probe the link immediately; in the background
/// keepalive reaps a silently vanished peer within ~20 minutes on the hub and ~15 minutes on
/// the phone (3x fewer idle radio wakeups per saved hub than 5/10 minutes).
pub const BACKGROUND_KEEPALIVE_IDLE_HUB: Duration = Duration::from_secs(1200);
/// The client's end of [`BACKGROUND_KEEPALIVE_IDLE_HUB`]: 15 minutes (down from 5 minutes, 3x
/// fewer idle radio wakeups per saved hub).
pub const BACKGROUND_KEEPALIVE_IDLE_CLIENT: Duration = Duration::from_secs(900);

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
    /// The other machines of this host's login that could become targets (P632): online,
    /// untagged, not shared in, running Linux or Windows ([`parse_machines`]). An error is a
    /// sentence for the user. A tailnet that cannot tell lists none.
    fn machines(&self) -> BoxFuture<'static, Result<Vec<TailnetPeer>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Where the machine with this stable node id is now (`ID` of a peer, or of this host,
    /// in `tailscale status --json`): [`parse_node`]. An error is a sentence for the user. A
    /// tailnet that cannot tell knows no machine.
    fn node(&self, id: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
        let id = id.to_owned();
        Box::pin(async move { Err(format!("Tailscale does not know the machine {id}.")) })
    }
    /// This host's own machine on the tailnet, as targets record their hub in `hubs.json`:
    /// `Self.ID` and its name ([`parse_self`]). An error is a sentence for the user. A tailnet
    /// that cannot tell knows no node.
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Err("Tailscale did not say which machine this is.".to_owned()) })
    }
    /// This host's login and every machine of it, this host included, whatever its system and
    /// whether online ([`parse_own_nodes`]): what **Use Tailscale** checks a machine against. An
    /// error is a sentence for the user. A tailnet that cannot tell knows none.
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        Box::pin(async { Err("Tailscale did not list the machines of this login.".to_owned()) })
    }
}

/// This host's Tailscale login and its machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnNodes {
    /// The login (`LoginName`).
    pub login: String,
    /// Every machine of the login, untagged and not shared in, this host first.
    pub nodes: Vec<OwnNode>,
}

/// A machine of this host's own login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnNode {
    /// Its stable node id (`ID`).
    pub node: String,
    /// `HostName`.
    pub name: String,
    /// The MagicDNS name, without the final dot.
    pub dns_name: Option<String>,
    /// Its Tailscale addresses.
    pub addresses: Vec<IpAddr>,
    /// `OS` as Tailscale says it, lower case (`linux`, `windows`, `macos`); empty when not said.
    pub os: String,
    /// Tailscale says it is online (this host always is).
    pub online: bool,
}

impl OwnNodes {
    /// The machine with this stable node id.
    pub fn get(&self, node: &str) -> Option<&OwnNode> {
        self.nodes.iter().find(|n| n.node == node)
    }

    /// The machine an SSH target's host names: its name, its MagicDNS name or the first label
    /// of it, or one of its addresses (without regard to case).
    pub fn named_by(&self, host: &str) -> Option<&OwnNode> {
        self.nodes.iter().find(|n| {
            let peer = TailnetPeer { name: n.name.clone(), dns_name: n.dns_name.clone(), addresses: n.addresses.clone(), os: String::new(), tailscale_ssh: false, node: n.node.clone() };
            peer.is_named_by(host)
        })
    }
}

/// `tailscale status --json` → this host's login and the machines of it: `Self`, then every peer
/// of the same login (by `UserID`, then by `LoginName` without case) that carries no ACL tags
/// and is not shared in. Tailscale must be running here.
pub fn parse_own_nodes(status: &Value) -> Result<OwnNodes, String> {
    let me = parse_status(status)?;
    let my_id = status.pointer("/Self/UserID").cloned();
    let login_of = |id: &Value| -> Option<String> {
        let key = match id {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return None,
        };
        status.get("User")?.get(&key)?.get("LoginName")?.as_str().map(str::to_owned)
    };
    let node_of = |p: &Value| -> Option<OwnNode> {
        let node = p.get("ID").and_then(Value::as_str).filter(|id| !id.is_empty())?.to_owned();
        let name = p.get("HostName").and_then(Value::as_str).unwrap_or_default().to_owned();
        let dns_name = p.get("DNSName").and_then(Value::as_str).map(|d| d.trim_end_matches('.').to_owned()).filter(|d| !d.is_empty());
        let addresses = p
            .get("TailscaleIPs")
            .and_then(Value::as_array)
            .map(|ips| ips.iter().filter_map(Value::as_str).filter_map(|ip| ip.parse().ok()).collect())
            .unwrap_or_default();
        let os = p.get("OS").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
        let online = p.get("Online").and_then(Value::as_bool).unwrap_or(false);
        Some(OwnNode { node, name, dns_name, addresses, os, online })
    };
    let mut nodes: Vec<OwnNode> = status.get("Self").and_then(node_of).map(|n| OwnNode { online: true, ..n }).into_iter().collect();
    nodes.extend(
        status
            .get("Peer")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|peers| peers.values())
            .filter(|p| !tagged(Some(p)))
            .filter(|p| p.get("ShareeNode").and_then(Value::as_bool) != Some(true))
            .filter(|p| {
                let Some(id) = p.get("UserID") else { return false };
                my_id.as_ref() == Some(id) || login_of(id).is_some_and(|l| same_login(&l, &me.login))
            })
            .filter_map(node_of),
    );
    Ok(OwnNodes { login: me.login, nodes })
}

/// `tailscale status --json` → this host as a hub: `Self.ID`, and its MagicDNS name (without
/// the final dot) or else its `HostName`. Tailscale must be running.
pub fn parse_self(status: &Value) -> Result<hird_protocol::TailnetHub, String> {
    parse_status(status)?;
    let me = status.get("Self").ok_or("Tailscale did not describe this host.")?;
    let node = me.get("ID").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or("Tailscale did not give this host's node id.")?;
    let dns = me.get("DNSName").and_then(Value::as_str).map(|d| d.trim_end_matches('.')).filter(|d| !d.is_empty());
    let name = dns.or_else(|| me.get("HostName").and_then(Value::as_str).filter(|n| !n.is_empty())).unwrap_or(node);
    Ok(hird_protocol::TailnetHub { node: node.to_owned(), name: name.to_owned() })
}

/// A machine of the tailnet, found by its stable node id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    /// Tailscale says it is online (this host always is).
    pub online: bool,
    /// Its Tailscale addresses, in Tailscale's order.
    pub addresses: Vec<IpAddr>,
}

/// `tailscale status --json` → the node whose `ID` is `id`: a peer, or this host. Tailscale
/// must be running here; a node it does not list is an error.
pub fn parse_node(status: &Value, id: &str) -> Result<NodeStatus, String> {
    parse_status(status)?;
    let addresses = |node: &Value| -> Vec<IpAddr> {
        node.get("TailscaleIPs").and_then(Value::as_array).map(|ips| ips.iter().filter_map(Value::as_str).filter_map(|ip| ip.parse().ok()).collect()).unwrap_or_default()
    };
    if let Some(me) = status.get("Self").filter(|me| me.get("ID").and_then(Value::as_str) == Some(id)) {
        return Ok(NodeStatus { online: true, addresses: addresses(me) });
    }
    let peer = status
        .get("Peer")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|peers| peers.values())
        .find(|p| p.get("ID").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| "The machine is no longer on this tailnet.".to_owned())?;
    Ok(NodeStatus { online: peer.get("Online").and_then(Value::as_bool) == Some(true), addresses: addresses(peer) })
}

/// Resolves a tailnet target's node to its addresses for [`hird_transport::TailnetConnector`],
/// on every connection attempt.
pub(crate) struct NodeAddresses {
    pub(crate) tailnet: Arc<dyn Tailnet>,
    pub(crate) node: String,
    pub(crate) host: String,
}

impl hird_transport::NodeResolver for NodeAddresses {
    fn addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        let ask = self.tailnet.node(&self.node);
        let host = self.host.clone();
        Box::pin(async move {
            let node = ask.await.map_err(|e| format!("{host}: {e}"))?;
            if !node.online {
                return Err(format!("{host} is offline on the tailnet"));
            }
            if node.addresses.is_empty() {
                return Err(format!("{host}: Tailscale gives the machine no address"));
            }
            Ok(node.addresses)
        })
    }

    fn hub_node(&self) -> BoxFuture<'static, Result<String, String>> {
        let ask = self.tailnet.hub_node();
        Box::pin(async move { Ok(ask.await?.node) })
    }
}

/// Another machine of this host's Tailscale login (P632). Tailscale only lists it: being on
/// the tailnet grants nothing, and eligibility is judged once it is a target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetPeer {
    /// `HostName`.
    pub name: String,
    /// The MagicDNS name, without the final dot, when MagicDNS is on.
    pub dns_name: Option<String>,
    /// Its Tailscale addresses.
    pub addresses: Vec<IpAddr>,
    /// `OS` as Tailscale says it, lower case (`linux`, `windows`).
    pub os: String,
    /// It advertises SSH host keys: Tailscale SSH runs there.
    pub tailscale_ssh: bool,
    /// Its stable node id (`ID`); empty when Tailscale did not give one.
    pub node: String,
}

impl TailnetPeer {
    /// What to put in the SSH form's Host field: the MagicDNS name, else the first IPv4
    /// address, else the first address.
    pub fn host(&self) -> String {
        self.dns_name.clone().unwrap_or_else(|| {
            self.addresses.iter().find(|a| a.is_ipv4()).or_else(|| self.addresses.first()).map_or_else(|| self.name.clone(), IpAddr::to_string)
        })
    }

    /// Whether an SSH target's host names this machine: its name, its MagicDNS name or the
    /// first label of it, or one of its addresses (without regard to case).
    pub fn is_named_by(&self, host: &str) -> bool {
        let host = host.trim().trim_end_matches('.');
        if host.is_empty() {
            return false;
        }
        if let Ok(ip) = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            return self.addresses.contains(&ip);
        }
        let short = self.dns_name.as_deref().and_then(|d| d.split('.').next());
        [Some(self.name.as_str()), self.dns_name.as_deref(), short].into_iter().flatten().any(|n| n.eq_ignore_ascii_case(host))
    }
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
                    Err(_) => return Err(SLOW.to_owned()),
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

    fn machines(&self) -> BoxFuture<'static, Result<Vec<TailnetPeer>, String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        Box::pin(async move { parse_machines(&run.await?) })
    }

    fn node(&self, id: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        let id = id.to_owned();
        Box::pin(async move { parse_node(&run.await?, &id) })
    }

    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        Box::pin(async move { parse_self(&run.await?) })
    }

    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        let run = self.run(vec!["status".into(), "--json".into()]);
        Box::pin(async move { parse_own_nodes(&run.await?) })
    }
}

/// `tailscale status --json` → the peers that belong to this host's own login (by `UserID`,
/// then by `LoginName` without case), are online, carry no ACL tags, are not shared in from
/// another tailnet, and run Linux or Windows. Sorted by name. Tailscale decides nothing else.
pub fn parse_machines(status: &Value) -> Result<Vec<TailnetPeer>, String> {
    let me = parse_status(status)?;
    let my_id = status.pointer("/Self/UserID").cloned();
    let login_of = |id: &Value| -> Option<String> {
        let key = match id {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return None,
        };
        status.get("User")?.get(&key)?.get("LoginName")?.as_str().map(str::to_owned)
    };
    let magic_dns = status.pointer("/CurrentTailnet/MagicDNSEnabled").and_then(Value::as_bool).unwrap_or(false);
    let mut out: Vec<TailnetPeer> = status
        .get("Peer")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter(|p| p.get("Online").and_then(Value::as_bool) == Some(true))
        .filter(|p| !tagged(Some(p)))
        .filter(|p| p.get("ShareeNode").and_then(Value::as_bool) != Some(true))
        .filter(|p| {
            let Some(id) = p.get("UserID") else { return false };
            my_id.as_ref() == Some(id) || login_of(id).is_some_and(|l| same_login(&l, &me.login))
        })
        .filter_map(|p| {
            let os = p.get("OS").and_then(Value::as_str)?.to_ascii_lowercase();
            if os != "linux" && os != "windows" {
                return None;
            }
            let name = p.get("HostName").and_then(Value::as_str).filter(|n| !n.is_empty())?.to_owned();
            let addresses: Vec<IpAddr> = p
                .get("TailscaleIPs")
                .and_then(Value::as_array)
                .map(|ips| ips.iter().filter_map(Value::as_str).filter_map(|ip| ip.parse().ok()).collect())
                .unwrap_or_default();
            if addresses.is_empty() {
                return None;
            }
            let dns_name = p
                .get("DNSName")
                .and_then(Value::as_str)
                .map(|d| d.trim_end_matches('.').to_owned())
                .filter(|d| magic_dns && !d.is_empty());
            let tailscale_ssh = p.get("sshHostKeys").and_then(Value::as_array).is_some_and(|k| !k.is_empty());
            let node = p.get("ID").and_then(Value::as_str).unwrap_or_default().to_owned();
            Some(TailnetPeer { name, dns_name, addresses, os, tailscale_ssh, node })
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.host().cmp(&b.host())));
    Ok(out)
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
    fn this_hub_is_its_node_id_and_magicdns_name() {
        let mut status = json!({
            "BackendState": "Running",
            "Self": { "ID": "nHub11CNTRL", "HostName": "arch", "DNSName": "arch.tail0.ts.net.", "UserID": 1, "TailscaleIPs": ["100.64.0.1"] },
            "User": { "1": { "LoginName": "me@example.com" } }
        });
        assert_eq!(parse_self(&status).unwrap(), hird_protocol::TailnetHub { node: "nHub11CNTRL".into(), name: "arch.tail0.ts.net".into() });
        status["Self"]["DNSName"] = json!("");
        assert_eq!(parse_self(&status).unwrap().name, "arch", "without MagicDNS: the host name");
        status["Self"]["ID"] = json!("");
        assert!(parse_self(&status).is_err(), "no node id: no hub node");
        status["BackendState"] = json!("Stopped");
        assert!(parse_self(&status).unwrap_err().contains("not running"));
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

    /// A `tailscale status --json` in the shape 1.104 prints: this host (user 1, me@example.com),
    /// and peers of every kind the list must keep or drop.
    fn tailnet_status() -> Value {
        let peer = |name: &str, os: &str, user: u64, online: bool, ip: &str| json!({
            "HostName": name, "DNSName": format!("{}.tail0.ts.net.", name.to_lowercase()), "OS": os,
            "UserID": user, "Online": online, "TailscaleIPs": [ip, "fd7a:115c:a1e0::1"],
        });
        let mut ssh = peer("box", "linux", 1, true, "100.64.0.2");
        ssh["sshHostKeys"] = json!(["ssh-ed25519 AAAAC3Nza fixture"]);
        let mut tagged = peer("ci", "linux", 1, true, "100.64.0.6");
        tagged["Tags"] = json!(["tag:server"]);
        let mut shared = peer("guest", "linux", 1, true, "100.64.0.7");
        shared["ShareeNode"] = json!(true);
        json!({
            "BackendState": "Running",
            "CurrentTailnet": { "Name": "me@example.com", "MagicDNSSuffix": "tail0.ts.net", "MagicDNSEnabled": true },
            "Self": { "UserID": 1, "HostName": "pc", "OS": "linux", "TailscaleIPs": ["100.64.0.1"] },
            "User": { "1": { "LoginName": "me@example.com" }, "2": { "LoginName": "other@example.com" }, "3": { "LoginName": "ME@Example.com" } },
            "Peer": {
                "a": ssh,
                "b": peer("Laptop", "windows", 1, true, "100.64.0.3"),
                "c": peer("asleep", "linux", 1, false, "100.64.0.4"),
                "d": peer("phone", "android", 1, true, "100.64.0.5"),
                "e": tagged,
                "f": shared,
                "g": peer("theirs", "linux", 2, true, "100.64.0.8"),
                "h": peer("mac", "macOS", 1, true, "100.64.0.9"),
                "i": peer("alias", "linux", 3, true, "100.64.0.10"),
            }
        })
    }

    #[test]
    fn a_node_is_found_by_its_stable_id_with_its_addresses_and_whether_it_is_online() {
        let mut status = tailnet_status();
        status["Peer"]["b"]["ID"] = json!("nLaptop11CNTRL");
        status["Peer"]["c"]["ID"] = json!("nAsleep11CNTRL");
        status["Self"]["ID"] = json!("nSelf11CNTRL");
        let laptop = parse_node(&status, "nLaptop11CNTRL").unwrap();
        assert!(laptop.online);
        assert_eq!(laptop.addresses, vec!["100.64.0.3".parse::<IpAddr>().unwrap(), "fd7a:115c:a1e0::1".parse().unwrap()]);
        assert!(!parse_node(&status, "nAsleep11CNTRL").unwrap().online);
        assert_eq!(parse_node(&status, "nSelf11CNTRL").unwrap().addresses, vec!["100.64.0.1".parse::<IpAddr>().unwrap()]);
        assert!(parse_node(&status, "nGone11CNTRL").unwrap_err().contains("no longer on this tailnet"));
        status["BackendState"] = json!("Stopped");
        assert!(parse_node(&status, "nLaptop11CNTRL").is_err(), "Tailscale must run here");
    }

    #[tokio::test]
    async fn an_offline_node_resolves_to_a_sentence_naming_the_host() {
        use hird_transport::NodeResolver;
        struct One(NodeStatus);
        impl Tailnet for One {
            fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn login_of(&self, _: IpAddr) -> BoxFuture<'static, Result<String, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn node(&self, _: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
                let n = self.0.clone();
                Box::pin(async move { Ok(n) })
            }
        }
        let at = |online, addresses: Vec<IpAddr>| NodeAddresses { tailnet: Arc::new(One(NodeStatus { online, addresses })), node: "n1".into(), host: "box.tail0.ts.net".into() };
        let ip: IpAddr = "100.64.0.2".parse().unwrap();
        assert_eq!(at(true, vec![ip]).addresses().await.unwrap(), vec![ip]);
        assert_eq!(at(false, vec![ip]).addresses().await.unwrap_err(), "box.tail0.ts.net is offline on the tailnet");
        assert!(at(true, vec![]).addresses().await.is_err());
    }

    #[test]
    fn machines_are_this_logins_online_linux_and_windows_peers() {
        let machines = parse_machines(&tailnet_status()).unwrap();
        let names: Vec<&str> = machines.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["alias", "box", "Laptop"], "offline, Android, macOS, tagged, shared-in and other logins are left out");
        let boxed = &machines[1];
        assert_eq!(boxed.host(), "box.tail0.ts.net");
        assert!(boxed.tailscale_ssh);
        assert_eq!(machines[2].os, "windows");
        assert!(!machines[2].tailscale_ssh);
    }

    #[test]
    fn own_nodes_are_this_host_and_its_logins_untagged_peers_of_any_system() {
        let mut status = tailnet_status();
        status["Self"]["ID"] = json!("nSelf");
        for (k, id) in [("a", "nBox"), ("b", "nLaptop"), ("c", "nAsleep"), ("d", "nPhone"), ("e", "nTagged"), ("f", "nShared"), ("g", "nTheirs"), ("h", "nMac"), ("i", "nAlias")] {
            status["Peer"][k]["ID"] = json!(id);
        }
        let own = parse_own_nodes(&status).unwrap();
        assert_eq!(own.login, "me@example.com");
        let mut ids: Vec<&str> = own.nodes.iter().map(|n| n.node.as_str()).collect();
        assert_eq!(ids.remove(0), "nSelf", "this host first");
        ids.sort_unstable();
        assert_eq!(ids, ["nAlias", "nAsleep", "nBox", "nLaptop", "nMac", "nPhone"], "tagged, shared-in and other logins are left out; offline and any system stay");
        assert_eq!(own.named_by("100.64.0.2").map(|n| n.node.as_str()), Some("nBox"));
        assert_eq!(own.named_by("box.tail0.ts.net.").map(|n| n.node.as_str()), Some("nBox"));
        assert!(own.named_by("box.lan").is_none());
        assert!(own.get("nTheirs").is_none());
        status["BackendState"] = json!("NeedsLogin");
        assert!(parse_own_nodes(&status).is_err());
    }

    #[test]
    fn without_magic_dns_the_host_is_an_address() {
        let mut status = tailnet_status();
        status["CurrentTailnet"]["MagicDNSEnabled"] = json!(false);
        let machines = parse_machines(&status).unwrap();
        assert_eq!(machines.iter().find(|m| m.name == "box").unwrap().host(), "100.64.0.2");
    }

    #[test]
    fn machines_need_tailscale_running_here() {
        let mut status = tailnet_status();
        status["BackendState"] = json!("NeedsLogin");
        assert!(parse_machines(&status).unwrap_err().contains("NeedsLogin"));
    }

    #[test]
    fn a_target_host_names_a_machine_by_name_dns_or_address() {
        let m = parse_machines(&tailnet_status()).unwrap().into_iter().find(|m| m.name == "box").unwrap();
        for host in ["box", "BOX", "box.tail0.ts.net", "box.tail0.ts.net.", "100.64.0.2", "fd7a:115c:a1e0::1", "[fd7a:115c:a1e0::1]"] {
            assert!(m.is_named_by(host), "{host}");
        }
        for host in ["", "boxer", "box.example.com", "100.64.0.3"] {
            assert!(!m.is_named_by(host), "{host}");
        }
    }

    /// The real command line, against a fake `tailscale` that prints a status.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_cli_lists_machines_from_a_fake_tailscale() {
        let dir = tempfile::tempdir().unwrap();
        let json = dir.path().join("status.json");
        std::fs::write(&json, tailnet_status().to_string()).unwrap();
        let exe = dir.path().join("tailscale");
        hird_executable::write_script(&exe, format!("#!/bin/sh\n[ \"$1 $2\" = \"status --json\" ] || exit 2\ncat '{}'\n", json.display()), 0o755).unwrap();
        let cli = TailscaleCli { exe: Some(exe.into_os_string()) };
        let names: Vec<String> = cli.machines().await.unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["alias", "box", "Laptop"]);
    }
}
