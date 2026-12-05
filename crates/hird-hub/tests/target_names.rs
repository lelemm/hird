//! P441: targets are named by their machine, and a target the hub's move turned off says why.
//! The hub's own target loses a seeded `local` at start; a connected target with a name HIRD
//! made up (`wsl: Ubuntu`) takes the host name its `hirdd` reports; the user's names are kept.
//! A target turned off by a move carries the reason in its state until it is turned back on.

mod support;

use std::sync::Arc;

use serde_json::json;
use support::{FakeDaemon, Home, wait_until};
use hird_hub::ConnectorFactory;
use hird_hub::settings::{Settings, TargetDef};
use hird_protocol::attach::{self, ConnectionStatus};
use hird_transport::Connector;

/// Every target reaches the same fake `hirdd`, whose machine is called `pc`.
struct OneMachine(FakeDaemon);

impl ConnectorFactory for OneMachine {
    fn connector(&self, _target: &TargetDef) -> Result<Arc<dyn Connector>, String> {
        Ok(Arc::new(self.0.clone()))
    }
}

#[test]
fn targets_are_named_by_their_machine_and_a_moved_off_target_says_why() {
    let home = Home::new();
    let paths = home.paths();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.settings_file(),
        serde_json::to_vec(&json!({
            "targets": [
                { "id": "own", "name": "local", "transport": { "kind": "local" }, "enabled": false },
                { "id": "distro", "name": "wsl: Ubuntu", "transport": { "kind": "wsl", "distro": "Ubuntu" }, "enabled": true },
                { "id": "mine", "name": "My laptop", "transport": { "kind": "wsl", "distro": "Debian" }, "enabled": true },
                { "id": "win", "name": "This PC (Windows)", "transport": { "kind": "windowsInterop", "exe": "/mnt/c/HIRD/hird.exe" }, "enabled": false,
                  "movedUnreachable": "On my-pc: reachable only by a hub on that PC.", "movedTo": "tower" },
            ],
            "hub": { "always": false, "idleExitSecs": 300 },
        }))
        .unwrap(),
    )
    .unwrap();
    let mut config = home.config();
    config.connectors = Arc::new(OneMachine(FakeDaemon::new("pc")));
    let hub = home.start_with(config);
    let c = hub.client();
    let name = |id: &str| c.targets().into_iter().find(|t| t.id.as_str() == id).unwrap().name.to_string();

    // At start: the hub's own target is this machine (`test-host`), connected or not.
    assert_eq!(name("own"), "test-host");
    // On connect: a made-up name becomes the reported host; the user's name stays.
    wait_until("the distro is named by its machine", || name("distro") == "Ubuntu on pc");
    c.wait_status(&hird_protocol::TargetId::new("mine"), ConnectionStatus::Connected);
    assert_eq!(name("mine"), "My laptop");

    // Turned off by the move: the state says so, and where the hub went.
    let win = c.targets().into_iter().find(|t| t.id.as_str() == "win").unwrap();
    assert_eq!(win.state.status, ConnectionStatus::Disabled);
    assert_eq!(
        win.state.detail.as_deref(),
        Some("Turned off when the hub moved to tower: On my-pc: reachable only by a hub on that PC. Turn it back on, or set a route to it.")
    );
    let own = c.targets().into_iter().find(|t| t.id.as_str() == "own").unwrap();
    assert_eq!(own.state.detail, None, "turned off by the user: nothing more to say");

    // Turning it back on forgets the reason, in the file too; it then gets its machine's name.
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": "win", "enabled": true })).unwrap();
    wait_until("named once connected", || name("win") == "pc");
    let saved = Settings::load(&paths.settings_file()).unwrap().unwrap();
    let win = saved.targets.iter().find(|t| t.id.as_str() == "win").unwrap();
    assert!(!win.extra.contains_key("movedUnreachable") && !win.extra.contains_key("movedTo"), "{:?}", win.extra);
    let names: Vec<&str> = saved.targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["test-host", "Ubuntu on pc", "My laptop", "pc"], "stored, so they stay when the hub moves");
    drop(c);
    hub.shutdown();
}
