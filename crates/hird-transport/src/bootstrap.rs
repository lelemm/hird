//! Stage 0, the host side (docs/02-architecture.md#stage-0): drive the tiny shell program on
//! a remote target over the one stream until it hands over to `hirdd connect`, then return the
//! stream positioned at the first byte of the HIRD protocol.
//!
//! ```text
//! target → host   <noise, ignored up to the marker>
//! target → host   HIRD0 os=… arch=… libc=… runtime=<node-V|none> daemon=<builds|none> serving=<build|none|unknown> found=<V|none> private=<name|none> fetch=<curl|wget|none>
//! host → target   GET runtime <name> <url> <sha256>                              (only if no runtime)
//!           or    PUT runtime <name> <bytes> <sha256>  + exactly <bytes> bytes   (if GET failed)
//! target → host   OK runtime | ERR <reason>
//! host → target   PUT daemon <build> <bytes> <sha256>  + exactly <bytes> bytes   (only if missing)
//! target → host   OK daemon | ERR <reason>
//! host → target   RUN node <build>     (the newest installed build: [`build_to_run`])
//! target → host   OK run | ERR <reason>
//!                 ── from the next byte on, the stream is the HIRD protocol ──
//! ```
//!
//! Transport-independent: the WSL and SSH connectors use it. The program itself is
//! [`STAGE0`]; [`stage0_argv`] is how WSL runs it (`sh -c <program> hird-stage0
//! [HIRD_NAME=value …]`, no login shell, so no profile runs); SSH sends the program on the
//! stream itself ([`stage0_remote_command`]), because a remote command line passes through the
//! user's login shell.
//!
//! The runtime (D17, D25): stage 0 uses HIRD's own pinned Node.js in
//! `~/.hird/runtime/<name>/` when it is installed, else a Node.js 22.16+ already installed for the
//! user. With neither, the host sends `GET runtime` (the target downloads the pinned archive
//! itself and verifies its pinned checksum), and if that fails `PUT runtime` with the host's own
//! verified copy ([`crate::runtime`]). Without a [`RuntimeSource`] a target without Node.js 22.16
//! fails with [`ConnectError::NoRuntime`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::ConnectError;
use crate::runtime::{self, RuntimeArtifact, RuntimeSource};

/// The stage 0 program (POSIX sh).
pub const STAGE0: &str = include_str!("stage0.sh");

/// Quotes one word for a POSIX shell (`'…'`, with `'` as `'\''`).
pub fn shell_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The remote command that runs stage 0 when the program itself comes first on standard input
/// (exactly [`STAGE0`]`.len()` bytes, then the stage 0 dialogue): `exec <shell> -c 'eval
/// "$(dd bs=1 count=<n> 2>/dev/null)"' hird-stage0 'HIRD_NAME=value' …`.
///
/// A remote command line is run by the user's login shell, whatever it is (bash, zsh, fish,
/// csh): this one is a single line of plain words in single quotes, which they all read the
/// same way, and `dd bs=1` reads exactly the program's bytes and no more, so the rest of the
/// stream is left for stage 0. `shell` is the POSIX shell that runs stage 0 (`sh`).
///
/// Values containing a newline or a single quote cannot be passed (csh) and are dropped.
pub fn stage0_remote_command(shell: &str, env: &[(String, String)]) -> String {
    let mut cmd = format!("exec {shell} -c 'eval \"$(dd bs=1 count={} 2>/dev/null)\"' hird-stage0", STAGE0.len());
    for (k, v) in env {
        if v.contains(['\n', '\r', '\'']) || !k.starts_with("HIRD_") {
            continue;
        }
        cmd.push(' ');
        cmd.push_str(&shell_quote(&format!("{k}={v}")));
    }
    cmd
}

/// The oldest Node.js the daemon runs on (`engines` in `daemon/package.json`): 22.16, the first
/// Node.js 22 with SQLite FTS5 (full-text search, owner's decision 2026-12-13). Stage 0 passes
/// over an older one, so the host installs HIRD's pinned runtime instead.
pub const MIN_NODE: &str = "22.16";

