//! `hub/tailnet/migrate` (docs/design/ssh-to-tailnet-wizard.md, Step 4 and 5): **Move to
//! Tailscale** against fake `hirdd`s (which answer `tailnet/probe`, `tailnet/enroll`,
//! `tailnet/release` and `sshKey/remove` as each test sets), one fake listener per machine, each
//! on its own loopback address, and a fake Tailscale. Also **Back to SSH**
//! (`hub/tailnet/revert`), **Forget SSH route**, and the reroute of a WSL distro through its PC.

mod support;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_hub::TailnetDefaults;
use hird_hub::tailnet::{NodeStatus, OwnNode, OwnNodes, Tailnet, ThisNode};
use hird_hub::tailnet_secrets::SecretStore;
use hird_protocol::attach::{
    self, ConnectionStatus, HubTailnetMigration, HubTailnetMigrationGetResult, HubTailnetMoveState, HubTailnetRunState, TargetTransport,
};
use hird_protocol::methods::names;
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{Capability, TargetId};
use hird_transport::tailnet::TailnetSecret;
use hird_transport::{BoxFuture, ConnectCtx, Connector};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const HUB: &str = "nHub22CNTRL";
const LINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBV0dJ hird:test-host:abc123";

/// A machine of the hub's Tailscale login.
#[derive(Clone)]
struct Machine {
    node: &'static str,
    name: &'static str,
    os: &'static str,
    ip: Ipv4Addr,
}

const ALPHA: Machine = Machine { node: "nAlpha1CNTRL", name: "alpha", os: "linux", ip: Ipv4Addr::new(127, 0, 0, 2) };
const BETA: Machine = Machine { node: "nBeta22CNTRL", name: "beta", os: "linux", ip: Ipv4Addr::new(127, 0, 0, 3) };
const GAMMA: Machine = Machine { node: "nGamma3CNTRL", name: "gamma", os: "linux", ip: Ipv4Addr::new(127, 0, 0, 4) };
const PC: Machine = Machine { node: "nPc4444CNTRL", name: "pc", os: "windows", ip: Ipv4Addr::new(127, 0, 0, 5) };

#[derive(Clone)]
struct Fake {
    machines: Vec<Machine>,
}

impl Tailnet for Fake {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn node(&self, id: &str) -> BoxFuture<'static, Result<NodeStatus, String>> {
        let found = self.machines.iter().find(|m| m.node == id).map(|m| NodeStatus { online: true, addresses: vec![IpAddr::V4(m.ip)] });
        Box::pin(async move { found.ok_or_else(|| "The machine is no longer on this tailnet.".to_owned()) })
    }
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub.tail0.ts.net".into() }) })
    }
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        let mut nodes = vec![OwnNode {
            node: HUB.into(),
            name: "hub".into(),
            dns_name: Some("hub.tail0.ts.net".into()),
            addresses: vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))],
            os: "linux".into(),
            online: true,
        }];
        nodes.extend(self.machines.iter().map(|m| OwnNode {
            node: m.node.into(),
            name: m.name.into(),
            dns_name: Some(format!("{}.tail0.ts.net", m.name)),
            addresses: vec![IpAddr::V4(m.ip)],
            os: m.os.into(),
            online: true,
        }));
        Box::pin(async move { Ok(OwnNodes { login: "me@example.com".into(), nodes }) })
    }
}

fn stored_secret(data: &std::path::Path, node: &str) -> Option<TailnetSecret> {
    SecretStore::new(data).get(node).ok().flatten()
}

