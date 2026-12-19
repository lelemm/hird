//! **Move to Tailscale** from the window (docs/design/ssh-to-tailnet-wizard.md): the read-only
//! check (`hub/tailnet/plan`), the move (`hub/tailnet/migrate`), the run's notifications
//! (`hub/tailnet/migration`) and **Continue**, **Stop**, **Close**, and **Forget SSH route**.
//! The window keeps only the user's choices ([`crate::tailnet_wizard`]); the hub owns the run.
//!
//! The move carries its own operation id. A lost answer is shown as *not known* and never sent
//! again (invariant 10): the run, if it started, comes back from the hub
//! (`hub/tailnet/migration/get` on attach, and its notifications). The check and the run's
//! reads change nothing and may be asked again.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use hird_protocol::attach::{
    self, HubTailnetMigrateParams, HubTailnetMigration, HubTailnetMigrationGetResult, HubTailnetNodeSide, HubTailnetPlanParams,
    HubTailnetPlanResult, HubTailnetPlanState, TargetEntry,
};
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::TargetId;

use super::{Call, Client};
use crate::tailnet_wizard::{Page, RunCall, RunCallKind, Start, Wizard};

impl Client {
    /// Whether **Move to Tailscale** can be offered: the hub has `tailnetMigrate` and there is
    /// at least one SSH target.
    pub fn tailnet_migrate_offered(&self) -> bool {
        self.state.hub.tailnet_migrate && self.state.targets.iter().any(|t| matches!(t.entry.transport, attach::TargetTransport::Ssh(_)))
    }

    /// The run under way or the last one (on attach).
    pub(super) fn load_tailnet_run(&mut self) {
        if !self.state.hub.tailnet_migrate {
            self.state.tailnet.run = None;
            return;
        }
        self.request(attach::names::TAILNET_MIGRATION_GET, json!({}), Call::TailnetMigrationGet);
    }

    /// Ask for the check (read-only; nothing is written anywhere). One at a time.
    pub fn tailnet_plan(&mut self) -> bool {
        if !self.state.hub.tailnet_migrate || self.state.tailnet.plan.asking {
            return false;
        }
        let choices = self.state.tailnet.wizard.as_ref().map(Wizard::choices).unwrap_or_default();
        let params = serde_json::to_value(HubTailnetPlanParams { choices }).unwrap_or_default();
        self.state.tailnet.plan.asking = true;
        self.state.tailnet.plan.asked_at = Some(std::time::Instant::now());
        self.request(attach::names::TAILNET_PLAN, params, Call::TailnetPlan);
        true
    }

    /// The quiet check behind the card, when Settings → Targets opens: at most once an hour,
    /// only with an SSH target, never while the card is dismissed.
    pub fn tailnet_quiet_check(&mut self, dismissed: bool) {
        if dismissed || !self.tailnet_migrate_offered() || self.state.tailnet.wizard.is_some() {
            return;
        }
        let due = self.state.tailnet.plan.asked_at.is_none_or(|at| at.elapsed() >= crate::tailnet_wizard::QUIET_CHECK_EVERY);
        if due {
            self.tailnet_plan();
        }
    }

    /// Open the wizard: on the run when there is one, else on the check (`only`: those targets
    /// alone are ticked, from a row's **Use Tailscale…**).
    pub fn tailnet_wizard_open(&mut self, only: Option<BTreeSet<TargetId>>) -> bool {
        if !self.state.hub.tailnet_migrate {
            return false;
        }
        let on_run = self.state.tailnet.run.is_some() && only.is_none();
        let mut wizard = Wizard::new(only);
        if on_run {
            wizard.page = Page::Run;
            self.state.tailnet.wizard = Some(wizard);
            return true;
        }
        self.state.tailnet.wizard = Some(wizard);
        self.state.tailnet.plan.result = None;
        self.state.tailnet.plan.asking = false;
        self.tailnet_plan();
        true
    }

