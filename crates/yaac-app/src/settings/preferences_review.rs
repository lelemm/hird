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
        let import = screen.app.fonts.settings_test_imports();
        let prefix = format!("settings.row.{}", setting.as_str());
        let button = Id::unique(format!("{prefix}.action.import"));
        let selector = Id::unique(format!("{prefix}.choice"));
        screen.tab_to(selector);
        screen.frame(vec![]);
        let import_hit = screen.ctx.read_response(button).unwrap().rect;
        let selector_hit = screen.ctx.read_response(selector).unwrap().rect;
        assert!(import_hit.right() <= selector_hit.left());
        assert!(import().is_none());
        assert!(screen.app.ui.menu.is_none());
        screen.click_at(
            button,
            pos2(import_hit.right() - 1.0, import_hit.center().y),
        );
        assert!(import() == Some(role));
        assert!(import().is_none());
        screen.click_at(
            selector,
            pos2(selector_hit.left() + 1.0, selector_hit.center().y),
        );
        assert_eq!(screen.app.ui.menu, Some(Menu::Preference(setting)));
        assert!(import().is_none());
        screen.key(Key::Escape);
    }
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
fn about_remote_pc_update_confirms_the_current_identity_and_sends_once() {
    let own = "0.1.0+1075";
    let mut screen = Screen::open(Page::About);
    let demo = screen.app.demo.clone().unwrap();
    screen.app.client = yaac_core::client::Client::new(
        Box::new(demo),
        own,
        yaac_protocol::ClientId::new("settings-update-review"),
    );
    screen.app.pump_demo();
    screen.app.client.state.hub.build = Some("0.1.0+1074".into());
    screen.app.client.state.hub.hub_id = Some("lab-hub".into());
    screen.app.client.state.hub.host_name = Some("Lab".into());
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
    assert!(
        screen
            .ctx
            .memory(|m| m.has_focus(modal.with("action.cancel")))
    );
    screen.app.client.state.hub.hub_id = Some("other-hub".into());
    screen.frame(vec![]);
    assert!(screen.app.ui.pc_update_confirm.is_none());
    assert!(requests(&screen).is_empty());
    screen.app.client.state.hub.hub_id = Some("lab-hub".into());
    screen.tab_to(opener);
    screen.key(Key::Enter);
    screen.frame(vec![]);
    screen.tab_to(modal.with("action.confirm"));
    screen.key(Key::Enter);
    assert!(requests(&screen).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let sent = requests(&screen);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2["build"], own);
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
    use yaac_protocol::{TargetId, methods::names};
    let mut screen = Screen::open(Page::Providers);
    let target = TargetId::new("devbox");
    screen.app.ui.set.providers_target = Some(target.clone());
    screen.app.client.list_instances(&target);
    screen.frame(vec![]);
    let view = providers_view(&screen.app.client.state, &target).unwrap();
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
    let choice = Id::unique("settings.row.providerKind.choice");
    assert!(screen.ctx.memory(|m| m.has_focus(choice)));
    screen.key(Key::Enter);
    screen.key(Key::Home);
    screen.key(Key::Enter);
    assert!(screen.app.ui.menu.is_none());
    let kind = screen.app.ui.set.add_kind.clone().unwrap();
    for (field, value) in [("name", "review-instance"), ("socket", "/tmp/review.sock")] {
        screen.tab_to(Id::unique(format!(
            "settings.flow.addInstance.field.{field}"
        )));
        screen.frame(vec![Event::Text(value.into())]);
    }
    let home = view.home_kinds.contains(&kind);
    if home {
        screen.tab_to(Id::unique("settings.flow.addInstance.field.home"));
        screen.frame(vec![Event::Text("/tmp/review-home".into())]);
    }
    screen.tab_to(Id::unique("settings.flow.addInstance.action.submit"));
    assert!(requests(&screen, names::PROVIDER_INSTANCE_ADD).is_empty());
    screen.key(Key::Space);
    screen.frame(vec![]);
    let created = requests(&screen, names::PROVIDER_INSTANCE_ADD);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].0.as_ref(), Some(&target));
    assert_eq!(created[0].2["kind"], kind.as_str());
    assert_eq!(created[0].2["name"], "review-instance");
    assert_eq!(created[0].2["endpoint"]["socket"], "/tmp/review.sock");
    if home {
        assert_eq!(created[0].2["home"], "/tmp/review-home");
    }

    let id = format!("settings.row.provider.{target}.{}", row.instance);
    let edit = Id::unique(format!("{id}.action.edit"));
    screen.tab_to(edit);
    screen.key(Key::Enter);
    assert!(screen.app.ui.set.edit.is_some());
    screen.tab_to(Id::unique("settings.flow.editInstance.action.cancel"));
    screen.key(Key::Space);
    assert!(screen.app.ui.set.edit.is_none());
    assert!(requests(&screen, names::PROVIDER_INSTANCE_UPDATE).is_empty());
    screen.tab_to(edit);
    screen.key(Key::Enter);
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
}

#[test]
fn advanced_always_and_diagnostic_selection_change_only_the_named_setting() {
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

    let expected = screen
        .app
        .client
        .state
        .targets
        .last()
        .unwrap()
        .entry
        .id
        .clone();
    assert!(screen.app.ui.set.diag_target.is_none());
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
    screen.frame(vec![Event::Paste(markdown)]);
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
    assert!(bytes.ends_with(b"END TEST"));
}