/// `hirdd`'s listener on `m`'s address: proves the secret the hub keeps for `m`'s node, checks
/// the hub's proof, and bridges to `host` (or to `behind` for a header naming a distro, or
/// `"windows"` on a distro's own node).
fn listener(m: &Machine, port: u16, host: FakeDaemon, wsl: Option<FakeDaemon>, data: std::path::PathBuf, headers: Arc<Mutex<Vec<Value>>>) -> (u16, Arc<Mutex<u32>>) {
    let count = Arc::new(Mutex::new(0));
    let seen = count.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let (node, ip) = (m.node, m.ip);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind((ip, port)).await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let (host, wsl, seen, data, headers) = (host.clone(), wsl.clone(), seen.clone(), data.clone(), headers.clone());
                tokio::spawn(async move {
                    let mut s = BufReader::new(s);
                    let mut line = String::new();
                    s.read_line(&mut line).await.unwrap();
                    let header: Value = serde_json::from_str(&line).unwrap();
                    headers.lock().unwrap().push(header["target"].clone());
                    let Some(secret) = stored_secret(&data, node) else {
                        s.get_mut().write_all(b"{\"error\":{\"code\":\"noSecret\",\"message\":\"none\"}}\n").await.unwrap();
                        return;
                    };
                    let (hub_nonce, nonce) = (header["nonce"].as_str().unwrap().to_owned(), "ab".repeat(32));
                    let challenge = json!({ "challenge": { "nonce": nonce, "proof": secret.listener_proof(HUB, node, &hub_nonce, &nonce) } });
                    s.get_mut().write_all(format!("{challenge}\n").as_bytes()).await.unwrap();
                    let mut line = String::new();
                    if s.read_line(&mut line).await.is_err() || line.is_empty() {
                        return;
                    }
                    let proof: Value = serde_json::from_str(&line).unwrap();
                    if !secret.verify_hub_proof(proof["proof"].as_str().unwrap_or_default(), HUB, node, &hub_nonce, &nonce) {
                        s.get_mut().write_all(b"{\"error\":{\"code\":\"badProof\",\"message\":\"bad\"}}\n").await.unwrap();
                        return;
                    }
                    let behind = header["target"].get("wsl").is_some() || header["target"] == "windows";
                    let daemon = if behind { wsl.expect("a target behind this machine") } else { host };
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

fn probe(m: &Machine) -> Value {
    json!({
        "os": m.os, "hostname": m.name, "user": "dev",
        "tailscale": { "state": "running", "node": m.node, "host": format!("{}.tail0.ts.net", m.name), "login": "me@example.com", "userId": "7", "tagged": false },
        "service": { "kind": if m.os == "windows" { "windows" } else { "systemd" }, "linger": "on" },
        "port": { "state": "free" },
        "listening": false,
        "hubs": []
    })
}

fn enrolled(m: &Machine) -> Value {
    json!({ "node": m.node, "host": format!("{}.tail0.ts.net.", m.name), "listening": true, "needs": [] })
}

struct Rig {
    home: Home,
    daemons: Vec<(Machine, FakeDaemon, Option<FakeDaemon>)>,
    dialled: HashMap<&'static str, Arc<Mutex<u32>>>,
    /// The header targets each listener read.
    headers: Arc<Mutex<Vec<Value>>>,
}

impl Rig {
    /// One fake `hirdd` per machine, named after it, ready to be checked and enrolled.
    fn new(machines: &[Machine]) -> Self {
        let home = Home::new();
        let daemons = machines
            .iter()
            .map(|m| {
                let d = FakeDaemon::new(m.name);
                d.set_features(vec![Capability::TailnetEnroll, Capability::TailnetProbe, Capability::SshKeyRemove]);
                d.set_family_answer(names::TAILNET_PROBE, Ok(probe(m)));
                d.set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(m)));
                d.set_family_answer(names::SSH_KEY_REMOVE, Ok(json!({ "removed": true })));
                d.set_family_answer(names::TAILNET_RELEASE, Ok(json!({ "remaining": [], "uninstalled": true })));
                home.fakes.add(&d);
                (m.clone(), d, None)
            })
            .collect();
        Self { home, daemons, dialled: HashMap::new(), headers: Arc::default() }
    }

    fn daemon(&self, name: &str) -> FakeDaemon {
        self.daemons.iter().find(|(m, _, _)| m.name == name).map(|(_, d, _)| d.clone()).unwrap()
    }

    fn start(&mut self) -> support::RunningHub {
        let data = self.home.paths().data_dir;
        let mut port = 0;
        for (m, d, wsl) in &self.daemons {
            let (p, dialled) = listener(m, port, d.clone(), wsl.clone(), data.clone(), self.headers.clone());
            port = p;
            self.dialled.insert(m.name, dialled);
        }
        let mut config = self.home.config();
        config.tailnet = Arc::new(Fake { machines: self.daemons.iter().map(|(m, _, _)| m.clone()).collect() });
        config.tailnet_targets = Some(Arc::new(TailnetDefaults { port, bundle: None, env: Vec::new(), runtime: None }));
        self.home.start_with(config)
    }

    /// Settings before the hub starts: one SSH target per machine (`t-<name>`), and HIRD's key
    /// on `keyed`.
    fn seed(&self, extra: &[Value], keyed: Option<&str>) {
        let mut targets: Vec<Value> = self
            .daemons
            .iter()
            .map(|(m, _, _)| json!({ "id": format!("t-{}", m.name), "name": m.name, "transport": { "kind": "ssh", "host": format!("{}.lan", m.name), "user": "dev" }, "enabled": true }))
            .collect();
        targets.extend(extra.iter().cloned());
        let ssh: Vec<Value> = keyed
            .map(|k| json!({ "host": format!("{k}.lan"), "port": 22, "user": "dev", "record": { "kind": "installedByHird", "line": LINE, "comment": "hird:test-host:abc123", "atMs": 1 } }))
            .into_iter()
            .collect();
        let file = self.home.paths().settings_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&json!({ "targets": targets, "ssh": ssh })).unwrap()).unwrap();
    }

    fn enrolls(&self, name: &str) -> Vec<Value> {
        self.daemon(name).family_calls().into_iter().filter(|(m, _)| m == names::TAILNET_ENROLL).map(|(_, p)| p).collect()
    }
}

