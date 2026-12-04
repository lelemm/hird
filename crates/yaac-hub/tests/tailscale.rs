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
    assert!(held["blockers"][0]["detail"].as_str().unwrap().contains("stops blocking in 60 min"));
    let close = |phone: &Client| phone.routed(&id, "thread/unsubscribe", json!({ "threadId": "child" })).unwrap();
    let other = connect("different-phone");
    close(&other);
    assert!(review()["digest"].is_null());
    let reconnected = connect("same-phone");
    close(&reconnected);
    assert!(review()["digest"].is_string());

    // A replacement connection can restore the same view before the old
    // socket closes. Dropping the old socket must not recreate a lost claim.
    reconnected.subscribe(&id, "child");
    let replacement = connect("same-phone");
    replacement.subscribe(&id, "child");
    assert_eq!(review()["blockers"][0]["address"], child.as_str());
    drop(reconnected);
    wait_until("the replaced phone connection closed", || {
        window.call(ext::STATUS, json!({})).unwrap()["remoteClients"] == 2
    });
    assert!(review()["digest"].is_null());
    close(&replacement);
    assert!(review()["digest"].is_string());
    assert!(target.family_mutations().is_empty());
    drop(replacement);
    drop(other);
    drop(window);
    hub.shutdown();
}

const VIEW_TARGET: &str = "viewer-fixture";

fn viewer_fixture_target(id: &yaac_protocol::TargetId) -> support::FakeDaemon {
    use yaac_protocol::{
        Address, Capability, InstanceId, Sha256Hex, ThreadFamilyAction, ThreadFamilyForecastResult,
        ThreadFamilyMember, ThreadId,
    };

    let target = support::FakeDaemon::new(VIEW_TARGET);
    target.set_features(vec![Capability::ThreadFamilyRetention]);
    for row in ["phone-worker", "window-worker"] {
        target.add_thread(row);
    }
    let root = Address::new(id, &ThreadId::new("retention-root"));
    let entry = |thread: &str, parent: Option<Address>| {
        let address = Address::new(id, &ThreadId::new(thread));
        ThreadFamilyMember {
            address: address.clone(),
            title: thread.into(),
            parent,
            instance: InstanceId::new("fixture"),
            store_key: "fixture".into(),
            native_id: thread.into(),
            incarnation: "observed".into(),
            revision: Sha256Hex::new("observed"),
            archived: false,
            native_scope: address,
            blockers: vec![],
        }
    };
    target.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(),
        action: ThreadFamilyAction::Archive,
        members: vec![
            entry("retention-root", None),
            entry("phone-worker", Some(root.clone())),
            entry("window-worker", Some(root)),
        ],
        remote_branches: vec![],
        blockers: vec![],
        windows_host_disk_unmeasured: None,
    });
    target
}

fn viewer_config(config: &mut yaac_hub::HubConfig) {
    config.tailnet = Arc::new(FakeTailnet {
        up: Arc::new(Mutex::new(true)),
        peer: Arc::new(Mutex::new(ME.into())),
    });
    config.tailscale_port = 0;
}

fn viewer_link(socket: &std::path::Path, lease: &str) -> Client {
    let window = Client {
        link: HubClient::connect(socket).unwrap(),
    };
    window
        .call(
            attach::names::HELLO,
            json!({ "build": BUILD, "viewLease": lease }),
        )
        .unwrap();
    window
}

fn phone_link(local: &Client, lease: &str) -> Client {
    let TailscaleAttach::Listening { addresses, .. } =
        wait_for(local, "fixture phone listener", |s| {
            matches!(s, TailscaleAttach::Listening { .. })
        })
    else {
        unreachable!()
    };
    let phone = Client {
        link: HubClient::connect_tcp(addresses[0].parse().unwrap(), || {}).unwrap(),
    };
    phone
        .call(
            attach::names::HELLO,
            json!({ "build": BUILD, "viewLease": lease }),
        )
        .unwrap();
    phone
}

fn viewer_blockers(window: &Client, id: &yaac_protocol::TargetId, expected: &[&str]) {
    let review = window
        .call(
            attach::names::THREAD_FAMILY_FORECAST,
            json!({
                "root": format!("{id}/retention-root"), "action": "archive",
            }),
        )
        .unwrap();
    assert_eq!(
        review["digest"].is_string(),
        expected.is_empty(),
        "{review}"
    );
    let blocked: Vec<_> = review["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|blocker| {
            assert_eq!(blocker["code"], "open_view");
            blocker["address"]
                .as_str()
                .unwrap()
                .split_once('/')
                .unwrap()
                .1
        })
        .collect();
    assert_eq!(blocked, expected);
}

fn seed_viewer_home(home: &Home) -> (yaac_protocol::TargetId, support::FakeDaemon) {
    // Create the stable target ID first, before installing the evidence for its branch.
    let hub = home.start();
    let window = hub.client();
    let id = window.add_target(VIEW_TARGET).id;
    window
        .call(ext::SETTINGS_UPDATE, json!({ "tailscaleAttach": true }))
        .unwrap();
    drop(window);
    hub.shutdown();
    let target = viewer_fixture_target(&id);
    home.fakes.add(&target);
    (id, target)
}

