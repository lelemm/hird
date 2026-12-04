//! Review 2, after round 18 — the differential input harness.
//!
//! The ground truth is **one event per frame**: what a window fast enough to paint after
//! every input would do. Each trace is a timestamped stream of raw input (and of the app-side
//! events a trace needs: a clipboard reply, a hub update), run once as the ground truth and
//! then under paint schedules a real window meets: a frame every 16.7 ms, every 50 ms, a
//! 250 ms stall, the window hidden for 1 s. A schedule delivers, in each frame, the events
//! that arrived since the previous one, with the frame's single timestamp (as eframe does).
//! Each run is compared with the ground truth: the hub requests (operation ids aside), the
//! drafts and fields, the open dialogs, the terminal bytes, the selection, the focus — and the
//! widgets egui recorded as clicked. Positions are resolved once, in the ground truth run, at
//! the moment each event is delivered there; every other run replays the same coordinates.
//!
//! The traces are the reviewer's reproductions from rounds 9–18 plus the consult's list.
//! `cargo test -p yaac-app --lib input_traces -- --ignored --nocapture` prints the table.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use super::*;

/// Trace time 0, in seconds of egui time (well after any setup frame's clock).
const T0: f64 = 100.0;
const FRAME_MS: f64 = 1000.0 / 60.0;
/// Frames after the last event, in every run, for animations and replies to settle.
const SETTLE_MS: f64 = 700.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Schedule {
    /// A frame every 16.7 ms.
    EveryFrame,
    /// A frame every 50 ms.
    EveryThird,
    /// A frame every 16.7 ms, but none for the first 250 ms of the trace.
    Stall250,
    /// A frame every 16.7 ms, the window hidden (logic only) for the first second.
    Hidden1s,
}

const SCHEDULES: [Schedule; 4] = [Schedule::EveryFrame, Schedule::EveryThird, Schedule::Stall250, Schedule::Hidden1s];

type Find = Rc<dyn Fn(&egui::Context, &YaacApp) -> egui::Pos2>;

/// Where a pointer event happens, resolved in the ground truth run when it is delivered.
#[derive(Clone)]
struct At(Find);

fn at(f: impl Fn(&egui::Context, &YaacApp) -> egui::Pos2 + 'static) -> At {
    At(Rc::new(f))
}

fn p(x: f32, y: f32) -> At {
    at(move |_, _| egui::pos2(x, y))
}

fn p_(x: f32, y: f32) -> At {
    p(x, y)
}

impl At {
    /// With no dialog, every dialog part is the scrim's corner (the generator's convention).
    fn or_part(self, _p: Part) -> At {
        self
    }
}

fn anchor(name: &'static str) -> At {
    at(move |ctx, _| crate::anchors::snapshot(ctx).get(name).map(|a| a.visual.center()).unwrap_or_else(|| panic!("{name} is drawn")))
}

fn part(dialog: &'static str, part: &'static str) -> At {
    at(move |ctx, _| crate::ux_dialog::part_rect(ctx, dialog, part).map(|r| r.center()).unwrap_or_else(|| panic!("{dialog}.{part} is drawn")))
}

fn composer() -> At {
    at(|ctx, app| {
        let d = app.client.state.selected_thread().cloned().map(DraftRef::Thread).expect("a thread");
        ctx.read_response(crate::composer::composer_id(&d)).map(|r| r.rect.center()).expect("the composer")
    })
}

fn search() -> At {
    at(|ctx, _| ctx.read_response(crate::sidebar::search_field_id()).map(|r| r.rect.center()).expect("Search"))
}

fn row(key: ThreadKey) -> At {
    at(move |_, app| app.ui.list_rows.iter().find(|(k, _)| *k == key).map(|(_, r)| r.center()).unwrap_or_else(|| panic!("{key:?}'s row is drawn")))
}

fn offset(a: At, dx: f32, dy: f32) -> At {
    at(move |ctx, app| (a.0)(ctx, app) + egui::vec2(dx, dy))
}

type AppStep = Rc<dyn Fn(&mut YaacApp)>;
type Size = Rc<dyn Fn(&egui::Context, &YaacApp) -> egui::Vec2>;
type Cond = Rc<dyn Fn(&mut YaacApp) -> bool>;

/// One step of a trace.
#[derive(Clone)]
enum Step {
    Move(At),
    /// A primary press or release (with the modifiers held then).
    Down(At),
    Up(At),
    Button(At, egui::PointerButton, bool),
    Key(Key, Modifiers, bool),
    Repeat(Key, Modifiers),
    Mods(Modifiers),
    Text(&'static str),
    Ime(egui::ImeEvent),
    Wheel(f32),
    /// An assistive Click on a published node.
    Assist(egui::Id),
    /// A raw event (an OS clipboard reply, a touch packet).
    Raw(egui::Event),
    TouchStart(At),
    TouchEnd(At),
    TouchCancel(At),
    Resize(Size),
    /// Remembers where `At` is now, under a name (`marked`): a target the user saw before an
    /// earlier step changed the window.
    Mark(&'static str, At),
    /// The clipboard worker answers the oldest paste request with this text — once there is
    /// one (a reply never precedes its request).
    Answer(&'static str),
    /// Something that happens to the app, not through input: a clipboard worker's reply, a
    /// hub update. Applied before the frame that follows it.
    App(AppStep),
    /// Something the app does once a condition holds (tried before every frame from its time
    /// on, until it returns true): an opening that follows another's closing.
    When(Cond),
}

struct Trace {
    name: &'static str,
    setup: fn(&egui::Context, &mut YaacApp),
    steps: Vec<(f64, Step)>,
    /// The window's pass limit, if not the app's own.
    passes: Option<usize>,
}

/// A resolved step: what every run replays.
#[derive(Clone)]
enum Concrete {
    Events(Vec<egui::Event>),
    App(AppStep),
    Resize(egui::Vec2),
    Answer(&'static str),
    When(Cond),
}

/// What a run leaves behind.
#[derive(Clone, Debug, PartialEq)]
struct Obs {
    requests: Vec<String>,
    selected: Option<ThreadKey>,
    drafts: Vec<(String, String)>,
    search: String,
    dialogs: Vec<String>,
    terminals: Vec<(u64, String, bool, bool)>,
    inbox: Vec<String>,
    rows: usize,
    tabs: Vec<(String, u64)>,
    keys: String,
    pastes: (usize, bool),
    focus: Option<egui::Id>,
}

#[derive(Clone, Debug)]
struct Run {
    obs: Obs,
    clicked: Vec<egui::Id>,
    max_age_ms: f64,
    /// The pause notice was raised (the bound discarded input).
    notice: bool,
    /// Frames after the last event until the input queue was empty.
    drain_frames: usize,
    /// The events the queue expired with the dialog opening they were captured under (each
    /// with how many equal events came before it).
    expired: Vec<(egui::Event, usize)>,
}

/// Long text, briefly: its length and ends.
fn brief(t: &str) -> String {
    if t.chars().count() <= 200 {
        return t.to_owned();
    }
    let head: String = t.chars().take(6).collect();
    let tail: String = t.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}…{tail} ({} chars)", t.chars().count())
}

/// Requests that only read or report what is on screen: their count follows the frame count.
fn refresh(method: &str) -> bool {
    ["hub/drafts/put", "hub/notifications/", "hub/view/", "forge/", "mesh/budget", "provider/list", "project/list", "thread/sync", "discovery/", "hub/rateLimits/", "thread/read", "thread/subscribe", "thread/unsubscribe", "thread/history"].iter().any(|p| method.starts_with(p))
}

fn observe(ctx: &egui::Context, app: &YaacApp, skip: usize) -> Obs {
    let requests = app.demo.as_ref().map(|d| d.requests()).unwrap_or_default().into_iter().skip(skip).filter(|(_, m, _)| !refresh(m)).map(|(_, m, mut v)| {
        if let Some(o) = v.as_object_mut() {
            o.remove("opId");
        }
        format!("{m} {}", brief(&v.to_string()))
    }).collect();
    let mut drafts: Vec<(String, String)> = app.client.state.drafts.iter().filter(|(_, d)| !d.text.is_empty() || !d.attachments.is_empty()).map(|(k, d)| (k.thread.as_str().to_owned(), format!("{} +{}", brief(&d.text), d.attachments.len()))).collect();
    drafts.sort();
    let mut dialogs = Vec::new();
    if let Some(d) = &app.ui.delete {
        dialogs.push(format!("delete {d:?}"));
    }
    if let Some((k, t)) = &app.ui.rename {
        dialogs.push(format!("rename {k:?} {t:?}"));
    }
    if app.ui.quit_confirm {
        dialogs.push("quit".into());
    }
    if let Some(m) = &app.ui.mute {
        dialogs.push(format!("mute {m:?}"));
    }
    if app.files.large_paste.is_some() {
        dialogs.push("long paste".into());
    }
    if app.updater.notice.is_some() {
        dialogs.push("update notice".into());
    }
    if let Some(i) = &app.ui.inbox_dialog {
        dialogs.push(format!("inbox {i:?}"));
    }
    if app.ui.commander.is_some() {
        dialogs.push("commander".into());
    }
    if let Some(m) = &app.ui.menu {
        dialogs.push(format!("menu {m:?}"));
    }
    if app.ui.settings {
        dialogs.push(format!("settings {:?}", app.ui.settings_page));
    }
    if let Some(r) = &app.browsers.terms.renaming {
        dialogs.push(format!("tab rename {}", r.session));
    }
    let terminals = app.browsers.terms.session_ids().into_iter().map(|s| {
        let t = app.browsers.terms.get(s).expect("a session");
        (s, String::from_utf8_lossy(&t.typed_log).into_owned(), app.browsers.terms.asks_paste(s), app.client.state.selected_thread().is_some_and(|k| app.browsers.terms.panel_open(k)))
    }).collect();
    let inbox = app.client.state.inbox.answers.iter().map(|((_, r), a)| format!("{r:?} {}", a.summary)).collect();
    let mut tabs: Vec<(String, u64)> = app.browsers.areas.iter().map(|(k, a)| (format!("{k:?}"), a.active)).collect();
    tabs.sort();
    Obs {
        requests,
        selected: app.client.state.selected_thread().cloned(),
        drafts,
        search: app.ui.search.clone(),
        dialogs,
        terminals,
        inbox,
        rows: app.ui.list_sel.len(),
        tabs,
        keys: format!("{:?} {:?} {:?}", app.ui.bindings, app.ui.set.keys.recording, app.ui.set.keys.conflict),
        pastes: (app.ui.os_pastes.len(), app.files.held_pastes.as_ref().is_some_and(|h| !h.is_empty())),
        focus: ctx.memory(|m| m.focused()),
    }
}

/// The window under test: a context, the app, the clicked-widget recorder, and eframe's
/// input carried over a hidden frame.
struct Window {
    ctx: egui::Context,
    app: YaacApp,
    size: egui::Vec2,
    pending: Option<egui::RawInput>,
    clicked: Arc<Mutex<Vec<egui::Id>>>,
    /// The requests the setup sent.
    skip: usize,
    /// Clipboard answers waiting for their request.
    answers: std::collections::VecDeque<&'static str>,
    /// Conditions waiting to hold.
    whens: Vec<Cond>,
}

impl Window {
    fn new(trace: &Trace) -> Self {
        let ctx = egui::Context::default();
        crate::anchors::enable(true);
        let mut app = demo_app(&ctx);
        reveal_dialog_rows(&mut app);
        crate::input_queue::on(&ctx).lock().expect("the input queue").disregard_wall_budget = true;
        (trace.setup)(&ctx, &mut app);
        if let Some(n) = trace.passes {
            ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(n).expect("a pass"));
        }
        let clicked = Arc::new(Mutex::new(Vec::new()));
        let rec = clicked.clone();
        ctx.on_begin_pass("input-traces", Arc::new(move |ui: &mut egui::Ui| {
            if let Some(id) = ui.ctx().interaction_snapshot(|s| s.clicked) {
                rec.lock().expect("recorder").push(id);
            }
        }));
        // The setup's own clicks are not the trace's.
        clicked.lock().expect("recorder").clear();
        let skip = app.demo.as_ref().map_or(0, |d| d.requests().len());
        Self { ctx, app, size: egui::vec2(1400.0, 900.0), pending: None, clicked, skip, answers: Default::default(), whens: Vec::new() }
    }

    /// One frame as eframe runs it: the input carried from hidden frames first, the app's
    /// hook, then `logic` and `ui` (or `logic` alone while hidden, keeping the input).
    fn frame(&mut self, time: f64, events: Vec<egui::Event>, visible: bool) {
        self.frame_painted(time, events, visible);
    }

    /// A frame, returning the text the frame it returns for display paints.
    fn frame_painted(&mut self, time: f64, events: Vec<egui::Event>, visible: bool) -> String {
        let app = &mut self.app;
        self.whens.retain(|w| !w(app));
        if !self.answers.is_empty() && self.app.files.held_pastes.as_ref().is_some_and(|h| !h.is_empty()) {
            let text = self.answers.pop_front().expect("an answer");
            self.app.files.complete_held_paste(crate::files::Clip::Text(text.into()));
        }
        let mut raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)), time: Some(time), events, ..Default::default() };
        if let Some(mut carried) = self.pending.take() {
            carried.append(raw);
            raw = carried;
            raw.time = Some(time);
        }
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut raw);
        let mut frame = eframe::Frame::_new_kittest();
        if visible {
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                eframe::App::logic(app, ui.ctx(), &mut frame);
                eframe::App::ui(app, ui, &mut frame);
            });
            out.textures_delta.clear();
            fn texts(shape: &egui::Shape, into: &mut String) {
                match shape {
                    egui::Shape::Text(t) => {
                        into.push_str(t.galley.text());
                        into.push('\n');
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, into)),
                    _ => {}
                }
            }
            let mut painted = String::new();
            for c in &out.shapes {
                texts(&c.shape, &mut painted);
            }
            painted
        } else {
            let app = &mut self.app;
            let _ = self.ctx.run_logic(&raw, |ctx| eframe::App::logic(app, ctx, &mut frame));
            self.pending = Some(raw);
            String::new()
        }
    }

    fn observe_now(&self) -> Obs {
        observe(&self.ctx, &self.app, self.skip)
    }

    fn queued(&self) -> usize {
        crate::input_queue::on(&self.ctx).lock().expect("the input queue").len()
    }

    fn finish(self, max_age_ms: f64, drain_frames: usize) -> Run {
        let clicked = self.clicked.lock().expect("recorder").clone();
        let (age, notice, expired) = {
            let q = crate::input_queue::on(&self.ctx);
            let q = q.lock().expect("the input queue");
            (q.max_age * 1000.0, q.discarded_at.is_some(), q.expired.clone())
        };
        Run { obs: observe(&self.ctx, &self.app, self.skip), clicked, max_age_ms: max_age_ms.max(age), notice, drain_frames, expired }
    }
}

