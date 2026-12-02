//! `hub/update/request` (frozen; docs/install.md#updating-from-the-phone): a phone newer than
//! the hub asks for its build to be installed on the hub's computer. Accepted despite the
//! build mismatch, on every attach route, only for a newer published build, once per request.
//! The installer here is a fake: nothing is downloaded or run.

mod support;

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, wait_until};
use yaac_hub::client::HubClient;
use yaac_hub::host_update::{HostInstaller, HostRelease};
use yaac_hub::protocol::{StatusResult, TailscaleAttach, names as ext};
use yaac_hub::tailnet::{Tailnet, ThisNode};
use yaac_protocol::attach::{self, ConnectionStatus, HostUpdateProgress, host_update};
use yaac_protocol::rpc::Message;
use yaac_transport::BoxFuture;

const ME: &str = "me@example.com";
/// The hub's build: a release build, so newer ones can be asked for.
const HUB: &str = "0.1.0+1050";
const PHONE: &str = "0.1.0+1060";

struct FakeTailnet;

impl Tailnet for FakeTailnet {
    fn this_node(&self) -> BoxFuture<'static, Result<ThisNode, String>> {
        Box::pin(async { Ok(ThisNode { addresses: vec![IpAddr::from([127, 0, 0, 1])], login: ME.into() }) })
    }
    fn login_of(&self, _peer: IpAddr) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Ok(ME.to_owned()) })
    }
}

/// Publishes only [`PHONE`]; records every step it was asked to do.
#[derive(Default)]
struct FakeInstaller {
    calls: Mutex<Vec<String>>,
    /// The download fails with this.
    fail_download: Mutex<Option<String>>,
    wsl_targets: Option<(FakeDaemon, FakeDaemon)>,
    fail_install: Mutex<Option<String>>,
    /// A Linux hub run by systemd (P453): restarts itself, and a window here may ask.
    service: bool,
}

impl HostInstaller for FakeInstaller {
    fn updates_wsl_hub(&self) -> bool { self.wsl_targets.is_some() }
    fn restarts_hub(&self) -> bool { self.service || self.updates_wsl_hub() }

    fn find(&self, build: &str) -> Result<HostRelease, String> {
        self.calls.lock().unwrap().push(format!("find {build}"));
        if build == PHONE { Ok(HostRelease { build: build.into(), size: 1000, detail: Box::new(()) }) } else { Err(format!("There is no published release of YAAC {build}.")) }
    }
    fn download(&self, release: &HostRelease, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("download {}", release.build));
        if let Some(e) = self.fail_download.lock().unwrap().take() {
            return Err(e);
        }
        progress(0, 1000);
        progress(1000, 1000);
        Ok(())
    }
    fn install(&self, release: &HostRelease) -> Result<(), String> {
        if let Some((windows, linux)) = &self.wsl_targets {
            wait_until("the Windows target bridge closed", || !windows.connected());
            assert!(linux.connected(), "the Linux target stays connected until restart");
        }
        self.calls.lock().unwrap().push(format!("install {}", release.build));
        self.fail_install.lock().unwrap().take().map_or(Ok(()), Err)
    }
    fn install_op(&self, release: &HostRelease, op: &yaac_protocol::OpId) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("op {}", op.as_str()));
        self.install(release)
    }
}

fn listen(local: &Client) -> SocketAddr {
    local.call(ext::SETTINGS_UPDATE, json!({ "tailscaleAttach": true })).expect("settings update");
    let mut addr = None;
    wait_until("the Tailscale listener", || {
        let status: StatusResult = serde_json::from_value(local.call(ext::STATUS, json!({})).unwrap()).unwrap();
        if let TailscaleAttach::Listening { addresses, .. } = status.tailscale {
            addr = addresses.first().and_then(|a| a.parse().ok());
        }
        addr.is_some()
    });
    addr.unwrap()
}

