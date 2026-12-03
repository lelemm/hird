//! Worker relationships as seen by the window. Absence in the hub's index is not proof
//! that a parent or its native session was deleted.

use std::collections::{BTreeMap, BTreeSet};

use yaac_protocol::{ThreadState, ThreadSummary};

use crate::{ThreadKey, state::AppState};

/// A worker's immediate parent in the current index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parent {
    Active,
    Archived,
    Unavailable,
}

/// A native subagent can outlast the indexed address of its parent.
pub fn is_worker(summary: &ThreadSummary) -> bool {
    summary.spawned_by.is_some() || summary.subagent.is_some()
}

/// The cached parent relationship used for display.
pub fn parent(state: &AppState, summary: &ThreadSummary) -> Option<Parent> {
    let Some(address) = summary.spawned_by.as_ref() else {
        return summary.subagent.is_some().then_some(Parent::Unavailable);
    };
    Some(
        match state.key_of(address).and_then(|key| state.summary(&key)) {
            Some(parent) if parent.archived => Parent::Archived,
            Some(_)
                if address
                    .target()
                    .and_then(|id| state.target(&id))
                    .is_some_and(|target| target.connected() && target.commands_current) =>
            {
                Parent::Active
            }
            _ => Parent::Unavailable,
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ancestry {
    Linked,
    Archived,
    Unavailable,
}

/// Reuse ancestry walks across an entire sidebar projection.
#[derive(Default)]
pub(crate) struct Ancestors(BTreeMap<ThreadKey, Ancestry>);

impl Ancestors {
    pub(crate) fn of(&mut self, state: &AppState, worker: &ThreadKey) -> Ancestry {
        let mut current = worker.clone();
        let mut path = Vec::new();
        let mut visited = BTreeSet::new();
        let mut ancestry = loop {
            if let Some(known) = self.0.get(&current) {
                break *known;
            }
            if !visited.insert(current.clone()) {
                break Ancestry::Unavailable;
            }
            let Some(summary) = state.summary(&current) else {
                break Ancestry::Unavailable;
            };
            let relation = parent(state, summary);
            if relation == Some(Parent::Archived) {
                break Ancestry::Archived;
            }
            let Some(next) = summary
                .spawned_by
                .as_ref()
                .and_then(|address| state.key_of(address))
            else {
                break if relation.is_some() {
                    Ancestry::Unavailable
                } else {
                    Ancestry::Linked
                };
            };
            path.push((current, relation == Some(Parent::Unavailable)));
            current = next;
        };
        self.0.insert(current, ancestry);
        for (key, unavailable) in path.into_iter().rev() {
            if unavailable && ancestry == Ancestry::Linked {
                ancestry = Ancestry::Unavailable;
            }
            self.0.insert(key, ancestry);
        }
        ancestry
    }
}

/// Work that must remain visible even when ancestry is archived or unavailable.
pub fn protected(
    state: &AppState,
    map: &crate::attention::AttentionMap,
    worker: &ThreadKey,
) -> bool {
    map.of(worker).is_some()
        || state.hints.get(worker).is_some_and(|hints| {
            hints.open_request().is_some() || hints.waiting() || hints.running_turn.is_some()
        })
        || state.summary(worker).is_some_and(|summary| {
            summary.turn_active == Some(true)
                || matches!(
                    summary.state,
                    ThreadState::Running | ThreadState::Waiting | ThreadState::NeedsAttention
                )
        })
}

/// Explain why the normal parent or root controls may be absent when reviewing a worker.
pub fn notice(state: &AppState, key: &ThreadKey) -> Option<&'static str> {
    let summary = state.summary(key)?;
    let ancestry = Ancestors::default().of(state, key);
    if ancestry == Ancestry::Archived {
        return Some(
            "This worker belongs to an archived thread. You can read its history or open its parent in Archived.",
        );
    }
    let parent_unavailable = ancestry == Ancestry::Unavailable;
    let root_unavailable = summary.root.as_ref().is_some_and(|root| {
        state.missing_budget_roots.contains(root) || state.key_of(root).is_none()
    });
    (parent_unavailable || root_unavailable).then_some(
        "This worker’s parent or orchestration root is unavailable. You can still read its history.",
    )
}
