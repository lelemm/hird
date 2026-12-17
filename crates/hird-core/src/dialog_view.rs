//! The dialogs' shared descriptor (the UX refresh, spec-stage3 §B): what a dialog shows, in
//! which order, and which of its actions Enter and Esc reach. One host and one layout for every
//! dialog — title · 16 · body · 24 · actions — so a dialog is plain data here and every
//! renderer walks it the same way; the app keeps its drafts and live state and builds the view
//! from them each frame.
//!
//! The keyboard rules live here, not in a renderer: [`DialogView::enter_action`] (Enter confirms
//! only a non-destructive primary), [`DialogView::esc_action`] (Esc cancels, except while an
//! agent's request is pending: Later is not Cancel), [`DialogView::initial_focus`] (the first
//! field, or Cancel for a destructive confirmation).
//!
//! The common design every renderer follows, so a native mapping of the descriptor inherits it:
//!
//! - **One keyboard owner.** While a dialog is open it owns the keyboard: no key reaches the
//!   window under it (no shell shortcut, no Commander). A floating surface opened inside it (a
//!   selector's menu, the date's calendar) owns the keys while it is open — its arrows, Enter,
//!   Tab and Esc — and gives the focus back to its trigger when it closes; then the dialog has
//!   them again.
//! - **One terminal action.** A dialog instance ends with at most one action. When one input
//!   batch would press several (Esc with Space on a focused button, Enter with a click),
//!   [`DialogView::settle`] picks one: the cancelling one wins an ambiguous batch, else the
//!   first.
//! - **Explicit activation, and the danger style apart.** An action marked
//!   [`Action::explicit`] (activation; see [`Action::danger`] for the filled danger
//!   button, or any choice that grants what cannot be taken back, like a never-ask mode for
//!   one thread or for all its workers) is never pressed by a key but Space on its own focused
//!   button: not Enter, with or without modifiers; the dialog opens on Cancel. A
//!   [`Action::keyless`] action (a handoff fork, P33) is pressed only by its button too, but the
//!   dialog opens where the user writes.
//! - **Where the focus returns.** Closing gives the focus back to the control that opened the
//!   dialog; when that was a menu's row (gone with the menu), to the menu's trigger — the row
//!   or button that owned the menu — and when that is gone too, to nothing in particular.
//! - **What is being confirmed is readable.** [`DialogView::accessible_name`] is the title,
//!   [`DialogView::accessible_description`] the body's prose, facts and status rows; a field's
//!   accessible label is its group's label.
//!
//! Anchor ids: `dialog.<id>`, `dialog.<id>.title`, `dialog.<id>.field.<name>` (every control
//! in the body: fields, selectors, checkboxes, disclosures), `dialog.<id>.action.<name>`.

use serde::Serialize;
use hird_protocol::{DialogNode, DialogRequest, RequestState, dialog_tree};

use crate::design::depth;
use crate::dialogs::{self, ButtonStyle, DialogDraft};
use crate::keys::Chord;

/// The card's width: a confirmation or a form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DialogWidth {
    /// `depth::DIALOG_CONFIRM` (440).
    Confirm,
    /// `depth::DIALOG_FORM` (560).
    Form,
}

impl DialogWidth {
    /// In logical units.
    pub fn units(self) -> f32 {
        match self {
            Self::Confirm => depth::DIALOG_CONFIRM,
            Self::Form => depth::DIALOG_FORM,
        }
    }
}

/// One dialog, as shown this frame.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogView {
    /// Stable: the anchor ids start `dialog.<id>`.
    pub id: String,
    /// View title 20/28 bold; it wraps.
    pub title: String,
    pub width: DialogWidth,
    /// Groups 16 apart.
    pub body: Vec<Block>,
    /// Bottom-left, in order (primary first), 8 apart.
    pub actions: Vec<Action>,
    /// Esc does not dismiss it: an agent's pending request (it has a Later, not a Cancel).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keeps_on_esc: bool,
    /// The field it opens on, when not the first (a list's filter, P614).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