/// The events one step stands for, its positions resolved now.
fn resolve(step: &Step, w: &Window, mods: &mut Modifiers) -> Concrete {
    let pos = |a: &At| (a.0)(&w.ctx, &w.app);
    let button = |a: &At, b: egui::PointerButton, pressed: bool, m: Modifiers| egui::Event::PointerButton { pos: pos(a), button: b, pressed, modifiers: m };
    let touch = |a: &At, phase: egui::TouchPhase| egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: pos(a), force: None };
    Concrete::Events(match step {
        Step::Move(a) => vec![egui::Event::PointerMoved(pos(a))],
        Step::Down(a) => vec![button(a, egui::PointerButton::Primary, true, *mods)],
        Step::Up(a) => vec![button(a, egui::PointerButton::Primary, false, *mods)],
        Step::Button(a, b, pressed) => vec![button(a, *b, *pressed, *mods)],
        Step::Key(k, m, pressed) => vec![egui::Event::Key { key: *k, physical_key: None, pressed: *pressed, repeat: false, modifiers: *m }],
        Step::Repeat(k, m) => vec![egui::Event::Key { key: *k, physical_key: None, pressed: true, repeat: true, modifiers: *m }],
        Step::Mods(m) => {
            *mods = *m;
            vec![egui::Event::ModifiersChanged(*m)]
        }
        Step::Text(t) => vec![egui::Event::Text((*t).into())],
        Step::Ime(e) => vec![egui::Event::Ime(e.clone())],
        Step::Wheel(dy) => vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, *dy), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: *mods }],
        Step::Assist(id) => vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action: egui::accesskit::Action::Click, target_tree: egui::accesskit::TreeId::ROOT, target_node: id.accesskit_id(), data: None })],
        Step::Raw(e) => vec![e.clone()],
        // As egui-winit translates a touch: the touch, then the emulated pointer.
        Step::TouchStart(a) => vec![touch(a, egui::TouchPhase::Start), egui::Event::PointerMoved(pos(a)), button(a, egui::PointerButton::Primary, true, *mods)],
        Step::TouchEnd(a) => vec![touch(a, egui::TouchPhase::End), button(a, egui::PointerButton::Primary, false, *mods), egui::Event::PointerGone],
        Step::TouchCancel(a) => vec![touch(a, egui::TouchPhase::Cancel), egui::Event::PointerGone],
        Step::Resize(f) => return Concrete::Resize(f(&w.ctx, &w.app)),
        Step::Mark(name, a) => {
            let at = pos(a);
            w.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(*name), at));
            return Concrete::Events(Vec::new());
        }
        Step::App(f) => return Concrete::App(f.clone()),
        Step::Answer(t) => return Concrete::Answer(t),
        Step::When(f) => return Concrete::When(f.clone()),
    })
}

/// A fast window paints between events too: a frame every 16.7 ms from `from` until `to`.
fn idle_until(w: &mut Window, from: f64, to: f64) {
    let mut t = from + FRAME_MS;
    while t < to {
        w.frame(T0 + t / 1000.0, Vec::new(), true);
        t += FRAME_MS;
    }
}

/// The ground truth: each step in a frame of its own, at its own time. Returns the run and
/// the resolved steps.
fn truth(trace: &Trace) -> (Run, Vec<(f64, Concrete)>) {
    let mut w = Window::new(trace);
    let mut mods = Modifiers::NONE;
    let mut resolved = Vec::new();
    let mut last = trace.steps.first().map_or(0.0, |(t, _)| *t);
    for (t, step) in &trace.steps {
        idle_until(&mut w, last, *t);
        let c = resolve(step, &w, &mut mods);
        let time = T0 + t / 1000.0;
        match &c {
            Concrete::Events(e) => w.frame(time, e.clone(), true),
            Concrete::App(f) => {
                f(&mut w.app);
                w.frame(time, Vec::new(), true);
            }
            Concrete::Resize(s) => {
                w.size = *s;
                w.frame(time, Vec::new(), true);
            }
            Concrete::Answer(a) => {
                w.answers.push_back(a);
                w.frame(time, Vec::new(), true);
            }
            Concrete::When(f) => {
                w.whens.push(f.clone());
                w.frame(time, Vec::new(), true);
            }
        }
        resolved.push((*t, c));
        last = *t;
    }
    let mut t = last + FRAME_MS;
    while t <= last + SETTLE_MS {
        w.frame(T0 + t / 1000.0, Vec::new(), true);
        t += FRAME_MS;
    }
    (w.finish(0.0, 0), resolved)
}

/// What the hard bound keeps of input that waited past it (the window hidden): moves, text,
/// IME, modifier changes and plain keys; never a pointer button, a wheel, an activation key
/// or an assistive action.
fn bounded(resolved: &[(f64, Concrete)]) -> Vec<(f64, Concrete)> {
    let activation = |k: &Key, m: &Modifiers| matches!(k, Key::Enter | Key::Space | Key::Escape | Key::Tab | Key::Delete | Key::Backspace | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight) || m.ctrl || m.alt || m.command || m.mac_cmd || format!("{k:?}").starts_with('F');
    resolved.iter().map(|(t, c)| (*t, match c {
        Concrete::Events(e) => Concrete::Events(e.iter().filter(|e| match e {
            egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. } | egui::Event::AccessKitActionRequest(_) | egui::Event::Touch { .. } => false,
            egui::Event::Key { key, modifiers, .. } => !activation(key, modifiers),
            _ => true,
        }).cloned().collect()),
        other => other.clone(),
    })).collect()
}

/// One event per frame over already resolved steps (the oracle for the bound).
fn truth_of(trace: &Trace, resolved: &[(f64, Concrete)]) -> Run {
    let mut w = Window::new(trace);
    let mut last = resolved.first().map_or(0.0, |(t, _)| *t);
    for (t, c) in resolved {
        idle_until(&mut w, last, *t);
        let time = T0 + t / 1000.0;
        match c {
            Concrete::Events(e) => w.frame(time, e.clone(), true),
            Concrete::App(f) => {
                f(&mut w.app);
                w.frame(time, Vec::new(), true);
            }
            Concrete::Resize(s) => {
                w.size = *s;
                w.frame(time, Vec::new(), true);
            }
            Concrete::Answer(a) => {
                w.answers.push_back(a);
                w.frame(time, Vec::new(), true);
            }
            Concrete::When(f) => {
                w.whens.push(f.clone());
                w.frame(time, Vec::new(), true);
            }
        }
        last = *t;
    }
    let mut t = last + FRAME_MS;
    while t <= last + SETTLE_MS + 1000.0 {
        w.frame(T0 + t / 1000.0, Vec::new(), true);
        t += FRAME_MS;
    }
    w.finish(0.0, 0)
}

/// The trace without the events a run's queue expired: each the `nth` event equal to it.
fn without(resolved: &[(f64, Concrete)], expired: &[(egui::Event, usize)]) -> Vec<(f64, Concrete)> {
    let mut drop: Vec<(usize, usize)> = Vec::new();
    for (e, nth) in expired {
        let mut seen = 0;
        'find: for (i, (_, c)) in resolved.iter().enumerate() {
            if let Concrete::Events(evs) = c {
                for (j, x) in evs.iter().enumerate() {
                    if x == e {
                        if seen == *nth {
                            drop.push((i, j));
                            break 'find;
                        }
                        seen += 1;
                    }
                }
            }
        }
    }
    resolved
        .iter()
        .enumerate()
        .map(|(i, (t, c))| {
            (*t, match c {
                Concrete::Events(evs) => Concrete::Events(evs.iter().enumerate().filter(|(j, _)| !drop.contains(&(i, *j))).map(|(_, e)| e.clone()).collect()),
                other => other.clone(),
            })
        })
        .collect()
}

