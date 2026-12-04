//! The settings shortcut table and conflict dialog.

use serde::Serialize;

use crate::commands::{self, Bindings, COMMANDS, Cmd, Group, Scope};
use crate::dialog_view::{Action, Block, DialogView, DialogWidth, Span};
use crate::keys::Chord;

pub const RECORD_HELP: &str = "Choose a shortcut to record it. Esc cancels and Backspace clears it.";
pub const RECORD_LABEL: &str = "Press a shortcut…";
pub const SHORTCUT_LABEL: &str = "Shortcut";
pub const TERMINAL_LABEL: &str = "In terminal";
pub const CLEAR_LABEL: &str = "Clear";
pub const RESET_LABEL: &str = "Reset";
pub const RESET_ALL_LABEL: &str = "Reset all";
pub const CLEAR_DISABLED: &str = "This command has no shortcut.";
pub const RESET_DISABLED: &str = "This command already uses its default shortcut.";
pub const RESET_ALL_DISABLED: &str = "All shortcuts and terminal routing are already at their defaults.";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    #[serde(skip)]
    pub command: Cmd,
    pub id: &'static str,
    pub name: &'static str,
    pub caption: String,
    pub shortcut: String,
    pub fixed: Option<&'static str>,
    pub recording: bool,
    pub unbound: bool,
    pub clear: bool,
    pub reset: bool,
    pub in_terminal: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub rows: Vec<Row>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardView {
    pub sections: Vec<Section>,
    pub reset_all: bool,
    pub record_help: &'static str,
    pub record_label: &'static str,
    pub shortcut_label: &'static str,
    pub terminal_label: &'static str,
    pub clear_label: &'static str,
    pub reset_label: &'static str,
    pub reset_all_label: &'static str,
    pub clear_disabled: &'static str,
    pub reset_disabled: &'static str,
    pub reset_all_disabled: &'static str,
}

fn scope_reason(command: Cmd) -> Option<&'static str> {
    match commands::def_of(command).scope {
        Scope::Global => None,
        Scope::Local(scope) => Some(scope),
    }
}

pub fn view(bindings: &Bindings, recording: Option<Cmd>) -> KeyboardView {
    let sections = Group::ALL
        .into_iter()
        .map(|group| Section {
            id: group.id(),
            title: group.label(),
            rows: COMMANDS
                .iter()
                .filter(|definition| definition.group == group)
                .map(|definition| {
                    let command = definition.cmd;
                    let fixed = scope_reason(command);
                    let chords = bindings.chords(command);
                    let unbound = chords.is_empty();
                    let recording = recording == Some(command);
                    let shortcut = if recording {
                        RECORD_LABEL.to_owned()
                    } else if unbound {
                        "Add a key".to_owned()
                    } else {
                        bindings.label(command)
                    };
                    let mut caption = definition.explain.to_owned();
                    if let Some(scope) = fixed {
                        caption.push_str(" · ");
                        caption.push_str(scope);
                    }
                    if let Some(note) = chords.iter().find_map(commands::os_note) {
                        caption.push_str(" · ");
                        caption.push_str(note);
                    }
                    Row {
                        command,
                        id: definition.id,
                        name: definition.name,
                        caption,
                        shortcut,
                        fixed,
                        recording,
                        unbound,
                        clear: fixed.is_none() && !unbound,
                        reset: fixed.is_none() && bindings.is_changed(command),
                        in_terminal: (fixed.is_none()
                            || matches!(command, Cmd::NextTerminal | Cmd::PrevTerminal))
                        .then(|| bindings.works_in_terminal(command)),
                    }
                })
                .collect(),
        })
        .collect();
    KeyboardView {
        sections,
        reset_all: !bindings.overrides.0.is_empty() || !bindings.in_terminal.is_empty(),
        record_help: RECORD_HELP,
        record_label: RECORD_LABEL,
        shortcut_label: SHORTCUT_LABEL,
        terminal_label: TERMINAL_LABEL,
        clear_label: CLEAR_LABEL,
        reset_label: RESET_LABEL,
        reset_all_label: RESET_ALL_LABEL,
        clear_disabled: CLEAR_DISABLED,
        reset_disabled: RESET_DISABLED,
        reset_all_disabled: RESET_ALL_DISABLED,
    }
}

pub fn conflict(command: Cmd, chord: &Chord, other: Cmd) -> DialogView {
    let mut view = DialogView::new(
        "keyboardConflict",
        "Replace shortcut?",
        DialogWidth::Confirm,
    );
    let from = commands::def_of(other).name;
    let to = commands::def_of(command).name;
    let detail = match scope_reason(other) {
        Some(scope) => {
            format!("{chord} is fixed for {from} {scope}. Choose another shortcut for {to}.")
        }
        None => format!("{chord} is used by {from}. Assign it to {to} instead?"),
    };
    view.body.push(Block::Prose {
        spans: vec![Span {
            text: detail,
            bold: false,
        }],
    });
    if scope_reason(other).is_none() {
        view.actions
            .push(Action::primary("replace", "Replace").explicit(true));
    }
    view.actions.push(Action::cancel());
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_only_override_enables_reset_all_and_keeps_fixed_keys() {
        let mut bindings = Bindings::default();
        bindings.set_in_terminal(Cmd::NextTerminal, false);
        let view = view(&bindings, None);
        assert!(view.reset_all);
        let next = view
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .find(|row| row.command == Cmd::NextTerminal)
            .unwrap();
        assert!(next.fixed.is_some());
        assert_eq!(next.in_terminal, Some(false));
        assert!(!next.clear && !next.reset);
    }
}
