//! Settings review tests through the egui controls at the native minimum window.

use super::{tests::Screen, *};
use egui::{Context, Event, Key, Modifiers, RawInput};
use yaac_core::settings::Page;

#[test]
fn font_import_and_choice_edges_each_activate_the_intended_control() {
    use crate::fonts::Role;
    for (setting, role) in [
        (SettingId::NormalFont, Role::Normal),
        (SettingId::CodeFont, Role::Code),
    ] {
        let mut screen = Screen::open(Page::Appearance);
        let worker = screen.app.fonts.settings_test_worker();
        let prefix = format!("settings.row.{}", setting.as_str());
        let button = Id::unique(format!("{prefix}.action.import"));
        let selector = Id::unique(format!("{prefix}.choice"));
        screen.tab_to(selector);
        screen.frame(vec![]);
        let import_hit = screen.ctx.read_response(button).unwrap().rect;
        let selector_hit = screen.ctx.read_response(selector).unwrap().rect;
        assert!(import_hit.right() <= selector_hit.left());
        assert!(worker.take_import().is_none());
        assert!(screen.app.ui.menu.is_none());
        screen.click_at(
            button,
            pos2(import_hit.right() - 1.0, import_hit.center().y),
        );
        assert!(worker.take_import() == Some(role));
        assert!(worker.take_import().is_none());
        screen.click_at(
            selector,
            pos2(selector_hit.left() + 1.0, selector_hit.center().y),
        );
        assert_eq!(screen.app.ui.menu, Some(Menu::Preference(setting)));
        assert!(worker.take_import().is_none());
        screen.key(Key::Escape);
        assert!(role.get(&screen.app.ui.fonts).is_empty());
        worker.reply_imported(role, "import:fixture:Imported Family");
        screen.app.fonts.pump(&mut screen.app.ui.fonts, &screen.ctx);
        assert_eq!(
            role.get(&screen.app.ui.fonts),
            "import:fixture:Imported Family"
        );
    }
}

#[test]
fn font_chooser_requests_a_preview_without_changing_the_current_family() {
    use crate::fonts::{Choice, Role};
    let mut screen = Screen::open(Page::Appearance);
    let worker = screen.app.fonts.settings_test_worker();
    let font = "system:Preview Fixture";
    screen.app.fonts.catalog_ready = true;
    screen.app.fonts.choices = vec![Choice {
        id: font.into(),
        label: "Preview Fixture".into(),
        native: Default::default(),
    }];
    screen.frame(vec![]);
    let chooser = Id::unique("settings.row.normalFont.choice");
    screen.tab_to(chooser);
    assert!(worker.take_preview().is_none());
    screen.key(Key::Enter);
    screen.key(Key::End);
    screen.app.fonts.pump(&mut screen.app.ui.fonts, &screen.ctx);
    let (role, pending) = worker.take_preview().expect("the preview worker was asked");
    assert!(role == Role::Normal);
    assert_eq!(pending, font);
    assert!(Role::Normal.get(&screen.app.ui.fonts).is_empty());
    screen.key(Key::Escape);
    screen.frame(vec![]);
    assert!(Role::Normal.get(&screen.app.ui.fonts).is_empty());
}

#[test]
fn every_lifecycle_control_obeys_its_keyboard_activation_policy() {
    use yaac_core::settings::hubs::LifecycleAction as A;
    let cases = [
        (A::Download, true),
        (A::RetryDownload, true),
        (A::RestartWindow, false),
        (A::UpdateDaemon, false),
        (A::SwitchHub, false),
        (A::RetryHub, false),
        (A::ReviewOtherHub, false),
        (A::StartLocalHub, false),
        (A::OpenConfirmation, true),
        (A::ConfirmTransferRoutes, false),
        (A::CancelTransfer, true),
    ];
    let id = Id::unique("settings.row.lifecycle.action.activate");
    for (kind, enter_activates) in cases {
        let ctx = Context::default();
        let activate = |events: Vec<Event>| {
            let mut acted = false;
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    acted = super::super::hubs::action_row(
                        ui,
                        &Palette::DARK,
                        "lifecycle",
                        "Hub",
                        None,
                        Some(("Activate", None, kind.explicit())),
                    )
                    .0;
                },
            );
            output.textures_delta.clear();
            acted
        };
        assert!(!activate(vec![]));
        ctx.memory_mut(|memory| memory.request_focus(id));
        let press = |key, modifiers| {
            vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        assert_eq!(
            activate(press(Key::Enter, Modifiers::NONE)),
            enter_activates,
            "{kind:?}"
        );
        assert!(activate(press(Key::Space, Modifiers::NONE)), "{kind:?}");
    }
}

#[test]
fn every_settings_page_has_disjoint_hit_anchors_at_the_desktop_minimum() {
    crate::anchors::enable(true);
    for page in Page::ALL {
        let mut screen = Screen::open(page);
        if page == Page::Skills {
            crate::catalog_settings::seed_demo_catalog(&mut screen.app);
        }
        #[cfg(feature = "hub")]
        if page == Page::Hubs {
            let remote = crate::app::hubs::SavedHub {
                address: Some("127.0.0.1:9".into()),
                label: Some("Lab".into()),
                ..Default::default()
            };
            screen.app.desk_hubs = Some(crate::app::DeskHubs::for_test(
                crate::app::hubs::SavedHubs::in_memory(vec![Default::default(), remote], 0),
            ));
        }
        screen.frame(vec![]);
        let mut hits = std::collections::BTreeMap::new();
        let field = &screen.ctx;
        let view = Rect::from_min_size(egui::Pos2::ZERO, screen.viewport);
        for (id, anchor) in crate::anchors::snapshot(field) {
            if id.starts_with("settings.")
                && let Some(hit) = anchor.hit
            {
                assert!(view.contains_rect(hit), "{page:?} {id}: {hit:?}");
                hits.insert(id, hit);
            }
        }
        assert!(
            hits.len() >= Page::ALL.len(),
            "{page:?} anchors were not captured"
        );
        for (i, (id, hit)) in hits.iter().enumerate() {
            for (other, other_hit) in hits.iter().skip(i + 1) {
                let overlap = hit.intersect(*other_hit);
                assert!(
                    overlap.width() <= 0.01 || overlap.height() <= 0.01,
                    "{page:?}: {id} {hit:?} overlaps {other} {other_hit:?}"
                );
            }
        }
    }
}

