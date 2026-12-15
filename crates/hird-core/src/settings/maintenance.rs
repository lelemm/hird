//! Harness maintenance on the Providers page (P633, *Proposed*): sign in, update, and restart
//! a harness's daemon, on the user's click only. The offers come from the instance's
//! capabilities, its `maintenance` facts and its status — never from its kind (invariant 4).
//! An update or a restart is confirmed first; a lost answer is shown as uncertain and never
//! sent again (invariant 10).

use hird_protocol::{
    Capability, HarnessPart, InstanceId, InterruptedTurn, MaintenanceAction, MaintenanceOutcomeKind, MaintenanceStep,
    ProviderDescriptor, ProviderStatus, TargetId,
};

use crate::dialog_view::{Action, Block, DialogView, DialogWidth};

/// The dialog's id.
pub const CONFIRM_DIALOG: &str = "providerMaintain";
/// "Sign in…".
pub const SIGN_IN: &str = "Sign in…";
/// "Restart".
pub const RESTART: &str = "Restart";
/// The confirmation's line when a restart interrupts nothing.
pub const NO_INTERRUPTS: &str = "No turn in HIRD would be interrupted.";
/// The update confirmation's line: the harness's own updater decides what it installs (P675).
pub const UPDATE_NOTE: &str = "The harness's own updater installs a newer version if it finds one.";
/// The update confirmation's line when no step interrupts running work (P674).
pub const NOTHING_INTERRUPTED: &str = "Nothing is interrupted.";
/// The confirmation's line about programs outside HIRD.
pub const OTHER_PROGRAMS: &str = "Other programs using this daemon lose their connection too.";
/// The sign-in code field's label and placeholder.
pub const CODE_LABEL: &str = "Code from the sign-in page";
pub const CODE_PLACEHOLDER: &str = "Paste the code";
/// The sign-in code's Send button.
pub const SEND_CODE: &str = "Send code";
/// "Open sign-in page".
pub const OPEN_PAGE: &str = "Open sign-in page";

/// The wire name of an action, for the frontends' action values.
pub fn action_key(action: &MaintenanceAction) -> &str {
    action.as_str()
}

/// An action from its wire name, as a frontend sends it back.
pub fn action_from_key(key: &str) -> Option<MaintenanceAction> {
    [MaintenanceAction::SignIn, MaintenanceAction::Update, MaintenanceAction::RestartDaemon]
        .into_iter()
        .find(|a| a.as_str() == key)
}

/// One button the instance offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaintenanceOffer {
    pub action: MaintenanceAction,
    /// The button: "Sign in…", "Update to 0.130.0…", "Update…", "Restart".
    pub label: String,
    /// The line the button stands on: "Harness sign-in", "CLI 0.172.0 → 0.175.0 · daemon 0.177.3 → 0.178.0",
    /// "daemon still on 0.128.0".
    pub line: String,
}

/// The offers of one instance. `busy`: a maintain request for it is in flight; `offline`: its
/// target is not connected. Either one: none.
pub fn offers(p: &ProviderDescriptor, busy: bool, offline: bool) -> Vec<MaintenanceOffer> {
    if busy || offline {
        return Vec::new();
    }
    let caps = &p.capabilities;
    let facts = p.maintenance.clone().unwrap_or_default();
    let mut out = Vec::new();
    if p.status == ProviderStatus::NeedsAuth && caps.contains(&Capability::HarnessSignIn) {
        out.push(MaintenanceOffer { action: MaintenanceAction::SignIn, label: SIGN_IN.to_owned(), line: "Harness sign-in".to_owned() });
    }
    // An update needs something to update: `update_parts` empty means every part is current.
    if caps.contains(&Capability::HarnessUpdate) && !facts.update_parts.is_empty() {
        out.push(MaintenanceOffer { action: MaintenanceAction::Update, label: update_label(&facts.update_parts), line: update_line(&facts) });
    }
    if caps.contains(&Capability::HarnessDaemonRestart)
        && let Some(running) = &facts.daemon_running
    {
        out.push(MaintenanceOffer {
            action: MaintenanceAction::RestartDaemon,
            label: RESTART.to_owned(),
            line: format!("daemon still on {running}"),
        });
    }
    out
}