/// How much start-up noise is tolerated before the marker.
const MAX_NOISE: usize = 64 * 1024;
/// The longest reply line.
const MAX_LINE: usize = 4096;

/// The `argv` that runs stage 0 on a POSIX target, exporting `env` (names must start with
/// `HIRD_`; others are ignored by the program) before anything else.
pub fn stage0_argv(env: &[(String, String)]) -> Vec<String> {
    let mut argv = vec!["sh".to_owned(), "-c".to_owned(), STAGE0.to_owned(), "hird-stage0".to_owned()];
    argv.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
    argv
}

/// The daemon bundle this host installs: one JavaScript file and its build id.
#[derive(Clone)]
pub struct DaemonBundle {
    /// The install folder name on the target, `~/.hird/daemon/<build>/`.
    pub build: String,
    /// `hirdd.mjs`.
    pub bytes: Arc<[u8]>,
    /// Lower-case hex SHA-256 of `bytes`.
    pub sha256: String,
}

impl std::fmt::Debug for DaemonBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonBundle").field("build", &self.build).field("bytes", &self.bytes.len()).field("sha256", &self.sha256).finish()
    }
}

impl DaemonBundle {
    /// A bundle whose build id is `<version>-<first 16 hex of its SHA-256>`, so two different
    /// bundles never share an install folder even when their version is the same.
    pub fn new(version: &str, bytes: impl Into<Arc<[u8]>>) -> Self {
        let bytes = bytes.into();
        let sha256 = sha256_hex(&bytes);
        let version: String = version.chars().map(|c| if c.is_ascii_alphanumeric() || ".+-_".contains(c) { c } else { '_' }).collect();
        Self { build: format!("{version}-{}", &sha256[..16]), bytes, sha256 }
    }
}

/// The build number in a daemon build or install folder name: the `<id>` of
/// `<version>+<id>` or `<version>+<id>-<sha16>` when it is a number (a build made by the build
/// scripts, D135). `None` for a development build (`+dev…`) or a name without one.
pub fn build_number(build: &str) -> Option<u64> {
    let (_, id) = build.split_once('+')?;
    let id = id.split('-').next().unwrap_or_default();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

/// Which installed build stage 0 runs: daemons only move forward
/// (docs/02-architecture.md#one-serving-daemon-per-user). When this host's bundle carries a
/// build number, the installed build with the highest number runs (this host's own on a tie);
/// its `connect` attaches to whatever is serving, or starts it when nothing is. A development
/// bundle has no order, so it runs itself, as before build numbers existed.
pub fn build_to_run<'a>(installed: &[&'a str], bundle: &'a str) -> &'a str {
    let Some(mut best) = build_number(bundle) else { return bundle };
    let mut run = bundle;
    for b in installed {
        if let Some(n) = build_number(b)
            && n > best
        {
            best = n;
            run = b;
        }
    }
    run
}

/// Lower-case hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The marker line's `key=value` tokens. Unknown keys are kept and ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stage0Report {
    /// Every token.
    pub fields: BTreeMap<String, String>,
}

impl Stage0Report {
    /// Parses the text after `HIRD0 `.
    pub fn parse(line: &str) -> Self {
        let fields = line
            .split_ascii_whitespace()
            .filter_map(|t| t.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self { fields }
    }

    /// A field, `None` when absent or `none`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str).filter(|v| *v != "none")
    }

    /// Installed daemon builds.
    pub fn daemons(&self) -> Vec<&str> {
        self.get("daemon").map(|d| d.split(',').filter(|b| !b.is_empty()).collect()).unwrap_or_default()
    }
}

/// Timings for one bootstrap.
#[derive(Clone, Copy, Debug)]
pub struct Stage0Timeouts {
    /// For the marker (a cold WSL distro can take several seconds to boot).
    pub marker: Duration,
    /// For each reply.
    pub reply: Duration,
    /// For a runtime download or upload (tens of MB).
    pub runtime: Duration,
}

impl Default for Stage0Timeouts {
    fn default() -> Self {
        Self { marker: Duration::from_secs(60), reply: Duration::from_secs(120), runtime: Duration::from_secs(900) }
    }
}

