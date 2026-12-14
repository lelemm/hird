use super::*;
use crossbeam_utils::atomic::AtomicCell;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

#[test]
fn desktop_clip_crops_without_recentring_as_picture_changes() {
    let mut view = Viewport {
        area: rect(0., 0., 300., 200.),
        picture: rect(0., 25., 300., 150.),
        desktop: [600, 300],
        turns: 0,
    };
    let tile = Placement::Desktop {
        rect: rect(100., -50., 200., 200.),
        clip: Some(rect(120., 0., 100., 100.)),
    };
    let mapped = tile.map(view, [100, 100]).unwrap();
    assert_eq!(mapped.dest, rect(50., 0., 100., 100.));
    assert_eq!(mapped.clip, rect(60., 25., 50., 50.));
    view.picture = rect(-150., -25., 600., 300.);
    let zoomed = tile.map(view, [100, 100]).unwrap();
    assert_eq!(zoomed.dest, rect(-50., -75., 200., 200.));
    assert_eq!(zoomed.clip, rect(0., 0., 70., 75.));
    view.desktop = [1200, 600];
    assert!(tile.map(view, [100, 100]).is_none());
}

#[test]
fn rotation_follows_desktop_and_floating_is_independent() {
    let picture = rect(4., 8., 128., 128.);
    let tile = Placement::Desktop {
        rect: rect(16., 32., 64., 32.),
        clip: None,
    };
    let floating = Placement::Floating(rect(100., 100., 64., 64.));
    for (turns, expected) in [
        (0, rect(20., 40., 64., 32.)),
        (1, rect(68., 24., 32., 64.)),
        (2, rect(52., 72., 64., 32.)),
        (3, rect(36., 56., 32., 64.)),
    ] {
        let view = Viewport {
            area: picture,
            picture,
            desktop: [128, 128],
            turns,
        };
        let m = tile.map(view, [64, 32]).unwrap();
        assert_eq!(
            m,
            Mapped {
                dest: expected,
                clip: expected,
                turns
            }
        );
        let f = floating.map(view, [64, 32]).unwrap();
        assert_eq!(f.dest, rect(68., 88., 64., 32.));
        assert_eq!(f.turns, 0);
    }
}

#[test]
fn invalid_geometry_is_invisible() {
    let r = rect(0., 0., 100., 100.);
    let view = Viewport {
        area: r,
        picture: r,
        desktop: [100, 100],
        turns: 0,
    };
    for invalid in [
        rect(f32::NAN, 0., 7., 5.),
        rect(0., 0., 0., 5.),
        rect(0., 0., 5., -1.),
    ] {
        assert!(
            Placement::Desktop {
                rect: r,
                clip: Some(invalid)
            }
            .map(view, [1, 1])
            .is_none()
        );
        assert!(Placement::Floating(invalid).map(view, [1, 1]).is_none());
    }
}

#[derive(Default, Clone)]
struct Feed(Arc<AtomicCell<Option<Presentation>>>);
impl VideoSource for Feed {
    fn take(&mut self) -> Option<Presentation> {
        self.0.take()
    }
}

fn frame(sequence: u64) -> Frame {
    Frame {
        generation: 1,
        sequence,
        timestamp: Duration::from_millis(sequence),
        ready: Instant::now(),
        width: 16,
        height: 16,
        format: PixelFormat::Rgba8Opaque,
        rgba: vec![255; 1024],
    }
}

fn fixture() -> (MediaLayer, Feed) {
    let mut layer = MediaLayer::new(Arc::new(|| {})).unwrap();
    let feed = Feed::default();
    assert!(layer.add(0, 1, Box::new(feed.clone())));
    (layer, feed)
}

#[test]
fn replacements_and_removals_retire_previous_pixels_even_with_no_new_frame() {
    let (mut layer, feed) = fixture();
    feed.0.store(Some(Presentation::Frame(frame(1))));
    assert!(matches!(layer.take(0), Some(Presentation::Frame(_))));
    assert!(!layer.add(MAX_STREAMS, 2, Box::<Feed>::default()));
    assert!(layer.add(0, 2, Box::new(feed.clone())));
    layer.remove(0, 1);
    feed.0.store(Some(Presentation::Frame(frame(2))));
    assert!(matches!(layer.take(0), Some(Presentation::Clear)));
    layer.remove(0, 2);
    assert!(matches!(layer.take(0), Some(Presentation::Clear)));
    assert!(layer.take(0).is_none());
    assert!(!layer.add(0, 2, Box::new(feed)));
}

