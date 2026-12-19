//! The tailnet connector against a fake `hirdd` listener on 127.0.0.1: the header it sends,
//! each answer the listener can give, an answer that never comes or is too long, and, on Unix
//! with a Node.js 22+, stage 0 run exactly as the listener runs it (`sh -c 'eval "$(dd …)"'
//! hird-stage0 'K=V'…`, no shell in between) with the stream after the hand-over checked byte
//! for byte. Every fake listener runs the proof of docs/decisions/tailnet-hub-secret.md first.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hird_transport::bootstrap::{DaemonBundle, STAGE0};
use hird_transport::tailnet::{IMPOSTOR, MAX_LINE, NO_SECRET, TAILNET_PORT, TailnetSecret};
use hird_transport::{BoxFuture, ConnectCtx, ConnectError, Connector, NodeResolver, TailnetConfig, TailnetConnector, TailnetTarget};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ECHO_DAEMON: &[u8] = b"if (process.argv[2] !== 'connect') process.exit(3);\nprocess.stdin.pipe(process.stdout);\n";

/// The hub's and the target's stable node ids.
const HUB: &str = "nHub11CNTRL";
const NODE: &str = "nBox11CNTRL";

fn secret() -> TailnetSecret {
    TailnetSecret::from_bytes([42; 32])
}

struct Fixed(Result<Vec<IpAddr>, String>);

impl NodeResolver for Fixed {
    fn addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        let out = self.0.clone();
        Box::pin(async move { out })
    }

    fn hub_node(&self) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Ok(HUB.to_owned()) })
    }
}

fn config(port: u16, target: TailnetTarget, addresses: Vec<IpAddr>) -> TailnetConfig {
    let mut c = TailnetConfig::new("box.example.ts.net", target, NODE, Some(secret()), Arc::new(Fixed(Ok(addresses))), Some(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec())));
    c.port = port;
    c
}

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

async fn write_json(s: &mut BufReader<TcpStream>, v: &Value) {
    let mut line = serde_json::to_vec(v).unwrap();
    line.push(b'\n');
    s.get_mut().write_all(&line).await.unwrap();
}

/// How the fake listener runs the proof.
#[derive(Clone)]
struct Prover {
    /// The secret it holds.
    secret: TailnetSecret,
    /// Its own node id (`T`).
    node: &'static str,
    /// `N_l`.
    nonce: String,
    /// A fixed listener proof to send instead of its own (a replay).
    replay: Option<String>,
}

impl Default for Prover {
    fn default() -> Self {
        Self { secret: secret(), node: NODE, nonce: "cd".repeat(32), replay: None }
    }
}

/// What the fake listener saw of one connection.
#[derive(Clone, Debug, Default)]
struct Seen {
    header: Option<Value>,
    /// Whatever line the hub sent after the challenge (its proof).
    proof: Option<String>,
    /// Whether that proof checked out.
    proof_ok: bool,
}

/// A listener that reads the header, runs the proof as `prover` says, and hands a connection
/// whose proof checked out to `answer`. A wrong hub proof gets `badProof`, as `hirdd listen`
/// answers.
async fn proving_listener<F, Fut>(prover: Prover, answer: F) -> (u16, Arc<Mutex<Seen>>)
where
    F: FnOnce(BufReader<TcpStream>, Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let keep = seen.clone();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut s = BufReader::new(s);
        let mut line = String::new();
        s.read_line(&mut line).await.unwrap();
        assert!(line.ends_with('\n') && line.len() <= MAX_LINE, "one line of at most 16 KiB");
        let header: Value = serde_json::from_str(&line).unwrap();
        keep.lock().unwrap().header = Some(header.clone());
        let hub_nonce = header["nonce"].as_str().unwrap().to_owned();
        let proof = prover.replay.clone().unwrap_or_else(|| prover.secret.listener_proof(HUB, prover.node, &hub_nonce, &prover.nonce));
        write_json(&mut s, &json!({ "challenge": { "nonce": prover.nonce, "proof": proof } })).await;
        let mut line = String::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), s.read_line(&mut line)).await;
        if line.is_empty() {
            return;
        }
        let proof: Value = serde_json::from_str(&line).unwrap_or_default();
        let ok = prover.secret.verify_hub_proof(proof["proof"].as_str().unwrap_or_default(), HUB, prover.node, &hub_nonce, &prover.nonce);
        {
            let mut seen = keep.lock().unwrap();
            seen.proof = Some(line);
            seen.proof_ok = ok;
        }
        if !ok {
            write_json(&mut s, &json!({ "error": { "code": "badProof", "message": "The hub's proof is wrong." } })).await;
            return;
        }
        answer(s, header).await;
    });
    (port, seen)
}