/// What a finished bootstrap hands back: the stream at the first protocol byte.
pub struct Bootstrapped<R, W> {
    /// The target's report.
    pub report: Stage0Report,
    /// Whether the daemon was uploaded on this connection.
    pub uploaded: bool,
    /// The installed build whose `hirdd connect` was run ([`build_to_run`]).
    pub ran: String,
    /// Whether, and how, the runtime was installed on this connection.
    pub runtime: Option<RuntimeInstall>,
    /// Bytes from the target, starting at the first protocol byte.
    pub reader: tokio::io::Chain<std::io::Cursor<Vec<u8>>, R>,
    /// Bytes to the target.
    pub writer: W,
}

impl<R, W> std::fmt::Debug for Bootstrapped<R, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bootstrapped").field("report", &self.report).field("uploaded", &self.uploaded).finish_non_exhaustive()
    }
}

struct Lines<R> {
    reader: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    /// The next `\n`-terminated line (without it), reading at most `limit` bytes for it.
    async fn line(&mut self, limit: usize) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=i).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            if self.buf.len() > limit {
                return Ok(None);
            }
            let mut chunk = [0u8; 8192];
            let n = self.reader.read(&mut chunk).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

/// What the target printed, for an error message: decoded (Windows tools print UTF-16LE),
/// trimmed, and cut to its last 600 characters.
fn shown(bytes: &[u8]) -> String {
    let text = crate::wsl::console_text(bytes).replace('\0', "");
    let text = text.trim();
    let count = text.chars().count();
    if count > 600 { format!("…{}", text.chars().skip(count - 600).collect::<String>()) } else { text.to_owned() }
}

/// Runs stage 0 to completion with no runtime source (a target needs a Node.js 22.16+ of its
/// own). See [`bootstrap_with`].
pub async fn bootstrap<R, W>(reader: R, writer: W, bundle: &DaemonBundle, what: &str, timeouts: Stage0Timeouts) -> Result<Bootstrapped<R, W>, ConnectError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    bootstrap_with(reader, writer, bundle, None, what, timeouts).await
}

/// Runs stage 0 on a spawned child whose standard streams are piped: writes `preamble` first
/// (the program itself, for SSH), keeps the tail of its standard error for error messages,
/// and on success hands back the [`crate::Stream`] that owns the child.
pub(crate) async fn bootstrap_child(
    mut child: tokio::process::Child,
    preamble: &[u8],
    bundle: &DaemonBundle,
    runtime: Option<&RuntimeSource>,
    what: &str,
    timeouts: Stage0Timeouts,
    explain: fn(&str) -> Option<String>,
) -> Result<crate::Stream, ConnectError> {
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return Err(ConnectError::Other("the child's standard streams were not captured".into()));
    };
    // Keep the tail of standard error for error messages (and never let it fill up).
    let capture = crate::capture_stderr(stderr, false);
    let started = async {
        if !preamble.is_empty() {
            stdin.write_all(preamble).await.map_err(|e| ConnectError::Other(format!("{what}: sending stage 0: {e}")))?;
        }
        bootstrap_with(stdout, stdin, bundle, runtime, what, timeouts).await
    };
    match started.await {
        Ok(done) => {
            let mut child = crate::ChildGuard::process(child);
            child.stderr = Some(capture);
            Ok(crate::Stream { reader: Box::new(done.reader), writer: Box::new(done.writer), child })
        }
        Err(e) => {
            let _ = child.start_kill();
            // Give the drain a moment to collect what the child said on its way out.
            tokio::time::sleep(Duration::from_millis(150)).await;
            let said = capture.tail.lock().map(|t| crate::wsl::console_text(&t)).unwrap_or_default();
            capture.drain.abort();
            let said = said.trim();
            if let Some(plain) = explain(said) {
                return Err(ConnectError::Other(format!("{what}: {plain}")));
            }
            Err(match e {
                ConnectError::Other(m) if !said.is_empty() => ConnectError::Other(format!("{m} (stderr: {said})")),
                other => other,
            })
        }
    }
}

