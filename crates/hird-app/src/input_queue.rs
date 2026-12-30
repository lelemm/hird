//! **The window's input, in the order it was made** (review 2, after round 18; the feasibility
//! note `fifo-input-feasibility.md`).
//!
//! egui judges a frame's pointer input by the pointer's final state: a press and a release
//! that share a frame with later movement are hit-tested where the pointer ended, and text
//! typed before a press in the same frame is read by the widget the press focuses. The cure is
//! to give egui no such frame. The window's raw-input hook moves each raw batch into this
//! queue, stamped with the batch's capture time; an egui [`Plugin`] hands each pass one
//! **segment** of it, cut before and after every ownership change:
//!
//! - a pointer-button transition (a touch keeps its native packet: `Touch`, the emulated
//!   move, button and `PointerGone`),
//! - an assistive action request,
//! - an activation-class key press (Enter, Space, Esc, Tab, Delete, Backspace, the arrows,
//!   the F-keys, anything with Ctrl, Alt or Cmd),
//! - `WindowFocused` and `PointerGone`.
//!
//! Everything else (moves, wheel and zoom, plain typing with its key-ups and text, IME, copy,
//! cut and paste) rides in order between them. egui then hit-tests a press where it was made,
//! against the layout the user saw, with its own layers, clips and widget identity; the
//! release clicks the widget the press found (`potential_click_id`), if it still exists.
//!
//! **A press always starts a presentation:** it is delivered only in a frame's first pass, so
//! the layout it is hit-tested against is one that was painted. Other segments may follow in
//! the same frame's later passes when the queue falls behind ([`CATCH_UP_AGE`]), within the
//! pass limit and a time budget ([`CATCH_UP_BUDGET`]).
//!
//! **The bound.** Input older than [`BOUND_AGE`], or a queue longer than [`BOUND_LEN`], is not
//! replayed: gestures not yet started are dropped whole, a held press is released without
//! acting, wheel, activation keys and assistive actions are dropped; moves, modifier changes,
//! plain keys, text and IME commits are kept only while the widget that had the focus when
//! they were typed still has it; clipboard replies keep their own destination check. The
//! window then says so once: `Some input was skipped during the pause` (owner, 2026-12-03;
//! wording from review 2, round 19).
//!
//! **Time.** winit gives no event timestamps; a batch's events share the time eframe stamped
//! it with, which each segment carries into egui (never the time it is dequeued), so egui's
//! click duration and double-click window see when the input was made, to a frame.
//!
//! **Input captured over a dialog belongs to that opening** (review 2, round 19). Each event
//! remembers the dialog opening on top of what the user saw when it was captured: the one the
//! frame last returned for display painted (round 21) — never the app's state, which a frame's
//! last pass may already have closed without that result being shown. A new pointer press is
//! owned the same way: made over an opening that is no longer the live one, it expires with
//! its release (follow-up to round 22). Once that
//! opening is no longer on top, what could act — an activation key, an assistive action —
//! expires, and typing goes on only to the widget it was typed into if that widget still has
//! the focus: nothing captured over a dialog acts on what its closing reveals (an approval
//! behind an update notice, a Rename under Quit, the shell line under the paste question). A
//! key captured once the revealed surface has been on screen acts; a pointer release keeps its
//! chronology. A physical key belongs to the opening under its first down until its key-up:
//! the platform's repeats inherit it (review 2, round 20). Editing belongs to the opening it
//! was typed into, never to another opening's field with the same id; typed with no dialog up,
//! to the widget that had the focus.
//!
//! Two rules ride on top. **The exit guard** (owner, 2026-12-03): a dialog closed by the
//! pointer swallows the next press within the double-click window inside its former card, so
//! a double-click's second click never lands on what was behind. **The release must still be
//! over the control** (as the client's `ButtonBase`): when the widget a press found no longer
//! contains the pointer at its release, egui is told the pointer left first, so nothing is
//! clicked.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use egui::{Event, Id, Key, Modifiers, Pos2, Rect};

use crate::files::PasteTarget;

