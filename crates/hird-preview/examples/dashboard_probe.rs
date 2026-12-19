//! Live check of the dashboard view (docs/19): opens the bundled renderer in the isolated
//! browser, pushes the fixture, and writes the painted page to a PPM file.
//!
//! HIRD_CEF_DIR=<runtime with this adapter> cargo run -p hird-preview --example dashboard_probe -- out.ppm [dark] [width] [height]
use hird_preview::{
    BrowserHost, Update, subprocess_entry,
    wire::{Action, DashboardEvent, Event},
};
use std::{
    io::Write,
    sync::mpsc,
    time::{Duration, Instant},
};

fn main() {
    if let Some(code) = subprocess_entry() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "dashboard.ppm".into());
    let dark = args.get(2).is_some_and(|a| a == "dark");
    let width: i32 = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(1400);
    let height: i32 = args.get(4).and_then(|a| a.parse().ok()).unwrap_or(1500);
    let (tx, wakes) = mpsc::channel();
    let mut host = BrowserHost::default();
    let tab = host.open_dashboard(move || {
        let _ = tx.send(());
    });
    tab.send(Action::Bounds { width, height, scale: 1.0 });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let mut surface = vec![0u8; (width * height * 4) as usize];
    let mut size = [0usize; 2];
    let mut ready = false;
    let mut pushed_at = None;
    let mut last_paint = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        while let Some(update) = tab.try_update() {
            match update {
                Update::Frame(frame) if !frame.popup => {
                    if frame.size != size {
                        size = frame.size;
                        surface = vec![0; size[0] * size[1] * 4];
                    }
                    let bytes = frame.bytes();
                    for [x, y, w, h] in frame.dirty.clone() {
                        for row in y..y + h {
                            let start = (row * size[0] + x) * 4;
                            surface[start..start + w * 4].copy_from_slice(&bytes[start..start + w * 4]);
                        }
                    }
                    last_paint = Instant::now();
                }
                Update::Event(Event::Dashboard(DashboardEvent::Size(h))) => {
                    eprintln!("page size {h}");
                    if !ready {
                        ready = true;
                        let state = hird_preview::dashboard::fixture_state(now, dark);
                        tab.send(Action::DashboardPush(state.to_string()));
                        pushed_at = Some(Instant::now());
                    }
                }
                Update::Event(Event::Dashboard(event)) => eprintln!("page said {event:?}"),
                Update::Event(Event::Error(e)) | Update::HostExited(e) => panic!("{e}"),
                Update::Event(Event::ConfirmExternalLink(url)) => eprintln!("link {url}"),
                _ => {}
            }
        }
        if pushed_at.is_some_and(|at| at.elapsed() > Duration::from_secs(3))
            && last_paint.elapsed() > Duration::from_millis(700)
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out (ready: {ready})");
        let _ = wakes.recv_timeout(Duration::from_millis(200));
    }
    let mut file = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
    write!(file, "P6\n{} {}\n255\n", size[0], size[1]).unwrap();
    for px in surface.as_chunks::<4>().0 {
        file.write_all(&[px[2], px[1], px[0]]).unwrap();
    }
    eprintln!("wrote {out}");
    drop(tab);
    hird_preview::finish_after_window_exit();
}
