//! Saved hubs, transfer state and confirmation descriptors shared by the desktop renderers.

use hird_protocol::TargetId;

use crate::dialog_view::{Action, Block, DialogView, DialogWidth, MenuEntry, Selector, Span};

use super::preferences::{Choice, ChoiceOption};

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

pub const SAVED_HUBS: &str = "Saved hubs";
pub const SAVED_HUBS_NOTE: &str =
    "This window is attached to one hub at a time. Turns on other hubs keep running when you switch.";
pub const NOT_REACHABLE: &str = "Not reachable";
pub const ADD_HUB: &str = "Add a hub";
pub const ADD_HUB_ADDRESS: &str = "Tailscale name or address";
pub const ADD_HUB_LABEL: &str = "Label (optional)";
pub const ADD_HUB_NOTE: &str = "On the hub, allow clients over Tailscale in Android settings.";
pub const ADD_HUB_MISSING_ADDRESS: &str = "Enter the hub’s Tailscale name or address.";
pub const ADD_HUB_SUBMIT: &str = "Add hub";

pub struct HubFormLayout {
    pub field_gap: f32,
    pub note_gap: f32,
    pub actions_gap: f32,
    pub actions_spacing: f32,
    pub rename_after: f32,
}

pub const HUB_FORM_LAYOUT: HubFormLayout = HubFormLayout {
    field_gap: crate::design::space::L,
    note_gap: crate::design::space::L,
    actions_gap: crate::design::space::XL,
    actions_spacing: crate::design::space::ITEM_GAP_X,
    rename_after: crate::design::space::L,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedHubAction {
    Switch,
    Retry,
    Rename,
    Remove,
}

#[derive(Debug)]
pub struct SavedHubControl<'a> {
    pub action: SavedHubAction,
    pub id: &'static str,
    pub label: &'static str,
    pub visible: bool,
    pub reason: Option<&'a str>,
    pub explicit: bool,
}

impl HubRow {
    pub fn controls<'a>(&self, busy: Option<&'a str>) -> [SavedHubControl<'a>; 4] {
        let control = |action, id, label, visible, reason, explicit| SavedHubControl {
            action, id, label, visible, reason, explicit,
        };
        [
            control(SavedHubAction::Switch, "switch", "Switch to this hub", !self.selected, busy, LifecycleAction::SwitchHub.explicit()),
            control(SavedHubAction::Retry, "retry", "Retry", self.retry, busy, LifecycleAction::RetryHub.explicit()),
            control(SavedHubAction::Rename, "rename", "Rename…", true, None, false),
            control(SavedHubAction::Remove, "remove", "Remove", true,
                (!self.removable).then_some("Switch to another hub first.")
                    .or(if self.local { None } else { busy }), false),
        ]
    }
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
    /// **Other machines on your tailnet** (P632), when the hub lists them.
    pub tailnet: Option<TailnetView>,
}

/// **Other machines on your tailnet** (P632): machines of the hub's Tailscale login that are
/// not targets yet. Choosing one only opens **Add an SSH connection** with its name filled in.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TailnetView {
    pub machines: Vec<TailnetMachineRow>,
    /// The line in place of the machines: none online, or why Tailscale could not list them.
    pub line: Option<String>,
}

/// One machine in [`TailnetView`].
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TailnetMachineRow {
    pub name: String,
    /// What the SSH form's Host field gets.
    pub host: String,
    /// The system, the host, and whether Tailscale SSH runs there.
    pub caption: String,
}

pub const TAILNET_TITLE: &str = "Other machines on your tailnet";
pub const TAILNET_DESCRIPTION: &str = "Machines of this hub's Tailscale login that are not targets yet. Add one as an SSH connection; once it is connected, it is judged above like any target.";
pub const TAILNET_ADD: &str = "Add as SSH connection…";
pub const TAILNET_NONE: &str = "No other Linux or Windows machine of your Tailscale login is online.";
/// The caption's note on a machine that runs Tailscale SSH (P632 verification): its policy, not
/// a key, may let the hub in, and then Setup finds access already in place.
pub const TAILNET_SSH_NOTE: &str = "Tailscale SSH";