/// Oldest input age past which later passes of a frame catch up (seconds).
pub(crate) const CATCH_UP_AGE: f64 = 0.1;
/// Time a frame may spend on catch-up passes.
pub(crate) const CATCH_UP_BUDGET: std::time::Duration = std::time::Duration::from_millis(8);
/// Input older than this is not replayed (seconds).
pub(crate) const BOUND_AGE: f64 = 0.5;
/// Nor input behind this many queued events.
pub(crate) const BOUND_LEN: usize = 256;
/// How long the pause notice stays (seconds).
pub(crate) const NOTICE_FOR: f64 = 6.0;

/// One queued event: the event, the clipboard destination a reply was asked for, when it was
/// captured, and what had the focus then (the bound keeps typing only for that widget).
#[derive(Clone, Debug)]
pub(crate) struct Queued {
    pub event: Event,
    pub target: Option<PasteTarget>,
    pub at: Option<f64>,
    pub focus: Option<Id>,
    /// The raw batch it came in.
    pub batch: u64,
    /// The dialog opening on top of what the user saw when it was captured.
    pub opening: Option<(String, u64)>,
    /// Tests: how many equal events arrived before it (the harness names what expired).
    #[cfg(test)]
    pub nth: usize,
}

#[derive(Default)]
pub(crate) struct InputQueue {
    items: VecDeque<Queued>,
    /// Batches pushed so far; each batch's window size, applied once its input is delivered
    /// (within a batch the order of a resize and the input is unknown: the input goes first,
    /// against the layout the user saw).
    batches: u64,
    sizes: VecDeque<(u64, Rect)>,
    /// The dialog opening painted on top in the last pass — after a frame, in the frame
    /// returned for display: what the user saw when the next batch was made.
    presented: Option<(String, u64)>,
    /// The keys down, each with the opening under its first down.
    held_keys: std::collections::HashMap<Key, Option<(String, u64)>>,
    /// The window size egui is given while input waits.
    size: Option<Rect>,
    /// The frame and pass this plugin last served.
    frame: Option<u64>,
    /// The app asked for another logical update in this frame's next pass.
    advance: bool,
    /// The time egui last saw: segments never move it backwards.
    clock: Option<f64>,
    /// The window's own time at this frame's first pass (the queue's age is measured on it).
    wall: Option<f64>,
    /// When this frame's first pass started (the catch-up budget).
    started: Option<std::time::Instant>,
    /// Trace tests drive the capture clock and pass limit explicitly.
    #[cfg(test)]
    pub(crate) disregard_wall_budget: bool,
    /// The widgets that held the pointer when a press was delivered: the one it is down on is
    /// the pressed control (`is_pointer_button_down_on`).
    pressed_under: Vec<Id>,
    /// The pressed control and where it is, as of the end of the last pass (egui's widget
    /// rects between passes are a pass stale).
    pressed: Option<Rect>,
    /// A press was delivered and its release has not been.
    held: bool,
    /// A mouse press on a thread row stays a click until the pointer moves.
    row_press: bool,
    restore_click_duration: Option<f64>,
    /// The exit guard swallowed a press: its release goes too.
    swallow_release: bool,
    /// That press expired (it was made over another opening): so does its release.
    release_expires: bool,
    /// The press delivered in this pass, to note what is under it at the pass's start.
    press_this_pass: bool,
    /// This pass delivered input; and an ownership change among it.
    delivered: bool,
    owner_change: bool,
    /// This pass was due input but held it so the last one's effects could settle.
    settling: bool,
    /// What the last pass delivered: its effects (a dialog closed, the focus given back, a
    /// row selected) show in what the next pass draws and focuses, not in what that pass drew.
    unsettled: Settle,
    /// When the bound last discarded input (for the notice), in egui time.
    pub(crate) discarded_at: Option<f64>,
    /// The oldest age (seconds) of any event when it reached egui.
    pub(crate) max_age: f64,
    /// The events that expired with the opening they were captured under, each with how many
    /// equal events arrived before it (the harness's).
    #[cfg(test)]
    pub(crate) expired: Vec<(Event, usize)>,
    #[cfg(test)]
    seen: Vec<(Event, usize)>,
}