fn hello(link: HubClient, build: &str) -> (Client, Result<Value, yaac_protocol::rpc::ErrorObject>) {
    let c = Client { link };
    let r = c.call(attach::names::HELLO, json!({ "build": build }));
    (c, r)
}

fn request(c: &Client, build: &str, op: &str) -> Result<Value, yaac_protocol::rpc::ErrorObject> {
    c.call(attach::names::UPDATE_REQUEST, json!({ "build": build, "opId": op }))
}

fn progress(c: &Client) -> Vec<HostUpdateProgress> {
    c.drain().into_iter().filter_map(|m| match m {
        Message::Notification { method, params } if method == attach::names::UPDATE_PROGRESS => serde_json::from_value(params).ok(),
        _ => None,
    }).collect()
}

fn code(r: Result<Value, yaac_protocol::rpc::ErrorObject>) -> String {
    r.expect_err("refused").code.as_str().to_owned()
}

#[test]
fn a_newer_phone_updates_the_pc_once_and_nothing_else_gets_through() {
    let home = Home::new();
    let installer = Arc::new(FakeInstaller::default());
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    config.host_installer = Some(installer.clone());
    let hub = home.start_with(config);
    // The window on the PC: the hub's own build.
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), HUB);
    hi.expect("the window attaches");
    let addr = listen(&window);

    // The phone is newer: its hello is accepted, every ordinary method refused…
    let (phone, hi) = hello(HubClient::connect_tcp(addr, || {}).unwrap(), PHONE);
    assert_eq!(hi.expect("a newer client's hello is answered")["build"], HUB);
    assert!(phone.call(attach::names::TARGETS_LIST, json!({})).is_err(), "mismatched: nothing else is served");
    // …and the update request is not, but never for the same build, an older one, or a non-release.
    for (build, why) in [(HUB, "the same build"), ("0.1.0+1049", "a downgrade"), ("0.1.0+dev.ab", "a development build"), ("0.1.0/x+1070", "a tag that is not one")] {
        assert_eq!(code(request(&phone, build, "op-bad")), host_update::codes::NOT_NEWER, "{why}");
    }
    // Newer, but never published: refused after asking, nothing downloaded.
    assert_eq!(code(request(&phone, "0.1.0+1070", "op-unknown")), host_update::codes::UNAVAILABLE);
    assert_eq!(*installer.calls.lock().unwrap(), ["find 0.1.0+1070"]);

    // A download that fails is reported, and not tried again by the hub.
    *installer.fail_download.lock().unwrap() = Some("the download does not match the release's SHA-256".into());
    let r = request(&phone, PHONE, "op-1").expect("accepted");
    assert_eq!(r, json!({ "build": PHONE, "size": 1000 }));
    let mut seen = Vec::new();
    wait_until("the failure", || {
        seen.extend(progress(&phone));
        seen.iter().any(|p| p.phase == host_update::FAILED)
    });
    assert!(seen.last().unwrap().message.as_deref().unwrap().contains("SHA-256"));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(*installer.calls.lock().unwrap(), ["find 0.1.0+1070", "find 0.1.0+1060", "download 0.1.0+1060"], "one request, one attempt");

    // The next tap is a new request: downloaded, verified, the installer started once.
    progress(&window);
    request(&phone, PHONE, "op-2").expect("accepted");
    let mut seen = Vec::new();
    wait_until("installing", || {
        seen.extend(progress(&phone));
        seen.iter().any(|p| p.phase == host_update::INSTALLING)
    });
    let phases: Vec<&str> = seen.iter().map(|p| p.phase.as_str()).collect();
    assert_eq!(phases.first(), Some(&host_update::CHECKING));
    assert!(phases.contains(&host_update::DOWNLOADING), "{phases:?}");
    assert!(seen.iter().all(|p| p.op_id.as_str() == "op-2" && p.build == PHONE));
    assert_eq!(installer.calls.lock().unwrap().last().map(String::as_str), Some("install 0.1.0+1060"));
    // The window on the PC heard it too, before the installer closes it.
    let mut heard = Vec::new();
    wait_until("the window's notice", || {
        heard.extend(progress(&window));
        heard.iter().any(|p| p.phase == host_update::INSTALLING)
    });
    // Once the installer runs, nothing else is taken.
    assert_eq!(code(request(&phone, PHONE, "op-3")), host_update::codes::IN_PROGRESS);
    assert_eq!(code(window.call(ext::LOCAL_RETIRE, json!({ "opId": "retire-1" }))), host_update::codes::IN_PROGRESS);
    assert_eq!(yaac_hub::autostart::local_hub_choice(&home.paths()).unwrap(), None);
    assert_eq!(installer.calls.lock().unwrap().iter().filter(|c| c.starts_with("install")).count(), 1);
    hub.shutdown();
}

