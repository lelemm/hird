//! The release pairing can be run against a Git export of the old hub with
//! HIRD_RETENTION_DAEMON pointed at the daemon bundle under test.
#![cfg(unix)]
mod support;

use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;

use serde_json::{Value, json};
use support::{BUILD, Client, Home, wait_until};
use hird_hub::{ConnectorFactory, HubConfig};
use hird_protocol::attach::ConnectionStatus;
use hird_transport::{BoxFuture, ChildGuard, ConnectCtx, ConnectError, Connector, Stream};

struct FixtureDaemon(Child);

impl Drop for FixtureDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Clone)]
struct SocketTarget(PathBuf);

impl ConnectorFactory for SocketTarget {
    fn connector(&self, _: &hird_hub::settings::TargetDef) -> Result<Arc<dyn Connector>, String> {
        Ok(Arc::new(self.clone()))
    }
}

impl Connector for SocketTarget {
    fn connect<'a>(&'a self, _: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>> {
        Box::pin(async {
            let stream = tokio::net::UnixStream::connect(&self.0)
                .await
                .map_err(|error| ConnectError::Other(error.to_string()))?;
            let (reader, writer) = stream.into_split();
            Ok(Stream {
                reader: Box::new(reader),
                writer: Box::new(writer),
                child: ChildGuard::none(),
            })
        })
    }

    fn describe(&self) -> String {
        "disposable legacy retention daemon".into()
    }
}

fn index(window: &Client, id: &hird_protocol::TargetId, thread: &str) -> Option<Value> {
    window
        .routed(id, "thread/sync", json!({ "token": "" }))
        .unwrap()["changed"]
        .as_array()?
        .iter()
        .find(|summary| summary["id"] == thread)
        .cloned()
}

#[test]
fn legacy_archive_and_delete_preserve_all_four_work_blockers() {
    let path = std::env::var_os("HIRD_RETENTION_DAEMON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../daemon/dist/hirdd.mjs")
        });
    if !path.is_file() {
        eprintln!("SKIPPED: build the daemon bundle to exercise the legacy wire");
        return;
    }
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    let home = Home::new();
    let data = home.dir.path().join("daemon-home");
    let socket = home.dir.path().join("test-daemon.sock");
    let _daemon = FixtureDaemon(
        Command::new(runtime)
            .arg(path)
            .arg("serve")
            .env("HIRD_HOME", &data)
            .env("HIRD_SOCKET", &socket)
            .env("HIRD_FAKE_PROVIDER", "1")
            .env("HIRD_CODEX_PROVIDER", "0")
            .env("HIRD_CLAUDE_PROVIDER", "0")
            .env("HIRD_AGY_PROVIDER", "0")
            .env("HIRD_IDLE_TIMEOUT_MS", "0")
            .spawn()
            .unwrap(),
    );
    let mut config = HubConfig::new(BUILD, home.paths(), Arc::new(SocketTarget(socket)));
    config.seed_local_target = false;
    config.handle_signals = false;
    let hub = home.start_with(config);
    let window = hub.client();
    let target = window.add_target("retention-fixture").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    // This switch is used only when running the same fixture in the unpatched
    // 1083 hub export against its own disposable 1083 daemon.
    let protected = std::env::var_os("HIRD_RETENTION_RELEASE_BASELINE").is_none();
    let legacy_target = !protected || std::env::var_os("HIRD_RETENTION_TARGET_LEGACY").is_some();

    for (name, prompt, state, code) in [
        ("running", "/fake stall", "running", "turn_in_progress"),
        ("waiting", "/fake mesh-wait", "waiting", "worker_waiting"),
        (
            "question",
            "/fake ask Preserve the question? | Yes | No",
            "needsAttention",
            "awaiting_user",
        ),
        (
            "approval",
            "/fake approve echo preserve-the-approval",
            "needsAttention",
            "awaiting_user",
        ),
    ] {
        for method in ["thread/archive", "thread/delete"] {
            let start = window
                .routed(
                    &target,
                    "thread/start",
                    json!({
                        "opId": format!("start-{name}-{method}"),
                        "instance": "pi_fake",
                        "cwd": home.dir.path(),
                        "agents": "allow",
                        "input": [{ "type": "text", "text": prompt }],
                    }),
                )
                .unwrap();
            let thread = start["threadId"].as_str().unwrap();
            wait_until(name, || {
                index(&window, &target, thread).is_some_and(|row| row["state"] == state)
            });
            assert_eq!(index(&window, &target, thread).unwrap()["archived"], false);
            let result = window.routed(&target, method, json!({
                "opId": format!("legacy-{name}-{method}"), "threadId": thread, "alsoInHarness": method == "thread/delete",
            }));
            if protected {
                assert_eq!(
                    result.unwrap_err().code.as_str(),
                    code,
                    "{method} while {name}"
                );
                let row = index(&window, &target, thread)
                    .expect("the blocked action must preserve this row");
                assert_eq!(row["state"], state);
                assert_eq!(row["archived"], false);
            } else if method == "thread/archive" {
                result.expect("the release pair exhibits the pre-existing archive admission gap");
                assert_eq!(index(&window, &target, thread).unwrap()["archived"], true);
            } else {
                // These four harness fixtures all have a native in-flight
                // turn. The release only guards that turn, even when the
                // user-visible state is Waiting or Needs attention.
                assert_eq!(result.unwrap_err().code.as_str(), "turn_in_progress");
                assert_eq!(index(&window, &target, thread).unwrap()["archived"], false);
            }
        }
    }
    for method in ["thread/archive", "thread/delete"] {
        let started = window.routed(&target, "thread/start", json!({
            "opId": format!("start-eligible-{method}"), "instance": "pi_fake", "cwd": home.dir.path(),
            "input": [{ "type": "text", "text": "/fake say idle singleton content" }],
        })).unwrap();
        let thread = started["threadId"].as_str().unwrap();
        wait_until("the independent thread's turn finished", || {
            let read = window
                .routed(&target, "thread/read", json!({"threadId": thread}))
                .unwrap();
            index(&window, &target, thread).is_some_and(|row| row["state"] == "idle")
                && read["items"].to_string().contains("idle singleton content")
                && read["items"].to_string().contains("agentMessage")
        });
        assert_eq!(index(&window, &target, thread).unwrap()["archived"], false);
        let result = window.routed(&target, method, json!({
            "opId": format!("legacy-eligible-{method}"), "threadId": thread, "alsoInHarness": method == "thread/delete",
        }));
        if method == "thread/delete" && !legacy_target {
            assert_eq!(result.unwrap_err().code.as_str(), "admission_unavailable");
            assert_eq!(index(&window, &target, thread).unwrap()["archived"], false);
            window.routed(&target, method, json!({
                "opId": "legacy-local-only", "threadId": thread, "alsoInHarness": false,
            })).unwrap();
        } else {
            result.unwrap();
        }
        if method == "thread/archive" {
            assert_eq!(index(&window, &target, thread).unwrap()["archived"], true);
        } else {
            assert!(index(&window, &target, thread).is_none());
        }
    }
    drop(window);
    hub.shutdown();
}