/// A part's name at the start of a line: "CLI", "daemon".
fn part_name(part: &HarnessPart) -> String {
    match part {
        HarnessPart::Cli => "CLI".to_owned(),
        HarnessPart::Daemon => "daemon".to_owned(),
        HarnessPart::Other(o) => o.clone(),
    }
}

/// What one step changes: "CLI 0.172.0 → 0.175.0", "CLI 2.1.332 → newer if there is one".
pub fn step_change(step: &MaintenanceStep) -> String {
    let to = step.to.as_deref().unwrap_or("newer if there is one");
    match &step.from {
        Some(from) => format!("{} {from} → {to}", part_name(&step.part)),
        None => format!("{} → {to}", part_name(&step.part)),
    }
}

/// The Update button: "Update to ‹v›…" when every step brings the same known version.
fn update_label(steps: &[MaintenanceStep]) -> String {
    match steps.first().and_then(|s| s.to.as_ref()) {
        Some(v) if steps.iter().all(|s| s.to.as_ref() == Some(v)) => format!("Update to {v}…"),
        _ => "Update…".to_owned(),
    }
}

/// The Update row's line: each part that changes, then the parts already current.
fn update_line(facts: &hird_protocol::HarnessMaintenance) -> String {
    let mut parts: Vec<String> = facts.update_parts.iter().map(step_change).collect();
    for (part, version) in [(HarnessPart::Cli, &facts.cli_version), (HarnessPart::Daemon, &facts.daemon_package)] {
        if let Some(v) = version
            && !facts.update_parts.iter().any(|s| s.part == part)
        {
            parts.push(format!("{} {v} current", part_name(&part)));
        }
    }
    parts.join(" · ")
}

/// What the instance's `notInstalled` status says: how the harness says to install it.
pub fn install_hint(p: &ProviderDescriptor) -> Option<&str> {
    (p.status == ProviderStatus::NotInstalled)
        .then(|| p.maintenance.as_ref().and_then(|m| m.install_hint.as_deref()))
        .flatten()
        .filter(|h| !h.trim().is_empty())
}

/// What the user did last to one instance, shown under its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MaintenanceState {
    /// A request is in flight: no offer until it answers.
    Running(MaintenanceAction),
    /// The command ran and said it succeeded.
    Done { action: MaintenanceAction, output: Option<String> },
    /// It failed, or the target refused it; `output`: the last lines the command printed.
    Failed { action: MaintenanceAction, reason: String, output: Option<String> },
    /// Not known whether it ran; nothing was sent again.
    Uncertain { action: MaintenanceAction, reason: Option<String> },
    /// A sign-in waits for the user in a browser.
    SignIn(SignInWait),
    /// An action of several recorded steps (an update of the CLI, then the daemon's package,
    /// P674): how each one ended.
    Steps { action: MaintenanceAction, steps: Vec<MaintenanceStep> },
}

/// A sign-in waiting for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInWait {
    /// The page to open.
    pub url: Option<String>,
    /// A one-time code the user enters on that page.
    pub user_code: Option<String>,
    /// The harness waits for a code the page shows.
    pub accepts_code: bool,
    /// The code the page showed is on its way, or was taken.
    pub code: CodeState,
}

/// Where the pasted sign-in code stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CodeState {
    #[default]
    NotSent,
    Sending,
    Sent,
    Failed(String),
    /// Not known whether it arrived; not sent again.
    Uncertain,
}

fn verb(action: &MaintenanceAction) -> &'static str {
    match action {
        MaintenanceAction::SignIn => "Sign-in",
        MaintenanceAction::Update => "Update",
        MaintenanceAction::RestartDaemon => "Daemon restart",
        MaintenanceAction::Other(_) => "Maintenance",
    }
}

fn running(action: &MaintenanceAction) -> &'static str {
    match action {
        MaintenanceAction::SignIn => "Starting the sign-in…",
        MaintenanceAction::Update => "Updating…",
        MaintenanceAction::RestartDaemon => "Restarting the daemon…",
        MaintenanceAction::Other(_) => "Working…",
    }
}

/// The tone of an outcome line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeTone {
    Muted,
    Done,
    Warning,
    Failure,
}

impl OutcomeTone {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Muted => "muted",
            Self::Done => "success",
            Self::Warning => "warning",
            Self::Failure => "error",
        }
    }
}

/// The line under an instance's row for its last maintenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutcomeLine {
    pub text: String,
    /// The command's last lines, when it printed any.
    pub detail: Option<String>,
    pub tone: OutcomeTone,
    /// For a waiting sign-in.
    pub sign_in: Option<SignInWait>,
}