#[cfg(all(target_os = "linux", feature = "desktop", feature = "hub"))]
#[test]
fn about_and_advanced_download_retry_and_restart_via_the_update_worker() {
    use crate::updater::{DownloadSource, Found, Phase};
    use yaac_core::update::{Manifest, Pending};

    for page in [Page::About, Page::Advanced] {
        let mut screen = Screen::open(page);
        let found = Found {
            manifest: Manifest {
                schema: 1,
                version: "0.1.0".into(),
                build: 1076,
                tag: String::new(),
                released_at: String::new(),
                artifacts: vec![],
            },
            installer_url: String::new(),
        };
        let build = "0.1.0+1076";
        let request = screen.app.updater.settings_test_worker();
        let action = Id::unique("settings.row.windowUpdate.action.activate");

        screen.app.updater.phase = Phase::Available(found.clone());
        screen.frame(vec![]);
        screen.tab_to(action);
        assert_eq!(request(), None);
        assert!(matches!(screen.app.updater.phase, Phase::Available(_)));
        screen.key(Key::Enter);
        assert_eq!(request(), Some("download"));
        assert_eq!(request(), None);
        assert!(matches!(
            screen.app.updater.phase,
            Phase::Downloading { .. }
        ));

        screen.app.updater.phase = Phase::Failed {
            source: DownloadSource::Latest(found),
            message: "The download was interrupted.".into(),
        };
        screen.frame(vec![]);
        screen.tab_to(action);
        assert_eq!(request(), None);
        screen.key(Key::Space);
        assert_eq!(request(), Some("download"));
        assert_eq!(request(), None);
        assert!(matches!(
            screen.app.updater.phase,
            Phase::Downloading { .. }
        ));

        screen.app.updater.phase = Phase::Ready(Pending {
            build: 1076,
            version: build.into(),
            path: "unused".into(),
            sha256: String::new(),
            size: 0,
            attempted: false,
        });
        screen.frame(vec![]);
        screen.tab_to(action);
        for modifiers in [Modifiers::NONE, Modifiers::CTRL, Modifiers::SHIFT] {
            screen.key_with(Key::Enter, modifiers);
            assert_eq!(request(), None);
            assert!(matches!(screen.app.updater.phase, Phase::Ready(_)));
        }
        screen.key(Key::Space);
        assert_eq!(request(), Some("restart"));
        assert_eq!(request(), None);
        assert!(
            matches!(&screen.app.updater.phase, Phase::Installing(version) if version == build)
        );
    }
}

#[cfg(feature = "hub")]
#[test]
fn about_remote_pc_update_from_a_mismatched_hello_requires_a_verified_live_identity() {
    use yaac_core::state::{HelloOutcome, HostUpdatePhase};

    let own = "0.1.0+1075";
    let older = "0.1.0+1074";
    let mut screen = Screen::open(Page::About);
    let demo = screen.app.demo.clone().unwrap();
    demo.set_hello_fixture(older, "lab-hub", "Lab");
    screen.app.client = yaac_core::client::Client::new(
        Box::new(demo.clone()),
        own,
        yaac_protocol::ClientId::new("settings-update-review"),
    );
    screen.app.pump_demo();
    let state = &screen.app.client.state.hub;
    assert!(
        !state.attached,
        "ordinary requests require a matching build"
    );
    assert_eq!(
        state.outcome,
        HelloOutcome::HubOutdated {
            hub_build: older.into()
        }
    );
    assert_eq!(state.hub_id.as_deref(), Some("lab-hub"));
    assert_eq!(state.host_name.as_deref(), Some("Lab"));
    screen.frame(vec![]);
    let opener = Id::unique("settings.row.hubPcUpdate.action.activate");
    let modal = Id::unique(("ux-dialog", "hubUpdatePc"));
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, _)| method == yaac_protocol::attach::names::UPDATE_REQUEST)
            .collect::<Vec<_>>()
    };
    assert!(requests(&screen).is_empty());
    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert!(screen.app.ui.pc_update_confirm.is_some());
    assert!(
        screen
            .ctx
            .memory(|m| m.has_focus(modal.with("action.cancel")))
    );
    screen.key(Key::Space);
    screen.frame(vec![]);
    assert!(screen.app.ui.pc_update_confirm.is_none());
    assert!(requests(&screen).is_empty());
    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert!(
        screen
            .ctx
            .memory(|m| m.has_focus(modal.with("action.cancel")))
    );
    screen.app.client.connection_lost();
    screen.frame(vec![]);
    assert!(screen.app.ui.pc_update_confirm.is_none());
    assert_eq!(
        screen.app.pc_update_identity(),
        Err("Reconnect to this hub first.")
    );
    screen.tab_to(opener);
    screen.key(Key::Space);
    assert!(screen.app.ui.pc_update_confirm.is_none());
    assert!(requests(&screen).is_empty());

    demo.set_hello_fixture(older, "other-hub", "Other");
    screen.app.client.rebind(Box::new(demo.clone()));
    screen.frame(vec![]);
    assert_eq!(screen.app.client.state.hub.outcome, HelloOutcome::WrongHub);
    assert_eq!(
        screen.app.pc_update_identity(),
        Err(yaac_core::state::WRONG_HUB)
    );
    screen.tab_to(opener);
    screen.key(Key::Space);
    assert!(screen.app.ui.pc_update_confirm.is_none());
    assert!(requests(&screen).is_empty());

    demo.set_hello_fixture(older, "lab-hub", "Lab");
    screen.app.client.rebind(Box::new(demo));
    screen.frame(vec![]);
    assert_eq!(screen.app.pc_update_identity(), Ok("lab-hub"));
    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert_eq!(screen.app.ui.pc_update_confirm.as_deref(), Some("lab-hub"));
    screen.tab_to(modal.with("action.confirm"));
    screen.key(Key::Enter);
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2["build"], own);
    assert!(matches!(
        screen
            .app
            .client
            .state
            .hub
            .host_update
            .as_ref()
            .map(|u| &u.phase),
        Some(HostUpdatePhase::Downloading {
            done: 0,
            total: 1000
        })
    ));
}

#[cfg(feature = "hub")]
#[test]
fn daemon_update_with_an_active_turn_sends_once_after_explicit_confirmation() {
    use yaac_protocol::{TargetId, ThreadSummary, attach::names};

    let mut screen = Screen::open(Page::Advanced);
    let target = TargetId::new("devbox");
    let connected = screen
        .app
        .client
        .state
        .targets
        .iter_mut()
        .find(|record| record.entry.id == target)
        .unwrap();
    connected.entry.state.daemon = Some(
        serde_json::from_value(serde_json::json!({
            "build": "0.1.0+40", "older": true, "canUpdate": true, "schemaHashMatches": true,
        }))
        .unwrap(),
    );
    let turn: ThreadSummary = serde_json::from_value(serde_json::json!({
        "id": "update-confirm-fixture", "instance": "fake", "title": "In progress",
        "cwd": "/tmp", "state": "running", "control": "mine", "originKind": "yaac",
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    screen.app.client.state.upsert_summary(&target, turn);
    screen.frame(vec![]);
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, _)| method == names::TARGETS_UPDATE_DAEMON)
            .collect::<Vec<_>>()
    };
    let opener = Id::unique("settings.row.daemonUpdate.devbox.action.activate");
    let modal = Id::unique(("ux-dialog", "update-now"));
    screen.tab_to(opener);
    assert!(screen.app.ui.update_now.is_none());
    assert!(requests(&screen).is_empty());
    screen.key(Key::Enter);
    assert!(screen.app.ui.update_now.is_none());
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    assert!(
        screen
            .ctx
            .memory(|m| m.has_focus(modal.with("action.cancel")))
    );
    assert!(requests(&screen).is_empty());
    screen.key(Key::Escape);
    assert!(screen.app.ui.update_now.is_none());
    assert!(requests(&screen).is_empty());
    screen.tab_to(opener);
    screen.key(Key::Space);
    screen.frame(vec![]);
    screen.tab_to(modal.with("action.update"));
    screen.key(Key::Enter);
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2["id"], target.as_str());
}

