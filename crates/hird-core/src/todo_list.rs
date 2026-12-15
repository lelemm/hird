//! The **Todo list** above the composer: the thread's newest plan (a Codex plan, a Claude Code
//! `TodoWrite`, an Antigravity `update_steps`) while a step is open or its turn is running.

use hird_protocol::{ItemBody, PlanStep, PlanStepState};

use crate::transcript::Transcript;

/// The list as the composers draw it.
#[derive(Debug, PartialEq, Eq)]
pub struct TodoList<'a> {
    /// The steps, in the agent's order.
    pub steps: &'a [PlanStep],
    /// How many are completed.
    pub done: usize,
}

impl TodoList<'_> {
    /// The disclosure heading: "Todo list · 2 of 5 done".
    pub fn heading(&self) -> String {
        format!("Todo list · {} of {} done", self.done, self.steps.len())
    }
}

/// The newest loaded plan with steps, unless every step is done and its turn has ended.
pub fn latest(t: &Transcript) -> Option<TodoList<'_>> {
    let (item, plan) = t.items().iter().rev().find_map(|item| match &item.body {
        ItemBody::Plan(plan) if !plan.steps.is_empty() => Some((item, plan)),
        _ => None,
    })?;
    let done = plan.steps.iter().filter(|s| s.state == PlanStepState::Completed).count();
    let running = t.active_turn.as_ref() == Some(&item.turn_id);
    (done < plan.steps.len() || running).then_some(TodoList { steps: &plan.steps, done })
}

/// A step's mark: `done`, `active` or `pending`.
pub fn mark(step: &PlanStep) -> &'static str {
    match step.state {
        PlanStepState::Completed => "done",
        PlanStepState::InProgress => "active",
        _ => "pending",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{Item, ItemStatus, PlanItem};

    fn plan(id: &str, turn: &str, states: &[PlanStepState]) -> Item {
        let steps = states.iter().enumerate().map(|(n, s)| PlanStep { text: format!("step {n}"), state: s.clone() }).collect();
        Item {
            id: id.into(), turn_id: turn.into(), status: ItemStatus::Completed,
            body: ItemBody::Plan(PlanItem { steps, explanation: None }),
            started_at: None, completed_at: None,
        }
    }

    #[test]
    fn shows_the_newest_plan_while_a_step_is_open() {
        use PlanStepState::*;
        let mut t = Transcript::new();
        t.replace_all(vec![plan("a", "t1", &[Pending]), plan("b", "t2", &[Completed, InProgress, Pending])], 1);
        let list = latest(&t).expect("open steps");
        assert_eq!(list.steps.len(), 3);
        assert_eq!(list.heading(), "Todo list · 1 of 3 done");
        assert_eq!(list.steps.iter().map(mark).collect::<Vec<_>>(), ["done", "active", "pending"]);
    }

    #[test]
    fn a_finished_plan_stays_only_while_its_turn_runs() {
        use PlanStepState::*;
        let mut t = Transcript::new();
        t.replace_all(vec![plan("a", "t1", &[Completed, Completed])], 1);
        assert!(latest(&t).is_none());
        t.active_turn = Some("t1".into());
        assert_eq!(latest(&t).map(|l| l.done), Some(2));
    }
}
