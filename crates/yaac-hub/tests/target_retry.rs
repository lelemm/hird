//! Settings → Retry uses enable(true), including for an already enabled target.

mod support;

use std::time::Duration;

use serde_json::json;
use support::{FakeDaemon, Home};
use yaac_protocol::attach::{self, ConnectionStatus};

#[test]
fn retry_reconstructs_a_connector_that_could_not_be_created() {
    let home = Home::new();
    let hub = home.start();
    let c = hub.client();
    let id = c.add_target("alpha").id;
    c.wait_status(&id, ConnectionStatus::Offline);

    let fake = FakeDaemon::new("alpha");
    home.fakes.add(&fake);
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": id, "enabled": true })).unwrap();
    c.wait_status(&id, ConnectionStatus::Connected);
    assert_eq!(fake.connects(), 1);
}

#[test]
fn retry_wakes_the_existing_supervisor_without_waiting_for_backoff() {
    let home = Home::new();
    let fake = FakeDaemon::new("alpha");
    home.fakes.add(&fake);
    fake.set_offline(true);
    let mut config = home.config();
    config.backoff.initial = Duration::from_secs(3600);
    config.backoff.max = config.backoff.initial;
    let hub = home.start_with(config);
    let c = hub.client();
    let id = c.add_target("alpha").id;
    c.wait_status(&id, ConnectionStatus::Offline);

    fake.set_offline(false);
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": id, "enabled": true })).unwrap();
    c.wait_status(&id, ConnectionStatus::Connected);
    assert_eq!(fake.connects(), 1);

    // Already connected: no tearing down the stream or enqueuing another reconnect.
    let reply = c.call(attach::names::TARGETS_ENABLE, json!({ "id": id, "enabled": true })).unwrap();
    assert_eq!(reply["target"]["state"]["status"], "connected");
    assert_eq!(fake.connects(), 1);

    // A stray wake permit would skip the long backoff at the next ordinary stream loss.
    fake.kill_connections();
    c.wait_status(&id, ConnectionStatus::Offline);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(fake.connects(), 1);
    assert_eq!(c.targets()[0].state.status, ConnectionStatus::Offline);
}

#[cfg(unix)]
#[test]
fn retry_wakes_a_supervisor_blocked_by_the_previous_writer() {
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use yaac_hub::ConnectorFactory;
    use yaac_hub::settings::TargetDef;
    use yaac_transport::{BoxFuture, ChildGuard, ConnectCtx, ConnectError, Connector, Stream};

    struct Blocked {
        fake: FakeDaemon,
        attempts: AtomicUsize,
    }

    impl Connector for Blocked {
        fn describe(&self) -> String { "blocked startup fixture".into() }

        fn connect<'a>(&'a self, ctx: &'a ConnectCtx) -> BoxFuture<'a, Result<Stream, ConnectError>> {
            Box::pin(async move {
                if self.attempts.fetch_add(1, Ordering::SeqCst) != 0 {
                    return self.fake.connect(ctx).await;
                }
                // The real bridge's startup-refusal path: closes without protocol bytes
                // and reports a busy writer on stderr. The supervisor must wait for Retry.
                let mut child = tokio::process::Command::new("sh")
                    .args(["-c", "printf '%s\\n' 'yaacd startup blocked: previous writer is still stopping' >&2; exit 1"])
                    .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
                    .kill_on_drop(true).spawn().unwrap();
                Ok(Stream {
                    reader: Box::new(child.stdout.take().unwrap()),
                    writer: Box::new(child.stdin.take().unwrap()),
                    child: ChildGuard::process_with_stderr(child, false),
                })
            })
        }
    }

    struct Factory(Arc<Blocked>);
    impl ConnectorFactory for Factory {
        fn connector(&self, _: &TargetDef) -> Result<Arc<dyn Connector>, String> {
            Ok(self.0.clone())
        }
    }

    let home = Home::new();
    let fake = FakeDaemon::new("alpha");
    let connector = Arc::new(Blocked { fake: fake.clone(), attempts: AtomicUsize::new(0) });
    let mut config = home.config();
    config.connectors = Arc::new(Factory(connector.clone()));
    let hub = home.start_with(config);
    let c = hub.client();
    let id = c.add_target("alpha").id;
    c.wait_status(&id, ConnectionStatus::Offline);
    assert_eq!(c.targets()[0].state.detail.as_deref(), Some("previous writer is still stopping"));
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 1);

    c.call(attach::names::TARGETS_ENABLE, json!({ "id": id, "enabled": true })).unwrap();
    c.wait_status(&id, ConnectionStatus::Connected);
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(fake.connects(), 1);
}
