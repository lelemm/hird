//! The tailnet connector (docs/02-architecture.md#tailnet, docs/decisions/tailnet-transport.md):
//! one TCP connection over Tailscale to the resident `hirdd`'s listener on the target machine,
//! port [`TAILNET_PORT`]. No child process and no SSH.
//!
//! ```text
//! hub → listener   {"target":"host"|{"wsl":{"distro":…,"user":…}},"env":{"HIRD_…":"…"},"stage0Bytes":<n>}\n
//! listener → hub   {"ok":true,"os":"linux"|"windows"|"darwin","stage0":true|false}\n
//!             or   {"error":{"code":"notOwner"|"notSetUp"|"badRequest"|"unavailable","message":"…","hubs":[…]}}\n  (then it closes)
//! ```
//!
//! * The listener asks `tailscale whois` who is connecting before it reads a byte; the hub
//!   sends no credential. A connection it refuses is closed without an answer.
//! * After `"stage0":true` the listener runs, as argv with no shell in between, `sh -c 'eval
//!   "$(dd bs=1 count=<stage0Bytes> 2>/dev/null)"' hird-stage0 'HIRD_…=…'…` (for a WSL target
//!   behind `wsl.exe -d <distro> [-u <user>] --`), and the rest of the connection is that
//!   child's standard input and output. The hub then does exactly what the SSH connector does:
//!   it writes [`STAGE0`] first, then runs the stage 0 dialogue ([`bootstrap_with`]), which ends
//!   attached to `hirdd connect`.
//! * After `"stage0":false` (a native Windows machine) the listener already runs its installed
//!   `hirdd connect`, and the connection is the protocol stream at once.
//!
//! The machine's addresses come from a [`NodeResolver`] on every attempt (the hub asks
//! `tailscale status --json`). Reconnection is the hub's supervisor's, as for every transport;
//! this connector opens exactly one connection per attempt (invariant 1).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::bootstrap::{DaemonBundle, STAGE0, Stage0Timeouts, bootstrap_with};
use crate::runtime::RuntimeSource;
use crate::{BoxFuture, ChildGuard, ConnectCtx, ConnectError, Connector, Stream};

/// The port `hirdd` listens on, on the machine's Tailscale addresses only (beside the hub's
/// 47380).
pub const TAILNET_PORT: u16 = 47_381;
/// The longest header the listener reads, and the longest answer the hub reads.
pub const MAX_LINE: usize = 16 * 1024;
/// How long one TCP connect may take (as `ConnectTimeout=20` for SSH).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the listener may take to answer the header.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

/// TCP keepalive, as for an attach over Tailscale (the hub's `tailnet::keep_alive`): first probe
/// after 90 s of silence, then every 10 s, 3 probes.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(90);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEPALIVE_PROBES: u32 = 3;

/// Which target on the machine the connection is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailnetTarget {
    /// The machine itself.
    Host,
    /// A WSL distro on it (a Windows PC), as a user (`None`: the distro's default user).
    Wsl {
        /// The distro, as `wsl.exe -d` takes it.
        distro: String,
        /// The user.
        user: Option<String>,
    },
}

/// Where a machine is now: its stable node id resolved to its current Tailscale addresses.
pub trait NodeResolver: Send + Sync {
    /// The addresses to try, in order. An error is a sentence for the user ("‹host› is offline
    /// on the tailnet").
    fn addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>>;
}

/// One tailnet target.
#[derive(Clone)]
pub struct TailnetConfig {
    /// The machine's MagicDNS name, for messages only.
    pub host: String,
    /// Which target on the machine.
    pub target: TailnetTarget,
    /// Finds the machine's addresses on each attempt.
    pub resolver: Arc<dyn NodeResolver>,
    /// The listener's port ([`TAILNET_PORT`]; tests use another).
    pub port: u16,
    /// The daemon to install when the target lacks its build (stage 0).
    pub bundle: Option<DaemonBundle>,
    /// Variables stage 0 exports before anything runs (`HIRD_` names only).
    pub env: Vec<(String, String)>,
    /// Stage 0 timings.
    pub timeouts: Stage0Timeouts,
    /// Where a target with no runtime gets one.
    pub runtime: Option<RuntimeSource>,
    /// How long one TCP connect may take ([`CONNECT_TIMEOUT`]).
    pub connect_timeout: Duration,
    /// How long the listener may take to answer ([`REPLY_TIMEOUT`]).
    pub reply_timeout: Duration,
}

