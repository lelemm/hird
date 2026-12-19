//! Renderer-neutral settings sections and the Targets flow. Draft bindings and SSH effects
//! belong to the controller. The view never receives a password or passphrase.

use serde::{Deserialize, Serialize};
use hird_protocol::TargetId;
use hird_protocol::attach::ConnectionStatus;

use super::{DistroPicker, SshAction, TargetAction, distro_picker, targets_view};
use crate::attention::Mark;
use crate::dialog_view::{Action, Block, DialogView, DialogWidth};
use crate::ssh_setup::{Phase, Revoke, RevokePhase, SetupRecord, SignInMethod, SshSetup, StepMark};
use crate::state::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionId {
    AddSsh,
    Import,
    ImportHost,
    Retry,
    UpdateDaemon,
    SetUp,
    Remove,
    RemoveOnly,
    RevokeFirst,
    Revoke,
    Refresh,
    OpenDistro,
    AddDistro,
    Probe,
    ConfirmHost,
    Password,
    KeyFile,
    Reveal,
    Browse,
    Connect,
    Done,
    RevokeReady,
    TryAgain,
    Copy,
    RetryRevoke,
    RemovedByHand,
    Close,
    /// A target row's **Defaults…** (target-default-tier).
    Defaults,
    /// The target's projects folder (cross-machine-projects): opens its editor.
    ProjectsFolder,
    /// **Use Tailscale…** on a connected SSH row (opens its confirmation).
    UseTailscale,
    /// The confirmation's **Use Tailscale** (`hub/tailnet/switch`).
    SwitchTailnet,
    /// The confirmation's **Remove** of a tailnet target (`hub/tailnet/remove`).
    RemoveTailnet,
    /// **Add machine…** in the Tailscale section's header.
    AddMachine,
    /// One listed machine of the Add machine flow (its node id is the argument).
    ChooseMachine,
    /// **Continue** from the machine's name and user: read its host key.
    ReachMachine,
    /// Back to the machine list.
    Back,
    /// **Dismiss** under the tailnet operations the hub's stop cut short.
    DismissInterrupted,
    /// **Move to Tailscale…** in the SSH section's header: opens the wizard.
    MoveToTailscale,
    /// **Back to SSH** on a moved tailnet row that keeps its SSH route (opens its confirmation).
    BackToSsh,
    /// The confirmation's **Back to SSH** (`hub/tailnet/revert`).
    RevertTailnet,
    /// **Forget SSH route** on a moved tailnet row (opens its confirmation).
    ForgetSsh,
    /// The confirmation's **Forget SSH route** (`hub/tailnet/forgetSsh`).
    ForgetSshConfirmed,
}

impl ActionId {
    pub const ROW_SLOTS: [Self; 8] = [Self::ProjectsFolder, Self::Retry, Self::Revoke, Self::BackToSsh, Self::ForgetSsh, Self::UpdateDaemon, Self::Defaults, Self::Remove];

    pub fn row_slot(self) -> Self {
        match self {
            Self::SetUp => Self::Revoke,
            // SSH rows never offer Update now: Use Tailscale takes that column there.
            Self::UseTailscale => Self::UpdateDaemon,
            other => other,
        }
    }

    /// Whether dispatch removes a key or configuration, independent of the control's style.
    pub fn destructive(self) -> bool {
        match self {
            Self::RemoveOnly
            | Self::RevokeFirst
            | Self::Revoke
            | Self::RevokeReady
            | Self::RetryRevoke
            | Self::RemovedByHand
            | Self::SwitchTailnet
            | Self::RemoveTailnet
            | Self::RevertTailnet
            | Self::ForgetSshConfirmed => true,
            Self::AddSsh
            | Self::Import
            | Self::ImportHost
            | Self::Retry
            | Self::UpdateDaemon
            | Self::SetUp
            | Self::Remove
            | Self::Refresh
            | Self::OpenDistro
            | Self::AddDistro
            | Self::Probe
            | Self::ConfirmHost
            | Self::Password
            | Self::KeyFile
            | Self::Reveal
            | Self::Browse
            | Self::Connect
            | Self::Done
            | Self::TryAgain
            | Self::Copy
            | Self::Close
            | Self::Defaults
            | Self::ProjectsFolder
            | Self::UseTailscale
            | Self::AddMachine
            | Self::ChooseMachine
            | Self::ReachMachine
            | Self::Back
            | Self::DismissInterrupted
            | Self::MoveToTailscale
            | Self::BackToSsh
            | Self::ForgetSsh => false,
        }
    }

    pub fn starts_revoke(self) -> bool {
        matches!(
            self,
            Self::Revoke | Self::RevokeReady | Self::RevokeFirst | Self::RetryRevoke
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AddSsh => "addSsh",
            Self::Import => "import",
            Self::ImportHost => "importHost",
            Self::Retry => "retry",
            Self::UpdateDaemon => "updateDaemon",
            Self::SetUp => "setUp",
            Self::Remove => "remove",
            Self::RemoveOnly => "removeOnly",
            Self::RevokeFirst => "revokeFirst",
            Self::Revoke => "revoke",
            Self::Refresh => "refresh",
            Self::OpenDistro => "openDistro",
            Self::AddDistro => "addDistro",
            Self::Probe => "probe",
            Self::ConfirmHost => "confirmHost",
            Self::Password => "password",
            Self::KeyFile => "keyFile",
            Self::Reveal => "reveal",
            Self::Browse => "browse",
            Self::Connect => "connect",
            Self::Done => "done",
            Self::RevokeReady => "revokeReady",
            Self::TryAgain => "tryAgain",
            Self::Copy => "copy",
            Self::RetryRevoke => "retryRevoke",
            Self::RemovedByHand => "removedByHand",
            Self::Close => "close",
            Self::Defaults => "defaults",
            Self::ProjectsFolder => "projectsFolder",
            Self::UseTailscale => "useTailscale",
            Self::SwitchTailnet => "switchTailnet",
            Self::RemoveTailnet => "removeTailnet",
            Self::AddMachine => "addMachine",
            Self::ChooseMachine => "chooseMachine",
            Self::ReachMachine => "reachMachine",
            Self::Back => "back",
            Self::DismissInterrupted => "dismissInterrupted",
            Self::MoveToTailscale => "moveToTailscale",
            Self::BackToSsh => "backToSsh",
            Self::RevertTailnet => "revertTailnet",
            Self::ForgetSsh => "forgetSsh",
            Self::ForgetSshConfirmed => "forgetSshConfirmed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionStyle {
    #[default]
    Quiet,
    Primary,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub title: String,
    pub body: String,
    pub actions: Vec<ActionView>,
}

impl Confirmation {
    pub fn dialog(&self, ssh_busy: bool) -> DialogView {
        let mut view = DialogView::new("settingsTarget", &self.title, DialogWidth::Confirm);
        view.body.push(Block::prose(&self.body));
        view.actions = self
            .actions
            .iter()
            .map(|action| {
                let name = action.id.as_str();
                match (action.style, action.id) {
                    (_, ActionId::Close) => Action::cancel(),
                    (ActionStyle::Danger, _) => Action::danger(name, &action.label),
                    (ActionStyle::Primary, _) => Action::primary(name, &action.label),
                    _ => Action::quiet(name, &action.label),
                }
                .explicit(action.destructive)
                .disabled(action.disabled_reason(ssh_busy))
            })
            .collect();
        view
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionView {
    pub id: ActionId,
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
    pub confirm: Option<Box<Confirmation>>,
    pub style: ActionStyle,
    pub destructive: bool,
    pub key_hint: Option<String>,
    /// The selected SSH config alias for ImportHost.
    pub argument: Option<String>,
}

impl ActionView {
    pub fn new(id: ActionId, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            reason: None,
            confirm: None,
            style: ActionStyle::Quiet,
            destructive: id.destructive(),
            key_hint: None,
            argument: None,
        }
    }

    fn unavailable(mut self, reason: impl Into<String>) -> Self {
        self.enabled = false;
        self.reason = Some(reason.into());
        self
    }

    fn styled(mut self, style: ActionStyle) -> Self {
        self.style = style;
        self
    }

    fn key(mut self, key: &str) -> Self {
        if !self.destructive {
            self.key_hint = Some(key.into());
        }
        self
    }

    /// Show the current reason even when a confirmation opened before the operation started.
    pub fn disabled_reason(&self, ssh_busy: bool) -> Option<&str> {
        if self.id == ActionId::RevokeFirst {
            // The confirmation may outlive the operation that originally blocked this choice.
            ssh_busy.then_some(SSH_BUSY)
        } else {
            self.reason
                .as_deref()
                .or_else(|| (ssh_busy && self.id.starts_revoke()).then_some(SSH_BUSY))
        }
    }

    fn confirm(mut self, title: &str, body: String, actions: Vec<Self>) -> Self {
        self.destructive = false;
        self.confirm = Some(Box::new(Confirmation {
            title: title.into(),
            body,
            actions,
        }));
        self
    }
}

pub const SHOW_CREDENTIAL: &str = "Show";
pub const HIDE_CREDENTIAL: &str = "Hide";

pub const SSH_BUSY: &str = "Wait for the current SSH operation to finish.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Neutral,
    Connected,
    Working,
    Warning,
    Failed,
    Muted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub text: String,
    pub tone: Tone,
    pub detail: Option<String>,
}

pub enum FlowStatusMark {
    Connected,
    Running,
    Information,
    Error,
    Warning,
}

impl FlowStatusMark {
    pub fn glyph(&self) -> Option<char> {
        use crate::design::icon;
        match self {
            Self::Connected => Some(icon::DONE),
            Self::Running => None,
            Self::Information => Some(icon::INFO),
            Self::Error => Some(icon::ERROR),
            Self::Warning => Some(icon::WARNING),
        }
    }
}

impl Status {
    fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
            detail: None,
        }
    }

