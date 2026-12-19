//! Tailnet targets (docs/decisions/tailnet-transport.md): the hub resolves the target's stable
//! node id through its Tailscale (here a fake) on every attempt and dials `hirdd`'s listener
//! (here a fake on 127.0.0.1 in front of a fake daemon). An offline machine is shown offline,
//! and a machine that comes online is connected by the supervisor without a second connection.
//! The hub proves the target's secret from its secret store (docs/decisions/tailnet-hub-secret.md);
//! a target it has no secret for is never dialled.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_hub::TailnetDefaults;
use hird_hub::tailnet::{NodeStatus, Tailnet, ThisNode};
use hird_protocol::attach::{self, ConnectionStatus, TargetEntry, TargetTransport};
use hird_hub::tailnet_secrets::SecretStore;
use hird_transport::tailnet::TailnetSecret;
use hird_transport::{BoxFuture, ConnectCtx, Connector};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const NODE: &str = "nBox11CNTRL";
const HUB: &str = "nHub11CNTRL";

fn secret() -> TailnetSecret {
    TailnetSecret::from_bytes([5; 32])
}

/// One machine, `NODE`, at 127.0.0.1, online or not.
#[derive(Clone)]
struct OneMachine {
    online: Arc<Mutex<bool>>,
}

impl Tailnet for OneMachine {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("Tailscale is not installed on this host.".into()) })
    }

    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }

    fn node(&self, id: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
        let found = (id == NODE).then(|| NodeStatus { online: *self.online.lock().unwrap(), addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)] });
        Box::pin(async move { found.ok_or_else(|| "The machine is no longer on this tailnet.".to_owned()) })
    }

    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub".into() }) })
    }
}

/// A listener that runs the proof with [`secret`], answers `ok` without stage 0 (as a native
/// Windows machine does) and then bridges the connection to `daemon`. Returns its port and the
/// headers it read.
fn listener(daemon: FakeDaemon) -> (u16, Arc<Mutex<Vec<Value>>>) {
    let headers = Arc::new(Mutex::new(Vec::new()));
    let seen = headers.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let (daemon, seen) = (daemon.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut s = BufReader::new(s);
                    let mut line = String::new();
                    s.read_line(&mut line).await.unwrap();
                    let header = serde_json::from_str::<Value>(&line).unwrap();
                    seen.lock().unwrap().push(header.clone());
                    let (hub_nonce, nonce) = (header["nonce"].as_str().unwrap().to_owned(), "ab".repeat(32));
                    let challenge = json!({ "challenge": { "nonce": nonce, "proof": secret().listener_proof(HUB, NODE, &hub_nonce, &nonce) } });
                    s.get_mut().write_all(format!("{challenge}\n").as_bytes()).await.unwrap();
                    let mut line = String::new();
                    s.read_line(&mut line).await.unwrap();
                    let proof: Value = serde_json::from_str(&line).unwrap();
                    if !secret().verify_hub_proof(proof["proof"].as_str().unwrap(), HUB, NODE, &hub_nonce, &nonce) {
                        s.get_mut().write_all(b"{\"error\":{\"code\":\"badProof\",\"message\":\"bad\"}}\n").await.unwrap();
                        return;
                    }
                    s.get_mut().write_all(b"{\"ok\":true,\"os\":\"windows\",\"stage0\":false}\n").await.unwrap();
                    let stream = daemon.connect(&ConnectCtx::default()).await.unwrap();
                    let (mut r, mut w) = tokio::io::split(s);
                    let (mut dr, mut dw) = (stream.reader, stream.writer);
                    let _child = stream.child;
                    tokio::select! {
                        _ = tokio::io::copy(&mut r, &mut dw) => {}
                        _ = tokio::io::copy(&mut dr, &mut w) => {}
                    }
                });
            }
        });
    });
    (rx.recv().unwrap(), headers)
}

