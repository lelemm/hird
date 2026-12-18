//! Tailnet targets from the window (docs/decisions/tailnet-transport.md, docs/07-ui.md
//! Settings → Targets): **Use Tailscale** on a connected SSH target, **Add machine…**, and
//! **Remove** of a tailnet target. The hub runs every step (`hub/tailnet/*`); the window keeps
//! only what it shows: the machines the hub listed, the operation under way or just finished,
//! the Add machine flow, and what each switched or added machine still needs (in memory).
//!
//! Every state-changing call carries its own operation id. An uncertain outcome (the link
//! dropped before the answer) is shown, never sent again (invariant 10).

use std::collections::BTreeMap;

use hird_protocol::attach::{HubTailnetKey, HubTailnetMachine, HubTailnetMachinesResult};
use hird_protocol::{OpId, TailnetNeed, TailnetReleaseResult, TargetId};

/// What the window knows about tailnet targets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailnetTargets {
    /// `hub/tailnet/machines`, once answered: the hub's own node and the machines of its login
    /// that no target uses yet, or why the hub could not say.
    pub machines: Option<Result<HubTailnetMachinesResult, String>>,
    /// What each switched or added machine still needs, by target (warnings on its row).
    pub warnings: BTreeMap<TargetId, Vec<TailnetNeed>>,
    /// The **Use Tailscale** or **Remove** under way, or the last one's outcome until closed.
    pub op: Option<TailnetOp>,
    /// The **Add machine…** flow, while open.
    pub add: Option<AddMachine>,
    /// **Move to Tailscale**: the hub's last check (`hub/tailnet/plan`).
    pub plan: crate::tailnet_wizard::Plan,
    /// The wizard, while open (desktop).
    pub wizard: Option<crate::tailnet_wizard::Wizard>,
    /// The hub's run of **Move to Tailscale**, under way or the last one until closed
    /// (`hub/tailnet/migration`).
    pub run: Option<hird_protocol::attach::HubTailnetMigration>,
    /// **Continue**, **Stop** or **Close** on the run, while out or when it failed.
    pub run_call: Option<crate::tailnet_wizard::RunCall>,
    /// **Forget SSH route** that failed: the target and why.
    pub forget_failed: Option<(TargetId, String)>,
}

impl TailnetTargets {
    /// The hub said which machine it is on the tailnet: **Use Tailscale** and **Add machine…**
    /// can be offered.
    pub fn hub_known(&self) -> bool {
        matches!(&self.machines, Some(Ok(r)) if r.hub.is_some())
    }

    /// Why **Use Tailscale** and **Add machine…** are not offered, once the hub has answered.
    pub fn unavailable(&self) -> Option<String> {
        match &self.machines {
            None => None,
            Some(Err(e)) => Some(format!("The hub could not list the machines of its tailnet: {e}")),
            Some(Ok(r)) if r.hub.is_none() => Some(match &r.tailnet.unavailable {
                Some(why) => why.clone(),
                None => "Tailscale did not say which machine this hub runs on.".to_owned(),
            }),
            Some(Ok(_)) => None,
        }
    }

    /// The machines that can be added, as the hub listed them.
    pub fn listed(&self) -> &[HubTailnetMachine] {
        match &self.machines {
            Some(Ok(r)) => &r.tailnet.machines,
            _ => &[],
        }
    }

    /// Tailnet operations the hub's stop cut short, as it listed them (until dismissed).
    pub fn interrupted(&self) -> &[hird_protocol::attach::HubTailnetInterrupted] {
        match &self.machines {
            Some(Ok(r)) => &r.interrupted,
            _ => &[],
        }
    }

    /// A switch, remove or add is waiting for the hub.
    pub fn busy(&self) -> bool {
        self.op.as_ref().is_some_and(TailnetOp::running) || self.add.as_ref().is_some_and(AddMachine::working)
    }
}

/// Which operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailnetOpKind {
    /// **Use Tailscale** (`hub/tailnet/switch`).
    Switch,
    /// **Remove** of a tailnet target (`hub/tailnet/remove`).
    Remove,
    /// **Back to SSH** of a moved target (`hub/tailnet/revert`).
    Revert,
}

/// A **Use Tailscale** or **Remove** and what came of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetOp {
    pub op_id: OpId,
    pub kind: TailnetOpKind,
    pub target: TargetId,
    /// The target's name when it started.
    pub name: String,
    /// The current step's text (`hub/tailnet/progress`).
    pub progress: Option<String>,
    /// `None` while the hub works.
    pub outcome: Option<TailnetOutcome>,
}

impl TailnetOp {
    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }
}

/// How a **Use Tailscale** or **Remove** ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailnetOutcome {
    /// The target now uses its `tailnet` transport. `connected`: it answered over Tailscale
    /// before the hub replied (`Some(false)`: not yet; absent from older hubs).
    Switched { needs: Vec<TailnetNeed>, key: Option<HubTailnetKey>, connected: Option<bool> },
    /// The machine's `hirdd` is not listening yet: nothing changed, `needs` says why.
    NotSwitched { needs: Vec<TailnetNeed> },
    /// The target is gone; `note` is what the hub could not do.
    Removed { note: Option<String>, released: Option<TailnetReleaseResult> },
    /// Back on its SSH route (`setup_needed`: HIRD's key was removed, so SSH **Set up…** signs
    /// in once); `note` is what the hub could not do.
    Reverted { note: Option<String>, setup_needed: bool },
    /// The hub refused or failed; nothing changed, or (`uncertain`) it is not known.
    Failed { message: String, uncertain: bool },
}

/// The host key `hub/ssh/reach` read, for the user to confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineKey {
    pub algorithm: String,
    pub fingerprint: String,
}

/// Where the **Add machine…** flow is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddPhase {
    /// Choose one of the listed machines.
    Choose,
    /// Its name and the user to sign in as.
    Form,
    /// `hub/ssh/reach` is reading the host key.
    Reaching,
    /// The user checks the fingerprint.
    ConfirmHost,
    /// `hub/tailnet/add` is running (`credential`: with a password or key file).
    Adding { op: OpId, credential: bool },
    /// The machine needs a password or key file (`error`: the last attempt's).
    SignIn { error: Option<String> },
    /// Added: the target and what the machine still needs.
    Added { target: TargetId, needs: Vec<TailnetNeed> },
    /// HIRD cannot reach an SSH server on it.
    Unreachable { message: String },
    /// Something failed; `credential`: the attempt used one (Try again signs in again).
    Failed { message: String, credential: bool, uncertain: bool },
}

/// The **Add machine…** flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddMachine {
    /// The chosen machine.
    pub machine: Option<HubTailnetMachine>,
    /// The new target's name.
    pub name: String,
    /// The user to sign in as (`None`: the `ssh` default).
    pub user: Option<String>,
    /// The host key the user is asked to confirm, or confirmed.
    pub key: Option<MachineKey>,
    pub phase: AddPhase,
    /// The current step's text while adding (`hub/tailnet/progress`).
    pub progress: Option<String>,
}

impl AddMachine {
    pub fn new() -> Self {
        Self { machine: None, name: String::new(), user: None, key: None, phase: AddPhase::Choose, progress: None }
    }

    /// Waiting for the hub: the flow may not be closed or replaced.
    pub fn working(&self) -> bool {
        matches!(self.phase, AddPhase::Reaching | AddPhase::Adding { .. })
    }
}

impl Default for AddMachine {
    fn default() -> Self {
        Self::new()
    }
}
