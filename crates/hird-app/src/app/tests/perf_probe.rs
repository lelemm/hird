//! Frame cost by scenario (invariant 7), for the review: run with
//! `cargo test --release -p hird-app --lib perf_probe -- --ignored --nocapture`.

use super::*;

fn pending(_ctx: &egui::Context) -> bool {
    !crate::input_queue::on(_ctx).lock().expect("the input queue").is_empty()
}

struct Meter {
    ctx: egui::Context,
    app: HirdApp,
    t: f64,
    frames: usize,
    passes: usize,
    busy: std::time::Duration,
    worst: std::time::Duration,
}

impl Meter {
    fn new() -> Self {
        Self::with_threads(0)
    }

    /// The demo window with `extra` more ordinary threads in the sidebar (the footprint
    /// budget's "5 000 cached threads").
    fn with_threads(extra: usize) -> Self {
        let ctx = egui::Context::default();
        let mut app = demo_app(&ctx);
        app.apply(vec![Action::Open(threads::fix())]);
        let template = app.client.state.summary(&threads::fix()).expect("the demo thread").clone();
        let target = threads::fix().target;
        let now = app.now();
        for index in 0..extra {
            let mut thread = template.clone();
            thread.id = hird_core::ThreadKey::new(target.clone(), format!("probe-thread-{index:04}").as_str()).thread;
            thread.title = format!("Probe thread {index}: refactor the session reducer");
            thread.preview = "Looked at the reducer and the journal; the replay is fine now.".into();
            thread.spawned_by = None;
            thread.root = None;
            thread.state = hird_protocol::ThreadState::Idle;
            thread.archived = false;
            thread.turn_active = None;
            thread.children = 0;
            thread.updated_at = hird_core::time::timestamp(now - 3_600 - ((index as i64 * 7_919) % 900_000));
            app.client.state.upsert_summary(&target, thread);
        }
        let mut m = Self { ctx, app, t: 10.0, frames: 0, passes: 0, busy: std::time::Duration::ZERO, worst: std::time::Duration::ZERO };
        for _ in 0..60 {
            m.frame(vec![]);
        }
        m.reset();
        m
    }

    fn reset(&mut self) {
        self.frames = 0;
        self.passes = 0;
        self.busy = std::time::Duration::ZERO;
        self.worst = std::time::Duration::ZERO;
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.t += 1.0 / 60.0;
        let mut raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), time: Some(self.t), events, ..Default::default() };
        let start = std::time::Instant::now();
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut raw);
        let mut frame = eframe::Frame::_new_kittest();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| eframe::App::ui(app, ui, &mut frame));
        let took = start.elapsed();
        self.passes += out.platform_output.num_completed_passes;
        out.textures_delta.clear();
        self.frames += 1;
        self.busy += took;
        self.worst = self.worst.max(took);
    }

    /// One batch, then the frames the window runs until its input is all delivered.
    fn batch(&mut self, events: Vec<egui::Event>) {
        self.frame(events);
        let mut n = 0;
        while pending(&self.ctx) && n < 64 {
            self.frame(vec![]);
            n += 1;
        }
    }

    fn report(&self, name: &str, batches: usize) {
        println!(
            "| {name} | {batches} | {} | {} | {:.2} | {:.2} | {:.2} |",
            self.frames,
            self.passes,
            self.passes as f64 / self.frames.max(1) as f64,
            self.busy.as_secs_f64() * 1000.0 / self.frames.max(1) as f64,
            self.worst.as_secs_f64() * 1000.0
        );
    }
}

fn composer_at(m: &Meter) -> egui::Pos2 {
    m.ctx.read_response(crate::composer::composer_id(&DraftRef::Thread(threads::fix()))).map(|r| r.rect.center()).expect("the composer")
}

#[test]
#[ignore = "a measurement: run in release with --ignored --nocapture"]
fn perf_probe() {
    println!("| Scenario | Input batches | Frames | Passes | Passes per frame | Mean ms per frame | Worst ms |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    let mut m = Meter::new();
    for _ in 0..300 {
        m.batch(vec![]);
    }
    m.report("idle", 0);

    let mut m = Meter::new();
    let at = composer_at(&m);
    m.batch(vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
    m.batch(vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
    for _ in 0..30 {
        m.batch(vec![]);
    }
    m.reset();
    let key = |pressed| egui::Event::Key { key: egui::Key::A, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
    for _ in 0..100 {
        m.batch(vec![key(true), egui::Event::Text("a".into()), key(false)]);
    }
    m.report("typing (a letter a frame)", 100);

    let mut m = Meter::new();
    let at = composer_at(&m);
    for _ in 0..30 {
        m.batch(vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
        m.batch(vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
        for _ in 0..20 {
            m.frame(vec![]);
        }
    }
    let idle = 30 * 20;
    m.report(&format!("a click (press, release a frame apart; plus {idle} idle frames)"), 60);

    let mut m = Meter::new();
    let at = composer_at(&m);
    for _ in 0..30 {
        m.batch(vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Text("x".into()),
        ]);
        for _ in 0..20 {
            m.frame(vec![]);
        }
    }
    m.report(&format!("click-and-type in one batch (plus {idle} idle frames)"), 30);

    let mut m = Meter::new();
    let over = m.ctx.read_response(crate::composer::composer_id(&DraftRef::Thread(threads::fix()))).map(|r| r.rect.center_top() - egui::vec2(0.0, 200.0)).expect("the composer");
    m.batch(vec![egui::Event::PointerMoved(over)]);
    m.reset();
    for i in 0..100 {
        let dy = if (i / 25) % 2 == 0 { 40.0 } else { -40.0 };
        m.batch(vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, dy), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE }]);
    }
    m.report("wheel over the transcript (a notch a frame)", 100);

    // The same window with 5 000 more threads in the sidebar.
    let mut m = Meter::with_threads(5_000);
    for _ in 0..100 {
        m.frame(vec![]);
    }
    m.report("5 000 threads: a frame (repaint, no input)", 0);

    let mut m = Meter::with_threads(5_000);
    let at = composer_at(&m);
    m.batch(vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
    m.batch(vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
    m.reset();
    for _ in 0..100 {
        m.batch(vec![key(true), egui::Event::Text("a".into()), key(false)]);
    }
    m.report("5 000 threads: typing (a letter a frame)", 100);

    // The pointer resting on the list holds its order (D116) while the window repaints.
    let mut m = Meter::with_threads(5_000);
    let over = m.app.ui.list_rect.map(|r| r.center()).expect("the sidebar list");
    m.batch(vec![egui::Event::PointerMoved(over)]);
    m.reset();
    for _ in 0..20 {
        m.frame(vec![]);
    }
    m.report("5 000 threads: pointer on the sidebar (a frame, order held)", 0);

    // The worst case for the sidebar cache: the state changes before every frame, as when a
    // thread streams (its summary's preview and time move with each event).
    let mut m = Meter::with_threads(5_000);
    let target = threads::fix().target;
    let key = hird_core::ThreadKey::new(target.clone(), "probe-thread-0000");
    for i in 0..100 {
        let mut summary = m.app.client.state.summary(&key).expect("a probe thread").clone();
        summary.preview = format!("Streaming, event {i}: the reducer replays the journal.");
        summary.updated_at = hird_core::time::timestamp(m.app.now());
        m.app.client.state.upsert_summary(&target, summary);
        m.frame(vec![]);
    }
    m.report("5 000 threads: the state changes every frame (a streamed summary a frame)", 0);
}
