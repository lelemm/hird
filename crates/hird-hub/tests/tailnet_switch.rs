//! `hub/tailnet/*` (docs/02-architecture.md#tailnet): **Use Tailscale** on a connected SSH
//! target, and **Remove** of a tailnet target, against a fake `hirdd` (which answers
//! `tailnet/enroll` and `tailnet/release` as each test sets) and a fake Tailscale. The SSH
//! targets here connect through the test's connector factory (the hub has no SSH defaults), so
//! HIRD's key, when the settings record one, cannot be revoked: the switch says to remove its
//! line by hand.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_hub::TailnetDefaults;
use hird_hub::tailnet::{NodeStatus, OwnNode, OwnNodes, Tailnet, ThisNode};
use hird_protocol::attach::{self, ConnectionStatus, TargetEntry, TargetTransport};
use hird_protocol::methods::names;
use hird_protocol::Capability;
use hird_hub::tailnet_secrets::SecretStore;
use hird_transport::tailnet::TailnetSecret;
use hird_transport::{BoxFuture, ConnectCtx, Connector};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const NODE: &str = "nBox11CNTRL";
const HUB: &str = "nHub22CNTRL";

/// A tailnet where this hub is `HUB` and the machine `NODE` is online at 127.0.0.1. Unless
/// `box_elsewhere`, `NODE` (`box.tail0.ts.net`, 100.64.0.2) is a machine of the hub's own login.
#[derive(Clone, Copy, Default)]
struct Fake {
    box_elsewhere: bool,
}

impl Tailnet for Fake {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn node(&self, id: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
        let found = (id == NODE).then(|| NodeStatus { online: true, addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)] });
        Box::pin(async move { found.ok_or_else(|| "The machine is no longer on this tailnet.".to_owned()) })
    }
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub.tail0.ts.net".into() }) })
    }
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        let node = |node: &str, name: &str, ip: u8| OwnNode {
            node: node.into(),
            name: name.into(),
            dns_name: Some(format!("{name}.tail0.ts.net")),
            addresses: vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, ip))],
            os: "linux".into(),
            online: true,
        };
        let mut nodes = vec![node(HUB, "hub", 1)];
        if !self.box_elsewhere {
            nodes.push(node(NODE, "box", 2));
        }
        Box::pin(async move { Ok(OwnNodes { login: "me@example.com".into(), nodes }) })
    }
}

/// The secrets the hub keeps for `NODE`, read from its secret store as a listener's `hubs.json`
/// would hold them after enrolment.
fn stored_secrets(data: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(data.join("tailnet").join("secrets.json")) else { return Vec::new() };
    let v: Value = serde_json::from_str(&text).unwrap();
    v["machines"].as_object().unwrap().get(NODE).map(|e| e["secret"].as_str().unwrap().to_owned()).into_iter().collect()
}

