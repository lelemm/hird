//! Run with `cargo test -p hird-app --test startup_snapshot -- --ignored --nocapture`.
//! The startup fixture has no real targets and listens only on ephemeral loopback.

#![cfg(all(unix, feature = "hub"))]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use hird_app::view_protocol::{Mode, Options, ViewController};

struct Fixture {
    child: Child,
    address: String,
}

impl Fixture {
    fn start(revision: &Path) -> Self { Self::start_with_history(revision, None) }

    fn start_with_history(revision: &Path, request_log: Option<&Path>) -> Self {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/startup_hub.py");
        let mut process = Command::new("python3");
        process.arg(script).arg("--revision-file").arg(revision);
        if let Some(log) = request_log { process.arg("--large-history").arg("--request-log").arg(log); }
        let mut child = process.stdout(Stdio::piped()).spawn().unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut address).unwrap();
        assert!(address.starts_with("127.0.0.1:"));
        Self { child, address: address.trim().into() }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(address: &str, data_dir: PathBuf) -> ViewController {
    ViewController::start(Options {
        mode: Mode::Hub { address: address.into(), data_dir, startup_dir: None, expected_hub_id: None, client_hostname: None },
        theme: "dark".into(), input: "touch".into(), platform: "android".into(),
        requests: true, browser_host: false, custom_fonts: false,
    }).unwrap()
}

#[derive(Default)]
struct Views {
    shell: Value,
    sidebar: Value,
    transcript: Value,
}

impl Views {
    fn take(&mut self, frame: &Value) {
        for (key, target) in [("shell", &mut self.shell), ("sidebar", &mut self.sidebar), ("transcript", &mut self.transcript)] {
            let Some(view) = frame["views"].get(key) else { continue };
            let mut new = view.clone();
            if let Some(changes) = new.as_object_mut().and_then(|v| v.remove("sectionChanges")) {
                for (field, patch) in changes.as_object().unwrap() {
                    let old = target[field].as_array().unwrap();
                    let mut sections: std::collections::BTreeMap<_, _> = old.iter().map(|section| (
                        section["id"].as_str().unwrap(), section,
                    )).collect();
                    for section in patch["changed"].as_array().unwrap() {
                        sections.insert(section["id"].as_str().unwrap(), section);
                    }
                    let order: Vec<_> = patch["order"].as_array().map_or_else(
                        || old.iter().map(|section| section["id"].as_str().unwrap()).collect(),
                        |order| order.iter().map(|id| id.as_str().unwrap()).collect(),
                    );
                    new[field] = Value::Array(order.iter().map(|id| sections[id].clone()).collect());
                }
            }
            *target = new;
        }
    }

    fn layout(&self) -> Vec<(String, Vec<String>)> {
        self.sidebar["sections"].as_array().into_iter().flatten().filter_map(|section| {
            let rows: Vec<_> = section["rows"].as_array().into_iter().flatten()
                .filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
            (!rows.is_empty()).then(|| (section["id"].as_str().unwrap().into(), rows))
        }).collect()
    }