    pub fn flow_mark(&self) -> FlowStatusMark {
        match self.tone {
            Tone::Connected => FlowStatusMark::Connected,
            Tone::Working => FlowStatusMark::Running,
            Tone::Neutral | Tone::Muted => FlowStatusMark::Information,
            Tone::Failed => FlowStatusMark::Error,
            Tone::Warning => FlowStatusMark::Warning,
        }
    }
}

fn row_status(line: &str, mark: Mark) -> (Status, Option<&str>) {
    let tone = match mark {
        Mark::Done => Tone::Connected,
        Mark::Running => Tone::Working,
        Mark::Failed => Tone::Failed,
        Mark::Off | Mark::Offline => Tone::Muted,
        _ => Tone::Neutral,
    };
    let (word, detail) = line
        .split_once(" · ")
        .map_or((line, None), |(word, detail)| (word, Some(detail)));
    (Status::new(word, tone), detail)
}

fn caption<'a>(first: &'a str, rest: impl IntoIterator<Item = &'a str>) -> String {
    std::iter::once(first)
        .chain(rest)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RowKind {
    Local,
    Windows,
    Tailnet,
    Ssh,
    Wsl,
    WslIntegration,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub target: Option<TargetId>,
    pub kind: RowKind,
    pub name: String,
    pub caption: Option<String>,
    pub status: Option<Status>,
    pub toggle: Option<bool>,
    pub actions: Vec<ActionView>,
    /// What the machine still needs (tailnet rows): warnings under the row, each with the
    /// command that fixes it as its detail.
    pub warnings: Vec<Status>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SectionId {
    Local,
    Windows,
    Tailnet,
    Ssh,
    Wsl,
}

impl SectionId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Windows => "windows",
            Self::Tailnet => "tailnet",
            Self::Ssh => "ssh",
            Self::Wsl => "wsl",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub id: SectionId,
    pub title: String,
    pub rows: Vec<Row>,
    pub actions: Vec<ActionView>,
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetHeaderLayout {
    pub minimum_title_width: f32,
    pub action_gap: f32,
    pub stacked_first_outset: f32,
}

pub const TARGET_HEADER: TargetHeaderLayout = TargetHeaderLayout {
    minimum_title_width: 2.0 * crate::design::space::XXL,
    action_gap: crate::design::space::S,
    stacked_first_outset: crate::design::control::PAD_X,
};

impl Section {
    pub fn note_gap(&self) -> f32 {
        if self.rows.is_empty() { 0.0 } else { crate::design::space::S }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldId {
    Name,
    User,
    Host,
    Port,
    Distro,
    Password,
    KeyPath,
    Passphrase,
}

impl FieldId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::User => "user",
            Self::Host => "host",
            Self::Port => "port",
            Self::Distro => "distro",
            Self::Password => "password",
            Self::KeyPath => "keyPath",
            Self::Passphrase => "passphrase",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub id: FieldId,
    pub label: String,
    pub placeholder: String,
    pub detail: Option<String>,
    pub invalid: Option<String>,
}

impl Field {
    fn new(id: FieldId, label: &str, placeholder: &str) -> Self {
        Self {
            id,
            label: label.into(),
            placeholder: placeholder.into(),
            detail: None,
            invalid: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DistroControl {
    Loading,
    Choose {
        options: Vec<Choice>,
        selected: Option<String>,
    },
    Typed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDistro {
    pub title: String,
    pub distro: Field,
    pub picker: DistroControl,
    pub user: Field,
    pub actions: Vec<ActionView>,
    pub note: String,
}

pub const DISTRO_MENU: crate::design::menu::CheckedMenuLayout = crate::design::menu::CheckedMenuLayout {
    min_outer_width: crate::design::menu::WIDTH + 2.0 * crate::design::menu::PAD,
    max_outer_width: None,
    right_aligned: false,
    ..crate::design::menu::SETTINGS_SELECTOR
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    Import,
    Form,
    ConfirmHost,
    Probe,
    SignIn,
    Progress,
    Ready,
    Failed,
    Revoke,
    Revoked,
    CouldNotRevoke,
    /// Add machine: the list of the tailnet's machines.
    Machines,
    /// A tailnet target was removed.
    Removed,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Form => "form",
            Self::ConfirmHost => "confirmHost",
            Self::Probe => "probe",
            Self::SignIn => "signIn",
            Self::Progress => "progress",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Revoke => "revoke",
            Self::Revoked => "revoked",
            Self::CouldNotRevoke => "couldNotRevoke",
            Self::Machines => "machines",
            Self::Removed => "removed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Code {
    pub label: String,
    pub text: String,
    pub action: Option<ActionView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
    pub step: Step,
    pub title: String,
    pub summary: Option<String>,
    pub statuses: Vec<Status>,
    pub fields: Vec<Field>,
    pub choices: Vec<ActionView>,
    pub selected: Option<ActionId>,
    pub code: Option<Code>,
    pub note: Option<String>,
    pub actions: Vec<ActionView>,
}

pub struct SshFlowActionsLayout {
    pub gap_before: f32,
    pub spacing: f32,
    pub note_gap: f32,
}

pub const SSH_FLOW_ACTIONS_LAYOUT: SshFlowActionsLayout = SshFlowActionsLayout {
    gap_before: crate::design::depth::DIALOG_ACTIONS_GAP,
    spacing: crate::design::space::S,
    note_gap: crate::design::depth::DIALOG_GROUP_GAP,
};

pub struct SshSignInLayout {
    pub column_gap: f32,
    pub field_group_gap: f32,
    pub field_width_at_least: f32,
}

pub const SSH_SIGN_IN_LAYOUT: SshSignInLayout = SshSignInLayout {
    column_gap: crate::design::space::S,
    field_group_gap: crate::design::depth::DIALOG_GROUP_GAP,
    field_width_at_least: crate::design::space::XXL * 9.0,
};

impl Flow {
    fn new(step: Step, title: &str) -> Self {
        Self {
            step,
            title: title.into(),
            summary: None,
            statuses: Vec::new(),
            fields: Vec::new(),
            choices: Vec::new(),
            selected: None,
            code: None,
            note: None,
            actions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetsPage {
    pub title: String,
    pub sections: Vec<Section>,
    pub add_distro: Option<AddDistro>,
    pub ssh_flow: Option<Flow>,
    /// Use Tailscale, Add machine… or a tailnet Remove, under the Tailscale section
    /// ([`tailnet_flow`]; renderers set it).
    pub tailnet_flow: Option<Flow>,
}

pub fn ssh_header_action_anchor(action: ActionId) -> String {
    format!("settings.section.{}.action.{}", SectionId::Ssh.as_str(), action.as_str())
}

/// After closing the SSH flow, prefer a surviving action on its server's row.
pub fn ssh_focus_fallbacks(page: &TargetsPage, target: Option<&TargetId>) -> Vec<String> {
    let row = target.and_then(|target| {
        page.sections.iter().find(|section| section.id == SectionId::Ssh)?
            .rows.iter().find(|row| row.target.as_ref() == Some(target))
    });
    let mut anchors = Vec::new();
    if let Some(row) = row {
        anchors.extend(row.actions.iter()
            .filter(|action| {
                action.enabled && !matches!(action.id, ActionId::Retry | ActionId::UpdateDaemon)
            })
            .map(|action| format!("settings.row.{}.action.{}", row.id, action.id.as_str())));
        if row.toggle.is_some() {
            anchors.push(format!("settings.row.{}.toggle", row.id));
        }
    }
    anchors.push(ssh_header_action_anchor(ActionId::AddSsh));
    anchors
}

/// Binds the visible Add distro form to the controller's current draft.
#[derive(Debug)]
pub struct DistroInput<'a> {
    pub distro: &'a str,
    pub user: &'a str,
}

pub fn targets_page(
    state: &AppState,
    wsl_available: bool,
    distro: Option<DistroInput<'_>>,
    ssh_flow: Option<Flow>,
) -> TargetsPage {
    use ActionId as A;
    let view = targets_view(state);
    let ssh_busy = ssh_flow
        .as_ref()
        .is_some_and(|flow| matches!(flow.step, Step::Probe | Step::Progress | Step::Revoke));
    let mut sections = Vec::new();
    let rows = view
        .local
        .and_then(|(id, on)| {
            state.target(&id).map(|target| {
                let (word, tone) = match target.entry.state.status {
                    ConnectionStatus::Connected => ("Connected", Tone::Connected),
                    ConnectionStatus::Connecting => ("Connecting…", Tone::Working),
                    ConnectionStatus::Disabled => ("Off", Tone::Muted),
                    _ => ("Offline", Tone::Muted),
                };
                let status = (on && word != "Off").then(|| Status::new(word, tone));
                let caption = caption(
                    super::HUB_HERE,
                    target.entry.state.detail.iter().map(String::as_str),
                );
                Row {
                    id: id.to_string(),
                    target: Some(id),
                    kind: RowKind::Local,
                    name: target.entry.name.to_string(),
                    caption: Some(caption),
                    status,
                    toggle: Some(on),
                    actions: vec![],
                    warnings: Vec::new(),
                }
            })
        })
        .into_iter()
        .collect();
    sections.push(Section {
        id: SectionId::Local,
        title: super::HUB_HEADING.into(),
        rows,
        actions: vec![],
        note: None,
    });

    if !view.windows.is_empty() {
        let rows = view
            .windows
            .into_iter()
            .map(|row| {
                let actions = row
                    .actions
                    .into_iter()
                    .map(|action| match action {
                        TargetAction::Retry => ActionView::new(A::Retry, "Retry"),
                        TargetAction::UpdateNow => ActionView::new(A::UpdateDaemon, "Update now"),
                        TargetAction::UpdateUnavailable(reason) => {
                            ActionView::new(A::UpdateDaemon, "Update now").unavailable(reason)
                        }
                    })
                    .collect();
                let (status, detail) = row_status(&row.line, row.mark);
                let caption = caption(
                    &row.exe,
                    row.daemon.iter().map(String::as_str).chain(detail),
                );
                Row {
                    id: format!("windows:{}", row.id),
                    target: Some(row.id),
                    kind: RowKind::Windows,
                    name: row.name,
                    caption: Some(caption),
                    status: (row.enabled && status.text != "Off").then_some(status),
                    toggle: Some(row.enabled),
                    actions,
                    warnings: Vec::new(),
                }
            })
            .collect();
        sections.push(Section {
            id: SectionId::Windows,
            title: super::WINDOWS_HEADING.into(),
            rows,
            actions: vec![],
            note: None,
        });
    }

    // Machines reached over Tailscale (docs/decisions/tailnet-transport.md). Shown whenever
    // the hub can add them, with **Add machine…** in the header.
    if !view.tailnet.is_empty() || view.tailnet_targets {
        let rows: Vec<Row> = view
            .tailnet
            .into_iter()
            .map(|row| {
                let mut actions: Vec<ActionView> = row
                    .actions
                    .into_iter()
                    .map(|action| match action {
                        TargetAction::Retry => ActionView::new(A::Retry, "Retry"),
                        TargetAction::UpdateNow => ActionView::new(A::UpdateDaemon, "Update now"),
                        TargetAction::UpdateUnavailable(reason) => {
                            ActionView::new(A::UpdateDaemon, "Update now").unavailable(reason)
                        }
                    })
                    .collect();
                // HIRD's SSH key stayed on this machine when it switched: Revoke removes it over
                // the Tailscale connection.
                if state.ssh_records.get(&row.id).and_then(SetupRecord::installed).is_some() {
                    let revoke = revoke_action(A::Revoke, &row.name);
                    actions.push(if state.tailnet.busy() { revoke.unavailable(super::TAILNET_BUSY) } else { revoke });
                }
                // Moved by Use Tailscale or Move to Tailscale: the kept SSH route (desktop only;
                // the phone drops these two).
                let kept = state.target(&row.id).is_some_and(|t| t.entry.previous_ssh.is_some());
                if kept && state.hub.tailnet_migrate {
                    let back = back_to_ssh_action(&row.name);
                    actions.push(if state.tailnet.busy() { back.unavailable(super::TAILNET_BUSY) } else { back });
                    actions.push(forget_ssh_action(&row.name));
                }
                actions.push(if view.tailnet_targets {
                    let remove = tailnet_remove_action(&row.name);
                    if state.tailnet.busy() { remove.unavailable(super::TAILNET_BUSY) } else { remove }
                } else {
                    remove_action(&row.name, false, false)
                });
                let (status, detail) = row_status(&row.line, row.mark);
                let caption = caption(
                    &row.address,
                    row.daemon.iter().map(String::as_str).chain(detail),
                );
                let mut warnings: Vec<Status> = row
                    .warnings
                    .into_iter()
                    .map(|need| Status { text: need.message, tone: Tone::Warning, detail: need.command })
                    .collect();
                if let Some((_, why)) = state.tailnet.forget_failed.as_ref().filter(|(t, _)| *t == row.id) {
                    warnings.push(Status::new(format!("The SSH route was not forgotten: {why}"), Tone::Warning));
                }
                Row {
                    id: format!("tailnet:{}", row.id),
                    target: Some(row.id),
                    kind: RowKind::Tailnet,
                    name: row.name,
                    caption: Some(caption),
                    status: (row.enabled && status.text != "Off").then_some(status),
                    toggle: Some(row.enabled),
                    actions,
                    warnings,
                }
            })
            .collect();
        let mut actions = Vec::new();
        if view.tailnet_targets {
            let add = ActionView::new(A::AddMachine, "Add machine…");
            actions.push(if let Some(why) = &view.tailnet_unavailable {
                add.unavailable(why.clone())
            } else if !state.tailnet.hub_known() {
                add.unavailable(TAILNET_LOOKING)
            } else if state.tailnet.busy() {
                add.unavailable(super::TAILNET_BUSY)
            } else if ssh_busy {
                add.unavailable(SSH_BUSY)
            } else {
                add
            });
        }
        let note = view.tailnet_unavailable.clone().or_else(|| {
            (rows.is_empty() && view.tailnet_targets).then(|| TAILNET_EMPTY.to_owned())
        });
        sections.push(Section {
            id: SectionId::Tailnet,
            title: "Tailscale".into(),
            rows,
            actions,
            note,
        });
    }

    let rows = view
        .ssh
        .into_iter()
        .map(|row| {
            let installed = state
                .ssh_records
                .get(&row.id)
                .and_then(SetupRecord::installed)
                .is_some();
            let actions: Vec<_> = row
                .actions
                .into_iter()
                .map(|action| match action {
                    SshAction::Retry => ActionView::new(A::Retry, "Retry"),
                    SshAction::SetUp => ActionView::new(A::SetUp, "Set up…"),
                    SshAction::Revoke => revoke_action(A::Revoke, &row.name),
                    SshAction::RevokeUnavailable(reason) => {
                        ActionView::new(A::Revoke, "Revoke").unavailable(reason)
                    }
                    // With the wizard, the row opens it with this one target (no confirmation:
                    // the wizard's Review is the confirmation).
                    SshAction::UseTailscale if state.hub.tailnet_migrate => ActionView::new(A::UseTailscale, "Use Tailscale…"),
                    SshAction::UseTailscale => use_tailscale_action(&row.name),
                    SshAction::UseTailscaleUnavailable(reason) => {
                        ActionView::new(A::UseTailscale, "Use Tailscale…").unavailable(reason)
                    }
                    SshAction::Remove => remove_action(&row.name, installed, ssh_busy),
                })
                .collect();
            let actions = actions
                .into_iter()
                .map(|action: ActionView| {
                    if ssh_busy && matches!(action.id, A::Revoke | A::SetUp | A::UseTailscale) && action.enabled {
                        action.unavailable(SSH_BUSY)
                    } else {
                        action
                    }
                })
                .collect();
            let (status, detail) = row_status(&row.line, row.mark);
            let caption = caption(&row.address, detail);
            Row {
                id: format!("ssh:{}", row.id),
                target: Some(row.id),
                kind: RowKind::Ssh,
                name: row.name,
                caption: Some(caption),
                status: (row.switch != Some(false) && status.text != "Off").then_some(status),
                toggle: row.switch,
                actions,
                warnings: Vec::new(),
            }
        })
        .collect::<Vec<_>>();
    let note = if rows.is_empty() {
        "No SSH servers yet."
    } else {
        super::LEGEND
    };
    let has_ssh = !rows.is_empty();
    let mut ssh_actions = vec![
        ActionView::new(A::AddSsh, "Add SSH server"),
        ActionView::new(A::Import, "Import from SSH config"),
    ];
    if ssh_busy {
        ssh_actions = ssh_actions
            .into_iter()
            .map(|a| a.unavailable(SSH_BUSY))
            .collect();
    }
    // Move to Tailscale (docs/design/ssh-to-tailnet-wizard.md): beside Add…, whenever there is
    // an SSH target and the hub has the wizard. Unavailable with the hub's reason when it cannot
    // say which machine it is on the tailnet.
    if state.hub.tailnet_migrate && has_ssh {
        let mv = ActionView::new(A::MoveToTailscale, crate::tailnet_wizard::BUTTON);
        ssh_actions.insert(0, match &view.tailnet_unavailable {
            Some(why) => mv.unavailable(why.clone()),
            None => mv,
        });
    }
    sections.push(Section {
        id: SectionId::Ssh,
        title: "SSH".into(),
        rows,
        actions: ssh_actions,
        note: Some(note.into()),
    });

    let mut add_distro = None;
    if wsl_available {
        let mut rows = vec![Row {
            id: "wsl".into(),
            target: None,
            kind: RowKind::WslIntegration,
            name: "Run agents inside Linux distros on this PC".into(),
            caption: None,
            status: None,
            toggle: Some(state.wsl_on),
            actions: vec![],
            warnings: Vec::new(),
        }];
        if state.wsl_on {
            rows.extend(view.wsl.into_iter().map(|row| {
                let target = state.target(&row.id);
                let name = target.map_or(row.distro, |target| target.entry.name.to_string());
                let detail = target.and_then(|target| target.off_detail());
                let action = remove_action(&name, false, false);
                Row {
                    id: format!("wsl:{}", row.id),
                    target: Some(row.id),
                    kind: RowKind::Wsl,
                    name,
                    caption: Some(caption(
                        &row.user,
                        row.note.as_deref().into_iter().chain(detail),
                    )),
                    status: None,
                    toggle: Some(row.enabled),
                    actions: vec![action],
                    warnings: Vec::new(),
                }
            }));
            add_distro = distro.map(|input| distro_controls(state, input));
        }
        sections.push(Section {
            id: SectionId::Wsl,
            title: "WSL".into(),
            rows,
            actions: if state.wsl_on {
                vec![ActionView::new(A::OpenDistro, "Add distro")]
            } else {
                vec![]
            },
            note: None,
        });
    }

    // Defaults… (target-default-tier): on every target row whose hub keeps a default tier; the
    // caption says what new threads start in when it is not the harness default.
    for row in sections.iter_mut().flat_map(|s| s.rows.iter_mut()) {
        let Some(tier) = row.target.as_ref().and_then(|t| crate::target_defaults::current(state, t)) else { continue };
        let at = row.actions.iter().position(|a| a.id == A::Remove || a.id == A::RemoveOnly).unwrap_or(row.actions.len());
        row.actions.insert(at, ActionView::new(A::Defaults, crate::target_defaults::MENU_ITEM));
        if let Some(starts) = crate::target_defaults::status(&tier) {
            row.caption = Some(match row.caption.take() {
                // First, so a long caption's ellipsis never hides it.
                Some(c) if !c.is_empty() => format!("{starts} · {c}"),
                _ => starts,
            });
        }
    }

    // Each connected target that keeps a projects folder (cross-machine-projects): where it is,
    // and Projects folder… to change it.
    for row in sections.iter_mut().flat_map(|s| s.rows.iter_mut()) {
        let Some(id) = row.target.as_ref() else { continue };
        let Some(t) = state.target(id).filter(|t| t.connected()) else { continue };
        if !t.entry.state.daemon.as_ref().is_some_and(|d| d.projects_folder) {
            continue;
        }
        let folder = match state.projects_folders.get(id) {
            Some(Some(f)) => format!("Projects folder: {f}"),
            Some(None) => "No projects folder".to_owned(),
            None => continue,
        };
        row.caption = Some(match row.caption.take() {
            // First, so a long caption's ellipsis never hides it.
            Some(c) if !c.is_empty() => format!("{folder} · {c}"),
            _ => folder,
        });
        row.actions.insert(0, ActionView::new(A::ProjectsFolder, "Projects folder…"));
    }

    TargetsPage {
        title: super::Page::Targets.label().into(),
        sections,
        add_distro,
        ssh_flow,
        tailnet_flow: None,
    }
}

fn remove_action(name: &str, installed: bool, ssh_busy: bool) -> ActionView {
    use ActionId as A;
    let (body, choices) = if installed {
        let alternate = ActionView::new(A::RevokeFirst, "Revoke first");
        let alternate = if ssh_busy {
            alternate.unavailable(SSH_BUSY)
        } else {
            alternate
        };
        (
            format!("HIRD installed a key on {name}. Revoke it before removing? Removing forgets the connection and its cached threads. {REMOVE_KEEPS}"),
            vec![
                ActionView::new(A::RemoveOnly, "Remove only").styled(ActionStyle::Danger),
                alternate,
            ],
        )
    } else {
        (
            format!("HIRD forgets the connection to {name} and its cached threads. {REMOVE_KEEPS}"),
            vec![ActionView::new(A::RemoveOnly, "Remove").styled(ActionStyle::Danger)],
        )
    };
    ActionView::new(A::Remove, "Remove").confirm(
        "Remove target",
        body,
        choices.into_iter().chain([cancel("Cancel")]).collect(),
    )
}

/// What Remove keeps (the hub keeps threads' view state by target id; defect 4 of
/// docs/decisions/tailnet-transport.md).
pub const REMOVE_KEEPS: &str = "Threads' pinned, muted and settled marks are kept, and come back if this target is added again.";

/// The Tailscale section's note when it has no rows.
pub const TAILNET_EMPTY: &str = "No machines are reached over Tailscale yet. Add machine… adds one of your tailnet's machines; Use Tailscale… switches a connected SSH server.";

/// **Add machine…** before the hub said which machine it is on the tailnet.
pub const TAILNET_LOOKING: &str = "Asking the hub which machine it is on the tailnet…";

/// **Remove** of a tailnet target: the hub tells the machine to stop serving it first.
fn tailnet_remove_action(name: &str) -> ActionView {
    use ActionId as A;
    ActionView::new(A::Remove, "Remove").confirm(
        "Remove target",
        format!(
            "HIRD tells {name} to stop serving this hub, and stops its service there when no other hub uses it. Then HIRD forgets the connection and its cached threads. {REMOVE_KEEPS}"
        ),
        vec![
            ActionView::new(A::RemoveTailnet, "Remove").styled(ActionStyle::Danger),
            cancel("Cancel"),
        ],
    )
}

/// **Back to SSH** on a moved row: what it does (docs/design/ssh-to-tailnet-wizard.md).
pub fn back_to_ssh_action(name: &str) -> ActionView {
    use ActionId as A;
    ActionView::new(A::BackToSsh, "Back to SSH").confirm(
        "Back to SSH",
        format!("HIRD stops serving this hub over Tailscale on {name} and reconnects over SSH. The threads stay the same."),
        vec![ActionView::new(A::RevertTailnet, "Back to SSH").styled(ActionStyle::Primary), cancel("Cancel")],
    )
}

/// **Forget SSH route** on a moved row: HIRD never drops it on its own.
fn forget_ssh_action(name: &str) -> ActionView {
    use ActionId as A;
    ActionView::new(A::ForgetSsh, "Forget SSH route").confirm(
        "Forget SSH route",
        format!("HIRD forgets how it reached {name} over SSH. Back to SSH is then no longer offered; adding the SSH server again still works."),
        vec![ActionView::new(A::ForgetSshConfirmed, "Forget SSH route").styled(ActionStyle::Danger), cancel("Cancel")],
    )
}

/// **Use Tailscale…** on a connected SSH row, with what it will do.
fn use_tailscale_action(name: &str) -> ActionView {
    use ActionId as A;
    ActionView::new(A::UseTailscale, "Use Tailscale…").confirm(
        "Use Tailscale",
        format!(
            "HIRD will serve this hub over Tailscale on {name}: it installs HIRD's service there, which starts at login. It switches this target to Tailscale and, once {name} answers there, removes the SSH key HIRD installed on it, if it installed one. The threads stay the same."
        ),
        vec![
            ActionView::new(A::SwitchTailnet, "Use Tailscale").styled(ActionStyle::Primary),
            cancel("Cancel"),
        ],
    )
}

fn revoke_action(id: ActionId, name: &str) -> ActionView {
    ActionView::new(id, "Revoke").confirm(
        "Revoke SSH access",
        format!("HIRD will remove the key it installed on {name}."),
        vec![
            ActionView::new(id, "Revoke").styled(ActionStyle::Danger),
            cancel("Cancel"),
        ],
    )
}

fn distro_controls(state: &AppState, input: DistroInput<'_>) -> AddDistro {
    let mut field = Field::new(FieldId::Distro, "Distro", super::CHOOSE_DISTRO);
    let (picker, reason) = match distro_picker(state) {
        DistroPicker::Loading => {
            field.placeholder = "Loading…".into();
            (
                DistroControl::Loading,
                Some("Wait for the installed distros to load"),
            )
        }
        DistroPicker::Choose { options, selected } => {
            let reason = selected.is_none().then_some(super::CHOOSE_DISTRO);
            let options = options
                .into_iter()
                .map(|o| Choice {
                    value: o.name,
                    label: o.label,
                    detail: if o.added {
                        format!("{} · already added", o.state)
                    } else {
                        o.state.into()
                    },
                })
                .collect();
            (DistroControl::Choose { options, selected }, reason)
        }
        DistroPicker::Typed { message } => {
            field.placeholder = "Type the distro's name".into();
            let reason = input
                .distro
                .trim()
                .is_empty()
                .then_some("Type a distro's name");
            let message = format!(
                "The installed distros could not be listed ({message}). Type the distro's name."
            );
            (DistroControl::Typed { message }, reason)
        }
    };
    let mut user = Field::new(FieldId::User, "User (optional)", "Distro default");
    if input.user.contains('\0') {
        user.invalid = Some("Remove the null character from the user name.".into());
    }
    let add = primary(ActionId::AddDistro, "Add");
    let add = match user.invalid.as_deref().or(reason) {
        Some(reason) => add.unavailable(reason),
        None => add,
    };
    AddDistro {
        title: "Add distro".into(),
        distro: field,
        picker,
        user,
        actions: vec![
            add,
            ActionView::new(ActionId::Refresh, "Refresh"),
            cancel("Cancel"),
        ],
        note: "Adding a distro again with another user opens a second session to it.".into(),
    }
}

fn primary(id: ActionId, label: &str) -> ActionView {
    ActionView::new(id, label)
        .styled(ActionStyle::Primary)
        .key("Enter")
}

fn cancel(label: &str) -> ActionView {
    ActionView::new(ActionId::Close, label).key("Esc")
}

pub fn import_flow_loading() -> Flow {
    let mut flow = Flow::new(Step::Import, "Import from SSH config");
    flow.statuses
        .push(Status::new("Reading ~/.ssh/config…", Tone::Working));
    flow.actions = vec![cancel("Cancel")];
    flow
}

pub fn import_flow(hosts: &[String]) -> Flow {
    let mut flow = Flow::new(Step::Import, "Import from SSH config");
    flow.note = Some(
        if hosts.is_empty() {
            "No hosts were found in ~/.ssh/config."
        } else {
            "Choose a host to fill in the form."
        }
        .into(),
    );
    flow.choices = hosts
        .iter()
        .map(|host| {
            let mut action = ActionView::new(ActionId::ImportHost, host);
            action.argument = Some(host.clone());
            action
        })
        .collect();
    flow.actions = vec![cancel("Cancel")];
    flow
}

/// The transient facts that affect presentation. Values typed into the fields are bound
/// directly to the app's draft. The public host fingerprint and removal line are display data.
#[derive(Debug)]
pub struct SetupInput<'a> {
    pub host: &'a str,
    pub port: &'a str,
    pub method: SignInMethod,
    pub credential_revealed: bool,
    pub local_key_picker: bool,
}

pub fn setup_flow(setup: &SshSetup, input: SetupInput<'_>) -> Flow {
    use ActionId as A;
    use FieldId as F;
    let mut flow = match &setup.phase {
        Phase::Form | Phase::Unreached(_) => {
            let mut flow = Flow::new(Step::Form, "Add SSH server");
            let mut port = Field::new(F::Port, "Port", "22");
            let valid_port = input.port.trim().parse::<u16>().is_ok_and(|p| p > 0);
            if !valid_port && !input.port.trim().is_empty() {
                port.invalid = Some("Enter a port from 1 to 65535.".into());
            }
            flow.fields = vec![
                Field::new(F::Name, "Name", "devbox"),
                Field::new(F::User, "User", "user"),
                Field::new(F::Host, "Host", "host.example.com"),
                port,
            ];
            let mut probe = primary(A::Probe, "Setup");
            if !crate::ssh_setup::form_ready(input.host, input.port) {
                probe = probe.unavailable("Fill in the host and a valid port.");
            }
            flow.actions = vec![probe, cancel("Cancel")];
            if let Phase::Unreached(message) = &setup.phase {
                flow.statuses.push(Status::new(message, Tone::Failed));
            }
            flow
        }
        Phase::Working => {
            let probing = setup.work() == Some(crate::ssh_setup::Work::Probe);
            Flow::new(
                if probing { Step::Probe } else { Step::Progress },
                "Add SSH server",
            )
        }
        Phase::ConfirmHost(key) => {
            let mut flow = Flow::new(Step::ConfirmHost, "Confirm the server");
            flow.code = Some(Code {
                label: format!("This server's key fingerprint · {}", key.algorithm),
                text: key.fingerprint.clone(),
                action: None,
            });
            flow.note = Some("Check it against what your server administrator gave you.".into());
            flow.actions = vec![
                primary(A::ConfirmHost, "This is the right server"),
                cancel("Cancel"),
            ];
            flow
        }
        Phase::SignIn { error } => {
            let mut flow = Flow::new(Step::SignIn, "Sign in");
            flow.choices = vec![
                ActionView::new(A::Password, "Password"),
                ActionView::new(A::KeyFile, "Key file"),
            ];
            match input.method {
                SignInMethod::Password => {
                    flow.selected = Some(A::Password);
                    let mut field = Field::new(F::Password, "Password", "");
                    field.detail = Some("Used once. HIRD does not save it.".into());
                    flow.fields = vec![field];
                    flow.actions.push(ActionView::new(
                        A::Reveal,
                        if input.credential_revealed {
                            HIDE_CREDENTIAL
                        } else {
                            SHOW_CREDENTIAL
                        },
                    ));
                }
                SignInMethod::KeyFile => {
                    flow.selected = Some(A::KeyFile);
                    let mut key = Field::new(F::KeyPath, "Key file", "/path/to/key.pem");
                    if input.local_key_picker {
                        flow.actions.push(ActionView::new(A::Browse, "Browse…"));
                    } else {
                        key.detail = Some("Use a path on the hub's computer.".into());
                    }
                    let mut passphrase = Field::new(F::Passphrase, "Passphrase (optional)", "");
                    passphrase.detail = Some(
                        "HIRD uses the file and passphrase once to install its own key.".into(),
                    );
                    flow.fields = vec![key, passphrase];
                    flow.actions.push(ActionView::new(
                        A::Reveal,
                        if input.credential_revealed {
                            HIDE_CREDENTIAL
                        } else {
                            SHOW_CREDENTIAL
                        },
                    ));
                }
            }
            if let Some(error) = error {
                let mut status = Status::new(error, Tone::Failed);
                status.detail = Some("Nothing was changed on the server.".into());
                flow.statuses.push(status);
            }
            flow.note = Some(setup.next_preview());
            flow.actions
                .extend([primary(A::Connect, "Connect"), cancel("Cancel")]);
            flow
        }
        Phase::Ready(record) => {
            let mut flow = Flow::new(Step::Ready, "SSH setup complete");
            let name = &setup.conn.name;
            let detail = if let Some(key) = record.installed() {
                flow.actions.push(revoke_action(A::RevokeReady, name));
                flow.note = Some(format!(
                    "HIRD added one line marked {} to ~/.ssh/authorized_keys. Revoke removes that line.",
                    key.comment
                ));
                format!("HIRD can now connect to {name} without a password.")
            } else {
                format!(
                    "Password-less access to {name} was already in place. HIRD installed nothing."
                )
            };
            flow.statuses.push(Status::new(detail, Tone::Connected));
            flow.actions.insert(0, primary(A::Done, "Done"));
            flow
        }
        Phase::Failed { cleaned_up } => {
            let mut flow = Flow::new(Step::Failed, "Could not finish");
            if !cleaned_up && let Some(key) = setup.leftover() {
                flow.code = Some(removal_line("HIRD's key may still be on the server. Delete this line from ~/.ssh/authorized_keys:".into(), &key.line));
            }
            flow.actions = vec![primary(A::TryAgain, "Try again"), cancel("Close")];
            flow
        }
    };
    if flow.step != Step::Form {
        let conn = &setup.conn;
        flow.summary = Some(format!(
            "{} · {}@{}:{}",
            conn.name, conn.user, conn.host, conn.port
        ));
    }
    let steps = setup
        .steps
        .iter()
        .cloned()
        .chain(setup.current())
        .map(|step| Status {
            text: step.text,
            detail: step.detail,
            tone: match step.mark {
                StepMark::Done => Tone::Connected,
                StepMark::Current if setup.work().is_some() => Tone::Working,
                StepMark::Current => Tone::Neutral,
                StepMark::Failed => Tone::Failed,
                StepMark::Hollow => Tone::Neutral,
            },
        });
    flow.statuses.splice(0..0, steps);
    flow
}

fn removal_line(label: String, line: &str) -> Code {
    Code {
        label,
        text: line.into(),
        action: Some(ActionView::new(ActionId::Copy, "Copy")),
    }
}

pub fn revoke_flow(revoke: &Revoke, record: Option<&SetupRecord>) -> Flow {
    use ActionId as A;
    let name = &revoke.conn.name;
    match &revoke.phase {
        RevokePhase::Working => {
            let mut flow = Flow::new(Step::Revoke, "Revoke SSH access");
            flow.statuses.push(Status::new(
                format!("Removing HIRD's key from {name}…"),
                Tone::Working,
            ));
            flow
        }
        RevokePhase::Revoked => {
            let mut flow = Flow::new(Step::Revoked, "Revoked");
            let detail = match record {
                Some(SetupRecord::RemovedByHand { date }) => {
                    format!("Not set up · removed by hand on {date}")
                }
                Some(SetupRecord::Revoked { date }) => {
                    format!("Not set up · HIRD's key was removed on {date}")
                }
                _ => "Not set up".into(),
            };
            flow.summary = Some(name.clone());
            flow.statuses.push(Status::new(detail, Tone::Connected));
            flow.note = Some("Only HIRD's own key was removed.".into());
            flow.actions = vec![cancel("Close")];
            flow
        }
        RevokePhase::CouldNotRevoke { reason } => {
            let mut flow = Flow::new(Step::CouldNotRevoke, "Could not revoke");
            let mut status = Status::new(reason, Tone::Warning);
            status.detail = Some(format!(
                "HIRD's key remains on {name}. HIRD has kept its copy so it can finish this later."
            ));
            flow.statuses.push(status);
            flow.code = Some(removal_line(
                format!(
                    "To remove it by hand, delete this line from ~/.ssh/authorized_keys on {name}:"
                ),
                &revoke.key.line,
            ));
            flow.actions = vec![
                primary(A::RetryRevoke, "Try again"),
                ActionView::new(A::RemovedByHand, "I removed it myself"),
                cancel("Close"),
            ];
            flow
        }
    }
}

/// What the Tailscale flow's sign-in step needs from the renderer's draft (never the secret).
#[derive(Clone, Copy, Debug)]
pub struct TailnetFlowInput {
    pub method: SignInMethod,
    pub credential_revealed: bool,
    pub local_key_picker: bool,
}

/// The Tailscale section's flow: a **Use Tailscale** or tailnet **Remove** under way or just
/// finished, else the **Add machine…** flow, else none.
pub fn tailnet_flow(state: &AppState, input: TailnetFlowInput) -> Option<Flow> {
    if let Some(op) = &state.tailnet.op {
        return Some(tailnet_op_flow(op));
    }
    if let Some(add) = &state.tailnet.add {
        return Some(add_machine_flow(state, add, input));
    }
    interrupted_flow(state.tailnet.interrupted())
}

/// The tailnet operations the hub's stop cut short: what may have happened to each, until the
/// user dismisses them. Nothing of them is sent again (invariant 10).
fn interrupted_flow(interrupted: &[hird_protocol::attach::HubTailnetInterrupted]) -> Option<Flow> {
    if interrupted.is_empty() {
        return None;
    }
    let mut flow = Flow::new(Step::Failed, "Interrupted");
    flow.statuses.extend(interrupted.iter().map(|i| Status::new(i.text.clone(), Tone::Warning)));
    flow.note = Some("Check the targets above.".into());
    flow.actions = vec![primary(ActionId::DismissInterrupted, "Dismiss")];
    Some(flow)
}

fn need_status(need: &hird_protocol::TailnetNeed) -> Status {
    Status { text: need.message.clone(), tone: Tone::Warning, detail: need.command.clone() }
}

fn tailnet_op_flow(op: &crate::tailnet_targets::TailnetOp) -> Flow {
    use crate::tailnet_targets::{TailnetOpKind as K, TailnetOutcome as O};
    use hird_protocol::attach::HubTailnetKey;
    let name = &op.name;
    let (verb, failed_title) = match op.kind {
        K::Switch => ("Use Tailscale", "Could not use Tailscale"),
        K::Remove => ("Remove target", "Could not remove"),
        K::Revert => ("Back to SSH", "Could not go back to SSH"),
    };
    let mut flow = match &op.outcome {
        None => {
            let mut flow = Flow::new(Step::Progress, verb);
            let text = op.progress.clone().unwrap_or_else(|| match op.kind {
                K::Switch => format!("Asking the hub to switch {name} to Tailscale…"),
                K::Remove => format!("Asking the hub to remove {name}…"),
                K::Revert => format!("Asking the hub to switch {name} back to SSH…"),
            });
            flow.statuses.push(Status::new(text, Tone::Working));
            flow
        }
        Some(O::Switched { needs, key, connected }) => {
            let mut flow = Flow::new(Step::Ready, "Using Tailscale");
            flow.statuses.push(Status::new(format!("{name} now uses Tailscale. Its threads are the same."), Tone::Connected));
            if *connected == Some(false) {
                let mut status = Status::new(format!("{name} does not answer over Tailscale yet."), Tone::Warning);
                status.detail = Some("HIRD keeps trying. If it does not connect, check that Tailscale runs on it.".into());
                flow.statuses.push(status);
            }
            flow.statuses.extend(needs.iter().map(need_status));
            match key {
                Some(HubTailnetKey::Revoked) => {
                    flow.statuses.push(Status::new(format!("HIRD's SSH key was removed from {name}."), Tone::Neutral));
                }
                Some(HubTailnetKey::Kept { reason }) => {
                    flow.statuses.push(Status::new(format!("HIRD's SSH key was kept: {reason}"), Tone::Neutral));
                }
                Some(HubTailnetKey::RemoveByHand { line, reason }) => {
                    flow.statuses.push(Status::new(reason, Tone::Warning));
                    flow.code = Some(removal_line(
                        format!("HIRD's key remains on {name}. To remove it by hand, delete this line from ~/.ssh/authorized_keys there:"),
                        line,
                    ));
                }
                Some(HubTailnetKey::None) | None => {}
            }
            flow.actions = vec![primary(ActionId::Done, "Done")];
            flow
        }
        Some(O::NotSwitched { needs }) => {
            let mut flow = Flow::new(Step::Failed, "Not switched");
            let mut status = Status::new(format!("{name} does not serve this hub over Tailscale yet."), Tone::Warning);
            status.detail = Some("Nothing was changed: it still uses SSH.".into());
            flow.statuses.push(status);
            flow.statuses.extend(needs.iter().map(need_status));
            flow.actions = vec![cancel("Close")];
            flow
        }
        Some(O::Removed { note, released }) => {
            let mut flow = Flow::new(Step::Removed, "Removed");
            flow.statuses.push(Status::new(format!("HIRD forgot {name}."), Tone::Connected));
            match released {
                Some(r) if r.uninstalled => {
                    flow.statuses.push(Status::new(format!("HIRD's service on {name} was stopped and uninstalled."), Tone::Neutral));
                }
                Some(r) if !r.remaining.is_empty() => {
                    flow.statuses.push(Status::new(
                        format!("HIRD's service on {name} keeps running for {}.", r.remaining.join(", ")),
                        Tone::Neutral,
                    ));
                }
                _ => {}
            }
            if let Some(note) = note {
                flow.statuses.push(Status::new(note, Tone::Warning));
            }
            flow.note = Some(REMOVE_KEEPS.into());
            flow.actions = vec![cancel("Close")];
            flow
        }
        Some(O::Reverted { note, setup_needed }) => {
            let mut flow = Flow::new(Step::Ready, "Back on SSH");
            flow.statuses.push(Status::new(format!("{name} uses SSH again. Its threads are the same."), Tone::Connected));
            // The hub's note says what it could not do (and, from this hub, that SSH needs
            // setting up again); without one, the window says it.
            let setup = format!("Use Set up… on {name}'s row: your own SSH setup, Tailscale SSH, a password or a key file, used once.");
            match note {
                Some(note) => {
                    let mut status = Status::new(note, Tone::Warning);
                    status.detail = setup_needed.then_some(setup);
                    flow.statuses.push(status);
                }
                None if *setup_needed => {
                    let mut status = Status::new(format!("HIRD's SSH key was removed from {name}, so SSH needs one sign-in."), Tone::Warning);
                    status.detail = Some(setup);
                    flow.statuses.push(status);
                }
                None => {}
            }
            flow.actions = vec![primary(ActionId::Done, "Done")];
            flow
        }
        Some(O::Failed { message, uncertain }) => {
            let mut flow = Flow::new(Step::Failed, failed_title);
            let mut status = Status::new(message, Tone::Failed);
            if !uncertain {
                status.detail = Some("Nothing was changed.".into());
            }
            flow.statuses.push(status);
            flow.actions = vec![cancel("Close")];
            flow
        }
    };
    flow.summary = Some(name.clone());
    flow
}

/// Said on the sign-in step: why it is asked, and that nothing is kept.
pub const MACHINE_SIGN_IN_NOTE: &str = "The machine did not let HIRD in with Tailscale SSH or your own SSH setup. Sign in once: HIRD installs its service there and keeps no key.";

/// The text of a machine that has no SSH server HIRD can reach.
pub const MACHINE_UNREACHABLE: &str = "This machine has no SSH server HIRD can reach. A machine like this joins from the machine itself, by installing HIRD there; that is not available yet.";

fn add_machine_flow(state: &AppState, add: &crate::tailnet_targets::AddMachine, input: TailnetFlowInput) -> Flow {
    use crate::tailnet_targets::AddPhase as P;
    use ActionId as A;
    use FieldId as F;
    const TITLE: &str = "Add machine";
    let host = add.machine.as_ref().map_or("", |m| m.host.as_str());
    let mut flow = match &add.phase {
        P::Choose => {
            let mut flow = Flow::new(Step::Machines, TITLE);
            match &state.tailnet.machines {
                None => flow.statuses.push(Status::new("Asking the hub for the machines of its tailnet…", Tone::Working)),
                Some(Err(e)) => flow.statuses.push(Status::new(e, Tone::Failed)),
                Some(Ok(r)) => {
                    let view = super::hubs::tailnet_view(&r.tailnet);
                    flow.choices = r
                        .tailnet
                        .machines
                        .iter()
                        .zip(&view.machines)
                        .filter(|(m, _)| !m.node.is_empty())
                        .map(|(m, row)| {
                            let mut action = ActionView::new(A::ChooseMachine, format!("{} · {}", row.name, row.caption));
                            action.argument = Some(m.node.clone());
                            action
                        })
                        .collect();
                    flow.note = Some(if flow.choices.is_empty() {
                        view.line.unwrap_or_else(|| super::hubs::TAILNET_NONE.to_owned())
                    } else {
                        "Machines of this hub's Tailscale login that are online and not targets yet. HIRD signs in to the one you choose once, over SSH, installs its service there, and from then on reaches it over Tailscale.".into()
                    });
                }
            }
            flow.actions = vec![cancel("Cancel")];
            flow
        }
        P::Form => {
            let mut flow = Flow::new(Step::Form, TITLE);
            let placeholder = add.machine.as_ref().map_or("", |m| m.name.as_str());
            let mut user = Field::new(F::User, "User (optional)", "Your user on the hub's computer");
            user.detail = Some("The user HIRD signs in as, and runs as, on that machine.".into());
            flow.fields = vec![Field::new(F::Name, "Name", placeholder), user];
            flow.actions = vec![primary(A::ReachMachine, "Continue"), ActionView::new(A::Back, "Back"), cancel("Cancel")];
            flow
        }
        P::Reaching => {
            let mut flow = Flow::new(Step::Probe, TITLE);
            flow.statuses.push(Status::new(format!("Reading the host key of {host}…"), Tone::Working));
            flow
        }
        P::ConfirmHost => {
            let mut flow = Flow::new(Step::ConfirmHost, "Confirm the machine");
            if let Some(key) = &add.key {
                flow.code = Some(Code {
                    label: format!("This machine's key fingerprint · {}", key.algorithm),
                    text: key.fingerprint.clone(),
                    action: None,
                });
            }
            flow.note = Some("Check it against the machine's own host key. HIRD trusts it for this one sign-in.".into());
            flow.actions = vec![primary(A::ConfirmHost, "This is the right machine"), cancel("Cancel")];
            flow
        }
        P::Adding { .. } => {
            let mut flow = Flow::new(Step::Progress, TITLE);
            let text = add.progress.clone().unwrap_or_else(|| format!("Signing in to {host}…"));
            flow.statuses.push(Status::new(text, Tone::Working));
            flow
        }
        P::SignIn { error } => {
            let mut flow = Flow::new(Step::SignIn, "Sign in");
            flow.choices = vec![ActionView::new(A::Password, "Password"), ActionView::new(A::KeyFile, "Key file")];
            let reveal = ActionView::new(A::Reveal, if input.credential_revealed { HIDE_CREDENTIAL } else { SHOW_CREDENTIAL });
            match input.method {
                SignInMethod::Password => {
                    flow.selected = Some(A::Password);
                    let mut field = Field::new(F::Password, "Password", "");
                    field.detail = Some("Used once. HIRD does not save it.".into());
                    flow.fields = vec![field];
                    flow.actions.push(reveal);
                }
                SignInMethod::KeyFile => {
                    flow.selected = Some(A::KeyFile);
                    let mut key = Field::new(F::KeyPath, "Key file", "/path/to/key.pem");
                    if input.local_key_picker {
                        flow.actions.push(ActionView::new(A::Browse, "Browse…"));
                    } else {
                        key.detail = Some("Use a path on the hub's computer.".into());
                    }
                    let mut passphrase = Field::new(F::Passphrase, "Passphrase (optional)", "");
                    passphrase.detail = Some("HIRD uses the file and passphrase once. It installs no key.".into());
                    flow.fields = vec![key, passphrase];
                    flow.actions.push(reveal);
                }
            }
            if let Some(error) = error {
                flow.statuses.push(Status::new(error, Tone::Failed));
            }
            flow.note = Some(MACHINE_SIGN_IN_NOTE.into());
            flow.actions.extend([primary(A::Connect, "Connect"), cancel("Cancel")]);
            flow
        }
        P::Added { needs, .. } => {
            let mut flow = Flow::new(Step::Ready, "Machine added");
            flow.statuses.push(Status::new(
                format!("{} was added. HIRD reaches it over Tailscale and kept no key.", add.name),
                Tone::Connected,
            ));
            flow.statuses.extend(needs.iter().map(need_status));
            flow.actions = vec![primary(A::Done, "Done")];
            flow
        }
        P::Unreachable { message } => {
            let mut flow = Flow::new(Step::Failed, "Cannot reach this machine");
            flow.statuses.push(Status::new(message, Tone::Failed));
            flow.note = Some(MACHINE_UNREACHABLE.into());
            flow.actions = vec![primary(A::TryAgain, "Try again"), cancel("Close")];
            flow
        }
        P::Failed { message, .. } => {
            let mut flow = Flow::new(Step::Failed, "Could not add the machine");
            flow.statuses.push(Status::new(message, Tone::Failed));
            flow.actions = vec![primary(A::TryAgain, "Try again"), cancel("Close")];
            flow
        }
    };
    if !matches!(add.phase, P::Choose | P::Form)
        && let Some(machine) = &add.machine
    {
        let at = add.user.as_ref().map_or_else(|| machine.host.clone(), |u| format!("{u}@{}", machine.host));
        flow.summary = Some(format!("{} · {at}", add.name));
    } else if let (P::Form, Some(machine)) = (&add.phase, &add.machine) {
        flow.summary = Some(format!("{} · {}", machine.name, machine.host));
    }
    flow
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh_setup::SshConn;

    #[test]
    fn every_action_id_declares_its_destructive_effect_separately_from_style() {
        use ActionId::*;
        let nondestructive = [
            AddSsh,
            Import,
            ImportHost,
            Retry,
            UpdateDaemon,
            SetUp,
            Remove,
            Refresh,
            ProjectsFolder,
            OpenDistro,
            AddDistro,
            Probe,
            ConfirmHost,
            Password,
            KeyFile,
            Reveal,
            Browse,
            Connect,
            Done,
            TryAgain,
            Copy,
            Close,
            UseTailscale,
            AddMachine,
            ChooseMachine,
            ReachMachine,
            Back,
        ];
        let destructive = [
            RemoveOnly,
            RevokeFirst,
            Revoke,
            RevokeReady,
            RetryRevoke,
            RemovedByHand,
            SwitchTailnet,
            RemoveTailnet,
        ];
        for id in nondestructive {
            assert!(
                !ActionView::new(id, "")
                    .styled(ActionStyle::Danger)
                    .destructive,
                "{id:?}"
            );
        }
        for id in destructive {
            let view = ActionView::new(id, "").key("Enter");
            assert!(view.destructive, "{id:?}");
            assert!(view.key_hint.is_none());
            assert_eq!(serde_json::to_value(&view).unwrap()["destructive"], true);
        }
        let confirm = remove_action("example", true, true).confirm.unwrap();
        let alternate = confirm
            .actions
            .iter()
            .find(|a| a.id == RevokeFirst)
            .unwrap();
        assert_eq!(alternate.style, ActionStyle::Quiet);
        assert!(!alternate.enabled);
        assert_eq!(alternate.reason.as_deref(), Some(SSH_BUSY));
        assert_eq!(alternate.disabled_reason(false), None);
        assert!(!revoke_action(Revoke, "example").destructive);
    }

    #[test]
    fn form_and_sign_in_serialize_bindings_without_credential_values() {
        let conn = SshConn {
            name: "devbox".into(),
            user: "dev".into(),
            host: "dev.example".into(),
            port: 22,
        };
        let mut setup = SshSetup::new(conn, 0);
        let input = || SetupInput {
            host: "dev.example",
            port: "0",
            method: SignInMethod::Password,
            credential_revealed: false,
            local_key_picker: false,
        };
        let form = setup_flow(&setup, input());
        assert_eq!(form.step, Step::Form);
        assert_eq!(form.fields[3].id, FieldId::Port);
        assert!(form.fields[3].invalid.is_some());
        assert!(!form.actions[0].enabled);
        assert!(form.actions[0].reason.is_some());

        setup.phase = Phase::SignIn { error: None };
        let flow = setup_flow(&setup, input());
        let wire = serde_json::to_value(&flow).unwrap();
        assert_eq!(wire["step"], "signIn");
        assert_eq!(wire["fields"][0]["id"], "password");
        assert!(wire["fields"][0].get("value").is_none());
        assert_eq!(serde_json::from_value::<Flow>(wire).unwrap(), flow);
    }

    #[test]
    fn probe_step_follows_the_work_instead_of_the_copy() {
        use crate::demo::ssh::{ScriptedSsh, SshScript};
        let conn = SshConn {
            name: "devbox".into(),
            user: "dev".into(),
            host: "dev.example".into(),
            port: 22,
        };
        let mut setup = SshSetup::new(conn, 0);
        let mut backend = ScriptedSsh::new(SshScript::Happy);
        setup.start(&mut backend);
        let input = || SetupInput {
            host: "dev.example",
            port: "22",
            method: SignInMethod::Password,
            credential_revealed: false,
            local_key_picker: false,
        };
        assert_eq!(setup_flow(&setup, input()).step, Step::Progress);
        setup.pump(&mut backend);
        setup.confirm_host(&mut backend);
        setup.steps.last_mut().unwrap().text.clear();
        assert_eq!(setup_flow(&setup, input()).step, Step::Probe);
    }

    fn tailnet_state(targets: serde_json::Value) -> AppState {
        let mut s = AppState::new();
        s.set_targets(serde_json::from_value(targets).unwrap());
        s
    }

    fn tailnet_section(s: &AppState) -> Option<Section> {
        targets_page(s, false, None, None).sections.into_iter().find(|x| x.id == SectionId::Tailnet)
    }

    #[test]
    fn the_tailscale_section_offers_add_machine_whenever_the_hub_can_add_one() {
        use hird_protocol::attach::{HubTailnetMachines, HubTailnetMachinesResult};
        let mut s = tailnet_state(serde_json::json!([]));
        assert!(tailnet_section(&s).is_none(), "an older hub and no tailnet target: no section");
        s.hub.tailnet_targets = true;
        let section = tailnet_section(&s).expect("shown with no rows");
        assert!(section.rows.is_empty());
        assert_eq!(section.note.as_deref(), Some(TAILNET_EMPTY));
        assert_eq!(section.actions[0].id, ActionId::AddMachine);
        assert_eq!(section.actions[0].reason.as_deref(), Some(TAILNET_LOOKING));
        s.tailnet.machines = Some(Ok(HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: None,
            tailnet: HubTailnetMachines { machines: Vec::new(), unavailable: Some("Tailscale is stopped.".into()) },
        }));
        let section = tailnet_section(&s).unwrap();
        assert_eq!(section.actions[0].reason.as_deref(), Some("Tailscale is stopped."), "says why");
        assert_eq!(section.note.as_deref(), Some("Tailscale is stopped."));
        s.tailnet.machines = Some(Ok(HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: HubTailnetMachines::default(),
        }));
        assert!(tailnet_section(&s).unwrap().actions[0].enabled);
    }

    #[test]
    fn tailnet_rows_show_warnings_and_remove_releases_the_machine_first() {
        let mut s = tailnet_state(serde_json::json!([{ "id": "t1", "name": "box",
            "transport": { "kind": "tailnet", "node": "nBox", "host": "box.tail0.ts.net" }, "enabled": true, "state": { "status": "connected" } }]));
        s.tailnet.warnings.insert(TargetId::new("t1"), vec![hird_protocol::TailnetNeed {
            kind: "linger".into(), message: "The service stops when you log out.".into(), command: Some("sudo loginctl enable-linger me".into()),
        }]);
        let row = &tailnet_section(&s).unwrap().rows[0];
        assert_eq!(row.warnings[0].tone, Tone::Warning);
        assert!(!row.actions.iter().any(|a| a.id == ActionId::Revoke), "no key of HIRD's there");
        s.ssh_records.insert(TargetId::new("t1"), crate::ssh_setup::SetupRecord::InstalledByHird {
            key: crate::ssh_setup::InstalledKey { line: "ssh-ed25519 AAAA hird:h:1".into(), comment: "hird:h:1".into() },
            date: "2026-12-18".into(),
        });
        let row = &tailnet_section(&s).unwrap().rows[0];
        assert!(row.actions.iter().any(|a| a.id == ActionId::Revoke), "the key kept by a switch is revoked from the tailnet row");
        assert_eq!(row.warnings[0].detail.as_deref(), Some("sudo loginctl enable-linger me"));
        let remove = row.actions.iter().find(|a| a.id == ActionId::Remove).unwrap().confirm.as_deref().unwrap();
        assert!(remove.actions.iter().any(|a| a.id == ActionId::RemoveOnly), "an older hub: hub/targets/remove");
        s.hub.tailnet_targets = true;
        let row = &tailnet_section(&s).unwrap().rows[0];
        let remove = row.actions.iter().find(|a| a.id == ActionId::Remove).unwrap().confirm.as_deref().unwrap();
        assert!(remove.body.contains("tells box to stop serving this hub") && remove.body.contains(REMOVE_KEEPS), "{}", remove.body);
        assert!(remove.actions.iter().any(|a| a.id == ActionId::RemoveTailnet && a.destructive));
        assert!(!remove.actions.iter().any(|a| a.id == ActionId::RemoveOnly));
    }

    #[test]
    fn remove_says_what_it_forgets_and_what_it_keeps() {
        let plain = remove_action("devbox", false, false).confirm.unwrap();
        assert!(plain.body.contains("forgets the connection to devbox and its cached threads") && plain.body.contains(REMOVE_KEEPS));
        let installed = remove_action("devbox", true, false).confirm.unwrap();
        assert!(installed.body.starts_with("HIRD installed a key on devbox.") && installed.body.contains(REMOVE_KEEPS));
    }

    #[test]
    fn use_tailscale_confirms_what_it_will_do_and_takes_the_update_column() {
        let action = use_tailscale_action("devbox");
        assert_eq!(action.id.row_slot(), ActionId::UpdateDaemon);
        let confirm = action.confirm.unwrap();
        for words in ["serve this hub over Tailscale on devbox", "removes the SSH key HIRD installed", "switches this target", "threads stay the same"] {
            assert!(confirm.body.contains(words), "{words}: {}", confirm.body);
        }
        assert_eq!(confirm.actions[0].id, ActionId::SwitchTailnet);
    }

    #[test]
    fn the_add_machine_flow_lists_machines_then_signs_in_without_any_secret_in_the_view() {
        use crate::tailnet_targets::{AddMachine, AddPhase, MachineKey};
        use hird_protocol::attach::{HubTailnetMachine, HubTailnetMachines, HubTailnetMachinesResult};
        let mut s = tailnet_state(serde_json::json!([]));
        s.hub.tailnet_targets = true;
        let input = TailnetFlowInput { method: SignInMethod::Password, credential_revealed: false, local_key_picker: false };
        assert!(tailnet_flow(&s, input).is_none());
        s.tailnet.add = Some(AddMachine::new());
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!((flow.step, flow.statuses[0].tone), (Step::Machines, Tone::Working));
        let spare = HubTailnetMachine { name: "spare".into(), host: "spare.tail0.ts.net".into(), os: "linux".into(), tailscale_ssh: true, node: "nSpare".into() };
        s.tailnet.machines = Some(Ok(HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: HubTailnetMachines { machines: vec![spare.clone()], unavailable: None },
        }));
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!(flow.choices[0].id, ActionId::ChooseMachine);
        assert_eq!(flow.choices[0].argument.as_deref(), Some("nSpare"));
        assert_eq!(flow.choices[0].label, "spare · Linux · spare.tail0.ts.net · Tailscale SSH");

        let add = s.tailnet.add.as_mut().unwrap();
        add.machine = Some(spare);
        add.name = "spare".into();
        add.key = Some(MachineKey { algorithm: "ssh-ed25519".into(), fingerprint: "SHA256:abc".into() });
        add.phase = AddPhase::ConfirmHost;
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!(flow.code.as_ref().unwrap().text, "SHA256:abc");
        assert_eq!(flow.summary.as_deref(), Some("spare · spare.tail0.ts.net"));

        s.tailnet.add.as_mut().unwrap().phase = AddPhase::SignIn { error: None };
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!(flow.fields[0].id, FieldId::Password);
        assert_eq!(flow.note.as_deref(), Some(MACHINE_SIGN_IN_NOTE));
        assert!(serde_json::to_value(&flow).unwrap()["fields"][0].get("value").is_none());

        s.tailnet.add.as_mut().unwrap().phase = AddPhase::Unreachable { message: "Connection refused.".into() };
        assert_eq!(tailnet_flow(&s, input).unwrap().note.as_deref(), Some(MACHINE_UNREACHABLE));
    }

    #[test]
    fn a_switch_that_could_not_revoke_shows_the_line_to_remove_by_hand() {
        use crate::tailnet_targets::{TailnetOp, TailnetOpKind, TailnetOutcome};
        let mut s = AppState::new();
        s.tailnet.op = Some(TailnetOp {
            op_id: hird_protocol::OpId::new("op-1"), kind: TailnetOpKind::Switch, target: TargetId::new("s1"), name: "box".into(),
            progress: Some("Removing HIRD's SSH key…".into()), outcome: None,
        });
        let input = TailnetFlowInput { method: SignInMethod::Password, credential_revealed: false, local_key_picker: false };
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!((flow.step, flow.statuses[0].text.as_str()), (Step::Progress, "Removing HIRD's SSH key…"));
        assert!(flow.actions.is_empty(), "nothing to cancel while the hub works");
        s.tailnet.op.as_mut().unwrap().outcome = Some(TailnetOutcome::Switched {
            needs: vec![hird_protocol::TailnetNeed { kind: "linger".into(), message: "m".into(), command: None }],
            key: Some(hird_protocol::attach::HubTailnetKey::RemoveByHand { line: "ssh-ed25519 AAAA hird:h:1".into(), reason: "read-only".into() }),
            connected: Some(true),
        });
        let flow = tailnet_flow(&s, input).unwrap();
        assert_eq!(flow.code.as_ref().unwrap().text, "ssh-ed25519 AAAA hird:h:1");
        assert_eq!(flow.code.as_ref().unwrap().action.as_ref().unwrap().id, ActionId::Copy);
        assert!(flow.statuses.iter().any(|x| x.text == "read-only" && x.tone == Tone::Warning));
        assert_eq!(flow.actions[0].id, ActionId::Done);
        assert!(!flow.statuses.iter().any(|x| x.text.contains("does not answer")));

        // Switched but not answering over Tailscale yet: said, as a warning.
        s.tailnet.op.as_mut().unwrap().outcome = Some(TailnetOutcome::Switched { needs: Vec::new(), key: None, connected: Some(false) });
        let flow = tailnet_flow(&s, input).unwrap();
        assert!(flow.statuses.iter().any(|x| x.text == "box does not answer over Tailscale yet." && x.tone == Tone::Warning));
    }

    #[test]
    fn operations_the_hubs_stop_cut_short_are_shown_until_dismissed() {
        use hird_protocol::attach::{HubTailnetMachines, HubTailnetMachinesResult};
        let mut s = AppState::default();
        let input = TailnetFlowInput { method: SignInMethod::Password, credential_revealed: false, local_key_picker: false };
        s.tailnet.machines = Some(Ok(HubTailnetMachinesResult {
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: HubTailnetMachines::default(),
            interrupted: vec![hird_protocol::attach::HubTailnetInterrupted {
                op_id: hird_protocol::OpId::new("op-9"),
                target: None,
                text: "box may serve this hub over Tailscale now".into(),
                at_ms: 1,
            }],
        }));
        let flow = tailnet_flow(&s, input).expect("shown");
        assert_eq!(flow.title, "Interrupted");
        assert_eq!(flow.statuses[0].text, "box may serve this hub over Tailscale now");
        assert_eq!(flow.actions[0].id, ActionId::DismissInterrupted);
    }

    #[test]
    fn aliases_are_action_arguments_and_the_picker_is_cancellable() {
        let flow = import_flow(&["devbox".into()]);
        assert_eq!(flow.choices[0].argument.as_deref(), Some("devbox"));
        assert_eq!(flow.actions[0].id, ActionId::Close);
    }
}

/// Settings → Targets › **Projects folder…** (cross-machine-projects): where HIRD clones a
/// project that is not on `machine` yet, and what Create project's Clone into starts from.
/// `folder` as typed (`~` allowed); Browse… opens that machine's folder picker; an empty folder
/// clears it.
pub fn projects_folder_dialog(machine: &str, folder: &str) -> crate::dialog_view::DialogView {
    use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, Value};
    let mut v = DialogView::new("projects-folder", "Projects folder", DialogWidth::Form);
    v.body.push(Block::fact("Machine", machine));
    let error = (!folder.trim().is_empty()).then(|| crate::folder_picker::folder_error(folder)).flatten();
    v.body.push(Block::Group {
        label: "Folder".into(),
        value: Value::Controls {
            controls: vec![
                Control::Field { name: "folder".into(), value: folder.into(), placeholder: "~/src".into(), lines: 1, width: None, error: error.map(str::to_owned) },
                Control::Button { name: "browse".into(), label: "Browse…".into() },
            ],
        },
        caption: Some(format!("A project an agent needs on {machine} is cloned into this folder, and Create project clones into it. Empty: none; agents' clones there then ask for one.")),
    });
    v.actions = vec![Action::primary("save", "Save").disabled(error), Action::cancel()];
    v
}
