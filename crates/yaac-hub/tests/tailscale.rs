//! Attaching over Tailscale (docs/02-architecture.md#attaching-over-tailscale): with the
//! setting on, the hub listens on this host's Tailscale addresses (here a fake tailnet that
//! names loopback) and admits only connections from its own Tailscale login.

mod support;

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{BUILD, Client, Home, wait_until};
use yaac_hub::client::HubClient;
use yaac_hub::protocol::{StatusResult, TailscaleAttach, names as ext};
use yaac_hub::tailnet::{Tailnet, ThisNode};
use yaac_protocol::attach;
use yaac_transport::BoxFuture;

const ME: &str = "me@example.com";

/// A tailnet where this host is `127.0.0.1` on login [`ME`], and every peer has `peer`'s login
/// (`None`: Tailscale is not available).
#[derive(Clone)]
struct FakeTailnet {
    up: Arc<Mutex<bool>>,
    peer: Arc<Mutex<String>>,
}

impl Tailnet for FakeTailnet {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        let up = *self.up.lock().unwrap();
        Box::pin(async move {
            if up { Ok(ThisNode { addresses: vec![IpAddr::from([127, 0, 0, 1])], login: ME.into() }) } else { Err("Tailscale is not installed on this host.".into()) }
        })
    }

    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        let login = self.peer.lock().unwrap().clone();
        Box::pin(async move { Ok(login) })
    }
}

fn status(c: &Client) -> TailscaleAttach {
    let status: StatusResult = serde_json::from_value(c.call(ext::STATUS, json!({})).expect("status")).expect("status shape");
    status.tailscale
}

fn wait_for(c: &Client, what: &str, f: impl Fn(&TailscaleAttach) -> bool) -> TailscaleAttach {
    let mut last = TailscaleAttach::Off;
    wait_until(what, || {
        last = status(c);
        f(&last)
    });
    last
}

fn set(c: &Client, on: bool) -> Value {
    c.call(ext::SETTINGS_UPDATE, json!({ "tailscaleAttach": on })).expect("settings update")
}

#[test]
fn only_the_hosts_own_login_attaches() {
    let home = Home::new();
    let fake = FakeTailnet { up: Arc::new(Mutex::new(true)), peer: Arc::new(Mutex::new(ME.into())) };
    let mut config = home.config();
    config.tailnet = Arc::new(fake.clone());
    config.tailscale_port = 0;
    let hub = home.start_with(config);
    let local = hub.client();

    // Off by default: the hub listens only on its local socket.
    assert_eq!(status(&local), TailscaleAttach::Off);
    assert_eq!(local.call(ext::SETTINGS_GET, json!({})).unwrap()["settings"]["tailscaleAttach"], json!(false));

    let answer = set(&local, true);
    assert_eq!(answer["settings"]["tailscaleAttach"], json!(true));
    let TailscaleAttach::Listening { addresses, login, .. } = wait_for(&local, "the Tailscale listener", |s| matches!(s, TailscaleAttach::Listening { .. })) else { unreachable!() };
    assert_eq!(login, ME);
    assert_eq!(addresses.len(), 1);
    let addr: SocketAddr = addresses[0].parse().expect("an address:port");
    assert!(addr.ip().is_loopback(), "bound only the tailnet's address, never a wildcard: {addr}");
    // The setting is persisted like the other hub settings.
    let file = std::fs::read_to_string(home.paths().settings_file()).unwrap();
    assert!(file.contains("\"tailscaleAttach\": true"), "{file}");

    // Same login: an ordinary attach — hello, then any method.
    let phone = Client { link: HubClient::connect_tcp(addr, || {}).expect("connect over TCP") };
    phone.call(attach::names::HELLO, json!({ "build": BUILD })).expect("hello over Tailscale");
    assert!(matches!(status(&phone), TailscaleAttach::Listening { .. }));
    assert_eq!(local.call(ext::STATUS, json!({})).unwrap()["remoteClients"], 1);
    let refused = phone.call(ext::LOCAL_RETIRE, json!({ "opId": "retire-1" })).unwrap_err();
    assert_eq!(refused.code.as_str(), yaac_hub::protocol::codes::REMOTE_NOT_ALLOWED);

    // Logins are e-mail-like: case does not matter.
    *fake.peer.lock().unwrap() = ME.to_uppercase();
    let shouting = Client { link: HubClient::connect_tcp(addr, || {}).expect("connect over TCP") };
    shouting.call(attach::names::HELLO, json!({ "build": BUILD })).expect("hello with the login in another case");
    drop(shouting);

    // Another login: closed before any message.
    *fake.peer.lock().unwrap() = "someone-else@example.com".into();
    let stranger = HubClient::connect_tcp(addr, || {}).expect("the TCP connect itself succeeds");
    let _ = stranger.send(yaac_protocol::rpc::Message::request(stranger.next_id(), attach::names::HELLO, json!({ "build": BUILD })));
    wait_until("the hub closes the stranger's connection", || !stranger.is_connected());
    assert!(stranger.try_recv().is_none(), "the hub sent nothing to another login");

    // Turning the setting off stops listening and closes the phone's connection.
    set(&local, false);
    wait_for(&local, "the listener to stop", |s| *s == TailscaleAttach::Off);
    wait_until("the phone is detached", || !phone.link.is_connected());
    wait_until("the port is closed", || HubClient::connect_tcp(addr, || {}).is_err());

    hub.shutdown();
}

