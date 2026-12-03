//! Workflow transcript cards and their capability and writer checks.

use yaac_protocol::{Capability, Item, ItemBody, ItemId, WorkflowCard, WorkflowState};

use crate::{key::ThreadKey, state::AppState};

pub const STOP: &str = "Stop workflow";
pub const STOP_CONFIRM: &str = "Stop this workflow and its running agents?";
pub const STOP_CANCEL: &str = "Cancel";

pub fn card<'a>(state: &AppState, key: &ThreadKey, item: &'a Item) -> Option<&'a WorkflowCard> {
    let supports = state.transcripts.get(key).and_then(|t| t.effective.as_ref())
        .map(|effective| effective.capabilities.as_slice())
        .or_else(|| state.provider_of(key).map(|provider| provider.capabilities.as_slice()));
    if !supports.is_some_and(|caps| caps.contains(&Capability::WorkflowCards)) {
        return None;
    }
    match &item.body {
        ItemBody::ToolCall(tool) => tool.workflow.as_ref(),
        _ => None,
    }
}

pub fn can_stop(state: &AppState, key: &ThreadKey, id: &ItemId) -> bool {
    state.may_act(key)
        && state.target(&key.target).is_some_and(|target| target.connected())
        && state.transcripts.get(key).and_then(|t| t.item(id))
            .and_then(|item| card(state, key, item))
            .is_some_and(|card| card.can_stop && card.state == WorkflowState::Running)
}

pub fn label(state: &WorkflowState) -> &str {
    match state {
        WorkflowState::Running => "Running",
        WorkflowState::Done => "Done",
        WorkflowState::Failed => "Failed",
        WorkflowState::Stopped => "Stopped",
        _ => state.as_str(),
    }
}

pub fn agent_summary(state: &WorkflowState, duration_ms: Option<u64>) -> String {
    let status = label(state);
    match duration_ms {
        None => status.to_owned(),
        Some(ms) if ms < 1_000 => format!("{status} · {ms} ms"),
        Some(ms) if ms < 60_000 => format!("{status} · {:.1} s", ms as f64 / 1_000.0),
        Some(ms) => format!("{status} · {}m {}s", ms / 60_000, ms / 1_000 % 60),
    }
}