/// One block of a dialog's body.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Block {
    /// A paragraph of a confirmation: UI 14/20, primary text; runs may be bold (a mode's name).
    Prose { spans: Vec<Span> },
    /// A label (caption, secondary) · 4 · its value or controls; an optional caption line 4
    /// under the value. Facts (`Thread`, `Machine`, `Folder`) are groups with a text value.
    Group {
        label: String,
        value: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// A selector in the S1 grammar on its own line: its label (secondary) and value
    /// (primary) in one control, opening a flat menu. Its text starts on the body's edge (its
    /// plate reaches into the padding).
    Selector(Selector),
    /// A glyph in a 16 slot (the glyph carries the state) and UI 14 text, never tinted.
    Status { tone: Tone, text: String },
    /// The checkbox from the sheet, with its label.
    Check {
        name: String,
        label: String,
        checked: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        tip: Option<String>,
    },
    /// A quiet small button whose verb changes (`Show transcript preview` ↔ `Hide preview`);
    /// open, the revealed block under it: a code surface with its own max height.
    Disclosure {
        name: String,
        closed: String,
        open: String,
        is_open: bool,
        /// The revealed text (mono), or None while it is being read (`waiting` shows).
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        /// Shown in the block while `body` is None.
        waiting: String,
    },
    /// A small quiet button on its own line (its verb on the body's edge), with a caption
    /// after it: "Use the repository root" · `/home/dev/api`.
    Button {
        name: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// A list to choose from inside the dialog (a folder browser): a header line (where it is,
    /// and an action on it), rows of 32 on a code surface that scrolls past its own max height,
    /// or a note while it reads or when it fails.
    List(ListView),
    /// A region the renderer draws itself from what the dialog belongs to — an integrator's
    /// layout (docs/16-external-dialogs.md), walked by the renderer's generic layout code on the
    /// dialog tokens. Its height is measured; its controls join the dialog's Tab order where
    /// it stands.
    Embedded { name: String },
}

/// A list inside a dialog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListView {
    pub name: String,
    /// Where it is (a folder), mono.
    pub header: String,
    /// An action on the header's line ("Use this folder"): its name and label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<(String, String)>,
    /// Its rows: an id and a label.
    pub items: Vec<(String, String)>,
    /// Instead of rows, or under them: "Reading the folder…", an error, "Only the first …".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The field that filters it (P613, P614): while that field has the focus, Up and Down move
    /// this list's cursor and Enter chooses the row under it (with no cursor, Enter is the
    /// dialog's as usual); an edit of the field puts the cursor away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// A checklist (the Tags dialog): each row's box, in `items`' order. A click or Space on
    /// the row under the cursor ticks or unticks it (a toggle of the row's id); Enter is never
    /// the list's but the dialog's (Save).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<bool>>,
    /// A dot of this colour (`#rrggbb`) at the end of each row, in `items`' order (a tag's).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dots: Vec<String>,
}

/// A run of prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
}

/// A group's value.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Value {
    /// Text, UI 14/20 primary; it wraps.
    Text { text: String },
    /// Controls on one line, in order (one field; an amount and its unit).
    Controls { controls: Vec<Control> },
}

/// A control inside a group.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Control {
    /// An input: 32 high, or `lines` × 20 + 2 × 12 when it has several lines. Invalid, a
    /// failed edge and `error` under it.
    Field {
        name: String,
        value: String,
        placeholder: String,
        /// 1 for a one-line field.
        lines: u32,
        /// Its width in units; None for the whole line (what the line's other controls leave).
        #[serde(skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Selector(Selector),
    /// An icon action (a date field's calendar): 32 square.
    Icon { name: String, icon: char, tip: String },
    /// A quiet button beside a field ("Browse…").
    Button { name: String, label: String },
}

/// A selector and its menu.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selector {
    pub name: String,
    /// Secondary, before the value; may be empty inside a labelled group.
    pub label: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The flat menu it opens; empty: it does not open (`reason` says why).
    pub menu: Vec<MenuEntry>,
    /// A caption line 4 under it (a selector on its own line only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl Selector {
    /// The item ids of its menu, in order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.menu.iter().filter_map(|e| match e {
            MenuEntry::Item { id, .. } => Some(id.as_str()),
            MenuEntry::Header { .. } => None,
        })
    }
}

/// One entry of a selector's flat menu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MenuEntry {
    /// A group's caption header.
    Header { label: String },
    /// A choice: its id, label, a caption at its end (`default`), a second caption line
    /// (a folder), and why it cannot be chosen.
    Item {
        id: String,
        label: String,
        checked: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        trailing: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        disabled: Option<String>,
    },
}

/// A status row's glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Info,
    /// Also a destructive warning: the glyph says it, the text stays primary.
    Warning,
    /// An error that arrived while the dialog was open (the draft is kept).
    Error,
}

/// One button of the action row. Its key hint is not its own: [`DialogView::hint`] derives
/// it from the keys the dialog answers, so the two cannot disagree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub name: String,
    pub label: String,
    pub kind: ActionKind,
    /// Only the button confirms it, never a key (a handoff fork, P33).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keyless: bool,
    /// Activation must be explicit, whatever the button looks like: never a key but Space on
    /// the focused button, and the dialog opens on Cancel (see the module's rules).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub explicit: bool,
    /// Why it cannot be pressed now; None when it can. Shown after the row (caption,
    /// secondary), and the button's tooltip and accessible description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    /// Kept in sight on the action row's last line when the row is longer than the footer
    /// shows (it scrolls past three rows): Cancel and Close, an integrator dialog's Dismiss
    /// and Later — the ways out are never scrolled away.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    /// Filled: one per dialog.
    Primary,
    /// The filled danger button: only for what cannot be taken back — deleting, revoking,
    /// removing, granting the never-ask mode (the owner's rule, 2026-12-03). Always explicit.
    Danger,
    /// Quiet.
    Quiet,
    /// Quiet, `Esc` as its hint: what Esc does.
    Cancel,
}

/// A thread's or a project's name inside a dialog's title: in typographic quotes (names have
/// spaces and punctuation). Label/value groups show names bare.
pub fn quoted(name: &str) -> String {
    format!("“{name}”")
}

