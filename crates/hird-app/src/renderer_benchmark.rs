//! Offline fleet demo measurements for the Windows capture lane.
use crate::app::HirdApp;
use egui::{Context, Event};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{AcqRel, Relaxed, Release}};
use std::time::{Duration, Instant};
use hird_core::display::{InUse, Renderer};

struct Probe {
    path: std::path::PathBuf,
    start: Instant,
    phase: AtomicUsize,
    pending: AtomicUsize,
    input_notification: AtomicBool,
    startup: Mutex<Startup>,
    frames: AtomicU64,
    requests: AtomicU64,
    inputs: AtomicU64,
    ticks: AtomicU64,
    proof: AtomicU64,
    burst_enqueued: AtomicU64,
    burst_rendering: AtomicU64,
    max_raw_us: AtomicU64,
    max_present_us: AtomicU64,
    burst_samples: AtomicU64,
}

#[derive(Default)]
struct Startup {
    dxgi: Duration,
    wgl_probe: Duration,
    mesa_load: Option<Duration>,
    context_painter: Duration,
    hidden_preflight: Duration,
    app_started: Option<Instant>,
}

static PROBE: OnceLock<Probe> = OnceLock::new();

pub(crate) fn configure(demo: bool) -> Option<[f32; 2]> {
    if !demo {
        return None;
    }
    let path = std::env::var_os("HIRD_EGUI_SPIKE")?;
    PROBE.set(Probe {
        path: path.into(),
        start: Instant::now(),
        phase: 0.into(),
        pending: 0.into(),
        input_notification: false.into(),
        startup: Mutex::default(),
        frames: 0.into(),
        requests: 0.into(),
        inputs: 0.into(),
        ticks: 0.into(),
        proof: 0.into(),
        burst_enqueued: 0.into(),
        burst_rendering: 0.into(),
        max_raw_us: 0.into(),
        max_present_us: 0.into(),
        burst_samples: 0.into(),
    }).ok()?;
    Some([960., 600.])
}

pub(crate) fn record_detection(dxgi: Duration, wgl: Duration) {
    if let Some(probe) = PROBE.get() {
        let mut startup = probe.startup.lock().expect("benchmark startup");
        startup.dxgi = dxgi;
        startup.wgl_probe = wgl;
    }
}

pub(crate) fn app_start() {
    if let Some(probe) = PROBE.get() {
        probe.startup.lock().expect("benchmark startup").app_started = Some(Instant::now());
    }
}

pub(crate) fn observe(settings: &mut eframe::SoftwareGl) {
    if PROBE.get().is_none() {
        return;
    }
    settings.startup_observer = Some(|stage, elapsed| {
        let mut startup = PROBE.get().expect("enabled benchmark").startup.lock().expect("benchmark startup");
        match stage {
            eframe::SoftwareGlStage::LoadDriver => startup.mesa_load = Some(elapsed),
            eframe::SoftwareGlStage::Context => startup.context_painter = elapsed,
            eframe::SoftwareGlStage::Preflight => startup.hidden_preflight = elapsed,
        }
    });
    settings.synthetic_input = Some(|| {
        PROBE.get().is_some_and(|probe| probe.input_notification.swap(false, Relaxed))
    });
}

pub(crate) fn prepare(cc: &eframe::CreationContext<'_>, app: &mut HirdApp, choice: Renderer, in_use: &InUse) {
    let Some(p) = PROBE.get() else { return };
    let Some(hub) = app.demo.as_ref() else { return };
    hub.play(hird_core::demo::Scene::LongConversation);
    hub.drain();
    app.open(&hird_core::demo::threads::parser(), None);
    let renderer = choice.id().to_owned();
    let backend = in_use.backend.clone().unwrap_or_else(|| "OpenGL".into());
    let adapter = in_use.adapter.clone().unwrap_or_default();
    let driver = cc.wgpu_render_state.as_ref().map(|rs| rs.adapter.get_info().driver_info)
        .or_else(|| {
            use eframe::glow::HasContext;
            cc.gl.as_ref().map(|gl| format!("{:?}", gl.version()))
        }).unwrap_or_default();
    let fallback = in_use.fell_back.clone().unwrap_or_default();
    // Labels in the fixed capture protocol have a limited alphabet.
    let label = |value: &str| {
        value.chars().map(|c| {
            if c.is_ascii_alphanumeric() || "- ._+(),:;=[]{}\"@#%&".contains(c) { c } else { ' ' }
        }).take(240).collect::<String>()
    };
    cc.egui_ctx.data_mut(|d| d.insert_temp(egui::Id::unique("renderer-benchmark"), (
        label(&renderer), label(&backend), label(&adapter), label(&driver), label(&fallback),
    )));
    cc.egui_ctx.set_repaint_observer(move |_| {
        p.requests.fetch_add(1, Relaxed);
    });
}