impl std::fmt::Debug for TailnetConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TailnetConfig").field("host", &self.host).field("target", &self.target).field("port", &self.port).finish_non_exhaustive()
    }
}

impl TailnetConfig {
    /// A target with the defaults.
    pub fn new(host: impl Into<String>, target: TailnetTarget, resolver: Arc<dyn NodeResolver>, bundle: Option<DaemonBundle>) -> Self {
        Self {
            host: host.into(),
            target,
            resolver,
            port: TAILNET_PORT,
            bundle,
            env: Vec::new(),
            timeouts: Stage0Timeouts::default(),
            runtime: None,
            connect_timeout: CONNECT_TIMEOUT,
            reply_timeout: REPLY_TIMEOUT,
        }
    }

    /// "box.tailnet.ts.net over Tailscale", "Ubuntu on box.tailnet.ts.net over Tailscale".
    pub fn label(&self) -> String {
        match &self.target {
            TailnetTarget::Host => format!("{} over Tailscale", self.host),
            TailnetTarget::Wsl { distro, .. } => format!("{distro} on {} over Tailscale", self.host),
        }
    }
}

/// Whether a variable may travel in the header: a `HIRD_` name of `A-Z`, `0-9` and `_`, and a
/// value without a line break or a single quote (the same rule as
/// [`crate::bootstrap::stage0_remote_command`]).
pub fn passes(key: &str, value: &str) -> bool {
    key.strip_prefix("HIRD_").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
        && !value.contains(['\n', '\r', '\''])
}

/// The header line, with its final `\n`.
pub fn header(target: &TailnetTarget, env: &[(String, String)]) -> Vec<u8> {
    let target = match target {
        TailnetTarget::Host => json!("host"),
        TailnetTarget::Wsl { distro, user } => json!({ "wsl": { "distro": distro, "user": user } }),
    };
    let env: Map<String, Value> = env.iter().filter(|(k, v)| passes(k, v)).map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    let mut line = serde_json::to_vec(&json!({ "target": target, "env": env, "stage0Bytes": STAGE0.len() })).expect("a header serializes");
    line.push(b'\n');
    line
}

/// Why the listener refused, as it said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// `notOwner`, `notSetUp`, `badRequest`, `unavailable`, or a newer code.
    pub code: String,
    /// The sentence to show the user.
    pub message: String,
    /// With `notOwner`: the hubs the machine serves.
    pub hubs: Vec<String>,
}

/// What the listener answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Accepted: the machine's system, and whether stage 0 runs next.
    Ok {
        /// `linux`, `windows`, `darwin`.
        os: String,
        /// Stage 0 runs next (else the stream is the protocol at once).
        stage0: bool,
    },
    /// Refused; the listener closes the connection.
    Refused(Refusal),
}

/// Parses the answer line.
pub fn parse_reply(line: &[u8]) -> Result<Reply, String> {
    let v: Value = serde_json::from_slice(line).map_err(|e| format!("its answer is not JSON ({e})"))?;
    if let Some(error) = v.get("error") {
        let text = |k: &str| error.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let hubs = error.get("hubs").and_then(Value::as_array).map(|h| h.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        return Ok(Reply::Refused(Refusal { code: text("code"), message: text("message"), hubs }));
    }
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err("its answer is neither ok nor an error".into());
    }
    let stage0 = v.get("stage0").and_then(Value::as_bool).ok_or("its answer does not say whether stage 0 runs")?;
    let os = v.get("os").and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok(Reply::Ok { os, stage0 })
}