pub(crate) type Shared = Arc<Mutex<InputQueue>>;

/// What the last pass delivered, for what may follow it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Settle {
    /// Nothing: the layout and the focus are settled.
    #[default]
    Settled,
    /// Ordinary input (moves, typing): a press waits one pass for the layout.
    Input,
    /// An ownership change (a button, an activation key, an assistive action): anything
    /// waits one pass.
    Owner,
}

fn queue_key() -> Id {
    Id::unique("hird-input-queue")
}

fn guard_key() -> Id {
    Id::unique("hird-input-exit-guard")
}

/// The window's queue on this context (created with its plugin on first use).
pub(crate) fn on(ctx: &egui::Context) -> Shared {
    if let Some(q) = ctx.data(|d| d.get_temp::<Shared>(queue_key())) {
        return q;
    }
    let q: Shared = Arc::default();
    ctx.data_mut(|d| d.insert_temp(queue_key(), q.clone()));
    ctx.add_plugin(Deliver { q: q.clone() });
    q
}

/// Keep egui's own hit testing and movement threshold, even for a delayed mouse-up.
pub(crate) fn begin_row_press(ctx: &egui::Context) {
    on(ctx).lock().expect("the input queue").row_press = true;
}

impl InputQueue {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Appends a raw batch captured at `at`, with what had the focus then and the window's
    /// size.
    pub(crate) fn push(&mut self, events: impl IntoIterator<Item = (Event, Option<PasteTarget>)>, at: Option<f64>, focus: Option<Id>, size: Option<Rect>, opening: Option<&(String, u64)>) {
        self.batches += 1;
        let batch = self.batches;
        for (event, target) in events {
            // A physical key belongs to the opening under its first down until its key-up: the
            // platform's repeats (a further down, its `repeat` not always set) inherit it.
            let opening = match &event {
                Event::Key { key, pressed: true, .. } => Some(self.held_keys.entry(*key).or_insert_with(|| opening.cloned()).clone()),
                Event::Key { key, pressed: false, .. } => {
                    self.held_keys.remove(key);
                    None
                }
                Event::WindowFocused(false) => {
                    self.held_keys.clear();
                    None
                }
                _ => None,
            }
            .unwrap_or_else(|| opening.cloned());
            #[cfg(test)]
            let nth = match self.seen.iter_mut().find(|(e, _)| *e == event) {
                Some((_, n)) => {
                    *n += 1;
                    *n - 1
                }
                None => {
                    self.seen.push((event.clone(), 1));
                    0
                }
            };
            self.items.push_back(Queued {
                event,
                target,
                at,
                focus,
                batch,
                opening,
                #[cfg(test)]
                nth,
            });
        }
        if let Some(r) = size {
            self.sizes.push_back((batch, r));
        }
    }

    /// Drop commands captured over the saved startup frame, including a release or a
    /// platform key repeat that will only arrive after the current view is presented.
    #[cfg(feature = "desktop")]
    pub(crate) fn expire_startup_input(&mut self) {
        self.items.retain(|q| matches!(q.event, Event::PointerMoved(_) | Event::PointerGone | Event::WindowFocused(_)));
        if std::mem::take(&mut self.held) {
            self.swallow_release = true;
        }
        self.pressed_under.clear();
        self.pressed = None;
        for opening in self.held_keys.values_mut() {
            *opening = Some(("saved startup shell".into(), 0));
        }
    }

    /// The dialog opening on top of the frame last returned for display: a batch captured
    /// now was made over it (its input belongs to it).
    pub(crate) fn presented(&self) -> Option<(String, u64)> {
        self.presented.clone()
    }

    /// The window size for this pass: that of the last batch whose input is all delivered.
    fn size_now(&mut self) -> Option<Rect> {
        let front = self.items.front().map(|q| q.batch);
        while let Some((b, r)) = self.sizes.front().copied() {
            if front.is_some_and(|f| b >= f) {
                break;
            }
            self.size = Some(r);
            self.sizes.pop_front();
        }
        self.size
    }
}