fn id(name: &str) -> TargetId {
    TargetId::new(format!("t-{name}"))
}

fn run(c: &support::Client) -> Option<HubTailnetMigration> {
    serde_json::from_value::<HubTailnetMigrationGetResult>(c.call(attach::names::TAILNET_MIGRATION_GET, json!({})).unwrap()).unwrap().migration
}

fn wait_run(c: &support::Client, what: &str, f: impl Fn(&HubTailnetMigration) -> bool) -> HubTailnetMigration {
    wait_until(what, || run(c).is_some_and(|r| f(&r)));
    run(c).unwrap()
}

fn state_of(r: &HubTailnetMigration, name: &str) -> HubTailnetMoveState {
    r.targets.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no {name} in {r:#?}")).state.clone()
}

fn connect_all(c: &support::Client, names: &[&str]) {
    for n in names {
        c.wait_status(&id(n), ConnectionStatus::Connected);
    }
}

fn transport(c: &support::Client, name: &str) -> TargetTransport {
    c.targets().into_iter().find(|t| t.id == id(name)).unwrap().transport
}

#[test]
fn a_batch_moves_one_machine_at_a_time_and_removes_hirds_key_over_tailscale() {
    let mut rig = Rig::new(&[ALPHA, BETA, GAMMA]);
    rig.seed(&[], Some("beta"));
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha", "beta", "gamma"]);

    let started: HubTailnetMigration = serde_json::from_value(
        c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv1", "targets": [id("gamma"), id("alpha"), id("beta")] })).expect("migrate"),
    )
    .unwrap();
    assert_eq!(started.state, HubTailnetRunState::Checking);
    assert!(started.remove_key, "removing HIRD's key is the default");
    let done = wait_run(&c, "the run to finish", |r| r.state == HubTailnetRunState::Finished);
    let order: Vec<&str> = done.targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(order, vec!["alpha", "beta", "gamma"], "one machine at a time, in the plan's order");
    for t in &done.targets {
        assert_eq!(t.state, HubTailnetMoveState::Moved, "{t:?}");
    }
    let beta = done.targets.iter().find(|t| t.name == "beta").unwrap();
    assert_eq!(beta.key, Some(attach::HubTailnetKey::Revoked), "{beta:?}");
    assert!(beta.text.contains("HIRD's key removed"), "{}", beta.text);

    // Each machine was enrolled once, with an operation id derived from the run's, and is
    // reached over Tailscale now, under the same id, with its SSH route kept.
    let mut firsts = Vec::new();
    for name in ["alpha", "beta", "gamma"] {
        let e = rig.enrolls(name);
        assert_eq!(e.len(), 1, "{name}: {e:?}");
        assert_eq!(e[0]["opId"], format!("mv1-t-{name}"));
        let TargetTransport::Tailnet(t) = transport(&c, name) else { panic!("{name} is not on Tailscale") };
        assert_eq!(t.host, format!("{name}.tail0.ts.net"));
        let entry = c.targets().into_iter().find(|t| t.id == id(name)).unwrap();
        assert_eq!(entry.previous_ssh.as_ref().map(|s| s.host.clone()), Some(format!("{name}.lan")), "kept for Back to SSH");
        firsts.push(rig.daemon(name).family_calls().iter().position(|(m, _)| m == names::TAILNET_ENROLL).unwrap());
        c.wait_status(&id(name), ConnectionStatus::Connected);
        assert!(*rig.dialled[name].lock().unwrap() >= 1, "{name} answered over Tailscale");
    }
    let (_, key) = rig.daemon("beta").family_calls().into_iter().find(|(m, _)| m == names::SSH_KEY_REMOVE).expect("sshKey/remove on beta");
    assert_eq!(key["opId"], "mv1-t-beta-key");
    assert!(rig.daemon("alpha").family_calls().iter().all(|(m, _)| m != names::SSH_KEY_REMOVE), "no key there: nothing to remove");

    // The run is on disk, user-only, with no secret, until it is closed.
    let file = rig.home.paths().data_dir.join("tailnet").join("migration.json");
    let text = std::fs::read_to_string(&file).expect("the run is recorded");
    for name in ["alpha", "beta", "gamma"] {
        let s = stored_secret(&rig.home.paths().data_dir, [ALPHA, BETA, GAMMA].iter().find(|m| m.name == name).unwrap().node).unwrap();
        assert!(!text.contains(&s.to_hex()), "migration.json holds no secret");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0, "user only");
    }
    c.call(attach::names::TAILNET_MIGRATION_CLOSE, json!({ "opId": "mv1" })).unwrap();
    assert!(run(&c).is_none());
    assert!(!file.exists());
    hub.shutdown();
}