/// [`proving_listener`] with the right secret.
async fn listener<F, Fut>(answer: F) -> (u16, Arc<Mutex<Seen>>)
where
    F: FnOnce(BufReader<TcpStream>, Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    proving_listener(Prover::default(), answer).await
}

async fn refused_with(reply: Value) -> ConnectError {
    let (port, _) = listener(move |mut s, _| async move { write_json(&mut s, &reply).await }).await;
    TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err()
}

/// A listener that refuses at once, before any challenge (as for `notOwner` or `noSecret`).
async fn refused_before_the_challenge(reply: Value) -> ConnectError {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut s = BufReader::new(s);
        let mut line = String::new();
        s.read_line(&mut line).await.unwrap();
        write_json(&mut s, &reply).await;
    });
    TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err()
}

#[tokio::test(flavor = "current_thread")]
async fn the_proof_runs_both_ways_before_the_stream() {
    let (port, seen) = listener(|mut s, _| async move {
        s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\n").await.unwrap();
        let mut sink = Vec::new();
        let _ = s.read_to_end(&mut sink).await;
    })
    .await;
    TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.expect("connected");
    let seen = seen.lock().unwrap().clone();
    let nonce = seen.header.unwrap()["nonce"].as_str().unwrap().to_owned();
    assert_eq!(nonce.len(), 64, "32 random bytes, hex");
    assert!(nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(seen.proof_ok, "the hub proved it holds the secret: {:?}", seen.proof);
    let proof: Value = serde_json::from_str(&seen.proof.unwrap()).unwrap();
    assert_eq!(proof.as_object().unwrap().len(), 1, "the proof line carries the proof only, never the secret");
    assert!(!proof.to_string().contains(&secret().to_hex()));
}

#[tokio::test(flavor = "current_thread")]
async fn each_connection_has_its_own_nonce() {
    let mut nonces = Vec::new();
    for _ in 0..2 {
        let (port, seen) = listener(|mut s, _| async move { s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\n").await.unwrap() }).await;
        let _ = TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await;
        nonces.push(seen.lock().unwrap().header.clone().unwrap()["nonce"].clone());
    }
    assert_ne!(nonces[0], nonces[1]);
}

/// An impostor on the target: another secret, or none, or a proof replayed from another
/// connection, or one made for another machine. The hub says so and sends nothing more.
#[tokio::test(flavor = "current_thread")]
async fn a_listener_that_cannot_prove_itself_gets_nothing_more() {
    let replayed = secret().listener_proof(HUB, NODE, &"ee".repeat(32), &"cd".repeat(32));
    let cases = [
        ("another secret", Prover { secret: TailnetSecret::from_bytes([1; 32]), ..Prover::default() }),
        ("a replayed proof", Prover { replay: Some(replayed), ..Prover::default() }),
        ("another machine's proof", Prover { node: "nOther11CNTRL", ..Prover::default() }),
        ("no proof at all", Prover { replay: Some(String::new()), ..Prover::default() }),
    ];
    for (case, prover) in cases {
        let (port, seen) = proving_listener(prover, |_, _| async { panic!("never reached") }).await;
        let e = TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err();
        assert!(e.to_string().contains(IMPOSTOR), "{case}: {e}");
        // The listener's read ends when the hub closes; it must have read nothing.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = seen.lock().unwrap().clone();
        assert!(seen.proof.is_none(), "{case}: the hub sent {:?}", seen.proof);
    }
}

/// The listener holds another secret than the hub (the hub's own check fails first, above);
/// its `badProof` tells the user what to do.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_proof_says_what_to_do() {
    let e = refused_with(json!({ "error": { "code": "badProof", "message": "The hub's proof is wrong." } })).await;
    assert!(e.to_string().contains("did not accept this hub's proof") && e.to_string().contains("Use Tailscale"), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_target_without_a_secret_is_not_dialled() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    let mut c = config(port, TailnetTarget::Host, vec![LOOPBACK]);
    c.secret = None;
    let e = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains(NO_SECRET), "{e}");
    let mut c = config(port, TailnetTarget::Host, vec![LOOPBACK]);
    c.node = String::new();
    let e = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains(NO_SECRET), "{e}");
    let accepted = tokio::time::timeout(Duration::from_millis(100), l.accept()).await;
    assert!(accepted.is_err(), "nothing was dialled");
}

#[tokio::test(flavor = "current_thread")]
async fn a_listener_entry_without_a_secret_says_what_to_do() {
    let e = refused_before_the_challenge(json!({ "error": { "code": "noSecret", "message": "This hub has no secret here." } })).await;
    assert!(e.to_string().contains("no secret for this hub") && e.to_string().contains("Use Tailscale or Add machine again"), "{e}");
    let e = refused_before_the_challenge(json!({ "error": { "code": "notOwner", "message": "This machine belongs to another hub.", "hubs": ["office-pc"] } })).await;
    assert!(e.to_string().contains("office-pc"), "{e}");
    // A listener from before the secret answers `ok` at once: not a challenge.
    let e = refused_before_the_challenge(json!({ "ok": true, "os": "linux", "stage0": true })).await;
    assert!(e.to_string().contains("neither a challenge nor an error"), "{e}");
}

#[test]
fn the_port_is_the_decided_one() {
    assert_eq!(TAILNET_PORT, 47_381);
}

#[tokio::test(flavor = "current_thread")]
async fn without_stage0_the_stream_is_the_protocol_at_once() {
    let (port, seen) = listener(|mut s, _| async move {
        // The answer and the first protocol bytes arrive together: none may be lost.
        s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\nfirst").await.unwrap();
        let mut buf = [0u8; 4096];
        loop {
            let n = s.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            s.get_mut().write_all(&buf[..n]).await.unwrap();
        }
    })
    .await;
    let mut c = config(port, TailnetTarget::Wsl { distro: "Ubuntu".into(), user: None }, vec![LOOPBACK]);
    c.env = vec![("HIRD_HOME".into(), "/h".into()), ("OTHER".into(), "x".into())];
    let mut stream = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.expect("connected");
    let mut first = [0u8; 5];
    stream.reader.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"first");
    let payload: Vec<u8> = (0..=255u8).cycle().take(50_000).collect();
    let mut back = vec![0u8; payload.len()];
    let writer = async {
        stream.writer.write_all(&payload).await.unwrap();
        stream.writer.flush().await.unwrap();
    };
    let ((), read) = tokio::join!(writer, stream.reader.read_exact(&mut back));
    read.unwrap();
    assert_eq!(back, payload, "binary-clean");
    let mut header = seen.lock().unwrap().header.clone().unwrap();
    assert!(header.as_object_mut().unwrap().remove("nonce").is_some());
    assert_eq!(header, json!({ "target": { "wsl": { "distro": "Ubuntu", "user": null } }, "env": { "HIRD_HOME": "/h" }, "stage0Bytes": STAGE0.len() }));
}

