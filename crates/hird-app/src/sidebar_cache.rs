//! The sidebar's projection, attention map, children index, related-agent panel, and pane layout,
//! kept between frames (docs/07-ui.md, "Rendering and memory"): a frame in which nothing they
//! read changed (or where only a single thread streamed in place) draws from the last result
//! instead of projecting every thread again.
//!
//! What they read is the client's state, whose [`Tracked`](hird_core::tracked::Tracked)
//! sidebar revision moves on every sidebar-relevant mutable borrow, so no mutation anywhere can
//! be missed; the window's own inputs, compared by value; and the clock, to the second. Nothing
//! here asks for a repaint.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use hird_core::ThreadKey;
use hird_core::agents::AgentsPanel;
use hird_core::attention::AttentionMap;
use hird_core::sidebar::{Grouping, Ordering, Section};
use hird_core::sidebar_discovery::{OlderLine, OlderScope};
use hird_protocol::Address;

use crate::app::HirdApp;

/// The client state's sidebar revision ([`hird_core::tracked::Tracked::sidebar_revision`]).
type Revision = (u64, u64);

pub(crate) type ChildrenIndex = BTreeMap<Address, Vec<ThreadKey>>;

pub(crate) enum LineSlot {
    Head(usize),
    Discovered(usize),
    Row(usize, usize),
    Settled(usize),
    SettledRow(usize, usize),
    Older(usize, OlderScope, OlderLine),
}