/// `hirdd`'s listener in front of `daemon`: it proves the secret the hub keeps for `NODE`
/// (`noSecret` without one), checks the hub's proof, and answers without stage 0. Counts
/// connections that got through.
fn listener(daemon: FakeDaemon, data: std::path::PathBuf) -> (u16, Arc<Mutex<u32>>) {
    let count = Arc::new(Mutex::new(0));
    let seen = count.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let (daemon, seen, data) = (daemon.clone(), seen.clone(), data.clone());
                tokio::spawn(async move {
                    let mut s = BufReader::new(s);
                    let mut line = String::new();
                    s.read_line(&mut line).await.unwrap();
                    let header: Value = serde_json::from_str(&line).unwrap();
                    let Some(secret) = stored_secrets(&data).first().and_then(|h| TailnetSecret::from_hex(h)) else {
                        s.get_mut().write_all(b"{\"error\":{\"code\":\"noSecret\",\"message\":\"none\"}}\n").await.unwrap();
                        return;
                    };
                    let (hub_nonce, nonce) = (header["nonce"].as_str().unwrap().to_owned(), "ab".repeat(32));
                    let challenge = json!({ "challenge": { "nonce": nonce, "proof": secret.listener_proof(HUB, NODE, &hub_nonce, &nonce) } });
                    s.get_mut().write_all(format!("{challenge}\n").as_bytes()).await.unwrap();
                    let mut line = String::new();
                    if s.read_line(&mut line).await.is_err() || line.is_empty() {
                        return;
                    }
                    let proof: Value = serde_json::from_str(&line).unwrap();
                    if !secret.verify_hub_proof(proof["proof"].as_str().unwrap_or_default(), HUB, NODE, &hub_nonce, &nonce) {
                        s.get_mut().write_all(b"{\"error\":{\"code\":\"badProof\",\"message\":\"bad\"}}\n").await.unwrap();
                        return;
                    }
                    *seen.lock().unwrap() += 1;
                    s.get_mut().write_all(b"{\"ok\":true,\"os\":\"linux\",\"stage0\":false}\n").await.unwrap();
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
    (rx.recv().unwrap(), count)
}

struct Rig {
    home: Home,
    daemon: FakeDaemon,
    dialled: Arc<Mutex<u32>>,
    tailnet: Fake,
}

impl Rig {
    fn new(name: &str) -> Self {
        let home = Home::new();
        let daemon = FakeDaemon::new(name);
        daemon.set_features(vec![Capability::TailnetEnroll]);
        home.fakes.add(&daemon);
        let (_, dialled) = (0, Arc::new(Mutex::new(0)));
        Self { home, daemon, dialled, tailnet: Fake::default() }
    }

    fn start(&mut self) -> support::RunningHub {
        let (port, dialled) = listener(self.daemon.clone(), self.home.paths().data_dir);
        self.dialled = dialled;
        let mut config = self.home.config();
        config.tailnet = Arc::new(self.tailnet);
        config.tailnet_targets = Some(Arc::new(TailnetDefaults { port, bundle: None, env: Vec::new(), runtime: None }));
        self.home.start_with(config)
    }

    /// Writes settings before the hub starts: `targets`, and an SSH record of HIRD's key.
    fn seed(&self, targets: &Value, ssh: &Value) {
        let file = self.home.paths().settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&json!({ "targets": targets, "ssh": ssh })).unwrap()).unwrap();
    }
}

fn entry(v: &Value) -> TargetEntry {
    serde_json::from_value(v.clone()).unwrap()
}

fn enrolled(listening: bool) -> Value {
    json!({
        "node": NODE, "host": "box.tail0.ts.net.", "listening": listening,
        "needs": [{ "kind": "linger", "message": "It stops when you log out.", "command": "sudo loginctl enable-linger tester" }]
    })
}