    /// Close the wizard. The run, if any, carries on in the hub.
    pub fn tailnet_wizard_close(&mut self) {
        self.state.tailnet.wizard = None;
        if self.state.tailnet.run_call.as_ref().is_some_and(|c| c.failed.is_some()) {
            self.state.tailnet.run_call = None;
        }
    }

    /// Tick or untick a row. A *Needs a fix* row is ticked only after *Move anyway?* (this
    /// opens the question); unticking it drops the answer.
    pub fn tailnet_wizard_tick(&mut self, id: &TargetId) {
        let t = &mut self.state.tailnet;
        let Some(w) = t.wizard.as_mut() else { return };
        let Some((machine, row)) = t.plan.row(id) else { return };
        let on = w.ticked(machine, row);
        match row.state {
            HubTailnetPlanState::Ready | HubTailnetPlanState::Through => {
                w.ticks.insert(id.clone(), !on);
            }
            HubTailnetPlanState::NeedsFix if crate::tailnet_wizard::anyway_allowed(row) => {
                if on {
                    w.anyway.remove(id);
                    w.ticks.remove(id);
                } else {
                    w.asking_anyway = Some(id.clone());
                }
            }
            HubTailnetPlanState::ChooseOne => {
                if on {
                    w.picked.remove(&machine.key);
                } else {
                    w.picked.insert(machine.key.clone(), id.clone());
                }
            }
            _ => {}
        }
    }

    /// The answer to *Move anyway?*.
    pub fn tailnet_wizard_anyway(&mut self, id: &TargetId, yes: bool) {
        let Some(w) = self.state.tailnet.wizard.as_mut() else { return };
        if w.asking_anyway.as_ref() != Some(id) {
            return;
        }
        w.asking_anyway = None;
        if yes {
            w.anyway.insert(id.clone());
            w.ticks.insert(id.clone(), true);
        }
    }

    /// Pick one target of a *Choose one* machine.
    pub fn tailnet_wizard_pick(&mut self, machine: &str, id: &TargetId) {
        if let Some(w) = self.state.tailnet.wizard.as_mut() {
            w.picked.insert(machine.to_owned(), id.clone());
        }
    }

    /// The node side of a PC: the check runs again with the choice.
    pub fn tailnet_wizard_side(&mut self, machine: &str, side: HubTailnetNodeSide) {
        let Some(w) = self.state.tailnet.wizard.as_mut() else { return };
        w.sides.insert(machine.to_owned(), side);
        self.tailnet_plan_again();
    }

    /// Check again with the wizard's current choices: at once, or when the check out now
    /// answers (its answer is then dropped, so rows and choices always agree).
    fn tailnet_plan_again(&mut self) {
        if self.state.tailnet.plan.asking {
            self.state.tailnet.plan.again = true;
        } else {
            self.tailnet_plan();
        }
    }

    /// **Check** on a *Not known* row: the read-only check, nothing sent again; the row then
    /// says whether the machine serves this hub.
    pub fn tailnet_wizard_check(&mut self, id: &TargetId) {
        let Some(w) = self.state.tailnet.wizard.as_mut() else { return };
        w.checked.insert(id.clone());
        self.tailnet_plan_again();
    }

    /// **Move ‹name›** after a check: a new check with that target alone ticked.
    pub fn tailnet_wizard_move_one(&mut self, id: &TargetId) {
        self.tailnet_wizard_again(false);
        if let Some(w) = self.state.tailnet.wizard.as_mut() {
            w.only = Some([id.clone()].into());
        }
    }

    /// **Select all ready** (`true`) or **Clear**.
    pub fn tailnet_wizard_all(&mut self, on: bool) {
        let t = &mut self.state.tailnet;
        let Some(w) = t.wizard.as_mut() else { return };
        let Some(plan) = t.plan.ok() else { return };
        for m in &plan.machines {
            for r in &m.rows {
                match r.state {
                    HubTailnetPlanState::Ready | HubTailnetPlanState::Through => {
                        w.ticks.insert(r.id.clone(), on);
                    }
                    HubTailnetPlanState::NeedsFix if !on => {
                        w.anyway.remove(&r.id);
                        w.ticks.remove(&r.id);
                    }
                    HubTailnetPlanState::ChooseOne if !on => {
                        w.picked.remove(&m.key);
                    }
                    _ => {}
                }
            }
        }
    }

