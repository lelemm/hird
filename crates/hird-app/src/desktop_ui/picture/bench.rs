//! On-demand, isolated synthetic viewer. No hub, credentials or OS window.
//! Run one case per process so allocator and renderer high-water marks don't leak between cases.
//! HIRD_VIDEO_CASE=720,60,4,1,20 cargo test -p hird-app --lib video_latency -- --ignored --nocapture
//! Parameters: height, fps, streams (0 = control), busy (0/1), seconds.
use super::*;
use crate::offscreen::Gpu;
use hird_core::desktop_media::Synthetic;
use std::{
    env, fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

fn picture(red: u8) -> Vec<Vec<u8>> {
    (0..8)
        .map(|i| {
            let mut b = Vec::new();
            DesktopFrame {
                screen_width: 1280,
                screen_height: 720,
                x: 0,
                y: i * 90,
                width: 1280,
                height: 90,
            }
            .encode_header(&mut b);
            if i < 7 {
                b[0] = DesktopFrame::KIND_MORE;
            }
            b.extend(zstd::bulk::compress(&[red, 80, 125, 255].repeat(1280 * 90), 1).unwrap());
            b
        })
        .collect()
}

fn verify(pixels: &[u8], slot: usize, seq: u64, time: Duration) {
    // 512x288 tiles at (64,36), (704,36), (64,396), (704,396).
    let mut bits = 0u64;
    for n in 0..64 {
        let row = n / 16 + 4 * (slot / 2);
        let x = 80 + (slot % 2) * 640 + (n % 16) * 32;
        if pixels[(row * 1280 + x) * 4] >= 128 {
            bits |= 1 << n;
        }
    }
    assert_eq!(bits & 0xffff_ffff, seq);
    assert_eq!(u128::from(bits >> 32), time.as_millis() & 0xffff_ffff);
}

fn rss() -> u64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| {
            line.strip_prefix("VmRSS:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap()
}

fn cpu() -> f64 {
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    stat.rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .skip(11)
        .take(2)
        .map(|n| n.parse::<f64>().unwrap())
        .sum()
}

fn ui_cpu() -> f64 {
    fs::read_to_string("/proc/thread-self/schedstat")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<f64>()
        .unwrap()
        / 1e6
}

fn percentiles(values: &mut [u64]) -> [u64; 3] {
    if values.is_empty() {
        return [0; 3];
    }
    values.sort_unstable();
    [50, 95, 99].map(|p| values[(values.len() * p).div_ceil(100) - 1])
}

#[test]
#[ignore = "GPU benchmark, one synthetic case per process"]
fn video_latency() {
    let case = env::var("HIRD_VIDEO_CASE").unwrap_or_else(|_| "720,60,1,0,20".to_owned());
    let [height, fps, count, busy, seconds]: [u32; 5] = case
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let streams = count as usize;
    let ticks = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .unwrap();
    let ticks: f64 = std::str::from_utf8(&ticks.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let ctx = egui::Context::default();
    let mut gpu = pollster::block_on(Gpu::new([1280, 720], false)).unwrap();
    let _video_owner = env::var_os("HIRD_VIDEO_FALLBACK")
        .is_none()
        .then(|| gpu.install_video(&ctx));
    let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280., 720.));
    let raw = || egui::RawInput {
        screen_rect: Some(area),
        ..Default::default()
    };
    let input = input::Input::default();
    let pending = Arc::new(AtomicBool::new(false));
    let wake = pending.clone();
    ctx.set_request_repaint_callback(move |_| wake.store(true, Ordering::Release));
    let mut pic = Picture::default();
    let bands = [picture(60), picture(180)];
    let worker = Worker::start(ctx.clone()).unwrap();
    worker.send.send(bands[0].clone()).unwrap();
    assert!(pic.apply(&ctx, worker.recv.recv().unwrap().unwrap()));
    let mut out = ctx.run_ui(raw(), |ui| {
        paint(ui, pic.texture.as_ref().unwrap(), area, false, &input);
    });
    gpu.textures(&out.textures_delta);
    gpu.sample(&ctx, out.shapes, 1., &[0]);
    gpu.free(&out.textures_delta);
    out.textures_delta.clear();
    let initial = rss();
    let mut video = (streams > 0).then(|| {
        media::Video::new(
            &ctx,
            Synthetic {
                width: height * 16 / 9,
                height,
                fps,
                streams,
                burst: 1,
            },
            false,
        )
        .unwrap()
    });
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds.into());
    let mut report = start + Duration::from_secs(60);
    let (cpu0, ui0) = (cpu(), ui_cpu());
    let mut elapsed = vec![];
    let mut ui_times = vec![];
    let mut last = [0_u64; 4];
    let mut desktop = 0_u64;
    let mut sent = 0_u64;
    let mut tick = 0_u64;
    let mut missed = 0;
    let mut mark = 0;
    let mut peak = initial;
    while Instant::now() < end {
        tick += 1;
        // 59.94 Hz sweeps producer phase in ~16.7 s, even at exactly 60 fps.
        let due = start + Duration::from_secs_f64(tick as f64 * 1001. / 60_000.);
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        let current =
            u64::try_from(now.duration_since(start).as_nanos() * 60_000 / 1_001_000_000_000)
                .unwrap();
        if current > tick {
            missed += current - tick;
            tick = current;
        }
        if now >= report {
            eprintln!(
                "sec={} rss_kib={} presented={} recent_us={:?} missed_ticks={missed}",
                start.elapsed().as_secs(),
                rss(),
                elapsed.len(),
                percentiles(&mut elapsed[mark..])
            );
            mark = elapsed.len();
            report += Duration::from_secs(60);
        }
        if tick % 60 == 0 {
            peak = peak.max(rss());
        }
        // At most one full picture outstanding. Release the next after the previous draw.
        if busy != 0 && sent == desktop && sent < tick.div_ceil(2) {
            sent += 1;
            worker
                .send
                .send(bands[(sent % 2) as usize].clone())
                .unwrap();
        }
        if !pending.swap(false, Ordering::AcqRel) {
            continue;
        }
        let begin = Instant::now();
        if let Ok(patch) = worker.recv.try_recv() {
            assert!(pic.apply(&ctx, patch.unwrap()));
            desktop += 1;
        }
        let mut out = ctx.run_ui(raw(), |ui| {
            let texture = pic.texture.as_ref().unwrap();
            let rect = paint(ui, texture, area, false, &input);
            if let Some(v) = &mut video {
                v.paint(ui, area, rect, texture.size(), false);
            }
        });
        gpu.textures(&out.textures_delta);
        let (submitted, shown, pixels) = gpu.sample(
            &ctx,
            out.shapes,
            out.pixels_per_point,
            &[72, 144, 216, 288, 432, 504, 576, 648],
        );
        gpu.free(&out.textures_delta);
        out.textures_delta.clear();
        ui_times.push(u64::try_from((submitted - begin).as_micros()).unwrap());
        assert_eq!(pixels[0] > 120, desktop % 2 == 1);
        if let Some(v) = &video {
            for (slot, s) in v.slots.iter().enumerate() {
                if let Some((seq, time, ready)) = s.stamp {
                    verify(&pixels, slot, seq, time);
                    if seq == last[slot] {
                        continue;
                    }
                    assert!(seq > last[slot]);
                    last[slot] = seq;
                    elapsed.push(u64::try_from((shown - ready).as_micros()).unwrap());
                }
            }
        }
    }
    let wall = start.elapsed().as_secs_f64();
    let usage = (cpu() - cpu0) / ticks / wall * 100.;
    let ui = (ui_cpu() - ui0) / ui_times.len().max(1) as f64;
    let presented = elapsed.len() as u64;
    let (produced, pool_kib) = video.as_ref().map_or((0, 0), media::Video::stats);
    let consumed: u64 = last.iter().sum();
    let latency = percentiles(&mut elapsed);
    let final_rss = rss();
    eprintln!(
        "case={case} wall={wall:.3} produced={produced} shown={presented} skipped={} pending={} latency_us={latency:?} ui_us={:?} ui_cpu_ms={ui:.3} cpu={usage:.1}% rss_kib={initial}/{}/{} pool_peak_kib={pool_kib} draws={} desktop={desktop} missed_ticks={missed}",
        consumed - presented,
        produced.saturating_sub(consumed),
        percentiles(&mut ui_times),
        final_rss,
        peak.max(final_rss),
        ui_times.len()
    );
    drop(video);
    finish_video_workers();
    if streams != 0 {
        assert!(last[..streams].iter().all(|seq| *seq > 0));
        assert_eq!(pool_kib > 0, env::var_os("HIRD_VIDEO_FALLBACK").is_none());
    }
    if busy != 0 {
        assert!(desktop > 0);
    }
    if env::var_os("CI").is_none() {
        assert!(latency[1] <= 35_000);
    }
}

