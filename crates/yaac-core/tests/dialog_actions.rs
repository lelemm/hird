//! Every dialog's actions and their two properties, in one table (the owner's rule,
//! 2026-12-03): the **danger** look (the filled red button) only for what cannot be taken back —
//! deleting, revoking, removing, granting the never-ask mode — and **explicit** activation (the
//! dialog opens on Cancel, no Enter presses it) for those and for what needs care but loses
//! nothing (Paste, Update now, Ultrafast), in the regular primary's look.

use yaac_core::dialog_view::{self, ActionKind, DialogView};
use yaac_core::key::ThreadKey;

/// (dialog, action, danger look, explicit activation)
type Row = (&'static str, &'static str, bool, bool);

fn rows(v: &DialogView, id: &'static str) -> Vec<(String, String, bool, bool)> {
    v.actions.iter().filter(|a| a.kind != ActionKind::Cancel).map(|a| (id.to_owned(), a.name.clone(), a.kind == ActionKind::Danger, a.explicit)).collect()
}

fn mode(escalates: bool, workers: bool) -> DialogView {
    use yaac_core::mode_confirm::{ConfirmView, ModeRecipient, ModeTarget, PendingModeConfirm};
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
        confirm_label: if workers { "Only this thread".into() } else { "Bypass permissions".into() },
    };
    let pending = PendingModeConfirm {
        chosen: None,
        workers: if workers { vec![ModeRecipient { key: ThreadKey::new("local", "w"), interrupt: false, label: "worker".into() }] } else { Vec::new() },
        interrupt_root: false,
        target: ModeTarget::Thread(key),
        mode: "bypass".into(),
    };
    yaac_core::mode_confirm::dialog(&v, &pending, false)
}

#[test]
fn the_danger_look_is_only_for_the_irreversible_and_explicit_activation_is_its_own() {
    let key = ThreadKey::new("local", "t");
    let delete = yaac_core::thread_menu::DeleteDialog { key: key.clone(), title: "Delete “t”?".into(), harness_label: None, also_in_harness: false }.view();
    let archive = yaac_core::thread_menu::ArchiveDialog { key: key.clone(), title: "Archive “t”?".into(), body: "It moves to Archived." }.view();
    let update = yaac_core::components::UpdateNowDialog { target: "devbox".into(), title: "Update yaacd on devbox now?".into(), body: "2 turns are interrupted.".into() }.view();
    let mut got: Vec<(String, String, bool, bool)> = Vec::new();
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
        (dialog_view::page_dialog(1, "localhost", "Leave?", ""), "page"),
    ] {
        got.extend(rows(&v, id));
    }
    let want: &[Row] = &[
        // Irreversible: the danger look, explicit.
        ("delete", "delete", true, true),
        ("mode", "confirm", true, true),
        ("mode-workers-never-ask", "confirm", true, true),
        // The wider never-ask scope: explicit, quiet (as reviewed).
        ("mode-workers-never-ask", "all", false, true),
        // Care, nothing lost: explicit in the regular look.
        ("update-now", "update", false, true),
        ("paste", "paste", false, true),
        ("ultrafast", "enable", false, true),
        // Reversible or harmless: regular, Enter.
        ("archive", "archive", false, false),
        ("mode-workers-asking", "confirm", false, false),
        ("mode-workers-asking", "all", false, false),
        ("quit", "quit", false, false),
        ("rename", "rename", false, false),
        ("open-address", "open", false, false),
        ("page", "ok", false, false),
    ];
    let want: Vec<(String, String, bool, bool)> = want.iter().map(|(d, a, x, e)| ((*d).to_owned(), (*a).to_owned(), *x, *e)).collect();
    for w in &want {
        assert!(got.contains(w), "missing or different: {w:?}\ngot: {got:?}");
    }
    assert_eq!(got.len(), want.len(), "every action is in the table: {got:?}");
    // The danger look is always explicit.
    assert!(got.iter().all(|(_, _, danger, explicit)| !danger || *explicit));
}
