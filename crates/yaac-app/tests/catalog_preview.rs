//! Compare the preview Settings rule with release 1083's catalogue handler.

#![cfg(feature = "hub")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use yaac_core::settings::skills::description_error;
use yaac_hub::{DefaultConnectors, HubConfig, HubPaths, client::HubClient};
use yaac_protocol::{CatalogSkill, CatalogSkillFile, CatalogSkillInfo, CatalogSkillSave, OpId, attach::names};
use yaac_transport::LocalConfig;

#[test]
fn settings_and_the_release_hub_validate_the_same_descriptions() {
    const WAIT: Duration = Duration::from_secs(5);
    let root = tempfile::tempdir().unwrap();
    let paths = HubPaths::under(root.path());
    let socket = paths.socket();
    let local = LocalConfig::from_lookup(root.path(), |_| None);
    let mut config = HubConfig::new(
        yaac_app::BUILD,
        paths,
        Arc::new(DefaultConnectors { local, wsl: Default::default() }),
    );
    config.seed_local_target = false;
    config.handle_signals = false;
    config.idle_exit = Some(WAIT);
    let fixture = std::thread::spawn(move || yaac_hub::run_hub(config));
    let deadline = Instant::now() + WAIT;
    let client = loop {
        if let Ok(client) = HubClient::connect(&socket) {
            break client;
        }
        assert!(Instant::now() < deadline && !fixture.is_finished(), "the fixture hub did not start");
        std::thread::sleep(Duration::from_millis(10));
    };

    client.request_blocking(names::HELLO, json!({ "build": yaac_app::BUILD }), WAIT).unwrap();
    let cases = [
        String::new(),
        "   ".into(),
        "A single line".into(),
        "  with surrounding spaces  ".into(),
        "Two\nlines".into(),
        "A\u{7f}control".into(),
        "x".repeat(240),
        "x".repeat(241),
        "é".repeat(120),
        "é".repeat(121),
    ];
    let compared: Vec<_> = cases.iter().enumerate().map(|(index, description)| {
        let request = CatalogSkillSave {
            skill: CatalogSkill {
                info: CatalogSkillInfo {
                    id: format!("yaac.preview-{index}"),
                    description: description.clone(),
                    automatic: false,
                    revision: String::new(),
                    bundled: false,
                },
                files: vec![CatalogSkillFile {
                    path: "SKILL.md".into(),
                    data_base64: "cHJldmlldw==".into(),
                    executable: false,
                }],
            },
            op_id: OpId::new(format!("preview-{index}")),
            previous_revision: None,
        };
        let ui = description_error(description).map_or(Ok(()), |message| Err(message.to_owned()));
        let hub = client.request_blocking(names::CATALOG_SKILL_SAVE, json!(request), WAIT)
            .map(|_| ())
            .map_err(|error| error.message);
        (ui, hub)
    }).collect();
    client.request_blocking(names::SHUTDOWN, json!({}), WAIT).unwrap();
    fixture.join().unwrap().unwrap();

    for (description, (ui, hub)) in cases.iter().zip(compared) {
        assert_eq!(ui, hub, "catalogue description {description:?}");
    }
}
