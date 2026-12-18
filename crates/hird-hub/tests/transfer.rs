//! Moving the hub to another machine (docs/15-hub-transfer.md): `hub/transfer/candidates` and
//! `hub/transfer/start` against fake daemons. The release lookup and start-at-login are a fake
//! [`TransferHost`]; nothing is downloaded and the real autostart entry is never touched.

mod support;

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, RunningHub, wait_until};
use hird_hub::client::HubClient;
use hird_hub::protocol::names as ext;
use hird_hub::settings::Settings;
use hird_hub::tailnet::{Tailnet, TailnetPeer, ThisNode};
use hird_hub::transfer::{HubAsset, TransferHost, UNREACHABLE_FIELD, WslService};
use hird_hub::{ExitReason, HubConfig, HubError};
use hird_protocol::attach::{self, HubMoved, HubTransferCandidatesResult, HubTransferProgress, TargetEntry, TargetTransport, hub_transfer};
use hird_protocol::methods::names;
use hird_protocol::rpc::Message;
use hird_protocol::{Capability, TargetId};
use hird_transport::BoxFuture;

const ME: &str = "me@example.com";
/// A release build: a development build cannot move.
const HUB: &str = "0.1.0+1050";

struct FakeTailnet;

impl Tailnet for FakeTailnet {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Ok(ThisNode { addresses: vec![IpAddr::from([127, 0, 0, 1])], login: ME.into() }) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Ok(ME.to_owned()) })
    }
}

#[derive(Default)]
struct FakeHost {
    calls: Mutex<Vec<String>>,
    /// `hird.exe` as WSL sees it: this hub can move into the PC's WSL.
    interop: Option<String>,
    /// Fixture for preparation. None represents a distro that could not be prepared.
    jump: Option<hird_hub::transfer::JumpCandidate>,
}

const ASSET_SHA: &str = "abababababababababababababababababababababababababababababababab";

impl TransferHost for FakeHost {
    fn hub_asset(&self, build: &str, arch: &str) -> Result<HubAsset, String> {
        self.calls.lock().unwrap().push(format!("asset {build} {arch}"));
        Ok(HubAsset { url: format!("https://example.invalid/{}", hird_hub::transfer::hub_asset_name(arch)), sha256: ASSET_SHA.into(), size: 1234 })
    }
    fn stop_autostart(&self) -> Result<(), String> {
        self.calls.lock().unwrap().push("autostart off".into());
        Ok(())
    }
    fn interop_exe(&self) -> Option<String> {
        self.interop.clone()
    }
    fn discover_jump(&self, _setup: hird_hub::transfer::JumpSetup) -> BoxFuture<'static, Result<Vec<hird_hub::transfer::JumpCandidate>, String>> {
        let candidate = self.jump.clone();
        Box::pin(async move { Ok(candidate.into_iter().collect()) })
    }
    fn prepare_jump(&self, setup: hird_hub::transfer::JumpSetup) -> BoxFuture<'static, Result<hird_hub::transfer::PreparedJump, String>> {
        Box::pin(async move {
            let Some(selected) = setup.selected else { return Err("OpenSSH could not be installed in the default distro.".into()) };
            let dir = setup.ssh_dir.join("keys").join(setup.identity);
            std::fs::create_dir_all(&dir).unwrap();
            for file in ["id_ed25519", "id_ed25519.pub", "known_hosts"] {
                std::fs::write(dir.join(file), b"fixture").unwrap();
            }
            Ok(hird_hub::transfer::PreparedJump { distro: selected.distro, user: "tester".into(), default_user: true, addresses: selected.addresses })
        })
    }
    fn install_wsl_service(&self, service: &WslService) -> Result<(), String> {
        let unit = service.unit.lines().find(|l| l.starts_with("ExecStart=")).unwrap_or_default();
        self.calls.lock().unwrap().push(format!("service {} {} {} {unit}", service.distro, service.data_dir, service.op.as_str()));
        Ok(())
    }
}

struct Setup {
    home: Home,
    host: Arc<FakeHost>,
    x: FakeDaemon,
    y: FakeDaemon,
    here: FakeDaemon,
}

fn setup() -> Setup {
    let home = Home::new();
    let x = FakeDaemon::new("x");
    x.set_features(vec![Capability::HubHost]);
    // An older hirdd: no hubHost.
    let y = FakeDaemon::new("y");
    y.set_features(vec![]);
    let here = FakeDaemon::new("here");
    here.set_features(vec![Capability::HubHost]);
    for d in [&x, &y, &here] {
        home.fakes.add(d);
    }
    x.hub_host(|h| h.watch = vec![y.clone(), here.clone()]);
    Setup { home, host: Arc::new(FakeHost::default()), x, y, here }
}

fn config(s: &Setup, build: &str) -> HubConfig {
    let mut config = s.home.config();
    config.build = build.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    config.transfer_host = Some(s.host.clone());
    config
}

fn client(hub: &RunningHub, build: &str) -> Client {
    let c = Client { link: HubClient::connect(&hub.socket).unwrap() };
    c.call(attach::names::HELLO, json!({ "build": build })).expect("hello");
    c
}

fn add(c: &Client, name: &str, transport: &Value) -> TargetEntry {
    let r = c.call(attach::names::TARGETS_ADD, json!({ "name": name, "transport": transport, "enabled": true })).expect("add");
    serde_json::from_value(r["target"].clone()).unwrap()
}

