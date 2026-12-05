//! Every dialog's actions and their two properties, in one table (the owner's rule,
//! 2026-12-03): the **danger** look (the filled red button) only for what cannot be taken back —
//! deleting, revoking, removing, granting the never-ask mode — and **explicit** activation (the
//! dialog opens on Cancel, no Enter presses it) for those and for what needs care but loses
//! nothing (Paste, Update now, Ultrafast), in the regular primary's look.

use hird_core::dialog_view::{self, ActionKind, DialogView};
use hird_core::key::ThreadKey;

/// (dialog, action, danger look, explicit activation)
type Row = (&'static str, &'static str, bool, bool);

fn rows(v: &DialogView, id: &'static str) -> Vec<(String, String, bool, bool)> {
    v.actions
        .iter()
        .filter(|a| a.kind != ActionKind::Cancel)
        .map(|a| {
            (
                id.to_owned(),
                a.name.clone(),
                a.kind == ActionKind::Danger,
                a.explicit,
            )
        })
        .collect()
}

fn mode(escalates: bool, workers: bool) -> DialogView {
    use hird_core::mode_confirm::{ConfirmView, ModeRecipient, ModeTarget, PendingModeConfirm};
    let key = ThreadKey::new("local", "t");
    let v = ConfirmView {
        title: "Let this agent act without asking?".into(),
        mode_name: "bypass permissions".into(),
        body: ("In ".into(), " mode…".into()),
        lines: Vec::new(),
        facts: Vec::new(),
        notes: Vec::new(),
        escalates,
        footer: String::new(),
        confirm_label: if workers {
            "Only this thread".into()
        } else {
            "Bypass permissions".into()
        },
    };
    let pending = PendingModeConfirm {
        chosen: None,
        workers: if workers {
            vec![ModeRecipient {
                key: ThreadKey::new("local", "w"),
                interrupt: false,
                label: "worker".into(),
            }]
        } else {
            Vec::new()
        },
        interrupt_root: false,
        target: ModeTarget::Thread(key),
        mode: "bypass".into(),
    };
    hird_core::mode_confirm::dialog(&v, &pending, false)
}

fn target_dialogs() -> Vec<(DialogView, &'static str)> {
    use hird_core::settings::targets_page::{self, ActionId, SetupInput};
    use hird_core::ssh_setup::{InstalledKey, Phase, SetupRecord, SignInMethod, SshConn, SshSetup};
    use hird_core::state::AppState;

    let mut state = AppState::new();
    state.set_targets(
        serde_json::from_value(serde_json::json!([{
            "id": "devbox", "name": "Development",
            "transport": { "kind": "ssh", "host": "devbox" },
            "enabled": true, "state": { "status": "connected" }
        }]))
        .unwrap(),
    );
    let target_dialog = |state: &AppState, id| {
        targets_page::targets_page(state, false, None, None)
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .flat_map(|row| row.actions.iter())
            .find(|action| action.id == id)
            .unwrap()
            .confirm
            .as_ref()
            .unwrap()
            .dialog(false)
    };
    let remove = target_dialog(&state, ActionId::Remove);
    let record = SetupRecord::InstalledByHird {
        key: InstalledKey {
            line: "test public key".into(),
            comment: "fixture".into(),
        },
        date: "2026-12-03".into(),
    };
    state.ssh_records.insert("devbox".into(), record.clone());
    let remove_installed = target_dialog(&state, ActionId::Remove);
    let revoke = target_dialog(&state, ActionId::Revoke);
    let mut setup = SshSetup::new(
        SshConn {
            name: "Development".into(),
            host: "devbox".into(),
            user: "dev".into(),
            port: 22,
        },
        0,
    );
    setup.phase = Phase::Ready(record);
    let ready = targets_page::setup_flow(
        &setup,
        SetupInput {
            host: "devbox",
            port: "22",
            method: SignInMethod::Password,
            credential_revealed: false,
            local_key_picker: false,
        },
    );
    let revoke_ready = ready
        .actions
        .iter()
        .find(|a| a.id == ActionId::RevokeReady)
        .unwrap()
        .confirm
        .as_ref()
        .unwrap()
        .dialog(false);
    vec![
        (remove, "target-remove"),
        (remove_installed, "target-remove-installed"),
        (revoke, "target-revoke"),
        (revoke_ready, "target-revoke-ready"),
    ]
}