#[test]
fn a_failure_on_the_first_machine_pauses_and_stop_leaves_the_rest_not_started() {
    let mut rig = Rig::new(&[ALPHA, BETA, GAMMA]);
    rig.daemon("alpha").set_family_answer(names::TAILNET_ENROLL, Err(ErrorObject::new(ErrorCode::InternalError, "systemctl --user failed")));
    rig.seed(&[], None);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha", "beta", "gamma"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv2", "targets": [id("alpha"), id("beta"), id("gamma")] })).unwrap();
    let paused = wait_run(&c, "the pause", |r| r.state == HubTailnetRunState::Paused);
    assert_eq!(state_of(&paused, "alpha"), HubTailnetMoveState::Stayed);
    let q = paused.question.clone().unwrap();
    assert!(q.starts_with("alpha did not move: ") && q.contains("systemctl --user failed") && q.ends_with("Move the others anyway?"), "{q}");
    assert!(matches!(transport(&c, "alpha"), TargetTransport::Ssh(_)), "a failure leaves it on SSH");
    assert_eq!(state_of(&paused, "beta"), HubTailnetMoveState::NotStarted);

    c.call(attach::names::TAILNET_MIGRATE_STOP, json!({ "opId": "mv2" })).unwrap();
    let done = wait_run(&c, "the stop", |r| r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&done, "beta"), HubTailnetMoveState::NotStarted);
    assert_eq!(state_of(&done, "gamma"), HubTailnetMoveState::NotStarted);
    assert!(rig.enrolls("beta").is_empty() && rig.enrolls("gamma").is_empty(), "nothing sent after the stop");

    // A new run replaces the finished one; the same targets can be moved later.
    rig.daemon("alpha").set_family_answer(names::TAILNET_ENROLL, Ok(enrolled(&ALPHA)));
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv2b", "targets": [id("beta")] })).unwrap();
    let again = wait_run(&c, "the second run", |r| r.op_id.as_str() == "mv2b" && r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&again, "beta"), HubTailnetMoveState::Moved);
    hub.shutdown();
}

#[test]
fn continue_after_the_first_failure_and_a_later_failure_does_not_pause() {
    let mut rig = Rig::new(&[ALPHA, BETA, GAMMA]);
    rig.daemon("alpha").set_family_answer(names::TAILNET_ENROLL, Err(ErrorObject::new(ErrorCode::InternalError, "boom")));
    rig.daemon("beta").set_family_answer(names::TAILNET_ENROLL, Ok(json!({ "node": BETA.node, "host": "beta", "listening": false, "needs": [{ "kind": "linger", "message": "Linger is off." }] })));
    rig.seed(&[], None);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha", "beta", "gamma"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv3", "targets": [id("alpha"), id("beta"), id("gamma")] })).unwrap();
    wait_run(&c, "the pause", |r| r.state == HubTailnetRunState::Paused);
    assert!(c.call(attach::names::TAILNET_MIGRATE_CONTINUE, json!({ "opId": "other" })).is_err());
    c.call(attach::names::TAILNET_MIGRATE_CONTINUE, json!({ "opId": "mv3" })).unwrap();
    let done = wait_run(&c, "the end", |r| r.state == HubTailnetRunState::Finished);
    let beta = done.targets.iter().find(|t| t.name == "beta").unwrap();
    assert_eq!(beta.state, HubTailnetMoveState::Stayed);
    assert_eq!(beta.text, "Linger is off. Nothing was changed.");
    assert_eq!(state_of(&done, "gamma"), HubTailnetMoveState::Moved, "a later failure does not stop the run");
    assert!(done.question.is_none());
    hub.shutdown();
}

#[test]
fn a_lost_answer_is_not_known_never_sent_again_and_the_run_goes_on() {
    let mut rig = Rig::new(&[ALPHA, BETA]);
    rig.daemon("alpha").set_silent(names::TAILNET_ENROLL, true);
    rig.seed(&[], None);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha", "beta"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv4", "targets": [id("alpha"), id("beta")] })).unwrap();
    wait_until("alpha's enrol", || rig.enrolls("alpha").len() == 1);
    let r = wait_run(&c, "alpha enrolling", |r| r.targets[0].step.as_deref() == Some("enroll"));
    assert_eq!(r.targets[0].state, HubTailnetMoveState::Moving);
    rig.daemon("alpha").kill_connections();
    let paused = wait_run(&c, "the pause", |r| r.state == HubTailnetRunState::Paused);
    let alpha = &paused.targets[0];
    assert_eq!(alpha.state, HubTailnetMoveState::NotKnown);
    assert!(alpha.text.contains("dropped before it answered") && alpha.text.contains("Nothing was switched"), "{}", alpha.text);
    c.call(attach::names::TAILNET_MIGRATE_CONTINUE, json!({ "opId": "mv4" })).unwrap();
    let done = wait_run(&c, "the end", |r| r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&done, "beta"), HubTailnetMoveState::Moved);
    c.wait_status(&id("alpha"), ConnectionStatus::Connected);
    assert!(matches!(transport(&c, "alpha"), TargetTransport::Ssh(_)), "not switched");
    assert_eq!(rig.enrolls("alpha").len(), 1, "never sent again");
    hub.shutdown();
}