fn elapsed_us(probe: &Probe) -> u64 {
    u64::try_from(probe.start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

pub(crate) fn root_present() {
    let Some(probe) = PROBE.get() else { return };
    let start = probe.burst_rendering.swap(0, Relaxed);
    if start != 0 {
        probe.max_present_us.fetch_max(elapsed_us(probe).saturating_sub(start), Relaxed);
        probe.burst_samples.fetch_add(1, Release);
    }
}

pub(crate) fn input(app: &mut HirdApp, ctx: &Context, raw: &mut egui::RawInput) {
    let Some(p) = PROBE.get() else { return };
    p.frames.fetch_add(1, Relaxed);
    let batch = p.pending.swap(0, AcqRel);
    if batch == 0 {
        return;
    }
    let start = p.burst_enqueued.swap(0, Relaxed);
    if start != 0 {
        p.max_raw_us.fetch_max(elapsed_us(p).saturating_sub(start), Relaxed);
        p.burst_rendering.store(start, Relaxed);
    }
    match p.phase.load(Relaxed) {
        2 => {
            if let Some(draft) = app.open_composer() {
                ctx.memory_mut(|m| m.request_focus(crate::composer::composer_id(&draft)));
                raw.events.push(Event::Text("a".repeat(batch)));
                p.inputs.fetch_add(batch as u64, Relaxed);
            }
        }
        3 => {
            let rect = ctx.content_rect();
            raw.events.push(Event::PointerMoved(rect.min + egui::vec2(rect.width() * 0.72, rect.height() * 0.45)));
            raw.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0., 3. * batch as f32),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            });
            p.inputs.fetch_add(batch as u64, Relaxed);
        }
        4 => {
            let key = hird_core::demo::threads::parser();
            if let Some(hub) = app.demo.as_ref() {
                hub.benchmark_stream(&key);
            }
            app.open(&key, None);
            p.inputs.fetch_add(1, Relaxed);
        }
        _ => {}
    }
}

pub(crate) fn tick() {
    if let Some(p) = PROBE.get() {
        p.ticks.fetch_add(1, Relaxed);
    }
}

pub(crate) fn frame(app: &HirdApp, ctx: &Context) {
    let Some(p) = PROBE.get() else { return };
    match p.phase.load(Relaxed) {
        2 => {
            if let Some(draft) = app.open_composer().and_then(|key| app.client.draft(&key)) {
                p.proof.store(draft.text.len() as u64, Relaxed);
            }
        }
        3 if app.ui.away_from_end.is_some() => { p.proof.fetch_add(1, Relaxed); }
        4 if app.demo.as_ref().is_some_and(|hub| hub.busy()) => { p.proof.fetch_add(1, Relaxed); }
        _ => {}
    }
    type Metadata = (String, String, String, String, String);
    let Some((renderer, backend, adapter, driver, fallback)) =
        ctx.data_mut(|d| d.remove_temp::<Metadata>(egui::Id::unique("renderer-benchmark"))) else { return };
    let size = ctx.content_rect().size() * ctx.pixels_per_point();
    let startup = json!({
        "phase": "startup", "renderer": renderer, "backend": backend, "adapter": adapter,
        "driver": driver, "fallback": fallback, "firstUiMs": p.start.elapsed().as_secs_f64() * 1000.,
        "widthPx": size.x.round(), "heightPx": size.y.round(),
    });
    let diagnostics = {
        let timing = p.startup.lock().expect("benchmark startup");
        timing.mesa_load.map(|load| {
            let millis = |duration: Duration| duration.as_secs_f64() * 1000.;
            json!({
                "phase": "startup",
                "dxgiMs": millis(timing.dxgi),
                "wglProbeMs": millis(timing.wgl_probe),
                "mesaLoadMs": millis(load),
                "contextPainterMs": millis(timing.context_painter),
                "hiddenPreflightMs": millis(timing.hidden_preflight),
                "firstUiAfterCreationMs": millis(timing.app_started.map_or(Duration::ZERO, |at| at.elapsed())),
            })
        })
    };
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = measure(p, &ctx, startup, diagnostics);
        if let Err(error) = &result {
            eprintln!("egui capture: {error}");
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    });
}