/// The Esc hint.
pub const ESC: &str = "Esc";

impl Action {
    /// The filled primary: what Enter confirms.
    pub fn primary(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Primary, keyless: false, explicit: false, disabled: None, pinned: false }
    }

    /// The filled danger primary: never a key.
    pub fn danger(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Danger, keyless: true, explicit: true, disabled: None, pinned: false }
    }

    pub fn quiet(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Quiet, keyless: true, explicit: false, disabled: None, pinned: false }
    }

    /// `Cancel` with `Esc`.
    pub fn cancel() -> Self {
        Self { name: "cancel".into(), label: "Cancel".into(), kind: ActionKind::Cancel, keyless: false, explicit: false, disabled: None, pinned: true }
    }

    /// The only action of a dialog with nothing to do: `Close`, which Esc presses too.
    pub fn close() -> Self {
        Self { name: "close".into(), label: "Close".into(), kind: ActionKind::Cancel, keyless: false, explicit: false, disabled: None, pinned: true }
    }

    /// Unavailable now, for `why`.
    #[must_use]
    pub fn disabled(mut self, why: Option<impl Into<String>>) -> Self {
        self.disabled = why.map(Into::into);
        self
    }

    /// Requires explicit activation when `on`, keeping its look: the dialog opens on Cancel,
    /// no Enter (with any modifiers) presses it, Space or a click does. What only needs care
    /// (Paste, Update now) is explicit in the regular primary's look; the danger look is
    /// [`Self::danger`]'s.
    #[must_use]
    pub fn explicit(mut self, on: bool) -> Self {
        self.explicit |= on;
        self.keyless |= on;
        self
    }

    /// Kept in sight on the row's last line when the action row scrolls ([`Self::pinned`]).
    #[must_use]
    pub fn pinned(mut self) -> Self {
        self.pinned = true;
        self
    }

    /// Confirmed only with the button, never a key.
    #[must_use]
    pub fn keyless(mut self) -> Self {
        self.keyless = true;
        self
    }

    pub fn enabled(&self) -> bool {
        self.disabled.is_none()
    }
}

impl Block {
    /// A paragraph of plain text.
    pub fn prose(text: impl Into<String>) -> Self {
        Self::Prose { spans: vec![Span { text: text.into(), bold: false }] }
    }

    /// A label and a text value (a fact).
    pub fn fact(label: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Group { label: label.into(), value: Value::Text { text: text.into() }, caption: None }
    }

    /// A label and one full-width one-line field.
    pub fn field(label: impl Into<String>, name: &str, value: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self::Group {
            label: label.into(),
            value: Value::Controls { controls: vec![Control::Field { name: name.into(), value: value.into(), placeholder: placeholder.into(), lines: 1, width: None, error: None }] },
            caption: None,
        }
    }

    pub fn info(text: impl Into<String>) -> Self {
        Self::Status { tone: Tone::Info, text: text.into() }
    }

    pub fn warning(text: impl Into<String>) -> Self {
        Self::Status { tone: Tone::Warning, text: text.into() }
    }

    /// With a caption line under its value (a group only).
    #[must_use]
    pub fn with_caption(mut self, c: Option<impl Into<String>>) -> Self {
        if let Self::Group { caption, .. } = &mut self {
            *caption = c.map(Into::into);
        }
        self
    }

    /// The names of the controls in this block, in order.
    pub fn controls(&self) -> Vec<&str> {
        match self {
            Self::Group { value: Value::Controls { controls }, .. } => controls
                .iter()
                .map(|c| match c {
                    Control::Field { name, .. } | Control::Icon { name, .. } | Control::Button { name, .. } => name.as_str(),
                    Control::Selector(s) => s.name.as_str(),
                })
                .collect(),
            Self::Selector(s) => vec![s.name.as_str()],
            Self::Check { name, .. } | Self::Disclosure { name, .. } | Self::Button { name, .. } => vec![name.as_str()],
            Self::List(l) => l.action.iter().map(|(n, _)| n.as_str()).chain(std::iter::once(l.name.as_str())).collect(),
            Self::Prose { .. } | Self::Group { .. } | Self::Status { .. } | Self::Embedded { .. } => Vec::new(),
        }
    }
}

impl DialogView {
    pub fn new(id: &str, title: impl Into<String>, width: DialogWidth) -> Self {
        Self { id: id.into(), title: title.into(), width, body: Vec::new(), actions: Vec::new(), keeps_on_esc: false, focus: None }
    }

    /// Whether one of its actions needs explicit activation (it then opens on Cancel).
    pub fn explicit(&self) -> bool {
        self.actions.iter().any(|a| a.explicit)
    }