#[test]
fn a_hub_restart_mid_run_leaves_the_step_under_way_not_known_and_continues_nothing() {
    let mut rig = Rig::new(&[ALPHA, BETA]);
    rig.daemon("alpha").set_silent(names::TAILNET_ENROLL, true);
    rig.seed(&[], None);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha", "beta"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv5", "targets": [id("alpha"), id("beta")] })).unwrap();
    wait_run(&c, "alpha enrolling", |r| r.targets[0].step.as_deref() == Some("enroll"));
    hub.shutdown();

    let hub = rig.start();
    let c = hub.client();
    let r = run(&c).expect("the run is kept");
    assert_eq!(r.state, HubTailnetRunState::Interrupted);
    assert_eq!(r.targets[0].state, HubTailnetMoveState::NotKnown, "{r:#?}");
    assert!(r.targets[0].text.contains("may serve this hub over Tailscale now"), "{}", r.targets[0].text);
    assert_eq!(r.targets[1].state, HubTailnetMoveState::NotStarted);
    connect_all(&c, &["alpha", "beta"]);
    assert_eq!(rig.enrolls("alpha").len(), 1, "nothing continues by itself");
    assert!(rig.enrolls("beta").is_empty());
    assert!(c.call(attach::names::TAILNET_MIGRATE_CONTINUE, json!({ "opId": "mv5" })).is_err());
    c.call(attach::names::TAILNET_MIGRATION_CLOSE, json!({ "opId": "mv5" })).unwrap();
    assert!(run(&c).is_none());
    hub.shutdown();
}

#[test]
fn back_to_ssh_releases_over_tailscale_then_reconnects_over_ssh_and_forget_drops_the_route() {
    let mut rig = Rig::new(&[ALPHA]);
    rig.seed(&[], Some("alpha"));
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha"]);
    // The single Use Tailscale keeps the SSH route too.
    let r = c.call(attach::names::TAILNET_SWITCH, json!({ "opId": "sw1", "id": id("alpha") })).expect("switched");
    assert_eq!(r["key"]["kind"], "revoked", "{r}");
    assert_eq!(r["target"]["previousSsh"], json!({ "host": "alpha.lan", "user": "dev" }));
    c.wait_status(&id("alpha"), ConnectionStatus::Connected);
    let ssh_connects = rig.daemon("alpha").connects();

    let r = c.call(attach::names::TAILNET_REVERT, json!({ "opId": "back1", "id": id("alpha") })).expect("back to SSH");
    let (_, release) = rig.daemon("alpha").family_calls().into_iter().find(|(m, _)| m == names::TAILNET_RELEASE).expect("released");
    assert_eq!(release, json!({ "opId": "back1", "node": HUB }));
    assert_eq!(r["released"], json!({ "remaining": [], "uninstalled": true }));
    assert_eq!(r["setupNeeded"], true, "HIRD's key was removed: one sign-in");
    assert!(r["note"].as_str().unwrap().contains("set SSH up again"), "{r}");
    assert!(r["target"].get("previousSsh").is_none());
    let TargetTransport::Ssh(s) = transport(&c, "alpha") else { panic!("not SSH") };
    assert_eq!((s.host.as_str(), s.user.as_deref()), ("alpha.lan", Some("dev")));
    assert!(stored_secret(&rig.home.paths().data_dir, ALPHA.node).is_none(), "the machine's last tailnet target took its secret");
    // The fake's SSH route connects again (the test's connector does not need a key).
    wait_until("the SSH connection", || rig.daemon("alpha").connects() > ssh_connects);
    c.wait_status(&id("alpha"), ConnectionStatus::Connected);
    let e = c.call(attach::names::TAILNET_REVERT, json!({ "opId": "back2", "id": id("alpha") })).unwrap_err();
    assert!(e.message.contains("not reached over Tailscale"), "{e:?}");

    // Moved again, then Forget SSH route: Back to SSH is not offered any more.
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv6", "targets": [id("alpha")], "removeKey": false })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&done, "alpha"), HubTailnetMoveState::Moved);
    let forgot = c.call(attach::names::TAILNET_FORGET_SSH, json!({ "id": id("alpha") })).unwrap();
    assert!(forgot["target"].get("previousSsh").is_none(), "{forgot}");
    let e = c.call(attach::names::TAILNET_REVERT, json!({ "opId": "back3", "id": id("alpha") })).unwrap_err();
    assert!(e.message.contains("kept no SSH route"), "{e:?}");
    hub.shutdown();
}

