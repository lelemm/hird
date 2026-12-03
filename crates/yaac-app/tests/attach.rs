//! The window attaches to a real hub without opening a window: `yaac hub` runs headless in a
//! temporary profile (the `YAAC_CONFIG_DIR` / `YAAC_DATA_DIR` / `YAAC_RUNTIME_DIR`
//! overrides), and the window's own link completes `hub/hello` — in all three outcomes.
//!
//! Runs on Unix (a socket file) and on Windows (a named pipe; the login entry goes to a
//! throwaway registry key that is deleted afterwards).
#![cfg(all(any(unix, windows), feature = "hub"))]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use yaac_app::attach::{AttachConfig, HubAttach, LinkStatus, SharedAttach};
use yaac_core::client::Client;
use yaac_core::state::HelloOutcome;
use yaac_hub::HubPaths;
use yaac_hub::autostart::{Autostart, autostart_installed};
use yaac_protocol::ClientId;

/// The `yaac` binary: `YAAC_TEST_EXE` when the tests run somewhere other than where they
/// were built (a cross-compiled test run on Windows), else the one Cargo built.
fn exe() -> PathBuf {
    std::env::var_os("YAAC_TEST_EXE").map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_yaac")), PathBuf::from)
}
const WAIT: Duration = Duration::from_secs(20);

struct Profile {
    dir: tempfile::TempDir,
    links: RefCell<Vec<Arc<Mutex<HubAttach>>>>,
}

impl Profile {
    fn new() -> Self {
        // Under /tmp, so the socket path stays short.
        #[cfg(unix)]
        let dir = tempfile::Builder::new()
            .prefix("ya")
            .tempdir_in("/tmp")
            .expect("temp dir");
        #[cfg(windows)]
        let dir = tempfile::Builder::new()
            .prefix("ya")
            .tempdir()
            .expect("temp dir");
        Self {
            dir,
            links: RefCell::default(),
        }
    }

    /// Where this profile's login entry goes: a private directory, or on Windows a throwaway
    /// key under `HKEY_CURRENT_USER\Software`.
    fn autostart(&self) -> Autostart {
        #[cfg(unix)]
        let at = self.var("autostart");
        #[cfg(windows)]
        let at = PathBuf::from(self.registry_key());
        Autostart::new(at, exe())
    }

    #[cfg(windows)]
    fn registry_key(&self) -> String {
        format!(r"Software\YAAC-test-{}", self.dir.path().file_name().unwrap().to_string_lossy())
    }

