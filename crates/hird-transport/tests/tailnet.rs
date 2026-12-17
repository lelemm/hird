//! The tailnet connector against a fake `hirdd` listener on 127.0.0.1: the header it sends,
//! each answer the listener can give, an answer that never comes or is too long, and, on Unix
//! with a Node.js 22+, stage 0 run exactly as the listener runs it (`sh -c 'eval "$(dd …)"'
//! hird-stage0 'K=V'…`, no shell in between) with the stream after the hand-over checked byte
//! for byte.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hird_transport::bootstrap::{DaemonBundle, STAGE0};
use hird_transport::tailnet::{MAX_LINE, TAILNET_PORT};
use hird_transport::{BoxFuture, ConnectCtx, ConnectError, Connector, NodeResolver, TailnetConfig, TailnetConnector, TailnetTarget};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ECHO_DAEMON: &[u8] = b"if (process.argv[2] !== 'connect') process.exit(3);\nprocess.stdin.pipe(process.stdout);\n";

struct Fixed(Result<Vec<IpAddr>, String>);

impl NodeResolver for Fixed {
    fn addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        let out = self.0.clone();
        Box::pin(async move { out })
    }
}

fn config(port: u16, target: TailnetTarget, addresses: Vec<IpAddr>) -> TailnetConfig {
    let mut c = TailnetConfig::new("box.example.ts.net", target, Arc::new(Fixed(Ok(addresses))), Some(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec())));
    c.port = port;
    c
}

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// A listener that reads the header, keeps it, and lets `answer` handle the connection.
async fn listener<F, Fut>(answer: F) -> (u16, Arc<Mutex<Option<Value>>>)
where
    F: FnOnce(BufReader<TcpStream>, Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(None));
    let keep = seen.clone();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut s = BufReader::new(s);
        let mut line = String::new();
        s.read_line(&mut line).await.unwrap();
        assert!(line.ends_with('\n') && line.len() <= MAX_LINE, "one line of at most 16 KiB");
        let header: Value = serde_json::from_str(&line).unwrap();
        *keep.lock().unwrap() = Some(header.clone());
        answer(s, header).await;
    });
    (port, seen)
}

async fn refused_with(reply: Value) -> ConnectError {
    let (port, _) = listener(move |mut s, _| async move {
        let mut line = serde_json::to_vec(&reply).unwrap();
        line.push(b'\n');
        s.get_mut().write_all(&line).await.unwrap();
    })
    .await;
    TailnetConnector::new(config(port, TailnetTarget::Host, vec![LOOPBACK])).connect(&ConnectCtx::default()).await.unwrap_err()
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
    let header = seen.lock().unwrap().clone().unwrap();
    assert_eq!(header, json!({ "target": { "wsl": { "distro": "Ubuntu", "user": null } }, "env": { "HIRD_HOME": "/h" }, "stage0Bytes": STAGE0.len() }));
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
    let header = seen.lock().unwrap().clone().unwrap();
    assert_eq!(header["target"], "host");
    assert_eq!(header["env"]["HIRD_HOME"], home.display().to_string());
    assert!(home.join("daemon").join(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec()).build).join("hirdd.mjs").is_file(), "installed in-band");
    drop(stream);
    let _ = std::fs::remove_dir_all(&home);
}

/// Against a real `hirdd listen` on another machine of the tailnet, run on demand:
/// `HIRD_E2E_TAILNET_ADDR=<its Tailscale IP> HIRD_E2E_TAILNET_HOME=<a scratch HIRD_HOME there>
/// [HIRD_E2E_TAILNET_NODE=<node.js there>] cargo test -p hird-transport --test tailnet -- --ignored`.
/// The listener must list this machine's node in `<scratch home>/hubs.json`. Stage 0 installs the
/// echo daemon into the scratch home only, and the stream after the hand-over must echo back.
#[tokio::test(flavor = "current_thread")]
#[ignore = "needs a real hirdd listener on another tailnet machine"]
async fn end_to_end_against_a_real_listener() {
    let addr: IpAddr = std::env::var("HIRD_E2E_TAILNET_ADDR").expect("HIRD_E2E_TAILNET_ADDR").parse().unwrap();
    let home = std::env::var("HIRD_E2E_TAILNET_HOME").expect("HIRD_E2E_TAILNET_HOME");
    let mut c = TailnetConfig::new("e2e", TailnetTarget::Host, Arc::new(Fixed(Ok(vec![addr]))), Some(DaemonBundle::new("0.0.9", ECHO_DAEMON.to_vec())));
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