#[test]
fn keeping_hirds_key_links_it_to_the_tailnet_target() {
    let mut rig = Rig::new(&[ALPHA]);
    rig.seed(&[], Some("alpha"));
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["alpha"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv7", "targets": [id("alpha")], "removeKey": false })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    let t = &done.targets[0];
    assert_eq!(t.state, HubTailnetMoveState::Moved);
    assert!(matches!(t.key, Some(attach::HubTailnetKey::Kept { .. })), "{t:?}");
    assert!(rig.daemon("alpha").family_calls().iter().all(|(m, _)| m != names::SSH_KEY_REMOVE));
    let records = c.call(hird_hub::protocol::names::SSH_RECORDS, json!({})).unwrap();
    assert_eq!(records["records"][0]["record"]["kind"], "installedByHird");
    assert_eq!(records["records"][0]["record"]["tailnet"], "t-alpha", "Revoke goes over Tailscale");
    hub.shutdown();
}

#[test]
fn a_distro_over_ssh_is_rerouted_through_its_pc_after_the_pc_moves() {
    let mut rig = Rig::new(&[PC]);
    let ubuntu = FakeDaemon::new("ubuntu");
    ubuntu.set_features(vec![Capability::TailnetEnroll, Capability::TailnetProbe, Capability::SshKeyRemove]);
    ubuntu.set_family_answer(
        names::TAILNET_PROBE,
        Ok(json!({
            "os": "linux", "hostname": "pc", "user": "leandro",
            "tailscale": { "state": "missing", "tagged": false },
            "service": { "kind": "systemd", "linger": "on" },
            "port": { "state": "free" }, "listening": false, "hubs": [],
            "wsl": { "distro": "Ubuntu", "networkingMode": "nat", "pcName": "PC", "interop": true, "tailscaledAtBoot": false }
        })),
    );
    rig.home.fakes.add(&ubuntu);
    rig.daemons[0].2 = Some(ubuntu.clone());
    let distro = json!({ "id": "t-ubuntu", "name": "ubuntu", "transport": { "kind": "ssh", "host": "ubuntu.lan", "user": "leandro" }, "enabled": true });
    rig.seed(&[distro], None);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["pc", "ubuntu"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv8", "targets": [id("ubuntu"), id("pc")] })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    let order: Vec<&str> = done.targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(order, vec!["pc", "ubuntu"], "the PC before its distro");
    assert_eq!(state_of(&done, "pc"), HubTailnetMoveState::Moved, "{done:#?}");
    let u = done.targets.iter().find(|t| t.name == "ubuntu").unwrap();
    assert_eq!(u.state, HubTailnetMoveState::Moved, "{u:?}");
    assert!(u.reroute);
    assert!(ubuntu.family_calls().iter().all(|(m, _)| m != names::TAILNET_ENROLL), "no enrolment in the distro");
    let TargetTransport::Tailnet(t) = transport(&c, "ubuntu") else { panic!("ubuntu is not on Tailscale") };
    assert_eq!(t.node, PC.node);
    let wsl = t.wsl.expect("through its PC");
    assert_eq!((wsl.distro.as_str(), wsl.user.as_deref()), ("Ubuntu", Some("leandro")));
    c.wait_status(&id("ubuntu"), ConnectionStatus::Connected);

    // Back to SSH for the distro: the PC keeps serving this hub, nothing is released.
    let r = c.call(attach::names::TAILNET_REVERT, json!({ "opId": "back-u", "id": id("ubuntu") })).unwrap();
    assert!(r.get("released").is_none(), "{r}");
    assert!(matches!(transport(&c, "ubuntu"), TargetTransport::Ssh(_)));
    assert!(stored_secret(&rig.home.paths().data_dir, PC.node).is_some(), "the PC still proves it");
    assert!(rig.daemon("pc").family_calls().iter().all(|(m, _)| m != names::TAILNET_RELEASE));
    hub.shutdown();
}

/// A WSL distro with its own Tailscale node, `PC` (WSL gives the node the PC's host name), whose
/// `hirdd` serves it; Windows on the same PC (not on the tailnet) as the SSH target `win` behind it.
const UBU: Machine = Machine { node: "nUbuPc5CNTRL", name: "PC", os: "linux", ip: Ipv4Addr::new(127, 0, 0, 6) };

fn windows_behind_rig(bridge: bool, windows_hird: bool) -> (Rig, FakeDaemon) {
    let mut rig = Rig::new(&[UBU]);
    let mut features = vec![Capability::TailnetEnroll, Capability::TailnetProbe, Capability::SshKeyRemove];
    if bridge {
        features.push(Capability::TailnetWindowsBridge);
    }
    rig.daemon("PC").set_features(features);
    let mut p = probe(&UBU);
    p["hostname"] = json!("PC");
    p["wsl"] = json!({ "distro": "Ubuntu", "networkingMode": "nat", "pcName": "PC", "interop": true, "tailscaledAtBoot": true, "windowsHird": windows_hird });
    rig.daemon("PC").set_family_answer(names::TAILNET_PROBE, Ok(p));
    let win = FakeDaemon::new("win");
    win.set_features(vec![Capability::TailnetEnroll, Capability::TailnetProbe, Capability::SshKeyRemove]);
    win.set_family_answer(
        names::TAILNET_PROBE,
        Ok(json!({
            "os": "windows", "hostname": "PC", "user": "leandro",
            "tailscale": { "state": "stopped", "tagged": false },
            "service": { "kind": "windows" },
            "port": { "state": "notChecked" }, "listening": false, "hubs": []
        })),
    );
    win.set_family_answer(names::SSH_KEY_REMOVE, Ok(json!({ "removed": true })));
    rig.home.fakes.add(&win);
    rig.daemons[0].2 = Some(win.clone());
    let windows = json!({ "id": "t-win", "name": "win", "transport": { "kind": "ssh", "host": "win.lan", "user": "dev" }, "enabled": true });
    rig.seed(&[windows], Some("win"));
    (rig, win)
}

#[test]
fn windows_is_rerouted_behind_its_distros_own_node_after_the_distro_moves() {
    let (mut rig, win) = windows_behind_rig(true, true);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["PC", "win"]);

    // The plan: the distro is the node, Windows goes through it.
    let plan = c.call(attach::names::TAILNET_PLAN, json!({})).expect("plan");
    let rows = plan["machines"][0]["rows"].as_array().unwrap();
    let w = rows.iter().find(|r| r["name"] == "win").unwrap();
    assert_eq!((w["kind"].as_str(), w["state"].as_str(), w["through"].as_str()), (Some("windowsThroughDistro"), Some("through"), Some("Ubuntu")), "{plan}");

    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mvw", "targets": [id("win"), id("PC")] })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    let order: Vec<&str> = done.targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(order, vec!["PC", "win"], "the distro (the node) before Windows behind it");
    assert_eq!(state_of(&done, "PC"), HubTailnetMoveState::Moved, "{done:#?}");
    let p = done.targets.iter().find(|t| t.name == "win").unwrap();
    assert_eq!(p.state, HubTailnetMoveState::Moved, "{p:?}");
    assert!(p.reroute);
    assert!(done.question.is_none(), "no pause");
    assert!(win.family_calls().iter().all(|(m, _)| m != names::TAILNET_ENROLL), "no enrolment on Windows");
    assert_eq!(rig.enrolls("PC").len(), 1);

    // Windows is reached through the distro's node, under the same id, with its SSH route kept,
    // proving the distro node's secret; HIRD's key went over the new connection.
    let TargetTransport::Tailnet(t) = transport(&c, "win") else { panic!("win is not on Tailscale") };
    assert_eq!((t.node.as_str(), t.host.as_str(), t.wsl.is_none(), t.windows.is_some()), (UBU.node, "PC.tail0.ts.net", true, true));
    c.wait_status(&id("win"), ConnectionStatus::Connected);
    assert!(rig.headers.lock().unwrap().iter().any(|h| h == "windows"), "{:?}", rig.headers.lock().unwrap());
    let entry = c.targets().into_iter().find(|t| t.id == id("win")).unwrap();
    assert_eq!(entry.previous_ssh.as_ref().map(|s| s.host.clone()), Some("win.lan".into()));
    assert_eq!(p.key, Some(attach::HubTailnetKey::Revoked), "{p:?}");
    assert!(win.family_calls().iter().any(|(m, _)| m == names::SSH_KEY_REMOVE));

    // Back to SSH for Windows: the distro keeps serving this hub, nothing is released.
    let r = c.call(attach::names::TAILNET_REVERT, json!({ "opId": "back-w", "id": id("win") })).unwrap();
    assert!(r.get("released").is_none(), "{r}");
    assert!(matches!(transport(&c, "win"), TargetTransport::Ssh(_)));
    assert!(stored_secret(&rig.home.paths().data_dir, UBU.node).is_some(), "the distro still proves it");
    assert!(rig.daemon("PC").family_calls().iter().all(|(m, _)| m != names::TAILNET_RELEASE));
    hub.shutdown();
}

#[test]
fn windows_stays_on_ssh_with_the_reason_when_the_distros_hird_cannot_reach_it() {
    // An older HIRD in the distro (no tailnetWindowsBridge): the plan says what to do, and the
    // run moves the distro and leaves Windows on SSH, saying why.
    let (mut rig, win) = windows_behind_rig(false, true);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["PC", "win"]);
    let plan = c.call(attach::names::TAILNET_PLAN, json!({})).expect("plan");
    let w = plan["machines"][0]["rows"].as_array().unwrap().iter().find(|r| r["name"] == "win").unwrap().clone();
    assert_eq!(w["state"], "needsFix", "{w}");
    assert!(w["fixes"].as_array().unwrap().iter().any(|f| f["text"] == "Update HIRD in Ubuntu: this version cannot reach Windows through it."), "{w}");

    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mvx", "targets": [id("win"), id("PC")] })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&done, "PC"), HubTailnetMoveState::Moved);
    let p = done.targets.iter().find(|t| t.name == "win").unwrap();
    assert_eq!(p.state, HubTailnetMoveState::Stayed, "{p:?}");
    assert_eq!(p.text, "Update HIRD in Ubuntu: this version cannot reach Windows through it. Nothing was changed.");
    assert!(matches!(transport(&c, "win"), TargetTransport::Ssh(_)));

    // Moved anyway: the run checks the distro's HIRD itself and still leaves Windows on SSH.
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mvy", "targets": [id("win")], "anyway": [id("win")] })).unwrap();
    let done = wait_run(&c, "the second move", |r| r.op_id.as_str() == "mvy" && r.state == HubTailnetRunState::Finished);
    let p = done.targets.iter().find(|t| t.name == "win").unwrap();
    assert_eq!(p.state, HubTailnetMoveState::Stayed, "{p:?}");
    assert!(p.text.contains("cannot reach Windows yet (update it)"), "{}", p.text);
    assert!(matches!(transport(&c, "win"), TargetTransport::Ssh(_)));
    assert!(!rig.headers.lock().unwrap().iter().any(|h| h == "windows"), "Windows was never dialled");
    assert!(win.family_calls().iter().all(|(m, _)| m != names::SSH_KEY_REMOVE));
    hub.shutdown();
}

