//! Saved hubs, transfer state and confirmation descriptors shared by the desktop renderers.

use yaac_protocol::TargetId;

use crate::dialog_view::{Action, Block, DialogView, DialogWidth, Span};

/// One saved hub in the drop-down and on Settings → Hubs.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubRow {
    pub index: usize,
    /// The saved hub's stable key: what Rename… names it by.
    pub key: String,
    /// The label the user gave it, else the hub's own name; the badge's initial comes from it.
    pub name: String,
    /// The label as saved ("" for none), for Rename….
    pub label: String,
    /// The hub's own name when a label is shown instead, for Rename…'s "empty uses …".
    pub own_name: String,
    pub initial: String,
    /// Under the name: the hub's own name when it has a label, then how it is reached.
    pub detail: String,
    /// Connected, Connecting…, Not reachable, Not attached.
    pub status: String,
    pub selected: bool,
    /// This PC: Remove retires its hub (P435).
    pub local: bool,
    pub removable: bool,
    /// Attach again now (the selected hub, when it is not connected).
    pub retry: bool,
    /// **Start the hub here again** (the selected hub moved away from this PC and does not answer).
    pub reclaim: bool,
}

/// One destination in **Transfer hub to…**.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferChoice {
    pub target: TargetId,
    pub label: String,
    pub eligible: bool,
    pub reason: Option<String>,
    /// What phones will need there (Tailscale), from the hub.
    pub warning: Option<String>,
}

/// Settings → Advanced → Hub → Transfer hub to….
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    /// The destinations, or a line in their place (asking, or why they could not be listed).
    pub choices: Result<Vec<TransferChoice>, String>,
    pub picked: Option<TargetId>,
    /// An eligible destination is picked and no transfer runs.
    pub can_start: bool,
    /// The running or last transfer.
    pub progress: Option<TransferProgress>,
    /// The confirmation: title, text, button.
    pub confirm: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub label: String,
    /// Percent, when known.
    pub percent: Option<f64>,
    pub message: Option<String>,
    pub failed: bool,
    pub running: bool,
    pub confirm_routes: bool,
}

/// Where a picked destination is, for the confirmation's wording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveKind {
    /// Another machine (an SSH server).
    Server,
    /// One of this PC's WSL distros (P414).
    IntoWsl,
    /// This PC's own Windows.
    ToWindows,
}

/// What the confirmation says before the hub moves to `to`. `warning`: what the hub says about
/// phones there (no Tailscale, or another login), shown as is.
pub fn confirm_text(to: &str, kind: MoveKind, warning: Option<&str>) -> (String, String) {
    let body = match kind {
        MoveKind::Server => format!(
            "YAAC installs itself on {to}, copies the hub's threads, drafts and messages there, and starts the hub there; \
             the hub on this computer stops. Running turns keep going on their targets. This computer's window reaches the \
             hub over SSH. YAAC checks whether the new hub can reach this computer's targets, preparing SSH in WSL if needed. \
             If any target would be unreachable, YAAC asks before proceeding."
        ),
        MoveKind::IntoWsl => format!(
            "YAAC installs itself in {to}, copies the hub's threads, drafts and messages there, and sets the hub up there as \
             a system service that starts whenever {to} starts (as root, through wsl.exe; no password is asked). The hub \
             on this computer stops. Running turns keep going on their targets. This computer's other WSL distros and its \
             own Windows target stay reachable from there. WSL starts {to} when this window attaches to the hub, and stops \
             it when nothing on Windows uses it: while {to} is stopped, phones cannot reach the hub."
        ),
        MoveKind::ToWindows => format!(
            "The hub's threads, drafts and messages are copied to {to}, where YAAC is installed, and the hub starts there; \
             the hub here stops. Running turns keep going on their targets. The window on that PC attaches to it directly."
        ),
    };
    let body = match warning {
        Some(w) => format!("{body}\n\n{w}"),
        None => body,
    };
    (format!("Move the hub to {to}?"), body)
}

/// Confirmations used before changing or retiring a hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirmation {
    RemoveSaved,
    Reclaim,
    Transfer,
    UpdatePc,
}

impl Confirmation {
    pub fn dialog(self, title: impl Into<String>, body: impl Into<String>) -> DialogView {
        let (id, action) = match self {
            Self::RemoveSaved => ("hubRemoveSaved", "Remove"),
            Self::Reclaim => ("hubReclaim", "Start here"),
            Self::Transfer => ("hubTransfer", "Transfer"),
            Self::UpdatePc => ("hubUpdatePc", "Update"),
        };
        let mut view = DialogView::new(id, title, DialogWidth::Confirm);
        view.body.push(Block::Prose {
            spans: vec![Span {
                text: body.into(),
                bold: false,
            }],
        });
        view.actions.push(Action::destructive("confirm", action));
        view.actions.push(Action::cancel());
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_high_impact_hub_dialog_defaults_to_cancel() {
        for operation in [
            Confirmation::RemoveSaved,
            Confirmation::Reclaim,
            Confirmation::Transfer,
            Confirmation::UpdatePc,
        ] {
            let dialog = operation.dialog("Confirmation", "Details");
            assert!(dialog.destructive());
            assert_eq!(dialog.initial_focus().as_deref(), Some("action.cancel"));
            assert!(dialog.actions[0].destructive);
        }
    }
}