/// "CLI update", "Daemon update".
fn step_name(part: &HarnessPart) -> String {
    let name = part_name(part);
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{} update", chars.as_str())
}

/// One step's line under the row.
fn step_line(step: &MaintenanceStep) -> OutcomeLine {
    use MaintenanceOutcomeKind as O;
    let name = step_name(&step.part);
    let (text, detail, tone) = match step.outcome.as_ref() {
        Some(O::Done) => (format!("{name} done."), step.output.clone(), OutcomeTone::Done),
        Some(O::Failed) => (
            format!("{name} failed: {}", step.reason.as_deref().unwrap_or("the command did not succeed.")),
            step.output.clone(),
            OutcomeTone::Failure,
        ),
        Some(O::NotStarted) => (format!("{name} not started: the step before it did not finish."), None, OutcomeTone::Muted),
        _ => (format!("{name}: not known whether it ran — nothing was sent again."), step.reason.clone(), OutcomeTone::Warning),
    };
    OutcomeLine { text, detail, tone, sign_in: None }
}

impl MaintenanceState {
    /// The lines under the row: one, or one per step.
    pub fn lines(&self) -> Vec<OutcomeLine> {
        match self {
            Self::Steps { steps, .. } => steps.iter().map(step_line).collect(),
            other => vec![other.line()],
        }
    }

    pub fn line(&self) -> OutcomeLine {
        let plain = |text: String, detail: Option<String>, tone| OutcomeLine { text, detail, tone, sign_in: None };
        match self {
            Self::Running(a) => plain(running(a).to_owned(), None, OutcomeTone::Muted),
            Self::Steps { steps, .. } => steps.last().map_or_else(|| plain("Update done.".to_owned(), None, OutcomeTone::Done), step_line),
            Self::Done { action, output } => plain(format!("{} done.", verb(action)), output.clone(), OutcomeTone::Done),
            Self::Failed { action, reason, output } => plain(format!("{} failed: {reason}", verb(action)), output.clone(), OutcomeTone::Failure),
            Self::Uncertain { action, reason } => plain(
                format!("{}: not known whether it ran — nothing was sent again.", verb(action)),
                reason.clone(),
                OutcomeTone::Warning,
            ),
            Self::SignIn(w) => {
                let mut text = match (&w.url, &w.user_code) {
                    (_, Some(code)) => format!("Sign-in waiting: enter {code} on the sign-in page."),
                    (Some(_), None) => "Sign-in waiting: finish it on the sign-in page.".to_owned(),
                    (None, None) => "Sign-in waiting on the target.".to_owned(),
                };
                let tone = match &w.code {
                    CodeState::NotSent => OutcomeTone::Muted,
                    CodeState::Sending => {
                        text = "Sending the code…".to_owned();
                        OutcomeTone::Muted
                    }
                    CodeState::Sent => {
                        text = "Code sent; waiting for the harness.".to_owned();
                        OutcomeTone::Muted
                    }
                    CodeState::Failed(m) => {
                        text = format!("The code was not taken: {m}");
                        OutcomeTone::Failure
                    }
                    CodeState::Uncertain => {
                        text = "Not known whether the code arrived — it was not sent again.".to_owned();
                        OutcomeTone::Warning
                    }
                };
                OutcomeLine { text, detail: None, tone, sign_in: Some(w.clone()) }
            }
        }
    }

    pub fn running(&self) -> bool {
        matches!(self, Self::Running(_)) || matches!(self, Self::SignIn(w) if w.code == CodeState::Sending)
    }

    /// The code field is shown: the harness waits for one and none is on its way or taken.
    pub fn wants_code(&self) -> bool {
        matches!(self, Self::SignIn(w) if w.accepts_code && matches!(w.code, CodeState::NotSent | CodeState::Failed(_)))
    }
}

/// An update or a restart waiting for the user's confirmation. Never sent again on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaintenanceConfirm {
    pub target: TargetId,
    pub instance: InstanceId,
    pub action: MaintenanceAction,
    /// The command that will run, as the target said.
    pub command: Option<String>,
    /// For a restart, or an update with a step that interrupts work: the turns it interrupts.
    pub interrupts: Vec<InterruptedTurn>,
    /// For an update: the steps that will run, in order (P674).
    pub steps: Vec<MaintenanceStep>,
}