fn progress_steps(c: &support::Client) -> Vec<String> {
    c.drain()
        .into_iter()
        .filter_map(|m| match m {
            hird_protocol::rpc::Message::Notification { method, params } if method == attach::names::TAILNET_PROGRESS => {
                params["step"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn use_tailscale_switches_the_same_target_and_shows_needs() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    let hub = rig.start();
    let c = hub.client();
    let added = c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.lan", "user": "dev" }, "enabled": true })).unwrap();
    let before = entry(&added["target"]);
    c.wait_status(&before.id, ConnectionStatus::Connected);
    assert!(c.targets()[0].state.daemon.as_ref().unwrap().tailnet_enroll, "the window is told it can offer Use Tailscale");
    assert_eq!(rig.daemon.connects(), 1);

    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-switch-1", "id": before.id })).expect("switched");
    assert_eq!(r["switched"], true);
    assert_eq!(r["connected"], true, "it answered over Tailscale before the switch did");
    assert_eq!(r["key"], json!({ "kind": "none" }), "HIRD had installed no key");
    assert_eq!(r["needs"][0]["kind"], "linger", "needs are passed on as warnings");
    let after = entry(&r["target"]);
    assert_eq!(after.id, before.id, "the same target: threads and view state stay");
    let TargetTransport::Tailnet(t) = &after.transport else { panic!("{:?}", after.transport) };
    assert_eq!((t.node.as_str(), t.host.as_str(), t.wsl.is_none()), (NODE, "box.tail0.ts.net", true));

    // The enroll carried the operation id and this hub's own node.
    let calls = rig.daemon.family_calls();
    let (method, params) = calls.iter().find(|(m, _)| m == names::TAILNET_ENROLL).expect("enroll was sent");
    assert_eq!(method, names::TAILNET_ENROLL);
    assert_eq!(params["opId"], "op-switch-1");
    assert_eq!((params["hub"]["node"].clone(), params["hub"]["name"].clone()), (json!(HUB), json!("hub.tail0.ts.net")));
    // A fresh secret was sent, and kept under the same target id, for the machine's node.
    let sent = params["hub"]["secret"].as_str().expect("the enroll carries the secret").to_owned();
    assert!(sent.len() == 64 && sent.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{sent}");
    let store = SecretStore::new(&rig.home.paths().data_dir);
    assert_eq!(store.get(NODE).unwrap().map(|s| s.to_hex()), Some(sent.clone()));

    // Now over Tailscale: one new connection, through the listener.
    wait_until("the tailnet connection", || *rig.dialled.lock().unwrap() == 1 && rig.daemon.connects() == 2);
    c.wait_status(&before.id, ConnectionStatus::Connected);
    let steps = progress_steps(&c);
    for step in ["enroll", "check", "verify"] {
        assert!(steps.contains(&step.to_owned()), "{step}: {steps:?}");
    }
    assert!(!rig.home.paths().data_dir.join("tailnet").join("ops.json").exists(), "a finished operation leaves no record");

    // The same operation id is not run twice at once, and an SSH-only action refuses a
    // tailnet target.
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-switch-2", "id": before.id })).unwrap_err();
    assert!(e.message.contains("SSH"), "{e:?}");
    hub.shutdown();
    // Nowhere else on the hub: not settings, cache, journals or logs.
    let mut stack = vec![rig.home.dir.path().to_owned()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path != store.path() && let Ok(bytes) = std::fs::read(&path) {
                assert!(!bytes.windows(sent.len()).any(|w| w == sent.as_bytes()), "{} holds the secret", path.display());
            }
        }
    }
}

#[test]
fn a_machine_not_listening_changes_nothing() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(false)));
    let hub = rig.start();
    let c = hub.client();
    let t = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.lan" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&t.id, ConnectionStatus::Connected);
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": t.id })).unwrap();
    assert_eq!(r["switched"], false);
    assert!(r.get("key").is_none());
    assert_eq!(r["needs"][0]["message"], "It stops when you log out.", "the reason is shown");
    let now = c.targets().into_iter().find(|x| x.id == t.id).unwrap();
    assert!(matches!(now.transport, TargetTransport::Ssh(_)));
    assert_eq!(now.state.status, ConnectionStatus::Connected, "the SSH connection was not touched");
    assert_eq!(rig.daemon.connects(), 1);
    assert_eq!(*rig.dialled.lock().unwrap(), 0);
    assert!(stored_secrets(&rig.home.paths().data_dir).is_empty(), "no switch: no secret kept");
    hub.shutdown();
}

#[test]
fn an_enroll_the_machine_refuses_changes_nothing_and_says_why() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Err(hird_protocol::rpc::ErrorObject::new(hird_protocol::rpc::ErrorCode::InternalError, "systemctl --user failed")));
    let hub = rig.start();
    let c = hub.client();
    let t = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.lan" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&t.id, ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": t.id })).unwrap_err();
    assert!(e.message.contains("systemctl --user failed"), "{e:?}");
    assert!(matches!(c.targets()[0].transport, TargetTransport::Ssh(_)));
    assert!(stored_secrets(&rig.home.paths().data_dir).is_empty(), "a refused enrol keeps no secret");

    // Without the feature, or while not connected, it is not even tried.
    let off = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "nowhere", "transport": { "kind": "ssh", "host": "nowhere.lan" }, "enabled": false })).unwrap()["target"]);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-2", "id": off.id })).unwrap_err();
    assert!(e.message.contains("not connected"), "{e:?}");
    assert_eq!(rig.daemon.family_calls().len(), 1, "one enroll in all");
    hub.shutdown();
}