#[test]
#[ignore = "Offscreen GPU screenshots, HIRD_VIDEO_SHOTS optionally saves PNGs"]
fn video_scenes() {
    let ctx = egui::Context::default();
    let mut gpu = pollster::block_on(Gpu::new([1280, 720], false)).unwrap();
    let _video_owner = gpu.install_video(&ctx);
    let mut pic = Picture::default();
    let frame = decode(&mut Default::default(), &picture(180), None).unwrap();
    assert!(pic.apply(&ctx, frame));
    let texture = pic.texture.as_ref().unwrap();
    let mut input = input::Input::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280., 720.));
    for (name, streams, zoom) in [("tiles", 4, 1.), ("clip", 1, 1.), ("pan", 1, 2.)] {
        let mut video =
            media::Video::demo(&ctx, if streams == 4 { "4" } else { "overlay" }).unwrap();
        input.zoom = zoom;
        input.pan = vec2(-0.5, -0.5);
        let area = if streams == 4 {
            screen
        } else {
            screen.with_max_x(960.)
        };
        let start = Instant::now();
        loop {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let target = paint(ui, texture, area, false, &input);
                    video.paint(ui, area, target, texture.size(), false);
                },
            );
            gpu.textures(&out.textures_delta);
            if video.slots.iter().all(|s| s.stamp.is_some()) {
                let img = gpu.picture(&ctx, out.shapes, out.pixels_per_point).unwrap();
                if streams == 1 {
                    // Desktop starts at y=90 when letterboxed. At 2x zoom,
                    // panning to the top left aligns its origin with the pane.
                    let (x, y) = if zoom == 1. { (120, 162) } else { (240, 144) };
                    assert!(img[(x - 1, y)].r().abs_diff(180) <= 1);
                    assert!(img[(x, y - 1)].r().abs_diff(180) <= 1);
                    assert!(img[(x, y)].r().abs_diff(180) > 10);
                } else {
                    for (x, y) in [(80, 72), (720, 72), (80, 432), (720, 432)] {
                        assert!(img[(x, y)].r().abs_diff(180) > 10);
                    }
                }
                if let Some(path) = env::var_os("HIRD_VIDEO_SHOTS") {
                    fs::create_dir_all(&path).unwrap();
                    crate::screenshot::write_png(
                        &std::path::PathBuf::from(path).join(format!("{name}.png")),
                        &img,
                    )
                    .unwrap();
                }
                gpu.free(&out.textures_delta);
                out.textures_delta.clear();
                break;
            }
            gpu.free(&out.textures_delta);
            out.textures_delta.clear();
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(10));
        }
    }
    // Rapid hide, reopen and immediate quit must also retire uploads
    // belonging to previous viewers before the Vulkan driver unloads.
    for _ in 0..6 {
        let viewer = media::Video::demo(&ctx, "4").unwrap();
        thread::sleep(Duration::from_millis(4));
        drop(viewer);
    }
    finish_video_workers();
}