/// Windows behind a distro's node: the header says `"windows"`, the distro's listener answers
/// `"stage0":false` (it runs `hird.exe local-daemon` through interop), and the connection is the
/// Windows `hirdd`'s protocol stream at once. A distro that cannot reach Windows says why.
#[tokio::test(flavor = "current_thread")]
async fn windows_behind_a_distro_node_is_the_protocol_at_once() {
    let (port, seen) = listener(|mut s, _| async move {
        s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\nwin").await.unwrap();
        let mut buf = [0u8; 64];
        let n = s.read(&mut buf).await.unwrap();
        s.get_mut().write_all(&buf[..n]).await.unwrap();
    })
    .await;
    let c = config(port, TailnetTarget::Windows, vec![LOOPBACK]);
    assert_eq!(c.label(), "Windows through box.example.ts.net over Tailscale");
    let mut stream = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.expect("connected");
    let mut first = [0u8; 3];
    stream.reader.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"win");
    stream.writer.write_all(b"ping").await.unwrap();
    stream.writer.flush().await.unwrap();
    let mut back = [0u8; 4];
    stream.reader.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping", "no stage 0 was sent: the first bytes are the hub's own");
    let seen = seen.lock().unwrap().clone();
    assert!(seen.proof_ok, "the distro node's secret was proved");
    assert_eq!(seen.header.unwrap()["target"], json!("windows"));

    let (port, _) = listener(|mut s, _| async move {
        write_json(&mut s, &json!({ "error": { "code": "unavailable", "message": "HIRD is not installed on Windows on this PC." } })).await;
    })
    .await;
    let e = TailnetConnector::new(config(port, TailnetTarget::Windows, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains("HIRD is not installed on Windows on this PC."), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn each_refusal_carries_the_listeners_sentence() {
    let e = refused_with(json!({ "error": { "code": "notOwner", "message": "This machine belongs to another hub.", "hubs": ["office-pc"] } })).await;
    assert!(matches!(e, ConnectError::Other(_)));
    let text = e.to_string();
    assert!(text.contains("This machine belongs to another hub.") && text.contains("office-pc") && text.contains("box.example.ts.net"), "{text}");

    let e = refused_with(json!({ "error": { "code": "notSetUp", "message": "HIRD is not set up for this user." } })).await;
    assert!(matches!(e, ConnectError::NotInstalled(_)), "{e:?}");
    assert!(e.to_string().contains("HIRD is not set up for this user."));

    let e = refused_with(json!({ "error": { "code": "badRequest", "message": "No WSL distro named Ubuntu." } })).await;
    assert!(e.to_string().contains("No WSL distro named Ubuntu."), "{e}");

    let e = refused_with(json!({ "error": { "code": "unavailable", "message": "hirdd is shutting down." } })).await;
    assert!(e.to_string().contains("hirdd is shutting down."), "{e}");

    let e = refused_with(json!({ "ok": true, "os": "linux" })).await;
    assert!(e.to_string().contains("stage 0"), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn an_answer_that_never_comes_meets_the_deadline() {
    // Holds the connection open, silent, until the test's runtime ends.
    let (port, _) = listener(|s, _| async move {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        drop(s);
    })
    .await;
    let mut c = config(port, TailnetTarget::Host, vec![LOOPBACK]);
    c.reply_timeout = Duration::from_millis(200);
    let e = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains("no answer within"), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn an_oversized_answer_is_refused() {
    let (port, _) = listener(|mut s, _| async move {
        let _ = s.get_mut().write_all(&vec![b'x'; MAX_LINE + 4096]).await;
        let mut sink = Vec::new();
        let _ = s.read_to_end(&mut sink).await;
    })
    .await;
    let e = TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains("longer than"), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_connection_closed_without_an_answer_says_so() {
    let (port, _) = listener(|s, _| async move { drop(s) }).await;
    let e = TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains("without answering"), "{e}");
}

#[tokio::test(flavor = "current_thread")]
async fn an_offline_machine_is_not_dialled() {
    let mut c = config(1, TailnetTarget::Host, vec![]);
    c.resolver = Arc::new(Fixed(Err("box is offline on the tailnet".into())));
    let e = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.unwrap_err();
    assert_eq!(e.to_string(), "box is offline on the tailnet");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn each_address_is_tried_in_turn() {
    let (port, _) = listener(|mut s, _| async move {
        s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\n").await.unwrap();
        let mut sink = Vec::new();
        let _ = s.read_to_end(&mut sink).await;
    })
    .await;
    // Nothing listens on 127.0.0.2 (the listener is bound to 127.0.0.1 only).
    let c = config(port, TailnetTarget::Host, vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), LOOPBACK]);
    TailnetConnector::new(c).connect(&ConnectCtx::default()).await.expect("the second address answers");
}

#[tokio::test(flavor = "current_thread")]
async fn no_address_reachable_names_each_failure() {
    // A port that was free a moment ago: nothing listens there now.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port();
    let e = TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err();
    assert!(e.to_string().contains(&SocketAddr::new(LOOPBACK, port).to_string()), "{e}");
}

/// The listener's side of stage 0: after `ok`, the argv of the contract, with the
/// connection as its standard input and output.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn with_stage0_the_hub_installs_and_hands_over_as_over_ssh() {
    use std::process::Stdio;
    if !std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("node").is_file())) {
        return eprintln!("skipped: needs Node.js 22+ on PATH for stage 0");
    }
    let home = std::env::temp_dir().join(format!("hird-tailnet-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let (port, seen) = listener(|mut s, header| async move {
        assert!(s.buffer().is_empty(), "the hub sends nothing before the answer");
        s.get_mut().write_all(b"{\"ok\":true,\"os\":\"linux\",\"stage0\":true}\n").await.unwrap();
        let std_stream = s.into_inner().into_std().unwrap();
        std_stream.set_nonblocking(false).unwrap();
        let input = std_stream.try_clone().unwrap();
        let count = header["stage0Bytes"].as_u64().unwrap();
        let mut argv = vec!["-c".to_owned(), format!("eval \"$(dd bs=1 count={count} 2>/dev/null)\""), "hird-stage0".to_owned()];
        for (k, v) in header["env"].as_object().unwrap() {
            argv.push(format!("{k}={}", v.as_str().unwrap()));
        }
        let mut child = tokio::process::Command::new("sh")
            .args(&argv)
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(input)))
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(std_stream)))
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let _ = child.wait().await;
    })
    .await;
    let mut c = config(port, TailnetTarget::Host, vec![LOOPBACK]);
    c.env.push(("HIRD_HOME".into(), home.display().to_string()));
    let mut stream = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.expect("stage 0 completes");
    let payload: Vec<u8> = (0..=255u8).cycle().take(100_000).collect();
    let mut back = vec![0u8; payload.len()];
    let writer = async {
        stream.writer.write_all(&payload).await.unwrap();
        stream.writer.flush().await.unwrap();
    };
    let reader = tokio::time::timeout(Duration::from_secs(30), stream.reader.read_exact(&mut back));
    let ((), read) = tokio::join!(writer, reader);
    read.expect("echo in time").unwrap();
    assert_eq!(back, payload, "the stream after OK run is binary-clean");
    let header = seen.lock().unwrap().header.clone().unwrap();
    assert_eq!(header["target"], "host");
    assert_eq!(header["env"]["HIRD_HOME"], home.display().to_string());
    assert!(home.join("daemon").join(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec()).build).join("hirdd.mjs").is_file(), "installed in-band");
    drop(stream);
    let _ = std::fs::remove_dir_all(&home);
}