    fn var(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The paths the window resolves from the three overrides.
    fn paths(&self) -> HubPaths {
        let (c, d, r) = (self.var("config"), self.var("data"), self.var("run"));
        HubPaths::from_lookup(move |k| match k {
            "YAAC_CONFIG_DIR" => Some(c.clone().into_os_string()),
            "YAAC_DATA_DIR" => Some(d.clone().into_os_string()),
            "YAAC_RUNTIME_DIR" => Some(r.clone().into_os_string()),
            _ => None,
        })
        .expect("paths")
    }

    fn config(&self) -> AttachConfig {
        AttachConfig {
            paths: self.paths(),
            exe: exe(),
            autostart: Some(self.autostart()),
            start_timeout: Duration::from_secs(15),
            remote: None,
            bridge: None,
            expected_hub_id: None,
        }
    }

    /// A settings file with no targets, so the hub starts no daemon.
    fn no_targets(&self) {
        std::fs::create_dir_all(self.var("config")).unwrap();
        std::fs::write(
            self.var("config").join("hub.json"),
            r#"{"targets":[],"hub":{"always":false,"idleExitSecs":8}}"#,
        )
        .unwrap();
    }

    /// `yaac hub`, headless, in this profile.
    fn spawn_hub(&self) -> ScopedChild {
        ScopedChild(
            Command::new(exe())
                .arg("hub")
                .env("YAAC_CONFIG_DIR", self.var("config"))
                .env("YAAC_DATA_DIR", self.var("data"))
                .env("YAAC_RUNTIME_DIR", self.var("run"))
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("yaac hub"),
        )
    }

    fn attach(&self) -> (Client, Arc<Mutex<HubAttach>>) {
        self.client(HubAttach::start(self.config(), Arc::new(|| {})))
    }

    fn restart(&self) -> Client {
        self.client(HubAttach::restart(self.config(), Arc::new(|| {})))
            .0
    }

    fn client(&self, link: HubAttach) -> (Client, Arc<Mutex<HubAttach>>) {
        let link = Arc::new(Mutex::new(link));
        self.links.borrow_mut().push(link.clone());
        let client = Client::new(
            Box::new(SharedAttach(link.clone())),
            yaac_app::BUILD,
            ClientId::new("test-window"),
        );
        (client, link)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // Disable any queued --if-wanted launch before releasing this private profile.
        let paths = self.paths();
        let _ = yaac_hub::autostart::save_local_hub_choice(&paths, false);
        let deadline = Instant::now() + WAIT;
        loop {
            let connecting = self.links.get_mut().iter().any(|link| {
                link.lock()
                    .is_ok_and(|link| link.status() == LinkStatus::Connecting)
            });
            if !connecting {
                self.links.get_mut().clear();
            }
            if let Err(yaac_hub::LockError::Held(_)) =
                yaac_hub::HubLock::acquire(&paths.lock_file())
            {
                stop_hub(&paths);
            } else if !connecting {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        #[cfg(windows)]
        let _ = yaac_winsys::registry_delete_tree(&self.registry_key());
    }
}

/// Whether a hub listens. A named pipe cannot be probed without connecting to it.
fn listening(socket: &Path) -> bool {
    #[cfg(unix)]
    return socket.exists();
    #[cfg(windows)]
    return yaac_hub::client::HubClient::connect(socket).is_ok();
}

struct ScopedChild(Child);

impl Drop for ScopedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn stop_hub(paths: &HubPaths) {
    let timeout = Duration::from_millis(300);
    for build in [yaac_app::BUILD, "0.0.1", "999.0.0"] {
        let Ok(client) = yaac_hub::client::HubClient::connect(&paths.socket()) else {
            return;
        };
        let _ =
            client.request_blocking("hub/hello", serde_json::json!({ "build": build }), timeout);
        if client
            .request_blocking("hub/shutdown", serde_json::json!({}), timeout)
            .is_ok()
        {
            return;
        }
    }
}

fn pump_until(c: &mut Client, what: &str, done: impl Fn(&Client) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(c) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?} / {:?}", c.state.hub, c.errors);
        c.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_exit(child: &mut Child) {
    let deadline = Instant::now() + WAIT;
    loop {
        if child.try_wait().expect("wait").is_some() {
            return;
        }
        assert!(Instant::now() < deadline, "the hub did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_gone(socket: &Path) {
    let deadline = Instant::now() + WAIT;
    while listening(socket) {
        assert!(Instant::now() < deadline, "the hub socket is still there");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_panicking_test_reaps_its_headless_hub() {
    let p = Profile::new();
    p.no_targets();
    let socket = p.paths().socket();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _hub = p.spawn_hub();
        let deadline = Instant::now() + WAIT;
        while yaac_hub::client::HubClient::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "the child never listened");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::panic::panic_any("simulated assertion failure");
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"simulated assertion failure")
    );
    assert!(yaac_hub::client::HubClient::connect(&socket).is_err());
}

#[test]
fn yaac_hub_runs_headless_and_the_window_attaches() {
    let p = Profile::new();
    p.no_targets();
    let mut hub = p.spawn_hub();
    let (mut c, a) = p.attach();
    pump_until(&mut c, "hello", |c| {
        c.state.hub.outcome != HelloOutcome::Pending
    });
    assert_eq!(c.state.hub.outcome, HelloOutcome::Attached);
    assert!(c.state.hub.attached);
    assert_eq!(c.state.hub.build.as_deref(), Some(yaac_app::BUILD));
    assert_eq!(a.lock().unwrap().status(), LinkStatus::Connected);
    // The hub's settings arrive after hello (the autostart switch reads them).
    pump_until(&mut c, "hub settings", |c| c.state.hub.always.is_some());
    assert_eq!(c.state.hub.always, Some(false));
    // A running hub with settings is not a first run: no login entry is installed.
    assert!(!autostart_installed(&p.autostart()));
    c.shutdown_hub();
    pump_until(&mut c, "shutdown", |c| c.state.hub.shutdown_answered);
    wait_exit(&mut hub.0);
}

#[test]
fn the_window_only_starts_a_local_hub_with_an_existing_profile_or_an_explicit_choice() {
    let p = Profile::new();
    let (mut c, a) = p.attach();
    pump_until(&mut c, "local attach to stop", |_| {
        matches!(a.lock().unwrap().status(), LinkStatus::Failed(_))
    });
    assert!(!autostart_installed(&p.autostart()));
    assert!(!p.paths().settings_file().exists());

    p.no_targets();
    let (mut c, _) = p.attach();
    pump_until(&mut c, "hello", |c| {
        c.state.hub.outcome != HelloOutcome::Pending
    });
    assert_eq!(c.state.hub.outcome, HelloOutcome::Attached);
    assert!(
        !autostart_installed(&p.autostart()),
        "the existing profile has start at login off"
    );
    c.shutdown_hub();
    pump_until(&mut c, "shutdown", |c| c.state.hub.shutdown_answered);
    wait_gone(&p.paths().socket());
}

fn in_process_hub(p: &Profile, build: &str) -> std::thread::JoinHandle<()> {
    p.no_targets();
    let local = yaac_transport::LocalConfig::from_lookup(Path::new("."), |_| None);
    let mut config = yaac_hub::HubConfig::new(
        build,
        p.paths(),
        Arc::new(yaac_hub::DefaultConnectors {
            local,
            wsl: yaac_hub::WslDefaults::default(),
        }),
    );
    config.seed_local_target = false;
    config.handle_signals = false;
    config.idle_exit = Some(Duration::from_secs(8));
    let socket = p.paths().socket();
    let h = std::thread::spawn(move || {
        let _ = yaac_hub::run_hub(config);
    });
    let deadline = Instant::now() + WAIT;
    while !listening(&socket) {
        assert!(
            Instant::now() < deadline,
            "the in-process hub did not listen"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    h
}

#[test]
fn a_newer_window_replaces_an_older_hub() {
    let p = Profile::new();
    let old = in_process_hub(&p, "0.0.1");
    let (mut c, _a) = p.attach();
    pump_until(&mut c, "hello", |c| {
        c.state.hub.outcome != HelloOutcome::Pending
    });
    assert_eq!(
        c.state.hub.outcome,
        HelloOutcome::HubOutdated {
            hub_build: "0.0.1".into()
        }
    );
    assert!(!c.state.hub.attached);
    // What the window does: ask the old hub to stop, then start this build's hub.
    c.shutdown_hub();
    pump_until(&mut c, "shutdown", |c| c.state.hub.shutdown_answered);
    old.join().expect("the old hub exited");
    let mut c = p.restart();
    pump_until(&mut c, "hello to the new hub", |c| {
        c.state.hub.outcome != HelloOutcome::Pending
    });
    assert_eq!(c.state.hub.outcome, HelloOutcome::Attached);
    assert_eq!(c.state.hub.build.as_deref(), Some(yaac_app::BUILD));
    c.shutdown_hub();
    pump_until(&mut c, "shutdown", |c| c.state.hub.shutdown_answered);
    wait_gone(&p.paths().socket());
}

#[test]
fn an_older_window_is_told_to_update_and_attaches_to_nothing() {
    let p = Profile::new();
    let hub = in_process_hub(&p, "999.0.0");
    let (mut c, _a) = p.attach();
    pump_until(&mut c, "hello", |c| {
        c.state.hub.outcome != HelloOutcome::Pending
    });
    assert!(
        matches!(&c.state.hub.outcome, HelloOutcome::WindowOutdated { message } if message.contains("Update YAAC")),
        "{:?}",
        c.state.hub.outcome
    );
    assert!(!c.state.hub.attached);
    // Stop the hub as a window of its own build would.
    let same = yaac_hub::client::HubClient::connect(&p.paths().socket()).expect("connect");
    same.request_blocking("hub/hello", serde_json::json!({ "build": "999.0.0" }), WAIT)
        .expect("hello");
    let _ = same.request_blocking("hub/shutdown", serde_json::json!({}), WAIT);
    hub.join().expect("the hub exited");
}