    /// **Next** to Review (with at least one target), or **Back** to Choose.
    pub fn tailnet_wizard_page(&mut self, page: Page) -> bool {
        let t = &mut self.state.tailnet;
        let Some(w) = t.wizard.as_mut() else { return false };
        match page {
            Page::Review => {
                let Some(plan) = t.plan.ok() else { return false };
                if w.chosen(plan).is_empty() || t.run.as_ref().is_some_and(|r| !crate::tailnet_wizard::over(r)) {
                    return false;
                }
                w.start = None;
            }
            Page::Choose => {
                if matches!(w.start, Some(Start::Sending(_))) {
                    return false;
                }
                w.start = None;
            }
            Page::Run => {}
        }
        w.page = page;
        true
    }

    /// The Review page's options.
    pub fn tailnet_wizard_options(&mut self, remove_key: Option<bool>, wait_idle: Option<bool>) {
        if let Some(w) = self.state.tailnet.wizard.as_mut() {
            if let Some(k) = remove_key {
                w.remove_key = k;
            }
            if let Some(i) = wait_idle {
                w.wait_idle = i;
            }
        }
    }

    /// **Move ‹n› targets**: `hub/tailnet/migrate` with a fresh operation id. Not sent again
    /// when its answer is lost.
    pub fn tailnet_migrate(&mut self) -> bool {
        let op_id = self.op_id();
        let t = &mut self.state.tailnet;
        let Some(w) = t.wizard.as_mut() else { return false };
        if w.page != Page::Review || w.start.is_some() {
            return false;
        }
        let Some(plan) = t.plan.ok() else { return false };
        let targets = w.chosen(plan);
        if targets.is_empty() {
            return false;
        }
        let anyway = targets.iter().filter(|id| w.anyway.contains(*id)).cloned().collect();
        let params = HubTailnetMigrateParams {
            op_id: op_id.clone(),
            targets,
            remove_key: w.remove_key,
            wait_idle: w.wait_idle,
            choices: w.choices(),
            anyway,
        };
        w.start = Some(Start::Sending(op_id.clone()));
        w.waiting.clear();
        self.request(attach::names::TAILNET_MIGRATE, serde_json::to_value(params).unwrap_or_default(), Call::TailnetMigrate(op_id));
        true
    }

    /// **Continue** or **Stop here** (paused), **Stop after this one** (running), **Close**
    /// (over). One at a time; a failed one is shown, not sent again.
    pub fn tailnet_run(&mut self, kind: RunCallKind) -> bool {
        let Some(run) = &self.state.tailnet.run else { return false };
        if self.state.tailnet.run_call.as_ref().is_some_and(|c| c.failed.is_none()) {
            return false;
        }
        let method = match kind {
            RunCallKind::Continue => attach::names::TAILNET_MIGRATE_CONTINUE,
            RunCallKind::Stop => attach::names::TAILNET_MIGRATE_STOP,
            RunCallKind::Close => attach::names::TAILNET_MIGRATION_CLOSE,
        };
        let params = json!({ "opId": run.op_id });
        self.state.tailnet.run_call = Some(RunCall { kind, failed: None });
        self.request(method, params, Call::TailnetRun(kind));
        true
    }

    /// **Wait** on a *Not connected yet* row: its buttons go; the hub keeps trying.
    pub fn tailnet_wizard_wait(&mut self, id: &TargetId) {
        if let Some(w) = self.state.tailnet.wizard.as_mut() {
            w.waiting.insert(id.clone());
        }
    }