/// The rows of the tailnet group, from the hub's answer.
pub fn tailnet_view(group: &hird_protocol::attach::HubTailnetMachines) -> TailnetView {
    let machines: Vec<TailnetMachineRow> = group.machines.iter().map(|m| {
        let os = match m.os.as_str() {
            "linux" => "Linux".to_owned(),
            "windows" => "Windows".to_owned(),
            other => other.to_owned(),
        };
        let mut caption = format!("{os} · {}", m.host);
        if m.tailscale_ssh {
            caption.push_str(" · ");
            caption.push_str(TAILNET_SSH_NOTE);
        }
        TailnetMachineRow { name: m.name.clone(), host: m.host.clone(), caption }
    }).collect();
    let line = group.unavailable.clone().or_else(|| machines.is_empty().then(|| TAILNET_NONE.to_owned()));
    TailnetView { machines, line }
}

pub const TRANSFER_TITLE: &str = "Transfer hub";
pub const TRANSFER_REFRESH: &str = "Refresh";
pub const TRANSFER_DESCRIPTION: &str = "Move the hub, with its threads, drafts and messages, to one of your targets. This window follows it there. Phones reach it over Tailscale.";
pub const TRANSFER_DESTINATION: &str = "Destination";
pub const TRANSFER_START_LABEL: &str = "Move to the selected destination";
pub const TRANSFER_START: &str = "Transfer hub…";

impl TransferView {
    pub fn destination(&self) -> Result<Choice, &str> {
        let choices = self.choices.as_ref().map_err(String::as_str)?;
        let selected = self.picked.as_ref().and_then(|target| choices.iter().find(|c| &c.target == target));
        Ok(Choice {
            selected: selected.map_or_else(String::new, |c| c.target.to_string()),
            label: selected.map_or_else(|| "Choose a machine".into(), |c| c.label.clone()),
            options: choices.iter().map(|c| {
                let mut option = ChoiceOption::new(c.target.to_string(), &c.label);
                if !c.eligible {
                    option.disabled = Some(c.reason.clone().unwrap_or_else(|| "This target cannot receive the hub.".into()));
                }
                option
            }).collect(),
        })
    }

    pub fn start_reason(&self) -> Option<&'static str> {
        if self.progress.as_ref().is_some_and(|p| p.running) {
            Some("A transfer is already running.")
        } else if !self.can_start {
            Some("Choose an eligible destination.")
        } else {
            None
        }
    }

    pub fn confirmation(&self, open: Option<&TargetId>) -> Option<DialogView> {
        if !self.can_start || open.is_none() || open != self.picked.as_ref() {
            return None;
        }
        let (title, body) = self.confirm.as_ref()?;
        Some(Confirmation::Transfer.dialog(title, body))
    }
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
            "HIRD installs itself on {to}, copies the hub's threads, drafts and messages there, and starts the hub there; \
             the hub on this computer stops. Running turns keep going on their targets. This computer's window reaches the \
             hub over SSH. HIRD checks whether the new hub can reach this computer's targets, preparing SSH in WSL if needed. \
             If any target would be unreachable, HIRD asks before proceeding."
        ),
        MoveKind::IntoWsl => format!(
            "HIRD installs itself in {to}, copies the hub's threads, drafts and messages there, and sets the hub up there as \
             a system service that starts whenever {to} starts (as root, through wsl.exe; no password is asked). The hub \
             on this computer stops. Running turns keep going on their targets. This computer's other WSL distros and its \
             own Windows target stay reachable from there. WSL starts {to} when this window attaches to the hub, and stops \
             it when nothing on Windows uses it: while {to} is stopped, phones cannot reach the hub."
        ),
        MoveKind::ToWindows => format!(
            "The hub's threads, drafts and messages are copied to {to}, where HIRD is installed, and the hub starts there; \
             the hub here stops. Running turns keep going on their targets. The window on that PC attaches to it directly."
        ),
    };
    let body = match warning {
        Some(w) => format!("{body}\n\n{w}"),
        None => body,
    };
    (format!("Move the hub to {to}?"), body)
}