struct E2e {
    addr: IpAddr,
    hub: String,
}

impl NodeResolver for E2e {
    fn addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        let addr = self.addr;
        Box::pin(async move { Ok(vec![addr]) })
    }

    fn hub_node(&self) -> BoxFuture<'static, Result<String, String>> {
        let hub = self.hub.clone();
        Box::pin(async move { Ok(hub) })
    }
}

/// Against a real `hirdd listen` on another machine of the tailnet, run on demand:
/// `HIRD_E2E_TAILNET_ADDR=<its Tailscale IP> HIRD_E2E_TAILNET_HOME=<a scratch HIRD_HOME there>
/// HIRD_E2E_TAILNET_SECRET=<64 hex> HIRD_E2E_TAILNET_HUB=<this machine's Self.ID>
/// HIRD_E2E_TAILNET_TARGET=<that machine's Self.ID> [HIRD_E2E_TAILNET_NODE=<node.js there>]
/// cargo test -p hird-transport --test tailnet -- --ignored`.
/// The listener's `hubs.json` (in its own `HIRD_HOME`) must list this machine's node with the
/// same secret. Stage 0 installs the echo daemon into the scratch home only, and the stream after
/// the hand-over must echo back.
#[tokio::test(flavor = "current_thread")]
#[ignore = "needs a real hirdd listener on another tailnet machine"]
async fn end_to_end_against_a_real_listener() {
    let addr: IpAddr = std::env::var("HIRD_E2E_TAILNET_ADDR").expect("HIRD_E2E_TAILNET_ADDR").parse().unwrap();
    let home = std::env::var("HIRD_E2E_TAILNET_HOME").expect("HIRD_E2E_TAILNET_HOME");
    let secret = TailnetSecret::from_hex(&std::env::var("HIRD_E2E_TAILNET_SECRET").expect("HIRD_E2E_TAILNET_SECRET")).expect("64 hex digits");
    let hub = std::env::var("HIRD_E2E_TAILNET_HUB").expect("HIRD_E2E_TAILNET_HUB");
    let target = std::env::var("HIRD_E2E_TAILNET_TARGET").expect("HIRD_E2E_TAILNET_TARGET");
    let resolver = Arc::new(E2e { addr, hub });
    let mut c = TailnetConfig::new("e2e", TailnetTarget::Host, target, Some(secret), resolver, Some(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec())));
    c.env.push(("HIRD_HOME".into(), home));
    if let Ok(node) = std::env::var("HIRD_E2E_TAILNET_NODE") {
        c.env.push(("HIRD_NODE".into(), node));
    }
    let mut stream = TailnetConnector::new(c).connect(&ConnectCtx::default()).await.expect("connects and runs stage 0");
    let payload: Vec<u8> = (0..=255u8).cycle().take(100_000).collect();
    let mut back = vec![0u8; payload.len()];
    let writer = async {
        stream.writer.write_all(&payload).await.unwrap();
        stream.writer.flush().await.unwrap();
    };
    let reader = tokio::time::timeout(Duration::from_secs(60), stream.reader.read_exact(&mut back));
    let ((), read) = tokio::join!(writer, reader);
    read.expect("echo in time").unwrap();
    assert_eq!(back, payload, "binary-clean across machines");
}
