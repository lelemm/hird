//! `hub/tailnet/plan` (docs/design/ssh-to-tailnet-wizard.md, Step 1): the read-only check of
//! **Move to Tailscale**, against fake `hirdd`s that answer `tailnet/probe` and a fake Tailscale.
//! The plan probes every connected SSH target over its connection, changes nothing anywhere,
//! and groups the targets by machine.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use serde_json::{Value, json};
use support::{FakeDaemon, Home};
use hird_hub::tailnet::{OwnNode, OwnNodes, Tailnet, ThisNode};
use hird_protocol::attach::{self, ConnectionStatus, HubTailnetPlanResult, HubTailnetPlanState};
use hird_protocol::methods::names;
use hird_protocol::Capability;
use hird_transport::BoxFuture;

const HUB: &str = "nHub22CNTRL";
const BOX: &str = "nBox11CNTRL";

/// This hub is `HUB`; `box` (`BOX`) is an online Linux machine of its login.
#[derive(Clone, Copy)]
struct Fake {
    running: bool,
}

impl Tailnet for Fake {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        let running = self.running;
        Box::pin(async move {
            if running { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub.tail0.ts.net".into() }) } else { Err("Tailscale is stopped.".into()) }
        })
    }
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        let running = self.running;
        let node = |node: &str, name: &str, ip: u8| OwnNode {
            node: node.into(),
            name: name.into(),
            dns_name: Some(format!("{name}.tail0.ts.net")),
            addresses: vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, ip))],
            os: "linux".into(),
            online: true,
        };
        let nodes = vec![node(HUB, "hub", 1), node(BOX, "box", 2)];
        Box::pin(async move { if running { Ok(OwnNodes { login: "me@example.com".into(), nodes }) } else { Err("Tailscale is stopped.".into()) } })
    }
}

fn probe(linger: &str) -> Value {
    json!({
        "os": "linux", "hostname": "box", "user": "dev",
        "tailscale": { "state": "running", "node": BOX, "host": "box.tail0.ts.net", "login": "me@example.com", "userId": "7", "tagged": false },
        "service": { "kind": "systemd", "linger": linger },
        "port": { "state": "free" },
        "listening": false,
        "hubs": [{ "node": "nOther", "name": "work-hub" }]
    })
}

fn start(home: &Home, running: bool) -> support::RunningHub {
    let mut config = home.config();
    config.tailnet = Arc::new(Fake { running });
    home.start_with(config)
}

fn add(c: &support::Client, name: &str, host: &str, enabled: bool) -> hird_protocol::TargetId {
    let added = c.call(attach::names::TARGETS_ADD, json!({ "name": name, "transport": { "kind": "ssh", "host": host, "user": "dev" }, "enabled": enabled })).unwrap();
    serde_json::from_value::<attach::TargetEntry>(added["target"].clone()).unwrap().id
}

#[test]
fn plan_probes_connected_ssh_targets_groups_them_by_machine_and_changes_nothing() {
    let home = Home::new();
    let devbox = FakeDaemon::new("devbox");
    devbox.set_features(vec![Capability::TailnetEnroll, Capability::SshKeyRemove, Capability::TailnetProbe]);
    devbox.set_family_answer(names::TAILNET_PROBE, Ok(probe("on")));
    let second = FakeDaemon::new("devbox-ci");
    second.set_features(vec![Capability::TailnetEnroll, Capability::SshKeyRemove, Capability::TailnetProbe]);
    second.set_family_answer(names::TAILNET_PROBE, Ok(probe("off")));
    let old = FakeDaemon::new("old");
    old.set_features(vec![Capability::TailnetEnroll]);
    for d in [&devbox, &second, &old] {
        home.fakes.add(d);
    }
    let hub = start(&home, true);
    let c = hub.client();
    let hello = c.call(attach::names::HELLO, json!({ "build": support::BUILD })).expect("hello");
    assert_eq!(hello["tailnetMigrate"], true, "the window may offer Move to Tailscale");
    let a = add(&c, "devbox", "box.lan", true);
    let b = add(&c, "devbox-ci", "100.64.0.2", true);
    let o = add(&c, "old", "old.lan", true);
    let off = add(&c, "laptop", "laptop.lan", false);
    for id in [&a, &b, &o] {
        c.wait_status(id, ConnectionStatus::Connected);
    }
    let settings_before = std::fs::read(home.paths().settings_file()).unwrap();

    let r: HubTailnetPlanResult = serde_json::from_value(c.call(attach::names::TAILNET_PLAN, json!({})).expect("plan")).unwrap();
    assert_eq!(r.login.as_deref(), Some("me@example.com"));
    assert_eq!(r.hub.as_ref().map(|h| h.node.as_str()), Some(HUB));
    assert!(r.unavailable.is_none());
    let row = |id: &hird_protocol::TargetId| r.machines.iter().flat_map(|m| &m.rows).find(|x| &x.id == id).unwrap().clone();
    // devbox and devbox-ci are the same machine (by node), so only one user can move.
    let boxes = r.machines.iter().find(|m| m.node.as_deref() == Some(BOX)).expect("box's group");
    assert_eq!(boxes.rows.len(), 2, "{boxes:#?}");
    assert_eq!(row(&a).state, HubTailnetPlanState::ChooseOne);
    let ci = row(&b);
    assert_eq!(ci.state, HubTailnetPlanState::NeedsFix, "linger is off");
    assert!(ci.fixes.iter().any(|f| f.command.as_deref() == Some("sudo loginctl enable-linger dev")), "{ci:?}");
    assert!(row(&a).warnings.iter().any(|w| w.contains("work-hub")), "another hub is a warning");
    let old_row = row(&o);
    assert_eq!(old_row.state, HubTailnetPlanState::NeedsFix);
    assert_eq!(old_row.fixes[0].text, "Update HIRD on old first.");
    assert_eq!(row(&off).state, HubTailnetPlanState::Offline);

    // Read only: one probe per new hirdd, nothing else sent; no setting, secret or record.
    let probes = |d: &FakeDaemon| d.family_calls().into_iter().map(|(m, _)| m).collect::<Vec<_>>();
    assert_eq!(probes(&devbox), vec![names::TAILNET_PROBE.to_owned()]);
    assert_eq!(probes(&second), vec![names::TAILNET_PROBE.to_owned()]);
    assert!(probes(&old).is_empty(), "an older hirdd is not asked");
    assert_eq!(devbox.connects(), 1, "no second connection");
    assert_eq!(std::fs::read(home.paths().settings_file()).unwrap(), settings_before);
    let tailnet_dir = home.paths().data_dir.join("tailnet");
    assert!(!tailnet_dir.join("secrets.json").exists() && !tailnet_dir.join("ops.json").exists());
    hub.shutdown();
}

