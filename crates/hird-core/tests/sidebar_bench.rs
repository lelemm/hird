mod common;

use std::{hint::black_box, time::Instant};

use hird_core::{
    ThreadKey,
    attention::AttentionMap,
    demo::threads,
    sidebar::{Grouping, Open, Ordering, sections},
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