#[test]
fn a_native_hub_accepts_a_newer_window_over_its_local_socket() {
    let home = Home::new();
    let installer = Arc::new(FakeInstaller::default());
    let mut config = home.config();
    config.build = HUB.into();
    config.host_installer = Some(installer.clone());
    let hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.unwrap();
    assert_eq!(request(&window, PHONE, "native-local").unwrap(), json!({ "build": PHONE, "size": 1000 }));
    wait_until("the local update started", || installer.calls.lock().unwrap().iter().any(|c| c == "install 0.1.0+1060"));
    hub.shutdown();
}

#[test]
fn a_host_without_an_installer_says_so() {
    let home = Home::new();
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    let hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), HUB);
    hi.unwrap();
    let addr = listen(&window);
    let phone = Client { link: HubClient::connect_tcp(addr, || {}).unwrap() };
    // Before hello: nothing.
    assert_eq!(code(request(&phone, PHONE, "op-0")), "hello_required");
    phone.call(attach::names::HELLO, json!({ "build": PHONE })).unwrap();
    let e = request(&phone, PHONE, "op-1").unwrap_err();
    assert_eq!(e.code.as_str(), host_update::codes::UNSUPPORTED);
    assert!(e.message.contains("not supported on this host"), "{}", e.message);
    hub.shutdown();
}

#[test]
fn a_phone_never_stops_the_hub_or_changes_when_it_runs() {
    let home = Home::new();
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    let hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), HUB);
    hi.unwrap();
    let addr = listen(&window);
    // Newer (where a local window would be told to send hub/shutdown), the same build, older:
    // whatever the builds, the phone cannot stop the hub.
    for build in [PHONE, HUB, "0.1.0+1040"] {
        let phone = Client { link: HubClient::connect_tcp(addr, || {}).unwrap() };
        let _ = phone.call(attach::names::HELLO, json!({ "build": build }));
        assert_eq!(code(phone.call(attach::names::SHUTDOWN, json!({}))), "remote_not_allowed", "phone on {build}");
    }
    // Attached on the same build: start at login and the idle exit are the PC's; its own
    // access (tailscaleAttach) and everything else stay the phone's to change.
    let (phone, hi) = hello(HubClient::connect_tcp(addr, || {}).unwrap(), HUB);
    hi.expect("same build");
    assert_eq!(code(phone.call(ext::SETTINGS_UPDATE, json!({ "always": false }))), "remote_not_allowed");
    assert_eq!(code(phone.call(ext::SETTINGS_UPDATE, json!({ "idleExitSecs": 1 }))), "remote_not_allowed");
    let settings = phone.call(ext::SETTINGS_GET, json!({})).unwrap();
    assert_eq!(settings["settings"]["always"], json!(true), "nothing was written");
    phone.call(ext::SETTINGS_UPDATE, json!({ "notifications": settings["settings"]["notifications"] })).expect("other settings are the phone's too");
    assert!(phone.call(attach::names::TARGETS_LIST, json!({})).is_ok());
    // The window on the PC still may.
    window.call(ext::SETTINGS_UPDATE, json!({ "always": true })).expect("the PC's window sets it");
    hub.shutdown(); // a local client: allowed
}


