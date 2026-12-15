//! The hub at scale: thousands of threads on several targets, several windows. Each scenario
//! prints its time; nothing here is a pass/fail budget (timing does not run in CI). Run one on
//! demand, in release:
//!
//! `cargo test --release -p hird-hub --test hub_load -- --ignored --nocapture --test-threads 1`
//!
//! Sizes: `LOAD_THREADS` per target (default 5 000), `LOAD_TARGETS` (3), `LOAD_WINDOWS` (3),
//! `LOAD_DELTAS` per streamed message (4 000).
mod support;

use std::time::{Duration, Instant};

use serde_json::json;
use support::{Client, FakeDaemon, Home, RunningHub, fake_daemon::summary};
use hird_protocol::attach;
use hird_protocol::methods::names;
use hird_protocol::rpc::Message;
use hird_protocol::{TargetId, ThreadState, ThreadSummary};

fn env(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

const WORDS: [&str; 24] = [
    "fix", "sidebar", "protocol", "daemon", "hub", "cache", "search", "android", "terminal", "voice", "retention", "journal",
    "worker", "mesh", "transfer", "preview", "upload", "theme", "release", "benchmark", "compression", "approval", "schedule", "browser",
];

/// A summary shaped like a median row of a live hub (P619 measurements), with a capped
/// preview, a varied title and a distinct `updatedAt`.
fn row(target: usize, i: usize) -> ThreadSummary {
    let p = |n: usize| "x".repeat(n);
    let mut v = serde_json::to_value(summary(&format!("th-{target}-{i:05}"))).unwrap();
    let w = |k: usize| WORDS[(i * 7 + k * 13 + target) % WORDS.len()];
    let extra = json!({
        "title": format!("{} the {} {} ({i})", w(0), w(1), w(2)), "preview": p(200), "cwd": format!("/home/user/{}", p(44)),
        "project": { "path": p(33), "displayName": p(11), "crossTargetKey": p(29), "kind": "repo", "id": p(15),
            "repo": { "repo": p(38), "relative": ".", "root": p(33) } },
        "worktree": { "path": p(55), "branch": p(19) },
        "repo": { "repo": p(38), "relative": ".", "root": p(55), "worktreeName": p(17) },
        "git": { "branch": p(19), "base": p(11), "added": 29927, "modified": 1055, "deleted": 29, "ahead": 10433, "behind": 0, "removed": false, "at": "2026-12-10T00:00:00Z" },
        "branch": p(19), "model": "opus",
        "updatedAt": format!("2026-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 1 + i % 12, 1 + i % 28, i % 24, (i / 24) % 60, (i / 1440) % 60),
        "archived": i % 4 == 0,
    });
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value::<ThreadSummary>(v).unwrap()
}

struct Load {
    home: Home,
    fakes: Vec<FakeDaemon>,
    hub: RunningHub,
    targets: Vec<TargetId>,
    windows: Vec<Client>,
    threads: usize,
}

/// A hub with `LOAD_TARGETS` targets of `LOAD_THREADS` threads each, synced, and
/// `LOAD_WINDOWS` windows that asked for patches and packed listings. Prints the sync time.
fn load() -> Load {
    let threads = env("LOAD_THREADS", 5000);
    let n_targets = env("LOAD_TARGETS", 3);
    let n_windows = env("LOAD_WINDOWS", 3);
    let home = Home::new();
    let fakes: Vec<FakeDaemon> = (0..n_targets)
        .map(|t| {
            let fake = FakeDaemon::new(&format!("t{t}"));
            for i in 0..threads {
                fake.add_thread_with(row(t, i));
            }
            home.fakes.add(&fake);
            fake
        })
        .collect();
    fakes[0].add_thread("live");
    let hub = home.start();
    let windows: Vec<Client> =
        (0..n_windows).map(|_| hub.client_with(json!({ "indexPatches": true, "packedIndex": true }))).collect();
    let started = Instant::now();
    let targets: Vec<TargetId> = (0..n_targets).map(|t| windows[0].add_target(&format!("t{t}")).id).collect();
    for (i, target) in targets.iter().enumerate() {
        let want = threads + usize::from(i == 0);
        wait_until_long("the hub's own sync", || home.cache().threads(target).is_ok_and(|t| t.len() == want));
    }
    println!("load: initial sync of {n_targets} × {threads} threads: {:.1} ms", ms(started.elapsed()));
    for w in &windows {
        let _ = w.drain();
    }
    Load { home, fakes, hub, targets, windows, threads }
}

fn wait_until_long(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(300);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// A window's whole packed listing of a target: a small first page, then the default pages.
fn listing(c: &Client, target: &TargetId) -> (usize, usize) {
    let mut token = String::new();
    let (mut rows, mut pages) = (0, 0);
    loop {
        let mut params = json!({ "token": token });
        if pages == 0 {
            params["maxBytes"] = json!(24 * 1024);
        }
        let r = c.routed(target, names::THREAD_SYNC, params).unwrap();
        let packed: attach::PackedRows = serde_json::from_value(r["packed"].clone()).unwrap();
        rows += attach::unpack_rows(&packed).unwrap().len();
        pages += 1;
        token = r["token"].as_str().unwrap().to_owned();
        if r["more"] != true {
            return (rows, pages);
        }
    }
}

fn thread_event_seq(m: &Message) -> Option<u64> {
    match m {
        Message::Notification { method, params } if method == attach::names::NOTIFICATION && params["method"] == names::THREAD_EVENT => {
            params["params"]["seq"].as_u64()
        }
        _ => None,
    }
}

#[test]
#[ignore = "measurement: the hub at scale; run in release with --ignored --nocapture"]
fn measure_hub_load() {
    let l = load();
    let n_windows = l.windows.len();

    // Every window lists every target, one after the other (a window attaching, D116/P619).
    let mut per_listing = Vec::new();
    let started = Instant::now();
    for w in &l.windows {
        for t in &l.targets {
            let one = Instant::now();
            let (rows, _) = listing(w, t);
            assert!(rows >= l.threads);
            per_listing.push(ms(one.elapsed()));
        }
    }
    let (_, pages) = listing(&l.windows[0], &l.targets[0]);
    println!(
        "load: packed listing ({pages} pages): median {:.1} ms per window and target; all {} listings {:.1} ms",
        median(per_listing),
        n_windows * l.targets.len(),
        ms(started.elapsed())
    );

    // Search: titles, a typo, an id prefix, an address.
    let queries = ["sidebar cache", "protocl daemon", "fix hub", "worker mesh 42", "th-1-0123", "releas", "browser theme", "t0/th-0-00042"];
    let mut per_find = Vec::new();
    for _ in 0..5 {
        for q in queries {
            let one = Instant::now();
            let r = l.windows[0].call("hub/threads/find", json!({ "query": q })).unwrap();
            assert!(r["total"].as_u64().is_some());
            per_find.push(ms(one.elapsed()));
        }
    }
    println!("load: find over {} threads: median {:.2} ms per query", l.threads * l.targets.len(), median(per_find));

    // A streamed turn on one thread, every window watching it.
    let deltas = env("LOAD_DELTAS", 4000);
    for w in &l.windows {
        w.subscribe(&l.targets[0], "live");
        let _ = w.drain();
    }
    let started = Instant::now();
    l.fakes[0].turn("live", "u1", deltas);
    let head = l.fakes[0].head("live").seq.0;
    let mut seen = vec![0u64; n_windows];
    wait_until_long("every window got the turn", || {
        for (i, w) in l.windows.iter().enumerate() {
            for m in w.drain() {
                if let Some(seq) = thread_event_seq(&m) {
                    seen[i] = seen[i].max(seq);
                }
            }
        }
        seen.iter().all(|s| *s == head)
    });
    let stream = started.elapsed();
    wait_until_long("the turn is cached", || {
        support::cached_text(&l.home, &l.targets[0], "live", "u1-msg").is_some_and(|(_, _, seq)| seq == head)
    });
    println!(
        "load: a streamed turn of {deltas} deltas to {n_windows} windows: {:.1} ms to the last window; cached at {:.1} ms",
        ms(stream),
        ms(started.elapsed())
    );

    // Index churn: one change on each of 1 000 threads; every window gets the last one.
    let started = Instant::now();
    let changes = 1000.min(l.threads);
    for i in 0..changes {
        let mut s = row(1, i);
        s.state = ThreadState::Running;
        s.turn_active = Some(true);
        s.updated_at = "2026-12-31T00:00:00.000Z".into();
        if i == changes - 1 {
            s.title = "the last change".into();
        }
        l.fakes[1].originate_notification_thread_updated(&s);
    }
    let last = format!("th-1-{:05}", changes - 1);
    let mut got = vec![false; n_windows];
    wait_until_long("every window got the last change", || {
        for (i, w) in l.windows.iter().enumerate() {
            for m in w.drain() {
                let text = String::from_utf8_lossy(&m.to_json()).into_owned();
                if text.contains(&last) && text.contains("the last change") {
                    got[i] = true;
                }
            }
        }
        got.iter().all(|g| *g)
    });
    let churn = started.elapsed();
    wait_until_long("the changes are cached", || {
        l.home.cache().thread_summary(&l.targets[1], &hird_protocol::ThreadId::new(&last)).ok().flatten().is_some_and(|s| s.title == "the last change")
    });
    println!(
        "load: {changes} index changes to {n_windows} windows: {:.1} ms to the last window; cached at {:.1} ms",
        ms(churn),
        ms(started.elapsed())
    );

    l.hub.shutdown();
}