#[test]
fn a_missing_tailscale_is_a_status_not_a_crash() {
    let home = Home::new();
    let fake = FakeTailnet { up: Arc::new(Mutex::new(false)), peer: Arc::new(Mutex::new(ME.into())) };
    let mut config = home.config();
    config.tailnet = Arc::new(fake.clone());
    config.tailscale_port = 0;
    let hub = home.start_with(config);
    let local = hub.client();
    set(&local, true);
    let TailscaleAttach::Unavailable { reason } = wait_for(&local, "the unavailable status", |s| matches!(s, TailscaleAttach::Unavailable { .. })) else { unreachable!() };
    assert!(reason.contains("not installed"), "{reason}");
    // The window hears about changes without asking.
    *fake.up.lock().unwrap() = true;
    set(&local, false);
    set(&local, true);
    wait_for(&local, "listening once Tailscale is there", |s| matches!(s, TailscaleAttach::Listening { .. }));
    let notes: Vec<_> = local.drain().into_iter().filter(|m| matches!(m, yaac_protocol::rpc::Message::Notification { method, .. } if method == ext::TAILSCALE_STATUS)).collect();
    assert!(!notes.is_empty(), "hub/tailscale/status notifications reach the window");
    hub.shutdown();
}

/// A tailnet whose addresses for this host the test changes as it goes.
#[derive(Clone)]
struct Addresses(Arc<Mutex<Vec<IpAddr>>>);

impl Tailnet for Addresses {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        let addresses = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(ThisNode { addresses, login: ME.into() }) })
    }

    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(ME.to_owned()) })
    }
}

fn listening(s: &TailscaleAttach) -> (Vec<String>, Vec<String>) {
    match s {
        TailscaleAttach::Listening { addresses, retrying, .. } => (addresses.clone(), retrying.iter().map(|r| r.address.clone()).collect()),
        _ => (Vec::new(), Vec::new()),
    }
}

/// One Tailscale address in use (or not assigned yet) while another binds: the hub listens on
/// the one it has, says it is retrying the other, and picks it up once it is free. Addresses
/// that appear later are picked up too, and ones that go away are let go. Only loopback
/// addresses on a free port: never the real Tailscale address or port.
#[test]
fn an_address_that_cannot_be_bound_yet_is_retried() {
    let one = IpAddr::from([127, 0, 0, 1]);
    let two = IpAddr::from([127, 0, 0, 2]);
    let three = IpAddr::from([127, 0, 0, 3]);
    // Something else holds the port on the second address.
    let blocker = std::net::TcpListener::bind((two, 0)).expect("127.0.0.2 is a loopback address");
    let port = blocker.local_addr().unwrap().port();
    let a = |ip: IpAddr| SocketAddr::new(ip, port).to_string();

    let home = Home::new();
    let tailnet = Addresses(Arc::new(Mutex::new(vec![one, two])));
    let mut config = home.config();
    config.tailnet = Arc::new(tailnet.clone());
    config.tailscale_port = port;
    config.tailscale_retry = std::time::Duration::from_millis(200);
    let hub = home.start_with(config);
    let local = hub.client();
    set(&local, true);

    let degraded = wait_for(&local, "listening on the free address only", |s| listening(s) == (vec![a(one)], vec![a(two)]));
    let TailscaleAttach::Listening { retrying, .. } = &degraded else { unreachable!() };
    assert!(!retrying[0].reason.is_empty(), "says why: {degraded:?}");
    // The window reads it in this shape (yaac_core::state::tailscale_status_line).
    let wire = serde_json::to_value(&degraded).unwrap();
    assert_eq!(wire["retrying"][0]["address"], json!(a(two)), "{wire}");

    // Freed: the hub binds it on a later try, without the setting being touched.
    drop(blocker);
    wait_for(&local, "listening on both addresses", |s| listening(s) == (vec![a(one), a(two)], vec![]));
    Client { link: HubClient::connect_tcp(SocketAddr::new(two, port), || {}).expect("the late address accepts") }
        .call(attach::names::HELLO, json!({ "build": BUILD }))
        .expect("hello on the late address");

    // An address Tailscale gives this host later is picked up; one it takes away is let go.
    tailnet.0.lock().unwrap().push(three);
    wait_for(&local, "listening on the new address", |s| listening(s).0.len() == 3);
    tailnet.0.lock().unwrap().retain(|ip| *ip != three);
    wait_for(&local, "the old address let go", |s| listening(s) == (vec![a(one), a(two)], vec![]));
    wait_until("nothing listens on the old address", || std::net::TcpListener::bind((three, port)).is_ok());

    hub.shutdown();
}

