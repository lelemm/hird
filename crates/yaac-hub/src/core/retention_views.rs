//! An upstream open is provisional until it produces a usable result. Only
//! then is a durable viewer grant written, before replying to the window.

use serde_json::{Value, json};
use yaac_protocol::ThreadSubscribeParams;
use yaac_protocol::rpc::{ErrorCode, ErrorObject, RpcId};

use crate::retention_journal::{RetentionJournal, StoredViewer};
use crate::worker::Stores;

use super::{Client, ClientKey, Core, CoreEvent, Key, hub_err, now_ms};

#[derive(Debug)]
pub(super) struct PendingView {
    first: RpcId,
    repeats: Vec<(RpcId, ThreadSubscribeParams)>,
    committing: bool,
}

#[derive(Debug)]
pub(crate) enum Event {
    Prepared {
        client: ClientKey,
        key: Key,
        id: RpcId,
        result: Value,
    },
    Held {
        client: ClientKey,
        reply: RpcId,
        viewer: StoredViewer,
        result: Value,
        outcome: Result<(), ErrorObject>,
    },
    Released {
        client: ClientKey,
        reply: RpcId,
        viewer: StoredViewer,
        outcome: Result<(), ErrorObject>,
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
            disconnected_at_ms: None,
        }
    }
}

