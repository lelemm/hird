//! **Orchestrate these agents** (docs/10-agent-mesh.md#orchestrating-existing-threads): the
//! brief a new orchestrator thread starts from, naming the threads the user selected in the
//! sidebar by their HIRD addresses. The user edits it before sending; it says nothing about
//! models or harnesses.

use std::fmt::Write as _;

use crate::key::ThreadKey;
use crate::state::AppState;

/// The composer's starting text for orchestrating `keys`, in the order shown.
pub fn template(state: &AppState, keys: &[ThreadKey]) -> String {
    let mut out = String::from(
        "Orchestrate the agents listed below. They are existing HIRD threads that are already \
working; coordinate them through your hird tools (`read_thread`, `send_message`, `wait`), addressing \
each by its exact address.\n\n\
Goal:\n\
<describe what the agents should achieve together>\n\n\
How to coordinate:\n\
- First read each thread (`read_thread`) to learn what it is doing and where it stands. Do not \
interrupt work in progress without a reason.\n\
- Give each agent a clear piece of work that does not overlap with the others', and introduce \
agents to each other when they need to agree on something directly.\n\
- Wait for their results, check them, and keep me informed of progress and blockers.\n\
- Your messages reach them as input from another agent, not as mine: ask me before anything \
destructive or hard to undo.\n\n\
Agents:\n",
    );
    for (i, key) in keys.iter().enumerate() {
        let address = key.address();
        let _ = write!(out, "{}. ", i + 1);
        match state.summary(key) {
            Some(s) => {
                let title = s.title.trim();
                let _ = write!(out, "\"{}\" — `{}`", if title.is_empty() { "Untitled" } else { title }, address.0);
                let _ = write!(out, " — on {}, in `{}`", state.target_name(&key.target), s.cwd);
                if let Some(branch) = s.worktree.as_ref().and_then(|w| w.branch.as_deref()) {
                    let _ = write!(out, " (branch {branch})");
                }
            }
            None => {
                let _ = write!(out, "`{}`", address.0);
            }
        }
        out.push('\n');
    }
    out
}