#[test]
fn wsl_update_pauses_windows_recovers_on_failure_and_exits_after_success() {
    let home = Home::new();
    let windows = FakeDaemon::new("Windows");
    let linux = FakeDaemon::new("Linux");
    home.fakes.add(&windows);
    home.fakes.add(&linux);
    let installer = Arc::new(FakeInstaller {
        wsl_targets: Some((windows.clone(), linux)),
        fail_install: Mutex::new(Some("local-daemon still holds the install".into())),
        ..FakeInstaller::default()
    });
    let mut config = home.config();
    config.build = HUB.into();
    config.tailnet = Arc::new(FakeTailnet);
    config.tailscale_port = 0;
    config.host_installer = Some(installer.clone());
    let mut hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), HUB);
    hi.unwrap();
    let target = window.call(attach::names::TARGETS_ADD, json!({
        "name": "Windows",
        "transport": { "kind": "windowsInterop", "exe": "/mnt/c/YAAC/yaac.exe" },
        "enabled": true,
    })).unwrap();
    let windows_id = serde_json::from_value(target["target"]["id"].clone()).unwrap();
    window.wait_status(&windows_id, ConnectionStatus::Connected);
    let linux_id = window.add_target("Linux").id;
    window.wait_status(&linux_id, ConnectionStatus::Connected);
    let (phone, hi) = hello(HubClient::connect_tcp(listen(&window), || {}).unwrap(), PHONE);
    hi.unwrap();

    request(&phone, PHONE, "failed-wsl-update").unwrap();
    wait_until("the Windows failure", || progress(&phone).iter().any(|p| {
        p.phase == host_update::FAILED && p.message.as_deref() == Some("local-daemon still holds the install")
    }));
    window.wait_status(&windows_id, ConnectionStatus::Connected);
    assert_eq!(windows.connects(), 2);

    request(&phone, PHONE, "successful-wsl-update").unwrap();
    wait_until("the hub exited after the replacement", || hub.thread.as_ref().unwrap().is_finished());
    assert_eq!(hub.join().reason, yaac_hub::ExitReason::HostUpdated);
    assert!(progress(&phone).iter().any(|p| p.phase == host_update::INSTALLING));
    assert_eq!(installer.calls.lock().unwrap().iter().filter(|c| c.starts_with("install ")).count(), 2);
}