#[test]
fn hirds_key_is_shown_to_remove_by_hand_when_it_cannot_be_revoked_and_kept_while_shared() {
    let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ hird:test-host:abc123";
    let mut rig = Rig::new("box");
    let second = FakeDaemon::new("box-again");
    second.set_features(vec![Capability::TailnetEnroll]);
    rig.home.fakes.add(&second);
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    second.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    second.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": true })));
    rig.seed(
        &json!([
            { "id": "t-box", "name": "box", "transport": { "kind": "ssh", "host": "box.lan", "user": "dev" }, "enabled": true },
            { "id": "t-again", "name": "box-again", "transport": { "kind": "ssh", "host": "box.lan", "user": "dev" }, "enabled": true }
        ]),
        &json!([{ "host": "box.lan", "port": 22, "user": "dev", "record": { "kind": "installedByHird", "line": line, "comment": "hird:test-host:abc123", "atMs": 1 } }]),
    );
    let hub = rig.start();
    let c = hub.client();
    let (box_id, again_id) = (hird_protocol::TargetId::new("t-box"), hird_protocol::TargetId::new("t-again"));
    c.wait_status(&box_id, ConnectionStatus::Connected);
    c.wait_status(&again_id, ConnectionStatus::Connected);

    // Another target still reaches the server with HIRD's key: it is kept.
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": box_id })).unwrap();
    assert_eq!(r["key"]["kind"], "kept", "{r}");
    assert!(r["key"]["reason"].as_str().unwrap().contains("box-again"));

    // A second target of the same machine cannot use Tailscale too (one user per machine).
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1b", "id": again_id })).unwrap_err();
    assert!(e.message.contains("one user per machine"), "{e:?}");
    wait_until("the undo on box-again", || second.family_calls().iter().any(|(m, p)| m == names::TAILNET_RELEASE && p["opId"] == "op-1b-undo"));
    c.call(attach::names::TARGETS_REMOVE, json!({ "id": box_id })).unwrap();
    c.wait_status(&again_id, ConnectionStatus::Connected);

    // The last one: Revoke cannot run in this hub (no SSH), so the line is shown.
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-2", "id": again_id })).unwrap();
    assert_eq!(r["switched"], true);
    assert_eq!(r["key"]["kind"], "removeByHand", "{r}");
    assert_eq!(r["key"]["line"], line, "the complete line");
    let records = c.call(hird_hub::protocol::names::SSH_RECORDS, json!({})).unwrap();
    assert_eq!(records["records"][0]["record"]["kind"], "installedByHird", "the record stays until the line is gone");
    hub.shutdown();
}

#[test]
fn removing_a_tailnet_target_releases_it_and_keeps_its_threads_view_state() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": true })));
    let hub = rig.start();
    let c = hub.client();
    let t = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": false })).unwrap()["target"]);
    let store = SecretStore::new(&rig.home.paths().data_dir);
    store.put(NODE, &TailnetSecret::from_bytes([4; 32])).unwrap();
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": t.id, "enabled": true })).unwrap();
    c.wait_status(&t.id, ConnectionStatus::Connected);
    c.call(hird_hub::protocol::names::VIEW_SET, json!({ "target": t.id, "threadId": "th-1", "pinned": true, "settled": true })).unwrap();

    let r = c.call(attach::names::TAILNET_REMOVE, json!({ "opId": "op-rm", "id": t.id })).expect("removed");
    assert_eq!(r["released"], json!({ "remaining": [], "uninstalled": true }));
    assert!(r.get("note").is_none());
    let (_, params) = rig.daemon.family_calls().into_iter().find(|(m, _)| m == names::TAILNET_RELEASE).expect("release was sent");
    assert_eq!(params, json!({ "opId": "op-rm", "node": HUB }));
    assert!(c.targets().iter().all(|x| x.id != t.id), "forgotten");
    assert_eq!(store.get(NODE).unwrap(), None, "its secret is deleted with it");

    // Defect 4: the thread's settled and pinned state is kept under the target id.
    let views = c.call(hird_hub::protocol::names::VIEW_GET, json!({})).unwrap();
    let kept = views["views"].as_array().unwrap().iter().find(|v| v["target"] == json!(t.id) && v["threadId"] == "th-1").cloned();
    let kept = kept.unwrap_or_else(|| panic!("view state kept: {views}"));
    assert_eq!((kept["pinned"].clone(), kept["settled"].clone()), (json!(true), json!(true)));
    hub.shutdown();
}