fn measure(p: &Probe, ctx: &Context, startup: Value, diagnostics: Option<Value>) -> std::io::Result<()> {
    let mut file = BufWriter::new(File::create(&p.path)?);
    writeln!(file, "{startup}")?;
    file.flush()?;
    let mut diagnostics_file = None;
    if let (Some(path), Some(diagnostics)) = (std::env::var_os("HIRD_EGUI_SPIKE_DIAGNOSTICS"), diagnostics) {
        let mut output = File::create(path)?;
        writeln!(output, "{diagnostics}")?;
        diagnostics_file = Some(output);
    }
    std::thread::sleep(Duration::from_secs(3));
    let counters = || [p.frames.load(Relaxed), p.requests.load(Relaxed), p.inputs.load(Relaxed), p.ticks.load(Relaxed)];
    for (index, phase) in ["idle", "typing", "scroll", "stream"].into_iter().enumerate() {
        p.pending.store(0, Relaxed);
        p.proof.store(0, Relaxed);
        let before = counters();
        let cpu = hird_winsys::benchmark_process_cpu_ms()?;
        let start = Instant::now();
        p.phase.store(index + 1, Relaxed);
        match phase {
            "typing" | "scroll" => {
                let hz = if phase == "typing" { 10 } else { 30 };
                for n in 1..=hz * 5 {
                    if diagnostics_file.is_some() && (phase == "typing" || n == 1) {
                        let _ = p.burst_enqueued.compare_exchange(
                            0, elapsed_us(p), Relaxed, Relaxed,
                        );
                    }
                    p.pending.fetch_add(1, Release);
                    p.input_notification.store(true, Relaxed);
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_secs_f64(f64::from(n) / f64::from(hz)).saturating_sub(start.elapsed()));
                }
            }
            "stream" => {
                p.pending.store(1, Relaxed);
                ctx.request_repaint();
                std::thread::sleep(Duration::from_secs(5));
            }
            _ => std::thread::sleep(Duration::from_secs(5)),
        }
        let cpu = hird_winsys::benchmark_process_cpu_ms()? - cpu;
        let elapsed = start.elapsed();
        p.phase.store(0, Relaxed);
        let after = counters();
        let delta = |i: usize| after[i].saturating_sub(before[i]);
        let record = json!({
            "phase": phase, "wallMs": elapsed.as_secs_f64() * 1000., "cpuMs": cpu, "frames": delta(0),
            "repaintRequests": delta(1), "inputs": delta(2), "streamTicks": delta(3),
            "proof": p.proof.load(Relaxed),
        });
        writeln!(file, "{record}")?;
        file.flush()?;
        std::thread::sleep(Duration::from_secs(1));
    }
    if let Some(mut output) = diagnostics_file {
        let samples = p.burst_samples.load(std::sync::atomic::Ordering::Acquire);
        let data = json!({
            "phase": "first-input",
            "samples": samples,
            "maxRawMs": p.max_raw_us.load(Relaxed) as f64 / 1000.,
            "maxPresentMs": p.max_present_us.load(Relaxed) as f64 / 1000.,
        });
        writeln!(output, "{data}")?;
    }
    Ok(())
}