    /// The one action a batch of presses ends the dialog with: the cancelling one (Cancel,
    /// Close, what Esc presses) wins an ambiguous batch; else the first.
    pub fn settle<'a>(&self, pressed: &[&'a str]) -> Option<&'a str> {
        let cancels = |n: &str| self.actions.iter().any(|a| a.name == n && a.kind == ActionKind::Cancel);
        pressed.iter().copied().find(|n| cancels(n)).or_else(|| pressed.first().copied())
    }

    /// Its accessible name: the title.
    pub fn accessible_name(&self) -> &str {
        &self.title
    }

    /// Its accessible description: what it asks the user to confirm — the prose, the facts
    /// ("Machine: devbox") and the status rows, in order.
    pub fn accessible_description(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for b in &self.body {
            match b {
                Block::Prose { spans } => out.push(spans.iter().map(|s| s.text.as_str()).collect()),
                Block::Group { label, value: Value::Text { text }, .. } => out.push(format!("{label}: {text}")),
                Block::Status { text, .. } => out.push(text.clone()),
                _ => {}
            }
        }
        out.join(" ")
    }

    /// The accessible label of a field: its group's label; in a group of several fields, the
    /// group's label and the field's name ("Until date", "Until time").
    pub fn field_label(&self, name: &str) -> Option<String> {
        self.body.iter().find_map(|b| match b {
            Block::Group { label, value: Value::Controls { controls }, .. } => {
                let fields = controls.iter().filter(|c| matches!(c, Control::Field { .. })).count();
                controls.iter().any(|c| matches!(c, Control::Field { name: n, .. } if n == name)).then(|| if fields > 1 { format!("{label} {name}") } else { label.clone() })
            }
            _ => None,
        })
    }

    /// Whether the dialog opens with the focus in a field of several lines (where Enter
    /// breaks the line).
    fn opens_in_lines(&self) -> bool {
        let Some(focus) = self.initial_focus() else { return false };
        self.body.iter().any(|b| match b {
            Block::Group { value: Value::Controls { controls }, .. } => {
                controls.iter().any(|c| matches!(c, Control::Field { name, lines, .. } if *lines > 1 && focus == format!("field.{name}")))
            }
            _ => false,
        })
    }

    /// The chord that confirms: Enter, or Ctrl+Enter when the dialog opens in a field of
    /// several lines.
    pub fn enter_chord(&self) -> Chord {
        Chord::key(self.opens_in_lines(), false, false, "Enter")
    }

    /// What [`Self::enter_chord`] presses: the primary, when it is not destructive, not
    /// confirmed by its button only, and can be pressed now. A destructive action is never
    /// bound to a key.
    pub fn enter_action(&self) -> Option<&str> {
        self.actions.iter().find(|a| a.kind == ActionKind::Primary && !a.keyless && !a.explicit && a.enabled()).map(|a| a.name.as_str())
    }

    /// What Enter presses before this pass's edits are known: the primary Enter may reach
    /// ([`Self::enter_action`]) whether or not it can be pressed now — an edit in the same input
    /// batch may make it valid (or not); the caller decides on the updated draft.
    pub fn enter_candidate(&self) -> Option<&str> {
        self.actions.iter().find(|a| a.kind == ActionKind::Primary && !a.keyless && !a.explicit).map(|a| a.name.as_str())
    }

    /// The key hint inside `a`'s button: the confirming chord on what it confirms, `Esc` on
    /// what Esc presses, nothing else. From the same rules the keys follow.
    pub fn hint(&self, a: &Action) -> Option<String> {
        if self.enter_action() == Some(a.name.as_str()) {
            Some(crate::keys::format_chords(&[self.enter_chord()]))
        } else if self.esc_action() == Some(a.name.as_str()) {
            Some(ESC.to_owned())
        } else {
            None
        }
    }

    /// What Esc presses: Cancel (or Close), or a dialog's only action — never while an agent's
    /// request is pending.
    pub fn esc_action(&self) -> Option<&str> {
        if self.keeps_on_esc {
            return None;
        }
        // An acknowledgement (one action, not destructive): Esc presses it too.
        if let [only] = self.actions.as_slice()
            && !only.explicit
        {
            return Some(only.name.as_str());
        }
        self.actions.iter().find(|a| a.kind == ActionKind::Cancel).map(|a| a.name.as_str())
    }

    /// What has the focus as it opens: Cancel for a destructive confirmation; else the field
    /// it names ([`Self::focus`]), else the first field; else the primary (or the first action).
    pub fn initial_focus(&self) -> Option<String> {
        if self.explicit() {
            // Cancel; without one (a pending request has Later), the last quiet action.
            let calm = self.actions.iter().find(|a| a.kind == ActionKind::Cancel).or_else(|| self.actions.iter().rev().find(|a| a.kind == ActionKind::Quiet && !a.explicit));
            return calm.map(|a| format!("action.{}", a.name));
        }
        if let Some(f) = &self.focus {
            return Some(format!("field.{f}"));
        }
        let field = self.body.iter().find_map(|b| match b {
            Block::Group { value: Value::Controls { controls }, .. } => controls.iter().find_map(|c| match c {
                Control::Field { name, .. } => Some(name.clone()),
                _ => None,
            }),
            _ => None,
        });
        if let Some(f) = field {
            return Some(format!("field.{f}"));
        }
        // Never a disabled action: the enabled primary, else the first enabled action.
        self.actions.iter().find(|a| a.kind == ActionKind::Primary && !a.explicit && a.enabled()).or_else(|| self.actions.iter().find(|a| a.enabled())).map(|a| format!("action.{}", a.name))
    }

    /// The anchor id of one of its parts (`title`, `field.<name>`, `action.<name>`).
    pub fn anchor(&self, part: &str) -> String {
        format!("dialog.{}.{part}", self.id)
    }
}