/// Runs stage 0 to completion. `what` names the target in error messages ("WSL distro
/// Ubuntu"); `bundle` is installed when the target lacks its build; `runtime`, when given, is
/// where a target with no runtime gets one.
pub async fn bootstrap_with<R, W>(
    reader: R,
    mut writer: W,
    bundle: &DaemonBundle,
    runtime: Option<&RuntimeSource>,
    what: &str,
    timeouts: Stage0Timeouts,
) -> Result<Bootstrapped<R, W>, ConnectError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = Lines { reader, buf: Vec::new() };
    let io = |e: std::io::Error, step: &str| ConnectError::Other(format!("{what}: {step}: {e}"));

    // 1. Discard noise up to the marker, keeping it to show if the marker never comes.
    let mut noise = Vec::new();
    let report = tokio::time::timeout(timeouts.marker, async {
        loop {
            match lines.line(MAX_NOISE).await {
                Ok(Some(line)) => {
                    if let Some(rest) = line.strip_prefix(b"HIRD0 ") {
                        return Ok(Stage0Report::parse(&String::from_utf8_lossy(rest)));
                    }
                    noise.extend_from_slice(&line);
                    noise.push(b'\n');
                    if noise.len() > MAX_NOISE {
                        return Err(ConnectError::Other(format!("{what}: no HIRD0 marker in the first {MAX_NOISE} bytes; got: {}", shown(&noise))));
                    }
                }
                Ok(None) => return Err(ConnectError::Other(format!("{what}: no HIRD0 marker; got: {}", shown(&lines.buf)))),
                Err(e) => {
                    noise.extend_from_slice(&lines.buf);
                    let got = if noise.is_empty() { String::new() } else { format!("; it printed: {}", shown(&noise)) };
                    return Err(ConnectError::Other(format!("{what}: the bootstrap ended before reporting ({e}){got}")));
                }
            }
        }
    })
    .await
    .map_err(|_| ConnectError::Other(format!("{what}: no HIRD0 marker within {:?}; got: {}", timeouts.marker, shown(&noise))))??;

    // 2. The runtime: HIRD's own or a Node.js 22.16+ already there; otherwise the pinned build,
    //    downloaded by the target itself or sent by the host.
    let mut fetched = None;
    if report.get("runtime").filter(|r| r.starts_with("node-")).is_none() {
        let found = report.get("found").map_or_else(|| "no Node.js was found".to_owned(), |v| format!("only Node.js {v} was found"));
        let Some(source) = runtime else {
            return Err(ConnectError::NoRuntime(format!(
                "{what}: HIRD needs Node.js {MIN_NODE} or newer on the target, and {found} (looked on PATH, in ~/.nvm, ~/.volta, fnm, asdf, /usr/local/bin and /usr/bin; set HIRD_NODE to point at one)"
            )));
        };
        let (os, arch, libc) = (report.get("os").unwrap_or("?"), report.get("arch").unwrap_or("?"), report.get("libc").unwrap_or("?"));
        let Some(artifact) = source.pick(os, arch, libc) else {
            return Err(ConnectError::NoRuntime(format!(
                "{what}: {found}, and HIRD has no runtime build for {os} {arch} ({libc}); install Node.js {MIN_NODE} or newer there"
            )));
        };
        fetched = Some(install_runtime(&mut lines, &mut writer, source, artifact, &report, what, timeouts).await?);
    }


    // Native terminal support is optional. Stage a locked npm archive once, even on
    // targets using system Node. Older stage-0 programs omit the marker.
    if report.get("pty") == Some("missing") {
        let archive: &[u8] = match (report.get("os"), report.get("arch")) {
            (Some("Linux"), Some("x86_64" | "amd64")) => include_bytes!(concat!(env!("OUT_DIR"), "/linux-x64.tgz")),
            (Some("Linux"), Some("aarch64" | "arm64")) => include_bytes!(concat!(env!("OUT_DIR"), "/linux-arm64.tgz")),
            (Some("Darwin"), Some("x86_64")) => include_bytes!(concat!(env!("OUT_DIR"), "/darwin-x64.tgz")),
            (Some("Darwin"), Some("arm64")) => include_bytes!(concat!(env!("OUT_DIR"), "/darwin-arm64.tgz")),
            _ => &[],
        };
        if !archive.is_empty() {
            let header = format!("PUT pty {} {}\n", archive.len(), sha256_hex(archive));
            writer.write_all(header.as_bytes()).await.map_err(|e| io(e, "sending terminal runtime"))?;
            writer.write_all(archive).await.map_err(|e| io(e, "sending terminal runtime"))?;
            writer.flush().await.map_err(|e| io(e, "sending terminal runtime"))?;
            expect(&mut lines, "OK pty", what, "staging terminal runtime", timeouts.reply).await?;
        }
    }

    // 3. The daemon, in-band, only if this build is missing.
    let mut uploaded = false;
    if !report.daemons().contains(&bundle.build.as_str()) {
        let header = format!("PUT daemon {} {} {}\n", bundle.build, bundle.bytes.len(), bundle.sha256);
        writer.write_all(header.as_bytes()).await.map_err(|e| io(e, "sending the daemon"))?;
        writer.write_all(&bundle.bytes).await.map_err(|e| io(e, "sending the daemon"))?;
        writer.flush().await.map_err(|e| io(e, "sending the daemon"))?;
        expect(&mut lines, "OK daemon", what, "installing the daemon", timeouts.reply).await?;
        uploaded = true;
    }

    // 4. Hand over, to the newest installed build: daemons only move forward.
    let ran = build_to_run(&report.daemons(), &bundle.build).to_owned();
    writer.write_all(format!("RUN node {ran}\n").as_bytes()).await.map_err(|e| io(e, "starting the daemon"))?;
    writer.flush().await.map_err(|e| io(e, "starting the daemon"))?;
    expect(&mut lines, "OK run", what, "starting the daemon", timeouts.reply).await?;

    let Lines { reader, buf } = lines;
    Ok(Bootstrapped { report, uploaded, ran, runtime: fetched, reader: std::io::Cursor::new(buf).chain(reader), writer })
}