#[test]
fn plan_is_unavailable_when_the_hub_has_no_tailscale_and_a_failing_probe_is_shown() {
    let home = Home::new();
    let d = FakeDaemon::new("box");
    d.set_features(vec![Capability::TailnetEnroll, Capability::TailnetProbe]);
    d.set_family_answer(names::TAILNET_PROBE, Err(hird_protocol::rpc::ErrorObject::new(hird_protocol::rpc::ErrorCode::InternalError, "boom")));
    home.fakes.add(&d);
    let hub = start(&home, false);
    let c = hub.client();
    let id = add(&c, "box", "box.lan", true);
    c.wait_status(&id, ConnectionStatus::Connected);
    let r: HubTailnetPlanResult = serde_json::from_value(c.call(attach::names::TAILNET_PLAN, json!({})).unwrap()).unwrap();
    let u = r.unavailable.expect("unavailable");
    assert_eq!(u.text, "Tailscale is not running on the hub's computer, or not signed in.");
    assert_eq!(u.command.as_deref(), Some("tailscale up"));
    assert!(r.machines.is_empty());
    hub.shutdown();

    let home = Home::new();
    home.fakes.add(&d);
    let hub = start(&home, true);
    let c = hub.client();
    let id = add(&c, "box", "box.lan", true);
    c.wait_status(&id, ConnectionStatus::Connected);
    let r: HubTailnetPlanResult = serde_json::from_value(c.call(attach::names::TAILNET_PLAN, json!({})).unwrap()).unwrap();
    let row = &r.machines[0].rows[0];
    assert_eq!(row.state, HubTailnetPlanState::NeedsFix);
    assert!(row.fixes[0].text.contains("boom"), "{row:?}");
    assert_eq!(row.fixes[0].action, Some(attach::HubTailnetPlanAction::CheckAgain));
    hub.shutdown();
}

/// Tailscale on the hub's computer that runs but does not answer within the read's timeout.
struct Slow;

impl Tailnet for Slow {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn hub_node(&self) -> BoxFuture<'static, Result<hird_protocol::TailnetHub, String>> {
        Box::pin(async { Ok(hird_protocol::TailnetHub { node: HUB.into(), name: "hub.tail0.ts.net".into() }) })
    }
    fn own_nodes(&self) -> BoxFuture<'static, Result<OwnNodes, String>> {
        Box::pin(async { Err(hird_hub::tailnet::SLOW.into()) })
    }
}

#[test]
fn a_slow_tailscale_on_the_hub_says_so_rather_than_not_running() {
    let home = Home::new();
    let d = FakeDaemon::new("box");
    d.set_features(vec![Capability::TailnetEnroll, Capability::TailnetProbe]);
    d.set_family_answer(names::TAILNET_PROBE, Ok(probe("on")));
    home.fakes.add(&d);
    let mut config = home.config();
    config.tailnet = Arc::new(Slow);
    let hub = home.start_with(config);
    let c = hub.client();
    let id = add(&c, "box", "box.lan", true);
    c.wait_status(&id, ConnectionStatus::Connected);
    let r: HubTailnetPlanResult = serde_json::from_value(c.call(attach::names::TAILNET_PLAN, json!({})).unwrap()).unwrap();
    let u = r.unavailable.expect("unavailable");
    assert_eq!(u.text, "Tailscale on the hub's computer did not answer in time. Check again in a moment.");
    assert_eq!(u.action, Some(attach::HubTailnetPlanAction::CheckAgain));
    assert!(u.command.is_none(), "nothing to run: it is only slow");
    hub.shutdown();
}