#[test]
fn the_danger_look_is_only_for_the_irreversible_and_explicit_activation_is_its_own() {
    use hird_core::commands::Cmd;
    use hird_core::keys::Chord;
    use hird_core::settings::{HomeConfirm, auxiliary, hubs, keyboard, skills};

    let key = ThreadKey::new("local", "t");
    let delete = hird_core::thread_menu::DeleteDialog {
        key: key.clone(),
        title: "Delete “t”?".into(),
        harness_label: None,
        also_in_harness: false,
    }
    .view();
    let archive = hird_core::thread_menu::ArchiveDialog {
        key: key.clone(),
        title: "Archive “t”?".into(),
        body: "It moves to Archived.",
    }
    .view();
    let update = hird_core::components::UpdateNowDialog {
        target: "devbox".into(),
        title: "Update hirdd on devbox now?".into(),
        body: "2 turns are interrupted.".into(),
    }
    .view();
    let mut got: Vec<(String, String, bool, bool)> = Vec::new();
    let retire = hubs::RemoveLocalView {
        title: "Remove this PC?".into(),
        text: "Retire the local hub.".into(),
        switch_choices: vec![],
        switch_needed: false,
        switch_to: None,
        blocked: None,
    };
    let home = HomeConfirm {
        target: "local".into(),
        instance: "test".into(),
        home: None,
        current: Some("/old".into()),
        next: Some("/new".into()),
    };
    for (v, id) in [
        (delete, "delete"),
        (archive, "archive"),
        (update, "update-now"),
        (dialog_view::paste_confirm(3, false), "paste"),
        (dialog_view::ultrafast_consent(), "ultrafast"),
        (mode(true, false), "mode"),
        (mode(true, true), "mode-workers-never-ask"),
        (mode(false, true), "mode-workers-asking"),
        (dialog_view::quit(), "quit"),
        (dialog_view::rename("t"), "rename"),
        (dialog_view::open_address("5173", None), "open-address"),
        (
            dialog_view::page_dialog(1, "localhost", "Leave?", ""),
            "page",
        ),
        (skills::remove_dialog("hird.test", None), "skill-remove"),
        (home.dialog(None), "provider-home"),
        (retire.dialog(), "hub-retire"),
        (
            hubs::Confirmation::RemoveSaved.dialog("Remove?", ""),
            "hub-remove",
        ),
        (
            hubs::Confirmation::Reclaim.dialog("Reclaim?", ""),
            "hub-reclaim",
        ),
        (
            hubs::Confirmation::Transfer.dialog("Transfer?", ""),
            "hub-transfer",
        ),
        (
            hubs::Confirmation::UpdatePc.dialog("Update?", ""),
            "hub-update-pc",
        ),
        (
            keyboard::conflict(
                Cmd::Commander,
                &Chord::key(true, false, false, "K"),
                Cmd::SearchThreads,
            ),
            "keyboard-conflict",
        ),
        (auxiliary::clear_cache_confirmation(), "clear-cache"),
    ]
    .into_iter()
    .chain(target_dialogs())
    {
        got.extend(rows(&v, id));
    }
    let want: &[Row] = &[
        // Irreversible: the danger look, explicit.
        ("delete", "delete", true, true),
        ("mode", "confirm", true, true),
        ("mode-workers-never-ask", "confirm", true, true),
        ("target-remove", "removeOnly", true, true),
        ("target-remove-installed", "removeOnly", true, true),
        ("target-revoke", "revoke", true, true),
        ("target-revoke-ready", "revokeReady", true, true),
        ("skill-remove", "remove", true, true),
        ("hub-remove", "confirm", true, true),
        ("hub-retire", "confirm", true, true),
        // The wider never-ask scope: explicit, quiet (as reviewed).
        ("mode-workers-never-ask", "all", false, true),
        ("target-remove-installed", "revokeFirst", false, true),
        // Care, nothing lost: explicit in the regular look.
        ("update-now", "update", false, true),
        ("paste", "paste", false, true),
        ("ultrafast", "enable", false, true),
        ("provider-home", "change", false, true),
        ("hub-reclaim", "confirm", false, true),
        ("hub-transfer", "confirm", false, true),
        ("hub-update-pc", "confirm", false, true),
        ("keyboard-conflict", "replace", false, true),
        ("clear-cache", "confirm", false, true),
        // Reversible or harmless: regular, Enter.
        ("archive", "archive", false, false),
        ("mode-workers-asking", "confirm", false, false),
        ("mode-workers-asking", "all", false, false),
        ("quit", "quit", false, false),
        ("rename", "rename", false, false),
        ("open-address", "open", false, false),
        ("page", "ok", false, false),
    ];
    let want: Vec<(String, String, bool, bool)> = want
        .iter()
        .map(|(d, a, x, e)| ((*d).to_owned(), (*a).to_owned(), *x, *e))
        .collect();
    for w in &want {
        assert!(got.contains(w), "missing or different: {w:?}\ngot: {got:?}");
    }
    assert_eq!(
        got.len(),
        want.len(),
        "every action is in the table: {got:?}"
    );
    // The danger look is always explicit.
    assert!(
        got.iter()
            .all(|(_, _, danger, explicit)| !danger || *explicit)
    );
}