/// The frames a schedule runs over a trace ending at `last` ms: (time ms, visible).
fn frames(schedule: Schedule, first: f64, last: f64) -> Vec<(f64, bool)> {
    let period = if schedule == Schedule::EveryThird { 50.0 } else { FRAME_MS };
    let mut out = Vec::new();
    // The grid starts with the first event (nothing is painted between the setup and it).
    let mut t = first;
    let end = last + SETTLE_MS + if schedule == Schedule::Hidden1s { 1000.0 } else { 0.0 };
    while t <= end {
        let into = t - first;
        match schedule {
            Schedule::Stall250 if (0.0..250.0).contains(&into) => {}
            Schedule::Hidden1s if (0.0..1000.0).contains(&into) => out.push((t, false)),
            _ => out.push((t, true)),
        }
        t += period;
    }
    out
}

/// A run of the resolved steps under `schedule`: each frame takes what arrived since the
/// previous one.
fn replay(trace: &Trace, resolved: &[(f64, Concrete)], schedule: Schedule) -> Run {
    let mut w = Window::new(trace);
    let first = resolved.first().map_or(0.0, |(t, _)| *t);
    let last = resolved.last().map_or(0.0, |(t, _)| *t);
    let mut next = 0;
    let mut waiting: Vec<f64> = Vec::new();
    let mut max_age: f64 = 0.0;
    let mut drain = 0;
    for (t, visible) in frames(schedule, first, last) {
        let mut events = Vec::new();
        while next < resolved.len() && resolved[next].0 <= t {
            let (at, c) = &resolved[next];
            match c {
                Concrete::Events(e) => {
                    events.extend(e.iter().cloned());
                    waiting.push(*at);
                }
                Concrete::App(f) => f(&mut w.app),
                Concrete::Resize(s) => w.size = *s,
                Concrete::Answer(a) => w.answers.push_back(a),
                Concrete::When(f) => w.whens.push(f.clone()),
            }
            next += 1;
        }
        w.frame(T0 + t / 1000.0, events, visible);
        if visible && next == resolved.len() && w.queued() > 0 {
            drain += 1;
        }
        // Before the queue, a visible frame took its whole batch: its age is its wait.
        if visible && w.queued() == 0 {
            for at in waiting.drain(..) {
                max_age = max_age.max(t - at);
            }
        }
        if w.queued() > 0 {
            waiting.clear();
        }
    }
    w.finish(max_age, drain)
}

/// Where a run differs from the ground truth: the fields, briefly.
fn differences(truth: &Run, run: &Run) -> Vec<String> {
    let (a, b) = (&truth.obs, &run.obs);
    let mut out = Vec::new();
    macro_rules! field {
        ($f:ident) => {
            if a.$f != b.$f {
                out.push(format!("{}: {:?} ≠ {:?}", stringify!($f), b.$f, a.$f));
            }
        };
    }
    field!(requests);
    field!(selected);
    field!(drafts);
    field!(search);
    field!(dialogs);
    field!(terminals);
    field!(inbox);
    field!(rows);
    field!(tabs);
    field!(keys);
    field!(pastes);
    field!(focus);
    if truth.clicked != run.clicked {
        out.push(format!("clicked: {:?} ≠ {:?}", run.clicked, truth.clicked));
    }
    out
}

// --- Building traces -------------------------------------------------------------------------

type Steps = Vec<(f64, Step)>;

/// A whole click at `t` (press 2 ms later, release 4 ms later): one frame's worth.
fn whole(t: f64, a: At) -> Steps {
    vec![(t, Step::Move(a)), (t + 2.0, Step::Down(here())), (t + 4.0, Step::Up(here()))]
}

/// A human click: press at `t`, release `hold` ms later.
fn click_held(t: f64, a: At, hold: f64) -> Steps {
    vec![(t, Step::Move(a)), (t + 1.0, Step::Down(here())), (t + hold, Step::Up(here()))]
}

/// A key pressed at `t` and released 3 ms later.
fn tap(t: f64, k: Key, m: Modifiers) -> Steps {
    vec![(t, Step::Key(k, m, true)), (t + 3.0, Step::Key(k, m, false))]
}

fn cat(parts: Vec<Steps>) -> Steps {
    let mut s: Steps = parts.into_iter().flatten().collect();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    s
}

fn answer(text: &'static str) -> Step {
    Step::Answer(text)
}

fn esc(t: f64) -> Steps {
    tap(t, Key::Escape, Modifiers::NONE)
}

fn ctrl(t: f64, k: Key) -> Steps {
    tap(t, k, CTRL)
}

fn node(dialog: &str, action: &str) -> egui::Id {
    egui::Id::unique(("ux-dialog", dialog)).with(format!("action.{action}").as_str())
}

fn approval(decision: &'static str) -> At {
    at(move |ctx, _| {
        let name = format!("transcript.card.r-fix.approval:{decision}");
        crate::anchors::snapshot(ctx).get(&name).map(|a| a.visual.center()).unwrap_or_else(|| panic!("{name} is drawn"))
    })
}

// --- Setups ------------------------------------------------------------------------------------

fn fix_open(ctx: &egui::Context, app: &mut YaacApp) {
    composer_and_search(ctx, app);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn fix_typing(ctx: &egui::Context, app: &mut YaacApp) {
    let (_, composer, _) = composer_and_search(ctx, app);
    click(ctx, app, composer);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn delete_open(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::Delete);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn rename_with_title(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::Rename);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn quit_over_rename(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::QuitOverRename);
}

fn mute_calendar(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::MuteCalendar);
}

fn paste_question(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::PasteQuestion);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn held_rename(ctx: &egui::Context, app: &mut YaacApp) {
    held_paste_fixture(ctx, app);
    rename_open(ctx, app);
}

fn hidden_paste(ctx: &egui::Context, app: &mut YaacApp) {
    hidden_paste_on_fix(ctx, app);
}