/// "Quit HIRD?" — Quit from the Commander or its key while the tray is not in use: Quit
/// (Enter) or Cancel. The hub keeps running either way.
pub fn quit() -> DialogView {
    let mut v = DialogView::new("quit", "Quit HIRD?", DialogWidth::Confirm);
    v.body.push(Block::prose("The window closes. The hub keeps running, and so do the agents' turns; open HIRD again to see them."));
    v.actions = vec![Action::primary("quit", "Quit"), Action::cancel()];
    v
}

/// An update that did not install (D136), said once as the window starts: one OK (Enter or
/// Esc).
pub fn update_failed(message: &str) -> DialogView {
    let mut v = DialogView::new("update-notice", "The update was not installed", DialogWidth::Confirm);
    v.body.push(Block::prose(message));
    v.actions = vec![Action::primary("ok", "OK")];
    v
}

/// The terminal's multi-line paste question: the lines run as they arrive, so Paste is
/// explicit (the dialog opens on Cancel) in the regular primary's look (nothing is lost), with
/// "Don't ask again" (`dont_ask`).
pub fn paste_confirm(lines: usize, dont_ask: bool) -> DialogView {
    let title = if lines == 1 { "Paste 1 line?".to_owned() } else { format!("Paste {lines} lines?") };
    let mut v = DialogView::new("paste", title, DialogWidth::Confirm);
    v.body.push(Block::warning("Without bracketed paste each line runs in the terminal as it arrives."));
    v.body.push(Block::Check { name: "dont_ask".into(), label: "Don't ask again".into(), checked: dont_ask, tip: Some("Settings → Terminal can turn the question back on.".into()) });
    v.actions = vec![Action::primary("paste", "Paste").explicit(true), Action::cancel()];
    v
}

/// A page's own dialog in the side pane's browser: `alert` (kind 0: OK), `confirm` (1: OK and
/// Cancel) or `prompt` (2: a field, OK and Cancel), titled by the page's origin. It is not an
/// agent's request: Esc cancels it.
pub fn page_dialog(kind: u32, origin: &str, message: &str, text: &str) -> DialogView {
    let title = if origin.is_empty() { "This page says".to_owned() } else { format!("{origin} says") };
    let mut v = DialogView::new("page", title, DialogWidth::Confirm);
    v.body.push(Block::prose(message));
    if kind == 2 {
        v.body.push(Block::Group {
            label: "Answer".into(),
            value: Value::Controls { controls: vec![Control::Field { name: "answer".into(), value: text.into(), placeholder: String::new(), lines: 1, width: None, error: None }] },
            caption: None,
        });
    }
    v.actions = if kind == 0 { vec![Action::primary("ok", "OK")] } else { vec![Action::primary("ok", "OK"), Action::cancel()] };
    v
}

/// A user gesture on a link in an isolated HTML document.
pub fn confirm_external_link(url: &str) -> DialogView {
    let mut v = DialogView::new("external-link", "Open in your browser?", DialogWidth::Confirm);
    v.body.push(Block::prose(url));
    v.actions = vec![Action::primary("open", "Open").explicit(true), Action::cancel()];
    v
}

#[cfg(test)]
#[test]
fn an_external_snapshot_link_opens_on_cancel() {
    let url = "https://example.org/next";
    let view = confirm_external_link(url);
    assert_eq!(view.body, vec![Block::prose(url)]);
    assert_eq!(view.initial_focus().as_deref(), Some("action.cancel"));
    assert!(view.enter_action().is_none());
}

/// "Open in browser…" from the side pane's `+` menu: an address (a URL or a port on the
/// thread's machine), Open in browser (Enter) and Cancel. A failure shows inside it and keeps
/// what was typed.
pub fn open_address(address: &str, error: Option<&str>) -> DialogView {
    let mut v = DialogView::new("open-address", "Open in browser", DialogWidth::Confirm);
    v.body.push(Block::Group {
        label: "Address".into(),
        value: Value::Controls {
            controls: vec![Control::Field { name: "address".into(), value: address.into(), placeholder: "URL or port".into(), lines: 1, width: None, error: error.map(str::to_owned) }],
        },
        caption: Some("A port opens on the thread's machine.".into()),
    });
    let why = address.trim().is_empty().then_some("Enter a URL or a port");
    v.actions = vec![Action::primary("open", "Open in browser").disabled(why), Action::cancel()];
    v
}

/// Rename (a row's menu, under `threadRename`): the title (`title`), Rename (Enter;
/// unavailable while empty) and Cancel.
pub fn rename(title: &str) -> DialogView {
    let mut v = DialogView::new("rename", "Rename thread", DialogWidth::Confirm);
    v.body.push(Block::field("Title", "title", title, "A name for the thread"));
    let why = title.trim().is_empty().then_some("Give it a name");
    v.actions = vec![Action::primary("rename", "Rename").disabled(why), Action::cancel()];
    v
}