#[test]
fn removing_a_tailnet_target_that_is_not_connected_says_the_machine_still_lists_this_hub() {
    let mut rig = Rig::new("box");
    let hub = rig.start();
    let c = hub.client();
    let t = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": false })).unwrap()["target"]);
    let store = SecretStore::new(&rig.home.paths().data_dir);
    store.put(NODE, &TailnetSecret::from_bytes([6; 32])).unwrap();
    let r = c.call(attach::names::TAILNET_REMOVE, json!({ "opId": "op-rm", "id": t.id })).expect("removed");
    assert_eq!(store.get(NODE).unwrap(), None, "removed without telling the machine: the secret still goes");
    assert!(r.get("released").is_none());
    assert!(r["note"].as_str().unwrap().contains("still lists this hub"), "{r}");
    assert!(c.targets().is_empty());
    assert!(rig.daemon.family_calls().is_empty(), "nothing was sent");

    // An SSH target is removed with hub/targets/remove, not here.
    let s = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "s", "transport": { "kind": "ssh", "host": "s.lan" }, "enabled": false })).unwrap()["target"]);
    assert!(c.call(attach::names::TAILNET_REMOVE, json!({ "opId": "op-2", "id": s.id })).is_err());
    hub.shutdown();
}

#[test]
fn machines_lists_this_hubs_node_and_leaves_out_machines_already_targets() {
    struct Listed;
    impl Tailnet for Listed {
        fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
            Box::pin(async { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub".into() }) })
        }
        fn machines(&self) -> BoxFuture<'static, Result<Vec<hird_hub::tailnet::TailnetPeer>, String>> {
            let peer = |name: &str, node: &str, ip: u8| hird_hub::tailnet::TailnetPeer {
                name: name.into(), dns_name: Some(format!("{name}.tail0.ts.net")), addresses: vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, ip))],
                os: "linux".into(), tailscale_ssh: false, node: node.into(),
            };
            Box::pin(async move { Ok(vec![peer("box", NODE, 2), peer("spare", "nSpare", 3)]) })
        }
    }
    let home = Home::new();
    let mut config = home.config();
    config.tailnet = Arc::new(Listed);
    let hub = home.start_with(config);
    let c = hub.client();
    c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": false })).unwrap();
    let r: attach::HubTailnetMachinesResult = serde_json::from_value(c.call(attach::names::TAILNET_MACHINES, json!({})).unwrap()).unwrap();
    assert_eq!(r.hub.unwrap().node, HUB);
    let names: Vec<_> = r.tailnet.machines.iter().map(|m| (m.name.as_str(), m.node.as_str())).collect();
    assert_eq!(names, vec![("spare", "nSpare")], "box is already a target");
    hub.shutdown();
}

/// The machine keeps one `hubs.json` entry, and the hub one secret, per machine
/// (tailnet-hub-secret): its host and a WSL distro on it share them. Removing one while the other
/// stays keeps the secret and tells the machine nothing. The entry lives on the host side, so the
/// last target being a WSL distro is never asked to release: the hub forgets it and says the
/// machine still lists this hub.
#[test]
fn targets_of_one_machine_share_its_secret_and_only_the_host_side_releases() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": false })));
    let hub = rig.start();
    let c = hub.client();
    let store = SecretStore::new(&rig.home.paths().data_dir);
    store.put(NODE, &TailnetSecret::from_bytes([8; 32])).unwrap();
    let host = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": true })).unwrap()["target"]);
    let distro = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box-ubuntu", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net", "wsl": { "distro": "Ubuntu" } }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&host.id, ConnectionStatus::Connected);
    c.wait_status(&distro.id, ConnectionStatus::Connected);

    let r = c.call(attach::names::TAILNET_REMOVE, json!({ "opId": "op-rm-1", "id": host.id })).expect("removed");
    assert!(r.get("released").is_none());
    assert!(r["note"].as_str().unwrap().contains("box-ubuntu is on the same machine"), "{r}");
    assert!(store.get(NODE).unwrap().is_some(), "the distro still proves the machine's secret");

    // The last target is the distro, connected and able to release: it is still not asked.
    let r = c.call(attach::names::TAILNET_REMOVE, json!({ "opId": "op-rm-2", "id": distro.id })).expect("removed");
    assert!(r.get("released").is_none(), "{r}");
    assert!(r["note"].as_str().unwrap().contains("the machine still lists this hub"), "{r}");
    assert!(rig.daemon.family_calls().iter().all(|(m, _)| m != names::TAILNET_RELEASE), "no release over WSL");
    assert_eq!(store.get(NODE).unwrap(), None, "the last target of the machine takes the secret with it");
    hub.shutdown();
}