    /// **Check again** or **Move the rest** from the Done page: a new check, the run stays
    /// until a new one replaces it or it is closed. `rest`: only the targets the run did not
    /// start are ticked.
    pub fn tailnet_wizard_again(&mut self, rest: bool) {
        let only = rest.then(|| {
            self.state.tailnet.run.as_ref().map_or_else(BTreeSet::new, |r| {
                r.targets.iter().filter(|t| t.state == attach::HubTailnetMoveState::NotStarted).map(|t| t.id.clone()).collect()
            })
        });
        let mut wizard = Wizard::new(only);
        if let Some(old) = &self.state.tailnet.wizard {
            wizard.sides = old.sides.clone();
        }
        self.state.tailnet.wizard = Some(wizard);
        self.state.tailnet.plan.result = None;
        self.state.tailnet.plan.asking = false;
        self.state.tailnet.plan.again = false;
        self.tailnet_plan();
    }

    /// **Forget SSH route** on a moved target, confirmed by the user.
    pub fn tailnet_forget_ssh(&mut self, target: &TargetId) -> bool {
        if !self.state.hub.tailnet_migrate || !self.state.target(target).is_some_and(|t| t.entry.previous_ssh.is_some()) {
            return false;
        }
        self.state.tailnet.forget_failed = None;
        self.request(attach::names::TAILNET_FORGET_SSH, json!({ "id": target }), Call::TailnetForgetSsh(target.clone()));
        true
    }

    pub(super) fn on_tailnet_migration(&mut self, params: &Value) {
        let run = params.get("migration").cloned().and_then(|m| serde_json::from_value::<HubTailnetMigration>(m).ok());
        self.set_tailnet_run(run);
    }

    fn set_tailnet_run(&mut self, run: Option<HubTailnetMigration>) {
        let changed = self.state.tailnet.run.as_ref().map(|r| &r.op_id) != run.as_ref().map(|r| &r.op_id);
        // The answer the user waits for came as the run changed.
        if let Some(call) = &self.state.tailnet.run_call
            && call.failed.is_none()
        {
            let settled = match call.kind {
                RunCallKind::Close => run.is_none(),
                RunCallKind::Continue | RunCallKind::Stop => {
                    run.as_ref().is_none_or(|r| r.state != attach::HubTailnetRunState::Paused)
                }
            };
            if settled {
                self.state.tailnet.run_call = None;
            }
        }
        if changed && self.state.tailnet.run_call.as_ref().is_some_and(|c| c.failed.is_some()) {
            self.state.tailnet.run_call = None;
        }
        if let Some(w) = self.state.tailnet.wizard.as_mut()
            && let Some(r) = &run
        {
            let ours = match &w.start {
                Some(Start::Sending(op)) => *op == r.op_id,
                // The answer was lost: a new run that shows up may be this one.
                Some(Start::Failed { uncertain: true, .. }) => changed,
                _ => false,
            };
            if ours {
                w.start = None;
                w.page = Page::Run;
            }
        }
        if run.is_none()
            && let Some(w) = self.state.tailnet.wizard.as_ref()
            && w.page == Page::Run
            && w.start.is_none()
        {
            // Closed (here or in another window): the wizard goes with it.
            self.state.tailnet.wizard = None;
        }
        // What a moved machine still needs stays as warnings on its row, as after Use
        // Tailscale.
        if let Some(r) = &run {
            for t in r.targets.iter().filter(|t| t.state == attach::HubTailnetMoveState::Moved && !t.needs.is_empty()) {
                self.state.tailnet.warnings.insert(t.id.clone(), t.needs.clone());
            }
        }
        self.state.tailnet.run = run;
    }

