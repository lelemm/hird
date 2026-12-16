//! A value whose every mutable borrow is counted, so a cache of something computed from it can
//! tell, without anyone remembering to say so, whether it may have changed.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

/// `T` behind a revision number that moves on every mutable borrow ([`DerefMut`]). Reading
/// ([`Deref`]) costs nothing. A mutable borrow that changes nothing still moves the revision: a
/// cache keyed by it only recomputes, it never shows a stale value.
///
/// Sound only for a `T` without interior mutability on what the caches read (no `Cell`,
/// `RefCell`, `Mutex`, atomics): a change through `&T` would not move the revision.
#[derive(Debug)]
pub struct Tracked<T> {
    value: T,
    /// Unique to this `Tracked` in the process: a cache compared with a value that replaced
    /// another (a new client) never matches the old one's revision.
    epoch: u64,
    revision: u64,
    /// Moves on every mutable borrow *except* [`Self::mutate_non_sidebar`], which only edits
    /// fields the sidebar, attention map, and related-agent caches never read (e.g. composer
    /// drafts while typing).
    sidebar_revision: u64,
}

impl<T> Tracked<T> {
    pub fn new(value: T) -> Self {
        static EPOCHS: AtomicU64 = AtomicU64::new(0);
        Self { value, epoch: EPOCHS.fetch_add(1, Ordering::Relaxed), revision: 0, sidebar_revision: 0 }
    }

    /// Moves whenever the value may have changed since it was last read; never repeats for
    /// another `Tracked` in the process.
    pub fn revision(&self) -> (u64, u64) {
        (self.epoch, self.revision)
    }

    /// Moves whenever any field read by the sidebar, attention map, or agent panels may have
    /// changed; stays steady across pure composer draft edits.
    pub fn sidebar_revision(&self) -> (u64, u64) {
        (self.epoch, self.sidebar_revision)
    }

    /// Mutates fields that the sidebar, attention map, and related-agent projections never read
    /// (such as composer draft text while typing). Still bumps [`Self::revision`] so caches keyed
    /// on the full revision observe the change.
    pub fn mutate_non_sidebar<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        self.revision = self.revision.wrapping_add(1);
        f(&mut self.value)
    }
}

impl<T: Default> Default for Tracked<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.revision = self.revision.wrapping_add(1);
        self.sidebar_revision = self.sidebar_revision.wrapping_add(1);
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::Tracked;

    #[test]
    fn every_mutable_borrow_moves_the_revision() {
        let mut v = Tracked::new(vec![1]);
        let r = v.revision();
        assert_eq!(v.len(), 1);
        assert_eq!(v.revision(), r, "a read leaves it");
        v.push(2);
        assert_ne!(v.revision(), r);
        let r = v.revision();
        let slot: &mut Vec<i32> = &mut v;
        slot.clear();
        assert_ne!(v.revision(), r);
        let r = v.revision();
        *v = vec![3];
        assert_ne!(v.revision(), r);
    }

    /// A partial guard for the rule on [`crate::state::AppState`]: `Cell`, `RefCell` and
    /// `UnsafeCell` make a type `!RefUnwindSafe`, so one added inside fails to compile here.
    /// (Locks and atomics pass it; review keeps them out.)
    #[test]
    fn the_app_state_holds_no_cells() {
        fn no_cells<T: std::panic::RefUnwindSafe>() {}
        no_cells::<crate::state::AppState>();
    }

    #[test]
    fn a_new_value_never_repeats_an_old_revision() {
        let old = Tracked::new(0);
        let new = Tracked::new(0);
        assert_ne!(old.revision(), new.revision());
    }
}