impl Refusal {
    /// The error to show: the listener's own sentence, with the hubs a `notOwner` names when
    /// the sentence does not.
    fn into_error(self, what: &str) -> ConnectError {
        let mut message = if self.message.trim().is_empty() { format!("refused ({})", self.code) } else { self.message.trim().to_owned() };
        if !self.hubs.is_empty() && !self.hubs.iter().any(|h| message.contains(h.as_str())) {
            message = format!("{message} (it serves {})", self.hubs.join(", "));
        }
        let message = format!("{what}: {message}");
        match self.code.as_str() {
            "notSetUp" => ConnectError::NotInstalled(message),
            _ => ConnectError::Other(message),
        }
    }
}

fn keep_alive(stream: &TcpStream) -> std::io::Result<()> {
    let keepalive = socket2::TcpKeepalive::new().with_time(KEEPALIVE_IDLE);
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "windows"))]
    let keepalive = keepalive.with_interval(KEEPALIVE_INTERVAL).with_retries(KEEPALIVE_PROBES);
    #[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "windows")))]
    let _ = (KEEPALIVE_INTERVAL, KEEPALIVE_PROBES);
    socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive)
}

/// Reads one `\n`-terminated line of at most [`MAX_LINE`] bytes; what came after it stays in
/// `buf`.
async fn read_line<R: AsyncRead + Unpin>(reader: &mut R, buf: &mut Vec<u8>) -> Result<Vec<u8>, String> {
    loop {
        if let Some(i) = buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = buf.drain(..=i).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(line);
        }
        if buf.len() > MAX_LINE {
            return Err(format!("its answer is longer than {MAX_LINE} bytes"));
        }
        let mut chunk = [0u8; 4096];
        let n = reader.read(&mut chunk).await.map_err(|e| format!("reading its answer: {e}"))?;
        if n == 0 {
            return Err("it closed the connection without answering (is the machine on your own Tailscale login, with HIRD set up on it?)".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Opens the one TCP connection and completes stage 0. See the module docs.
#[derive(Clone, Debug)]
pub struct TailnetConnector {
    config: TailnetConfig,
}

impl TailnetConnector {
    /// A connector for this configuration.
    pub fn new(config: TailnetConfig) -> Self {
        Self { config }
    }

    /// The configuration.
    pub fn config(&self) -> &TailnetConfig {
        &self.config
    }

    async fn dial(&self, what: &str) -> Result<TcpStream, ConnectError> {
        let config = &self.config;
        let addresses = config.resolver.addresses().await.map_err(ConnectError::Other)?;
        if addresses.is_empty() {
            return Err(ConnectError::Other(format!("{what}: Tailscale gives the machine no address")));
        }
        let mut failures = Vec::new();
        for ip in addresses {
            let addr = SocketAddr::new(ip, config.port);
            match tokio::time::timeout(config.connect_timeout, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => {
                    // Without keepalive a vanished peer is noticed by the hub's ping only.
                    let _ = keep_alive(&stream);
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Ok(Err(e)) => failures.push(format!("{addr}: {e}")),
                Err(_) => failures.push(format!("{addr}: no answer within {:?}", config.connect_timeout)),
            }
        }
        Err(ConnectError::Other(format!("{what}: cannot reach HIRD on the machine ({})", failures.join("; "))))
    }

    async fn open(&self) -> Result<Stream, ConnectError> {
        let config = &self.config;
        let what = config.label();
        let mut env = config.env.clone();
        if let Some(name) = config.runtime.as_ref().and_then(RuntimeSource::name) {
            env.push(("HIRD_RUNTIME_VERSION".into(), name.to_owned()));
        }
        let header = header(&config.target, &env);
        if header.len() > MAX_LINE {
            return Err(ConnectError::Other(format!("{what}: the connection header is longer than {MAX_LINE} bytes")));
        }
        let stream = self.dial(&what).await?;
        let (mut reader, mut writer) = stream.into_split();
        writer.write_all(&header).await.map_err(|e| ConnectError::Other(format!("{what}: sending the header: {e}")))?;
        writer.flush().await.map_err(|e| ConnectError::Other(format!("{what}: sending the header: {e}")))?;
        let mut buf = Vec::new();
        let line = tokio::time::timeout(config.reply_timeout, read_line(&mut reader, &mut buf))
            .await
            .map_err(|_| ConnectError::Other(format!("{what}: no answer within {:?}", config.reply_timeout)))?
            .map_err(|e| ConnectError::Other(format!("{what}: {e}")))?;
        let stage0 = match parse_reply(&line).map_err(|e| ConnectError::Other(format!("{what}: {e}")))? {
            Reply::Refused(refusal) => return Err(refusal.into_error(&what)),
            Reply::Ok { stage0, .. } => stage0,
        };
        let reader = std::io::Cursor::new(buf).chain(reader);
        if !stage0 {
            return Ok(Stream { reader: Box::new(reader), writer: Box::new(writer), child: ChildGuard::none() });
        }
        let Some(bundle) = &config.bundle else {
            return Err(ConnectError::NotInstalled(
                "this build of HIRD carries no hirdd bundle to install (build it with `npm run build` in daemon/ before building HIRD)".into(),
            ));
        };
        writer.write_all(STAGE0.as_bytes()).await.map_err(|e| ConnectError::Other(format!("{what}: sending stage 0: {e}")))?;
        let done = bootstrap_with(reader, writer, bundle, config.runtime.as_ref(), &what, config.timeouts).await?;
        Ok(Stream { reader: Box::new(done.reader), writer: Box::new(done.writer), child: ChildGuard::none() })
    }
}

impl Connector for TailnetConnector {
    fn connect<'a>(&'a self, _ctx: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>> {
        Box::pin(self.open())
    }

    fn describe(&self) -> String {
        format!("tailnet: {} port {} <stage 0>", self.config.label(), self.config.port)
    }

    fn daemon_build(&self) -> Option<String> {
        self.config.bundle.as_ref().map(|b| b.build.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_names_the_target_and_passes_only_hird_variables() {
        let env = vec![
            ("HIRD_HOME".to_owned(), "/tmp/a b".to_owned()),
            ("HIRD_X".to_owned(), "it's".to_owned()),
            ("HIRD_Y".to_owned(), "a\nb".to_owned()),
            ("HIRD_lower".to_owned(), "x".to_owned()),
            ("HIRD_".to_owned(), "x".to_owned()),
            ("PATH".to_owned(), "/x".to_owned()),
        ];
        let line = header(&TailnetTarget::Host, &env);
        assert_eq!(line.last(), Some(&b'\n'));
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1, "one line");
        let v: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(v, json!({ "target": "host", "env": { "HIRD_HOME": "/tmp/a b" }, "stage0Bytes": STAGE0.len() }));
        let wsl = TailnetTarget::Wsl { distro: "Ubuntu".into(), user: None };
        let v: Value = serde_json::from_slice(&header(&wsl, &[])).unwrap();
        assert_eq!(v["target"], json!({ "wsl": { "distro": "Ubuntu", "user": null } }));
        let wsl = TailnetTarget::Wsl { distro: "Debian".into(), user: Some("dev".into()) };
        let v: Value = serde_json::from_slice(&header(&wsl, &[])).unwrap();
        assert_eq!(v["target"], json!({ "wsl": { "distro": "Debian", "user": "dev" } }));
    }

    #[test]
    fn replies_parse() {
        assert_eq!(parse_reply(br#"{"ok":true,"os":"linux","stage0":true}"#), Ok(Reply::Ok { os: "linux".into(), stage0: true }));
        assert_eq!(parse_reply(br#"{"ok":true,"os":"windows","stage0":false}"#), Ok(Reply::Ok { os: "windows".into(), stage0: false }));
        assert_eq!(
            parse_reply(br#"{"error":{"code":"notOwner","message":"It belongs to another hub.","hubs":["pc"]}}"#),
            Ok(Reply::Refused(Refusal { code: "notOwner".into(), message: "It belongs to another hub.".into(), hubs: vec!["pc".into()] }))
        );
        assert!(parse_reply(br#"{"ok":true,"os":"linux"}"#).is_err());
        assert!(parse_reply(br#"{"ok":false}"#).is_err());
        assert!(parse_reply(b"HIRD0 os=Linux").is_err());
    }
}
