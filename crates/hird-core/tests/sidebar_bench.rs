mod common;

use std::{hint::black_box, time::Instant};

use hird_core::{
    ThreadKey,
    attention::AttentionMap,
    demo::threads,
    sidebar::{Grouping, Open, Ordering, Steady, sections},
    time::Zone,
};

#[test]
#[ignore = "on-demand release sidebar projection benchmark"]
fn linked_workers_sidebar() {
    for count in [300, 2_000, 5_000] {
        let (mut client, _) = common::boot();
        let root = threads::orchestrator();
        let template = client.state.summary(&root).unwrap().clone();
        client.state.threads.retain(|key, _| *key == root);
        client.state.hints.clear();
        let summary = &mut client.state.threads.get_mut(&root).unwrap().summary;
        summary.archived = false;
        summary.spawned_by = None;
        for index in 0..count {
            let id = format!("bench-worker-{index:04}");
            let target = root.target.clone();
            let key = ThreadKey::new(target.clone(), id.as_str());
            let mut worker = template.clone();
            worker.id = key.thread;
            worker.title = id;
            worker.spawned_by = Some(root.address());
            worker.root = Some(root.address());
            worker.state = hird_protocol::ThreadState::Idle;
            worker.archived = false;
            worker.turn_active = None;
            worker.children = 0;
            client.state.upsert_summary(&target, worker);
        }
        let map = AttentionMap::compute(&client.state);
        let project = || {
            sections(
                black_box(&client.state),
                &map,
                Grouping::default(),
                Ordering::default(),
                "",
                Open::default(),
                common::NOW,
                Zone::UTC,
            )
        };
        let first = project();
        let visible: Vec<_> = first
            .iter()
            .flat_map(|section| section.visible_rows())
            .map(|row| &row.key)
            .collect();
        assert_eq!(
            visible,
            [&root],
            "the linked workers belong in the parent's agents panel"
        );
        for _ in 0..5 {
            black_box(project());
        }
        let mut samples: Vec<_> = (0..31)
            .map(|_| {
                let start = Instant::now();
                black_box(project());
                start.elapsed()
            })
            .collect();
        samples.sort_unstable();
        println!(
            "{count:>5} linked workers  median {:>7.1} µs  p95 {:>7.1} µs",
            samples[samples.len() / 2].as_secs_f64() * 1e6,
            samples[(samples.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6
        );
    }
}

/// The main list with many ordinary threads in one group, the shape of the footprint budget's
/// "5 000 cached threads": every row is sorted, laid out and (with a filter) matched.
/// `cargo test --release -p hird-core --test sidebar_bench -- --ignored --nocapture`
#[test]
#[ignore = "on-demand release sidebar projection benchmark"]
fn ordinary_threads_sidebar() {
    for count in [300, 2_000, 5_000] {
        let (mut client, _) = common::boot();
        let root = threads::orchestrator();
        let template = client.state.summary(&root).unwrap().clone();
        client.state.threads.clear();
        client.state.hints.clear();
        for index in 0..count {
            let id = format!("bench-thread-{index:04}");
            let target = root.target.clone();
            let key = ThreadKey::new(target.clone(), id.as_str());
            let mut thread = template.clone();
            thread.id = key.thread;
            thread.title = format!("Bench thread {index}: refactor the session reducer");
            thread.preview = "Looked at the reducer and the journal; the replay is fine now.".into();
            thread.spawned_by = None;
            thread.root = None;
            thread.state = hird_protocol::ThreadState::Idle;
            thread.archived = false;
            thread.turn_active = None;
            thread.children = 0;
            // Scattered update times, so the sort does real work.
            thread.updated_at = hird_core::time::timestamp(common::NOW - ((index as i64 * 7_919) % 900_000));
            client.state.upsert_summary(&target, thread);
        }
        let map = AttentionMap::compute(&client.state);
        for (label, filter) in [("no filter", ""), ("filter", "thread 4")] {
            let project = || {
                sections(
                    black_box(&client.state),
                    &map,
                    Grouping::default(),
                    Ordering::default(),
                    filter,
                    Open::default(),
                    common::NOW,
                    Zone::UTC,
                )
            };
            let rows: usize = project().iter().map(|section| section.visible_rows().len()).sum();
            assert!(rows > 0, "the threads are listed");
            for _ in 0..3 {
                black_box(project());
            }
            let mut samples: Vec<_> = (0..21)
                .map(|_| {
                    let start = Instant::now();
                    black_box(project());
                    start.elapsed()
                })
                .collect();
            samples.sort_unstable();
            println!(
                "{count:>5} ordinary threads, {label:<9} ({rows:>5} rows)  median {:>8.1} µs  p95 {:>8.1} µs",
                samples[samples.len() / 2].as_secs_f64() * 1e6,
                samples[(samples.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6
            );
        }
    }
}

/// The list's order held while the pointer is on it (D116): the same sections reordered as last
/// shown, every frame. `cargo test --release -p hird-core --test sidebar_bench -- --ignored --nocapture`
#[test]
#[ignore = "on-demand release sidebar projection benchmark"]
fn held_order_sidebar() {
    for count in [300, 2_000, 5_000] {
        let (mut client, _) = common::boot();
        let root = threads::orchestrator();
        let template = client.state.summary(&root).unwrap().clone();
        client.state.threads.clear();
        client.state.hints.clear();
        for index in 0..count {
            let id = format!("bench-thread-{index:04}");
            let target = root.target.clone();
            let key = ThreadKey::new(target.clone(), id.as_str());
            let mut thread = template.clone();
            thread.id = key.thread;
            thread.title = format!("Bench thread {index}");
            thread.spawned_by = None;
            thread.root = None;
            thread.state = hird_protocol::ThreadState::Idle;
            thread.archived = false;
            thread.turn_active = None;
            thread.children = 0;
            thread.updated_at = hird_core::time::timestamp(common::NOW - ((index as i64 * 7_919) % 900_000));
            client.state.upsert_summary(&target, thread);
        }
        let map = AttentionMap::compute(&client.state);
        let fresh = sections(&client.state, &map, Grouping::default(), Ordering::default(), "", Open::default(), common::NOW, Zone::UTC);
        let mut steady = Steady::default();
        steady.apply(fresh.clone(), false);
        let mut samples: Vec<_> = (0..11)
            .map(|_| {
                let input = fresh.clone();
                let start = Instant::now();
                black_box(steady.apply(input, true));
                start.elapsed()
            })
            .collect();
        samples.sort_unstable();
        println!(
            "{count:>5} threads, order held  median {:>10.1} µs  p95 {:>10.1} µs",
            samples[samples.len() / 2].as_secs_f64() * 1e6,
            samples[(samples.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6
        );
    }
}
