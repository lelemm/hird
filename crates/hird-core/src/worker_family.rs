//! Worker relationships as seen by the window. Absence in the hub's index is not proof
//! that a parent or its native session was deleted.

use std::collections::{HashMap, HashSet};

use hird_protocol::{Address, ThreadState, ThreadSummary};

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

/// Whether the user kept this worker in the ordinary thread list.
pub fn kept(state: &AppState, key: &ThreadKey) -> bool {
    !state.view.is_empty() && state.view.get(key).is_some_and(|view| view.kept_as_thread)
}

/// A worker whose original parent is currently unavailable, regardless of Keep.
pub fn is_orphan(state: &AppState, key: &ThreadKey) -> bool {
    state.summary(key).is_some_and(|summary| parent(state, summary) == Some(Parent::Unavailable))
}

/// The cached parent relationship used for display.
pub fn parent(state: &AppState, summary: &ThreadSummary) -> Option<Parent> {
    match &summary.spawned_by {
        Some(address) => Some(indexed_parent(state, address).0),
        None => summary.subagent.is_some().then_some(Parent::Unavailable),
    }
}

fn indexed_parent<'a>(
    state: &'a AppState,
    address: &Address,
) -> (Parent, Option<&'a ThreadSummary>) {
    let Some(key) = ThreadKey::from_address(address) else {
        return (Parent::Unavailable, None);
    };
    let Some(summary) = state.summary(&key) else {
        return (Parent::Unavailable, None);
    };
    let relation = if summary.archived {
        Parent::Archived
    } else if state
        .target(&key.target)
        .is_some_and(|t| t.connected() && t.commands_current)
    {
        Parent::Active
    } else {
        Parent::Unavailable
    };
    (relation, Some(summary))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ancestry {
    Linked,
    Archived,
    Unavailable,
}

impl Ancestry {
    fn through(self, parent: Parent) -> Self {
        match (self, parent) {
            (Self::Archived, _) | (_, Parent::Archived) => Self::Archived,
            (Self::Unavailable, _) | (_, Parent::Unavailable) => Self::Unavailable,
            (Self::Linked, Parent::Active) => Self::Linked,
        }
    }
}

/// Resolve each distinct parent address once per sidebar projection. Linked workers
/// in a large sibling set share a cache hit and never start their own ancestry walk.
#[derive(Default)]
pub(crate) struct Ancestors<'a> {
    map: HashMap<&'a Address, (Parent, Ancestry)>,
    last: Option<(&'a Address, (Parent, Ancestry))>,
}

impl<'a> Ancestors<'a> {
    pub(crate) fn of(
        &mut self,
        state: &'a AppState,
        worker: &'a ThreadSummary,
    ) -> (Option<Parent>, Ancestry) {
        let Some(orig) = worker.spawned_by.as_ref() else {
            return if worker.subagent.is_some() {
                (Some(Parent::Unavailable), Ancestry::Unavailable)
            } else {
                (None, Ancestry::Linked)
            };
        };
        if let Some((last_addr, (parent, ancestry))) = self.last
            && last_addr == orig
        {
            return (Some(parent), ancestry);
        }
        if let Some(&(parent, ancestry)) = self.map.get(orig) {
            self.last = Some((orig, (parent, ancestry)));
            return (Some(parent), ancestry);
        }
        let mut address = orig;
        let mut path = Vec::new();
        let mut visited = HashSet::new();
        let (mut parent, mut ancestry) = loop {
            if let Some(&cached) = self.map.get(address) {
                break cached;
            }
            let (parent, summary) = indexed_parent(state, address);
            if parent == Parent::Active && !state.view.is_empty()
                && ThreadKey::from_address(address).is_some_and(|key| kept(state, &key))
            {
                self.map.insert(address, (parent, Ancestry::Linked));
                break (parent, Ancestry::Linked);
            }
            if parent != Parent::Archived
                && let Some(next) = summary.and_then(|s| s.spawned_by.as_ref())
                && visited.insert(address)
            {
                path.push((address, parent));
                address = next;
                continue;
            }
            let tail = match summary {
                Some(s) if s.spawned_by.is_none() && s.subagent.is_none() => Ancestry::Linked,
                _ => Ancestry::Unavailable,
            };
            let ancestry = tail.through(parent);
            self.map.insert(address, (parent, ancestry));
            break (parent, ancestry);
        };
        for (edge, immediate) in path.into_iter().rev() {
            parent = immediate;
            ancestry = ancestry.through(parent);
            self.map.insert(edge, (parent, ancestry));
        }
        self.last = Some((orig, (parent, ancestry)));
        (Some(parent), ancestry)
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
    let summary = state.summary(key).filter(|summary| is_worker(summary))?;
    let (_, ancestry) = Ancestors::default().of(state, summary);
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
