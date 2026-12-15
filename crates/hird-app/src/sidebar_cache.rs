//! The sidebar's projection and the attention map, kept between frames (docs/07-ui.md,
//! "Rendering and memory"): a frame in which nothing they read changed draws from the last
//! result instead of projecting every thread again.
//!
//! What they read is the client's state, whose [`Tracked`](hird_core::tracked::Tracked)
//! revision moves on every mutable borrow of it, so no mutation anywhere can be missed; the
//! window's own inputs, compared by value; and the clock, to the second. Nothing here asks
//! for a repaint.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use hird_core::attention::AttentionMap;
use hird_core::sidebar::{Grouping, Ordering, Section};

use crate::app::HirdApp;

/// The client state's revision ([`hird_core::tracked::Tracked::revision`]).
type Revision = (u64, u64);

#[derive(Default)]
pub(crate) struct Cache {
    attention: RefCell<Option<(Revision, Rc<AttentionMap>)>>,
    sections: RefCell<Option<(Key, Rc<Vec<Section>>)>>,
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
    /// The client state's revision.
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
    /// Compared field by field against the window, without copying it.
    fn matches(&self, app: &HirdApp, attention: Revision, now: i64) -> bool {
        let ui = &app.ui;
        self.state == app.client.state.revision()
            && self.attention == attention
            && self.now == now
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

    fn of(app: &HirdApp, attention: Revision, now: i64) -> Self {
        let ui = &app.ui;
        Self {
            state: app.client.state.revision(),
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

/// The attention map of the client's state as it is now.
pub(crate) fn attention(app: &HirdApp) -> Rc<AttentionMap> {
    let revision = app.client.state.revision();
    let mut slot = app.sidebar_cache.attention.borrow_mut();
    if let Some((at, map)) = slot.as_ref()
        && *at == revision
    {
        debug_assert_eq!(**map, AttentionMap::compute(&app.client.state), "the cached attention map is stale");
        return map.clone();
    }
    let map = Rc::new(AttentionMap::compute(&app.client.state));
    *slot = Some((revision, map.clone()));
    map
}

/// [`crate::sidebar::window_sections`], from the last frame's result when nothing it reads has
/// changed. `map` must be the one [`attention`] gave (any other is projected afresh, uncached).
pub(crate) fn window_sections(app: &HirdApp, map: &AttentionMap, now: i64) -> Rc<Vec<Section>> {
    // The map's revision, known only for the map the cache holds: while the cache holds it,
    // no other map can be at its address.
    let attention = app.sidebar_cache.attention.borrow().as_ref()
        .filter(|(_, held)| std::ptr::eq(&**held, map))
        .map(|(revision, _)| *revision);
    let Some(attention) = attention.filter(|_| !app.startup_order_active()) else {
        return Rc::new(crate::sidebar::window_sections(app, map, now));
    };
    if let Some((key, sections)) = app.sidebar_cache.sections.borrow().as_ref()
        && key.matches(app, attention, now)
    {
        #[cfg(debug_assertions)]
        assert!(
            **sections == crate::sidebar::window_sections(app, map, now),
            "the cached sidebar differs from a fresh projection"
        );
        #[cfg(test)]
        app.sidebar_cache.hits.set(app.sidebar_cache.hits.get() + 1);
        return sections.clone();
    }
    let sections = Rc::new(crate::sidebar::window_sections(app, map, now));
    *app.sidebar_cache.sections.borrow_mut() = Some((Key::of(app, attention, now), sections.clone()));
    sections
}