#[test]
fn a_tailnet_target_is_dialled_where_tailscale_says_and_waits_while_offline() {
    let home = Home::new();
    let daemon = FakeDaemon::new("box");
    let (port, headers) = listener(daemon.clone());
    let machine = OneMachine { online: Arc::new(Mutex::new(false)) };
    let mut config = home.config();
    config.tailnet = Arc::new(machine.clone());
    config.tailnet_targets = Some(Arc::new(TailnetDefaults { port, bundle: None, env: vec![("HIRD_HOME".into(), "/x".into())], runtime: None }));
    let hub = home.start_with(config);
    let c = hub.client();

    let added = c
        .call(attach::names::TARGETS_ADD, json!({
            "name": "box",
            "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" },
            "enabled": true
        }))
        .expect("the hub accepts a tailnet target");
    let entry: TargetEntry = serde_json::from_value(added["target"].clone()).unwrap();
    let TargetTransport::Tailnet(t) = &entry.transport else { panic!("{:?}", entry.transport) };
    assert_eq!((t.node.as_str(), t.host.as_str(), t.wsl.as_ref()), (NODE, "box.tail0.ts.net", None));

    // No secret yet: never dialled, and the user is told what to do.
    wait_until("the missing secret", || {
        c.targets().iter().any(|t| t.id == entry.id && t.state.detail.as_deref().is_some_and(|d| d.contains("use Use Tailscale or Add machine again")))
    });
    assert!(headers.lock().unwrap().is_empty());
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": entry.id, "enabled": false })).expect("disable");
    SecretStore::new(&home.paths().data_dir).put(NODE, &secret()).unwrap();
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": entry.id, "enabled": true })).expect("enable");

    // Offline on the tailnet: shown so, and never dialled.
    wait_until("the offline state", || {
        c.targets().iter().any(|t| t.id == entry.id && t.state.status == ConnectionStatus::Offline && t.state.detail.as_deref().is_some_and(|d| d.contains("box.tail0.ts.net is offline on the tailnet")))
    });
    assert!(headers.lock().unwrap().is_empty());

    // Online: the supervisor's next attempt connects, over one connection.
    *machine.online.lock().unwrap() = true;
    c.wait_status(&entry.id, ConnectionStatus::Connected);
    assert_eq!(daemon.connects(), 1);
    let header = headers.lock().unwrap()[0].clone();
    assert_eq!(header["target"], "host");
    assert_eq!(header["env"]["HIRD_HOME"], "/x");

    // `hub/targets/update` takes a tailnet transport too: the distro on the same machine.
    let updated = c
        .call(attach::names::TARGETS_UPDATE, json!({
            "id": entry.id,
            "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net", "wsl": { "distro": "Ubuntu" } }
        }))
        .expect("update");
    assert_eq!(updated["target"]["transport"]["wsl"]["distro"], "Ubuntu");
    wait_until("the reconnection for the distro", || headers.lock().unwrap().len() == 2);
    assert_eq!(headers.lock().unwrap()[1]["target"], json!({ "wsl": { "distro": "Ubuntu", "user": null } }));
    c.wait_status(&entry.id, ConnectionStatus::Connected);

    // Windows behind a distro's node (`windows: {}`): the header says `"windows"`, and the same
    // secret (the node's) is proved. Both `wsl` and `windows` at once is refused, by add and update.
    let both = json!({ "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net", "wsl": { "distro": "Ubuntu" }, "windows": {} });
    let e = c.call(attach::names::TARGETS_UPDATE, json!({ "id": entry.id, "transport": both })).unwrap_err();
    assert!(e.message.contains("not both"), "{e:?}");
    let e = c.call(attach::names::TARGETS_ADD, json!({ "name": "both", "transport": both, "enabled": false })).unwrap_err();
    assert!(e.message.contains("not both"), "{e:?}");
    assert!(!c.targets().iter().any(|t| t.name.as_str() == "both"), "nothing was added");
    let updated = c
        .call(attach::names::TARGETS_UPDATE, json!({
            "id": entry.id,
            "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net", "windows": {} }
        }))
        .expect("update to Windows behind the node");
    assert_eq!(updated["target"]["transport"]["windows"], json!({}));
    assert!(updated["target"]["transport"].get("wsl").is_none());
    wait_until("the reconnection for Windows", || headers.lock().unwrap().len() == 3);
    assert_eq!(headers.lock().unwrap()[2]["target"], json!("windows"));
    c.wait_status(&entry.id, ConnectionStatus::Connected);

    // Removing the target forgets its secret: it is not carried by a move or reused.
    assert!(SecretStore::new(&home.paths().data_dir).get(NODE).unwrap().is_some());
    c.call(attach::names::TARGETS_REMOVE, json!({ "id": entry.id })).expect("remove");
    assert!(SecretStore::new(&home.paths().data_dir).get(NODE).unwrap().is_none(), "the secret is gone");

    hub.shutdown();
    // The secret is in the secret store only: no other file of the hub holds it.
    let hex = secret().to_hex();
    let store = SecretStore::new(&home.paths().data_dir);
    let mut stack = vec![home.dir.path().to_owned()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path != store.path() && let Ok(bytes) = std::fs::read(&path) {
                assert!(!bytes.windows(hex.len()).any(|w| w == hex.as_bytes()), "{} holds the secret", path.display());
            }
        }
    }
}