/// x and y over SSH, here local, w a WSL distro.
fn targets(c: &Client) -> (TargetId, TargetId, TargetId, TargetId) {
    let x = add(c, "x", &json!({ "kind": "ssh", "host": "x.example" })).id;
    let y = add(c, "y", &json!({ "kind": "ssh", "host": "y.example" })).id;
    let here = add(c, "here", &json!({ "kind": "local" })).id;
    let w = add(c, "w", &json!({ "kind": "wsl", "distro": "Ubuntu" })).id;
    for id in [&x, &y, &here] {
        c.wait_status(id, attach::ConnectionStatus::Connected);
    }
    (x, y, here, w)
}

fn candidates(c: &Client) -> HubTransferCandidatesResult {
    serde_json::from_value(c.call(attach::names::TRANSFER_CANDIDATES, json!({})).expect("candidates")).unwrap()
}

fn reason(r: &HubTransferCandidatesResult, id: &TargetId) -> Option<String> {
    let c = r.candidates.iter().find(|c| &c.target_id == id).expect("every target is listed");
    assert_eq!(c.eligible, c.reason.is_none());
    c.reason.clone()
}

/// Notifications received so far, kept across calls.
#[derive(Default)]
struct Heard {
    progress: Vec<HubTransferProgress>,
    moved: Vec<HubMoved>,
}

impl Heard {
    fn take(&mut self, c: &Client) {
        for m in c.drain() {
            if let Message::Notification { method, params } = m {
                if method == attach::names::TRANSFER_PROGRESS {
                    self.progress.push(serde_json::from_value(params).unwrap());
                } else if method == attach::names::MOVED {
                    self.moved.push(serde_json::from_value(params).unwrap());
                }
            }
        }
    }
    fn phases(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for p in &self.progress {
            if out.last() != Some(&p.phase.as_str()) {
                out.push(&p.phase);
            }
        }
        out
    }
}

fn confirm_routes(c: &Client, heard: &mut Heard, op: &str, accept: bool) -> String {
    wait_until("the route confirmation", || {
        heard.take(c);
        heard.phases().contains(&hub_transfer::CONFIRM_ROUTES)
    });
    c.call(attach::names::TRANSFER_CONFIRM, json!({ "opId": op, "accept": accept })).unwrap();
    heard.progress.iter().find(|p| p.phase == hub_transfer::CONFIRM_ROUTES).unwrap().message.clone().unwrap()
}

fn calls(d: &FakeDaemon) -> Vec<String> {
    d.hub_host(|h| h.calls.iter().map(|(m, _)| m.clone()).collect())
}

#[test]
fn every_target_is_listed_with_why_it_cannot_take_the_hub() {
    let s = setup();
    let hub = s.home.start_with(config(&s, HUB));
    let c = client(&hub, HUB);
    let (x, y, here, w) = targets(&c);

    let r = candidates(&c);
    assert_eq!(reason(&r, &x), None, "Linux, same Tailscale login, port free, no hub there");
    assert_eq!(reason(&r, &y).as_deref(), Some("Update HIRD on that target first."));
    assert_eq!(reason(&r, &here).as_deref(), Some("This is the hub's own computer."));
    assert_eq!(reason(&r, &w).as_deref(), Some("Only HIRD for Windows can move the hub into WSL."), "this hub has no hird.exe");
    // Only x and here have hubHost; only x was asked (here is ruled out by its transport).
    assert_eq!(calls(&s.x), [names::HUB_HOST_PROBE]);
    assert!(calls(&s.here).is_empty());

    // What the probe says decides.
    s.x.hub_host(|h| {
        let mut p = support::fake_daemon::default_probe();
        p["tailscale"]["login"] = json!("someone@else.com");
        h.probe = Some(p);
    });
    // Another Tailscale login there: still eligible; the confirmation says who phones must be.
    let r = candidates(&c);
    assert_eq!(reason(&r, &x), None);
    let row = r.candidates.iter().find(|c| c.target_id == x).unwrap();
    assert_eq!(row.warning.as_deref(), Some("The hub will accept only devices signed in to Tailscale as someone@else.com; your phone must use that account."));
    s.x.hub_host(|h| {
        let mut p = support::fake_daemon::default_probe();
        p["hubRunning"] = json!(true);
        h.probe = Some(p);
    });
    assert!(reason(&candidates(&c), &x).unwrap().contains("already runs"));

    // A disconnected target: connect it first.
    s.x.set_offline(true);
    c.wait_status(&x, attach::ConnectionStatus::Offline);
    assert_eq!(reason(&candidates(&c), &x).as_deref(), Some("Connect it first."));
    // Asking to move there anyway is refused at once.
    let e = c.call(attach::names::TRANSFER_START, json!({ "opId": "op-1", "targetId": x })).unwrap_err();
    assert_eq!(e.code.as_str(), hub_transfer::codes::NOT_ELIGIBLE);
    hub.shutdown();
}

/// A tailnet whose other machines the test sets (P632).
struct MachinesTailnet(Arc<Mutex<Result<Vec<TailnetPeer>, String>>>);

impl Tailnet for MachinesTailnet {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        FakeTailnet.this_node()
    }
    fn login_of(&self, peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        FakeTailnet.login_of(peer)
    }
    fn machines(&self) -> BoxFuture<'static, Result<Vec<TailnetPeer>, String>> {
        let answer = self.0.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
}

fn peer(name: &str, dns: &str, ip: [u8; 4], tailscale_ssh: bool) -> TailnetPeer {
    TailnetPeer { name: name.into(), dns_name: Some(dns.into()), addresses: vec![IpAddr::from(ip)], os: "linux".into(), tailscale_ssh, node: format!("n{name}") }
}