#[cfg(feature = "hub")]
#[test]
fn hub_switch_and_retry_attach_only_to_the_intended_saved_hub() {
    use crate::app::{
        DeskHubs,
        hubs::{SavedHub, SavedHubs},
    };
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    for (selected_before, action) in [(0, "switch"), (1, "retry")] {
        let mut screen = Screen::open(Page::Hubs);
        let remote = SavedHub {
            address: Some(address.clone()),
            label: Some("Lab".into()),
            ..Default::default()
        };
        let key = remote.key();
        screen.app.desk_hubs = Some(DeskHubs::for_test(SavedHubs::in_memory(
            vec![SavedHub::default(), remote],
            selected_before,
        )));
        screen.app.client.state.hub.attached = false;
        screen.frame(vec![]);
        screen.tab_to(Id::unique(format!(
            "settings.row.hub.{key}.action.{action}"
        )));
        assert!(screen.app.hub.is_none());
        screen.key(Key::Enter);
        assert!(screen.app.hub.is_none());
        assert_eq!(
            screen.app.desk_hubs.as_ref().unwrap().saved.selected,
            selected_before
        );
        screen.key(Key::Space);
        assert_eq!(screen.app.hub_address(), Some(address.as_str()));
        assert_eq!(
            screen.app.desk_hubs.as_ref().unwrap().saved.current().key(),
            key
        );
    }
}

#[cfg(feature = "hub")]
#[test]
fn local_retirement_opens_on_cancel_and_rejects_a_destination_removed_after_opening() {
    use crate::app::{
        DeskHubs,
        hub_views::tests::FakeLocalHub,
        hubs::{SavedHub, SavedHubs},
    };
    let mut screen = Screen::open(Page::Hubs);
    let remote = SavedHub {
        address: Some("127.0.0.1:9".into()),
        label: Some("Lab".into()),
        ..Default::default()
    };
    let second = SavedHub {
        address: Some("127.0.0.1:10".into()),
        label: Some("Other Lab".into()),
        ..Default::default()
    };
    let mut desk = DeskHubs::for_test(SavedHubs::in_memory(
        vec![SavedHub::default(), remote, second],
        0,
    ));
    let worker = std::sync::Arc::new(FakeLocalHub::default());
    desk.local_ops = Some(worker.clone());
    screen.app.desk_hubs = Some(desk);
    screen.frame(vec![]);
    let opener = Id::unique("settings.row.hub.local.action.remove");
    let modal = Id::unique(("ux-dialog", "retireHub"));
    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert!(
        screen
            .ctx
            .memory(|m| m.has_focus(modal.with("action.cancel")))
    );
    let selected = screen.app.remove_local_view().unwrap().switch_to.unwrap();
    assert_eq!(selected, "127.0.0.1:9");
    screen.tab_to(modal.with("field.destination"));
    screen.key(Key::Enter);
    screen.key(Key::End);
    screen.key(Key::Enter);
    assert_eq!(
        screen.app.remove_local_view().unwrap().switch_to.as_deref(),
        Some("127.0.0.1:10")
    );
    assert_eq!(*worker.retired.lock().unwrap(), 0);
    assert!(screen.app.desk_hubs.as_mut().unwrap().saved.remove(2));
    screen.frame(vec![]);
    screen.tab_to(modal.with("action.confirm"));
    screen.key(Key::Space);
    assert!(screen.app.remove_local_view().unwrap().blocked.is_some());
    assert_eq!(*worker.retired.lock().unwrap(), 0);
    screen.key(Key::Escape);
    assert!(screen.app.remove_local_view().is_none());
    assert!(screen.ctx.memory(|m| m.has_focus(opener)));

    assert!(screen.app.desk_hubs.as_mut().unwrap().saved.remove(1));
    screen.frame(vec![]);
    // With no saved destination when the form opens, retirement detaches this window.
    screen.key(Key::Enter);
    screen.frame(vec![]);
    screen.tab_to(modal.with("action.confirm"));
    screen.key(Key::Enter);
    assert_eq!(*worker.retired.lock().unwrap(), 0);
    screen.key(Key::Space);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while *worker.retired.lock().unwrap() == 0 && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(*worker.retired.lock().unwrap(), 1);
    assert!(screen.app.remove_local_view().is_none());
}