    fn count(&self) -> usize { self.layout().iter().map(|(_, rows)| rows.len()).sum() }
}

fn frame(controller: &ViewController, timeout: Duration) -> Option<Value> {
    serde_json::from_str(&controller.wait_frame(timeout)?).ok()
}

fn command(controller: &ViewController, name: &str, payload: Value, stale: bool, revision: u64) {
    controller.command(&json!({"command": name, "payload": payload, "startupStale": stale, "startupRevision": revision}).to_string()).unwrap();
}

fn until(controller: &ViewController, views: &mut Views, mut done: impl FnMut(&Views) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(views) {
        let next = frame(controller, deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|| panic!("fixture timed out: shell={}, layout={:?}, transcript={}", views.shell, views.layout(), views.transcript));
        views.take(&next);
    }
}

fn record(trace: &mut Vec<Value>, started: Instant, frame: &Value) {
    if std::env::var_os("HIRD_STARTUP_TRACE").is_some() {
        trace.push(json!({"micros": started.elapsed().as_micros() as u64, "frame": frame}));
    }
}

fn observe(controller: &ViewController, started: Instant, trace: &mut Vec<Value>) -> Views {
    let deadline = started + Duration::from_secs(2);
    let mut views = Views::default();
    let mut layout = vec![];
    let mut first = None;
    let mut changes = Vec::new();
    while let Some(next) = frame(controller, deadline.saturating_duration_since(Instant::now())) {
        record(trace, started, &next);
        views.take(&next);
        let current = views.layout();
        if layout != current {
            if first.is_none() && !current.is_empty() {
                first = Some(started.elapsed());
            }
            changes.push((started.elapsed(), current.iter().map(|(_, rows)| rows.len()).sum::<usize>()));
            layout = current;
        }
        if Instant::now() >= deadline { break; }
    }
    println!("Android controller first meaningful: {:?}; layout changes: {:?}", first.unwrap(), changes);
    views
}

#[test]
#[ignore = "startup measurement against the delayed, synthetic attach fixture"]
fn android_startup_keeps_the_sidebar_and_reconciles_with_a_fresh_tail() {
    let root = tempfile::tempdir().unwrap();
    let revision = root.path().join("new-revision");
    let hub = Fixture::start(&revision);
    let data = root.path().join("phone");

    let mut baseline_trace = Vec::new();
    let began = Instant::now();
    let controller = start(&hub.address, data.clone());
    let mut live = observe(&controller, began, &mut baseline_trace);
    assert_eq!(live.count(), 120);
    command(&controller, "sidebar.open", json!({"id":"fixture/t120"}), false, 0);
    command(&controller, "shell.startupSurface", json!({"chat":true}), false, 0);
    until(&controller, &mut live, |v| v.transcript["rows"].as_array().is_some_and(|rows| !rows.is_empty()));
    controller.stop();
    assert!(data.join("startup-shell.json").is_file());
    std::fs::write(&revision, "").unwrap();

    let began = Instant::now();
    let controller = start(&hub.address, data);
    let mut warm_trace = Vec::new();
    let mut cached = Views::default();
    while cached.shell["startupStale"] != true {
        let next = frame(&controller, Duration::from_secs(5)).expect("saved shell did not arrive");
        record(&mut warm_trace, began, &next);
        cached.take(&next);
    }
    let first = began.elapsed();
    let old_order = cached.layout();
    assert_eq!(cached.count(), 120);
    assert_eq!(cached.shell["threadId"], "fixture/t120");
    assert_eq!(cached.shell["startupChat"], true);
    assert!(cached.transcript["rows"].to_string().contains("newest reply"));
    command(&controller, "sidebar.open", json!({"id":"fixture/t99"}), true, 0);

    let end = began + Duration::from_secs(2);
    let mut changes = vec![(first, 120)];
    let mut previous = old_order.clone();
    while let Some(next) = frame(&controller, end.saturating_duration_since(Instant::now())) {
        record(&mut warm_trace, began, &next);
        cached.take(&next);
        let layout = cached.layout();
        if previous != layout {
            changes.push((began.elapsed(), cached.count()));
            previous = layout;
        }
        if Instant::now() >= end { break; }
    }
    println!("Android controller cached first meaningful: {first:?}; layout changes: {changes:?}");
    if let Some(path) = std::env::var_os("HIRD_STARTUP_TRACE") {
        std::fs::write(path, json!({"empty": baseline_trace, "saved": warm_trace}).to_string()).unwrap();
    }
    until(&controller, &mut cached, |v| v.shell["startupStale"] == false);
    assert_eq!(cached.shell["threadId"], "fixture/t120");
    let new_order = cached.layout();
    assert_eq!(old_order.iter().map(|(id, _)| id).collect::<Vec<_>>(), new_order.iter().map(|(id, _)| id).collect::<Vec<_>>());
    let stable = |layout: &[(String, Vec<String>)], excluded: &str| {
        layout.iter().flat_map(|(_, rows)| rows).filter(|row| row.as_str() != excluded).cloned().collect::<Vec<_>>()
    };
    assert_eq!(stable(&old_order, "fixture/t118"), stable(&new_order, "fixture/t121"));
    command(&controller, "sidebar.open", json!({"id":"fixture/t99"}), true, 0);
    // A fresh navigation after the delayed command proves the action channel still works.
    command(&controller, "sidebar.open", json!({"id":"fixture/t100"}), false, cached.shell["startupRevision"].as_u64().unwrap());
    until(&controller, &mut cached, |v| {
        assert_ne!(v.shell["threadId"], "fixture/t99", "a stale click escaped the controller");
        v.shell["threadId"] == "fixture/t100"
    });
    controller.stop();
}

#[test]
#[ignore = "full history cache measurement against the synthetic attach fixture"]
fn unopened_chats_are_cached_off_the_attach_path_and_can_be_previewed() {
    use tempfile::tempdir;
    let root = tempdir().unwrap();
    let revision = root.path().join("new-revision");
    let log = root.path().join("requests");
    let hub = Fixture::start_with_history(&revision, Some(&log));
    let data = root.path().join("phone");
    let controller = start(&hub.address, data.clone());
    let mut live = Views::default();
    until(&controller, &mut live, |view| view.shell["startupReady"] == true);
    let deadline = Instant::now() + Duration::from_secs(30);
    let pages = data.join("startup-shell.pages");
    let page_bytes = loop {
        let files: Vec<_> = std::fs::read_dir(&pages).into_iter().flatten().flatten()
            .filter(|file| file.path().extension().is_some_and(|ext| ext == "json"))
            .collect();
        if files.len() == 120 {
            break files.iter().map(|file| file.metadata().unwrap().len()).sum::<u64>();
        }
        assert!(Instant::now() < deadline, "saved {} of 120 pages", files.len());
        std::thread::sleep(Duration::from_millis(25));
    };
    controller.stop();
    let requests = std::fs::read_to_string(&log).unwrap();
    assert_eq!(requests.lines().count(), 120);
    assert!(requests.lines().all(|line| line.starts_with("thread/read ") && line != "thread/read t122"));

    let began = Instant::now();
    let controller = start(&hub.address, data.clone());
    let mut saved = Views::default();
    until(&controller, &mut saved, |view| view.shell["startupStale"] == true);
    let shell_loaded = began.elapsed();
    assert_eq!(saved.count(), 120);
    let tapped = Instant::now();
    command(&controller, "sidebar.preview", json!({ "id": "fixture/t37" }), true, 0);
    until(&controller, &mut saved, |view| {
        assert_eq!(view.shell["startupStale"], true, "unopened page waited for attach");
        view.transcript["rows"].to_string().contains("t37 saved message 120")
    });
    assert_eq!(saved.shell["threadId"], "fixture/t37");
    assert!(saved.transcript["rows"].to_string().contains("t37 saved message 1"));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), requests, "preview touched the live attach");
    println!("120 saved pages ({page_bytes} bytes total), first saved shell in {shell_loaded:?}, unopened saved page in {:?} after selection", tapped.elapsed());
    until(&controller, &mut saved, |view| view.shell["startupStale"] == false);
    command(&controller, "sidebar.preview", json!({ "id": "fixture/t42" }), true, 0);
    std::thread::sleep(Duration::from_millis(350));
    controller.stop();
    let new_requests = std::fs::read_to_string(&log).unwrap();
    assert_eq!(&new_requests[requests.len()..], "thread/subscribe t37\nthread/read t37\n");

    // The shell can lack an inline page if it was saved while reading older history.
    // The next launch still shows the sidecar, without waiting for the hub.
    let path = data.join("startup-shell.json");
    let mut saved_shell: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved_shell["tail"] = Value::Null;
    std::fs::write(&path, serde_json::to_vec(&saved_shell).unwrap()).unwrap();
    let controller = start(&hub.address, data);
    let mut reopened = Views::default();
    until(&controller, &mut reopened, |view| view.transcript["rows"].to_string().contains("t37 saved message 120"));
    assert_eq!(reopened.shell["startupStale"], true);
    assert_eq!(reopened.shell["threadId"], "fixture/t37");
    controller.stop();
}