/// An activation-class key: one that can act on what has the keyboard.
pub(crate) fn activation_key(key: Key, m: Modifiers) -> bool {
    m.ctrl
        || m.alt
        || m.command
        || m.mac_cmd
        || matches!(
            key,
            Key::Enter | Key::Space | Key::Escape | Key::Tab | Key::Delete | Key::Backspace | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                | Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12
        )
}

/// An ownership change: a segment of its own.
fn transition(e: &Event) -> bool {
    match e {
        Event::PointerButton { .. } | Event::AccessKitActionRequest(_) | Event::WindowFocused(_) | Event::PointerGone | Event::Touch { .. } => true,
        Event::Key { key, pressed: true, modifiers, .. } => activation_key(*key, *modifiers),
        _ => false,
    }
}

fn is_press(e: &Event) -> Option<Pos2> {
    match e {
        Event::PointerButton { pos, pressed: true, .. } => Some(*pos),
        _ => None,
    }
}

/// How many events at the front of `items` make the next segment.
fn segment_len(items: &VecDeque<Queued>) -> usize {
    let Some(first) = items.front() else { return 0 };
    if let Event::Touch { .. } = first.event {
        // The touch, then egui-winit's emulated pointer events for it.
        let (mut n, mut button, mut gone) = (1, false, false);
        for q in items.iter().skip(1) {
            match q.event {
                Event::PointerMoved(_) if !button && !gone => n += 1,
                Event::PointerButton { .. } if !button && !gone => {
                    button = true;
                    n += 1;
                }
                Event::PointerGone if !gone => {
                    gone = true;
                    n += 1;
                }
                _ => break,
            }
        }
        return n;
    }
    if transition(&first.event) {
        return 1;
    }
    let run = items.iter().take_while(|q| !transition(&q.event)).count();
    // The moves that lead up to a press go with it: they change nothing but the hover, and
    // the press is then hit-tested against the layout that was on screen when it was made.
    if items.get(run).is_some_and(|q| is_press(&q.event).is_some()) {
        let moves = items.iter().take(run).rev().take_while(|q| matches!(q.event, Event::PointerMoved(_))).count();
        if moves == run {
            return run + 1;
        }
        return run - moves;
    }
    run
}

/// The segment starts with a press (or a touch that presses).
fn starts_press(items: &VecDeque<Queued>) -> bool {
    let n = segment_len(items);
    items.iter().take(n).any(|q| is_press(&q.event).is_some())
}

/// An exit guard: a release landed on `dialog`'s `card`; until `until` (egui time), once the
/// dialog is no longer asked for, a press inside the card is swallowed.
#[derive(Clone, Debug)]
struct Guard {
    dialog: String,
    card: Rect,
    until: f64,
}

pub(crate) fn arm(ctx: &egui::Context, dialog: String, card: Rect, until: f64) {
    ctx.data_mut(|d| {
        let mut g = d.get_temp::<Vec<Guard>>(guard_key()).unwrap_or_default();
        g.retain(|g| g.dialog != dialog);
        g.push(Guard { dialog, card, until });
        d.insert_temp(guard_key(), g);
    });
}

fn requested_key() -> Id {
    Id::unique("hird-input-requested-dialogs")
}

/// The dialogs the window asks for once a frame's actions are applied (a guard is live once
/// its dialog is not among them).
pub(crate) fn note_dialogs(ctx: &egui::Context, requested: Vec<String>) {
    crate::ux_dialog::note_requested(ctx, &requested);
    ctx.data_mut(|d| d.insert_temp(requested_key(), requested));
}

/// Who holds the keyboard now, as a clipboard destination (the selection is not part of it).
fn owner(ctx: &egui::Context) -> PasteTarget {
    PasteTarget { focus: ctx.memory(|m| m.focused()), dialog: crate::ux_dialog::top_open(ctx), selection: None }
}