#[test]
fn a_distro_that_cannot_find_hird_on_windows_says_install_it() {
    let (mut rig, _win) = windows_behind_rig(true, false);
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["PC", "win"]);
    let plan = c.call(attach::names::TAILNET_PLAN, json!({})).expect("plan");
    let w = plan["machines"][0]["rows"].as_array().unwrap().iter().find(|r| r["name"] == "win").unwrap().clone();
    assert_eq!(w["state"], "needsFix", "{w}");
    assert!(w["fixes"].as_array().unwrap().iter().any(|f| f["text"] == "Install HIRD on Windows on PC."), "{w}");
    hub.shutdown();
}

#[test]
fn windows_stays_on_ssh_when_its_distros_move_fails() {
    let (mut rig, win) = windows_behind_rig(true, true);
    rig.daemon("PC").set_family_answer(names::TAILNET_ENROLL, Err(ErrorObject::new(ErrorCode::InternalError, "systemctl --user failed")));
    let hub = rig.start();
    let c = hub.client();
    connect_all(&c, &["PC", "win"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mvz", "targets": [id("win"), id("PC")] })).unwrap();
    let done = wait_run(&c, "the move", |r| r.state == HubTailnetRunState::Finished);
    assert_eq!(state_of(&done, "PC"), HubTailnetMoveState::Stayed, "{done:#?}");
    let w = done.targets.iter().find(|t| t.name == "win").unwrap();
    assert_eq!(w.state, HubTailnetMoveState::Stayed, "{w:?}");
    assert_eq!(w.text, "Ubuntu does not use Tailscale in this hub, so win stays on SSH. Nothing was changed.");
    assert!(matches!(transport(&c, "PC"), TargetTransport::Ssh(_)));
    assert!(matches!(transport(&c, "win"), TargetTransport::Ssh(_)));
    assert!(!rig.headers.lock().unwrap().iter().any(|h| h == "windows"), "Windows was never dialled");
    assert!(win.family_calls().iter().all(|(m, _)| m != names::SSH_KEY_REMOVE && m != names::TAILNET_ENROLL));
    hub.shutdown();
}

/// Tailscale on the hub's computer that does not answer within the read's timeout.
struct Slow;

impl Tailnet for Slow {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Err(hird_hub::tailnet::SLOW.into()) })
    }
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        Box::pin(async { Err(hird_hub::tailnet::SLOW.into()) })
    }
}

#[test]
fn a_slow_tailscale_on_the_hub_leaves_the_targets_on_ssh_and_says_it_was_slow() {
    let rig = Rig::new(&[ALPHA]);
    rig.seed(&[], None);
    let mut config = rig.home.config();
    config.tailnet = Arc::new(Slow);
    let hub = rig.home.start_with(config);
    let c = hub.client();
    connect_all(&c, &["alpha"]);
    c.call(attach::names::TAILNET_MIGRATE, json!({ "opId": "mv9", "targets": [id("alpha")] })).unwrap();
    let done = wait_run(&c, "the end", |r| r.state == HubTailnetRunState::Finished);
    let t = &done.targets[0];
    assert_eq!(t.state, HubTailnetMoveState::Stayed);
    assert_eq!(t.text, "Tailscale on the hub's computer did not answer in time. Check again in a moment. Nothing was changed.");
    assert!(rig.enrolls("alpha").is_empty());
    hub.shutdown();
}