pub(crate) struct CachedPaneLayout {
    pub(crate) lines: Vec<(f32, f32, LineSlot)>,
    pub(crate) heads: Vec<(f32, usize)>,
    pub(crate) total: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneLayoutKey {
    secs_ptr: usize,
    layout_version: u64,
    secs_len: usize,
    band: bool,
    settled_open: BTreeSet<String>,
    search: String,
    show_older: bool,
    state_for_older: Option<Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OrderKey {
    secs_ptr: usize,
    layout_version: u64,
    settled_open: BTreeSet<String>,
    search: String,
}

struct SectionsSlot {
    key: Key,
    summary_seq: u64,
    /// Monotonically incremented only when section/row key order or row heights change.
    layout_version: u64,
    sections: Rc<Vec<Section>>,
    last_updated_pos: Option<(ThreadKey, (usize, usize))>,
}

struct ContextPanelSlot {
    state: Revision,
    summary_seq: u64,
    attention: Revision,
    thread: ThreadKey,
    panel: Option<AgentsPanel>,
}

#[derive(Default)]
pub(crate) struct Cache {
    attention: RefCell<Option<(Revision, u64, Rc<AttentionMap>)>>,
    sections: RefCell<Option<SectionsSlot>>,
    next_layout_version: std::cell::Cell<u64>,
    children: RefCell<Option<(Revision, u64, Rc<ChildrenIndex>)>>,
    context_panel: RefCell<Option<ContextPanelSlot>>,
    pane_main: RefCell<Option<(PaneLayoutKey, Rc<CachedPaneLayout>)>>,
    pane_pinned: RefCell<Option<(PaneLayoutKey, Rc<CachedPaneLayout>)>>,
    list_order_key: RefCell<Option<OrderKey>>,
    /// Frames that drew from the cache.
    #[cfg(test)]
    hits: std::cell::Cell<usize>,
}

#[cfg(test)]
impl Cache {
    pub(crate) fn hits(&self) -> usize {
        self.hits.get()
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sidebar_cache::Cache")
    }
}

/// Everything [`crate::sidebar::window_sections`] reads, apart from the startup hand-off order
/// (while that is in play nothing is cached, see [`HirdApp::startup_order_active`]).
#[derive(Clone, Debug, PartialEq)]
struct Key {
    /// The client state's sidebar revision.
    state: Revision,
    /// The revision the attention map handed in was computed at.
    attention: Revision,
    /// Ages ("5m"), mutes that end, and what counts as recent read the clock; `now` is whole
    /// seconds.
    now: i64,
    zone: hird_core::time::Zone,
    platform: hird_core::input::Platform,
    grouping: Grouping,
    ordering: Ordering,
    search: String,
    muted_open: bool,
    archived_open: bool,
    discovery: hird_core::sidebar_discovery::Prefs,
    collapsed: BTreeSet<String>,
}

impl Key {
    fn matches_inputs(&self, app: &HirdApp, now: i64) -> bool {
        let ui = &app.ui;
        self.now == now
            && self.zone == app.zone
            && self.platform == ui.platform
            && self.grouping == ui.grouping
            && self.ordering == ui.ordering
            && self.muted_open == ui.muted_open
            && self.archived_open == ui.archived_open
            && self.search == ui.search
            && self.discovery == ui.sidebar_discovery
            && self.collapsed == ui.collapsed_groups
    }

    /// Compared field by field against the window, without copying it.
    fn matches(&self, app: &HirdApp, attention: Revision, now: i64) -> bool {
        self.state == app.client.state.sidebar_revision()
            && self.attention == attention
            && self.matches_inputs(app, now)
    }

    fn of(app: &HirdApp, attention: Revision, now: i64) -> Self {
        let ui = &app.ui;
        Self {
            state: app.client.state.sidebar_revision(),
            attention,
            now,
            zone: app.zone,
            platform: ui.platform,
            grouping: ui.grouping,
            ordering: ui.ordering,
            search: ui.search.clone(),
            muted_open: ui.muted_open,
            archived_open: ui.archived_open,
            discovery: ui.sidebar_discovery.clone(),
            collapsed: ui.collapsed_groups.clone(),
        }
    }
}

fn is_single_summary_step(prev_rev: Revision, prev_seq: u64, cur_rev: Revision, cur_seq: u64) -> bool {
    cur_rev.0 == prev_rev.0
        && cur_rev.1 == prev_rev.1.wrapping_add(1)
        && cur_seq == prev_seq.wrapping_add(1)
}

/// The attention map of the client's state as it is now.
pub(crate) fn attention(app: &HirdApp) -> Rc<AttentionMap> {
    let revision = app.client.state.sidebar_revision();
    let seq = app.client.state.summary_update_seq;
    let mut slot = app.sidebar_cache.attention.borrow_mut();
    if let Some((at, at_seq, map)) = slot.as_mut() {
        if *at == revision {
            debug_assert_eq!(**map, AttentionMap::compute(&app.client.state), "the cached attention map is stale");
            return map.clone();
        }
        if is_single_summary_step(*at, *at_seq, revision, seq)
            && app.client.state.last_summary_update.as_ref().is_some_and(|d| d.attention_unchanged)
        {
            *at = revision;
            *at_seq = seq;
            debug_assert_eq!(**map, AttentionMap::compute(&app.client.state), "incremental attention map diverged");
            return map.clone();
        }
    }
    let map = Rc::new(AttentionMap::compute(&app.client.state));
    *slot = Some((revision, seq, map.clone()));
    map
}

/// Cached [`hird_core::state::AppState::children_index`], shared across `shell`, `composer`,
/// and `sidebar` within and across frames.
pub(crate) fn children_index(app: &HirdApp) -> Rc<ChildrenIndex> {
    let revision = app.client.state.sidebar_revision();
    let seq = app.client.state.summary_update_seq;
    let mut slot = app.sidebar_cache.children.borrow_mut();
    if let Some((at, at_seq, index)) = slot.as_mut() {
        if *at == revision {
            return index.clone();
        }
        if is_single_summary_step(*at, *at_seq, revision, seq)
            && app.client.state.last_summary_update.as_ref().is_some_and(|d| d.structure_unchanged)
        {
            *at = revision;
            *at_seq = seq;
            return index.clone();
        }
    }
    let index = Rc::new(app.client.state.children_index());
    *slot = Some((revision, seq, index.clone()));
    index
}

/// Cached [`hird_core::agents::context_panel`], avoiding a 5 000-thread `children_index` rebuild
/// on every frame.
pub(crate) fn context_panel(app: &HirdApp, map: &AttentionMap, key: &ThreadKey) -> Option<AgentsPanel> {
    let state_rev = app.client.state.sidebar_revision();
    let seq = app.client.state.summary_update_seq;
    let att_rev = app.sidebar_cache.attention.borrow().as_ref()
        .filter(|(_, _, held)| std::ptr::eq(&**held, map))
        .map(|(rev, _, _)| *rev);
    if let Some(att_rev) = att_rev {
        let mut slot = app.sidebar_cache.context_panel.borrow_mut();
        if let Some(cached) = slot.as_mut()
            && &cached.thread == key
        {
            if cached.state == state_rev && cached.attention == att_rev {
                return cached.panel.clone();
            }
            if is_single_summary_step(cached.state, cached.summary_seq, state_rev, seq)
                && cached.attention == att_rev
                && let Some(delta) = app.client.state.last_summary_update.as_ref()
                && delta.structure_unchanged
                && &delta.key != key
                && cached.panel.as_ref().is_none_or(|p| {
                    p.all().all(|r| r.key.as_ref() != Some(&delta.key))
                        && p.siblings.iter().all(|r| r.key.as_ref() != Some(&delta.key))
                })
            {
                cached.state = state_rev;
                cached.summary_seq = seq;
                return cached.panel.clone();
            }
        }
        drop(slot);
        let children = children_index(app);
        let panel = hird_core::agents::context_panel_with_children(&app.client.state, map, key, &children);
        *app.sidebar_cache.context_panel.borrow_mut() = Some(ContextPanelSlot {
            state: state_rev,
            summary_seq: seq,
            attention: att_rev,
            thread: key.clone(),
            panel: panel.clone(),
        });
        return panel;
    }
    let children = children_index(app);
    hird_core::agents::context_panel_with_children(&app.client.state, map, key, &children)
}

/// [`crate::sidebar::window_sections`], from the last frame's result when nothing it reads has
/// changed, plus a layout version that stays steady across in-place content-only updates.
pub(crate) fn window_sections_versioned(app: &HirdApp, map: &AttentionMap, now: i64) -> (Rc<Vec<Section>>, u64) {
    // The map's revision, known only for the map the cache holds: while the cache holds it,
    // no other map can be at its address.
    let attention = app.sidebar_cache.attention.borrow().as_ref()
        .filter(|(_, _, held)| std::ptr::eq(&**held, map))
        .map(|(revision, _, _)| *revision);
    let bump = || {
        let next = app.sidebar_cache.next_layout_version.get().wrapping_add(1).max(1);
        app.sidebar_cache.next_layout_version.set(next);
        next
    };
    let Some(attention) = attention.filter(|_| !app.startup_order_active()) else {
        return (Rc::new(crate::sidebar::window_sections(app, map, now)), bump());
    };
    let state_rev = app.client.state.sidebar_revision();
    let seq = app.client.state.summary_update_seq;
    {
        let mut slot_guard = app.sidebar_cache.sections.borrow_mut();
        if let Some(slot) = slot_guard.as_mut() {
            if slot.key.matches(app, attention, now) {
                #[cfg(debug_assertions)]
                assert!(
                    *slot.sections == crate::sidebar::window_sections(app, map, now),
                    "the cached sidebar differs from a fresh projection"
                );
                #[cfg(test)]
                app.sidebar_cache.hits.set(app.sidebar_cache.hits.get() + 1);
                return (slot.sections.clone(), slot.layout_version);
            }
            // Fast path: a single in-place summary update (e.g. a streaming thread) that
            // did not change section membership or attention.
            if is_single_summary_step(slot.key.state, slot.summary_seq, state_rev, seq)
                && slot.key.matches_inputs(app, now)
                && app.ui.search.is_empty()
                && let Some(delta) = app.client.state.last_summary_update.as_ref()
                && delta.structure_unchanged
            {
                let hint = slot.last_updated_pos.as_ref()
                    .filter(|(k, _)| k == &delta.key)
                    .map(|(_, pos)| *pos);
                let sections_mut = Rc::make_mut(&mut slot.sections);
                if let Some((new_pos, layout_changed)) = hird_core::sidebar::try_update_single_summary(
                    &app.client.state,
                    map,
                    app.ui.ordering,
                    now,
                    &delta.key,
                    sections_mut,
                    hint,
                ) {
                    slot.key.state = state_rev;
                    slot.key.attention = attention;
                    slot.summary_seq = seq;
                    slot.last_updated_pos = Some((delta.key.clone(), new_pos));
                    if layout_changed {
                        slot.layout_version = bump();
                    }
                    #[cfg(debug_assertions)]
                    assert!(
                        *slot.sections == crate::sidebar::window_sections(app, map, now),
                        "the incrementally updated sidebar differs from a fresh projection"
                    );
                    #[cfg(test)]
                    app.sidebar_cache.hits.set(app.sidebar_cache.hits.get() + 1);
                    return (slot.sections.clone(), slot.layout_version);
                }
            }
        }
    }
    let sections = Rc::new(crate::sidebar::window_sections(app, map, now));
    let layout_version = bump();
    *app.sidebar_cache.sections.borrow_mut() = Some(SectionsSlot {
        key: Key::of(app, attention, now),
        summary_seq: seq,
        layout_version,
        sections: sections.clone(),
        last_updated_pos: None,
    });
    (sections, layout_version)
}

/// [`crate::sidebar::window_sections`], from the last frame's result when nothing it reads has
/// changed. `map` must be the one [`attention`] gave (any other is projected afresh, uncached).
pub(crate) fn window_sections(app: &HirdApp, map: &AttentionMap, now: i64) -> Rc<Vec<Section>> {
    window_sections_versioned(app, map, now).0
}

/// Returns `true` when `app.ui.list_order` already matches `(secs_ptr, layout_version, settled_open, search)`.
pub(crate) fn list_order_matches(app: &HirdApp, secs_ptr: usize, layout_version: u64) -> bool {
    if layout_version == 0 {
        return false;
    }
    app.sidebar_cache.list_order_key.borrow().as_ref().is_some_and(|k| {
        k.secs_ptr == secs_ptr
            && k.layout_version == layout_version
            && k.search == app.ui.search
            && k.settled_open == app.ui.settled_open
    })
}

pub(crate) fn remember_list_order(app: &HirdApp, secs_ptr: usize, layout_version: u64) {
    if layout_version == 0 {
        *app.sidebar_cache.list_order_key.borrow_mut() = None;
        return;
    }
    *app.sidebar_cache.list_order_key.borrow_mut() = Some(OrderKey {
        secs_ptr,
        layout_version,
        settled_open: app.ui.settled_open.clone(),
        search: app.ui.search.clone(),
    });
}

/// Cached pane layout (`lines`, `heads`, `total`) for either the pinned band or the main list.
pub(crate) fn pane_layout(
    app: &HirdApp,
    secs: &[Section],
    secs_ptr: usize,
    layout_version: u64,
    band: bool,
    build: impl FnOnce(&HirdApp, &[Section]) -> CachedPaneLayout,
) -> Rc<CachedPaneLayout> {
    if layout_version == 0 {
        return Rc::new(build(app, secs));
    }
    let state_for_older = app.ui.grouping.show_older.then(|| app.client.state.sidebar_revision());
    let slot_cell = if band { &app.sidebar_cache.pane_pinned } else { &app.sidebar_cache.pane_main };
    {
        let guard = slot_cell.borrow();
        if let Some((k, cached)) = guard.as_ref()
            && k.secs_ptr == secs_ptr
            && k.layout_version == layout_version
            && k.secs_len == secs.len()
            && k.band == band
            && k.show_older == app.ui.grouping.show_older
            && k.state_for_older == state_for_older
            && k.search == app.ui.search
            && k.settled_open == app.ui.settled_open
        {
            return cached.clone();
        }
    }
    let built = Rc::new(build(app, secs));
    *slot_cell.borrow_mut() = Some((
        PaneLayoutKey {
            secs_ptr,
            layout_version,
            secs_len: secs.len(),
            band,
            settled_open: app.ui.settled_open.clone(),
            search: app.ui.search.clone(),
            show_older: app.ui.grouping.show_older,
            state_for_older,
        },
        built.clone(),
    ));
    built
}