fn terminal_search_focused(ctx: &egui::Context, app: &mut YaacApp) {
    terminal_open_on_fix(ctx, app);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn two_tab_sets(ctx: &egui::Context, app: &mut YaacApp) {
    for key in [threads::fix(), threads::parser()] {
        let first = app.browsers.insert(&key);
        app.browsers.insert(&key);
        app.browsers.select(&key, first);
        app.browsers.set_full_screen(&key, true);
    }
    app.apply(vec![Action::Open(threads::fix())]);
    keys(ctx, app, vec![]);
    keys(ctx, app, vec![]);
}

fn recorder_armed(ctx: &egui::Context, app: &mut YaacApp) {
    recording_commander(ctx, app);
}

fn recorder_scrolled_away(ctx: &egui::Context, app: &mut YaacApp) {
    recording_commander(ctx, app);
    crate::ux_side::request_scroll(ctx, "settings.scroll", 3000.0);
    for _ in 0..3 {
        raw(ctx, app, vec![]);
    }
}

fn outstanding_os_paste(ctx: &egui::Context, app: &mut YaacApp) {
    let (_, composer, _) = held_paste_fixture(ctx, app);
    click(ctx, app, composer);
    raw(ctx, app, vec![press(Key::V, CTRL)]);
    app.files.complete_held_paste(crate::files::Clip::Nothing);
    app.pump_files();
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn long_paste_up(ctx: &egui::Context, app: &mut YaacApp) {
    long_paste_prompt(ctx, app);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn long_paste_over_selection(ctx: &egui::Context, app: &mut YaacApp) {
    let (d, composer, _) = held_paste_fixture(ctx, app);
    click(ctx, app, composer);
    raw(ctx, app, vec![egui::Event::Text("abcd".into())]);
    let id = crate::composer::composer_id(&d);
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(2), egui::text::CCursor::new(3))));
    state.store(ctx, id);
    raw(ctx, app, vec![press(Key::V, CTRL)]);
    answer_paste(ctx, app, &"x".repeat(65_552));
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn parser_menu_open(ctx: &egui::Context, app: &mut YaacApp) {
    app.apply(vec![Action::Open(threads::fix())]);
    keys(ctx, app, vec![]);
    keys(ctx, app, vec![]);
    click_row(ctx, app, &threads::parser(), egui::PointerButton::Secondary, Modifiers::NONE);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn search_alpha_beta(ctx: &egui::Context, app: &mut YaacApp) {
    let (_, _, s) = composer_and_search(ctx, app);
    let r = ctx.read_response(crate::sidebar::search_field_id()).expect("Search").rect;
    click(ctx, app, egui::pos2(r.left() + 12.0, s.y));
    raw(ctx, app, vec![egui::Event::Text("alpha beta".into())]);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn inbox_many(ctx: &egui::Context, app: &mut YaacApp) {
    open_inbox(app, "Release 2.14", &many_actions(false));
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn commander_over_fix(ctx: &egui::Context, app: &mut YaacApp) {
    fix_open(ctx, app);
    keys(ctx, app, vec![press(Key::Space, CTRL)]);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn commander_filtered_allow(ctx: &egui::Context, app: &mut YaacApp) {
    fix_open(ctx, app);
    // The approval card focused (its first button), then the Commander filtered to it.
    ctx.memory_mut(|m| m.request_focus(egui::Id::NULL));
    app.ui.focus_card = Some("f5".into());
    for _ in 0..3 {
        raw(ctx, app, vec![]);
    }
    keys(ctx, app, vec![press(Key::Space, CTRL)]);
    raw(ctx, app, vec![egui::Event::Text("Allow once".into())]);
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn notice_over_allow_once(ctx: &egui::Context, app: &mut YaacApp) {
    commander_filtered_allow(ctx, app);
    // The update worker's failure notice arrives on its own, over the filtered Commander.
    app.updater.notice = Some("The installer could not be started.".into());
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn shell_line_under_paste_question(ctx: &egui::Context, app: &mut YaacApp) {
    let (sid, grid) = terminal_open_on_fix(ctx, app);
    click(ctx, app, grid);
    raw(ctx, app, vec![egui::Event::Text("echo held".into())]);
    app.browsers.terms.get_mut(sid).expect("the session").paste_confirm = Some("ls\nrm -rf build\n".into());
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

fn handshake_banner(ctx: &egui::Context, app: &mut YaacApp) {
    app.apply(vec![Action::Open(threads::handshake())]);
    app.pump_demo();
    for _ in 0..40 {
        raw(ctx, app, vec![]);
    }
}

// --- The library -------------------------------------------------------------------------------

fn take_over() -> At {
    at(|ctx, _| ctx.read_response(egui::Id::unique(crate::thread::TAKE_OVER_BUTTON)).map(|r| r.rect.center()).expect("Take over"))
}

/// The Commander's first result row.
fn commander_first() -> At {
    at(move |ctx, _| {
        let snap = crate::anchors::snapshot(ctx);
        let list = snap.get("commander").map(|a| a.visual).expect("the Commander");
        snap.iter()
            .filter(|(k, a)| k.starts_with("menu.item.") && list.contains_rect(a.visual))
            .min_by(|a, b| a.1.visual.top().total_cmp(&b.1.visual.top()))
            .map(|(_, a)| a.visual.center())
            .unwrap_or_else(|| panic!("a Commander row: {:?}", snap.keys().collect::<Vec<_>>()))
    })
}

/// Where a `Step::Mark` remembered.
fn marked(name: &'static str) -> At {
    at(move |ctx, _| ctx.data(|d| d.get_temp::<egui::Pos2>(egui::Id::unique(name))).unwrap_or_else(|| panic!("{name} was marked")))
}

/// Where the pointer is now.
fn here() -> At {
    at(|ctx, _| ctx.input(|i| i.pointer.latest_pos()).expect("the pointer"))
}

fn library() -> Vec<Trace> {
    let none = Modifiers::NONE;
    let t = |name, setup, steps| Trace { name, setup, steps, passes: None };
    vec![
        // Round 9: type into one field, then click another.
        t("r09 composer a, then Search b", fix_open, cat(vec![
            click_held(0.0, composer(), 50.0),
            vec![(54.0, Step::Text("a"))],
            click_held(70.0, search(), 50.0),
            vec![(124.0, Step::Text("b"))],
        ])),
        // Round 10: the ten-frame terminal reveal at 20 fps, ending with Ctrl+Down.
        t("r10 terminal reveal at 20 fps then Ctrl+Down", hidden_paste, {
            let right = |t: f64, r| (t, if r { Step::Repeat(Key::ArrowRight, none) } else { Step::Key(Key::ArrowRight, none, true) });
            let term = anchor("composer.controls.terminal");
            cat(vec![
                vec![(0.0, Step::Move(composer())), (1.0, Step::Down(composer())), right(2.0, false)],
                vec![(50.0, Step::Up(composer())), right(100.0, true), (150.0, Step::Down(composer())), right(200.0, true), (250.0, Step::Up(composer())), right(300.0, true)],
                vec![(350.0, Step::Move(term.clone())), (351.0, Step::Down(term.clone())), right(400.0, true)],
                vec![(450.0, Step::Key(Key::ArrowRight, none, false)), (451.0, Step::Up(term)), (452.0, Step::Key(Key::ArrowDown, CTRL, true)), (455.0, Step::Key(Key::ArrowDown, CTRL, false))],
            ])
        }),
        // Round 10: Shift held through a row click, released with a letter right after.
        t("r10 shift-click a row, Shift-up and a letter", fix_open, cat(vec![
            vec![(0.0, Step::Mods(Modifiers::SHIFT)), (1.0, Step::Move(row(threads::parser()))), (20.0, Step::Down(row(threads::parser()))), (80.0, Step::Up(row(threads::parser()))), (82.0, Step::Mods(none)), (84.0, Step::Text("x"))],
        ])),
        // Round 11: three whole click-and-type batches.
        t("r11 click-type composer, Search, composer", fix_open, cat(vec![
            whole(0.0, composer()), vec![(6.0, Step::Text("a"))],
            whole(50.0, search()), vec![(56.0, Step::Text("b"))],
            whole(100.0, composer()), vec![(106.0, Step::Text("c"))],
        ])),
        // Round 11: Ctrl+Tab on the release of a click on parser's row.
        t("r11 Ctrl+Tab on a row's release", two_tab_sets, cat(vec![
            click_held(0.0, row(threads::parser()), 60.0), ctrl(62.0, Key::Tab),
        ])),
        // Round 11 (audit): F2 on the release of a click on parser's row.
        t("r11 F2 on a row's release", fix_open, cat(vec![
            click_held(0.0, row(threads::parser()), 60.0), tap(62.0, Key::F2, none),
        ])),
        // Round 12: a Rename paste, Esc, then a click in the composer / Search before the reply.
        t("r12 Rename paste, Esc, click composer, reply", held_rename, cat(vec![
            ctrl(0.0, Key::V), esc(40.0), click_held(100.0, composer(), 50.0), vec![(250.0, answer("clipboard-probe"))],
        ])),
        t("r12 Rename paste, Esc, click Search, reply", held_rename, cat(vec![
            ctrl(0.0, Key::V), esc(40.0), click_held(100.0, search(), 50.0), vec![(250.0, answer("clipboard-probe"))],
        ])),
        // Round 12: the recorder, Back to threads, then a row menu's Delete… with Backspace.
        t("r12 recorder, Back, row menu Delete with Backspace", recorder_armed, cat(vec![
            click_held(0.0, anchor("settings.back"), 50.0),
            vec![(150.0, Step::Move(row(threads::parser()))), (151.0, Step::Button(row(threads::parser()), egui::PointerButton::Secondary, true)), (200.0, Step::Button(row(threads::parser()), egui::PointerButton::Secondary, false))],
            click_held(300.0, anchor("menu.item.delete"), 50.0), tap(352.0, Key::Backspace, none),
        ])),
        // Round 12: a press in the terminal grid released with Ctrl+Down.
        t("r12 terminal focusing release with Ctrl+Down", terminal_search_focused, cat(vec![
            click_held(0.0, at(|ctx, app| {
                let s = app.browsers.terms.session_ids()[0];
                ctx.read_response(crate::terminal_ui::widget_id(s)).map(|r| r.rect.center()).expect("the grid")
            }), 50.0),
            ctrl(52.0, Key::ArrowDown),
        ])),
        // Round 13: a reply for a closed Rename opening while another Rename is open.
        t("r13 Rename paste, Esc, parser's Rename, reply", held_rename, cat(vec![
            ctrl(0.0, Key::V), esc(40.0),
            click_held(100.0, row(threads::parser()), 40.0), tap(200.0, Key::F2, Modifiers::NONE),
            vec![(300.0, answer("first-reply"))],
        ])),
        // Round 13: Paste as text on the painted button.
        t("r13 long paste, Paste as text", long_paste_up, click_held(0.0, anchor("composer.paste.large.text"), 60.0)),
        // Round 13: a focusing release with Ctrl+Down, then text and IME, in one batch.
        t("r13 terminal mixed order", terminal_search_focused, cat(vec![
            vec![(0.0, Step::Move(at(|ctx, app| {
                let s = app.browsers.terms.session_ids()[0];
                ctx.read_response(crate::terminal_ui::widget_id(s)).map(|r| r.rect.center()).expect("the grid")
            })))],
            vec![(1.0, Step::Down(at(|ctx, _| ctx.input(|i| i.pointer.latest_pos()).expect("the pointer"))))],
            vec![(50.0, Step::Mods(CTRL)), (51.0, Step::Up(at(|ctx, _| ctx.input(|i| i.pointer.latest_pos()).expect("the pointer")))), (52.0, Step::Key(Key::ArrowDown, CTRL, true)), (53.0, Step::Key(Key::ArrowDown, CTRL, false)), (54.0, Step::Mods(none)), (55.0, Step::Key(Key::B, none, true)), (56.0, Step::Text("b")), (57.0, Step::Ime(egui::ImeEvent::Commit("日".into()))), (120.0, Step::Text("!"))],
        ])),
        // Round 13: the recorder scrolled out of view, then Ctrl+K.
        t("r13 recorder out of view, Ctrl+K", recorder_scrolled_away, ctrl(0.0, Key::K)),
        // Round 14: Delete's release and Esc in one batch, both orders.
        t("r14 Delete release then Esc", delete_open, cat(vec![click_held(0.0, part("delete", "action.delete"), 60.0), esc(62.0)])),
        t("r14 Esc then Delete release", delete_open, cat(vec![vec![(0.0, Step::Move(part("delete", "action.delete"))), (1.0, Step::Down(part("delete", "action.delete")))], esc(58.0), vec![(62.0, Step::Up(part("delete", "action.delete")))]])),
        // Round 14: an outstanding OS paste, then a whole click in Search with the reply.
        t("r14 OS paste reply after a click in Search", outstanding_os_paste, cat(vec![whole(0.0, search()), vec![(6.0, Step::Raw(egui::Event::Paste("old-reply".into())))]])),
        // Round 14: Paste as text over a selection, then one Undo.
        t("r14 Paste as text over a selection, Undo", long_paste_over_selection, cat(vec![
            click_held(0.0, anchor("composer.paste.large.text"), 60.0),
            click_held(200.0, at(|ctx, app| {
                let d = app.client.state.selected_thread().cloned().map(DraftRef::Thread).expect("a thread");
                ctx.read_response(crate::composer::composer_id(&d)).map(|r| r.rect.left_top() + egui::vec2(40.0, 10.0)).expect("the composer")
            }), 50.0),
            ctrl(300.0, Key::Z),
        ])),
        // Round 14: the one-pass fallback — the row menu's Delete… released with Ctrl+Down, F2.
        Trace { name: "r14 one pass: menu Delete with Ctrl+Down, F2", setup: parser_menu_open, steps: cat(vec![
            click_held(0.0, anchor("menu.item.delete"), 60.0), ctrl(62.0, Key::ArrowDown), tap(66.0, Key::F2, none),
        ]), passes: Some(1) },
        // Round 15: Delete's release with an assistive Cancel, both orders.
        t("r15 Delete release then assistive Cancel", delete_open, cat(vec![click_held(0.0, part("delete", "action.delete"), 60.0), vec![(62.0, Step::Assist(node("delete", "cancel")))]])),
        t("r15 assistive Cancel then Delete release", delete_open, cat(vec![vec![(0.0, Step::Move(part("delete", "action.delete"))), (1.0, Step::Down(part("delete", "action.delete"))), (58.0, Step::Assist(node("delete", "cancel"))), (62.0, Step::Up(part("delete", "action.delete")))]])),
        // Round 15: a drag from Rename's field onto Cancel; from terminal Paste onto Cancel.
        t("r15 drag Rename field onto Cancel", rename_with_title, cat(vec![vec![(0.0, Step::Move(part("rename", "field.title"))), (1.0, Step::Down(part("rename", "field.title"))), (30.0, Step::Move(part("rename", "action.cancel"))), (60.0, Step::Up(part("rename", "action.cancel")))]])),
        t("r15 drag Paste onto Cancel", paste_question, cat(vec![vec![(0.0, Step::Move(part("paste", "action.paste"))), (1.0, Step::Down(part("paste", "action.paste"))), (30.0, Step::Move(part("paste", "action.cancel"))), (60.0, Step::Up(part("paste", "action.cancel")))]])),
        // Round 15: wheel then Esc with Mute's calendar open; a click on Quit's Cancel.
        t("r15 Mute calendar: wheel then Esc", mute_calendar, cat(vec![vec![(0.0, Step::Wheel(-40.0))], esc(2.0)])),
        t("r15 Quit over Rename: click Quit's Cancel", quit_over_rename, click_held(0.0, part("quit", "action.cancel"), 60.0)),
        // Round 16: Delete's release, a scrim press, Esc.
        t("r16 Delete release, scrim press, Esc", delete_open, cat(vec![
            vec![(0.0, Step::Move(part("delete", "action.delete"))), (1.0, Step::Down(part("delete", "action.delete"))), (60.0, Step::Up(part("delete", "action.delete")))],
            vec![(62.0, Step::Move(p(1390.0, 890.0))), (63.0, Step::Down(p(1390.0, 890.0)))], esc(65.0),
            vec![(120.0, Step::Up(p(1390.0, 890.0)))],
        ])),
        // Round 16: two whole clicks on Delete's buttons, both orders.
        t("r16 clicks on Delete then Cancel", delete_open, cat(vec![whole(0.0, part("delete", "action.delete")), whole(6.0, part("delete", "action.cancel"))])),
        t("r16 clicks on Cancel then Delete", delete_open, cat(vec![whole(0.0, part("delete", "action.cancel")), whole(6.0, part("delete", "action.delete"))])),
        // Round 16: double-click a word in Search, then type.
        t("r16 Search double-click a word, then X", search_alpha_beta, {
            let w = at(|ctx, _| {
                let r = ctx.read_response(crate::sidebar::search_field_id()).expect("Search").rect;
                egui::pos2(r.left() + 12.0, r.center().y)
            });
            cat(vec![click_held(0.0, w.clone(), 40.0), vec![(100.0, Step::Down(w.clone())), (140.0, Step::Up(w))], vec![(300.0, Step::Text("X"))]])
        }),
        // Round 16: double-click a terminal tab.
        t("r16 terminal tab double-click", terminal_search_focused, {
            let tab = at(|ctx, app| {
                let s = app.browsers.terms.session_ids()[0];
                crate::anchors::snapshot(ctx).get(&format!("terminal.panel.tab.{s}")).map(|a| a.visual.center()).expect("the terminal tab")
            });
            cat(vec![click_held(0.0, tab.clone(), 40.0), vec![(100.0, Step::Down(tab.clone())), (140.0, Step::Up(tab))]])
        }),
        // Round 16: an outstanding OS paste, two clicks in its composer, the reply.
        t("r16 two clicks in the asking composer, reply", outstanding_os_paste, cat(vec![
            whole(0.0, composer()), whole(6.0, composer()), vec![(12.0, Step::Raw(egui::Event::Paste("signed-reply".into())))],
        ])),
        // Round 17: a click, then the pointer moves on in the same frame.
        t("r17 click Cancel, move onto Delete", delete_open, cat(vec![whole(0.0, part("delete", "action.cancel")), vec![(6.0, Step::Move(part("delete", "action.delete")))]])),
        t("r17 click the scrim, move onto Delete", delete_open, cat(vec![whole(0.0, p(1390.0, 890.0)), vec![(6.0, Step::Move(part("delete", "action.delete")))]])),
        t("r17 click Delete, move onto Cancel", delete_open, cat(vec![whole(0.0, part("delete", "action.delete")), vec![(6.0, Step::Move(part("delete", "action.cancel")))]])),
        t("r17 assistive Cancel then double-click Cancel", delete_open, cat(vec![vec![(0.0, Step::Assist(node("delete", "cancel")))], whole(2.0, part("delete", "action.cancel")), whole(8.0, part("delete", "action.cancel"))])),
        t("r17 double-click Cancel then assistive Cancel", delete_open, cat(vec![whole(0.0, part("delete", "action.cancel")), whole(6.0, part("delete", "action.cancel")), vec![(12.0, Step::Assist(node("delete", "cancel")))]])),
        t("r17 click Deny, move onto Allow once", fix_open, cat(vec![vec![(0.0, Step::Mark("allow", approval("allow")))], whole(1.0, approval("deny")), vec![(7.0, Step::Move(marked("allow")))]])),
        // Round 18: Allow once slides under a held, stationary pointer.
        t("r18 press below Allow, wheel, release", fix_open, cat(vec![
            vec![(0.0, Step::Move(offset(approval("allow"), 0.0, 24.0))), (1.0, Step::Down(offset(approval("allow"), 0.0, 24.0)))],
            vec![(40.0, Step::Wheel(24.0))],
            vec![(400.0, Step::Up(here()))],
        ])),
        // Round 18: press over the card under the Commander, Esc closes it, release.
        t("r18 press under the Commander, Esc, release on Allow", commander_over_fix, cat(vec![
            vec![(0.0, Step::Move(approval("allow"))), (1.0, Step::Down(here()))], esc(40.0), vec![(80.0, Step::Up(here()))],
        ])),
        // Round 18: Delete's Cancel held across a resize that brings Delete under it.
        t("r18 Cancel held across a resize", delete_open, {
            let cancel = part("delete", "action.cancel");
            let resize: Size = Rc::new(|ctx, _| {
                let (c, d) = (crate::ux_dialog::part_rect(ctx, "delete", "action.cancel").expect("Cancel"), crate::ux_dialog::part_rect(ctx, "delete", "action.delete").expect("Delete"));
                egui::vec2(1400.0 + 2.0 * (c.center().x - d.center().x), 900.0)
            });
            // A human hold: the release comes after the resize's frame (inside one raw batch
            // the order of a resize and the input is unknown; the queue applies the resize
            // after the batch's input).
            cat(vec![vec![(0.0, Step::Move(cancel.clone())), (1.0, Step::Down(cancel)), (40.0, Step::Resize(resize))], vec![(300.0, Step::Up(here()))]])
        }),
        // Round 18: the 28-action inbox footer: its blank pinned space, then the scrim.
        t("r18 inbox: click blank footer space", inbox_many, click_held(0.0, p(710.0, 552.0), 50.0)),
        t("r18 inbox: click the scrim", inbox_many, click_held(0.0, p(715.0, 630.0), 50.0)),
        // Round 18: an assistive Cancel, a whole click on Delete, a move onto Cancel.
        t("r18 assistive Cancel, click Delete, move onto Cancel", delete_open, cat(vec![
            vec![(0.0, Step::Assist(node("delete", "cancel")))], whole(2.0, part("delete", "action.delete")), vec![(8.0, Step::Move(part("delete", "action.cancel")))],
        ])),
        // Round 18: the Commander filtered to Allow once: a click below it, then a move onto it.
        t("r18 Commander Allow once: click below, move onto it", commander_filtered_allow, cat(vec![
            vec![(0.0, Step::Mark("row", commander_first()))], whole(1.0, offset(marked("row"), 0.0, 80.0)), vec![(7.0, Step::Move(marked("row")))],
        ])),
        // Round 18: the Take over banner: a click below the button, then a move onto it.
        t("r18 Take over: click below, move onto it", handshake_banner, cat(vec![whole(0.0, offset(take_over(), 0.0, 44.0)), vec![(6.0, Step::Move(take_over()))]])),
        // The consult's traces.
        t("text then a press elsewhere", fix_typing, cat(vec![vec![(0.0, Step::Text("a"))], click_held(2.0, search(), 50.0), vec![(60.0, Step::Text("b"))]])),
        // The release waits for the scroll animation: segments carry their batch's capture
        // time (winit gives none per event), so an animation's progress at a release inside it
        // is only known to a frame.
        t("wheel then a press", fix_open, cat(vec![vec![(0.0, Step::Move(approval("deny"))), (2.0, Step::Wheel(120.0)), (700.0, Step::Down(here())), (740.0, Step::Up(here()))]])),
        t("the card replaced while its button is held", fix_open, cat(vec![
            vec![(0.0, Step::Move(approval("allow"))), (1.0, Step::Down(approval("allow")))],
            vec![(40.0, Step::App(/* the request is answered elsewhere */ Rc::new(|app: &mut YaacApp| {
                let hub = app.demo.clone().expect("the demo hub");
                hub.play(yaac_core::demo::Scene::RequestStates);
                hub.drain();
                app.pump_demo();
            })))],
            vec![(80.0, Step::Up(here()))],
        ])),
        t("touch: tap Delete", delete_open, vec![(0.0, Step::TouchStart(part("delete", "action.delete"))), (60.0, Step::TouchEnd(part("delete", "action.delete")))]),
        t("touch: press Delete, cancelled", delete_open, vec![(0.0, Step::TouchStart(part("delete", "action.delete"))), (60.0, Step::TouchCancel(part("delete", "action.delete")))]),
        t("IME commit, then a click in Search", fix_typing, cat(vec![
            vec![(2.0, Step::Ime(egui::ImeEvent::Preedit { text: "日".into(), active_range_chars: None })), (30.0, Step::Ime(egui::ImeEvent::Commit("日本".into())))],
            whole(33.0, search()),
        ])),
        t("double-click Delete", delete_open, cat(vec![click_held(0.0, part("delete", "action.delete"), 40.0), vec![(100.0, Step::Down(part("delete", "action.delete"))), (140.0, Step::Up(part("delete", "action.delete")))]])),
        // The exit guard swallows only the double-click's second press: never a later one,
        // never one outside the closed card.
        t("exit guard: a later click on a row acts", delete_open, cat(vec![click_held(0.0, part("delete", "action.cancel"), 40.0), click_held(600.0, row(threads::ci()), 40.0)])),
        t("exit guard: a click outside the card acts", delete_open, cat(vec![click_held(0.0, part("delete", "action.cancel"), 40.0), click_held(100.0, row(threads::ci()), 40.0)])),
        // Review 2, round 19: a key captured over a dialog never acts on what its closing
        // reveals — each with a fresh key, after the revealed surface is on screen, that does.
        t("r19 notice over Allow once: OK click and Enter in one batch", notice_over_allow_once, cat(vec![whole(0.0, part("update-notice", "action.ok")), tap(6.0, Key::Enter, none)])),
        t("r19 notice over Allow once: Esc and Enter in one batch", notice_over_allow_once, cat(vec![vec![(0.0, Step::Mods(none))], esc(1.0), tap(4.0, Key::Enter, none)])),
        t("r19 notice over Allow once: OK click, then a fresh Enter", notice_over_allow_once, cat(vec![whole(0.0, part("update-notice", "action.ok")), tap(500.0, Key::Enter, none)])),
        t("r19 Quit over Rename: Cancel click and Enter in one batch", quit_over_rename, cat(vec![whole(0.0, part("quit", "action.cancel")), tap(6.0, Key::Enter, none)])),
        t("r19 Quit over Rename: Cancel click, then a fresh Enter", quit_over_rename, cat(vec![whole(0.0, part("quit", "action.cancel")), tap(500.0, Key::Enter, none)])),
        t("r19 terminal paste: Cancel click and Enter in one batch", shell_line_under_paste_question, cat(vec![whole(0.0, part("paste", "action.cancel")), tap(6.0, Key::Enter, none)])),
        t("r19 terminal paste: Cancel click, then a fresh Enter", shell_line_under_paste_question, cat(vec![whole(0.0, part("paste", "action.cancel")), tap(500.0, Key::Enter, none)])),
        // Review 2, round 20: a physical key belongs to the opening under its first down until
        // its key-up — the OS's repeats (a raw down with no key-up between) never act on what
        // the first down revealed; a fresh press does.
        t("r20 held Enter: dismisses the notice, its repeat never answers", notice_over_allow_once, vec![(0.0, Step::Key(Key::Enter, none, true)), (550.0, Step::Key(Key::Enter, none, true)), (700.0, Step::Key(Key::Enter, none, false))]),
        t("r20 Enter dismisses the notice, then a fresh Enter answers", notice_over_allow_once, cat(vec![tap(0.0, Key::Enter, none), tap(550.0, Key::Enter, none)])),
        t("r20 OK click with Enter held: its repeat never answers", notice_over_allow_once, cat(vec![whole(0.0, part("update-notice", "action.ok")), vec![(6.0, Step::Key(Key::Enter, none, true)), (550.0, Step::Key(Key::Enter, none, true)), (700.0, Step::Key(Key::Enter, none, false))]])),
        t("r20 terminal paste: Cancel with Enter held, its repeat never submits", shell_line_under_paste_question, cat(vec![whole(0.0, part("paste", "action.cancel")), vec![(6.0, Step::Key(Key::Enter, none, true)), (550.0, Step::Key(Key::Enter, none, true)), (700.0, Step::Key(Key::Enter, none, false))]])),
        // Review 2, round 20: editing input belongs to the dialog opening it was typed into, not
        // to a widget id — another opening of the same dialog (same field id) never gets it.
        Trace { name: "r20 Rename text never reaches the next Rename's same field", setup: rename_with_title, steps: vec![
            (0.0, Step::Key(Key::Escape, none, true)), (1.0, Step::Key(Key::Escape, none, false)), (2.0, Step::Raw(egui::Event::PointerGone)), (3.0, Step::Text("OLD-ONLY")),
            (5.0, Step::When(Rc::new(|app: &mut YaacApp| app.ui.rename.is_none() && { app.ui.rename = Some((threads::parser(), "Second draft".into())); true }))),
        ], passes: Some(1) },
        Trace { name: "r20 fresh text reaches the next Rename", setup: rename_with_title, steps: vec![
            (0.0, Step::Key(Key::Escape, none, true)), (1.0, Step::Key(Key::Escape, none, false)),
            (5.0, Step::When(Rc::new(|app: &mut YaacApp| app.ui.rename.is_none() && { app.ui.rename = Some((threads::parser(), "Second draft".into())); true }))),
            (600.0, Step::Text("NEW")),
        ], passes: Some(1) },
        // A burst of clicks and typing: under a stall it waits, then drains in a few frames.
        t("a burst of clicks and typing", fix_open, cat(vec![
            whole(0.0, composer()), vec![(6.0, Step::Text("1"))], whole(20.0, search()), vec![(26.0, Step::Text("2"))],
            whole(40.0, composer()), vec![(46.0, Step::Text("3"))], whole(60.0, search()), vec![(66.0, Step::Text("4"))],
            whole(80.0, composer()), vec![(86.0, Step::Text("5"))],
        ])),
    ]
}

// --- The generator ---------------------------------------------------------------------------

fn delete_opening(ctx: &egui::Context, app: &mut YaacApp) {
    open_surface(ctx, app, Surface::DeleteOpening);
}

/// Review 2, rounds 14 to 18 — the generator, its oracle the ground truth. Seeded,
/// deterministic batches over {whole clicks, double-clicks, drags (press on one part, release
/// on another), standalone pointer moves (often right after a click), assistive Clicks on
/// published nodes, wheel, Esc, Enter, Space, a letter, Ctrl+Down, F2, an OS paste reply} ×
/// {Delete open, Delete opening, Rename (its field edited), Quit over Rename, Mute with its
/// calendar open, the terminal's paste question, no dialog}; the reviewer's batches (a click,
/// then a move onto another control) lead. Each batch arrives in one 50 ms frame and must end
/// exactly as the same events one per frame do (requests, drafts, fields, dialogs, terminal
/// bytes, selection, focus, the widgets clicked).
#[test]
fn generated_batches_end_as_one_event_per_frame() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Op { Click(Part), DoubleClick(Part), Drag(Part, Part), Move(Part), Assist(Part), Wheel, Esc, Enter, Space, Letter, CtrlDown, F2, OsPaste }
    const PARTS: [Part; 7] = [Part::Primary, Part::Cancel, Part::Field, Part::Composer, Part::Search, Part::Row, Part::Scrim];
    const SURFACES: [(Surface, &str); 7] = [(Surface::Delete, "delete"), (Surface::DeleteOpening, "delete"), (Surface::Rename, "rename"), (Surface::QuitOverRename, "quit"), (Surface::MuteCalendar, "mute"), (Surface::PasteQuestion, "paste"), (Surface::None, "")];
    let setup = |s: Surface| -> fn(&egui::Context, &mut YaacApp) {
        match s {
            Surface::Delete => delete_open,
            Surface::DeleteOpening => delete_opening,
            Surface::Rename => rename_with_title,
            Surface::QuitOverRename => quit_over_rename,
            Surface::MuteCalendar => mute_calendar,
            Surface::PasteQuestion => paste_question,
            Surface::None => fix_typing,
        }
    };
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % n as u64).expect("small")
    };
    let fixed: [(usize, &[Op]); 5] = [
        (0, &[Op::Click(Part::Cancel), Op::Move(Part::Primary)]),
        (0, &[Op::Click(Part::Scrim), Op::Move(Part::Primary)]),
        (0, &[Op::Click(Part::Primary), Op::Move(Part::Cancel)]),
        (2, &[Op::Click(Part::Cancel), Op::Move(Part::Primary)]),
        (3, &[Op::Click(Part::Scrim), Op::Move(Part::Primary)]),
    ];
    let cases = std::env::var("GENERATED").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
    let mut failing = Vec::new();
    for case in 0..cases + fixed.len() {
        let mut si = next(SURFACES.len());
        let n_ops = 1 + next(5);
        let mut ops: Vec<Op> = Vec::new();
        for _ in 0..n_ops {
            let near = |r: usize| if SURFACES[si].0 != Surface::None && r < 4 { [Part::Primary, Part::Cancel, Part::Cancel, Part::Field][r] } else { PARTS[r % PARTS.len()] };
            let (a, b) = (near(next(8)), near(next(8)));
            ops.push(match next(17) {
                0..=3 => Op::Click(a),
                4 | 5 => Op::Drag(a, b),
                6 | 7 => Op::Assist(if next(2) == 0 { Part::Cancel } else { Part::Primary }),
                8 => Op::Wheel,
                9 | 10 => Op::Esc,
                11 => Op::Enter,
                12 => Op::Space,
                13 => Op::Letter,
                14 => if next(2) == 0 { Op::CtrlDown } else { Op::F2 },
                15 => Op::DoubleClick(a),
                _ => if next(3) == 0 { Op::OsPaste } else { Op::Move(b) },
            });
            if matches!(ops.last(), Some(Op::Click(_) | Op::DoubleClick(_))) && next(2) == 0 {
                ops.push(Op::Move(near(next(8))));
            }
        }
        if let Some((s, o)) = fixed.get(case) {
            si = *s;
            ops = o.to_vec();
        }
        let (surface, id) = SURFACES[si];
        let place = move |p: Part| -> At {
            match p {
                Part::Composer => composer(),
                Part::Search => search(),
                Part::Row => at(|_, app| app.ui.list_rows.iter().find(|(k, _)| *k == threads::parser()).map_or(egui::pos2(1390.0, 890.0), |(_, r)| r.center())),
                Part::Scrim => p_(1390.0, 890.0),
                p if id.is_empty() => p_(1390.0, 890.0).or_part(p),
                // An earlier generated action can close this dialog. Its remembered
                // rectangles then point into the shell, whose layout may still be settling.
                p => at(move |ctx, _| {
                    if crate::ux_dialog::top_open(ctx).is_some_and(|(top, _)| top == id) {
                        part_at(ctx, id, p)
                    } else {
                        egui::pos2(1390.0, 890.0)
                    }
                }),
            }
        };
        let mut steps: Steps = Vec::new();
        let mut t = 0.0;
        let mut add = |s: Step| {
            steps.push((t, s));
            t += 1.0;
        };
        for op in &ops {
            match *op {
                Op::Click(p) => {
                    add(Step::Move(place(p)));
                    add(Step::Down(here()));
                    add(Step::Up(here()));
                }
                Op::DoubleClick(p) => {
                    add(Step::Move(place(p)));
                    for _ in 0..2 {
                        add(Step::Down(here()));
                        add(Step::Up(here()));
                    }
                }
                Op::Drag(a, b) => {
                    add(Step::Move(place(a)));
                    add(Step::Down(here()));
                    add(Step::Move(place(b)));
                    add(Step::Up(here()));
                }
                Op::Move(p) => add(Step::Move(place(p))),
                Op::Assist(p) => add(Step::Assist(part_node(if id.is_empty() { "delete" } else { id }, p))),
                Op::Wheel => add(Step::Wheel(-40.0)),
                Op::Esc => add(Step::Key(Key::Escape, Modifiers::NONE, true)),
                Op::Enter => add(Step::Key(Key::Enter, Modifiers::NONE, true)),
                Op::Space => add(Step::Key(Key::Space, Modifiers::NONE, true)),
                Op::Letter => add(Step::Text("q")),
                Op::CtrlDown => add(Step::Key(Key::ArrowDown, CTRL, true)),
                Op::F2 => add(Step::Key(Key::F2, Modifiers::NONE, true)),
                Op::OsPaste => add(Step::Raw(egui::Event::Paste("O".into()))),
            }
        }
        // Every key pressed is released at the end.
        for (k, m) in ops.iter().filter_map(|o| match o {
            Op::Esc => Some((Key::Escape, Modifiers::NONE)),
            Op::Enter => Some((Key::Enter, Modifiers::NONE)),
            Op::Space => Some((Key::Space, Modifiers::NONE)),
            Op::CtrlDown => Some((Key::ArrowDown, CTRL)),
            Op::F2 => Some((Key::F2, Modifiers::NONE)),
            _ => None,
        }) {
            add(Step::Key(k, m, false));
        }
        let trace = Trace { name: "generated", setup: setup(surface), steps, passes: None };
        let (truth_run, resolved) = truth(&trace);
        let run = replay(&trace, &resolved, Schedule::EveryThird);
        let oracle = if run.expired.is_empty() { truth_run } else { truth_of(&trace, &without(&resolved, &run.expired)) };
        let diff = differences(&oracle, &run);
        if !diff.is_empty() {
            failing.push(format!("case {case}: {surface:?} {ops:?}\n    {}", diff.join("\n    ")));
        }
    }
    assert!(failing.is_empty(), "{} generated batches differ from one event per frame:\n{}", failing.len(), failing.join("\n"));
}

// --- What each trace must end with --------------------------------------------------------------

fn sent(r: &Run, method: &str) -> usize {
    r.obs.requests.iter().filter(|q| q.starts_with(&format!("{method} "))).count()
}

fn draft(r: &Run, thread: &str) -> String {
    r.obs.drafts.iter().find(|(k, _)| k == thread).map(|(_, d)| d.trim_end_matches(" +0").to_owned()).unwrap_or_default()
}

fn open(r: &Run, dialog: &str) -> bool {
    r.obs.dialogs.iter().any(|d| d.starts_with(dialog))
}

fn want(checks: &[(bool, &str)]) -> Vec<String> {
    checks.iter().filter(|(ok, _)| !ok).map(|(_, m)| (*m).to_owned()).collect()
}

/// The specification's outcome for a trace (the reviewer's expected results; chronology for
/// activations; the owner's exit guard). Checked on the ground truth and every visible
/// schedule: a defect of the code itself shows here even where delivery is faithful.
fn expectation(name: &str, r: &Run, truth: bool) -> Vec<String> {
    let deletes = sent(r, "thread/delete");
    let terminal = |i: usize| r.obs.terminals.get(i).cloned().unwrap_or_default();
    let only_first_click = r.clicked.len() == 1;
    match name {
        "r09 composer a, then Search b" | "text then a press elsewhere" => want(&[(draft(r, "t-fix") == "a", "the composer has a"), (r.obs.search == "b", "Search has b")]),
        "r10 terminal reveal at 20 fps then Ctrl+Down" => want(&[(r.obs.selected == Some(threads::fix()), "fix stays selected"), (terminal(0).2 && terminal(0).3, "the paste question is pending, its panel open")]),
        "r10 shift-click a row, Shift-up and a letter" => want(&[(r.obs.rows == 4, "four rows selected"), (r.obs.selected == Some(threads::fix()), "fix stays open")]),
        "r11 click-type composer, Search, composer" => want(&[(draft(r, "t-fix") == "ac", "the composer has ac"), (r.obs.search == "b", "Search has b")]),
        "r11 Ctrl+Tab on a row's release" => want(&[(r.obs.selected == Some(threads::parser()), "parser selected"), (r.obs.tabs.iter().map(|(_, a)| *a).collect::<Vec<_>>() == vec![1, 4], "fix keeps its tab, parser's cycles")]),
        "r11 F2 on a row's release" => want(&[(r.obs.dialogs.iter().any(|d| d.starts_with("rename") && d.contains("t-parser")), "Rename is for parser")]),
        "r12 Rename paste, Esc, click composer, reply" | "r12 Rename paste, Esc, click Search, reply" => want(&[(draft(r, "t-fix").is_empty(), "the draft stays empty"), (r.obs.search.is_empty(), "Search stays empty")]),
        "r12 recorder, Back, row menu Delete with Backspace" => want(&[(open(r, "delete"), "Delete opened"), (r.obs.keys.ends_with("None None"), "nothing recorded, no conflict")]),
        "r12 terminal focusing release with Ctrl+Down" => want(&[(terminal(0).1 == "\u{1b}[1;5B", "the shell got Ctrl+Down once"), (r.obs.selected == Some(threads::fix()), "fix stays")]),
        "r13 Rename paste, Esc, parser's Rename, reply" => want(&[(!r.obs.dialogs.iter().any(|d| d.contains("first-reply")) && r.obs.drafts.is_empty(), "the reply reaches no other Rename, nor a draft")]),
        "r13 long paste, Paste as text" => want(&[(draft(r, "t-fix").starts_with("abxxxx") && draft(r, "t-fix").contains("xxxxcd (65556 chars)"), "inserted once at the caret")]),
        "r13 terminal mixed order" => want(&[(terminal(0).1 == "\u{1b}[1;5Bb日!", "the shell got the input in order")]),
        "r13 recorder out of view, Ctrl+K" => want(&[(r.obs.keys.ends_with("None None"), "nothing recorded, no conflict")]),
        "r14 Delete release then Esc" | "r15 Delete release then assistive Cancel" | "r16 Delete release, scrim press, Esc" | "r17 click Delete, move onto Cancel" | "touch: tap Delete" => want(&[(deletes == 1, "the release came first: one delete")]),
        "r14 Esc then Delete release" | "r15 assistive Cancel then Delete release" | "r17 click Cancel, move onto Delete" | "r17 assistive Cancel then double-click Cancel" | "r17 double-click Cancel then assistive Cancel" | "r18 assistive Cancel, click Delete, move onto Cancel" => want(&[(deletes == 0, "cancelled first: no delete"), (!open(r, "delete"), "Delete closed")]),
        "r14 OS paste reply after a click in Search" => want(&[(r.obs.search.is_empty(), "not into Search"), (draft(r, "t-fix").is_empty(), "nor the composer it left"), (r.obs.pastes.0 == 0, "the reply was consumed")]),
        "r14 Paste as text over a selection, Undo" => want(&[(draft(r, "t-fix") == "abcd", "one Undo restores abcd")]),
        "r14 one pass: menu Delete with Ctrl+Down, F2" => want(&[(open(r, "delete"), "Delete opened"), (r.obs.selected == Some(threads::fix()), "Ctrl+Down did not act"), (!open(r, "rename"), "F2 did not act")]),
        "r15 drag Rename field onto Cancel" => want(&[(r.obs.dialogs.iter().any(|d| d.contains("\"A new title\"")), "Rename open with its edit")]),
        "r15 drag Paste onto Cancel" => want(&[(terminal(0).2 && terminal(0).1.is_empty(), "the paste still pending, nothing typed")]),
        "r15 Mute calendar: wheel then Esc" => want(&[(r.obs.dialogs.iter().any(|d| d.starts_with("mute") && d.contains("calendar_open: false")), "only the calendar closed")]),
        "r15 Quit over Rename: click Quit's Cancel" => want(&[(!open(r, "quit"), "Quit closed"), (r.obs.dialogs.iter().any(|d| d.contains("\"A new title\"")), "Rename kept")]),
        "r16 clicks on Delete then Cancel" | "double-click Delete" => want(&[(deletes == 1, "the first click deletes"), (only_first_click, "the second press is swallowed (exit guard)")]),
        "r16 clicks on Cancel then Delete" => want(&[(deletes == 0, "the first click cancels"), (only_first_click, "the second press is swallowed (exit guard)")]),
        "r16 Search double-click a word, then X" => want(&[(r.obs.search == "X beta", "the word replaced")]),
        "r16 terminal tab double-click" => want(&[(open(r, "tab rename"), "the tab is being renamed")]),
        "r16 two clicks in the asking composer, reply" => want(&[(draft(r, "t-fix") == "signed-reply", "the reply landed once")]),
        "r17 click the scrim, move onto Delete" => want(&[(deletes == 0, "no delete"), (open(r, "delete"), "Delete stays")]),
        "r17 click Deny, move onto Allow once" => want(&[(sent(r, "request/respond") == 1 && r.obs.requests.iter().any(|q| q.contains("deny")), "one Deny")]),
        "r18 press below Allow, wheel, release" | "r18 press under the Commander, Esc, release on Allow" | "the card replaced while its button is held" | "r18 Commander Allow once: click below, move onto it" => want(&[(sent(r, "request/respond") == 0, "no answer")]),
        "r18 Cancel held across a resize" => want(&[(deletes == 0, "no delete"), (open(r, "delete"), "Cancel moved away from the pointer: the release clicks nothing, Delete stays")]),
        "r18 inbox: click blank footer space" | "r18 inbox: click the scrim" => want(&[(sent(r, "inbox/respond") == 0, "no answer")]),
        "r18 Take over: click below, move onto it" => want(&[(sent(r, "thread/takeOver") == 0, "no takeover")]),
        "wheel then a press" => want(&[(!r.obs.requests.iter().any(|q| q.contains("allow")), "never an allow")]),
        "touch: press Delete, cancelled" => want(&[(deletes == 0 && open(r, "delete"), "nothing; Delete stays")]),
        "exit guard: a later click on a row acts" | "exit guard: a click outside the card acts" => {
            // A row press made while Delete was still painted (both clicks in one stalled
            // batch) belongs to Delete's scrim: it expires and selects nothing.
            let expired_press = r.expired.iter().any(|(e, _)| matches!(e, egui::Event::PointerButton { pressed: true, .. }));
            want(&[(!open(r, "delete") && deletes == 0, "cancelled"), (if expired_press { r.obs.selected == Some(threads::fix()) } else { r.obs.selected == Some(threads::ci()) }, "the row click selected ci (or, made over the painted dialog, nothing)")])
        }
        "a burst of clicks and typing" => want(&[(draft(r, "t-fix") == "135", "the composer has 135"), (r.obs.search == "24", "Search has 24")]),
        // One event per frame presents the revealed surface before the Enter: there it is a
        // fresh key; in a batch it was captured over the dialog and expires.
        "r19 notice over Allow once: OK click and Enter in one batch" | "r19 notice over Allow once: Esc and Enter in one batch" if !truth => want(&[(sent(r, "request/respond") == 0, "the Enter captured over the notice authorizes nothing"), (!open(r, "update notice"), "the notice closed")]),
        "r19 notice over Allow once: OK click, then a fresh Enter" => want(&[(sent(r, "request/respond") == 1, "a fresh Enter answers once")]),
        "r19 Quit over Rename: Cancel click and Enter in one batch" if !truth => want(&[(sent(r, "thread/rename") == 0 && r.obs.dialogs.iter().any(|d| d.contains("\"A new title\"")), "the Enter captured over Quit does not submit Rename")]),
        "r19 Quit over Rename: Cancel click, then a fresh Enter" => want(&[(sent(r, "thread/rename") == 1, "a fresh Enter renames once")]),
        "r19 terminal paste: Cancel click and Enter in one batch" if !truth => want(&[(terminal(0).1 == "echo held" && !terminal(0).2, "the shell line is not submitted; the question is gone")]),
        "r19 terminal paste: Cancel click, then a fresh Enter" => want(&[(terminal(0).1 == "echo held\r", "a fresh Enter submits the line once")]),
        "r20 held Enter: dismisses the notice, its repeat never answers" => want(&[(sent(r, "request/respond") == 0, "the held Enter's repeat authorizes nothing"), (!open(r, "update notice"), "the notice closed")]),
        "r20 OK click with Enter held: its repeat never answers" if !truth => want(&[(sent(r, "request/respond") == 0, "the held Enter's repeat authorizes nothing"), (!open(r, "update notice"), "the notice closed")]),
        "r20 Enter dismisses the notice, then a fresh Enter answers" => want(&[(sent(r, "request/respond") == 1, "a fresh press answers once")]),
        "r20 terminal paste: Cancel with Enter held, its repeat never submits" if !truth => want(&[(terminal(0).1 == "echo held" && !terminal(0).2, "the held Enter's repeat submits nothing")]),
        "r20 Rename text never reaches the next Rename's same field" => want(&[(r.obs.dialogs.iter().any(|d| d.contains("t-parser") && d.contains("\"Second draft\"")), "parser's Rename keeps its draft")]),
        "r20 fresh text reaches the next Rename" => want(&[(r.obs.dialogs.iter().any(|d| d.contains("t-parser") && d.contains("NEW") && !d.contains("OLD")), "fresh text lands in parser's Rename")]),
        "IME commit, then a click in Search" => want(&[(draft(r, "t-fix") == "日本", "the commit landed in the composer")]),
        _ => Vec::new(),
    }
}

/// The table: each trace under each schedule against the ground truth.
#[test]
#[ignore = "the differential harness: run with --ignored --nocapture to print the table"]
fn input_traces_match_one_event_per_frame() {
    let only = std::env::var("TRACE").ok();
    let mut failing = Vec::new();
    let quiet = |f: &mut dyn FnMut() -> Run| {
        let hook = std::panic::take_hook();
        if std::env::var("TRACE_LOUD").is_err() {
            std::panic::set_hook(Box::new(|_| {}));
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        std::panic::set_hook(hook);
        r.map_err(|e| e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default())
    };
    println!("| Trace | Truth meets the spec | {} |", SCHEDULES.map(|s| format!("{s:?}")).join(" | "));
    println!("| --- | --- |{}", " --- |".repeat(SCHEDULES.len()));
    for trace in library().iter().filter(|t| only.as_deref().is_none_or(|o| t.name.contains(o))) {
        let mut resolved = Vec::new();
        let truth_run = match quiet(&mut || {
            let (run, r) = truth(trace);
            resolved = r;
            run
        }) {
            Ok(r) => r,
            Err(msg) => {
                println!("{:<55} TRUTH PANIC: {msg}", trace.name);
                failing.push(format!("{} · truth\n    panicked: {msg}", trace.name));
                continue;
            }
        };
        if std::env::var("TRACE_TRUTH").is_ok() {
            let o = &truth_run.obs;
            println!("  truth: requests {:?} · selected {:?} · drafts {:?} · search {:?} · dialogs {:?} · terminals {:?} · inbox {:?} · rows {} · tabs {:?} · focus {:?} · clicked {:?}", o.requests, o.selected.as_ref().map(|k| k.thread.as_str().to_owned()), o.drafts, o.search, o.dialogs, o.terminals, o.inbox, o.rows, o.tabs, o.focus, truth_run.clicked);
        }
        let bound_run = quiet(&mut || truth_of(trace, &bounded(&resolved))).unwrap_or_else(|m| panic!("{}: the bound oracle panicked: {m}", trace.name));
        let mut cells = Vec::new();
        let unmet = expectation(trace.name, &truth_run, true);
        cells.push(if unmet.is_empty() { "✓".to_owned() } else { "✗".to_owned() });
        if !unmet.is_empty() {
            failing.push(format!("{} · truth (spec)\n    {}", trace.name, unmet.join("\n    ")));
        }
        for s in SCHEDULES {
            let run = match quiet(&mut || replay(trace, &resolved, s)) {
                Ok(r) => r,
                Err(msg) => {
                    cells.push("PANIC".to_owned());
                    failing.push(format!("{} · {s:?}\n    panicked: {msg}", trace.name));
                    continue;
                }
            };
            // Input captured over a dialog that closed before what it revealed was on screen
            // expires: the oracle is the ground truth without exactly those events.
            let adjusted;
            let oracle = if s == Schedule::Hidden1s {
                if run.expired.is_empty() {
                    &bound_run
                } else {
                    adjusted = truth_of(trace, &without(&bounded(&resolved), &run.expired));
                    &adjusted
                }
            } else if run.expired.is_empty() {
                &truth_run
            } else {
                adjusted = truth_of(trace, &without(&resolved, &run.expired));
                &adjusted
            };
            let mut diff = differences(oracle, &run);
            if s != Schedule::Hidden1s {
                diff.extend(expectation(trace.name, &run, false).into_iter().map(|m| format!("spec: {m}")));
                if run.notice {
                    diff.push("spec: no pause notice below the bound".into());
                }
            } else {
                let discards = resolved.iter().zip(bounded(&resolved)).any(|((_, a), (_, b))| match (a, b) {
                    (Concrete::Events(x), Concrete::Events(y)) => x.len() != y.len(),
                    _ => false,
                });
                if run.notice != discards {
                    diff.push(format!("spec: the pause notice {} when the bound {} input", if run.notice { "shows" } else { "is missing" }, if discards { "discarded" } else { "kept all" }));
                }
            }
            // The catch-up: a backlog drains in a few frames (one press per frame).
            let presses = resolved.iter().filter(|(_, c)| matches!(c, Concrete::Events(e) if e.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })))).count();
            // Below the catch-up age one segment a frame; past it, the rest of the frame's passes
            // (with egui's pass limit forced to one, every settling pass is a frame of its own).
            if trace.passes.is_none() && run.drain_frames > presses + 6 {
                diff.push(format!("spec: the queue took {} frames to drain after the last event ({presses} presses)", run.drain_frames));
            }
            let delta = diff.iter().any(|d| !d.starts_with("spec:"));
            let spec = diff.iter().any(|d| d.starts_with("spec:"));
            cells.push(format!("{}{}{} {:.0} ms", if !delta && !spec { "ok" } else { "" }, if delta { "Δ" } else { "" }, if spec { "✗" } else { "" }, run.max_age_ms));
            if !diff.is_empty() {
                failing.push(format!("{} · {s:?}\n    {}", trace.name, diff.join("\n    ")));
                if std::env::var("TRACE_VERBOSE").is_ok() {
                    println!("  {s:?}: {}", diff.join("\n    "));
                }
            }
        }
        println!("| {} | {} |", trace.name, cells.join(" | "));
    }
    if !failing.is_empty() {
        println!("\n{} differences:\n{}", failing.len(), failing.join("\n"));
    }
    assert!(failing.is_empty(), "{} runs differ from one event per frame", failing.len());
}


/// Review 2, round 21: a batch's owner is the dialog opening the last frame returned for
/// display painted, not the app's state. A dialog over a surface that would act on Enter; one
/// capture closes it (`close`); after `gap` seconds a second frame takes the rest of the queue
/// (catch-up), then, optionally, an empty frame (`control`); a fresh Enter 50 ms after the
/// last frame. Whatever the timing and pass limit: if the frame returned before the Enter
/// still painted the dialog, the Enter acts on nothing (`acted` is false); if it showed what
/// the closing revealed, the Enter acts once. Returns (painted the dialog with its state
/// already closed, the Enter acted) per case.
fn painted_owner_cases(setup: fn(&egui::Context, &mut YaacApp), close: &dyn Fn(&Window) -> Vec<egui::Event>, title: &str, closed: &dyn Fn(&YaacApp) -> bool, acted: &dyn Fn(&Window) -> bool) -> Vec<(String, bool, bool)> {
    painted_owner_cases_with(setup, close, title, closed, None, acted)
}

/// [`painted_owner_cases`], the fresh action a click at `aim` (taken while the dialog is on
/// screen: a control under it) instead of Enter.
fn painted_owner_cases_with(setup: fn(&egui::Context, &mut YaacApp), close: &dyn Fn(&Window) -> Vec<egui::Event>, title: &str, closed: &dyn Fn(&YaacApp) -> bool, aim: Option<&dyn Fn(&Window) -> egui::Pos2>, acted: &dyn Fn(&Window) -> bool) -> Vec<(String, bool, bool)> {
    let mut out = Vec::new();
    for passes in [4usize, 1] {
        for gap in [0.0167, 0.05, 0.1, 0.15, 0.2, 0.3] {
            for control in [false, true] {
                let trace = Trace { name: "r21", setup, steps: Vec::new(), passes: Some(passes) };
                let mut w = Window::new(&trace);
                w.frame(T0, Vec::new(), true);
                let mut t = T0 + 0.0167;
                assert!(w.frame_painted(t, Vec::new(), true).contains(title), "{title} is on screen");
                let target = aim.map(|a| a(&w));
                t += 0.0167;
                let batch = close(&w);
                w.frame(t, batch, true);
                t += gap;
                let mut painted;
                painted = w.frame_painted(t, Vec::new(), true);
                if control {
                    t += 0.0167;
                    painted = w.frame_painted(t, Vec::new(), true);
                }
                let stale = painted.contains(title) && closed(&w.app);
                t += 0.05;
                match target {
                    Some(at) => {
                        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                        w.frame(t, vec![egui::Event::PointerMoved(at), button(true)], true);
                        t += 0.05;
                        w.frame(t, vec![button(false)], true);
                    }
                    None => {
                        let enter = [egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }, egui::Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }];
                        w.frame(t, enter.to_vec(), true);
                    }
                }
                for _ in 0..30 {
                    t += 0.0167;
                    w.frame(t, Vec::new(), true);
                }
                let did = acted(&w);
                let case = format!("passes {passes}, gap {gap}, control {control}: painted {}, closed {}, acted {did}", painted.contains(title), closed(&w.app));
                if painted.contains(title) {
                    assert!(!did, "{case}: the input was made with {title} on screen — it acts on nothing");
                } else {
                    assert!(did, "{case}: the frame showed what the closing revealed — fresh input acts");
                }
                out.push((case, stale, did));
            }
        }
    }
    out
}

fn observe_run(w: &Window) -> Run {
    Run { obs: w.observe_now(), clicked: Vec::new(), max_age_ms: 0.0, notice: false, drain_frames: 0, expired: Vec::new() }
}

fn keys2(k: Key) -> [egui::Event; 2] {
    [egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }, egui::Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }]
}