#[test]
fn providers_add_and_edit_forms_dispatch_to_the_selected_target_and_instance() {
    use yaac_core::settings::providers_view;
    use yaac_protocol::{ProviderKind, TargetId, methods::names};
    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.app.client.list_instances(&target);
    screen.frame(vec![]);
    let record = screen
        .app
        .client
        .state
        .targets
        .iter_mut()
        .find(|record| record.entry.id == target)
        .unwrap();
    record
        .providers
        .sort_by_key(|provider| provider.kind.as_str() != "claude");
    let view = providers_view(&screen.app.client.state, &target).unwrap();
    let expected_kind = ProviderKind::new("codex");
    assert_eq!(
        view.kinds,
        [ProviderKind::new("claude"), expected_kind.clone()]
    );
    assert!(view.home_kinds.contains(&expected_kind));
    let row = view.rows.into_iter().find(|row| row.editable).unwrap();

    let requests = |screen: &Screen, method: &str| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, name, _)| name == method)
            .collect::<Vec<_>>()
    };
    let add = Id::unique("settings.section.providerInstances.action");
    screen.tab_to(add);
    assert!(!screen.app.ui.set.providers_add_open);
    screen.key(Key::Enter);
    assert!(screen.app.ui.set.providers_add_open);
    screen.tab_to(Id::unique("settings.flow.addInstance.field.name"));
    screen.frame(vec![Event::Text("canceled instance".into())]);
    screen.tab_to(Id::unique("settings.flow.addInstance.action.cancel"));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_ADD).is_empty());
    screen.key(Key::Space);
    assert!(!screen.app.ui.set.providers_add_open);
    assert!(requests(&screen, names::PROVIDER_INSTANCE_ADD).is_empty());

    screen.tab_to(add);
    screen.key(Key::Enter);
    let choice = Id::unique("settings.row.providerKind.choice");
    assert!(screen.ctx.memory(|m| m.has_focus(choice)));
    assert_eq!(
        screen.app.ui.set.add_kind.as_ref().unwrap().as_str(),
        "claude"
    );
    screen.key(Key::Enter);
    screen.key(Key::End);
    screen.key(Key::Enter);
    assert!(screen.app.ui.menu.is_none());
    assert_eq!(screen.app.ui.set.add_kind.as_ref(), Some(&expected_kind));
    for (field, value) in [("name", "review-instance"), ("socket", "/tmp/review.sock")] {
        screen.tab_to(Id::unique(format!(
            "settings.flow.addInstance.field.{field}"
        )));
        screen.key_with(Key::A, Modifiers::COMMAND);
        screen.frame(vec![Event::Text(value.into())]);
    }
    screen.tab_to(Id::unique("settings.flow.addInstance.field.home"));
    screen.frame(vec![Event::Text("/tmp/review-home".into())]);
    screen.tab_to(Id::unique("settings.flow.addInstance.action.submit"));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_ADD).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let created = requests(&screen, names::PROVIDER_INSTANCE_ADD);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].0.as_ref(), Some(&target));
    assert_eq!(created[0].2["kind"], "codex");
    assert_eq!(created[0].2["name"], "review-instance");
    assert_eq!(created[0].2["endpoint"]["socket"], "/tmp/review.sock");
    assert_eq!(created[0].2["home"], "/tmp/review-home");

    let id = format!("settings.row.provider.{target}.{}", row.instance);
    let edit = Id::unique(format!("{id}.action.edit"));
    screen.tab_to(edit);
    screen.key(Key::Enter);
    assert!(screen.app.ui.set.edit.is_some());
    screen.tab_to(Id::unique("settings.flow.editInstance.field.name"));
    screen.key_with(Key::A, Modifiers::COMMAND);
    screen.frame(vec![Event::Text("discarded edit".into())]);
    screen.tab_to(Id::unique("settings.flow.editInstance.action.cancel"));
    screen.key(Key::Space);
    assert!(screen.app.ui.set.edit.is_none());
    assert!(requests(&screen, names::PROVIDER_INSTANCE_UPDATE).is_empty());
    screen.tab_to(edit);
    screen.key(Key::Enter);
    assert_eq!(screen.app.ui.set.edit.as_ref().unwrap().2, row.config_name);
    for (field, value) in [
        ("name", "renamed-for-review"),
        ("socket", "/tmp/renamed.sock"),
    ] {
        screen.tab_to(Id::unique(format!(
            "settings.flow.editInstance.field.{field}"
        )));
        screen.key_with(Key::A, Modifiers::COMMAND);
        screen.frame(vec![Event::Text(value.into())]);
    }
    screen.tab_to(Id::unique("settings.flow.editInstance.action.submit"));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_UPDATE).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let edited = requests(&screen, names::PROVIDER_INSTANCE_UPDATE);
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0].0.as_ref(), Some(&target));
    assert_eq!(edited[0].2["id"], row.instance.as_str());
    assert_eq!(edited[0].2["name"], "renamed-for-review");
    assert_eq!(edited[0].2["endpoint"]["socket"], "/tmp/renamed.sock");
}

#[cfg(feature = "hub")]
#[test]
fn hub_rename_cancel_keeps_the_old_label_and_save_updates_only_the_chosen_entry() {
    use crate::app::{
        DeskHubs,
        hubs::{SavedHub, SavedHubs},
    };
    let mut screen = Screen::open(Page::Hubs);
    let remote = SavedHub {
        address: Some("127.0.0.1:9".into()),
        label: Some("Lab".into()),
        host_name: Some("Lab PC".into()),
        ..Default::default()
    };
    let key = remote.key();
    screen.app.desk_hubs = Some(DeskHubs::for_test(SavedHubs::in_memory(
        vec![Default::default(), remote],
        0,
    )));
    screen.frame(vec![]);
    let opener = Id::unique(format!("settings.row.hub.{key}.action.rename"));
    let field = Id::unique("settings.flow.renameHub.field.label");
    for save in [false, true] {
        screen.tab_to(opener);
        screen.key(Key::Enter);
        assert!(screen.ctx.memory(|m| m.has_focus(field)));
        screen.key_with(Key::A, Modifiers::COMMAND);
        screen.frame(vec![Event::Text("Downstairs lab".into())]);
        let action = if save { "submit" } else { "cancel" };
        screen.tab_to(Id::unique(format!(
            "settings.flow.renameHub.action.{action}"
        )));
        assert_eq!(screen.app.hub_rows()[1].label, "Lab");
        screen.key(Key::Space);
        assert!(screen.app.ui.hub_rename.is_none());
        let rows = screen.app.hub_rows();
        assert!(rows[0].local && rows[0].selected);
        assert_eq!(rows[1].key, key);
        assert_eq!(rows[1].label, if save { "Downstairs lab" } else { "Lab" });
    }
    screen.tab_to(opener);
    screen.key(Key::Enter);
    assert!(screen.ctx.memory(|m| m.has_focus(field)));
    screen.key_with(Key::A, Modifiers::COMMAND);
    screen.key(Key::Backspace);
    screen.tab_to(Id::unique("settings.flow.renameHub.action.submit"));
    assert_eq!(screen.app.hub_rows()[1].label, "Downstairs lab");
    screen.key(Key::Space);
    let rows = screen.app.hub_rows();
    assert_eq!(rows[1].key, key);
    assert_eq!(rows[1].label, "");
    assert_eq!(rows[1].name, "Lab PC");
}

#[test]
fn advanced_always_and_diagnostic_selection_change_only_the_named_setting() {
    use yaac_protocol::TargetId;

    let mut screen = Screen::open(Page::Advanced);
    screen.app.client.state.hub.always = Some(true);
    screen.frame(vec![]);
    let before = screen.app.demo.as_ref().unwrap().requests().len();
    screen.tab_to(Id::unique("settings.row.hubAlways.toggle"));
    screen.key(Key::Space);
    screen.frame(vec![]);
    let all = screen.app.demo.as_ref().unwrap().requests();
    assert_eq!(
        all.iter()
            .skip(before)
            .filter(|(_, method, data)| {
                method == yaac_core::client::hub_names::SETTINGS_UPDATE && data["always"] == false
            })
            .count(),
        1
    );
    assert_eq!(screen.app.client.state.hub.always, Some(false));

    let expected = TargetId::new("wsl-ubuntu");
    screen.app.ui.set.diag_target = Some(TargetId::new("local"));
    screen.frame(vec![]);
    assert_ne!(screen.app.ui.set.diag_target.as_ref(), Some(&expected));
    screen.tab_to(Id::unique("settings.row.diagnosticTarget.choice"));
    screen.key(Key::Enter);
    screen.key(Key::End);
    screen.key(Key::Enter);
    assert_eq!(screen.app.ui.set.diag_target.as_ref(), Some(&expected));
    assert_eq!(screen.app.client.state.hub.always, Some(false));
}