fn journal_view(
    stores: &mut Stores,
    file: &std::path::Path,
    action: impl FnOnce(&RetentionJournal) -> Result<(), crate::retention_journal::Error>,
) -> Result<(), ErrorObject> {
    let journal = stores.retention(file).map_err(view_error)?;
    action(journal).map_err(|failure| {
        let reason = failure.to_string();
        // An acceptance on the store worker must fail before the asynchronous
        // error has had time to reach the coordinator.
        stores.retention = Some(Err(reason.clone()));
        hub_err(
            ErrorCode::OutcomeUnknown.as_str(),
            format!("Could not confirm the durable view change. {reason}"),
        )
    })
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
        if let Some(pending) = c.pending_views.get_mut(&key) {
            pending.repeats.push((reply, request));
            return None;
        }
        if !c.history_subs.remove(&key) && c.subs.contains(&key) {
            return self.subscribe_held_view(client, &reply, &key, request);
        }
        c.pending_views.insert(
            key.clone(),
            PendingView {
                first: reply.clone(),
                repeats: Vec::new(),
                committing: false,
            },
        );
        if let Some(result) = self.subscribe_held_view(client, &reply, &key, request) {
            self.view_prepared(client, &key, reply, result);
        }
        None
    }

    pub(super) fn view_prepared(
        &mut self,
        client: ClientKey,
        key: &Key,
        reply: RpcId,
        result: Result<Value, ErrorObject>,
    ) {
        let moving = self.transfer_quiesced() || self.shutdown_pending;
        let Some(c) = self.clients.get_mut(&client) else {
            return;
        };
        let Some(pending) = c.pending_views.get_mut(key) else {
            // Already granted, or a late response to a refused provisional open.
            if c.subs.contains(key) {
                let result = if c.history_subs.contains(key) {
                    result.map(|mut value| {
                        value["control"] = serde_json::json!("external");
                        value["controlHolder"] = serde_json::json!("Family Delete review");
                        value["takeOverBlocked"] = serde_json::json!("This history is read-only while Delete is under review.");
                        value
                    })
                } else { result };
                self.reply(client, reply, result);
            }
            return;
        };
        if pending.first != reply || pending.committing {
            return;
        }
        let result = match result {
            Ok(result) if !moving => result,
            result => {
                self.refuse_view(client, key, result.err().unwrap_or_else(moving_error));
                return;
            }
        };
        pending.committing = true;
        let viewer = c.viewer(key);
        self.view_grants_in_flight += 1;
        let file = self.cfg.paths.retention_file();
        self.worker.submit(move |stores| {
            let outcome = journal_view(stores, &file, |journal| journal.hold_view(&viewer));
            Some(CoreEvent::RetentionView(Event::Held {
                client,
                reply,
                viewer,
                result,
                outcome,
            }))
        });
    }

    fn refuse_view(&mut self, client: ClientKey, key: &Key, error: ErrorObject) {
        let pending = self
            .clients
            .get_mut(&client)
            .and_then(|c| c.pending_views.remove(key));
        if let Some(pending) = pending {
            debug_assert!(!pending.committing);
            self.release(client, key);
            self.reply(client, pending.first, Err(error.clone()));
            for (reply, _) in pending.repeats {
                self.reply(client, reply, Err(error.clone()));
            }
        }
    }

    pub(super) fn refuse_unprepared_views(&mut self) {
        let mut refused = Vec::new();
        for (&client, c) in &self.clients {
            refused.extend(
                c.pending_views
                    .iter()
                    .filter(|(_, v)| !v.committing)
                    .map(|(key, _)| (client, key.clone())),
            );
        }
        for (client, key) in refused {
            self.refuse_view(client, &key, moving_error());
        }
    }

    pub(super) fn close_view(&mut self, client: ClientKey, key: &Key, reply: RpcId) {
        let Some(c) = self.clients.get(&client) else {
            return;
        };
        if c.history_subs.contains(key) && !self.retention.has_suspended_view(client, key) {
            self.release(client, key);
            self.reply(client, reply, Ok(serde_json::json!({})));
            return;
        }
        let viewer = c.viewer(key);
        if c.pending_views.get(key).is_some_and(|p| !p.committing) {
            self.refuse_view(client, key, hub_err("view_closed", "This view was closed."));
        }
        // A committed grant always gets a success reply even if its owner
        // asked to close it meanwhile. The release is ordered behind the grant.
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
        let disconnected_at_ms = now_ms();
        let mut has_claim = false;
        for key in c.subs.iter().filter(|key| !c.history_subs.contains(*key)).chain(&suspended) {
            if c.pending_views.get(key).is_some_and(|p| !p.committing) {
                continue;
            }
            has_claim = true;
            let restored = c.view_lease.as_ref().is_some_and(|owner| {
                self.clients.values().any(|viewer| {
                    viewer.view_lease.as_ref() == Some(owner)
                        && viewer.subs.contains(key)
                        && !viewer.pending_views.contains_key(key)
                })
            });
            if !restored {
                let mut claim = c.viewer(key);
                claim.disconnected_at_ms = Some(disconnected_at_ms);
                self.retention.remember_disconnected_view(claim);
            }
        }
        if !has_claim || self.transfer.as_ref().is_some_and(|t| t.snapshot_started) {
            return;
        }
        let file = self.cfg.paths.retention_file();
        let connection = c.viewer_connection.clone();
        self.worker.submit(move |stores| {
            journal_view(stores, &file, |journal| {
                journal.detach_viewer(&connection, disconnected_at_ms)
            })
            .err()
            .map(|error| CoreEvent::RetentionViewError(error.message))
        });
    }

    pub(super) fn on_retention_view(&mut self, event: Event) {
        match event {
            Event::Prepared {
                client,
                key,
                id,
                result,
            } => {
                self.view_prepared(client, &key, id, Ok(result));
            }
            Event::Held {
                client,
                reply,
                viewer,
                result,
                outcome,
            } => {
                self.view_grants_in_flight -= 1;
                match &outcome {
                    Ok(()) => self.retention.reconcile_view(&viewer, true),
                    Err(error) => self.retention.viewer_store_failed(error.message.clone()),
                }
                let key = (viewer.target, viewer.thread);
                let pending = self
                    .clients
                    .get_mut(&client)
                    .and_then(|c| c.pending_views.remove(&key));
                if let Some(pending) = pending {
                    let failure = outcome.err();
                    if failure.is_some() {
                        self.release(client, &key);
                    }
                    self.reply(client, reply, failure.clone().map_or(Ok(result), Err));
                    for (reply, request) in pending.repeats {
                        if let Some(error) = &failure {
                            self.reply(client, reply, Err(error.clone()));
                        } else if self
                            .clients
                            .get(&client)
                            .is_some_and(|c| c.subs.contains(&key))
                        {
                            if let Some(result) =
                                self.subscribe_held_view(client, &reply, &key, request)
                            {
                                self.reply(client, reply, result);
                            }
                        } else {
                            self.reply(
                                client,
                                reply,
                                Err(hub_err("view_closed", "This view was closed.")),
                            );
                        }
                    }
                    self.flush(&key.0);
                }
                self.finish_transfer_quiesce();
            }
            Event::Released {
                client,
                reply,
                viewer,
                outcome,
            } => {
                self.retention
                    .finish_view_release(&(viewer.target.clone(), viewer.thread.clone()));
                let answer = match outcome {
                    Ok(()) => {
                        self.retention.reconcile_view(&viewer, false);
                        Ok(json!({}))
                    }
                    Err(error) => {
                        self.retention.viewer_store_failed(error.message.clone());
                        Err(error)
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

fn moving_error() -> ErrorObject {
    hub_err(
        "hub_moving",
        "The hub is moving or stopping. Open the view after reconnecting.",
    )
}