#[test]
fn a_disconnected_phone_view_of_a_worker_blocks_archive_until_its_owner_releases_it() {
    use support::FakeDaemon;
    use yaac_protocol::attach::ConnectionStatus;
    use yaac_protocol::{Address, Capability, InstanceId, Sha256Hex, ThreadFamilyAction, ThreadFamilyForecastResult, ThreadFamilyMember, ThreadId};

    let home = Home::new();
    let target = FakeDaemon::new("phone-family");
    target.add_thread("child");
    target.set_features(vec![Capability::ThreadFamilyRetention]);
    home.fakes.add(&target);
    let mut config = home.config();
    config.tailnet = Arc::new(FakeTailnet {
        up: Arc::new(Mutex::new(true)),
        peer: Arc::new(Mutex::new(ME.into())),
    });
    config.tailscale_port = 0;
    let hub = home.start_with(config);
    let window = hub.client();
    let id = window.add_target("phone-family").id;
    window.wait_status(&id, ConnectionStatus::Connected);
    let root = Address::new(&id, &ThreadId::new("root"));
    let child = Address::new(&id, &ThreadId::new("child"));
    let entry = |address: &Address, title: &str, parent: Option<Address>| ThreadFamilyMember {
        address: address.clone(), title: title.into(), parent, instance: InstanceId::new("fixture"),
        store_key: "fixture".into(), native_id: address.as_str().into(), incarnation: "observed".into(),
        revision: Sha256Hex::new("observed"), archived: false, native_scope: address.clone(), blockers: vec![],
    };
    target.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Archive,
        members: vec![entry(&root, "Root", None), entry(&child, "Worker", Some(root.clone()))],
        remote_branches: vec![],
        blockers: vec![],
        windows_host_disk_unmeasured: None,
    });
    let review = || window.call(attach::names::THREAD_FAMILY_FORECAST, json!({
        "root": root, "action": "archive",
    })).unwrap();
    assert!(review()["digest"].is_string());
    set(&window, true);
    let TailscaleAttach::Listening { addresses, .. } = wait_for(&window, "loopback phone attach", |s| matches!(s, TailscaleAttach::Listening { .. })) else { unreachable!() };
    let addr: SocketAddr = addresses[0].parse().unwrap();
    let connect = |lease| {
        let phone = Client { link: HubClient::connect_tcp(addr, || {}).unwrap() };
        phone.call(attach::names::HELLO, json!({ "build": BUILD, "viewLease": lease })).unwrap();
        phone
    };

    let phone = connect("same-phone");
    phone.subscribe(&id, "child");
    assert_eq!(review()["blockers"][0]["address"], child.as_str());
    drop(phone);
    wait_until("the hub has seen that the phone disconnected", || {
        window.call(ext::STATUS, json!({})).unwrap()["remoteClients"] == 0
    });
    let held = review();
    assert!(held["digest"].is_null());
    assert_eq!(held["blockers"][0]["address"], child.as_str());
    assert!(held["blockers"][0]["detail"].as_str().unwrap().contains("lost its connection"));
    let close = |phone: &Client| phone.routed(&id, "thread/unsubscribe", json!({ "threadId": "child" })).unwrap();
    let other = connect("different-phone");
    close(&other);
    assert!(review()["digest"].is_null());
    let reconnected = connect("same-phone");
    close(&reconnected);
    assert!(review()["digest"].is_string());
    assert!(target.family_mutations().is_empty());
    drop(reconnected);
    drop(other);
    drop(window);
    hub.shutdown();
}