#[test]
fn drops_malformed_stale_and_excess_frames_before_rendering() {
    let (mut layer, feed) = fixture();
    for (width, height) in [(u32::MAX, u32::MAX), (1081, 1081), (16, 17), (15, 16)] {
        let f = Frame {
            width,
            height,
            ..frame(1)
        };
        feed.0.store(Some(Presentation::Frame(f)));
        assert!(layer.take(0).is_none());
    }
    assert_eq!(byte_len(1080, 1920), Some(MAX_BYTES));
    feed.0.store(Some(Presentation::Frame(frame(2))));
    assert!(matches!(layer.take(0), Some(Presentation::Frame(_))));
    for seq in [2, 1] {
        feed.0.store(Some(Presentation::Frame(frame(seq))));
        assert!(layer.take(0).is_none());
    }
    layer.slots[0].next = Some(Instant::now() + Duration::from_secs(60));
    feed.0.store(Some(Presentation::Frame(frame(3))));
    assert!(layer.take(0).is_none());
    feed.0.store(Some(Presentation::Clear));
    assert!(matches!(layer.take(0), Some(Presentation::Clear)));
}

#[test]
fn silence_pauses_once_and_a_new_size_resumes() {
    let (mut layer, feed) = fixture();
    feed.0.store(Some(Presentation::Frame(frame(1))));
    assert!(matches!(layer.take(0), Some(Presentation::Frame(_))));
    layer.slots[0].expires = Some(Instant::now());
    assert!(matches!(layer.take(0), Some(Presentation::Paused)));
    assert!(layer.take(0).is_none());
    let resized = Frame {
        width: 32,
        rgba: vec![255; 2048],
        ..frame(2)
    };
    feed.0.store(Some(Presentation::Frame(resized)));
    assert!(matches!(
        layer.take(0),
        Some(Presentation::Frame(Frame { width: 32, .. }))
    ));
}

#[test]
fn rejects_bad_scripts_before_starting_threads() {
    let cfg = Synthetic::default();
    for invalid in [
        Synthetic { fps: 61, ..cfg },
        Synthetic { streams: 5, ..cfg },
        Synthetic { width: 0, ..cfg },
        Synthetic { fps: 0, ..cfg },
        Synthetic { burst: 9, ..cfg },
    ] {
        assert!(MediaLayer::synthetic(invalid, Arc::new(|| {})).is_err());
    }
}

/// Separate dispatch cost from the frontend tests, which also render and
/// verify the marker. Exercises a real timed pause and wake with no polling.
#[test]
#[ignore = "on-demand wall clock and video load"]
fn media_handoff_latency() {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let cfg = Synthetic {
        streams: 4,
        fps: 60,
        ..Synthetic::default()
    };
    let mut layer = MediaLayer::synthetic_sequence(
        &[
            (cfg, Duration::from_secs(5)),
            (
                Synthetic { burst: 0, ..cfg },
                SILENCE + Duration::from_millis(500),
            ),
            (
                Synthetic {
                    width: 1920,
                    height: 1080,
                    fps: 30,
                    ..cfg
                },
                Duration::from_secs(1),
            ),
        ],
        Arc::new(move || {
            let _ = tx.try_send(());
        }),
    )
    .unwrap();
    let mut pauses = [0; MAX_STREAMS];
    let mut resumed = [false; MAX_STREAMS];
    let mut samples = Vec::new();
    while !resumed.iter().all(|r| *r) {
        rx.recv_timeout(Duration::from_secs(4)).unwrap();
        for slot in 0..MAX_STREAMS {
            match layer.take(slot) {
                Some(Presentation::Paused) => pauses[slot] += 1,
                Some(Presentation::Frame(frame)) => {
                    if frame.width == 1920 {
                        resumed[slot] = true;
                    } else {
                        samples.push(frame.ready.elapsed());
                    }
                    layer.recycle(slot, frame.generation, frame.rgba);
                }
                Some(Presentation::Clear) => panic!("no remove in script"),
                None => {}
            }
        }
    }
    assert_eq!(pauses, [1; MAX_STREAMS]);
    samples.sort_unstable();
    let p = |q: usize| samples[(samples.len() - 1) * q / 100];
    eprintln!(
        "4 × 720p60 publication to take n={} p50 {:?} p95 {:?} p99 {:?}",
        samples.len(),
        p(50),
        p(95),
        p(99)
    );
    if std::env::var_os("CI").is_none() {
        assert!(p(95) <= Duration::from_millis(5));
    }
}