/// How the runtime got onto the target on this connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeInstall {
    /// The target downloaded it itself (`GET runtime`).
    Downloaded,
    /// The host sent it over the stream (`PUT runtime`).
    Uploaded,
}

/// `GET runtime` first (when the target can download and the source allows it), then
/// `PUT runtime` from the host's verified copy.
async fn install_runtime<R, W>(
    lines: &mut Lines<R>,
    writer: &mut W,
    source: &RuntimeSource,
    artifact: &RuntimeArtifact,
    report: &Stage0Report,
    what: &str,
    timeouts: Stage0Timeouts,
) -> Result<RuntimeInstall, ConnectError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let io = |e: std::io::Error| ConnectError::Other(format!("{what}: sending the runtime: {e}"));
    let mut why = Vec::new();
    if source.target_download && report.get("fetch").is_some() {
        let line = format!("GET runtime {} {} {}\n", artifact.name, artifact.url, artifact.sha256);
        writer.write_all(line.as_bytes()).await.map_err(io)?;
        writer.flush().await.map_err(io)?;
        match expect(lines, "OK runtime", what, "downloading the runtime", timeouts.runtime).await {
            Ok(()) => return Ok(RuntimeInstall::Downloaded),
            Err(e) => why.push(e.to_string()),
        }
    } else if source.target_download {
        why.push(format!("{what}: has neither curl nor wget"));
    }
    if source.cache_dir.is_none() {
        return Err(ConnectError::NoRuntime(why.join("; ")));
    }
    let file = runtime::host_copy(source, artifact).await.map_err(|e| {
        why.push(e);
        ConnectError::NoRuntime(format!("{what}: could not install the runtime: {}", why.join("; ")))
    })?;
    let len = std::fs::metadata(&file).map_err(io)?.len();
    let header = format!("PUT runtime {} {len} {}\n", artifact.name, artifact.sha256);
    writer.write_all(header.as_bytes()).await.map_err(io)?;
    let mut f = std::fs::File::open(&file).map_err(io)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut sent = 0u64;
    while sent < len {
        let n = std::io::Read::read(&mut f, &mut buf).map_err(io)?;
        if n == 0 {
            return Err(ConnectError::Other(format!("{what}: the runtime archive {} shrank while it was sent", file.display())));
        }
        let n = n.min(usize::try_from(len - sent).unwrap_or(usize::MAX));
        writer.write_all(&buf[..n]).await.map_err(io)?;
        sent += n as u64;
    }
    writer.flush().await.map_err(io)?;
    expect(lines, "OK runtime", what, "installing the runtime", timeouts.runtime).await?;
    Ok(RuntimeInstall::Uploaded)
}