#[test]
fn provider_home_editor_saves_defaults_and_only_confirms_on_explicit_activation() {
    use yaac_core::settings::providers_view;
    use yaac_protocol::{TargetId, methods::names as method};
    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.app.client.list_instances(&target);
    screen.frame(vec![]);
    let row = providers_view(&screen.app.client.state, &target)
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.home.is_some())
        .unwrap();
    let opener = Id::unique(format!(
        "settings.row.provider.{target}.{}.home.action.change",
        row.instance
    ));
    let path = Id::unique("settings.flow.providerHome.field.path");
    let save = Id::unique("settings.flow.providerHome.action.submit");
    let default = Id::unique("settings.flow.providerHome.action.default");
    let modal = Id::unique(("ux-dialog", "providerHome"));
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, name, data)| {
                name == method::PROVIDER_INSTANCE_UPDATE && data.get("home").is_some()
            })
            .collect::<Vec<_>>()
    };
    assert!(requests(&screen).is_empty());
    screen.tab_to(opener);
    screen.key(Key::Enter);
    assert!(screen.ctx.memory(|m| m.has_focus(path)));
    screen.key(Key::Escape);
    assert!(screen.app.ui.set.home_edit.is_none());
    assert!(requests(&screen).is_empty());

    for accept in [false, true] {
        let before = requests(&screen).len();
        screen.tab_to(opener);
        screen.key(Key::Enter);
        screen.frame(vec![Event::Text("/tmp/settings-home".into())]);
        screen.tab_to(save);
        assert_eq!(requests(&screen).len(), before);
        screen.key(Key::Space);
        screen.frame(vec![]);
        screen.frame(vec![]);
        assert!(
            screen
                .ctx
                .memory(|m| m.has_focus(modal.with("action.cancel")))
        );
        assert_eq!(requests(&screen).len(), before + 1);
        let first = requests(&screen);
        let (to, _, data) = &first[before];
        assert_eq!(to.as_ref(), Some(&target));
        assert_eq!(data["id"], row.instance.as_str());
        assert_eq!(data["home"], "/tmp/settings-home");
        assert_ne!(data["confirmStoreChange"], true);
        if accept {
            screen.tab_to(modal.with("action.change"));
            screen.key(Key::Enter);
            assert_eq!(requests(&screen).len(), before + 1);
            screen.key(Key::Space);
            screen.frame(vec![]);
            let sent = requests(&screen);
            assert_eq!(sent.len(), before + 2);
            let (to, _, data) = sent.last().unwrap();
            assert_eq!(to.as_ref(), Some(&target));
            assert_eq!(data["id"], row.instance.as_str());
            assert_eq!(data["home"], "/tmp/settings-home");
            assert_eq!(data["confirmStoreChange"], true);
        } else {
            screen.key(Key::Escape);
            assert_eq!(requests(&screen).len(), before + 1);
        }
        for _ in 0..4 {
            screen.frame(vec![]);
        }
        assert!(screen.app.client.state.home_confirm.is_none());
    }

    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.tab_to(default);
    let before = requests(&screen).len();
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), before + 1);
    assert!(sent.last().unwrap().2["home"].is_null());
}

#[cfg(feature = "hub")]
#[test]
fn transfer_route_controls_send_the_explicit_answer_for_the_pending_operation() {
    use yaac_core::state::{HubTransfer, HubTransferPhase};
    let method = yaac_protocol::attach::names::TRANSFER_CONFIRM;
    for accept in [true, false] {
        let mut screen = Screen::open(Page::Advanced);
        screen.app.client.state.hub.transfer = Some(HubTransfer {
            op_id: Some("transfer-review".into()),
            target_id: "devbox".into(),
            phase: HubTransferPhase::ConfirmRoutes,
            done: None,
            total: None,
            message: Some("The other target will be disabled.".into()),
        });
        screen.frame(vec![]);
        let requests = |screen: &Screen| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .into_iter()
                .filter(|(_, name, _)| name == method)
                .collect::<Vec<_>>()
        };
        let action = if accept {
            "transferRoutes"
        } else {
            "transferCancel"
        };
        screen.tab_to(Id::unique(format!("settings.row.{action}.action.activate")));
        assert!(requests(&screen).is_empty());
        if accept {
            screen.key(Key::Enter);
            assert!(requests(&screen).is_empty());
        }
        screen.key(Key::Space);
        screen.frame(vec![]);
        let sent = requests(&screen);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].2["opId"], "transfer-review");
        assert_eq!(sent[0].2["accept"], accept);
    }
}

#[test]
fn provider_instance_refresh_and_toggle_wait_for_the_live_target() {
    use yaac_core::settings::providers_view;
    use yaac_protocol::{TargetId, attach::ConnectionStatus, methods::names};

    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.app.client.list_instances(&target);
    screen.frame(vec![]);
    let row = providers_view(&screen.app.client.state, &target)
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.enabled)
        .unwrap();
    let prefix = format!("settings.row.provider.{target}.{}", row.instance);
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, _)| {
                method == names::PROVIDER_REFRESH || method == names::PROVIDER_INSTANCE_UPDATE
            })
            .collect::<Vec<_>>()
    };
    let set_status = |screen: &mut Screen, status| {
        let record = screen
            .app
            .client
            .state
            .targets
            .iter_mut()
            .find(|r| r.entry.id == target)
            .unwrap();
        record.entry.state.status = status;
        screen.frame(vec![]);
    };
    let refresh = Id::unique(format!("{prefix}.action.refresh"));
    let toggle = Id::unique(format!("{prefix}.toggle"));
    set_status(&mut screen, ConnectionStatus::Offline);
    for action in [refresh, toggle] {
        screen.tab_to(action);
        screen.key(Key::Space);
        screen.frame(vec![]);
        assert!(requests(&screen).is_empty());
    }
    set_status(&mut screen, ConnectionStatus::Connected);
    for action in [refresh, toggle] {
        screen.tab_to(action);
        screen.key(Key::Space);
    }
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0.as_ref(), Some(&target));
    assert_eq!(sent[0].2["instance"], row.instance.as_str());
    assert_eq!(sent[1].0.as_ref(), Some(&target));
    assert_eq!(sent[1].2["id"], row.instance.as_str());
    assert_eq!(sent[1].2["enabled"], false);
}