/// P632: the machines of the hub's tailnet that are not targets yet are listed beside the
/// targets; listing one grants nothing, and the targets are judged exactly as before.
#[test]
fn other_machines_of_the_tailnet_are_listed_and_grant_nothing() {
    let s = setup();
    let machines = Arc::new(Mutex::new(Ok(vec![
        // x is already a target (its SSH host is this machine's MagicDNS name): not listed again.
        peer("x", "x.example", [100, 64, 0, 2], false),
        peer("spare", "spare.tail0.ts.net", [100, 64, 0, 3], true),
    ])));
    let mut cfg = config(&s, HUB);
    cfg.tailnet = Arc::new(MachinesTailnet(machines.clone()));
    let hub = s.home.start_with(cfg);
    let c = Client { link: HubClient::connect(&hub.socket).unwrap() };
    let hello = c.call(attach::names::HELLO, json!({ "build": HUB })).expect("hello");
    assert_eq!(hello["tailnetMachines"], json!(true), "the capability is announced in hub/hello");
    let (x, y, here, w) = targets(&c);

    let r = candidates(&c);
    assert_eq!(reason(&r, &x), None, "eligibility of targets is unchanged");
    assert_eq!(reason(&r, &y).as_deref(), Some("Update HIRD on that target first."));
    assert_eq!(r.candidates.len(), 4, "a tailnet machine is not a candidate: {:?}", [&x, &y, &here, &w]);
    let group = r.tailnet.expect("the tailnet group");
    assert_eq!(group.unavailable, None);
    assert_eq!(group.machines, vec![attach::HubTailnetMachine {
        name: "spare".into(), host: "spare.tail0.ts.net".into(), os: "linux".into(), tailscale_ssh: true, node: "nspare".into(),
    }]);
    // Being on the tailnet grants nothing: there is no target by that name to move to.
    let e = c.call(attach::names::TRANSFER_START, json!({ "opId": "op-tailnet", "targetId": "spare" }));
    assert!(e.is_err(), "no target named spare: {e:?}");
    assert!(calls(&s.x).iter().all(|m| m == names::HUB_HOST_PROBE), "nothing but the probe reached x");

    // Once added as an SSH target with that name, it leaves the group.
    add(&c, "spare", &json!({ "kind": "ssh", "host": "100.64.0.3" }));
    let group = candidates(&c).tailnet.unwrap();
    assert!(group.machines.is_empty(), "named by its address: {group:?}");

    // Tailscale stopped on the hub's computer: the group says why, the targets are still judged.
    *machines.lock().unwrap() = Err("Tailscale is not running on this host (state: Stopped).".into());
    let r = candidates(&c);
    assert_eq!(reason(&r, &x), None);
    assert_eq!(r.tailnet.unwrap().unavailable.as_deref(), Some("Tailscale is not running on this host (state: Stopped)."));
    hub.shutdown();
}

#[test]
fn a_development_build_cannot_move() {
    let s = setup();
    let dev = support::BUILD;
    let hub = s.home.start_with(config(&s, dev));
    let c = client(&hub, dev);
    let (x, ..) = targets(&c);
    assert!(reason(&candidates(&c), &x).unwrap().contains("development build"));
    hub.shutdown();
}