#[test]
fn disconnected_phone_and_window_claims_are_reconciled_after_clean_restart() {
    use yaac_protocol::attach::ConnectionStatus;
    let home = Home::new();
    let (id, target) = seed_viewer_home(&home);
    let start = || {
        let mut config = home.config();
        viewer_config(&mut config);
        home.start_with(config)
    };
    let hub = start();
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &[]);

    let phone = phone_link(&window, "retained-phone");
    let viewer = viewer_link(&hub.socket, "retained-window");
    phone.subscribe(&id, "phone-worker");
    viewer.subscribe(&id, "window-worker");
    drop(phone);
    drop(viewer);
    wait_until("the phone disconnected", || {
        window.call(ext::STATUS, json!({})).unwrap()["remoteClients"] == 0
    });
    viewer_blockers(&window, &id, &["phone-worker", "window-worker"]);
    drop(window);
    hub.shutdown();

    let hub = start();
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &["phone-worker", "window-worker"]);
    let other = phone_link(&window, "some-other-phone");
    other
        .routed(
            &id,
            "thread/unsubscribe",
            json!({ "threadId": "phone-worker" }),
        )
        .unwrap();
    viewer_blockers(&window, &id, &["phone-worker", "window-worker"]);
    let phone = phone_link(&window, "retained-phone");
    phone
        .routed(
            &id,
            "thread/unsubscribe",
            json!({ "threadId": "phone-worker" }),
        )
        .unwrap();
    viewer_blockers(&window, &id, &["window-worker"]);
    let viewer = viewer_link(&hub.socket, "retained-window");
    viewer.subscribe(&id, "window-worker");
    viewer_blockers(&window, &id, &["window-worker"]);
    viewer
        .routed(
            &id,
            "thread/unsubscribe",
            json!({ "threadId": "window-worker" }),
        )
        .unwrap();
    viewer_blockers(&window, &id, &[]);
    assert!(target.family_mutations().is_empty());
    drop((other, phone, viewer, window));
    hub.shutdown();

    // Release itself is durable as well.
    let hub = start();
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &[]);
    drop(window);
    hub.shutdown();
}

#[test]
fn serve_viewer_crash_fixture() {
    let Some(dir) = std::env::var_os("YAAC_VIEW_FIXTURE_DIRECTORY") else {
        return;
    };
    let id = yaac_protocol::TargetId::new(std::env::var("YAAC_VIEW_FIXTURE_TARGET").unwrap());
    let target = viewer_fixture_target(&id);
    let connectors = support::Fakes::default();
    connectors.add(&target);
    let mut config = yaac_hub::HubConfig::new(
        BUILD,
        yaac_hub::paths::HubPaths::under(std::path::Path::new(&dir)),
        Arc::new(connectors),
    );
    viewer_config(&mut config);
    config.handle_signals = false;
    yaac_hub::run_hub(config).unwrap();
}

#[test]
fn crash_before_the_phone_and_second_window_disconnect_still_preserves_their_claims() {
    use yaac_protocol::attach::ConnectionStatus;
    struct Process(std::process::Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let home = Home::new();
    let (id, target) = seed_viewer_home(&home);
    let mut child = Process(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "serve_viewer_crash_fixture", "--nocapture"])
            .env("YAAC_VIEW_FIXTURE_DIRECTORY", home.dir.path())
            .env("YAAC_VIEW_FIXTURE_TARGET", id.as_str())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let socket = home.paths().socket();
    wait_until("the disposable crash hub started", || {
        HubClient::connect(&socket).is_ok()
    });
    let window = viewer_link(&socket, "primary");
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &[]);
    let phone = phone_link(&window, "active-phone");
    let viewer = viewer_link(&socket, "active-window");
    phone.subscribe(&id, "phone-worker");
    viewer.subscribe(&id, "window-worker");
    viewer_blockers(&window, &id, &["phone-worker", "window-worker"]);

    // Kill only this test's own hub while the phone and window are still connected.
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    drop((phone, viewer, window));

    let mut config = home.config();
    viewer_config(&mut config);
    let hub = home.start_with(config);
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &["phone-worker", "window-worker"]);
    let phone = phone_link(&window, "active-phone");
    phone
        .routed(
            &id,
            "thread/unsubscribe",
            json!({ "threadId": "phone-worker" }),
        )
        .unwrap();
    viewer_blockers(&window, &id, &["window-worker"]);
    let viewer = viewer_link(&hub.socket, "active-window");
    viewer
        .routed(
            &id,
            "thread/unsubscribe",
            json!({ "threadId": "window-worker" }),
        )
        .unwrap();
    viewer_blockers(&window, &id, &[]);
    assert!(target.family_mutations().is_empty());
    drop((phone, viewer, window));
    hub.shutdown();
}

#[test]
fn a_refused_phone_open_never_protects_a_worker_after_restart() {
    use yaac_protocol::attach::ConnectionStatus;
    let home = Home::new();
    let (id, target) = seed_viewer_home(&home);
    target.remove_thread("phone-worker");
    let mut config = home.config();
    viewer_config(&mut config);
    let hub = home.start_with(config.clone());
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    let phone = phone_link(&window, "refused-phone");
    assert_eq!(phone.routed(&id, "thread/subscribe", json!({ "threadId": "phone-worker" }))
        .unwrap_err().code.as_str(), "thread_not_found");
    drop(phone);
    target.add_thread("phone-worker");
    viewer_blockers(&window, &id, &[]);
    drop(window);
    hub.shutdown();

    let hub = home.start_with(config);
    let window = hub.client();
    window.wait_status(&id, ConnectionStatus::Connected);
    viewer_blockers(&window, &id, &[]);
    assert!(target.family_mutations().is_empty());
    drop(window);
    hub.shutdown();
}