#[test]
fn skills_wrapping_description_and_long_editor_keep_carets_and_save_in_bounds() {
    use yaac_protocol::attach::names;
    crate::anchors::enable(true);
    let mut screen = Screen::open(Page::Skills);
    crate::catalog_settings::seed_demo_catalog(&mut screen.app);
    crate::catalog_settings::open_demo_editor(&mut screen.app, true, false);
    screen.frame(vec![]);
    let description_id = Id::unique("settings.flow.skillEditor.field.description");
    let markdown_id = Id::unique("settings.flow.skillEditor.field.markdown");
    let save = Id::unique("settings.flow.skillEditor.action.save");
    assert!(screen.ctx.memory(|memory| memory.has_focus(description_id)));
    screen.key_with(Key::A, Modifiers::COMMAND);
    screen.frame(vec![Event::Text("é".repeat(121))]);
    screen.frame(vec![]);
    screen.tab_to(save);
    screen.key(Key::Space);
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, _)| method == names::CATALOG_SKILL_SAVE)
            .collect::<Vec<_>>()
    };
    assert!(requests(&screen).is_empty(), "242 UTF-8 bytes is invalid");

    screen.tab_to(description_id);
    screen.key_with(Key::A, Modifiers::COMMAND);
    screen.frame(vec![Event::Paste(
        "First line
Second line"
            .into(),
    )]);
    screen.key(Key::Enter);
    assert!(!screen.ctx.memory(|memory| memory.has_focus(description_id)));
    assert!(
        requests(&screen).is_empty(),
        "Enter leaves the field without saving"
    );

    screen.tab_to(markdown_id);
    screen.key_with(Key::A, Modifiers::COMMAND);
    let markdown = ("A long line that wraps at the desktop minimum. ".repeat(5)
        + "
")
    .repeat(27);
    screen.frame(vec![Event::Paste(markdown.clone())]);
    screen.key_with(Key::End, Modifiers::COMMAND);
    screen.frame(vec![Event::Text("END TEST".into())]);
    screen.frame(vec![]);
    let anchors = crate::anchors::snapshot(&screen.ctx);
    let plate = anchors["settings.flow.skillEditor.field.markdown"].visual;
    let body = screen.ctx.read_response(markdown_id).unwrap();
    assert!(plate.height() <= crate::ux_dialog::field_h(5));
    assert!(body.interact_rect.is_positive());
    assert!(
        plate.contains_rect(body.interact_rect),
        "{plate:?} vs {:?}",
        body.interact_rect
    );
    screen.tab_to(save);
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 1);
    let info = &sent[0].2["skill"]["info"];
    assert_eq!(info["description"], "First line Second line");
    let data = sent[0].2["skill"]["files"][0]["dataBase64"]
        .as_str()
        .unwrap();
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let expected = format!(
        "---\nname: release-notes\ndescription: \"First line Second line\"\n---\n\n{markdown}END TEST"
    );
    assert_eq!(bytes, expected.as_bytes());
}

#[test]
fn provider_discovery_changes_only_the_displayed_target() {
    use yaac_protocol::{TargetId, methods::names};

    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    let other = TargetId::new("local");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.frame(vec![]);
    let writes = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, params)| {
                method == names::DISCOVERY_CAPS && params["update"].is_object()
            })
            .collect::<Vec<_>>()
    };
    let discovery = |screen: &Screen, id: &TargetId| {
        screen
            .app
            .client
            .state
            .target(id)
            .unwrap()
            .session_discovery
    };
    assert_eq!(discovery(&screen, &target), Some(true));
    assert_eq!(discovery(&screen, &other), Some(true));
    screen.tab_to(Id::unique("settings.row.providerDiscovery.toggle"));
    assert!(writes(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = writes(&screen);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.as_ref(), Some(&target));
    assert_eq!(sent[0].2["update"]["autoDiscover"], false);
    assert_eq!(discovery(&screen, &target), Some(false));
    assert_eq!(discovery(&screen, &other), Some(true));
}

#[test]
fn provider_tools_trust_and_guidance_controls_apply_to_the_displayed_instance() {
    use yaac_protocol::{Capability, ModelBestUse, TargetId, methods::names};
    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.app.client.list_instances(&target);
    screen.frame(vec![]);
    let iid = screen
        .app
        .client
        .state
        .target(&target)
        .unwrap()
        .providers
        .iter()
        .find(|p| !p.models.is_empty() && p.capabilities.contains(&Capability::FolderTrust))
        .unwrap()
        .instance
        .clone();
    let prefix = format!("settings.row.provider.{target}.{iid}");
    let requests = |screen: &Screen, method: &str| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, name, _)| name == method)
            .collect::<Vec<_>>()
    };
    let instance = (target.clone(), iid.clone());
    screen.frame(vec![]);
    screen.tab_to(Id::unique(format!("{prefix}.tools.toggle")));
    assert!(!screen.app.client.state.outside_tools.contains(&instance));
    screen.key(Key::Space);
    assert!(screen.app.client.state.outside_tools.contains(&instance));

    screen.tab_to(Id::unique(format!("{prefix}.trust.toggle")));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_UPDATE).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let trust = requests(&screen, names::PROVIDER_INSTANCE_UPDATE);
    assert_eq!(trust.len(), 1);
    assert_eq!(trust[0].0.as_ref(), Some(&target));
    assert_eq!(trust[0].2["id"], iid.as_str());
    assert_eq!(trust[0].2["trustFolders"], false);

    for _ in 0..4 {
        screen.frame(vec![]);
    }
    let provider = screen
        .app
        .client
        .state
        .targets
        .iter_mut()
        .find(|record| record.entry.id == target)
        .unwrap()
        .providers
        .iter_mut()
        .find(|provider| provider.instance == iid)
        .unwrap();
    provider
        .capabilities
        .extend([Capability::ModelBestUse, Capability::ModelAvailability]);
    let model = &mut provider.models[0];
    model.best_use = Some(ModelBestUse {
        summary: "Original guidance".into(),
        custom: true,
    });
    let model_id = model.id.clone();
    let specific = model
        .resolved_model
        .clone()
        .unwrap_or_else(|| model_id.clone());
    let model_row = format!("{prefix}.model.{model_id}");
    screen.frame(vec![]);
    screen.tab_to(Id::unique(format!("{prefix}.modelGuidance")));
    assert!(screen.app.ui.set.model_guidance_panel.is_none());
    screen.key(Key::Enter);
    assert_eq!(
        screen.app.ui.set.model_guidance_panel.as_ref(),
        Some(&instance)
    );
    let edit = Id::unique(format!("{model_row}.action.edit"));
    for commit in [false, true] {
        screen.tab_to(edit);
        assert!(screen.app.ui.set.model_guidance_edit.is_none());
        screen.key(Key::Enter);
        assert_eq!(
            screen.app.ui.set.model_guidance_edit.as_ref().unwrap().text,
            "Original guidance"
        );
        screen.key_with(Key::A, Modifiers::COMMAND);
        screen.frame(vec![Event::Text("Updated guidance".into())]);
        let button = if commit { "submit" } else { "cancel" };
        screen.tab_to(Id::unique(format!(
            "settings.flow.modelGuidance.action.{button}"
        )));
        assert!(requests(&screen, names::PROVIDER_MODEL_BEST_USE_SET).is_empty());
        screen.key(Key::Space);
        screen.frame(vec![]);
        assert!(screen.app.ui.set.model_guidance_edit.is_none());
        let sent = requests(&screen, names::PROVIDER_MODEL_BEST_USE_SET);
        assert_eq!(sent.len(), usize::from(commit));
        if commit {
            assert_eq!(sent[0].0.as_ref(), Some(&target));
            assert_eq!(sent[0].2["instance"], iid.as_str());
            assert_eq!(sent[0].2["model"], model_id.as_str());
            assert_eq!(sent[0].2["expectedModel"], specific.as_str());
            assert_eq!(sent[0].2["summary"], "Updated guidance");
        }
    }

    screen.tab_to(Id::unique(format!("{model_row}.action.reset")));
    screen.key(Key::Enter);
    assert_eq!(
        requests(&screen, names::PROVIDER_MODEL_BEST_USE_SET).len(),
        1
    );
    screen.key(Key::Space);
    screen.frame(vec![]);
    let reset = requests(&screen, names::PROVIDER_MODEL_BEST_USE_SET);
    assert_eq!(reset.len(), 2);
    assert_eq!(reset[1].0.as_ref(), Some(&target));
    assert_eq!(reset[1].2["instance"], iid.as_str());
    assert_eq!(reset[1].2["model"], model_id.as_str());
    assert!(reset[1].2["summary"].is_null());

    screen.tab_to(Id::unique(format!("{model_row}.toggle")));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_SET_MODEL_ENABLED).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let enabled = requests(&screen, names::PROVIDER_INSTANCE_SET_MODEL_ENABLED);
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].0.as_ref(), Some(&target));
    assert_eq!(enabled[0].2["instance"], iid.as_str());
    assert_eq!(enabled[0].2["model"], model_id.as_str());
    assert_eq!(enabled[0].2["enabled"], false);
}

