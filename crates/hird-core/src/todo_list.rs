//! The **Todo list** beside the composer: the thread's newest plan (a Codex plan, a Claude Code
//! `TodoWrite`, an Antigravity `update_steps`) while a step is open or its turn is running.
//!
//! Steps flow down columns of at most [`MAX_ROWS`]; beside the composer at most
//! [`VISIBLE_COLUMNS`] show at once and the rest scroll sideways. The composer narrows to make
//! room; when even one column would leave it under the column minimum, the list sits above it.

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

/// One column of steps: the step's mark and its text, cut with an ellipsis.
pub const STEP_WIDTH: f32 = 220.0;
/// A step's line.
pub const STEP_HEIGHT: f32 = 24.0;
/// The heading's line.
pub const HEADING_HEIGHT: f32 = 28.0;
/// The most steps in one column before the next column starts.
pub const MAX_ROWS: usize = 4;
/// Columns shown at once; more scroll sideways.
pub const VISIBLE_COLUMNS: usize = 2;
/// Between two columns of steps.
pub const COLUMN_GAP: f32 = crate::design::space::M;
/// Inside the card's border.
pub const PAD: f32 = crate::design::space::S;
/// Between the composer and the card beside it.
pub const BESIDE_GAP: f32 = crate::design::space::M;

/// Rows and columns for `steps` steps: one column up to [`MAX_ROWS`], then as many columns as
/// needed, the steps spread evenly down them.
pub fn grid(steps: usize) -> (usize, usize) {
    let cols = steps.div_ceil(MAX_ROWS).max(1);
    (steps.div_ceil(cols).max(1), cols)
}

/// The width of `columns` columns of steps, without the card's padding.
pub fn columns_width(columns: usize) -> f32 {
    let n = columns.max(1) as f32;
    n * STEP_WIDTH + (n - 1.0) * COLUMN_GAP
}

/// The card's width when `columns` columns show.
pub fn card_width(columns: usize) -> f32 {
    columns_width(columns) + 2.0 * PAD
}

/// Where the list goes beside a composer that spans `left..right` and may reach `limit`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beside {
    /// The composer's right edge, moved in when the card needs the room.
    pub composer_right: f32,
    /// Columns the card shows; the rest scroll sideways.
    pub columns: usize,
}

/// Fits the card beside the composer, narrowing the composer down to `min_width` and showing
/// two columns before one. `None`: the list goes above the composer.
pub fn beside(left: f32, right: f32, limit: f32, columns: usize, min_width: f32) -> Option<Beside> {
    (1..=columns.clamp(1, VISIBLE_COLUMNS)).rev().find_map(|shown| {
        let composer_right = right.min(limit - BESIDE_GAP - card_width(shown));
        (composer_right - left >= min_width).then_some(Beside { composer_right, columns: shown })
    })
}

/// Columns shown above the composer, in `width`.
pub fn columns_above(width: f32, columns: usize) -> usize {
    (1..=columns.clamp(1, VISIBLE_COLUMNS)).rev().find(|&n| card_width(n) <= width).unwrap_or(1)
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
    fn steps_spread_over_columns() {
        assert_eq!(grid(1), (1, 1));
        assert_eq!(grid(4), (4, 1));
        assert_eq!(grid(6), (3, 2));
        assert_eq!(grid(8), (4, 2));
        assert_eq!(grid(9), (3, 3));
        assert_eq!(grid(13), (4, 4));
    }

    #[test]
    fn the_composer_narrows_for_the_list_then_gives_way() {
        let two = card_width(2);
        let one = card_width(1);
        // Room to spare: the composer keeps its width.
        let b = beside(100.0, 900.0, 900.0 + BESIDE_GAP + two + 50.0, 3, 320.0).unwrap();
        assert_eq!(b, Beside { composer_right: 900.0, columns: 2 });
        // A full-width composer narrows to fit two columns.
        let b = beside(0.0, 1200.0, 1200.0, 2, 320.0).unwrap();
        assert_eq!(b, Beside { composer_right: 1200.0 - BESIDE_GAP - two, columns: 2 });
        // One step needs one column only.
        assert_eq!(beside(0.0, 1200.0, 1200.0, 1, 320.0).unwrap().columns, 1);
        // Too narrow for two: one column, scrolled.
        let w = 320.0 + BESIDE_GAP + one + 10.0;
        assert_eq!(beside(0.0, w, w, 3, 320.0).unwrap().columns, 1);
        // Too narrow for one: above the composer.
        assert_eq!(beside(0.0, 500.0, 500.0, 1, 320.0), None);
        assert_eq!(columns_above(two - 1.0, 3), 1);
        assert_eq!(columns_above(two, 3), 2);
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
