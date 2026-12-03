//! Live viewer admission is independent of the thread cache. The coordinator
//! records the claim before the hub opens an upstream subscription or replies.

use serde_json::{Value, json};
use yaac_protocol::ThreadSubscribeParams;
use yaac_protocol::rpc::{ErrorObject, RpcId};

use crate::retention_journal::{RetentionJournal, StoredViewer};
use crate::worker::Stores;

use super::{Client, ClientKey, Core, CoreEvent, Key, hub_err};

#[derive(Debug)]
pub(super) struct PendingView {
    serial: u64,
    waiters: Vec<(RpcId, ThreadSubscribeParams)>,
}

#[derive(Debug)]
pub(crate) enum Event {
    Held {
        client: ClientKey,
        serial: u64,
        viewer: StoredViewer,
        outcome: Result<(), String>,
    },
    Released {
        client: ClientKey,
        reply: RpcId,
        viewer: StoredViewer,
        outcome: Result<(), String>,
    },
}

impl Client {
    fn viewer(&self, key: &Key) -> StoredViewer {
        StoredViewer {
            connection: self.viewer_connection.clone(),
            target: key.0.clone(),
            thread: key.1.clone(),
            owner: self.view_lease.clone(),
            remote: self.remote,
        }
    }
}

fn journal_view(
    stores: &mut Stores,
    file: &std::path::Path,
    action: impl FnOnce(&RetentionJournal) -> Result<(), crate::retention_journal::Error>,
) -> Result<(), String> {
    let result = stores
        .retention(file)
        .and_then(|journal| action(journal).map_err(|error| error.to_string()));
    if let Err(error) = &result {
        // A family acceptance already queued behind this write must also fail,
        // even before the core receives the storage error.
        stores.retention = Some(Err(error.clone()));
    }
    result
}

impl Core {
    pub(super) fn claim_view(
        &mut self,
        client: ClientKey,
        key: Key,
        reply: RpcId,
        request: ThreadSubscribeParams,
    ) -> Option<Result<Value, ErrorObject>> {
        let c = self.clients.get_mut(&client)?;
        if c.subs.contains(&key) {
            return self.subscribe_held_view(client, &reply, &key, request);
        }
        if let Some(pending) = c.pending_views.get_mut(&key) {
            pending.waiters.push((reply, request));
            return None;
        }

        c.next_view_request += 1;
        let serial = c.next_view_request;
        let viewer = c.viewer(&key);
        c.pending_views.insert(
            key,
            PendingView {
                serial,
                waiters: vec![(reply, request)],
            },
        );

        let file = self.cfg.paths.retention_file();
        self.worker.submit(move |stores| {
            let outcome = journal_view(stores, &file, |journal| journal.hold_view(&viewer));
            Some(CoreEvent::RetentionView(Event::Held {
                client,
                serial,
                viewer,
                outcome,
            }))
        });
        None
    }

    pub(super) fn close_view(&mut self, client: ClientKey, key: &Key, reply: RpcId) {
        let Some(c) = self.clients.get_mut(&client) else {
            return;
        };
        let viewer = c.viewer(key);
        if let Some(pending) = c.pending_views.remove(key) {
            for (id, _) in pending.waiters {
                self.reply(
                    client,
                    id,
                    Err(hub_err("view_closed", "This view was closed.")),
                );
            }
        }
        self.retention.begin_view_release(key.clone());
        self.release(client, key);
        let file = self.cfg.paths.retention_file();
        self.worker.submit(move |stores| {
            let outcome = journal_view(stores, &file, |journal| journal.release_view(&viewer));
            Some(CoreEvent::RetentionView(Event::Released {
                client,
                reply,
                viewer,
                outcome,
            }))
        });
    }

    pub(super) fn detach_views(&mut self, client: ClientKey, c: &Client) {
        let suspended = self.retention.take_suspended_views(client);
        let keys = c
            .subs
            .iter()
            .chain(c.pending_views.keys())
            .chain(&suspended);
        if keys.clone().next().is_none() {
            return;
        }
        for key in keys {
            let restored = c.view_lease.as_ref().is_some_and(|owner| {
                self.clients.values().any(|viewer| {
                    viewer.view_lease.as_ref() == Some(owner) && viewer.subs.contains(key)
                })
            });
            if !restored {
                self.retention.remember_disconnected_view(c.viewer(key));
            }
        }
        if self.transfer_quiesced() {
            // The destination recovers the already-staged active claims. No
            // write may change the source data after the handover snapshot.
            return;
        }
        let file = self.cfg.paths.retention_file();
        let connection = c.viewer_connection.clone();
        self.worker.submit(move |stores| {
            journal_view(stores, &file, |journal| journal.detach_viewer(&connection))
                .err()
                .map(CoreEvent::RetentionViewError)
        });
    }

    pub(super) fn on_retention_view(&mut self, event: Event) {
        match event {
            Event::Held {
                client,
                serial,
                viewer,
                outcome,
            } => {
                match &outcome {
                    Ok(()) => self.retention.reconcile_view(&viewer, true),
                    Err(reason) => self.retention.viewer_store_failed(reason.clone()),
                }
                let key = (viewer.target, viewer.thread);
                let Some(c) = self.clients.get_mut(&client) else {
                    return;
                };
                if !c
                    .pending_views
                    .get(&key)
                    .is_some_and(|p| p.serial == serial)
                {
                    return;
                }
                let pending = c
                    .pending_views
                    .remove(&key)
                    .expect("checked pending viewer");
                let refused = outcome.err().map(view_error).or_else(|| {
                    (self.transfer_quiesced() || self.shutdown_pending).then(|| {
                        hub_err(
                            "hub_moving",
                            "The hub is moving or stopping. Open the view after reconnecting.",
                        )
                    })
                });
                for (id, request) in pending.waiters {
                    if let Some(error) = &refused {
                        self.reply(client, id, Err(error.clone()));
                    } else if let Some(answer) =
                        self.subscribe_held_view(client, &id, &key, request)
                    {
                        self.reply(client, id, answer);
                    }
                }
                self.flush(&key.0);
            }
            Event::Released {
                client,
                reply,
                viewer,
                outcome,
            } => {
                self.retention.finish_view_release(&(viewer.target.clone(), viewer.thread.clone()));
                let answer = match outcome {
                    Ok(()) => {
                        self.retention.reconcile_view(&viewer, false);
                        Ok(json!({}))
                    }
                    Err(reason) => {
                        self.retention.viewer_store_failed(reason.clone());
                        Err(view_error(reason))
                    }
                };
                self.reply(client, reply, answer);
            }
        }
    }
}

fn view_error(reason: String) -> ErrorObject {
    hub_err(
        "retention_journal_unavailable",
        format!("The hub could not verify this view's protection. {reason}"),
    )
}