/// P453: a Linux hub run by systemd is updated from a window on its own computer too, exits
/// after the swap for its unit to start the new build, and the build that comes back tells
/// every client how a failed update ended.
#[test]
fn a_linux_service_hub_takes_a_local_request_exits_after_install_and_reports_a_rollback() {
    let home = Home::new();
    let installer = Arc::new(FakeInstaller { service: true, ..FakeInstaller::default() });
    let mut config = home.config();
    config.build = HUB.into();
    config.host_installer = Some(installer.clone());
    let mut hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.expect("a newer window's hello is answered");
    assert_eq!(request(&window, PHONE, "op-local").expect("accepted"), json!({ "build": PHONE, "size": 1000 }));
    wait_until("the hub exited for its unit to restart it", || hub.thread.as_ref().unwrap().is_finished());
    assert_eq!(hub.join().reason, yaac_hub::ExitReason::HostUpdated);
    assert!(progress(&window).iter().any(|p| p.phase == host_update::INSTALLING));
    assert_eq!(*installer.calls.lock().unwrap(), ["find 0.1.0+1060", "download 0.1.0+1060", "op op-local", "install 0.1.0+1060"]);

    // The new build did not answer and was rolled back: the old build tells whoever attaches.
    use yaac_hub::service_update::{Record, Scope, State, write_record};
    let record = Record {
        op_id: yaac_protocol::OpId::new("op-local".to_owned()), from: HUB.into(), to: PHONE.into(), scope: Scope::User,
        unit: "yaac-hub.service".into(), state: State::RolledBack, at_ms: yaac_hub::service_update::now_ms(),
        message: Some("YAAC build 1060 did not answer within 120 seconds, so the hub went back to build 1050.".into()),
    };
    let mut config = home.config();
    config.build = HUB.into();
    config.host_installer = Some(Arc::new(FakeInstaller { service: true, ..FakeInstaller::default() }));
    std::fs::create_dir_all(&config.paths.data_dir).unwrap();
    write_record(&config.paths.data_dir, &record).unwrap();
    config.host_update_report = yaac_hub::service_update::report(&record, yaac_hub::service_update::now_ms());
    assert!(config.host_update_report.is_some());
    let hub = home.start_with(config);
    let (window, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    assert_eq!(hi.unwrap()["build"], HUB);
    let mut said = Vec::new();
    wait_until("the rollback is told", || {
        said.extend(progress(&window));
        !said.is_empty()
    });
    assert_eq!(said[0].phase, host_update::FAILED);
    assert_eq!(said[0].build, PHONE);
    assert!(said[0].message.as_deref().unwrap().contains("went back to build 1050"));
}


#[test]
fn a_platform_warning_is_reconciled_for_open_clients_and_rechecked_on_hello() {
    let home = Home::new();
    let mut config = home.config();
    config.build = PHONE.into();
    let result = Arc::new(Mutex::new(Some(HostUpdateProgress {
        op_id: yaac_protocol::OpId::new("old-failure"), build: PHONE.into(),
        phase: host_update::FAILED.into(), done: 0, total: 0, message: Some("old Powershell failure".into()),
    })));
    let read = result.clone();
    config.platform_update_report = Some(Arc::new(move || read.lock().unwrap().clone()));
    let hub = home.start_with(config);
    let (opened, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.unwrap();
    wait_until("the original failure", || progress(&opened).iter().any(|p| p.phase == host_update::FAILED));

    {
        let mut result = result.lock().unwrap();
        let verified = result.as_mut().unwrap();
        verified.phase = host_update::SUCCEEDED.into();
        verified.message = Some("both binaries verified".into());
    }
    wait_until("reconciliation on the already connected client", || {
        progress(&opened).iter().any(|p| p.phase == host_update::SUCCEEDED)
    });

    let (reconnected, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.unwrap();
    wait_until("the verified result after reconnect", || {
        let replay = progress(&reconnected);
        assert!(replay.iter().all(|p| p.phase != host_update::FAILED));
        replay.iter().any(|p| p.phase == host_update::SUCCEEDED)
    });
}

#[test]
fn a_cached_platform_failure_is_not_replayed_after_the_record_expires() {
    let home = Home::new();
    let mut config = home.config();
    config.build = PHONE.into();
    let record = Arc::new(Mutex::new(yaac_hub::service_update::Record {
        op_id: yaac_protocol::OpId::new("expiring-failure"), from: HUB.into(), to: PHONE.into(),
        scope: yaac_hub::service_update::Scope::System, unit: "yaac-hub.service".into(),
        state: yaac_hub::service_update::State::Failed, at_ms: yaac_hub::service_update::now_ms(),
        message: Some("old failure".into()),
    }));
    let read = record.clone();
    config.platform_update_report = Some(Arc::new(move || {
        yaac_hub::service_update::report(&read.lock().unwrap(), yaac_hub::service_update::now_ms())
    }));
    let hub = home.start_with(config);
    let (opened, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.unwrap();
    wait_until("the original failure", || progress(&opened).iter().any(|p| p.phase == host_update::FAILED));
    record.lock().unwrap().at_ms -= yaac_hub::service_update::REPORT_FOR.as_millis() as i64;
    let (new, hi) = hello(HubClient::connect(&hub.socket).unwrap(), PHONE);
    hi.unwrap();
    wait_until("the expired failure is dismissed", || {
        let replay = progress(&new);
        assert!(replay.iter().all(|p| p.phase != host_update::FAILED));
        replay.iter().any(|p| p.phase == host_update::CLEARED)
    });
}