/// Ultrafast's consent for the session: "Enable Ultrafast" explicit (no key; it opens on Cancel)
/// in the regular primary's look — it can be switched back — and Cancel.
pub fn ultrafast_consent() -> DialogView {
    let mut v = DialogView::new("ultrafast", crate::controls::ULTRAFAST_CONFIRM_TITLE, DialogWidth::Confirm);
    v.body.push(Block::warning(crate::controls::ULTRAFAST_CONFIRM_BODY));
    v.actions = vec![Action::primary("enable", "Enable Ultrafast").explicit(true), Action::cancel()];
    v
}

/// Presentation rules for the embedded integrator form in an inbox dialog.
pub mod inbox_layout {
    use super::{DialogNode, dialog_tree};
    use crate::design::{control, line, space, text};
    use std::borrow::Cow;

    pub const FIELD_MAX: f32 = 480.0;
    pub const SLIDER_MIN: f32 = 120.0;
    pub const SLIDER_MAX: f32 = 360.0;
    pub const SLIDER_RESERVE: f32 = 64.0;
    pub const SLIDER_READOUT: f32 = 40.0;
    pub const INTERACTIVE_HEIGHT: f32 = 26.0;
    pub const SLIDER_RAIL: f32 = space::S;
    pub const SLIDER_THUMB: f32 = INTERACTIVE_HEIGHT * 2.0 / 2.5;
    pub const SLIDER_THUMB_ASPECT: f32 = 0.75;
    pub const SLIDER_THUMB_RADIUS: u8 = 5;
    pub const TABLE_COLUMN_GAP: f32 = space::M;
    pub const TABLE_COLUMN_MIN: f32 = space::XXL;
    pub const TABLE_ROW_PAD: f32 = space::S;

    /// The equal-share cap applies to all columns before the final flexible one.
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TableColumns {
        pub content_columns: usize,
        pub equal_shares: usize,
    }

    pub fn table_columns(columns: &[String], rows: &[Vec<String>]) -> TableColumns {
        let count = columns.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
        TableColumns { content_columns: count - 1, equal_shares: count }
    }

    impl TableColumns {
        #[allow(clippy::cast_precision_loss, reason = "column counts for a UI table")]
        pub fn widths(&self, available: f32, natural: impl FnMut(usize) -> f32) -> Vec<f32> {
            let gaps = TABLE_COLUMN_GAP * self.content_columns as f32;
            let share = ((available - gaps) / self.equal_shares as f32).max(TABLE_COLUMN_MIN);
            let mut widths: Vec<f32> = (0..self.content_columns).map(natural).map(|width| width.min(share)).collect();
            let used = widths.iter().sum::<f32>() + gaps;
            widths.push((available - used).max(TABLE_COLUMN_MIN));
            widths
        }
    }

    /// Projects egui's fallback underscore breaks into a native text layout.
    /// The original cell remains the accessible text.
    pub fn table_native_text(text: &str) -> Cow<'_, str> {
        if text.contains('_') && !text.chars().any(char::is_whitespace) {
            Cow::Owned(text.replace('_', "_\u{200b}"))
        } else {
            Cow::Borrowed(text)
        }
    }

    /// Numeric label values and fixed copy are common to the form renderers.
    pub fn progress_label(value: Option<f64>) -> String {
        value.map_or_else(|| "Working…".to_owned(), |value| format!("{:.0}%", value.clamp(0.0, 1.0) * 100.0))
    }

    pub fn caption(node: &DialogNode) -> Option<Cow<'_, str>> {
        let input = dialog_tree::input(node)?;
        let label = input.label.as_deref()?;
        Some(if input.required == Some(true) { Cow::Owned(format!("{label} *")) } else { Cow::Borrowed(label) })
    }

    pub fn hint(node: &DialogNode) -> &str {
        match node {
            DialogNode::TextInput(t) => t.placeholder.as_deref().unwrap_or_default(),
            DialogNode::Number(_) => "0",
            DialogNode::Date(_) => "YYYY-MM-DD",
            DialogNode::Select(s) => s.placeholder.as_deref().unwrap_or("Choose…"),
            _ => "",
        }
    }

    /// The choice's stable menu anchor and the exact value sent in the draft.
    #[derive(serde::Serialize)]
    pub struct SelectOption<'a> {
        pub id: String,
        pub value: &'a str,
        pub label: &'a str,
        pub detail: Option<&'a str>,
    }

    pub fn select_options(select: &hird_protocol::DialogSelect) -> impl Iterator<Item = SelectOption<'_>> {
        select.options.iter().map(|option| SelectOption {
            id: format!("dialog.select.{}.{}", select.input.id, option.value),
            value: &option.value,
            label: &option.label,
            detail: option.detail.as_deref(),
        })
    }

    pub fn field_lines(node: &DialogNode) -> u32 {
        if matches!(node, DialogNode::TextInput(t) if t.multiline == Some(true)) { 3 } else { 1 }
    }

    pub use crate::design::control::field_height;

    pub fn metrics() -> serde_json::Value {
        serde_json::json!({
            "fieldMax": FIELD_MAX,
            "sliderMin": SLIDER_MIN, "sliderMax": SLIDER_MAX, "sliderReserve": SLIDER_RESERVE,
            "sliderReadout": SLIDER_READOUT, "interactiveHeight": INTERACTIVE_HEIGHT,
            "sliderRail": SLIDER_RAIL, "sliderThumb": SLIDER_THUMB,
            "sliderThumbWidth": SLIDER_THUMB * SLIDER_THUMB_ASPECT,
            "sliderThumbRadius": SLIDER_THUMB_RADIUS,
            "tableColumnGap": TABLE_COLUMN_GAP, "tableColumnMin": TABLE_COLUMN_MIN,
            "tableRowPad": TABLE_ROW_PAD,
            "toggleRadius": control::TOGGLE_H / 2.0, "toggleKnob": control::TOGGLE_H - space::HAIR * 2.0,
            "toggleLead": control::TOGGLE_W + space::XS * 2.0 + crate::design::row::GAP,
            "checkLead": control::CHECK + space::XS + crate::design::row::GAP,
            "checkHeight": text::UI.line + line::FOCUS * 2.0,
        })
    }
}