#[cfg(feature = "hub")]
#[test]
fn transfer_refresh_queries_candidates_and_cancelling_the_confirmation_sends_no_start() {
    use yaac_protocol::attach::{HubTransferCandidate, names};
    let mut screen = Screen::open(Page::Advanced);
    let requests = |screen: &Screen, method: &str| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, name, _)| name == method)
            .count()
    };
    screen.tab_to(Id::unique("settings.section.transfer.action.refresh"));
    assert_eq!(requests(&screen, names::TRANSFER_CANDIDATES), 0);
    screen.key(Key::Space);
    screen.frame(vec![]);
    assert_eq!(requests(&screen, names::TRANSFER_CANDIDATES), 1);
    let id = yaac_protocol::TargetId::new("devbox");
    screen.app.client.state.hub.transfer_candidates = Some(Ok(vec![HubTransferCandidate {
        target_id: id.clone(),
        label: "devbox".into(),
        eligible: true,
        reason: None,
        warning: None,
    }]));
    screen.app.ui.transfer_target = Some(id.clone());
    screen.frame(vec![]);
    let start = Id::unique("settings.row.transferStart.action.activate");
    screen.tab_to(start);
    assert!(screen.app.ui.transfer_confirm.is_none());
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert_eq!(screen.app.ui.transfer_confirm.as_ref(), Some(&id));
    screen.key(Key::Escape);
    for _ in 0..3 {
        screen.frame(vec![]);
    }
    assert!(screen.app.ui.transfer_confirm.is_none());
    assert_eq!(requests(&screen, names::TRANSFER_START), 0);
    assert_eq!(requests(&screen, names::TRANSFER_CANDIDATES), 1);
}

#[derive(Default)]
struct PlatformProbe {
    requests: std::sync::Mutex<Vec<String>>,
    reply: Option<std::path::PathBuf>,
}

impl crate::platform::PlatformHooks for PlatformProbe {
    fn pick_folder(&self, title: &str) -> Option<std::path::PathBuf> {
        self.requests.lock().unwrap().push(title.into());
        self.reply.clone()
    }

    fn pick_file(
        &self,
        title: &str,
        filter: Option<crate::platform::Filter<'_>>,
    ) -> Option<std::path::PathBuf> {
        let filter = filter.unwrap();
        self.requests.lock().unwrap().push(format!(
            "{title}{}: {}",
            filter.name,
            filter.extensions.join(",")
        ));
        self.reply.clone()
    }

    fn open_url(&self, url: &str) -> std::io::Result<()> {
        self.requests.lock().unwrap().push(url.into());
        Ok(())
    }
}

#[test]
fn skills_new_refresh_save_and_close_apply_the_form_values() {
    use yaac_protocol::attach::names;
    let mut screen = Screen::open(Page::Skills);
    crate::anchors::enable(true);
    crate::catalog_settings::seed_demo_catalog(&mut screen.app);
    screen.frame(vec![]);
    let method_count = |screen: &Screen, method: &str| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .iter()
            .filter(|(_, name, _)| name == method)
            .count()
    };
    let initial_lists = method_count(&screen, names::CATALOG_SKILLS);
    screen.tab_to(Id::unique("settings.section.catalog.action.refresh"));
    screen.key(Key::Space);
    screen.frame(vec![]);
    assert_eq!(
        method_count(&screen, names::CATALOG_SKILLS),
        initial_lists + 1
    );

    let new = Id::unique("settings.section.catalog.action.new");
    screen.tab_to(new);
    assert!(!crate::anchors::snapshot(&screen.ctx).contains_key("settings.flow.skillEditor.title"));
    screen.key(Key::Enter);
    screen.frame(vec![]);
    assert!(crate::anchors::snapshot(&screen.ctx).contains_key("settings.flow.skillEditor.title"));
    for (field, value) in [
        ("skillId", "yaac.reviewed-skill"),
        ("description", "Wrap the description"),
        ("markdown", "Instructions from the editor."),
    ] {
        screen.tab_to(Id::unique(format!(
            "settings.flow.skillEditor.field.{field}"
        )));
        screen.frame(vec![Event::Text(value.into())]);
    }
    let save = Id::unique("settings.flow.skillEditor.action.save");
    for (before, automatic) in [false, true].into_iter().enumerate() {
        if automatic {
            screen.tab_to(Id::unique("settings.row.skillActivation.choice"));
            screen.key(Key::Enter);
            screen.key(Key::End);
            screen.key(Key::Enter);
        }
        screen.tab_to(save);
        assert_eq!(method_count(&screen, names::CATALOG_SKILL_SAVE), before);
        screen.key(Key::Space);
        for _ in 0..4 {
            screen.frame(vec![]);
        }
        let requests = screen.app.demo.as_ref().unwrap().requests();
        let saves: Vec<_> = requests
            .iter()
            .filter(|(_, name, _)| name == names::CATALOG_SKILL_SAVE)
            .collect();
        assert_eq!(saves.len(), before + 1);
        let bundle = &saves[before].2["skill"];
        assert_eq!(bundle["info"]["id"], "yaac.reviewed-skill");
        assert_eq!(bundle["info"]["description"], "Wrap the description");
        assert_eq!(bundle["info"]["automatic"], automatic);
        use base64::Engine;
        let body = base64::engine::general_purpose::STANDARD
            .decode(bundle["files"][0]["dataBase64"].as_str().unwrap())
            .unwrap();
        assert_eq!(body, b"---\nname: reviewed-skill\ndescription: \"Wrap the description\"\n---\n\nInstructions from the editor.");
    }
    screen.tab_to(Id::unique("settings.flow.skillEditor.action.close"));
    assert!(crate::anchors::snapshot(&screen.ctx).contains_key("settings.flow.skillEditor.title"));
    screen.key(Key::Space);
    screen.frame(vec![]);
    assert!(!crate::anchors::snapshot(&screen.ctx).contains_key("settings.flow.skillEditor.title"));
    assert_eq!(method_count(&screen, names::CATALOG_SKILL_SAVE), 2);
}

