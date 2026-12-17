//! Tailnet targets (docs/decisions/tailnet-transport.md): the hub resolves the target's stable
//! node id through its Tailscale (here a fake) on every attempt and dials `hirdd`'s listener
//! (here a fake on 127.0.0.1 in front of a fake daemon). An offline machine is shown offline,
//! and a machine that comes online is connected by the supervisor without a second connection.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_hub::TailnetDefaults;
use hird_hub::tailnet::{NodeStatus, Tailnet, ThisNode};
use hird_protocol::attach::{self, ConnectionStatus, TargetEntry, TargetTransport};
use hird_transport::{BoxFuture, ConnectCtx, Connector};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const NODE: &str = "nBox11CNTRL";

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
}

/// A listener that answers `ok` without stage 0 (as a native Windows machine does) and then
/// bridges the connection to `daemon`. Returns its port and the headers it read.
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
                    seen.lock().unwrap().push(serde_json::from_str::<Value>(&line).unwrap());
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

    hub.shutdown();
}