/// What Settings → Hubs shows while This PC is being removed, for both renderers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveLocalView {
    pub title: String,
    pub text: String,
    /// This PC is the attached hub: the hubs to switch to first (index, name). Empty: the
    /// window is left with no hub, and the first-run page.
    pub switch_choices: Vec<RetireDestination>,
    pub switch_needed: bool,
    pub switch_to: Option<String>,
    /// Why it cannot be removed now.
    pub blocked: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetireDestination {
    pub key: String,
    pub name: String,
}

impl RemoveLocalView {
    pub fn dialog(&self) -> DialogView {
        let has_selector = self.switch_needed && !self.switch_choices.is_empty();
        let width = if has_selector {
            DialogWidth::Form
        } else {
            DialogWidth::Confirm
        };
        let mut view = DialogView::new("retireHub", &self.title, width);
        view.body.push(Block::prose(&self.text));
        let selected = self
            .switch_to
            .as_ref()
            .and_then(|chosen| self.switch_choices.iter().find(|hub| &hub.key == chosen));
        if has_selector {
            view.body.push(Block::Selector(Selector {
                name: "destination".into(),
                label: "Switch to".into(),
                value: selected.map_or_else(|| "Choose a hub".into(), |hub| hub.name.clone()),
                reason: None,
                menu: self
                    .switch_choices
                    .iter()
                    .map(|hub| MenuEntry::Item {
                        id: hub.key.clone(),
                        label: hub.name.clone(),
                        checked: self.switch_to.as_ref() == Some(&hub.key),
                        trailing: None,
                        detail: None,
                        disabled: None,
                    })
                    .collect(),
                caption: None,
            }));
        } else if self.switch_needed {
            view.body.push(Block::prose(
                "This window will ask where the hub runs because there is no other saved hub.",
            ));
        }
        let reason = self
            .blocked
            .as_deref()
            .or((has_selector && selected.is_none()).then_some("Choose a hub to switch to."));
        view.actions
            .push(Action::danger("confirm", "Remove").disabled(reason));
        view.actions.push(Action::cancel());
        view
    }
}

/// Activation policy for update, switch and transfer controls shared by Settings pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleAction {
    Download,
    RetryDownload,
    RestartWindow,
    UpdateDaemon,
    SwitchHub,
    RetryHub,
    ReviewOtherHub,
    StartLocalHub,
    OpenConfirmation,
    ConfirmTransferRoutes,
    CancelTransfer,
}

impl LifecycleAction {
    pub fn explicit(self) -> bool {
        match self {
            Self::Download
            | Self::RetryDownload
            | Self::OpenConfirmation
            | Self::CancelTransfer => false,
            Self::RestartWindow
            | Self::UpdateDaemon
            | Self::SwitchHub
            | Self::RetryHub
            | Self::ReviewOtherHub
            | Self::StartLocalHub
            | Self::ConfirmTransferRoutes => true,
        }
    }
}

/// Confirmations used before changing or retiring a hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirmation {
    RemoveSaved,
    Reclaim,
    Transfer,
    UpdatePc,
}

pub const SAVED_HUB_REMOVAL: &str = "Forgets this saved hub on this device. The hub and its data are kept.";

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
        view.actions.push(match self {
            Self::RemoveSaved => Action::danger("confirm", action),
            Self::Reclaim | Self::Transfer | Self::UpdatePc => {
                Action::primary("confirm", action).explicit(true)
            }
        });
        view.actions.push(Action::cancel());
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog_view::ActionKind;

    #[test]
    fn every_high_impact_hub_dialog_defaults_to_cancel() {
        for operation in [
            Confirmation::RemoveSaved,
            Confirmation::Reclaim,
            Confirmation::Transfer,
            Confirmation::UpdatePc,
        ] {
            let dialog = operation.dialog("Confirmation", "Details");
            assert!(dialog.explicit());
            assert_eq!(dialog.initial_focus().as_deref(), Some("action.cancel"));
            assert!(dialog.actions[0].explicit);
            assert!(dialog.enter_action().is_none());
            assert_eq!(
                dialog.actions[0].kind,
                match operation {
                    Confirmation::RemoveSaved => ActionKind::Danger,
                    _ => ActionKind::Primary,
                }
            );
        }
    }
}
