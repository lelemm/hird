//! Harness maintenance on the user's click (P633, *Proposed*): sign in, update, and restart
//! the harness's daemon. `hirdd` runs the harness's own commands with arguments it builds;
//! it never installs a harness and never does any of this by itself (docs/04-providers.md,
//! docs/07-ui.md "Providers (per target)").

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{InstanceId, OpId, ThreadId};
use crate::macros::open_enum;

/// What an instance offers to maintain, with the facts its buttons show. Present only when the
/// matching capability is (`harnessSignIn`, `harnessUpdate`, `harnessDaemonRestart`); the UI
/// branches on the capabilities, never on the provider kind.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessMaintenance {
    /// A newer version the harness itself says is available (its own update check). Absent
    /// when it says none or cannot tell; **Update…** is then offered without a version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_available: Option<String>,
    /// The version of the harness's daemon that is running now, when a restart would move it
    /// to a newer installed one (`daemon_installed`). Absent: nothing to restart onto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_running: Option<String>,
    /// The daemon version a restart would run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_installed: Option<String>,
    /// For `notInstalled`: how the harness says to install it. HIRD never installs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    /// The version of the harness's command-line program, as the harness reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    /// The version of the daemon package the harness manages (what a daemon start runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_package: Option<String>,
    /// What **Update…** would change, one step per part, in the order they run (owner,
    /// 2026-12-12: the CLI and the daemon's package on one click). A part that is already
    /// current is left out; empty: nothing to update, no button.
    #[serde(default)]
    pub update_parts: Vec<MaintenanceStep>,
}

open_enum! {
    /// The part of a harness a maintenance step acts on.
    pub enum HarnessPart fallback Other {
        /// The harness's command-line program.
        Cli = "cli",
        /// The package its daemon runs.
        Daemon = "daemon",
    }
}

/// One recorded step of a maintenance action: one of the harness's own commands. An update may
/// have two (the CLI, then the daemon's package); a step that fails or is uncertain stops the
/// ones after it, which stay `notStarted`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStep {
    pub part: HarnessPart,
    /// The command line, as shown to the user ("codex update").
    pub command: String,
    /// The version now, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The version it would bring, when the harness says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// It may interrupt running work (a daemon package update): the confirmation lists the
    /// turns, as for a restart.
    #[serde(default)]
    pub interrupts_work: bool,
    /// In a result: how this step ended. Absent in a plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MaintenanceOutcomeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

open_enum! {
    /// One maintenance action, chosen by the user's click.
    pub enum MaintenanceAction fallback Other {
        /// The harness's own sign-in, run on the target.
        SignIn = "signIn",
        /// The harness's own updater.
        Update = "update",
        /// The harness's own daemon restart.
        RestartDaemon = "restartDaemon",
    }
}

/// `providerInstance/maintain`: run one maintenance action. Never sent by an agent, a schedule
/// or a timer — only from a client, on the user's click.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceMaintainParams {
    pub op_id: OpId,
    pub instance: InstanceId,
    pub action: MaintenanceAction,
    /// The user saw the confirmation (what would be interrupted) and accepted it. Without it,
    /// an update or a restart answers `needsConfirmation` and runs nothing. A confirmed request
    /// carries a new operation id.
    #[serde(default)]
    pub confirmed: bool,
}

open_enum! {
    /// How a maintenance request ended.
    pub enum MaintenanceOutcomeKind fallback Other {
        /// Nothing was run: the user must confirm first (`interrupts`, `command`).
        NeedsConfirmation = "needsConfirmation",
        /// The command ran and said it succeeded.
        Done = "done",
        /// The command ran and said it failed, or could not be started.
        Failed = "failed",
        /// It is not known whether the command did its work (it timed out or was cut off).
        /// Shown to the user; never re-sent (invariant 10).
        Uncertain = "uncertain",
        /// A sign-in is waiting for the user in a browser (`url`, `user_code`).
        SignInStarted = "signInStarted",
        /// A step that did not run because one before it failed or is uncertain.
        NotStarted = "notStarted",
    }
}

/// A turn a restart would interrupt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InterruptedTurn {
    pub thread_id: ThreadId,
    /// The thread's title, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The thread is known to be in use elsewhere (another program drives it); otherwise the
    /// turn is HIRD's own.
    #[serde(default)]
    pub elsewhere: bool,
}

/// The result of `providerInstance/maintain`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceMaintainResult {
    pub outcome: MaintenanceOutcomeKind,
    /// The command line that runs (or ran), as shown to the user ("codex update").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `needsConfirmation` for a restart, or an update with a step that `interruptsWork`: the
    /// turns it would interrupt, HIRD's own and those known to be in use elsewhere.
    #[serde(default)]
    pub interrupts: Vec<InterruptedTurn>,
    /// The steps, in order: in `needsConfirmation` what will run, in a result how each ended.
    /// The overall `outcome` is that of the last step that ran.
    #[serde(default)]
    pub steps: Vec<MaintenanceStep>,
    /// Why it failed, or why the outcome is uncertain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The last lines the command printed (no secrets: sign-in codes are not echoed back).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// `signInStarted`: the address to open in the client's browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `signInStarted`: a one-time code the user enters on that page (device sign-in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
    /// `signInStarted`: the harness waits for a code the page shows, pasted back with
    /// `providerInstance/signInCode`.
    #[serde(default)]
    pub accepts_code: bool,
}

/// `providerInstance/signInCode`: the code the sign-in page showed, for a sign-in that asked
/// for one (`acceptsCode`). Secret: never logged, never in a shared compression dictionary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceSignInCodeParams {
    pub op_id: OpId,
    pub instance: InstanceId,
    pub code: String,
}

/// `providerInstance/maintenance` (notification): a sign-in started by the user has ended.
/// The instance is probed again, so its descriptor says whether it is signed in now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceMaintenanceParams {
    pub instance: InstanceId,
    pub action: MaintenanceAction,
    pub outcome: MaintenanceOutcomeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