#[test]
fn native_settings_imports_request_the_expected_chooser_and_apply_its_reply() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    crate::anchors::enable(true);
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("SKILL.md"), "---\nname: yaac.imported-review\ndescription: Import from the picker.\n---\n\nFixture instructions.").unwrap();
    let skill_probe = Arc::new(PlatformProbe {
        reply: Some(temp.path().to_owned()),
        ..Default::default()
    });
    let mut screen = Screen::open(Page::Skills);
    crate::catalog_settings::seed_demo_catalog(&mut screen.app);
    screen.frame(vec![]);
    screen.tab_to(Id::unique("settings.section.catalog.action.import"));
    assert!(skill_probe.requests.lock().unwrap().is_empty());
    crate::platform::with_test_hooks(skill_probe.clone(), || screen.key(Key::Space));
    let editor = "settings.flow.skillEditor.field.skillId";
    let deadline = Instant::now() + Duration::from_secs(2);
    while !crate::anchors::snapshot(&screen.ctx).contains_key(editor) {
        assert!(
            Instant::now() < deadline,
            "the imported skill editor did not open"
        );
        std::thread::yield_now();
        screen.frame(vec![]);
    }
    assert_eq!(
        *skill_probe.requests.lock().unwrap(),
        ["Choose a folder containing SKILL.md"]
    );
    screen.tab_to(Id::unique("settings.flow.skillEditor.action.save"));
    let method = yaac_protocol::attach::names::CATALOG_SKILL_SAVE;
    assert!(
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .iter()
            .all(|(_, name, _)| name != method)
    );
    screen.key(Key::Space);
    screen.frame(vec![]);
    let calls = screen.app.demo.as_ref().unwrap().requests();
    let saves: Vec<_> = calls.iter().filter(|(_, name, _)| name == method).collect();
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0].2["skill"]["info"]["id"], "yaac.imported-review");

    let theme = temp.path().join("review-theme.json");
    std::fs::write(
        &theme,
        r##"{"name":"Review chooser theme","base":"dark","colors":{"primary":"#398BED"}}"##,
    )
    .unwrap();
    let theme_probe = Arc::new(PlatformProbe {
        reply: Some(theme),
        ..Default::default()
    });
    let mut screen = Screen::open(Page::Appearance);
    screen.app.client.state.hub.attached = false;
    screen.frame(vec![]);
    screen.tab_to(Id::unique("settings.action.importTheme"));
    assert!(screen.app.ui.themes.current().is_none());
    assert!(theme_probe.requests.lock().unwrap().is_empty());
    crate::platform::with_test_hooks(theme_probe.clone(), || screen.key(Key::Space));
    let deadline = Instant::now() + Duration::from_secs(2);
    while screen.app.ui.themes.current().is_none() {
        assert!(
            Instant::now() < deadline,
            "the file chooser reply did not apply the theme"
        );
        std::thread::yield_now();
        screen.app.theme_upkeep();
        screen.frame(vec![]);
    }
    assert_eq!(
        screen.app.ui.themes.current().unwrap().name,
        "Review chooser theme"
    );
    assert_eq!(*theme_probe.requests.lock().unwrap(), ["YAAC theme: json"]);
}

#[test]
fn about_troubleshoot_submits_the_typed_symptom_to_the_ready_target() {
    use yaac_protocol::{
        Capability, EffortId, EffortInfo, ModelId, ProviderStatus, TargetId,
        attach::ConnectionStatus, methods::names,
    };

    let mut screen = Screen::open(Page::About);
    let id = TargetId::new("devbox");
    let model = "diagnosis-fixture";
    let effort = "diagnosis-fixture-medium";
    for target in &mut screen.app.client.state.targets {
        target.entry.state.status = ConnectionStatus::Offline;
    }
    let target = screen
        .app
        .client
        .state
        .targets
        .iter_mut()
        .find(|target| target.entry.id == id)
        .unwrap();
    target.entry.state.status = ConnectionStatus::Connected;
    let provider = target.providers.first_mut().unwrap();
    provider.status = ProviderStatus::Ready;
    provider.capabilities.push(Capability::Troubleshoot);
    let instance = provider.instance.clone();
    let advertised = provider.models.first_mut().unwrap();
    advertised.id = ModelId::new(model);
    advertised.display_name = "Opus 5.5".into();
    advertised.hidden = false;
    advertised.efforts = vec![EffortInfo {
        id: EffortId::new(effort),
        display_name: Some("Medium".into()),
        description: None,
    }];
    screen.frame(vec![]);
    assert!(!screen.app.troubleshoot.open);
    let disclosure = Id::unique("settings.section.troubleshoot.action.show");
    screen.tab_to(disclosure);
    screen.key(Key::Space);
    assert!(screen.app.troubleshoot.open);
    let symptom = "The window is blank.";
    assert!(screen.app.troubleshoot.symptom.is_empty());
    screen.tab_to(Id::unique("settings.flow.troubleshoot.field.symptom"));
    screen.frame(vec![Event::Text(symptom.into())]);
    let diagnose = Id::unique("settings.row.diagnose.action.activate");
    let requests = |screen: &Screen| {
        screen
            .app
            .demo
            .as_ref()
            .unwrap()
            .requests()
            .into_iter()
            .filter(|(_, method, _)| method == names::DIAGNOSTICS_TROUBLESHOOT)
            .collect::<Vec<_>>()
    };
    screen.tab_to(diagnose);
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.as_ref(), Some(&id));
    assert_eq!(sent[0].2["instance"], instance.as_str());
    assert_eq!(sent[0].2["model"], model);
    assert_eq!(sent[0].2["effort"], effort);
    assert_eq!(sent[0].2["symptom"], symptom);
}

#[test]
fn about_source_and_release_controls_each_request_the_displayed_url_once() {
    let mut screen = Screen::open(Page::About);
    let probe = std::sync::Arc::new(PlatformProbe::default());
    crate::platform::with_test_hooks(probe.clone(), || {
        for (i, (id, expected)) in [
            ("projectReleases", "https://github.com/lelemm/yaac/releases"),
            ("projectSource", "https://github.com/lelemm/yaac"),
        ]
        .into_iter()
        .enumerate()
        {
            screen.tab_to(Id::unique(format!("settings.row.{id}.action.activate")));
            assert_eq!(probe.requests.lock().unwrap().len(), i);
            screen.key(Key::Space);
            let calls = probe.requests.lock().unwrap();
            assert_eq!(calls.len(), i + 1);
            assert_eq!(calls[i], expected);
        }
    });
}