/// Review 2, round 21: update notice over the Commander's Allow once; Tab, Tab, Esc in one
/// capture. The reviewer's case — Esc applied in a frame's last pass, that frame still painting
/// the notice — is among the cases, and its Enter authorizes nothing.
#[test]
fn an_enter_after_a_frame_that_still_paints_the_notice_never_answers() {
    let cases = painted_owner_cases(
        notice_over_allow_once,
        &|_| keys2(Key::Tab).into_iter().chain(keys2(Key::Tab)).chain(keys2(Key::Escape)).collect(),
        "The update was not installed",
        &|app| app.updater.notice.is_none(),
        &|w| sent(&observe_run(w), "request/respond") == 1,
    );
    assert!(cases.iter().any(|(_, stale, _)| *stale), "the reviewer's case (painted, already closed) is exercised: {cases:#?}");
}

/// Review 2, round 21, the terminal: the paste question over `echo held`; a click on its card's
/// body, Tab and Esc in one capture. While the frame returned still paints "Paste 2 lines?",
/// the Enter submits nothing; once the terminal was shown, it submits the line.
#[test]
fn an_enter_after_a_frame_that_still_paints_the_paste_question_never_submits() {
    let cases = painted_owner_cases(
        shell_line_under_paste_question,
        &|w| {
            let body = crate::ux_dialog::part_rect(&w.ctx, "paste", "title").expect("the question's title").center();
            let button = |pressed| egui::Event::PointerButton { pos: body, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            [egui::Event::PointerMoved(body), button(true), button(false)].into_iter().chain(keys2(Key::Tab)).chain(keys2(Key::Escape)).collect()
        },
        "Paste 2 lines?",
        &|app| app.browsers.terms.session_ids().first().is_some_and(|s| !app.browsers.terms.asks_paste(*s)),
        &|w| {
            let s = w.app.browsers.terms.session_ids()[0];
            String::from_utf8_lossy(&w.app.browsers.terms.get(s).expect("the session").typed_log).ends_with('\r')
        },
    );
    assert!(cases.iter().any(|(_, stale, _)| *stale), "the reviewer's case (painted, already closed) is exercised: {cases:#?}");
}

/// Follow-up to review 2, round 22 (stall/batch #1): a new pointer press belongs to what the
/// frame on screen painted too. Update notice over the Commander's Allow once; Tab, Tab, Esc in
/// one capture; a click on the Allow once row (under the notice's scrim). While the frame
/// returned still paints the notice, the click lands on its scrim and answers nothing; once the
/// Commander was shown, it answers once.
#[test]
fn a_click_after_a_frame_that_still_paints_the_notice_never_answers() {
    let cases = painted_owner_cases_with(
        notice_over_allow_once,
        &|_| keys2(Key::Tab).into_iter().chain(keys2(Key::Tab)).chain(keys2(Key::Escape)).collect(),
        "The update was not installed",
        &|app| app.updater.notice.is_none(),
        Some(&|w: &Window| (commander_first().0)(&w.ctx, &w.app)),
        &|w| sent(&observe_run(w), "request/respond") == 1,
    );
    assert!(cases.iter().any(|(_, stale, _)| *stale), "the reviewer's case (painted, already closed) is exercised: {cases:#?}");
}