/// Stable anchors and action names for an integrator request in the shared host.
pub const INBOX_ID: &str = "inbox";
pub const INBOX_ACTION_PREFIX: &str = "b:";

/// The inbox dialog's view: who asks (and whether it is still there), the integrator's layout
/// as an embedded region, its buttons as the action row (a danger one explicit), then Dismiss
/// (the integrator is told it was cancelled) and Later (it only hides; it stays in Needs you).
/// A pending request is never dismissed by Esc. Once answered: what was chosen, or that the
/// outcome is unknown, and Close.
///
/// Each of the integrator's buttons is available by its own rules against `draft`
/// ([`dialogs::blocked`]): one that cannot answer yet is disabled with the reason, naming the
/// input in its way (`Choose an environment`); Dismiss and Later always can be pressed.
pub fn inbox(d: &DialogRequest, draft: &DialogDraft, state: &RequestState, source_line: &str, summary: Option<&str>, target_name: &str) -> DialogView {
    let mut v = DialogView::new(INBOX_ID, d.title.clone(), DialogWidth::Form);
    v.body.push(Block::Prose { spans: vec![Span { text: source_line.to_owned(), bold: false }] });
    if let Some(gone) = dialogs::gone_line(d) {
        v.body.push(Block::warning(gone));
    }
    match state {
        RequestState::Pending => {
            v.body.push(Block::Embedded { name: "integrator-layout".into() });
            let mut actions: Vec<Action> = dialogs::buttons(&d.layout)
                .into_iter()
                .map(|b| {
                    let name = format!("{INBOX_ACTION_PREFIX}{}", b.id);
                    let a = match dialogs::button_style(b) {
                        ButtonStyle::Primary => Action::primary(&name, b.label.clone()),
                        ButtonStyle::Danger => Action::danger(&name, b.label.clone()),
                        ButtonStyle::Normal => Action::quiet(&name, b.label.clone()),
                    };
                    a.disabled(dialogs::blocked(&d.layout, draft, &b.id))
                })
                .collect();
            actions.push(Action::quiet("dismiss", "Dismiss").pinned());
            actions.push(Action::quiet("later", "Later").pinned());
            v.actions = actions;
            v.keeps_on_esc = true;
        }
        RequestState::Submitted => {
            v.body.push(Block::prose(format!("You chose: {}", summary.unwrap_or("your answer"))));
            v.body.push(Block::info(format!("Sent · waiting for {target_name} to confirm")));
            v.actions = vec![Action::close()];
        }
        RequestState::Unknown => {
            v.body.push(Block::warning("Outcome unknown: HIRD lost contact while sending your answer. It may or may not have arrived."));
            v.body.push(Block::Button { name: "check".into(), label: "Check latest status".into(), caption: Some("Your answer will not be sent again.".into()) });
            v.actions = vec![Action::close()];
        }
        other => {
            v.body.push(Block::prose(other.as_str()));
            v.actions = vec![Action::close()];
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delete() -> DialogView {
        let mut v = DialogView::new("delete", "Delete “Fix frame decoder”?", DialogWidth::Confirm);
        v.body.push(Block::prose("It leaves the sidebar and its history is removed."));
        v.actions = vec![Action::danger("delete", "Delete"), Action::cancel()];
        v
    }

    #[test]
    fn enter_never_confirms_a_destructive_action() {
        let v = delete();
        assert_eq!(v.enter_action(), None);
        assert_eq!(v.esc_action(), Some("cancel"));
        assert_eq!(v.initial_focus().as_deref(), Some("action.cancel"));
    }

    #[test]
    fn enter_confirms_an_enabled_primary_and_focus_starts_on_the_first_field() {
        let mut v = DialogView::new("create-project", "New project", DialogWidth::Form);
        v.body.push(Block::field("Name", "name", "", "billing-service"));
        v.actions = vec![Action::primary("create", "Create"), Action::cancel()];
        assert_eq!(v.enter_action(), Some("create"));
        assert_eq!(v.initial_focus().as_deref(), Some("field.name"));
        assert_eq!(v.hint(&v.actions[0]).as_deref(), Some("Enter"));
        v.actions[0] = Action::primary("create", "Create").disabled(Some("Name it first"));
        assert_eq!(v.enter_action(), None);
        assert_eq!(v.hint(&v.actions[0]), None);
    }

    #[test]
    fn a_dialog_that_opens_in_lines_confirms_with_ctrl_enter_and_says_so() {
        let mut v = DialogView::new("note", "Leave a note", DialogWidth::Form);
        v.body.push(Block::Group {
            label: "Note".into(),
            value: Value::Controls { controls: vec![Control::Field { name: "note".into(), value: String::new(), placeholder: String::new(), lines: 3, width: None, error: None }] },
            caption: None,
        });
        v.actions = vec![Action::primary("save", "Save"), Action::cancel()];
        assert_eq!(v.enter_chord(), Chord::key(true, false, false, "Enter"));
        assert_eq!(v.hint(&v.actions[0]).as_deref(), Some("Ctrl+Enter"));
    }

    #[test]
    fn the_hint_and_the_keys_never_disagree() {
        let mut keyless = delete();
        keyless.actions = vec![Action::primary("send", "Send and fork").keyless(), Action::cancel()];
        let mut pending = delete();
        pending.keeps_on_esc = true;
        for v in [delete(), keyless, pending] {
            for a in &v.actions {
                let enter = v.enter_action() == Some(a.name.as_str());
                let esc = v.esc_action() == Some(a.name.as_str());
                assert_eq!(v.hint(a).is_some(), enter || esc, "{} in {}", a.name, v.id);
            }
        }
    }

    #[test]
    fn esc_never_dismisses_a_pending_request() {
        let mut v = delete();
        v.keeps_on_esc = true;
        assert_eq!(v.esc_action(), None);
    }

    #[test]
    fn the_view_is_camel_cased_and_tagged() {
        let mut v = delete();
        v.body.push(Block::warning("This cannot be undone."));
        let j = serde_json::to_value(&v).unwrap();
        assert_eq!(j["width"], "confirm");
        assert_eq!(j["body"][1]["kind"], "status");
        assert_eq!(j["body"][1]["tone"], "warning");
        assert_eq!(j["actions"][0]["kind"], "danger");
        assert!(j.get("keepsOnEsc").is_none());
    }

    #[test]
    fn cancellation_wins_an_ambiguous_batch() {
        let v = delete();
        assert_eq!(v.settle(&["delete", "cancel"]), Some("cancel"));
        assert_eq!(v.settle(&["delete", "delete"]), Some("delete"));
        assert_eq!(v.settle(&[]), None);
    }

    #[test]
    fn an_explicit_choice_takes_no_key_and_the_dialog_opens_on_cancel() {
        let mut v = DialogView::new("mode", "Change mode for “x”?", DialogWidth::Confirm);
        v.actions = vec![Action::primary("confirm", "Only this thread").explicit(true), Action::quiet("all", "Apply to all").explicit(true), Action::cancel()];
        assert_eq!(v.enter_action(), None);
        assert_eq!(v.initial_focus().as_deref(), Some("action.cancel"));
        assert!(v.actions.iter().filter(|a| a.kind != ActionKind::Cancel).all(|a| v.hint(a).is_none()));
        let mut calm = v;
        calm.actions = vec![Action::primary("confirm", "Only this thread").explicit(false), Action::quiet("all", "Apply to all"), Action::cancel()];
        assert_eq!(calm.enter_action(), Some("confirm"));
    }

    #[test]
    fn what_is_confirmed_is_readable() {
        let mut v = delete();
        v.body.push(Block::fact("Machine", "devbox"));
        v.body.push(Block::field("Name", "name", "", ""));
        assert_eq!(v.accessible_name(), "Delete “Fix frame decoder”?");
        assert_eq!(v.accessible_description(), "It leaves the sidebar and its history is removed. Machine: devbox");
        assert_eq!(v.field_label("name").as_deref(), Some("Name"));
    }


    #[test]
    fn a_page_dialog_is_alert_confirm_or_prompt_and_esc_cancels_it() {
        let alert = page_dialog(0, "localhost:5173", "Saved.", "");
        assert_eq!(alert.title, "localhost:5173 says");
        assert_eq!((alert.enter_action(), alert.esc_action()), (Some("ok"), Some("ok")));
        let confirm = page_dialog(1, "", "Leave the page?", "");
        assert_eq!(confirm.title, "This page says");
        assert_eq!((confirm.enter_action(), confirm.esc_action()), (Some("ok"), Some("cancel")));
        let prompt = page_dialog(2, "localhost:5173", "Your name?", "Ana");
        assert_eq!(prompt.initial_focus().as_deref(), Some("field.answer"));
        assert_eq!(prompt.field_label("answer").as_deref(), Some("Answer"));
    }

}