impl InputQueue {
    /// The hard bound: what of the backlog is still replayed (see the module).
    fn bound(&mut self, ctx: &egui::Context, now: f64) {
        let focus = ctx.memory(|m| m.focused());
        let mut kept = VecDeque::new();
        let mut dropped = false;
        let mut last_move = None;
        for q in self.items.drain(..) {
            let keep = match &q.event {
                Event::PointerMoved(p) => {
                    last_move = Some(*p);
                    false
                }
                Event::PointerButton { pressed: false, button: egui::PointerButton::Primary, .. } if self.held => {
                    // The held press is released without acting: the pointer leaves first.
                    self.held = false;
                    kept.push_back(Queued { event: Event::PointerGone, target: None, at: q.at, focus: None, batch: q.batch, opening: None, #[cfg(test)] nth: usize::MAX });
                    true
                }
                Event::PointerButton { .. } | Event::MouseWheel { .. } | Event::Zoom(_) | Event::AccessKitActionRequest(_) | Event::Touch { .. } => false,
                Event::Key { key, pressed: true, modifiers, .. } if activation_key(*key, *modifiers) => false,
                Event::Key { .. } | Event::Text(_) | Event::Ime(_) => q.focus == focus,
                _ => true,
            };
            if keep {
                kept.push_back(q);
            } else if !matches!(q.event, Event::PointerMoved(_)) {
                dropped = true;
            }
        }
        if let Some(p) = last_move {
            let batch = kept.front().map_or(self.batches, |q: &Queued| q.batch);
            kept.push_front(Queued { event: Event::PointerMoved(p), target: None, at: Some(now), focus: None, batch, opening: None, #[cfg(test)] nth: usize::MAX });
        }
        if self.held {
            // Its release is not here yet: the pointer leaves, so the release clicks nothing.
            let batch = kept.front().map_or(self.batches, |q: &Queued| q.batch);
            kept.push_front(Queued { event: Event::PointerGone, target: None, at: Some(now), focus: None, batch, opening: None, #[cfg(test)] nth: usize::MAX });
            self.held = false;
            dropped = true;
        }
        self.items = kept;
        if dropped {
            self.discarded_at = Some(now);
        }
    }

    /// Whether the next segment must wait one pass for the last one's effects to settle.
    fn must_settle(&self) -> bool {
        match self.unsettled {
            Settle::Settled => false,
            Settle::Input => starts_press(&self.items),
            Settle::Owner => !self.items.is_empty(),
        }
    }

    /// The next segment for this pass, or nothing.
    fn next(&mut self, ctx: &egui::Context, now: Option<f64>) -> Option<(Vec<Event>, Option<f64>)> {
        loop {
            if self.items.is_empty() {
                return None;
            }
            let n = segment_len(&self.items);
            self.owner_change |= self.items.iter().take(n).any(|q| transition(&q.event));
            // A second press without a release (lost capture, e.g. over RDP) must
            // hit-test afresh. Give egui a pass to forget the old click and drag
            // owners first, without synthesizing a release that could move a row.
            if self.row_press && starts_press(&self.items) {
                return Some((vec![Event::PointerGone], self.items.front().and_then(|q| q.at)));
            }
            let mut seg: Vec<Queued> = self.items.drain(..n).collect();
            let at = seg.iter().find_map(|q| q.at);
            // A new press belongs to what the frame on screen painted, as keys do: made over an
            // opening that is no longer the live one (a scrim still painted over a dialog the
            // last pass closed, or a dialog that opened since), it expires with its release.
            if let Some(q) = seg.iter().find(|q| is_press(&q.event).is_some())
                && q.opening != crate::ux_dialog::top_open(ctx)
            {
                #[cfg(test)]
                self.expired.push((q.event.clone(), q.nth));
                self.swallow_release = true;
                self.release_expires = true;
                seg.retain(|q| is_press(&q.event).is_none());
                if seg.is_empty() {
                    continue;
                }
            } else if let Some(press) = seg.iter().find_map(|q| is_press(&q.event)) {
                // The exit guard: the press lands where a dialog just closed by the pointer.
                let t = at.or(now).unwrap_or_else(|| ctx.input(|i| i.time));
                let guards = ctx.data(|d| d.get_temp::<Vec<Guard>>(guard_key())).unwrap_or_default();
                let requested = ctx.data(|d| d.get_temp::<Vec<String>>(requested_key())).unwrap_or_default();
                if let Some(i) = guards.iter().position(|g| t <= g.until && g.card.contains(press) && !requested.contains(&g.dialog)) {
                    let mut g = guards;
                    g.remove(i);
                    ctx.data_mut(|d| d.insert_temp(guard_key(), g));
                    self.swallow_release = true;
                    seg.retain(|q| is_press(&q.event).is_none());
                    if seg.iter().all(|q| matches!(q.event, Event::Touch { .. } | Event::PointerMoved(_))) {
                        continue;
                    }
                } else {
                    self.held = true;
                    self.press_this_pass = true;
                }
            }
            if let Some(i) = seg.iter().position(|q| matches!(q.event, Event::PointerButton { pressed: false, .. })) {
                let Event::PointerButton { pos, .. } = seg[i].event else { unreachable!() };
                if std::mem::take(&mut self.swallow_release) {
                    let released = seg.remove(i);
                    if std::mem::take(&mut self.release_expires) {
                        #[cfg(test)]
                        self.expired.push((released.event.clone(), released.nth));
                    }
                    let _ = released;
                    if seg.is_empty() {
                        continue;
                    }
                } else if !self.still_over(ctx, pos) {
                    // The control the press found is no longer under the pointer: the pointer
                    // leaves first (egui then clicks nothing), and the release follows.
                    for q in seg.into_iter().rev() {
                        self.items.push_front(q);
                    }
                    self.pressed_under.clear();
                    self.pressed = None;
                    return Some((vec![Event::PointerGone], at));
                } else {
                    self.held = false;
                    self.pressed_under.clear();
                    self.pressed = None;
                }
            }
            // A clipboard reply goes only to the destination that asked, checked now.
            // Input belongs to the opening it was captured under (a held key: its first
            // down's), no dialog being one: once another is on top, what could act (an
            // activation key, an assistive action) expires; editing goes on only where it was
            // typed — never into another opening, even through the same widget id — so nothing
            // captured over one surface acts on what replaced it.
            let top = crate::ux_dialog::top_open(ctx);
            let focus = ctx.memory(|m| m.focused());
            let (seg, stale): (Vec<Queued>, Vec<Queued>) = seg.into_iter().partition(|q| {
                if q.opening == top {
                    return true;
                }
                match &q.event {
                    Event::Key { key, pressed: true, modifiers, .. } if activation_key(*key, *modifiers) => false,
                    Event::AccessKitActionRequest(_) => false,
                    // Editing belongs to the opening it was typed into, not to a widget id
                    // (another opening of the same dialog reuses its fields' ids); typed with
                    // no dialog up, to the widget that had the focus.
                    Event::Text(_) | Event::Ime(_) | Event::Key { pressed: true, .. } | Event::Copy | Event::Cut => q.opening.is_none() && q.focus == focus,
                    _ => true,
                }
            });
            #[cfg(test)]
            self.expired.extend(stale.iter().map(|q| (q.event.clone(), q.nth)));
            let _ = stale;
            let who = owner(ctx);
            let events: Vec<Event> = seg.into_iter().filter(|q| q.target.as_ref().is_none_or(|t| *t == who)).map(|q| q.event).collect();
            if events.is_empty() {
                continue;
            }
            return Some((events, at));
        }
    }

    /// Whether the control a press is down on still contains `pos` (true when none is known).
    fn still_over(&self, ctx: &egui::Context, pos: Pos2) -> bool {
        ctx.dragged_id().is_some() || self.pressed.is_none_or(|r| r.contains(pos))
    }

    /// At the end of a pass (its widgets current): where the pressed control is now.
    fn note_pressed(&mut self, ctx: &egui::Context) {
        if !self.held {
            self.pressed = None;
            return;
        }
        self.pressed = self
            .pressed_under
            .iter()
            .filter_map(|id| ctx.read_response(*id))
            .filter(|r| r.is_pointer_button_down_on() && r.sense.senses_click() && r.enabled())
            .min_by(|a, b| a.interact_rect.area().total_cmp(&b.interact_rect.area()))
            .map(|r| r.interact_rect);
    }
}

/// The plugin that hands each pass its segment.
struct Deliver {
    q: Shared,
}

impl egui::Plugin for Deliver {
    fn debug_name(&self) -> &'static str {
        "hird-input-queue"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let mut q = self.q.lock().expect("the input queue");
        let frame = ctx.cumulative_frame_nr();
        let first = q.frame != Some(frame);
        q.frame = Some(frame);
        q.press_this_pass = false;
        q.delivered = false;
        q.owner_change = false;
        let now = input.time;
        if first {
            q.wall = now;
            q.started = Some(std::time::Instant::now());
            q.advance = false;
            let old = matches!((now, q.items.front().and_then(|i| i.at)), (Some(n), Some(o)) if n - o > BOUND_AGE);
            if old || q.items.len() > BOUND_LEN {
                let t = now.unwrap_or_else(|| ctx.input(|i| i.time));
                q.bound(ctx, t);
            }
        }
        // A frame's first pass takes the next segment, later passes only when catching up —
        // and never right after a pass whose effects have not shown yet: that pass settles.
        let may = std::mem::take(&mut q.advance) || first;
        q.settling = may && q.must_settle();
        let delivered = if may && !q.settling { q.next(ctx, now) } else { None };
        // While input waits, egui keeps the window size that input was made in.
        if !q.items.is_empty() || delivered.is_some() {
            if let Some(r) = q.size_now() {
                input.screen_rect = Some(r);
            }
        } else {
            q.sizes.clear();
            q.size = input.screen_rect;
        }
        // egui's clock: a segment carries its capture time; while input waits, every pass
        // keeps the clock where the input is (it never moves backwards); with none waiting,
        // the window's own time.
        if let Some(now) = now {
            let clock = q.clock.unwrap_or(now);
            let t = match &delivered {
                Some((_, Some(at))) => at.max(clock),
                _ if !q.items.is_empty() || delivered.is_some() => clock,
                _ => now.max(clock),
            };
            input.time = Some(t);
            q.clock = Some(t);
        }
        if let Some((events, at)) = delivered {
            if let Some((now, at)) = now.zip(at) {
                q.max_age = q.max_age.max(now - at);
            }
            input.events = events;
            q.delivered = true;
        }
        if q.row_press {
            if input.events.contains(&Event::WindowFocused(false)) {
                input.events.push(Event::PointerGone);
            }
            // egui latches these options when it processes this pass's input.
            q.restore_click_duration = Some(ctx.options_mut(|o| {
                std::mem::replace(&mut o.input_options.max_click_duration, f64::INFINITY)
            }));
        }
        drop(q);
        crate::timeline::route_wheel(ctx, input);
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let mut q = self.q.lock().expect("the input queue");
        if let Some(duration) = q.restore_click_duration.take() {
            let ctx = ui.ctx();
            ctx.options_mut(|o| o.input_options.max_click_duration = duration);
            if ctx.input(|i| i.pointer.latest_pos().is_none()) {
                // PointerGone alone deliberately keeps an egui drag alive.
                ctx.stop_dragging();
                q.row_press = false;
                q.held = false;
                q.pressed_under.clear();
            } else if ctx.input(|i| !i.pointer.primary_down()) {
                q.row_press = false;
            }
        }
        if q.press_this_pass {
            q.pressed_under = ui.ctx().interaction_snapshot(|s| s.contains_pointer.iter().copied().collect());
        }
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut q = self.q.lock().expect("the input queue");
        q.note_pressed(&ctx);
        q.presented = crate::ux_dialog::drawn_top(&ctx);
        q.unsettled = match (q.delivered, q.owner_change) {
            (false, _) => Settle::Settled,
            (true, false) => Settle::Input,
            (true, true) => Settle::Owner,
        };
        if q.items.is_empty() {
            // An ownership change is presented settled (the dialog a click opened, the focus a
            // closing gave back) — so a key pressed after this frame is captured under what it
            // did, not under what it replaced.
            if q.unsettled == Settle::Owner && ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get()) {
                ctx.request_discard("input: the window settles what the input did");
            }
            return;
        }
        let behind = match (q.wall, q.items.front().and_then(|i| i.at)) {
            (Some(now), Some(oldest)) => now - oldest > CATCH_UP_AGE,
            _ => false,
        };
        let passes = ctx.options(|o| o.max_passes.get());
        let in_budget = q.started.is_some_and(|s| s.elapsed() < CATCH_UP_BUDGET);
        #[cfg(test)]
        let in_budget = in_budget || q.disregard_wall_budget;
        let more = ctx.current_pass_index() + 1 < passes;
        if q.must_settle() {
            // One pass without input, so the next segment meets what this one did.
            if more && in_budget {
                q.advance = true;
                ctx.request_discard("input: the window settles before the next input");
            } else {
                ctx.request_repaint();
            }
        } else if in_budget && (q.settling || behind) && more {
            // A settling pass is followed at once by the input it held (it only had to let
            // the last input's effects show); past the catch-up age, the queue continues.
            q.advance = true;
            ctx.request_discard("input: catching up on the queue");
        } else {
            ctx.request_repaint();
        }
    }
}

/// The pause notice: shown for [`NOTICE_FOR`] after the bound discarded input — a quiet line
/// at the window's foot, not interactive (no stale click can reach it), announced politely.
pub(crate) fn notice(ctx: &egui::Context, p: &crate::theme::Palette) {
    let Some(at) = on(ctx).lock().expect("the input queue").discarded_at else { return };
    let now = ctx.input(|i| i.time);
    if now - at > NOTICE_FOR {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64((NOTICE_FOR - (now - at)).max(0.05)));
    egui::Area::new(Id::unique("input-pause-notice")).order(egui::Order::Foreground).interactable(false).anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -8.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(p.bg).show(ui, |ui| {
            let r = ui.label(egui::RichText::new(PAUSE_NOTICE).font(crate::theme::ui(crate::theme::size::SMALL)).color(p.text2));
            ui.ctx().accesskit_node_builder(r.id, |b| {
                b.set_live(egui::accesskit::Live::Polite);
            });
            crate::anchors::record(ui.ctx(), "window.pause-notice", crate::anchors::Anchor { visual: r.rect, hit: None, text: Some(r.rect) });
        });
    });
}

pub(crate) const PAUSE_NOTICE: &str = "Some input was skipped during the pause";

#[cfg(all(test, feature = "desktop"))]
#[test]
fn a_press_or_held_key_from_the_saved_shell_does_not_reach_the_fresh_shell() {
    let ctx = egui::Context::default();
    let mut queue = InputQueue::default();
    let pos = egui::pos2(40.0, 40.0);
    let button = |pressed| Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
    };
    let enter = |pressed| Event::Key {
        key: Key::Enter, physical_key: None, pressed, repeat: pressed, modifiers: Modifiers::NONE,
    };
    queue.push([(button(true), None), (enter(true), None)], Some(0.1), None, None, None);
    assert!(queue.next(&ctx, Some(0.1)).is_some());
    assert!(queue.held);

    queue.expire_startup_input();
    queue.push([(button(false), None), (enter(true), None)], Some(0.2), None, None, None);
    assert!(queue.next(&ctx, Some(0.2)).is_none());
    assert!(queue.is_empty());

    queue.push([(enter(false), None), (button(true), None)], Some(0.3), None, None, None);
    let _ = queue.next(&ctx, Some(0.3));
    let (events, _) = queue.next(&ctx, Some(0.3)).unwrap();
    assert_eq!(events, [button(true)]);
}
