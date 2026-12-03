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
//! Anchor ids: `dialog.<id>`, `dialog.<id>.title`, `dialog.<id>.field.<name>` (every control
//! in the body: fields, selectors, checkboxes, disclosures), `dialog.<id>.action.<name>`.

use serde::Serialize;

use crate::design::depth;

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

/// One button of the action row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub name: String,
    pub label: String,
    pub kind: ActionKind,
    /// Activation must be explicit, including on a quiet alternate choice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub destructive: bool,
    /// The key hint inside the button: `Enter` on a non-destructive primary, `Esc` on Cancel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Why it cannot be pressed now; None when it can. Shown after the row (caption,
    /// secondary), and the button's tooltip and accessible description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    /// Filled: one per dialog.
    Primary,
    /// The filled danger button: a destructive primary. Never bound to bare Enter.
    Destructive,
    /// Quiet.
    Quiet,
    /// Quiet, `Esc` as its hint: what Esc does.
    Cancel,
}

/// The Enter hint.
pub const ENTER: &str = "Enter";
/// The Esc hint.
pub const ESC: &str = "Esc";

impl Action {
    /// The filled primary, `Enter` as its hint.
    pub fn primary(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Primary, destructive: false, hint: Some(ENTER.into()), disabled: None }
    }

    /// The filled danger primary: no key.
    pub fn destructive(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Destructive, destructive: true, hint: None, disabled: None }
    }

    pub fn quiet(name: &str, label: impl Into<String>) -> Self {
        Self { name: name.into(), label: label.into(), kind: ActionKind::Quiet, destructive: false, hint: None, disabled: None }
    }

    /// `Cancel` with `Esc`.
    pub fn cancel() -> Self {
        Self { name: "cancel".into(), label: "Cancel".into(), kind: ActionKind::Cancel, destructive: false, hint: Some(ESC.into()), disabled: None }
    }

    /// The only action of a dialog with nothing to do: `Close`, which Esc presses too.
    pub fn close() -> Self {
        Self { name: "close".into(), label: "Close".into(), kind: ActionKind::Cancel, destructive: false, hint: Some(ESC.into()), disabled: None }
    }

    /// Unavailable now, for `why`.
    #[must_use]
    pub fn disabled(mut self, why: Option<impl Into<String>>) -> Self {
        self.disabled = why.map(Into::into);
        self
    }

    /// Require explicit activation while preserving visual style.
    pub fn explicit(mut self, destructive: bool) -> Self {
        self.destructive |= destructive;
        if self.destructive && self.hint.as_deref() == Some(ENTER) {
            self.hint = None;
        }
        self
    }

    /// Without its key hint (a primary Enter does not reach).
    #[must_use]
    pub fn no_hint(mut self) -> Self {
        self.hint = None;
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
                    Control::Field { name, .. } | Control::Icon { name, .. } => name.as_str(),
                    Control::Selector(s) => s.name.as_str(),
                })
                .collect(),
            Self::Selector(s) => vec![s.name.as_str()],
            Self::Check { name, .. } | Self::Disclosure { name, .. } => vec![name.as_str()],
            Self::Prose { .. } | Self::Group { .. } | Self::Status { .. } => Vec::new(),
        }
    }
}

impl DialogView {
    pub fn new(id: &str, title: impl Into<String>, width: DialogWidth) -> Self {
        Self { id: id.into(), title: title.into(), width, body: Vec::new(), actions: Vec::new(), keeps_on_esc: false }
    }

    /// Whether its primary is the filled danger button.
    pub fn destructive(&self) -> bool {
        self.actions.iter().any(|a| a.destructive)
    }

    /// What bare Enter presses: the first primary, when it is not destructive and can be
    /// pressed. A destructive action is never bound to bare Enter.
    pub fn enter_action(&self) -> Option<&str> {
        self.actions.iter().find(|a| a.kind == ActionKind::Primary && !a.destructive && a.enabled() && a.hint.as_deref() == Some(ENTER)).map(|a| a.name.as_str())
    }

    /// What Esc presses: Cancel (or Close) — never while an agent's request is pending.
    pub fn esc_action(&self) -> Option<&str> {
        if self.keeps_on_esc {
            return None;
        }
        self.actions.iter().find(|a| a.kind == ActionKind::Cancel).map(|a| a.name.as_str())
    }

    /// What has the focus as it opens: Cancel for a destructive confirmation; else the first
    /// field; else the primary (or the first action).
    pub fn initial_focus(&self) -> Option<String> {
        if self.destructive() {
            return self.actions.iter().find(|a| a.kind == ActionKind::Cancel).map(|a| format!("action.{}", a.name));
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
        self.actions.iter().find(|a| a.kind == ActionKind::Primary && !a.destructive && a.enabled()).or_else(|| self.actions.first()).map(|a| format!("action.{}", a.name))
    }

    /// The anchor id of one of its parts (`title`, `field.<name>`, `action.<name>`).
    pub fn anchor(&self, part: &str) -> String {
        format!("dialog.{}.{part}", self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delete() -> DialogView {
        let mut v = DialogView::new("delete", "Delete “Fix frame decoder”?", DialogWidth::Confirm);
        v.body.push(Block::prose("It leaves the sidebar and its history is removed."));
        v.actions = vec![Action::destructive("delete", "Delete"), Action::cancel()];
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
        v.actions[0] = Action::primary("create", "Create").disabled(Some("Name it first"));
        assert_eq!(v.enter_action(), None);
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
        assert_eq!(j["actions"][0]["kind"], "destructive");
        assert!(j.get("keepsOnEsc").is_none());
    }
}