impl MaintenanceConfirm {
    pub fn restart(&self) -> bool {
        self.action == MaintenanceAction::RestartDaemon
    }

    pub fn title(&self) -> &'static str {
        if self.restart() { "Restart the daemon?" } else { "Update the harness?" }
    }

    pub fn confirm_label(&self) -> &'static str {
        if self.restart() { "Restart" } else { "Update" }
    }

    /// It stops running work: a restart, or an update with a step that `interruptsWork`.
    /// The confirmation lists the turns and its button is destructive.
    pub fn interrupts_work(&self) -> bool {
        self.restart() || self.steps.iter().any(|s| s.interrupts_work)
    }

    /// "1. CLI 0.172.0 → 0.175.0 · codex update".
    pub fn step_lines(&self) -> Vec<String> {
        self.steps.iter().enumerate().map(|(i, s)| format!("{}. {} · {}", i + 1, step_change(s), s.command)).collect()
    }

    /// One line per interrupted turn: its title (else its id), "· in use elsewhere".
    pub fn interrupt_lines(&self) -> Vec<String> {
        self.interrupts
            .iter()
            .map(|t| {
                let name = t.title.as_deref().filter(|s| !s.trim().is_empty()).map_or_else(|| t.thread_id.to_string(), str::to_owned);
                if t.elsewhere { format!("{name} · in use elsewhere") } else { name }
            })
            .collect()
    }

    /// The body as plain paragraphs, for a frontend that renders rows.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        // A restart is one command with nothing to change between versions: "Runs …".
        if !self.steps.is_empty() && !self.restart() {
            parts.push(format!("Steps:\n{}", self.step_lines().join("\n")));
        } else if let Some(c) = &self.command {
            parts.push(format!("Runs: {c}"));
        }
        if !self.restart() {
            parts.push(UPDATE_NOTE.to_owned());
        }
        if self.interrupts_work() {
            let lines = self.interrupt_lines();
            if lines.is_empty() {
                parts.push(NO_INTERRUPTS.to_owned());
            } else {
                parts.push(format!("Interrupts:\n{}", lines.join("\n")));
            }
            parts.push(OTHER_PROGRAMS.to_owned());
        } else {
            parts.push(NOTHING_INTERRUPTED.to_owned());
        }
        parts.join("\n\n")
    }

    pub fn dialog(&self, unavailable: Option<String>) -> DialogView {
        let mut dialog = DialogView::new(CONFIRM_DIALOG, self.title(), DialogWidth::Confirm);
        // A restart is one command with nothing to change between versions: "Runs …".
        if !self.steps.is_empty() && !self.restart() {
            dialog.body.push(Block::fact("Steps", self.step_lines().join("\n")));
        } else if let Some(c) = &self.command {
            dialog.body.push(Block::fact("Runs", c.clone()));
        }
        if !self.restart() {
            dialog.body.push(Block::prose(UPDATE_NOTE));
        }
        if self.interrupts_work() {
            let lines = self.interrupt_lines();
            if lines.is_empty() {
                dialog.body.push(Block::prose(NO_INTERRUPTS));
            } else {
                dialog.body.push(Block::fact("Interrupts", lines.join("\n")));
            }
            dialog.body.push(Block::warning(OTHER_PROGRAMS));
        } else {
            dialog.body.push(Block::prose(NOTHING_INTERRUPTED));
        }
        let confirm = if self.interrupts_work() {
            Action::danger("confirm", self.confirm_label())
        } else {
            Action::primary("confirm", self.confirm_label())
        };
        dialog.actions.push(confirm.explicit(true).disabled(unavailable));
        dialog.actions.push(Action::cancel());
        dialog
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{HarnessMaintenance, ThreadId};

    fn provider(kind: &str, status: ProviderStatus, caps: &[Capability], m: Option<HarnessMaintenance>) -> ProviderDescriptor {
        let mut p: ProviderDescriptor = serde_json::from_value(serde_json::json!({
            "instance": "i", "kind": kind, "displayName": "X", "status": "ready", "backend": "daemon",
            "capabilities": [], "store": { "key": null }, "revision": 1,
        }))
        .unwrap_or_else(|e| panic!("descriptor: {e}"));
        p.status = status;
        p.capabilities = caps.to_vec();
        p.maintenance = m;
        p
    }

    fn labels(o: &[MaintenanceOffer]) -> Vec<(String, String)> {
        o.iter().map(|o| (o.label.clone(), o.line.clone())).collect()
    }

    fn step(part: HarnessPart, from: Option<&str>, to: Option<&str>, interrupts_work: bool) -> MaintenanceStep {
        MaintenanceStep {
            part,
            command: if interrupts_work { "x daemon update".into() } else { "x update".into() },
            from: from.map(Into::into),
            to: to.map(Into::into),
            interrupts_work,
            outcome: None,
            reason: None,
            output: None,
        }
    }

    fn cli(to: &str) -> MaintenanceStep {
        step(HarnessPart::Cli, Some("0.172.0"), Some(to), false)
    }

    fn daemon(to: &str) -> MaintenanceStep {
        step(HarnessPart::Daemon, Some("0.177.3"), Some(to), true)
    }

    #[test]
    fn offers_come_from_capabilities_not_kind() {
        let all = [Capability::HarnessSignIn, Capability::HarnessUpdate, Capability::HarnessDaemonRestart];
        let m = HarnessMaintenance {
            daemon_running: Some("1.0".into()),
            daemon_installed: Some("2.0".into()),
            update_parts: vec![cli("2.0")],
            ..Default::default()
        };
        // Different kinds with the same capabilities offer the same things.
        for kind in ["codex", "claude", "anything"] {
            let p = provider(kind, ProviderStatus::NeedsAuth, &all, Some(m.clone()));
            assert_eq!(labels(&offers(&p, false, false)), vec![
                ("Sign in…".into(), "Harness sign-in".into()),
                ("Update to 2.0…".into(), "CLI 0.172.0 → 2.0".into()),
                ("Restart".into(), "daemon still on 1.0".into()),
            ]);
        }
        // No capability: nothing, whatever the facts say.
        assert!(offers(&provider("codex", ProviderStatus::NeedsAuth, &[], Some(m.clone())), false, false).is_empty());
        // Ready: no sign-in. Nothing to update: no Update. No running daemon: no restart.
        assert!(offers(&provider("codex", ProviderStatus::Ready, &all, None), false, false).is_empty());
        // In flight or offline: none.
        let p = provider("codex", ProviderStatus::NeedsAuth, &all, Some(m));
        assert!(offers(&p, true, false).is_empty());
        assert!(offers(&p, false, true).is_empty());
    }

    #[test]
    fn the_update_offer_says_what_each_part_becomes() {
        let caps = [Capability::HarnessUpdate];
        let update = |m: HarnessMaintenance| labels(&offers(&provider("k", ProviderStatus::Ready, &caps, Some(m)), false, false));
        // Empty: every part is current, no button.
        let current = HarnessMaintenance { cli_version: Some("0.175.0".into()), daemon_package: Some("0.178.0".into()), ..Default::default() };
        assert!(update(current.clone()).is_empty());
        // One part: the other is shown as current.
        assert_eq!(update(HarnessMaintenance { update_parts: vec![daemon("0.178.0")], ..current.clone() }),
            vec![("Update to 0.178.0…".into(), "daemon 0.177.3 → 0.178.0 · CLI 0.175.0 current".into())]);
        // Two parts with different versions: no single version on the button.
        assert_eq!(update(HarnessMaintenance { update_parts: vec![cli("0.175.0"), daemon("0.178.0")], ..current }),
            vec![("Update…".into(), "CLI 0.172.0 → 0.175.0 · daemon 0.177.3 → 0.178.0".into())]);
        // Two parts to the same version; one with no known target.
        assert_eq!(update(HarnessMaintenance { update_parts: vec![cli("1.0"), daemon("1.0")], ..Default::default() })[0].0, "Update to 1.0…");
        let unknown = step(HarnessPart::Cli, Some("2.1.332"), None, false);
        assert_eq!(update(HarnessMaintenance { update_parts: vec![unknown], ..Default::default() }),
            vec![("Update…".into(), "CLI 2.1.332 → newer if there is one".into())]);
    }

    #[test]
    fn install_hint_only_when_not_installed() {
        let m = HarnessMaintenance { install_hint: Some("npm i -g x".into()), ..Default::default() };
        assert_eq!(install_hint(&provider("k", ProviderStatus::NotInstalled, &[], Some(m.clone()))), Some("npm i -g x"));
        assert_eq!(install_hint(&provider("k", ProviderStatus::Ready, &[], Some(m))), None);
    }

    #[test]
    fn confirmation_lists_interrupts() {
        let mut c = MaintenanceConfirm {
            target: TargetId::new("t"),
            instance: InstanceId::new("i"),
            action: MaintenanceAction::RestartDaemon,
            command: Some("x daemon restart".into()),
            interrupts: Vec::new(),
            steps: Vec::new(),
        };
        assert!(c.text().contains(NO_INTERRUPTS));
        assert!(!c.text().contains(UPDATE_NOTE));
        assert!(c.text().contains(OTHER_PROGRAMS));
        c.interrupts = vec![
            InterruptedTurn { thread_id: ThreadId::new("th1"), title: Some("Fix tests".into()), elsewhere: false },
            InterruptedTurn { thread_id: ThreadId::new("th2"), title: None, elsewhere: true },
        ];
        assert_eq!(c.interrupt_lines(), vec!["Fix tests".to_owned(), "th2 · in use elsewhere".to_owned()]);
        let d = c.dialog(None);
        assert_eq!(d.actions[0].label, "Restart");
        assert_eq!(d.actions[0].kind, crate::dialog_view::ActionKind::Danger);
    }

    #[test]
    fn an_update_lists_its_steps_and_interrupts_only_when_a_step_does() {
        let mut c = MaintenanceConfirm {
            target: TargetId::new("t"),
            instance: InstanceId::new("i"),
            action: MaintenanceAction::Update,
            command: None,
            interrupts: vec![InterruptedTurn { thread_id: ThreadId::new("th1"), title: Some("Fix tests".into()), elsewhere: true }],
            steps: vec![cli("0.175.0")],
        };
        let text = c.text();
        assert!(text.contains("1. CLI 0.172.0 → 0.175.0 · x update"), "{text}");
        assert!(text.contains(UPDATE_NOTE) && text.contains(NOTHING_INTERRUPTED), "{text}");
        assert!(!text.contains("Fix tests") && !text.contains(OTHER_PROGRAMS), "{text}");
        assert_eq!(c.dialog(None).actions[0].kind, crate::dialog_view::ActionKind::Primary);
        c.steps.push(daemon("0.178.0"));
        let text = c.text();
        assert!(text.contains("2. daemon 0.177.3 → 0.178.0 · x daemon update"), "{text}");
        assert!(text.contains("Fix tests · in use elsewhere") && text.contains(OTHER_PROGRAMS), "{text}");
        assert!(!text.contains(NOTHING_INTERRUPTED), "{text}");
        assert_eq!(c.dialog(None).actions[0].kind, crate::dialog_view::ActionKind::Danger);
        c.interrupts.clear();
        assert!(c.text().contains(NO_INTERRUPTS));
    }

    #[test]
    fn each_step_has_its_line() {
        let with = |mut s: MaintenanceStep, o: MaintenanceOutcomeKind, reason: Option<&str>| {
            s.outcome = Some(o);
            s.reason = reason.map(Into::into);
            s.output = Some("last lines".into());
            s
        };
        let state = MaintenanceState::Steps { action: MaintenanceAction::Update, steps: vec![
            with(cli("1"), MaintenanceOutcomeKind::Done, None),
            with(daemon("1"), MaintenanceOutcomeKind::Failed, Some("exit 1")),
        ] };
        let lines: Vec<_> = state.lines().into_iter().map(|l| (l.text, l.detail)).collect();
        assert_eq!(lines, [
            ("CLI update done.".to_owned(), Some("last lines".to_owned())),
            ("Daemon update failed: exit 1".to_owned(), Some("last lines".to_owned())),
        ]);
        let state = MaintenanceState::Steps { action: MaintenanceAction::Update, steps: vec![
            with(cli("1"), MaintenanceOutcomeKind::Uncertain, Some("timed out")),
            with(daemon("1"), MaintenanceOutcomeKind::NotStarted, None),
        ] };
        let lines: Vec<_> = state.lines().into_iter().map(|l| l.text).collect();
        assert_eq!(lines, [
            "CLI update: not known whether it ran — nothing was sent again.",
            "Daemon update not started: the step before it did not finish.",
        ]);
        // One step keeps the single wording.
        assert_eq!(MaintenanceState::Done { action: MaintenanceAction::Update, output: None }.lines()[0].text, "Update done.");
    }
}