/// One user per machine over Tailscale (tailnet-hub-secret): a machine with a host tailnet target
/// takes no second one. By name, before enrolling; by node, after it, undoing the enrolment. A
/// WSL target of the machine does not count.
#[test]
fn a_second_users_target_of_a_machine_cannot_use_tailscale() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    rig.daemon.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": true })));
    let hub = rig.start();
    let c = hub.client();
    let a = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "alice", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": false })).unwrap()["target"]);

    // By name: nothing is sent.
    let by_name = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.tail0.ts.net.", "user": "bob" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&by_name.id, ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": by_name.id })).unwrap_err();
    assert!(e.message.contains("already a Tailscale target as alice") && e.message.contains("one user per machine"), "{e:?}");
    assert!(rig.daemon.family_calls().is_empty(), "refused before enrolling");
    c.call(attach::names::TARGETS_REMOVE, json!({ "id": by_name.id })).unwrap();

    // By node (the SSH host is another name of the machine): refused, and undone on the machine.
    let by_node = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.lan", "user": "carol" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&by_node.id, ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-2", "id": by_node.id })).unwrap_err();
    assert!(e.message.contains("already a Tailscale target as alice") && e.message.contains("Nothing was switched"), "{e:?}");
    wait_until("the undo", || rig.daemon.family_calls().iter().any(|(m, p)| m == names::TAILNET_RELEASE && p["opId"] == "op-2-undo" && p["node"] == HUB));
    let now = c.targets().into_iter().find(|x| x.id == by_node.id).unwrap();
    assert!(matches!(now.transport, TargetTransport::Ssh(_)), "still SSH");
    assert!(stored_secrets(&rig.home.paths().data_dir).is_empty(), "no secret kept for the refused switch");

    // A WSL target of the machine does not count: with alice gone, the switch goes through.
    c.call(attach::names::TARGETS_REMOVE, json!({ "id": a.id })).unwrap();
    c.call(attach::names::TARGETS_ADD, json!({ "name": "alice-ubuntu", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net", "wsl": { "distro": "Ubuntu" } }, "enabled": false })).unwrap();
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-3", "id": by_node.id })).expect("switched");
    assert_eq!(r["switched"], true, "{r}");
    hub.shutdown();
}

/// The machine must be on the hub's own Tailscale login: its listener admits only that login, so a
/// machine signed in elsewhere could never be reached. The enrolment is undone over the same
/// connection and nothing is switched.
#[test]
fn a_machine_on_another_tailscale_login_is_not_switched() {
    let mut rig = Rig::new("box");
    rig.tailnet = Fake { box_elsewhere: true };
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    rig.daemon.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": true })));
    let hub = rig.start();
    let c = hub.client();
    let t = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "box.lan" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&t.id, ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": t.id })).unwrap_err();
    assert!(e.message.contains("not signed in to Tailscale as me@example.com") && e.message.contains("Nothing was switched"), "{e:?}");
    wait_until("the undo", || rig.daemon.family_calls().iter().any(|(m, p)| m == names::TAILNET_RELEASE && p["opId"] == "op-1-undo" && p["node"] == HUB));
    assert!(matches!(c.targets()[0].transport, TargetTransport::Ssh(_)), "still SSH");
    assert!(stored_secrets(&rig.home.paths().data_dir).is_empty(), "no secret kept");
    assert_eq!(*rig.dialled.lock().unwrap(), 0);
    hub.shutdown();
}

/// One user per machine, by node before anything is sent: the SSH host is an address of a
/// machine of the login that already has a host Tailscale target.
#[test]
fn a_second_user_of_a_tailnet_machine_named_by_its_address_is_refused_before_enrolling() {
    let mut rig = Rig::new("box");
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    let hub = rig.start();
    let c = hub.client();
    c.call(attach::names::TARGETS_ADD, json!({ "name": "alice", "transport": { "kind": "tailnet", "node": NODE, "host": "box.tail0.ts.net" }, "enabled": false })).unwrap();
    let bob = entry(&c.call(attach::names::TARGETS_ADD, json!({ "name": "box", "transport": { "kind": "ssh", "host": "100.64.0.2", "user": "bob" }, "enabled": true })).unwrap()["target"]);
    c.wait_status(&bob.id, ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": bob.id })).unwrap_err();
    assert!(e.message.contains("box.tail0.ts.net is already a Tailscale target as alice"), "{e:?}");
    assert!(rig.daemon.family_calls().is_empty(), "nothing was sent");
    hub.shutdown();
}

/// With `sshKeyRemove`, HIRD's key goes only once the target answers over Tailscale, and over
/// that connection: no SSH session beside it.
#[test]
fn hirds_key_is_removed_over_tailscale_once_the_target_answers_there() {
    let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ hird:test-host:abc123";
    let mut rig = Rig::new("box");
    rig.daemon.set_features(vec![Capability::TailnetEnroll, Capability::SshKeyRemove]);
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    rig.daemon.set_family_answer(names::SSH_KEY_REMOVE, Ok(json!({ "removed": true })));
    rig.seed(
        &json!([{ "id": "t-box", "name": "box", "transport": { "kind": "ssh", "host": "box.lan", "user": "dev" }, "enabled": true }]),
        &json!([{ "host": "box.lan", "port": 22, "user": "dev", "record": { "kind": "installedByHird", "line": line, "comment": "hird:test-host:abc123", "atMs": 1 } }]),
    );
    let hub = rig.start();
    let c = hub.client();
    let id = hird_protocol::TargetId::new("t-box");
    c.wait_status(&id, ConnectionStatus::Connected);
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": id })).expect("switched");
    assert_eq!((r["switched"].clone(), r["connected"].clone()), (json!(true), json!(true)), "{r}");
    assert_eq!(r["key"]["kind"], "revoked", "{r}");
    let (_, params) = rig.daemon.family_calls().into_iter().find(|(m, _)| m == names::SSH_KEY_REMOVE).expect("sshKey/remove was sent");
    assert_eq!(params, json!({ "opId": "op-1-key", "key": "AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ", "id": "abc123" }));
    assert_eq!(*rig.dialled.lock().unwrap(), 1, "sent over the Tailscale connection");
    let records = c.call(hird_hub::protocol::names::SSH_RECORDS, json!({})).unwrap();
    assert_eq!(records["records"][0]["record"]["kind"], "revoked", "{records}");
    let steps = progress_steps(&c);
    assert!(steps.contains(&"key".to_owned()) && !steps.contains(&"revoke".to_owned()), "{steps:?}");
    hub.shutdown();
}

/// An operation cut short by the hub's stop is shown as interrupted on the next start, with what
/// may have happened, until dismissed; nothing of it is sent again.
#[test]
fn an_operation_the_hubs_stop_cut_short_is_shown_until_dismissed() {
    let mut rig = Rig::new("box");
    let ops = rig.home.paths().data_dir.join("tailnet").join("ops.json");
    std::fs::create_dir_all(ops.parent().unwrap()).unwrap();
    std::fs::write(&ops, serde_json::to_vec(&json!({ "running": { "op-9": { "kind": "switch", "target": "t-box", "name": "box", "step": "enroll", "atMs": 5 } } })).unwrap()).unwrap();
    let hub = rig.start();
    let c = hub.client();
    let r: attach::HubTailnetMachinesResult = serde_json::from_value(c.call(attach::names::TAILNET_MACHINES, json!({})).unwrap()).unwrap();
    assert_eq!(r.interrupted.len(), 1, "{r:?}");
    assert_eq!(r.interrupted[0].op_id.as_str(), "op-9");
    assert!(r.interrupted[0].text.contains("box may serve this hub over Tailscale now"), "{}", r.interrupted[0].text);
    c.call(attach::names::TAILNET_DISMISS, json!({ "opId": "op-9" })).unwrap();
    let r: attach::HubTailnetMachinesResult = serde_json::from_value(c.call(attach::names::TAILNET_MACHINES, json!({})).unwrap()).unwrap();
    assert!(r.interrupted.is_empty());
    assert!(rig.daemon.family_calls().is_empty(), "nothing was sent again");
    hub.shutdown();
}

/// HIRD's key kept on a switched server (its removal failed) is revoked later over the tailnet
/// target's connection, never in an SSH session beside it; with the target disconnected, Revoke
/// is refused.
#[test]
fn a_kept_key_is_revoked_over_the_tailnet_connection_never_over_ssh_beside_it() {
    let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ hird:test-host:abc123";
    let mut rig = Rig::new("box");
    rig.daemon.set_features(vec![Capability::TailnetEnroll, Capability::SshKeyRemove]);
    rig.daemon.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(true)));
    rig.daemon.set_family_answer(names::SSH_KEY_REMOVE, Err(hird_protocol::rpc::ErrorObject::new(hird_protocol::rpc::ErrorCode::InternalError, "read-only file system")));
    rig.seed(
        &json!([{ "id": "t-box", "name": "box", "transport": { "kind": "ssh", "host": "box.lan", "user": "dev" }, "enabled": true }]),
        &json!([{ "host": "box.lan", "port": 22, "user": "dev", "record": { "kind": "installedByHird", "line": line, "comment": "hird:test-host:abc123", "atMs": 1 } }]),
    );
    let hub = rig.start();
    let c = hub.client();
    let id = hird_protocol::TargetId::new("t-box");
    c.wait_status(&id, ConnectionStatus::Connected);
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "op-1", "id": id })).expect("switched");
    assert_eq!(r["key"]["kind"], "removeByHand", "{r}");
    let records = c.call(hird_hub::protocol::names::SSH_RECORDS, json!({})).unwrap();
    assert_eq!(records["records"][0]["record"]["kind"], "installedByHird");
    assert_eq!(records["records"][0]["record"]["tailnet"], "t-box", "the kept key names its tailnet target");

    // Revoke goes over the tailnet connection.
    rig.daemon.set_family_answer(names::SSH_KEY_REMOVE, Ok(json!({ "removed": true })));
    let r = c.call(hird_hub::protocol::names::SSH_REVOKE, json!({ "host": "box.lan", "port": 22, "user": "dev" })).expect("revoked");
    assert_eq!(r["removed"], true);
    let sent: Vec<_> = rig.daemon.family_calls().into_iter().filter(|(m, _)| m == names::SSH_KEY_REMOVE).collect();
    assert_eq!(sent.len(), 2, "the switch's attempt and the Revoke's");
    let records = c.call(hird_hub::protocol::names::SSH_RECORDS, json!({})).unwrap();
    assert_eq!(records["records"][0]["record"]["kind"], "revoked", "{records}");

    // Kept again and the target off: Revoke is refused instead of signing in over SSH.
    let rec = json!([{ "host": "box.lan", "port": 22, "user": "dev", "record": { "kind": "installedByHird", "line": line, "comment": "hird:test-host:abc123", "atMs": 1, "tailnet": "t-box" } }]);
    hub.shutdown();
    let file = rig.home.paths().settings_file();
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    settings["ssh"] = rec;
    settings["targets"][0]["enabled"] = json!(false);
    std::fs::write(&file, serde_json::to_vec(&settings).unwrap()).unwrap();
    let hub = rig.start();
    let c = hub.client();
    let e = c.call(hird_hub::protocol::names::SSH_REVOKE, json!({ "host": "box.lan", "port": 22, "user": "dev" })).unwrap_err();
    assert!(e.message.contains("reached over Tailscale now") && e.message.contains("not by signing in over SSH"), "{e:?}");
    hub.shutdown();
}