async fn expect<R: AsyncRead + Unpin>(lines: &mut Lines<R>, ok: &str, what: &str, step: &str, timeout: Duration) -> Result<(), ConnectError> {
    let line = tokio::time::timeout(timeout, lines.line(MAX_LINE))
        .await
        .map_err(|_| ConnectError::Other(format!("{what}: {step}: no answer within {timeout:?}")))?
        .map_err(|e| ConnectError::Other(format!("{what}: {step}: the target closed the stream ({e})")))?
        .ok_or_else(|| ConnectError::Other(format!("{what}: {step}: an over-long reply")))?;
    let line = String::from_utf8_lossy(&line);
    if line == ok {
        return Ok(());
    }
    match line.strip_prefix("ERR ") {
        Some(reason) => Err(ConnectError::Other(format!("{what}: {step}: {reason}"))),
        None => Err(ConnectError::Other(format!("{what}: {step}: unexpected reply {:?}", shown(line.as_bytes())))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_line_is_key_value_tokens_and_unknown_keys_are_kept() {
        let r = Stage0Report::parse("os=Linux arch=x86_64 libc=glibc runtime=node-22.1.0 daemon=a,b serving=none found=none later=1");
        assert_eq!(r.get("os"), Some("Linux"));
        assert_eq!(r.daemons(), vec!["a", "b"]);
        assert_eq!(r.get("serving"), None);
        assert_eq!(r.get("later"), Some("1"));
        assert!(Stage0Report::parse("daemon=none").daemons().is_empty());
    }

    #[test]
    fn a_bundle_build_carries_its_hash() {
        let b = DaemonBundle::new("0.1.0", b"hello\n".to_vec());
        assert_eq!(b.sha256, "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03");
        assert_eq!(b.build, "0.1.0-5891b5b522d5df08");
        assert_eq!(DaemonBundle::new("1 2/3", b"x".to_vec()).build.split('-').next(), Some("1_2_3"));
    }

    #[test]
    fn build_numbers_come_from_versions_and_install_folders() {
        assert_eq!(build_number("0.1.0+42"), Some(42));
        assert_eq!(build_number("0.1.0+42-5891b5b522d5df08"), Some(42));
        assert_eq!(build_number("0.1.0+dev"), None);
        assert_eq!(build_number("0.1.0+dev-5891b5b522d5df08"), None);
        assert_eq!(build_number("0.1.0+dev.ab12"), None);
        assert_eq!(build_number("0.1.0-5891b5b522d5df08"), None);
        assert_eq!(build_number("0.1.0+-x"), None);
    }

    #[test]
    fn the_newest_numbered_build_runs_and_a_development_bundle_runs_itself() {
        let installed = ["0.1.0+9-aaaa", "0.1.0+41-bbbb", "0.1.0+dev-cccc", "0.0.9-dddd"];
        // Numbers, not text: 41 is newer than 9, and newer than this host's 40.
        assert_eq!(build_to_run(&installed, "0.1.0+40-eeee"), "0.1.0+41-bbbb");
        assert_eq!(build_to_run(&installed, "0.1.0+42-eeee"), "0.1.0+42-eeee");
        // A tie runs this host's own.
        assert_eq!(build_to_run(&["0.1.0+42-ffff"], "0.1.0+42-eeee"), "0.1.0+42-eeee");
        // Development bundles: the old behaviour.
        assert_eq!(build_to_run(&installed, "0.1.0+dev-eeee"), "0.1.0+dev-eeee");
        assert_eq!(build_to_run(&installed, "0.1.0-eeee"), "0.1.0-eeee");
        assert_eq!(build_to_run(&[], "0.1.0+40-eeee"), "0.1.0+40-eeee");
    }
}