#[test]
fn the_hub_moves_and_lets_go_of_every_target_first() {
    use hird_protocol::{Address, InstanceId, Sha256Hex, ThreadFamilyAction, ThreadFamilyForecastResult, ThreadFamilyMember, ThreadId};

    let s = setup();
    s.x.set_features(vec![Capability::HubHost, Capability::ThreadFamilyRetention]);
    for worker in ["phone-worker", "desktop-worker", "pending-worker"] {
        s.x.add_thread(worker);
    }
    let hub = s.home.start_with(config(&s, HUB));
    let c = client(&hub, HUB);
    let (x, y, here, _w) = targets(&c);
    let observer = client(&hub, HUB);
    let old = Client { link: HubClient::connect(&hub.socket).unwrap() };
    assert!(old.call(attach::names::HELLO, json!({ "build": "0.1.0+1049" })).is_err());
    c.call(ext::SETTINGS_UPDATE, json!({ "tailscaleAttach": true })).unwrap();
    let mut remote_address = None;
    wait_until("the Tailscale listener", || {
        let status = c.call(ext::STATUS, json!({})).unwrap();
        if let Some(address) = status["tailscale"]["addresses"][0].as_str() {
            remote_address = Some(address.parse().unwrap());
        }
        remote_address.is_some()
    });
    let remote = Client { link: HubClient::connect_tcp(remote_address.unwrap(), || {}).unwrap() };
    let signed_in = |socket: &std::path::Path, lease: &str| {
        let window = Client { link: HubClient::connect(socket).unwrap() };
        window.call(attach::names::HELLO, json!({ "build": HUB, "viewLease": lease })).unwrap();
        window
    };
    remote.call(attach::names::HELLO, json!({ "build": HUB, "viewLease": "moved-phone" })).unwrap();
    let desktop = signed_in(&hub.socket, "moved-desktop");
    let address_of = |thread: &str| Address::new(&x, &ThreadId::new(thread));
    let root = address_of("root");
    let member = |thread: &str, parent: Option<Address>| ThreadFamilyMember {
        address: address_of(thread), title: thread.into(), parent, instance: InstanceId::new("fixture"),
        store_key: "fixture".into(), native_id: thread.into(), incarnation: "fixture".into(),
        revision: Sha256Hex::new("fixture"), archived: false, native_scope: address_of(thread), blockers: vec![],
    };
    s.x.set_family_forecast(ThreadFamilyForecastResult {
        root: root.clone(), action: ThreadFamilyAction::Archive,
        members: vec![member("root", None), member("phone-worker", Some(root.clone())), member("desktop-worker", Some(root.clone())), member("pending-worker", Some(root.clone()))],
        remote_branches: vec![], blockers: vec![], windows_host_disk_unmeasured: None,
    });
    let review = |c: &Client| c.call(attach::names::THREAD_FAMILY_FORECAST, json!({ "root": root, "action": "archive" })).unwrap();
    assert!(review(&c)["digest"].is_string());
    remote.subscribe(&x, "phone-worker");
    desktop.subscribe(&x, "desktop-worker");
    let blocked_rows = |review: Value| {
        assert!(review["digest"].is_null(), "{review}");
        let mut addresses = review["blockers"].as_array().unwrap().iter().map(|b| {
            assert_eq!(b["code"], "open_view", "{b}");
            b["address"].as_str().unwrap().to_owned()
        }).collect::<Vec<_>>();
        addresses.sort();
        addresses
    };
    let expected = [address_of("desktop-worker").to_string(), address_of("phone-worker").to_string()];
    assert_eq!(blocked_rows(review(&c)), expected);
    drop(desktop);
    c.call(ext::DRAFTS_PUT, json!({ "key": "k1", "target": here, "threadId": "t1", "text": "half a thought" })).unwrap();
    c.call(ext::UI_STATE_SET, json!({ "key": "collapsed", "value": ["g1"] })).unwrap();
    s.x.hub_host(|h| h.hold_start = true);
    let hub_id = serde_json::from_value::<Value>(c.call(attach::names::HELLO, json!({ "build": HUB })).unwrap()).unwrap()["hubId"].clone();

    // Bad op ids never reach the target.
    assert!(c.call(attach::names::TRANSFER_START, json!({ "opId": "../x", "targetId": x })).is_err());
    assert_eq!(c.call(attach::names::TRANSFER_START, json!({ "opId": "op-1", "targetId": x })).unwrap(), json!({}));
    let late_viewer = signed_in(&hub.socket, "opened-during-transfer");
    late_viewer.subscribe(&x, "phone-worker");
    drop(late_viewer);
    let pending_viewer = signed_in(&hub.socket, "refused-at-cut");
    s.x.hold_thread_open("pending-worker");
    let pending_target = x.clone();
    let pending = std::thread::spawn(move || {
        pending_viewer.routed(&pending_target, names::THREAD_SUBSCRIBE, json!({ "threadId": "pending-worker" }))
    });
    wait_until("the provisional upstream open", || s.x.thread_open_waiting());
    // One at a time.
    let e = c.call(attach::names::TRANSFER_START, json!({ "opId": "op-2", "targetId": x })).unwrap_err();
    assert_eq!(e.code.as_str(), hub_transfer::codes::IN_PROGRESS);

    let mut heard = Heard::default();
    confirm_routes(&c, &mut heard, "op-1", true);
    wait_until("the arming", || calls(&s.x).contains(&names::HUB_HOST_START.to_owned()));
    assert_eq!(pending.join().unwrap().unwrap_err().code.as_str(), hub_transfer::codes::MOVING);
    s.x.release_thread_open();
    for method in [names::THREAD_SUBSCRIBE, names::THREAD_UNSUBSCRIBE] {
        assert_eq!(remote.routed(&x, method, json!({ "threadId": "phone-worker" })).unwrap_err().code.as_str(),
            hub_transfer::codes::MOVING);
    }
    // Handing over: nothing that changes state is taken, reads still are.
    let e = c.call(ext::UI_STATE_SET, json!({ "key": "collapsed", "value": [] })).unwrap_err();
    assert_eq!(e.code.as_str(), hub_transfer::codes::MOVING);
    let e = c.call(attach::names::SHUTDOWN, json!({})).unwrap_err();
    assert_eq!(e.code.as_str(), hub_transfer::codes::MOVING);
    let e = c.call(ext::LOCAL_RETIRE, json!({ "opId": "retire-1" })).unwrap_err();
    assert_eq!(e.code.as_str(), hub_transfer::codes::MOVING);
    c.call(attach::names::TARGETS_LIST, json!({})).expect("reads are served");
    // Every other target was let go before the new hub was armed; x stays.
    assert_eq!(s.x.hub_host(|h| h.connected_at_start.clone()), [("y".to_owned(), false), ("here".to_owned(), false)]);
    assert!(s.x.connected());

    let sequence = calls(&s.x);
    assert_eq!(&sequence[..2], [names::HUB_HOST_PROBE, names::HUB_HOST_INSTALL]);
    assert_eq!(sequence.last().unwrap(), names::HUB_HOST_START);
    assert!(sequence[2..sequence.len() - 1].iter().all(|m| m == names::HUB_HOST_PUT), "{sequence:?}");
    let params = s.x.hub_host(|h| h.calls.clone());
    assert_eq!(params[1].1, json!({ "opId": "op-1", "url": "https://example.invalid/hird-hub-linux-x86_64", "sha256": ASSET_SHA, "size": 1234 }));
    assert_eq!(params.last().unwrap().1, json!({ "opId": "op-1", "armOnClose": true, "startHub": true }));
    assert_eq!(*s.host.calls.lock().unwrap(), [format!("asset {HUB} x86_64")]);

    // The files arrived whole (the fake checked each SHA-256), the live cache first.
    let staged = s.x.hub_host(|h| h.staged.clone());
    let names: Vec<&str> = staged.iter().map(|(n, _)| n.as_str()).collect();
    let puts: Vec<String> = params.iter().filter(|(m, _)| m == names::HUB_HOST_PUT).map(|(_, p)| p["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(puts[0], "data/cache.sqlite");
    assert_eq!(&puts[1..3], ["data/relay.sqlite", "data/drafts.sqlite"]);
    assert_eq!(puts.last().unwrap(), "config/hub.json");
    for name in ["data/cache.sqlite", "data/relay.sqlite", "data/drafts.sqlite", "config/hub.json"] {
        assert!(names.contains(&name), "{name} staged: {names:?}");
    }
    for (name, bytes) in &staged {
        if name.ends_with(".sqlite") {
            assert!(bytes.starts_with(b"SQLite format 3\0"), "{name} is a database");
        }
    }
    // The rewritten settings: x is the new hub's own target, same id; here is not reachable.
    let hub_json = &staged.iter().find(|(n, _)| n == "config/hub.json").unwrap().1;
    let moved: Settings = serde_json::from_slice(hub_json).unwrap();
    assert!(matches!(moved.target(&x).unwrap().transport, TargetTransport::Local(_)));
    assert!(!moved.target(&here).unwrap().enabled);
    assert!(moved.target(&here).unwrap().extra.contains_key(UNREACHABLE_FIELD));
    assert!(moved.target(&y).unwrap().enabled, "an SSH target stays");
    assert!(moved.hub.tailscale_attach, "every client is remote now");
    assert_eq!(json!(moved.hub_id), hub_id);
    assert_eq!(moved.moved_from, [remote_address.unwrap().to_string()]);
    // The draft made before moving went with it.
    let drafts = staged.iter().find(|(n, _)| n == "data/drafts.sqlite").unwrap().1.clone();
    let file = s.home.dir.path().join("drafts-copy.sqlite");
    std::fs::write(&file, drafts).unwrap();
    let copy = hird_hub::drafts::DraftStore::open(&file).unwrap();
    assert_eq!(copy.list().unwrap().len(), 1);

    // Armed: the tombstone, every client told, x closed last, the hub gone.
    s.x.release_start();
    let mut hub = hub;
    let exit = hub.join();
    assert_eq!(exit.reason, ExitReason::Moved);
    heard.take(&c);
    assert_eq!(heard.phases(), [hub_transfer::CHECKING, hub_transfer::CONFIRM_ROUTES, hub_transfer::CHECKING, hub_transfer::INSTALLING, hub_transfer::COPYING, hub_transfer::HANDING_OVER, hub_transfer::MOVED]);
    assert!(heard.progress.iter().all(|p| p.op_id.as_str() == "op-1" && p.target_id == x));
    assert_eq!(heard.moved.len(), 1);
    assert_eq!(heard.moved[0].address, "100.64.0.7:47380");
    assert_eq!(heard.moved[0].host_name, "x");
    assert_eq!(json!(heard.moved[0].via), json!({ "kind": "ssh", "host": "x.example" }), "the PC's window follows over SSH");
    assert_eq!(json!(heard.moved[0].hub_id), hub_id);
    for other in [&observer, &remote, &old] {
        let mut received = Heard::default();
        received.take(other);
        assert_eq!(received.moved, heard.moved);
    }
    let tomb = hird_hub::paths::moved_tombstone(&s.home.paths()).unwrap().expect("tombstone");
    assert_eq!((tomb.address.as_str(), tomb.host_name.as_str()), ("100.64.0.7:47380", "x"));
    assert_eq!(s.host.calls.lock().unwrap().last().map(String::as_str), Some("autostart off"));
    wait_until("x closed", || !s.x.connected());
    assert!(!s.y.connected() && !s.here.connected());
    assert!(!calls(&s.x).contains(&names::HUB_HOST_ABORT.to_owned()));
    assert!(!s.home.paths().data_dir.join("transfer-op-1").exists(), "the local staging is gone");

    // Start the receiving hub with the real staged settings and databases.
    // The still-open phone and disconnected second window are both protected.
    let receiver = Home::new();
    receiver.fakes.add(&s.x);
    receiver.fakes.add(&s.y);
    let paths = receiver.paths();
    for (name, bytes) in &staged {
        let file = match name.as_str() {
            "config/hub.json" => paths.settings_file(),
            path if path.starts_with("data/") => paths.data_dir.join(&path[5..]),
            _ => continue,
        };
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let mut received_config = receiver.config();
    received_config.build = HUB.to_owned();
    received_config.host_name = "x".into();
    received_config.tailnet = Arc::new(FakeTailnet);
    received_config.tailscale_port = 0;
    let received = receiver.start_with(received_config);
    let review_window = client(&received, HUB);
    review_window.wait_status(&x, attach::ConnectionStatus::Connected);
    assert_eq!(blocked_rows(review(&review_window)), expected);
    let close = |viewer: &Client, thread: &str| {
        viewer.routed(&x, names::THREAD_UNSUBSCRIBE, json!({ "threadId": thread })).unwrap();
    };
    close(&review_window, "phone-worker");
    assert_eq!(blocked_rows(review(&review_window)), expected);
    close(&signed_in(&received.socket, "moved-phone"), "phone-worker");
    assert_eq!(blocked_rows(review(&review_window)), expected);
    close(&signed_in(&received.socket, "opened-during-transfer"), "phone-worker");
    assert_eq!(blocked_rows(review(&review_window)), [expected[0].clone()]);
    close(&signed_in(&received.socket, "moved-desktop"), "desktop-worker");
    assert!(review(&review_window)["digest"].is_string());
    assert!(s.x.family_mutations().is_empty());
    received.shutdown();

    // The hub does not start here again until the tombstone is removed.
    match hird_hub::run_hub(config(&s, HUB)) {
        Err(HubError::Moved(t)) => assert_eq!(t, tomb),
        other => panic!("started with a tombstone: {other:?}"),
    }
    assert!(hird_hub::paths::remove_moved_tombstone(&s.home.paths()).unwrap());
    let hub = s.home.start_with(config(&s, HUB));
    hub.shutdown();
}

#[test]
fn a_failure_before_the_hand_over_moves_nothing() {
    let s = setup();
    let hub = s.home.start_with(config(&s, HUB));
    let c = client(&hub, HUB);
    let (x, _y, here, _w) = targets(&c);
    s.x.hub_host(|h| h.fail_put = Some(("data/relay.sqlite".into(), "No space left on device".into())));

    c.call(attach::names::TRANSFER_START, json!({ "opId": "op-1", "targetId": x })).unwrap();
    let mut heard = Heard::default();
    confirm_routes(&c, &mut heard, "op-1", true);
    wait_until("the failure", || {
        heard.take(&c);
        heard.progress.iter().any(|p| p.phase == hub_transfer::FAILED)
    });
    let failed = heard.progress.iter().find(|p| p.phase == hub_transfer::FAILED).unwrap();
    assert!(failed.message.as_deref().unwrap().contains("No space left on device"), "{failed:?}");
    assert!(heard.phases().contains(&hub_transfer::HANDING_OVER), "it failed while handing over");
    // Staging discarded on x, the other targets back, no tombstone, start-at-login untouched.
    wait_until("the abort", || calls(&s.x).last().map(String::as_str) == Some(names::HUB_HOST_ABORT));
    assert_eq!(s.x.hub_host(|h| h.calls.last().unwrap().1.clone()), json!({ "opId": "op-1" }));
    assert!(!calls(&s.x).contains(&names::HUB_HOST_START.to_owned()));
    c.wait_status(&here, attach::ConnectionStatus::Connected);
    wait_until("here reconnected", || s.here.connected());
    assert!(s.x.connected(), "x was never let go");
    assert!(hird_hub::paths::moved_tombstone(&s.home.paths()).unwrap().is_none());
    assert!(!s.host.calls.lock().unwrap().iter().any(|c| c == "autostart off"));
    assert!(heard.moved.is_empty());
    // The hub carries on, and never tries again by itself.
    c.call(ext::UI_STATE_SET, json!({ "key": "collapsed", "value": [] })).expect("state changes are taken again");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(calls(&s.x).iter().filter(|m| *m == names::HUB_HOST_PROBE).count(), 1);
    wait_until("the local staging removed", || !s.home.paths().data_dir.join("transfer-op-1").exists());
    hub.shutdown();
}

/// Into this PC's own WSL (docs/15-hub-transfer.md#into-this-pcs-wsl-p416): a distro with
/// systemd takes the hub; `hirdd` there only places the files, the hub's system service is
/// set up from Windows, and the PC's Windows target stays reachable through interop.
#[test]
fn the_hub_moves_into_this_pcs_wsl() {
    let home = Home::new();
    let here = FakeDaemon::new("here");
    here.set_features(vec![Capability::HubHost]);
    let ubuntu = FakeDaemon::new("ubuntu");
    ubuntu.set_features(vec![Capability::HubHost]);
    let debian = FakeDaemon::new("debian");
    debian.set_features(vec![Capability::HubHost]);
    for d in [&here, &ubuntu, &debian] {
        home.fakes.add(d);
    }
    let wsl_probe = |ip: &str, systemd: bool| {
        let mut p = support::fake_daemon::default_probe();
        p["tailscale"]["ips"] = json!([ip]);
        p["wsl"] = json!({ "distro": "Ubuntu", "service": {
            "systemd": systemd, "user": "dev", "uid": 1000, "dataDir": "/home/dev/.local/share/hird",
            "environment": ["HOME=/home/dev", "HIRD_RUNTIME_DIR=/run/user/1000/hird"],
        } });
        p
    };
    // Ubuntu runs tailscaled itself; Debian only sees Windows' Tailscale (mirrored networking).
    ubuntu.hub_host(|h| h.probe = Some(wsl_probe("100.64.0.9", true)));
    debian.hub_host(|h| h.probe = Some(wsl_probe("127.0.0.1", true)));
    let fedora = FakeDaemon::new("fedora");
    fedora.set_features(vec![Capability::HubHost]);
    home.fakes.add(&fedora);
    fedora.hub_host(|h| h.probe = Some(wsl_probe("100.64.0.10", false)));
    let exe = "/mnt/c/Users/me/AppData/Local/Programs/HIRD/hird.exe";
    let host = Arc::new(FakeHost { interop: Some(exe.into()), ..FakeHost::default() });
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    config.transfer_host = Some(host.clone());
    let hub = home.start_with(config.clone());
    let c = client(&hub, HUB);
    let here_id = add(&c, "here", &json!({ "kind": "local" })).id;
    let w = add(&c, "ubuntu", &json!({ "kind": "wsl", "distro": "Ubuntu", "user": "dev" })).id;
    let d = add(&c, "debian", &json!({ "kind": "wsl", "distro": "Debian" })).id;
    let f = add(&c, "fedora", &json!({ "kind": "wsl", "distro": "Fedora" })).id;
    for id in [&here_id, &w, &d, &f] {
        c.wait_status(id, attach::ConnectionStatus::Connected);
    }

    let r = candidates(&c);
    assert_eq!(reason(&r, &w), None, "its own Tailscale node, same login");
    // Debian only sees Windows' Tailscale: eligible, but phones cannot reach a hub there.
    assert_eq!(reason(&r, &d), None);
    let row = r.candidates.iter().find(|c| c.target_id == d).unwrap();
    assert_eq!(row.warning.as_deref(), Some("The phone can't reach the hub there until Tailscale runs on debian."));
    assert_eq!(reason(&r, &here_id).as_deref(), Some("This is the hub's own computer."));
    // The hub runs there as a system service: no systemd, no hub.
    assert!(reason(&r, &f).unwrap().contains("systemd is off there"), "{:?}", reason(&r, &f));

    c.call(attach::names::TRANSFER_START, json!({ "opId": "op-w", "targetId": w })).unwrap();
    let mut hub = hub;
    let exit = hub.join();
    assert_eq!(exit.reason, ExitReason::Moved);

    // `hirdd` in the distro only places the files: the hub's system service starts the hub.
    let params = ubuntu.hub_host(|h| h.calls.clone());
    assert_eq!(params.last().unwrap(), &(names::HUB_HOST_START.to_owned(), json!({ "opId": "op-w", "armOnClose": true, "startHub": false })));
    // The service's install first (it waits for this hub to exit and for the files to be
    // placed), then the tombstone; this PC's start-at-login of the hub goes: nothing on
    // Windows starts or keeps the hub in WSL.
    assert_eq!(
        *host.calls.lock().unwrap(),
        [
            format!("asset {HUB} x86_64"),
            r#"service Ubuntu /home/dev/.local/share/hird op-w ExecStart=:"/home/dev/.local/share/hird/bin/hird" hub"#.into(),
            "autostart off".into()
        ]
    );
    let tomb = hird_hub::paths::moved_tombstone(&home.paths()).unwrap().expect("tombstone");
    assert_eq!(tomb.address, "100.64.0.9:47380", "the distro's own Tailscale address");
    assert_eq!(tomb.wsl_distro.as_deref(), Some("Ubuntu"));
    assert_eq!(json!(tomb.via), json!({ "kind": "wsl", "distro": "Ubuntu", "user": "dev" }), "the window reaches it through wsl.exe");

    // The new hub's settings: the distro is its own computer, the other distro stays a WSL
    // target (wsl.exe through interop), and Windows is reached through hird.exe.
    let staged = ubuntu.hub_host(|h| h.staged.clone());
    let moved: Settings = serde_json::from_slice(&staged.iter().find(|(n, _)| n == "config/hub.json").unwrap().1).unwrap();
    assert!(matches!(moved.target(&w).unwrap().transport, TargetTransport::Local(_)));
    assert!(matches!(&moved.target(&d).unwrap().transport, TargetTransport::Wsl(t) if t.distro == "Debian"));
    match &moved.target(&here_id).unwrap().transport {
        TargetTransport::WindowsInterop(t) => assert_eq!(t.exe, exe),
        other => panic!("{other:?}"),
    }
    for id in [&w, &d, &here_id] {
        let t = moved.target(id).unwrap();
        assert!(t.enabled && !t.extra.contains_key(UNREACHABLE_FIELD), "{id}");
    }
    wait_until("ubuntu closed", || !ubuntu.connected());
    assert!(!here.connected() && !debian.connected());
}

/// To this PC's Windows (docs/15-hub-transfer.md#to-this-pcs-windows), from a hub in its WSL:
/// HIRD is installed there, so nothing is downloaded; Tailscale does not run there, and the
/// move goes ahead anyway (phones wait for it); the window attaches over the local socket.
#[test]
fn the_hub_moves_to_this_pcs_windows_without_tailscale() {
    let home = Home::new();
    let windows = FakeDaemon::new("windows");
    windows.set_features(vec![Capability::HubHost]);
    let old = FakeDaemon::new("old");
    old.set_features(vec![Capability::HubHost]);
    for d in [&windows, &old] {
        home.fakes.add(d);
    }
    let probe = |build: Option<&str>| {
        let mut p = support::fake_daemon::default_probe();
        p["os"] = json!("win32");
        p["tailscale"] = json!({ "running": false, "ips": [] });
        p["portFree"] = json!(false);
        if let Some(b) = build {
            p["hubBuild"] = json!(b);
        }
        p
    };
    windows.hub_host(|h| h.probe = Some(probe(None)));
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    // The Linux hub has no release lookup: Windows needs none.
    config.transfer_host = None;
    let hub = home.start_with(config);
    let c = client(&hub, HUB);
    let own = add(&c, "old", &json!({ "kind": "local" })).id;
    let w = add(&c, "windows", &json!({ "kind": "windowsInterop", "exe": "/mnt/c/HIRD/hird.exe" })).id;
    for id in [&own, &w] {
        c.wait_status(id, attach::ConnectionStatus::Connected);
    }
    assert_eq!(reason(&candidates(&c), &w).as_deref(), Some("Install HIRD on windows first."));
    windows.hub_host(|h| h.probe = Some(probe(Some("0.1.0+1"))));
    assert!(reason(&candidates(&c), &w).unwrap().contains("install the same build there first"));
    windows.hub_host(|h| h.probe = Some(probe(Some(HUB))));
    let r = candidates(&c);
    assert_eq!(reason(&r, &w), None, "Tailscale never decides");
    assert_eq!(r.candidates.iter().find(|c| c.target_id == w).unwrap().warning.as_deref(), Some("The phone can't reach the hub there until Tailscale runs on windows."));

    c.call(attach::names::TRANSFER_START, json!({ "opId": "op-win", "targetId": w })).unwrap();
    let mut heard = Heard::default();
    let in_wsl = hird_hub::transfer::running_in_wsl() && std::env::var("WSL_DISTRO_NAME").is_ok_and(|d| !d.is_empty());
    if !in_wsl {
        confirm_routes(&c, &mut heard, "op-win", true);
    }
    let mut hub = hub;
    assert_eq!(hub.join().reason, ExitReason::Moved);
    heard.take(&c);
    let calls: Vec<String> = windows.hub_host(|h| h.calls.iter().map(|(m, _)| m.clone()).collect());
    assert!(!calls.contains(&names::HUB_HOST_INSTALL.to_owned()), "HIRD is installed there: {calls:?}");
    let params = windows.hub_host(|h| h.calls.clone());
    assert_eq!(params.last().unwrap().1, json!({ "opId": "op-win", "armOnClose": true, "startHub": true }));
    assert!(!heard.phases().contains(&hub_transfer::INSTALLING));
    assert_eq!(heard.moved.len(), 1);
    assert_eq!(heard.moved[0].address, "", "phones cannot follow until Tailscale runs there");
    assert_eq!(json!(heard.moved[0].via), json!({ "kind": "local" }), "the window attaches over the local socket");
    let tomb = hird_hub::paths::moved_tombstone(&home.paths()).unwrap().expect("tombstone");
    assert_eq!(tomb.address, "");

    let staged = windows.hub_host(|h| h.staged.clone());
    let moved: Settings = serde_json::from_slice(&staged.iter().find(|(n, _)| n == "config/hub.json").unwrap().1).unwrap();
    assert!(matches!(moved.target(&w).unwrap().transport, TargetTransport::Local(_)));
    // This hub's own computer: its distro again when it runs in WSL, else out of reach.
    let own_there = moved.target(&own).unwrap();
    if in_wsl {
        assert!(matches!(&own_there.transport, TargetTransport::Wsl(t) if Some(t.distro.clone()) == std::env::var("WSL_DISTRO_NAME").ok()));
        assert!(own_there.enabled);
    } else {
        assert!(!own_there.enabled && own_there.extra.contains_key(UNREACHABLE_FIELD));
    }
}

#[test]
fn remote_move_checks_each_hop_before_staging_hub_data_and_waits_for_exact_losses() {
    let mut s = setup();
    s.host = Arc::new(FakeHost {
        interop: Some("/mnt/c/HIRD/hird.exe".into()),
        jump: Some(hird_hub::transfer::JumpCandidate { distro: "Ubuntu".into(), addresses: vec!["100.64.8.4".parse().unwrap()], host_key: "fixture".into() }),
        ..FakeHost::default()
    });
    s.x.set_features(vec![Capability::HubHost, Capability::HubHostRoutes]);
    s.x.hub_host(|h| {
        h.fail_route = Some(("Debian".into(), "WSL interop refused this user".into()));
        h.hold_start = true;
    });
    let mut hub = s.home.start_with(config(&s, HUB));
    let c = client(&hub, HUB);
    let (x, _, here, ubuntu) = targets(&c);
    let debian = add(&c, "Debian work", &json!({ "kind": "wsl", "distro": "Debian", "user": "work" })).id;
    c.call(attach::names::TRANSFER_START, json!({ "opId": "route-1", "targetId": x })).unwrap();
    let mut heard = Heard::default();
    wait_until("a route decision", || {
        heard.take(&c);
        heard.phases().contains(&hub_transfer::CONFIRM_ROUTES)
    });
    assert!(!calls(&s.x).contains(&names::HUB_HOST_INSTALL.to_owned()));
    assert!(!calls(&s.x).contains(&names::HUB_HOST_START.to_owned()));
    assert!(hird_hub::paths::moved_tombstone(&s.home.paths()).unwrap().is_none());
    assert!(c.call(attach::names::TRANSFER_CONFIRM, json!({ "opId": "different", "accept": true })).is_err());
    let losses = confirm_routes(&c, &mut heard, "route-1", true);
    assert_eq!(losses.lines().filter(|line| line.starts_with('•')).collect::<Vec<_>>(), ["• Debian work — WSL interop refused this user"]);
    wait_until("the hand-over", || calls(&s.x).contains(&names::HUB_HOST_START.to_owned()));
    let settings: Settings = s.x.hub_host(|h| {
        let data = &h.staged.iter().find(|(name, _)| name == "config/hub.json").unwrap().1;
        serde_json::from_slice(data).unwrap()
    });
    assert!(settings.target(&ubuntu).unwrap().enabled);
    assert!(settings.target(&here).unwrap().enabled);
    let lost = settings.target(&debian).unwrap();
    assert!(!lost.enabled);
    assert_eq!(lost.extra[UNREACHABLE_FIELD], "WSL interop refused this user");
    assert_eq!(lost.extra["movedTo"], "x");
    assert_eq!(calls(&s.x).iter().filter(|method| method.as_str() == names::HUB_HOST_CHECK_ROUTE).count(), 3);
    s.x.release_start();
    wait_until("the move", || {
        heard.take(&c);
        !heard.moved.is_empty()
    });
    hub.join();
}

#[test]
fn failed_preflight_can_be_cancelled_without_installing_or_moving() {
    let mut s = setup();
    Arc::get_mut(&mut s.host).unwrap().interop = Some("/mnt/c/HIRD/hird.exe".into());
    s.x.set_features(vec![Capability::HubHost, Capability::HubHostRoutes]);
    let hub = s.home.start_with(config(&s, HUB));
    let c = client(&hub, HUB);
    let (x, _, here, _) = targets(&c);
    c.call(attach::names::TRANSFER_START, json!({ "opId": "route-2", "targetId": x })).unwrap();
    let mut heard = Heard::default();
    let losses = confirm_routes(&c, &mut heard, "route-2", false);
    assert!(losses.contains("OpenSSH could not be installed in the default distro."));
    wait_until("the abort", || calls(&s.x).last().is_some_and(|m| m == names::HUB_HOST_ABORT));
    assert_eq!(calls(&s.x), [names::HUB_HOST_PROBE, names::HUB_HOST_ABORT]);
    assert!(hird_hub::paths::moved_tombstone(&s.home.paths()).unwrap().is_none());
    c.wait_status(&here, attach::ConnectionStatus::Connected);
    hub.shutdown();
}