    pub(super) fn on_wizard_result(&mut self, call: Call, result: Value) {
        match call {
            Call::TailnetPlan => {
                self.state.tailnet.plan.asking = false;
                if std::mem::take(&mut self.state.tailnet.plan.again) {
                    // Asked with choices that changed since: ask again, keep nothing of it.
                    self.tailnet_plan();
                    return;
                }
                let plan = serde_json::from_value::<HubTailnetPlanResult>(result).map_err(|_| "The hub's answer could not be read.".to_owned());
                self.state.tailnet.plan.result = Some(plan);
                // An answer to *Move anyway?* holds only while the row still needs that fix.
                let t = &mut self.state.tailnet;
                if let Some(w) = t.wizard.as_mut() {
                    let plan = &t.plan;
                    w.anyway.retain(|id| plan.row(id).is_some_and(|(_, r)| crate::tailnet_wizard::anyway_allowed(r)));
                    if w.asking_anyway.as_ref().is_some_and(|id| plan.row(id).is_none_or(|(_, r)| !crate::tailnet_wizard::anyway_allowed(r))) {
                        w.asking_anyway = None;
                    }
                    w.picked.retain(|_, id| plan.row(id).is_some_and(|(_, r)| r.state == HubTailnetPlanState::ChooseOne));
                }
            }
            Call::TailnetMigrate(op) => {
                let run = serde_json::from_value::<HubTailnetMigration>(result).ok();
                if let Some(w) = self.state.tailnet.wizard.as_mut()
                    && matches!(&w.start, Some(Start::Sending(o)) if *o == op)
                {
                    if run.is_some() {
                        w.start = None;
                        w.page = Page::Run;
                    } else {
                        w.start = Some(Start::Failed { message: "The hub's answer could not be read: whether the move started is not known.".into(), uncertain: true });
                    }
                }
                if run.is_some() {
                    self.set_tailnet_run(run);
                }
            }
            Call::TailnetRun(kind) => {
                if self.state.tailnet.run_call.as_ref().is_some_and(|c| c.kind == kind) {
                    self.state.tailnet.run_call = None;
                }
                if kind == RunCallKind::Close {
                    self.state.tailnet.wizard = None;
                    self.state.tailnet.run = None;
                }
            }
            Call::TailnetMigrationGet => {
                let got = serde_json::from_value::<HubTailnetMigrationGetResult>(result).unwrap_or_default();
                self.set_tailnet_run(got.migration);
            }
            Call::TailnetForgetSsh(target) => match serde_json::from_value::<TargetEntry>(result.get("target").cloned().unwrap_or(result)) {
                Ok(entry) => self.tailnet_entry(entry),
                Err(_) => self.state.tailnet.forget_failed = Some((target, "The hub's answer could not be read.".into())),
            },
            _ => {}
        }
    }

    pub(super) fn on_wizard_error(&mut self, call: Call, error: &ErrorObject) {
        let uncertain = error.code == ErrorCode::OutcomeUnknown;
        match call {
            Call::TailnetPlan => {
                self.state.tailnet.plan.asking = false;
                if std::mem::take(&mut self.state.tailnet.plan.again) {
                    self.tailnet_plan();
                    return;
                }
                // A lost check is asked again by the user (Check again); a stale list stays.
                if !uncertain || self.state.tailnet.plan.result.is_none() {
                    self.state.tailnet.plan.result = Some(Err(error.message.clone()));
                }
            }
            Call::TailnetMigrate(op) => {
                if let Some(w) = self.state.tailnet.wizard.as_mut()
                    && matches!(&w.start, Some(Start::Sending(o)) if *o == op)
                {
                    w.start = Some(Start::Failed { message: error.message.clone(), uncertain });
                }
            }
            Call::TailnetRun(kind) => {
                if let Some(c) = self.state.tailnet.run_call.as_mut().filter(|c| c.kind == kind) {
                    c.failed = Some((error.message.clone(), uncertain));
                }
            }
            Call::TailnetMigrationGet => {}
            Call::TailnetForgetSsh(target) => {
                let message = if uncertain {
                    "The connection to the hub was lost before it answered: whether the SSH route was forgotten is not known.".to_owned()
                } else {
                    error.message.clone()
                };
                self.state.tailnet.forget_failed = Some((target, message));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
