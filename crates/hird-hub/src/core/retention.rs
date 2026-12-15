//! Ordinary family retention. The window requests a review, but only the hub
//! can combine verified branches and decide whether the complete family is eligible.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use hird_protocol::attach::{HubThreadFamilyApplyParams, HubThreadFamilyForecastResult};
use hird_protocol::rpc::{ErrorCode, ErrorObject, RpcId};
use hird_protocol::{
    Address, Capability, HousekeepingCommandRef, HousekeepingReserveParams,
    HousekeepingStatusParams, HousekeepingStatusResult, OpId, Sha256Hex, TargetId,
    ThreadFamilyAction, ThreadFamilyApplyParams, ThreadFamilyApplyResult, ThreadFamilyBlocker, ThreadFamilyDisposition,
    ThreadFamilyForecastParams, ThreadFamilyForecastResult, ThreadFamilyMember,
    ThreadFamilyMemberResult, ThreadFamilyStatus, methods,
};

use super::{ClientKey, Core, CoreEvent, Key, Pending, err, to_value};
use crate::retention_journal::{
    Acceptance, ArchiveOperation, DISCONNECTED_VIEW_MS, Error as JournalError, RecordedCommand, StoredViewer,
};
use crate::settings::new_id;

const REVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const FORECAST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BRANCHES: usize = 256;
const MAX_MEMBERS: usize = 10_000;

/// Observations from one older daemon connection. A reconnect needs a complete
/// index before a single legacy write can use them.
#[derive(Debug, Default)]
pub(super) struct LegacyRetentionIndex {
    pub(super) current: bool,
    pub(super) threads: BTreeMap<hird_protocol::ThreadId, LegacyRetentionThread>,
}

#[derive(Debug)]
pub(super) struct LegacyRetentionThread {
    title: String,
    children: u32,
    external: bool,
    turn_active: bool,
    unavailable: bool,
}

impl From<&hird_protocol::ThreadSummary> for LegacyRetentionThread {
    fn from(summary: &hird_protocol::ThreadSummary) -> Self {
        Self {
            title: summary.title.clone(),
            children: summary.children,
            external: matches!(summary.control, hird_protocol::Control::External),
            turn_active: summary.turn_active == Some(true),
            unavailable: summary.unavailable.is_some(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Retention {
    problem: Option<String>,
    next: u64,
    forecasts: BTreeMap<u64, Forecast>,
    bulk: BTreeMap<u64, BulkForecast>,
    reviews: BTreeMap<(ClientKey, Sha256Hex), Review>,
    fenced: BTreeMap<Key, String>,
    deleting: BTreeSet<Key>,
    suspended_views: BTreeMap<Key, ClientKey>,
    disconnected_viewers: BTreeMap<Key, Vec<StoredViewer>>,
    releasing_views: BTreeMap<Key, usize>,
    running: BTreeSet<String>,
    recovery: BTreeSet<String>,
    interrupted: BTreeMap<String, ArchiveOperation>,
    latest: Option<hird_protocol::attach::HubThreadFamilyUpdate>,
    last_read_back: Option<Instant>,
}

#[derive(Debug)]
struct Forecast {
    client: ClientKey,
    reply: RpcId,
    expires: Instant,
    selection: ThreadFamilyForecastParams,
    pending: VecDeque<(Address, Option<Address>)>,
    seen: BTreeSet<Address>,
    members: BTreeMap<Address, ThreadFamilyMember>,
    branches: Vec<ThreadFamilyForecastResult>,
    blockers: Vec<ThreadFamilyBlocker>,
    bulk: Option<u64>,
}

#[derive(Debug)]
struct Review {
    expires: Instant,
    branches: Vec<ThreadFamilyForecastResult>,
    view: HubThreadFamilyForecastResult,
    bulk: bool,
}

#[derive(Debug)]
struct BulkForecast {
    client: ClientKey,
    reply: RpcId,
    queued: VecDeque<Address>,
    action: ThreadFamilyAction,
    reviews: Vec<Review>,
}

pub(super) type TargetReply = oneshot::Sender<Result<Value, ErrorObject>>;

#[derive(Debug)]
pub(crate) enum JournalUpdate {
    Before {
        cleanup: String,
        target: TargetId,
        method: &'static str,
        input: Value,
    },
    After {
        op: String,
        outcome: Value,
    },
    Status {
        cleanup: String,
        status: HousekeepingStatusResult,
    },
}

#[derive(Debug)]
pub(crate) struct StartResult {
    pub(super) operation: ArchiveOperation,
    pub(super) client: ClientKey,
    pub(super) reply: RpcId,
    pub(super) result: Result<Acceptance, ErrorObject>,
}

impl Retention {
    pub(super) fn recover(
        operations: Vec<ArchiveOperation>,
        report: Option<hird_protocol::attach::HubThreadFamilyUpdate>,
        viewers: Vec<StoredViewer>,
        problem: Option<String>,
    ) -> Self {
        let mut retention = Self {
            latest: report,
            problem,
            ..Self::default()
        };
        for viewer in viewers {
            retention.remember_disconnected_view(viewer);
        }
        for op in operations {
            for key in family_keys(&op) {
                if op.branches.first().is_some_and(|branch| branch.action == ThreadFamilyAction::Delete) {
                    retention.deleting.insert(key.clone());
                }
                retention.fenced.insert(key, op.request.cleanup_id.clone());
            }
            if let Some(latest) = retention
                .latest
                .as_mut()
                .filter(|r| r.cleanup_id == op.request.cleanup_id)
            {
                if latest.result.status == ThreadFamilyStatus::Running {
                    latest.result.status = ThreadFamilyStatus::NeedsReconciliation;
                    latest.result.stop_reason =
                        Some("Checking the last recorded action with the targets.".into());
                }
            }
            retention
                .interrupted
                .insert(op.request.cleanup_id.clone(), op);
        }
        retention
    }

    pub(super) fn latest_report(&self) -> Option<&hird_protocol::attach::HubThreadFamilyUpdate> {
        self.latest.as_ref()
    }

    fn latest_for(&self, operation: &ArchiveOperation) -> HousekeepingStatusResult {
        self.latest
            .as_ref()
            .filter(|latest| latest.cleanup_id == operation.request.cleanup_id)
            .map_or_else(
                || operation.status(ThreadFamilyStatus::NeedsReconciliation),
                |latest| latest.result.clone(),
            )
    }

    pub(super) fn deleting(&self, key: &Key) -> bool {
        self.deleting.contains(key)
    }

    pub(super) fn contains(&self, key: &Key) -> bool {
        self.fenced.contains_key(key)
    }

    pub(super) fn release_window_view(&mut self, client: ClientKey, key: &Key) {
        if self.suspended_views.get(key) == Some(&client) {
            self.suspended_views.remove(key);
        }
    }

    pub(super) fn take_suspended_views(&mut self, client: ClientKey) -> Vec<Key> {
        let mut closed = Vec::new();
        self.suspended_views.retain(|key, holder| {
            if *holder != client {
                return true;
            }
            closed.push(key.clone());
            false
        });
        closed
    }

    pub(super) fn begin_view_release(&mut self, key: Key) {
        *self.releasing_views.entry(key).or_default() += 1;
    }

    pub(super) fn finish_view_release(&mut self, key: &Key) {
        if let Some(pending) = self.releasing_views.get_mut(key) {
            *pending -= 1;
            if *pending == 0 {
                self.releasing_views.remove(key);
            }
        }
    }

    pub(super) fn remember_disconnected_view(&mut self, viewer: StoredViewer) {
        let key = (viewer.target.clone(), viewer.thread.clone());
        self.disconnected_viewers
            .entry(key)
            .or_default()
            .push(viewer);
    }

    pub(super) fn reconcile_view(&mut self, viewer: &StoredViewer, keep_current: bool) {
        let key = (viewer.target.clone(), viewer.thread.clone());
        if let Some(viewers) = self.disconnected_viewers.get_mut(&key) {
            viewers.retain(|old| {
                if old.connection == viewer.connection {
                    return keep_current;
                }
                viewer.owner.is_none() || old.owner != viewer.owner
            });
            if viewers.is_empty() {
                self.disconnected_viewers.remove(&key);
            }
        }
    }

    pub(super) fn prune_expired_views(&mut self, at_ms: i64) {
        self.disconnected_viewers.retain(|_, viewers| {
            viewers.retain(|view| view.disconnected_at_ms.is_some_and(|at| at_ms.saturating_sub(at) < DISCONNECTED_VIEW_MS));
            !viewers.is_empty()
        });
    }

    fn disconnected_view(&self, key: &Key, at_ms: i64) -> Option<String> {
        let (viewer, elapsed) = self.disconnected_viewers.get(key)?.iter().filter_map(|view| {
            let elapsed = at_ms.saturating_sub(view.disconnected_at_ms?).max(0);
            (elapsed < DISCONNECTED_VIEW_MS).then_some((view, elapsed))
        }).min_by_key(|(_, elapsed)| *elapsed)?;
        let place = if viewer.remote { "Open on another device" } else { "Open in another window" };
        let remaining = (DISCONNECTED_VIEW_MS - elapsed + 59_999) / 60_000;
        Some(format!("{place} · disconnected {} min ago · stops blocking in {remaining} min", elapsed / 60_000))
    }

    pub(super) fn viewer_store_failed(&mut self, reason: String) {
        self.problem.get_or_insert(reason);
    }

    pub(super) fn active(&self) -> bool {
        self.problem.is_some() || !self.fenced.is_empty()
    }

    pub(super) fn verify_admission(&self) -> Result<(), ErrorObject> {
        self.problem.as_ref().map_or(Ok(()), |reason| Err(super::hub_err("retention_journal_unavailable", format!(
            "The hub cannot verify which threads are reserved. Thread writes are paused. {reason}"
        ))))
    }

    pub(super) fn executing(&self) -> bool {
        !self.running.is_empty() || !self.recovery.is_empty()
    }

    pub(super) fn execution_finished(&mut self, cleanup: &str, release: bool) {
        self.running.remove(cleanup);
        self.recovery.remove(cleanup);
        if release {
            self.interrupted.remove(cleanup);
        }
    }
}

fn family_keys(op: &ArchiveOperation) -> Vec<Key> {
    op.branches
        .iter()
        .flat_map(|b| b.members.iter())
        .filter_map(|m| Some((m.address.target()?, m.address.thread()?)))
        .collect()
}

fn journal_error(error: JournalError) -> ErrorObject {
    match error {
        JournalError::Conflict => super::hub_err("op_id_conflict", error.to_string()),
        _ => super::hub_err("retention_journal_unavailable", error.to_string()),
    }
}

impl Core {
    fn viewer_blocker(&self, key: &Key, initiator: ClientKey) -> Option<String> {
        if self.retention.releasing_views.contains_key(key) {
            return Some("The hub is still recording a view release.".into());
        }
        if let Some(reason) = self.retention.disconnected_view(key, super::now_ms()) {
            return Some(reason);
        }
        if self
            .clients
            .values()
            .any(|viewer| viewer.pending_views.contains_key(key))
        {
            return Some("The hub is still recording an open view for this thread.".into());
        }
        let other = self
            .open
            .get(key)?
            .iter()
            .filter(|other| **other != initiator)
            .find_map(|other| self.clients.get(other))?;
        Some(if other.remote {
            "This thread is open on another device."
        } else {
            "This thread is open in another window."
        }.into())
    }

    fn delete_gateways(&self) -> Result<Vec<TargetId>, ErrorObject> {
        self.targets.iter().map(|(target, entry)| {
            if entry.def.enabled
                && entry.conn.as_ref().filter(|conn| conn.ready).and_then(|conn| conn.session.features())
                    .is_some_and(|features| features.allows(&Capability::ThreadFamilyDelete))
            {
                Ok(target.clone())
            } else {
                Err(super::hub_err("admission_unavailable", format!(
                    "{} cannot close its mesh outbox for Delete.", self.family_target_name(target)
                )))
            }
        }).collect()
    }

    pub(super) fn check_native_singleton_route(&self, target: &TargetId) -> Result<(), ErrorObject> {
        let features = self.targets.get(target).and_then(|entry| entry.conn.as_ref())
            .filter(|conn| conn.ready).and_then(|conn| conn.session.features());
        if features.is_some_and(|features| features.allows(&Capability::ThreadFamilyDelete)) {
            // The legacy wire carries no reservation. Let a current target
            // report any local blocker, but never forward past a known
            // missing gateway. A ready gateway list is not an admission cut.
            self.delete_gateways()?;
        } else if let Some((source, _)) = self.targets.iter().find(|(source, entry)| {
            *source != target && (!entry.def.enabled || !entry.conn.as_ref().is_some_and(|conn| conn.ready))
        }) {
            return Err(super::hub_err("admission_unavailable", format!(
                "{} is unreachable. Its mesh outbox could not be checked for Delete.", self.family_target_name(source)
            )));
        }
        Ok(())
    }

    pub(super) fn check_legacy_retention(
        &self,
        client: ClientKey,
        target: &TargetId,
        thread: &hird_protocol::ThreadId,
    ) -> Result<(), ErrorObject> {
        let key = (target.clone(), thread.clone());
        if let Some(reason) = self.viewer_blocker(&key, client) {
            return Err(super::hub_err("open_view", reason));
        }
        let Some(conn) = self
            .targets
            .get(target)
            .and_then(|target| target.conn.as_ref())
            .filter(|conn| conn.ready)
        else {
            return Ok(());
        };
        let Some(legacy) = &conn.legacy_retention else {
            return Ok(());
        };
        let fail = |code, detail: String| {
            super::hub_err(
                code,
                format!(
                    "{detail} Full protection needs the newer hirdd on {}.",
                    self.family_target_name(target)
                ),
            )
        };
        let Some(member) = legacy.threads.get(thread).filter(|_| legacy.current) else {
            return Err(fail(
                "retention_state_unknown",
                "The hub could not verify the thread's current state.".into(),
            ));
        };
        let (code, detail) = match self.thread_states.get(&key) {
            Some(hird_protocol::ThreadState::NeedsAttention) => (
                "awaiting_user",
                "has a question or approval waiting for you.",
            ),
            Some(hird_protocol::ThreadState::Waiting) => {
                ("worker_waiting", "is waiting for another agent.")
            }
            Some(hird_protocol::ThreadState::Running) => ("turn_in_progress", "is running."),
            _ if member.turn_active => ("turn_in_progress", "is running."),
            _ if member.children > 0 || self.browser.has_indexed_child(&key) => (
                "family_confirmation_required",
                "has workers and needs a family review.",
            ),
            _ if member.external => ("thread_in_use", "is open in another program."),
            Some(
                hird_protocol::ThreadState::Idle
                | hird_protocol::ThreadState::Done
                | hird_protocol::ThreadState::Failed
                | hird_protocol::ThreadState::Stopped,
            ) if !member.unavailable => return Ok(()),
            _ => (
                "retention_state_unknown",
                "does not have a verifiable idle state.",
            ),
        };
        Err(fail(code, format!("{} {detail}", member.title)))
    }

    pub(super) fn start_family_apply(
        &mut self,
        client: ClientKey,
        reply: &RpcId,
        request: HubThreadFamilyApplyParams,
    ) -> Option<Result<Value, ErrorObject>> {
        if let Err(error) = self.retention.verify_admission() {
            return Some(Err(error));
        }
        if request.cleanup_id.is_empty()
            || request.cleanup_id.len() > 128
            || request.op_id.as_str().is_empty()
        {
            return Some(Err(err(
                ErrorCode::InvalidParams,
                "a cleanup id and an operation id are required",
            )));
        }
        let file = self.cfg.paths.retention_file();
        let reply = reply.clone();
        let review_key = (client, request.plan_digest.clone());
        let already_fenced = self
            .retention
            .fenced
            .values()
            .any(|id| id == &request.cleanup_id);
        let review = self
            .retention
            .reviews
            .remove(&review_key)
            .filter(|r| !already_fenced && r.expires > Instant::now());
        let Some(review) = review else {
            // A repeated acceptance can query an already journaled intent after
            // closing a window or losing the original acknowledgement.
            self.worker.submit(move |stores| {
                let outcome = stores
                    .retention(&file)
                    .map_err(|e| super::hub_err("retention_journal_unavailable", e))
                    .and_then(|s| s.replay_acceptance(&request).map_err(journal_error))
                    .and_then(|seen| {
                        seen.map(|status| to_value(&status)).ok_or_else(|| {
                            super::hub_err(
                                "family_changed",
                                "The family review changed or expired. Review it again.",
                            )
                        })
                    });
                Some(CoreEvent::Reply {
                    client,
                    id: reply,
                    outcome,
                })
            });
            return None;
        };
        let deleting = review.view.selection.action == ThreadFamilyAction::Delete;
        let gateways = if deleting {
            match self.delete_gateways() {
                Ok(gateways) => gateways,
                Err(error) => return Some(Err(error)),
            }
        } else { Vec::new() };
        let operation = ArchiveOperation {
            gateways,
            orphan_selection: deleting && review.bulk,
            guard_headroom: review.bulk || review.view.members.len() != 1,
            windows_host_disk_unmeasured: review.view.windows_host_disk_unmeasured,
            request,
            branches: review.branches,
        };
        if self.retiring || self.shutdown_pending || self.transfer.is_some() {
            return Some(Err(super::hub_err(
                "hub_busy",
                "The hub is stopping or transferring.",
            )));
        }
        if self.retention.executing() {
            return Some(Err(super::hub_err(
                "family_reserved",
                "Another family archive or restore is still running.",
            )));
        }
        if self.retention.active() {
            return Some(Err(super::hub_err(
                "family_reserved",
                "A previous family archive or restore still needs read-back.",
            )));
        }
        let keys = family_keys(&operation);
        for key in &keys {
            if let Some(reason) = self.viewer_blocker(key, client) {
                return Some(Err(super::hub_err("open_view", reason)));
            }
            if self.retention.contains(key) {
                return Some(Err(super::hub_err(
                    "family_reserved",
                    "A member is reserved by another family operation.",
                )));
            }
        }
        for key in keys {
            let held = self
                .open
                .get(&key)
                .is_some_and(|owners| owners.contains(&client));
            self.release(client, &key);
            if held {
                self.retention.suspended_views.insert(key.clone(), client);
            }
            self.flush(&key.0);
            self.retention
                .fenced
                .insert(key, operation.request.cleanup_id.clone());
        }
        self.retention
            .running
            .insert(operation.request.cleanup_id.clone());
        let data = self.cfg.paths.data_dir.clone();
        self.worker.submit(move |stores| {
            let count = operation
                .branches
                .iter()
                .map(|b| b.members.len())
                .sum::<usize>();
            let checked = if operation.guard_headroom {
                hub_space(&data, u32::try_from(count).unwrap_or(u32::MAX)).map(|_| ())
            } else {
                Ok(())
            };
            let result = checked
                .and_then(|()| {
                    stores
                        .retention(&file)
                        .map_err(|e| super::hub_err("retention_journal_unavailable", e))
                })
                .and_then(|s| s.accept(&operation).map_err(journal_error));
            Some(CoreEvent::FamilyStarted(Box::new(StartResult {
                operation,
                client,
                reply,
                result,
            })))
        });
        None
    }

    pub(super) fn family_started(&mut self, start: StartResult) {
        let StartResult {
            operation,
            client,
            reply,
            result,
        } = start;
        match result {
            Ok(Acceptance::Started) => {
                if operation.branches.first().is_some_and(|branch| branch.action == ThreadFamilyAction::Delete) {
                    self.retention.deleting.extend(family_keys(&operation));
                }
                self.reply(
                    client,
                    reply,
                    Ok(to_value(&operation.status(ThreadFamilyStatus::Running))),
                );
                let tx = self.tx.clone();
                let data = self.cfg.paths.data_dir.clone();
                self.retention
                    .running
                    .insert(operation.request.cleanup_id.clone());
                self.retention
                    .interrupted
                    .insert(operation.request.cleanup_id.clone(), operation.clone());
                self.retention.latest = Some(hird_protocol::attach::HubThreadFamilyUpdate {
                    cleanup_id: operation.request.cleanup_id.clone(),
                    result: operation.status(ThreadFamilyStatus::Running),
                    members: operation
                        .branches
                        .iter()
                        .flat_map(|branch| branch.members.iter().cloned())
                        .collect(),
                });
                tokio::spawn(async move {
                    run_family(tx, data, operation).await;
                });
            }
            Ok(Acceptance::Recorded(status)) => {
                self.retention.running.remove(&operation.request.cleanup_id);
                if matches!(
                    status.status,
                    ThreadFamilyStatus::Complete | ThreadFamilyStatus::Stopped
                ) {
                    let deleted = status.status == ThreadFamilyStatus::Complete
                        && operation.branches.first().is_some_and(|branch| branch.action == ThreadFamilyAction::Delete);
                    self.family_finished(&operation.request.cleanup_id, deleted);
                }
                self.reply(client, reply, Ok(to_value(&status)));
            }
            Err(error) => {
                self.retention.running.remove(&operation.request.cleanup_id);
                self.family_finished(&operation.request.cleanup_id, false);
                self.reply(client, reply, Err(error));
            }
        }
    }

    pub(super) fn family_finished(&mut self, cleanup: &str, deleted: bool) {
        let keys: Vec<_> = self
            .retention
            .fenced
            .iter()
            .filter_map(|(key, operation)| (operation == cleanup).then_some(key.clone()))
            .collect();
        self.retention
            .fenced
            .retain(|_, operation| operation != cleanup);
        let mut targets = BTreeSet::new();
        for key in keys {
            self.retention.deleting.remove(&key);
            let pending = self.retention.suspended_views.remove(&key);
            if let Some(client) = pending.filter(|id| !deleted && self.clients.contains_key(id)) {
                self.hold(client, &key);
                self.start_open(&key.0, &key.1, false);
            }
            targets.insert(key.0);
        }
        for target in targets {
            self.worker.submit(move |stores| {
                let messages = stores.relay.queued_for(&target).unwrap_or_default();
                let in_flight = stores.relay.in_flight().unwrap_or(0);
                Some(CoreEvent::Deliver {
                    dest: target,
                    messages,
                    in_flight,
                })
            });
        }
    }

    pub(super) fn family_status(
        &mut self,
        client: ClientKey,
        reply: &RpcId,
        params: HousekeepingStatusParams,
    ) {
        self.reconcile_interrupted_families();
        let recovered = self
            .retention
            .interrupted
            .get(&params.cleanup_id)
            .map(|op| self.retention.latest_for(op));
        let file = self.cfg.paths.retention_file();
        let id = reply.clone();
        self.worker.submit(move |stores| {
            let outcome = stores
                .retention(&file)
                .map_err(|e| super::hub_err("retention_journal_unavailable", e))
                .and_then(|s| s.status(&params.cleanup_id).map_err(journal_error))
                .map(|status| {
                    let status = match status {
                        Some(status)
                            if status.status == ThreadFamilyStatus::Running
                                && recovered.is_some() =>
                        {
                            recovered
                        }
                        status => status,
                    };
                    to_value(&status.unwrap_or_else(|| {
                        HousekeepingStatusResult::new(ThreadFamilyStatus::Unknown)
                    }))
                });
            Some(CoreEvent::Reply {
                client,
                id,
                outcome,
            })
        });
    }

    pub(super) fn reconcile_interrupted_families(&mut self) {
        let candidates: Vec<_> = self
            .retention
            .interrupted
            .values()
            .filter(|op| {
                !self.retention.running.contains(&op.request.cleanup_id)
                    && !self.retention.recovery.contains(&op.request.cleanup_id)
            })
            .cloned()
            .collect();
        for op in candidates {
            let cleanup = op.request.cleanup_id.clone();
            let mut pending = self.retention.latest_for(&op);
            pending.status = ThreadFamilyStatus::NeedsReconciliation;
            if let Some(target) = op
                .branches
                .iter()
                .filter_map(|branch| branch.root.target())
                .chain(op.gateways.iter().cloned())
                .find(|id| {
                    !self
                        .targets
                        .get(id)
                        .and_then(|target| target.conn.as_ref())
                        .is_some_and(|conn| conn.ready)
                })
            {
                pending.stop_reason = Some(format!(
                    "Waiting for {} to verify the outcome.",
                    self.family_target_name(&target)
                ));
                if self
                    .retention
                    .latest
                    .as_ref()
                    .is_none_or(|notice| notice.result != pending)
                {
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let _ = update(
                            &tx,
                            JournalUpdate::Status {
                                cleanup,
                                status: pending,
                            },
                        )
                        .await;
                    });
                }
                continue;
            }
            self.retention.recovery.insert(cleanup.clone());
            let file = self.cfg.paths.retention_file();
            let tx = self.tx.clone();
            let (send, receive) = oneshot::channel();
            self.worker.submit(move |stores| {
                let commands = stores
                    .retention(&file)
                    .and_then(|s| s.commands(&cleanup).map_err(|e| e.to_string()));
                let _ = send.send(commands);
                None
            });
            tokio::spawn(async move {
                let outcome = match receive.await {
                    Ok(Ok(commands)) => reconcile_family(&tx, &op, commands).await,
                    Ok(Err(error)) => Err(super::hub_err("retention_journal_unavailable", error)),
                    Err(_) => Err(super::hub_err(
                        "retention_journal_unavailable",
                        "The hub could not read its retention journal.",
                    )),
                };
                let released = outcome.as_ref().is_ok_and(Option::is_some);
                let deleted = matches!(outcome, Ok(Some(true)));
                if let Err(error) = outcome {
                    pending.stop_reason = Some(error.message);
                    let _ = update(
                        &tx,
                        JournalUpdate::Status {
                            cleanup: op.request.cleanup_id.clone(),
                            status: pending,
                        },
                    )
                    .await;
                }
                let _ = tx.send(CoreEvent::FamilyFinished {
                    cleanup: op.request.cleanup_id.clone(),
                    release: released,
                    deleted,
                });
            });
        }
    }

    pub(super) fn poll_family_read_back(&mut self, now: Instant) {
        if !self.retention.interrupted.is_empty()
            // A known residual needs user review. Check status and target
            // reconnect still re-read it under the original command id.
            && !self.retention.latest.as_ref().is_some_and(|notice|
                notice.result.members.iter().any(|member| member.disposition == ThreadFamilyDisposition::Partial))
            && self
                .retention
                .last_read_back
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(2))
        {
            self.retention.last_read_back = Some(now);
            self.reconcile_interrupted_families();
        }
    }

    pub(super) fn retention_update(&self, update: JournalUpdate, reply: TargetReply) {
        let file = self.cfg.paths.retention_file();
        let online: BTreeSet<_> = self.targets.iter().filter(|(_, target)| target.conn.as_ref().is_some_and(|conn| conn.ready))
            .map(|(target, _)| target.clone()).collect();
        let gateways = self.delete_gateways();
        self.worker.submit(move |stores| {
            let notification = match &update {
                JournalUpdate::Status { cleanup, status } => {
                    Some(hird_protocol::attach::HubThreadFamilyUpdate {
                        cleanup_id: cleanup.clone(),
                        result: status.clone(),
                        members: Vec::new(),
                    })
                }
                _ => None,
            };
            if let JournalUpdate::Before {
                cleanup, method, ..
            } = &update
                && matches!(
                    *method,
                    methods::names::HOUSEKEEPING_RESERVE | methods::names::THREAD_FAMILY_APPLY | methods::names::THREAD_FAMILY_COMMIT_DELETE
                )
            {
                let work = (|| {
                    let operation = stores
                        .retention(&file)
                        .map_err(|e| super::hub_err("retention_journal_unavailable", e))?
                        .operation(cleanup)
                        .map_err(journal_error)?
                        .ok_or_else(|| {
                            super::hub_err(
                                "family_changed",
                                "The operation is missing from the hub journal.",
                            )
                        })?;
                    let targets: BTreeSet<_> = operation
                        .branches
                        .iter()
                        .filter_map(|b| b.root.target())
                        .collect();
                    let keys: BTreeSet<_> = operation
                        .branches
                        .iter()
                        .flat_map(|b| b.members.iter().map(|member| &member.address))
                        .collect();
                    if operation.orphan_selection && *method == methods::names::HOUSEKEEPING_RESERVE {
                        let covered: BTreeSet<_> = operation.branches.iter().flat_map(|branch| branch.members.iter())
                            .map(|member| &member.address).collect();
                        for root in operation.branches.iter().filter_map(|branch|
                            branch.members.iter().find(|member| member.address == branch.root))
                        {
                            if root.parent.as_ref().is_some_and(|parent| covered.contains(parent)) { continue; }
                            let target = root.address.target().ok_or_else(|| err(ErrorCode::InvalidParams, "Unroutable orphan."))?;
                            let thread = root.address.thread().ok_or_else(|| err(ErrorCode::InvalidParams, "Unroutable orphan."))?;
                            let row = stores.cache.thread_summary(&target, &thread)
                                .map_err(|e| err(ErrorCode::InternalError, e.to_string()))?
                                .ok_or_else(|| super::hub_err("family_changed", "A selected orphan is no longer in its verified index."))?;
                            if let Some((target, thread)) = row.spawned_by.as_ref().and_then(|parent| parent.target().zip(parent.thread())) {
                                let found = stores.cache.thread_summary(&target, &thread)
                                    .map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
                                if found.is_some_and(|parent| parent.archived || online.contains(&target)) {
                                    return Err(super::hub_err("family_changed", format!("{} has a listed parent.", row.title)));
                                }
                            } else if row.subagent.is_none() {
                                return Err(super::hub_err("family_changed", format!("{} is not an orphan.", row.title)));
                            }
                        }
                    }
                    if operation.branches.first().is_some_and(|branch| branch.action == ThreadFamilyAction::Delete) {
                        if operation.gateways != *gateways.as_ref().map_err(Clone::clone)? {
                            return Err(super::hub_err("admission_unavailable", "The Delete gateways changed or went offline."));
                        }
                        for address in &keys {
                            if let Some((target, thread)) = address.target().zip(address.thread())
                                && stores.drafts.view(&target, &thread)
                                    .map_err(|e| super::hub_err("retention_journal_unavailable", e.to_string()))?
                                    .pinned
                            {
                                return Err(super::hub_err("pinned_thread", format!("{} is pinned.", address)));
                            }
                        }
                    }
                    for target in targets {
                        let queued = stores.relay.queued_for(&target).map_err(|e| {
                            super::hub_err("retention_journal_unavailable", e.to_string())
                        })?;
                        if let Some(mail) = queued
                            .iter()
                            .find(|mail| keys.contains(&mail.to) || keys.contains(&mail.from))
                        {
                            return Err(super::hub_err(
                                "queued_work",
                                format!("{} has a message waiting in the hub relay.", mail.to),
                            ));
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = work {
                    let _ = reply.send(Err(error));
                    return None;
                }
            }
            let result = stores
                .retention(&file)
                .map_err(|e| super::hub_err("retention_journal_unavailable", e))
                .and_then(|store| {
                    match update {
                        JournalUpdate::Before {
                            cleanup,
                            target,
                            method,
                            input,
                        } => store.before_command(&cleanup, &target, method, &input),
                        JournalUpdate::After { op, outcome } => store.after_command(&op, &outcome),
                        JournalUpdate::Status { cleanup, status } => {
                            store.update(&cleanup, &status)
                        }
                    }
                    .map_err(journal_error)
                });
            let durable = result.is_ok();
            let _ = reply.send(result.map(|()| Value::Null));
            notification
                .filter(|_| durable)
                .map(CoreEvent::FamilyProgress)
        });
    }

    pub(super) fn family_progress(
        &mut self,
        mut notice: hird_protocol::attach::HubThreadFamilyUpdate,
    ) {
        if let Some(operation) = self.retention.interrupted.get(&notice.cleanup_id) {
            notice.members = operation
                .branches
                .iter()
                .flat_map(|b| b.members.iter().cloned())
                .collect();
        }
        let cleared: Vec<_> = notice
            .result
            .members
            .iter()
            .filter(|member| {
                member.disposition == ThreadFamilyDisposition::Done && member.archived == Some(true)
            })
            .filter_map(|member| {
                Some(crate::protocol::ViewSetParams {
                    target: member.address.target()?,
                    thread_id: member.address.thread()?,
                    pinned: Some(false),
                    muted: Some(false),
                    muted_until: Some(None),
                    finish_notice: Some(None),
                    ..Default::default()
                })
            })
            .filter(|patch| self.targets.contains_key(&patch.target))
            .collect();
        if !cleared.is_empty() {
            self.set_views(cleared, None);
        }
        self.notify_all(
            hird_protocol::attach::names::HOUSEKEEPING_RESULT,
            to_value(&notice),
        );
        self.retention.latest = Some(notice);
    }

    pub(super) fn retention_target_call(
        &mut self,
        target: TargetId,
        method: &'static str,
        input: Value,
        reply: TargetReply,
    ) {
        let Some(conn) = self
            .targets
            .get_mut(&target)
            .and_then(super::Target::ready_conn)
        else {
            let _ = reply.send(Err(err(
                ErrorCode::TargetOffline,
                "This family participant is offline.",
            )));
            return;
        };
        if !conn
            .session
            .features()
            .is_some_and(|cap| cap.allows(&Capability::ThreadFamilyRetention)
                && (input.get("action").and_then(Value::as_str) != Some("delete")
                    || cap.allows(&Capability::ThreadFamilyDelete)))
        {
            let _ = reply.send(Err(err(
                ErrorCode::CapabilityMissing,
                "This participant did not negotiate family retention.",
            )));
            return;
        }
        match conn.session.request_value(method, input) {
            Ok(id) => {
                conn.pending.insert(id, Pending::RetentionCall { reply });
                self.flush(&target);
            }
            Err(error) => {
                let _ = reply.send(Err(err(ErrorCode::InvalidParams, error.to_string())));
            }
        };
    }
}

async fn update(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    update: JournalUpdate,
) -> Result<(), ErrorObject> {
    let (send, receive) = oneshot::channel();
    tx.send(CoreEvent::RetentionUpdate {
        update,
        reply: send,
    })
    .map_err(|_| err(ErrorCode::OutcomeUnknown, "The hub stopped."))?;
    receive.await.map_err(|_| {
        err(
            ErrorCode::OutcomeUnknown,
            "The hub stopped before the retention journal was confirmed.",
        )
    })??;
    Ok(())
}

async fn call(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    cleanup: &str,
    target: &TargetId,
    method: &'static str,
    input: Value,
) -> Result<Value, ErrorObject> {
    let op = input
        .get("opId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            err(
                ErrorCode::InvalidParams,
                "The participant command must have its own id.",
            )
        })?
        .to_owned();
    update(
        tx,
        JournalUpdate::Before {
            cleanup: cleanup.into(),
            target: target.clone(),
            method,
            input: input.clone(),
        },
    )
    .await?;
    let (send, receive) = oneshot::channel();
    tx.send(CoreEvent::RetentionTarget {
        target: target.clone(),
        method,
        input,
        reply: send,
    })
    .map_err(|_| err(ErrorCode::OutcomeUnknown, "The hub stopped."))?;
    let response = match tokio::time::timeout(Duration::from_secs(30), receive).await {
        Ok(Ok(outcome)) => outcome,
        _ => Err(err(
            ErrorCode::OutcomeUnknown,
            "The target did not settle the command in time. It will not be sent again.",
        )),
    };
    let stored = match &response {
        Ok(value) => serde_json::json!({ "result": value }),
        Err(error) => serde_json::json!({ "error": error }),
    };
    update(
        tx,
        JournalUpdate::After {
            op,
            outcome: stored,
        },
    )
    .await
    .map_err(|error| {
        err(
            ErrorCode::OutcomeUnknown,
            format!(
                "The participant answered but the hub could not journal it. {}",
                error.message
            ),
        )
    })?;
    if matches!(
        method,
        methods::names::THREAD_FAMILY_APPLY | methods::names::HOUSEKEEPING_RESERVE
    ) && response
        .as_ref()
        .is_err_and(|error| ambiguous_command_error(error.code.as_str()))
    {
        return Err(err(
            ErrorCode::OutcomeUnknown,
            "The target could not durably settle the native archive result.",
        ));
    }
    response
}

fn ambiguous_command_error(code: &str) -> bool {
    matches!(
        code,
        "outcome_unknown" | "retention_journal_unavailable" | "internal_error"
    )
}

fn command_may_have_run(command: &RecordedCommand) -> bool {
    command.outcome.as_ref().is_none_or(|outcome| {
        outcome.get("result").is_some()
            || outcome
                .pointer("/error/code")
                .and_then(Value::as_str)
                .is_none_or(ambiguous_command_error)
    })
}

async fn observed_status(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    target: &TargetId,
    cleanup: &str,
    op_id: Option<&str>,
) -> Result<HousekeepingStatusResult, ErrorObject> {
    let (send, receive) = oneshot::channel();
    tx.send(CoreEvent::RetentionTarget {
        target: target.clone(),
        method: methods::names::HOUSEKEEPING_STATUS,
        input: to_value(&HousekeepingStatusParams {
            cleanup_id: cleanup.into(),
            op_id: op_id.map(OpId::new),
        }),
        reply: send,
    })
    .map_err(|_| err(ErrorCode::OutcomeUnknown, "The hub stopped."))?;
    match tokio::time::timeout(Duration::from_secs(30), receive).await {
        Ok(Ok(Ok(value))) => {
            serde_json::from_value(value).map_err(|e| err(ErrorCode::OutcomeUnknown, e.to_string()))
        }
        Ok(Ok(Err(error))) => Err(error),
        _ => Err(err(
            ErrorCode::OutcomeUnknown,
            "The participant has not settled the command yet.",
        )),
    }
}

async fn verify_delete_participants<'a>(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    cleanup: &str,
    targets: impl IntoIterator<Item = &'a TargetId>,
) -> Result<(), ErrorObject> {
    let mut checks = tokio::task::JoinSet::new();
    for target in targets {
        let (tx, cleanup, target) = (tx.clone(), cleanup.to_owned(), target.clone());
        checks.spawn(async move {
            let state = observed_status(&tx, &target, &cleanup, None).await?;
            if state.status != ThreadFamilyStatus::Complete {
                return Err(err(ErrorCode::OutcomeUnknown, format!("{}: {}", target,
                    state.stop_reason.as_deref().unwrap_or("Native Delete read-back is incomplete."))));
            }
            Ok(())
        });
    }
    while let Some(checked) = checks.join_next().await {
        checked.map_err(|error| err(ErrorCode::OutcomeUnknown, error.to_string()))??;
    }
    Ok(())
}

/// Read only the native commands that actually crossed a durable intent point.
/// The remaining scopes stay untouched after an interruption.
async fn reconcile_family(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    op: &ArchiveOperation,
    commands: Vec<RecordedCommand>,
) -> Result<Option<bool>, ErrorObject> {
    let cleanup = &op.request.cleanup_id;
    let mut report = op.status(ThreadFamilyStatus::Stopped);
    let mut reservations = BTreeMap::new();
    let mut committed = BTreeSet::new();
    let mut outstanding_commits = BTreeMap::new();
    let deleting = op.branches.first().is_some_and(|branch| branch.action == ThreadFamilyAction::Delete);
    let mut observed_members = BTreeSet::new();
    for command in commands {
        match command.method.as_str() {
            methods::names::HOUSEKEEPING_RESERVE => {
                if command_may_have_run(&command) {
                    let reference = serde_json::from_value::<HousekeepingCommandRef>(command.input)
                        .map_err(|e| err(ErrorCode::OutcomeUnknown, e.to_string()))?;
                    reservations.insert(command.target, reference);
                }
            }
            methods::names::HOUSEKEEPING_RELEASE => {
                if command
                    .outcome
                    .as_ref()
                    .is_some_and(|v| v.get("result").is_some())
                {
                    reservations.remove(&command.target);
                }
            }
            methods::names::THREAD_FAMILY_COMMIT_DELETE => {
                if command.outcome.as_ref().is_some_and(|value| value.get("result").is_some()) {
                    committed.insert(command.target);
                } else {
                    let state = observed_status(tx, &command.target, cleanup, Some(&command.op_id)).await?;
                    match state.status {
                        ThreadFamilyStatus::Complete => { committed.insert(command.target); }
                        ThreadFamilyStatus::NotStarted => {}
                        ThreadFamilyStatus::NeedsReconciliation => {
                            let reference = serde_json::from_value::<HousekeepingCommandRef>(command.input)
                                .map_err(|error| err(ErrorCode::OutcomeUnknown, error.to_string()))?;
                            outstanding_commits.insert(command.target, reference);
                        }
                        _ => return Err(err(ErrorCode::OutcomeUnknown, "A target's local Delete commit still needs read-back.")),
                    }
                }
            }
            methods::names::HOUSEKEEPING_RENEW => {
                if let Some(reason) = command
                    .outcome
                    .as_ref()
                    .and_then(|outcome| outcome.pointer("/error/message"))
                    .and_then(Value::as_str)
                {
                    report.stop_reason.get_or_insert_with(|| reason.to_owned());
                }
            }
            methods::names::THREAD_FAMILY_APPLY => {
                if !command_may_have_run(&command) {
                    let reason = command
                        .outcome
                        .as_ref()
                        .and_then(|v| v.pointer("/error/message"))
                        .and_then(Value::as_str)
                        .unwrap_or("The participant refused the native step.");
                    report.stop_reason.get_or_insert_with(|| reason.to_owned());
                    continue;
                }
                let command_params: ThreadFamilyApplyParams = serde_json::from_value(command.input)
                    .map_err(|e| err(ErrorCode::OutcomeUnknown, e.to_string()))?;
                let stored = command
                    .outcome
                    .as_ref()
                    .and_then(|v| v.get("result"))
                    .cloned()
                    .and_then(|v| serde_json::from_value::<ThreadFamilyApplyResult>(v).ok());
                let settled = if let Some(stored) = stored.filter(|result| {
                    !deleting && result
                        .members
                        .iter()
                        .all(|m| m.disposition != ThreadFamilyDisposition::Unresolved)
                }) {
                    report.stop_reason = report.stop_reason.or(stored.stop_reason);
                    report.store_growth_bytes =
                        report.store_growth_bytes.max(stored.store_growth_bytes);
                    stored.members
                } else {
                    let state =
                        observed_status(tx, &command.target, cleanup, Some(&command.op_id)).await?;
                    if state.status == ThreadFamilyStatus::NotStarted {
                        report.stop_reason.get_or_insert_with(|| "The participant sealed the interrupted command before a native action started. Review the family again to continue.".into());
                        continue;
                    }
                    if !matches!(
                        state.status,
                        ThreadFamilyStatus::Complete | ThreadFamilyStatus::Stopped
                    ) && !(deleting && state.status == ThreadFamilyStatus::NeedsReconciliation
                        && !state.members.is_empty()
                    ) {
                        return Err(err(
                            ErrorCode::OutcomeUnknown,
                            format!(
                                "{} still needs read-back for command {}.",
                                command.target, command.op_id
                            ),
                        ));
                    }
                    report.stop_reason = report.stop_reason.or(state.stop_reason);
                    report.store_growth_bytes =
                        report.store_growth_bytes.max(state.store_growth_bytes);
                    state.members
                };
                let expected: BTreeSet<_> = op
                    .branches
                    .iter()
                    .flat_map(|b| b.members.iter())
                    .filter(|m| m.native_scope == command_params.scope)
                    .map(|m| m.address.clone())
                    .collect();
                if expected != settled.iter().map(|m| m.address.clone()).collect()
                    || expected.len() != settled.len()
                {
                    return Err(err(
                        ErrorCode::OutcomeUnknown,
                        "The participant did not account for the interrupted native scope.",
                    ));
                }
                observed_members.extend(expected);
                report.members.extend(settled);
            }
            _ => {}
        }
    }
    let mut delete_complete = false;
    if deleting && report.members.iter().any(|m| matches!(m.disposition,
        ThreadFamilyDisposition::Deleted | ThreadFamilyDisposition::Partial | ThreadFamilyDisposition::Unresolved))
    {
        let total: usize = op.branches.iter().map(|branch| branch.members.len()).sum();
        if report.members.len() != total || report.stop_reason.is_some()
            || report.members.iter().any(|m| m.disposition != ThreadFamilyDisposition::Deleted)
        {
            report.status = ThreadFamilyStatus::NeedsReconciliation;
            report.stop_reason.get_or_insert_with(|| "Delete stopped after changing native data. HIRD kept the reviewed histories.".into());
            update(tx, JournalUpdate::Status { cleanup: cleanup.clone(), status: report }).await?;
            return Ok(None);
        }
        for (target, reserve) in &reservations {
            if committed.contains(target) { continue; }
            verify_delete_participants(tx, cleanup, reservations.keys()).await?;
            // A started local-only commit may finish its original intent
            // after the fresh proof. Native Apply is never called again.
            let command = outstanding_commits.remove(target).unwrap_or_else(|| HousekeepingCommandRef {
                op_id: OpId::new(new_id("family")),
                ..reserve.clone()
            });
            call(tx, cleanup, target, methods::names::THREAD_FAMILY_COMMIT_DELETE, to_value(&command)).await?;
        }
        delete_complete = true;
    }
    for (target, mut command) in reservations {
        command.op_id = OpId::new(new_id("family"));
        let release = call(
            tx,
            cleanup,
            &target,
            methods::names::HOUSEKEEPING_RELEASE,
            to_value(&command),
        )
        .await;
        if let Err(error) = release
            && error.code.as_str() != "family_reservation_lost"
        {
            return Err(error);
        }
    }
    for member in op
        .branches
        .iter()
        .flat_map(|b| b.members.iter())
        .filter(|m| !observed_members.contains(&m.address))
    {
        report.members.push(ThreadFamilyMemberResult {
            address: member.address.clone(),
            was_archived: member.archived,
            archived: None,
            native_archived: None,
            disposition: ThreadFamilyDisposition::Blocked,
            reason: Some("The coordinator stopped before this member was invoked.".into()),
        });
    }
    if delete_complete || (report.members.iter().all(|m| {
        matches!(m.disposition, ThreadFamilyDisposition::Already | ThreadFamilyDisposition::Done)
    }) && report.stop_reason.is_none())
    {
        report.status = ThreadFamilyStatus::Complete;
    }
    update(
        tx,
        JournalUpdate::Status {
            cleanup: cleanup.clone(),
            status: report,
        },
    )
    .await.map(|()| Some(delete_complete))
}

fn hub_in_wsl() -> bool {
    cfg!(target_os = "linux")
        && (crate::transfer::running_in_wsl()
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft")))
}

fn guest_measurement_path<'a>(directory: &'a Path, mounts: &str) -> Option<&'a Path> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mount {
        Guest,
        Windows,
        Unknown,
    }

    let mut nearest = (0, Mount::Unknown);
    let mut guest_root = false;
    for line in mounts.lines() {
        let Some((fields, source)) = line.split_once(" - ") else {
            continue;
        };
        let Some(point) = fields.split_ascii_whitespace().nth(4) else {
            continue;
        };
        let point = point
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        let mut source = source.split_ascii_whitespace();
        let mount = match source.next() {
            Some(
                "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "f2fs" | "tmpfs" | "ramfs" | "zfs",
            ) => Mount::Guest,
            Some("drvfs") => Mount::Windows,
            Some("9p") => {
                let device = source.next().unwrap_or_default();
                let options = source.next().unwrap_or_default();
                if matches!(device.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
                    || options
                        .split([',', ';'])
                        .any(|option| option == "aname=drvfs")
                {
                    Mount::Windows
                } else {
                    Mount::Unknown
                }
            }
            _ => Mount::Unknown,
        };
        if point == "/" {
            guest_root = mount == Mount::Guest;
        }
        if point.len() >= nearest.0 && directory.starts_with(&point) {
            nearest = (point.len(), mount);
        }
    }
    match nearest.1 {
        Mount::Guest => Some(directory),
        Mount::Windows if guest_root => Some(Path::new("/")),
        _ => None,
    }
}

fn reserve_floor(capacity: u64, guest_only: bool) -> u64 {
    if guest_only {
        (1024 * 1024 * 1024).max(capacity.div_ceil(25).min(8 * 1024 * 1024 * 1024))
    } else {
        (512 * 1024 * 1024).max(capacity.div_ceil(50).min(4 * 1024 * 1024 * 1024))
    }
}

fn hub_space(dir: &Path, count: u32) -> Result<u64, ErrorObject> {
    let on_wsl = hub_in_wsl();
    let directory = dir
        .canonicalize()
        .map_err(|error| super::hub_err("volume_unavailable", error.to_string()))?;
    let measured = if on_wsl {
        let mounts = std::fs::read_to_string("/proc/self/mountinfo")
            .map_err(|error| super::hub_err("volume_unavailable", error.to_string()))?;
        guest_measurement_path(&directory, &mounts).ok_or_else(|| {
            super::hub_err(
                "volume_unavailable",
                "Cannot identify the hub journal's WSL guest volume.",
            )
        })?
    } else {
        &directory
    };
    let stats = fs4::statvfs(measured)
        .map_err(|error| super::hub_err("volume_unavailable", error.to_string()))?;
    let journal_allowance = 64 * 1024 * u64::from(count);
    if stats.total_space() == 0
        || stats.available_space() < reserve_floor(stats.total_space(), on_wsl) + journal_allowance
    {
        let reason = if on_wsl {
            "The hub journal's WSL guest volume is below the retention reserve."
        } else {
            "The hub journal's volume is below the retention reserve."
        };
        return Err(super::hub_err("retention_headroom", reason));
    }
    let mut observed = 0_u64;
    for name in [
        "housekeeping.sqlite",
        "housekeeping.sqlite-wal",
        "housekeeping.sqlite-shm",
    ] {
        match std::fs::symlink_metadata(dir.join(name)) {
            Ok(info) if info.is_file() => {
                #[cfg(unix)]
                let size = {
                    use std::os::unix::fs::MetadataExt as _;
                    info.len().max(info.blocks().saturating_mul(512))
                };
                #[cfg(not(unix))]
                let size = info.len();
                observed = observed.saturating_add(size);
            }
            Ok(_) => {
                return Err(super::hub_err(
                    "volume_unavailable",
                    "The coordinator journal is not a regular file.",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(super::hub_err("volume_unavailable", error.to_string())),
        }
    }
    Ok(observed)
}

async fn check_hub_space(data: &Path, guard: bool, count: u32) -> Result<u64, ErrorObject> {
    if !guard {
        return Ok(0);
    }
    let directory = data.to_owned();
    tokio::task::spawn_blocking(move || hub_space(&directory, count))
        .await
        .map_err(|error| super::hub_err("volume_unavailable", error.to_string()))?
}

async fn verify_participants(
    tx: &mpsc::UnboundedSender<CoreEvent>,
    cleanup: &str,
    targets: &[TargetId],
    command: impl Fn() -> HousekeepingCommandRef,
) -> Result<(), ErrorObject> {
    // Renew as one round so a slow remote cannot exhaust another target's lease margin.
    let mut renewals = tokio::task::JoinSet::new();
    for target in targets {
        let (tx, cleanup, target, input) = (
            tx.clone(),
            cleanup.to_owned(),
            target.clone(),
            to_value(&command()),
        );
        renewals.spawn(async move {
            call(
                &tx,
                &cleanup,
                &target,
                methods::names::HOUSEKEEPING_RENEW,
                input,
            )
            .await
        });
    }
    while let Some(renewed) = renewals.join_next().await {
        renewed.map_err(|error| err(ErrorCode::InternalError, error.to_string()))??;
    }
    Ok(())
}

async fn run_family(tx: mpsc::UnboundedSender<CoreEvent>, data: PathBuf, op: ArchiveOperation) {
    let cleanup = &op.request.cleanup_id;
    let mut status = op.status(ThreadFamilyStatus::Running);
    let mut reserved = Vec::<TargetId>::new();
    let mut by_target = BTreeMap::<TargetId, Vec<ThreadFamilyForecastResult>>::new();
    let members: Vec<_> = op.branches.iter().flat_map(|b| b.members.iter()).collect();
    let Some(selection) = op.branches.first() else {
        return;
    };
    let mut scopes = BTreeSet::new();
    let mut unresolved_scope = None;
    for member in &members {
        scopes.insert(member.native_scope.clone());
    }
    let deleting = selection.action == ThreadFamilyAction::Delete;
    let mut scopes: Vec<_> = scopes.into_iter().collect();
    let delete_addresses: Vec<_> = if deleting {
        scopes.sort_by_cached_key(|scope| {
            let mut depth = 0;
            let mut current = Some(scope);
            for _ in 0..members.len() {
                current = current.and_then(|address| members.iter()
                    .find(|member| &member.address == address).and_then(|member| member.parent.as_ref()));
                if current.is_none() { break; }
                depth += 1;
            }
            (std::cmp::Reverse(depth), scope.clone())
        });
        for target in &op.gateways { by_target.entry(target.clone()).or_default(); }
        members.iter().map(|member| member.address.clone()).collect()
    } else {
        Vec::new()
    };
    let member_count = u32::try_from(members.len()).unwrap_or(u32::MAX);
    for branch in &op.branches {
        if let Some(target) = branch.root.target() {
            by_target.entry(target).or_default().push(branch.clone());
        }
    }
    let command = || HousekeepingCommandRef {
        op_id: OpId::new(new_id("family")),
        cleanup_id: cleanup.clone(),
        family: selection.root.clone(),
        coordinator_epoch: 1,
        plan_digest: op.request.plan_digest.clone(),
        action: selection.action.clone(),
    };
    let apply_outcome = async {
        let initial_journal_bytes = check_hub_space(&data, op.guard_headroom, member_count).await?;
        for (target, branches) in by_target {
            let reserve = HousekeepingReserveParams {
                command: command(),
                branches,
                member_count,
                guard_headroom: op.guard_headroom,
                delete_addresses: deleting.then(|| delete_addresses.clone()),
            };
            call(
                &tx,
                cleanup,
                &target,
                methods::names::HOUSEKEEPING_RESERVE,
                to_value(&reserve),
            )
            .await?;
            reserved.push(target);
        }
        for scope in scopes {
            let observed = check_hub_space(&data, op.guard_headroom, member_count)
                .await?
                .saturating_sub(initial_journal_bytes);
            if observed > 64 * 1024 * u64::from(member_count) {
                return Err(super::hub_err(
                    "retention_headroom",
                    "The coordinator journal exceeded its cumulative space reserve.",
                ));
            }
            verify_participants(&tx, cleanup, &reserved, command).await?;
            let target = scope.target().ok_or_else(|| {
                err(
                    ErrorCode::InvalidParams,
                    "The reviewed native scope is not routable.",
                )
            })?;
            let apply = ThreadFamilyApplyParams {
                command: command(),
                scope: scope.clone(),
            };
            unresolved_scope = Some(scope.clone());
            let result = call(
                &tx,
                cleanup,
                &target,
                methods::names::THREAD_FAMILY_APPLY,
                to_value(&apply),
            )
            .await?;
            let report: ThreadFamilyApplyResult = serde_json::from_value(result)
                .map_err(|error| err(ErrorCode::OutcomeUnknown, error.to_string()))?;
            let expected: BTreeSet<_> = members
                .iter()
                .filter(|m| m.native_scope == scope)
                .map(|m| &m.address)
                .collect();
            let observed: BTreeSet<_> = report.members.iter().map(|m| &m.address).collect();
            if expected != observed || expected.len() != report.members.len() {
                return Err(err(
                    ErrorCode::OutcomeUnknown,
                    "The target did not account for every native scope member.",
                ));
            }
            let unresolved = report
                .members
                .iter()
                .any(|m| m.disposition == ThreadFamilyDisposition::Unresolved);
            if !unresolved {
                unresolved_scope = None;
            }
            let blocked = report.members.iter().any(|m| {
                !matches!(
                    m.disposition,
                    ThreadFamilyDisposition::Done | ThreadFamilyDisposition::Already | ThreadFamilyDisposition::Deleted
                )
            });
            status.store_growth_bytes = status.store_growth_bytes.max(report.store_growth_bytes);
            status.members.extend(report.members);
            // The participant's command and answer are durable already. The
            // incremental view does not rewrite the cumulative SQLite row.
            let _ = tx.send(CoreEvent::FamilyProgress(
                hird_protocol::attach::HubThreadFamilyUpdate {
                    cleanup_id: cleanup.clone(),
                    result: status.clone(),
                    members: Vec::new(),
                },
            ));
            if unresolved {
                return Err(err(
                    ErrorCode::OutcomeUnknown,
                    report
                        .stop_reason
                        .unwrap_or_else(|| "A native result remains unresolved.".into()),
                ));
            }
            let observed = check_hub_space(&data, op.guard_headroom, member_count)
                .await?
                .saturating_sub(initial_journal_bytes);
            if observed > 64 * 1024 * u64::from(member_count) {
                return Err(super::hub_err(
                    "retention_headroom",
                    "The coordinator journal exceeded its cumulative space reserve.",
                ));
            }
            if blocked || report.stop_reason.is_some() {
                return Err(super::hub_err(
                    "retention_stopped",
                    report.stop_reason.unwrap_or_else(|| {
                        "A member did not make the requested archive change.".into()
                    }),
                ));
            }
        }
        // Also re-read the other targets after the final effect. A request
        // could have arrived on a remote worker during that native call.
        if deleting {
            for target in &reserved {
                verify_delete_participants(&tx, cleanup, &reserved).await?;
                call(&tx, cleanup, target, methods::names::THREAD_FAMILY_COMMIT_DELETE, to_value(&command())).await?;
            }
        } else {
            verify_participants(&tx, cleanup, &reserved, command).await?;
        }
        Ok::<(), ErrorObject>(())
    }
    .await;
    let unknown = apply_outcome.as_ref().is_err_and(|error| error.code == ErrorCode::OutcomeUnknown)
        || deleting && apply_outcome.is_err() && status.members.iter().any(|member|
            matches!(member.disposition, ThreadFamilyDisposition::Deleted | ThreadFamilyDisposition::Partial));
    if let Err(error) = apply_outcome {
        status.stop_reason = Some(error.message.clone());
        let existing: BTreeSet<_> = status.members.iter().map(|m| m.address.clone()).collect();
        status.members.extend(
            members
                .into_iter()
                .filter(|m| !existing.contains(&m.address))
                .map(|member| ThreadFamilyMemberResult {
                    address: member.address.clone(),
                    was_archived: member.archived,
                    archived: None,
                    native_archived: None,
                    disposition: if unknown
                        && unresolved_scope.as_ref() == Some(&member.native_scope)
                    {
                        ThreadFamilyDisposition::Unresolved
                    } else {
                        ThreadFamilyDisposition::Blocked
                    },
                    reason: Some(error.message.clone()),
                }),
        );
        status.status = if unknown {
            ThreadFamilyStatus::NeedsReconciliation
        } else {
            ThreadFamilyStatus::Stopped
        };
    } else {
        status.status = ThreadFamilyStatus::Complete;
    }
    if !unknown {
        // Release every successful reservation, even if a later target refused.
        for target in reserved {
            if call(
                &tx,
                cleanup,
                &target,
                methods::names::HOUSEKEEPING_RELEASE,
                to_value(&command()),
            )
            .await
            .is_err()
            {
                status.status = ThreadFamilyStatus::NeedsReconciliation;
            }
        }
    }
    let release = status.status != ThreadFamilyStatus::NeedsReconciliation;
    let deleted = deleting && status.status == ThreadFamilyStatus::Complete;
    let durable = update(
        &tx,
        JournalUpdate::Status {
            cleanup: cleanup.clone(),
            status,
        },
    )
    .await
    .is_ok();
    let _ = tx.send(CoreEvent::FamilyFinished {
        cleanup: cleanup.clone(),
        release: durable && release,
        deleted,
    });
}

impl Forecast {
    fn new(
        client: ClientKey,
        reply: RpcId,
        selection: ThreadFamilyForecastParams,
        now: Instant,
    ) -> Self {
        Self {
            client,
            reply,
            expires: now + FORECAST_TIMEOUT,
            pending: [(selection.root.clone(), None)].into(),
            seen: [selection.root.clone()].into(),
            selection,
            members: BTreeMap::new(),
            branches: Vec::new(),
            blockers: Vec::new(),
            bulk: None,
        }
    }

    fn block(&mut self, address: Address, code: &str, detail: impl Into<String>) {
        self.blockers.push(ThreadFamilyBlocker {
            address,
            code: code.into(),
            detail: detail.into(),
        });
    }

    fn merge(
        &mut self,
        root: Address,
        parent: Option<&Address>,
        branch: ThreadFamilyForecastResult,
    ) {
        if let Err(detail) = verify_branch(&branch, &root, parent, &self.selection) {
            self.block(root, "family_changed", detail);
            return;
        }
        if self.members.len() + branch.members.len() > MAX_MEMBERS {
            self.block(
                root,
                "limit_exceeded",
                "This thread has too many workers for HIRD to check at once. Nothing was changed.",
            );
            return;
        }
        for member in &branch.members {
            if self.members.contains_key(&member.address) {
                self.block(
                    member.address.clone(),
                    "family_changed",
                    "A worker appears under two threads. Try again; nothing was changed.",
                );
            } else {
                self.members.insert(member.address.clone(), member.clone());
            }
        }
        self.blockers.extend(branch.blockers.iter().cloned());
        for edge in &branch.remote_branches {
            if self.seen.len() >= MAX_BRANCHES || !self.seen.insert(edge.worker.clone()) {
                self.block(
                    edge.worker.clone(),
                    "family_changed",
                    "This thread has repeated workers or too many to check at once. Nothing was changed.",
                );
            } else {
                self.pending
                    .push_back((edge.worker.clone(), Some(edge.parent.clone())));
            }
        }
        self.branches.push(branch);
    }

    fn finish(self, view_blockers: Vec<ThreadFamilyBlocker>, now: Instant) -> Review {
        let mut blockers = self.blockers;
        blockers.extend(view_blockers);
        let members: Vec<_> = self.members.into_values().collect();
        let digest = (blockers.is_empty()
            && !members.iter().any(|member| !member.blockers.is_empty()))
        .then(|| digest(&self.selection, &members));
        let windows_host_disk_unmeasured = self
            .branches
            .iter()
            .any(|branch| branch.windows_host_disk_unmeasured == Some(true))
            .then_some(true);
        Review {
            expires: now + REVIEW_TTL,
            branches: self.branches,
            view: HubThreadFamilyForecastResult {
                selection: self.selection,
                members,
                blockers,
                digest,
                windows_host_disk_unmeasured,
                legacy_write: None,
            },
            bulk: false,
        }
    }
}

fn digest(selection: &ThreadFamilyForecastParams, members: &[ThreadFamilyMember]) -> Sha256Hex {
    let canonical = serde_json::to_vec(&(
        selection,
        members
            .iter()
            .map(|m| {
                (
                    &m.address,
                    &m.parent,
                    &m.instance,
                    &m.store_key,
                    &m.native_id,
                    &m.incarnation,
                    &m.revision,
                    m.archived,
                    &m.native_scope,
                )
            })
            .collect::<Vec<_>>(),
    ))
    .expect("serializable family review");
    Sha256Hex::new(format!("{:x}", Sha256::digest(canonical)))
}

fn verify_branch(
    branch: &ThreadFamilyForecastResult,
    root: &Address,
    parent: Option<&Address>,
    selection: &ThreadFamilyForecastParams,
) -> Result<(), &'static str> {
    let target = root.target();
    if branch.root != *root || branch.action != selection.action || target.is_none() {
        return Err("A computer answered about a different thread or action. Try again; nothing was changed.");
    }
    let members: BTreeMap<_, _> = branch.members.iter().map(|m| (&m.address, m)).collect();
    if members.len() != branch.members.len()
        || branch.members.iter().any(|m| {
            m.address.target() != target
                || m.address.thread().is_none()
                || m.store_key.is_empty()
                || m.native_id.is_empty()
                || m.incarnation.is_empty()
                || !members.contains_key(&m.native_scope)
        })
    {
        return Err("A computer gave an inconsistent list of this thread's workers. Try again; nothing was changed.");
    }
    if let Some(member) = members.get(root) {
        if parent.is_some() && member.parent.as_ref() != parent {
            return Err("A worker's computer no longer reports it as part of this thread. Try again; nothing was changed.");
        }
        if member
            .parent
            .as_ref()
            .is_some_and(|ancestor| members.contains_key(ancestor))
        {
            return Err("A computer reported workers that loop back to this thread. Try again; nothing was changed.");
        }
    } else if branch.blockers.is_empty() {
        return Err("A computer did not report on the thread it was asked about. Try again; nothing was changed.");
    }
    let mut connected = BTreeSet::from([root]);
    for address in members.keys() {
        let mut path = BTreeSet::new();
        let mut current = *address;
        while !connected.contains(current) {
            if !path.insert(current) {
                return Err("A computer reported workers that loop back on each other. Try again; nothing was changed.");
            }
            current = members
                .get(current)
                .and_then(|member| member.parent.as_ref())
                .ok_or("HIRD could not tell which thread a worker belongs to. Try again; nothing was changed.")?;
        }
        connected.extend(path);
    }
    if branch.remote_branches.iter().any(|edge| {
        !members.contains_key(&edge.parent)
            || edge.worker.target().is_none()
            || edge.worker.target() == target
    }) {
        return Err("A computer reported an invalid worker on another computer. Try again; nothing was changed.");
    }
    Ok(())
}

impl Core {
    pub(super) fn start_family_forecast(
        &mut self,
        client: ClientKey,
        reply: &RpcId,
        selection: ThreadFamilyForecastParams,
    ) -> Option<Result<Value, ErrorObject>> {
        if let Err(error) = self.retention.verify_admission() {
            return Some(Err(error));
        }
        if !selection.action.is_known()
            || selection.root.target().is_none()
            || selection.root.thread().is_none()
        {
            return Some(Err(err(
                ErrorCode::InvalidParams,
                "a qualified root and a supported retention action are required",
            )));
        }
        if let Some(target) = selection.root.target()
            && let Some(thread) = selection.root.thread()
            && self
                .targets
                .get(&target)
                .and_then(|target| target.conn.as_ref())
                .is_some_and(|conn| conn.ready && conn.legacy_retention.is_some()
                    && !conn.session.features().is_some_and(|features| features.allows(
                        if selection.action == ThreadFamilyAction::Delete { &Capability::ThreadFamilyDelete }
                        else { &Capability::ThreadFamilyRetention },
                    )))
        {
            let check = if selection.action == ThreadFamilyAction::Delete {
                self.check_native_singleton_route(&target)
            } else { Ok(()) }.and_then(|()| self.check_legacy_retention(client, &target, &thread));
            let legacy_write = check.is_ok().then_some(true);
            let blockers = check
                .err()
                .into_iter()
                .map(|error| ThreadFamilyBlocker {
                    address: selection.root.clone(),
                    code: error.code.as_str().into(),
                    detail: error.message,
                })
                .collect();
            return Some(Ok(to_value(&HubThreadFamilyForecastResult {
                selection,
                members: vec![],
                blockers,
                digest: None,
                windows_host_disk_unmeasured: None,
                legacy_write,
            })));
        }
        if self.retention.forecasts.len() >= 16 {
            return Some(Err(err(
                ErrorCode::LimitExceeded,
                "too many family reviews are in progress",
            )));
        }
        self.retention.next += 1;
        let serial = self.retention.next;
        self.advance_family_forecast(
            serial,
            Forecast::new(client, reply.clone(), selection, Instant::now()),
        );
        None
    }

    pub(super) fn start_bulk_family_forecast(
        &mut self,
        client: ClientKey,
        reply: &RpcId,
        params: hird_protocol::attach::HubThreadFamilyBulkForecastParams,
    ) -> Option<Result<Value, ErrorObject>> {
        if let Err(error) = self.retention.verify_admission() {
            return Some(Err(error));
        }
        let action = params.action.unwrap_or(ThreadFamilyAction::Archive);
        let roots: BTreeSet<_> = params.roots.into_iter().collect();
        if !matches!(action, ThreadFamilyAction::Archive | ThreadFamilyAction::Delete)
            || roots.is_empty()
            || roots.len() > MAX_BRANCHES
            || roots
                .iter()
                .any(|root| root.target().is_none() || root.thread().is_none())
        {
            return Some(Err(err(
                ErrorCode::InvalidParams,
                "The selection must name existing thread addresses and a supported action.",
            )));
        }
        if self.retention.bulk.len() >= 4 {
            return Some(Err(err(
                ErrorCode::LimitExceeded,
                "too many bulk family reviews are in progress",
            )));
        }
        self.retention.next += 1;
        let id = self.retention.next;
        self.retention.bulk.insert(
            id,
            BulkForecast {
                client,
                reply: reply.clone(),
                queued: roots.into_iter().collect(),
                action,
                reviews: vec![],
            },
        );
        self.advance_bulk_family_forecast(id);
        None
    }

    fn advance_bulk_family_forecast(&mut self, id: u64) {
        let Some(bulk) = self.retention.bulk.get_mut(&id) else {
            return;
        };
        if !self.clients.contains_key(&bulk.client) {
            self.retention.bulk.remove(&id);
            return;
        }
        if let Some(root) = bulk.queued.pop_front() {
            let selection = ThreadFamilyForecastParams {
                root,
                action: bulk.action.clone(),
            };
            let mut forecast =
                Forecast::new(bulk.client, bulk.reply.clone(), selection, Instant::now());
            forecast.bulk = Some(id);
            self.retention.next += 1;
            self.advance_family_forecast(self.retention.next, forecast);
        } else if let Some(bulk) = self.retention.bulk.remove(&id) {
            let review = merge_bulk_reviews(bulk.reviews, Instant::now());
            self.remember_family_review(bulk.client, bulk.reply, review);
        }
    }

    fn advance_family_forecast(&mut self, serial: u64, mut forecast: Forecast) {
        while let Some((root, parent)) = forecast.pending.pop_front() {
            let Some(target) = root.target() else {
                continue;
            };
            let ready = self
                .targets
                .get(&target)
                .and_then(|t| t.conn.as_ref())
                .filter(|c| c.ready);
            let Some(conn) = ready else {
                forecast.block(
                    root.clone(),
                    "target_offline",
                    format!(
                        "{} cannot join this family operation.",
                        self.family_target_name(&target)
                    ),
                );
                continue;
            };
            if !conn
                .session
                .features()
                .is_some_and(|features| features.allows(&Capability::ThreadFamilyRetention)
                    && (forecast.selection.action != ThreadFamilyAction::Delete
                        || features.allows(&Capability::ThreadFamilyDelete)))
            {
                forecast.block(
                    root.clone(),
                    "capability_missing",
                    format!(
                        "{} cannot review a thread family.",
                        self.family_target_name(&target)
                    ),
                );
                continue;
            }
            let ask = ThreadFamilyForecastParams {
                root: root.clone(),
                action: forecast.selection.action.clone(),
            };
            if self.send::<methods::ThreadFamilyForecast>(
                &target,
                &ask,
                Pending::FamilyForecast {
                    serial,
                    root: root.clone(),
                    parent,
                },
            ) {
                self.retention.forecasts.insert(serial, forecast);
                self.flush(&target);
                return;
            }
            forecast.block(
                root,
                "target_offline",
                "A computer with workers of this thread is offline. Connect it, then try again.",
            );
        }
        let client = forecast.client;
        let reply = forecast.reply.clone();
        let bulk = forecast.bulk;
        let view_blockers = forecast
            .members
            .keys()
            .filter_map(|address| {
                let key = (address.target()?, address.thread()?);
                let detail = self.viewer_blocker(&key, client)?;
                Some(ThreadFamilyBlocker {
                    address: address.clone(),
                    code: "open_view".into(),
                    detail,
                })
            })
            .collect();
        let review = forecast.finish(view_blockers, Instant::now());
        if let Some(id) = bulk {
            if let Some(bulk) = self.retention.bulk.get_mut(&id) {
                bulk.reviews.push(review);
                self.advance_bulk_family_forecast(id);
            }
        } else {
            self.remember_family_review(client, reply, review);
        }
    }

    fn remember_family_review(&mut self, client: ClientKey, reply: RpcId, mut review: Review) {
        if hub_in_wsl() {
            review.view.windows_host_disk_unmeasured = Some(true);
        }
        if review.view.selection.action == ThreadFamilyAction::Delete && review.view.digest.is_some()
            && let Err(error) = self.delete_gateways()
        {
            review.view.blockers.push(ThreadFamilyBlocker {
                address: review.view.selection.root.clone(),
                code: "admission_unavailable".into(),
                detail: error.message,
            });
            review.view.digest = None;
        }
        let result = to_value(&review.view);
        if let Some(digest) = &review.view.digest {
            self.retention
                .reviews
                .retain(|(owner, _), _| *owner != client);
            self.retention
                .reviews
                .insert((client, digest.clone()), review);
        }
        self.reply(client, reply, Ok(result));
    }

    pub(super) fn family_forecast_answered(
        &mut self,
        serial: u64,
        root: Address,
        parent: Option<Address>,
        outcome: Result<Value, ErrorObject>,
    ) {
        let Some(mut forecast) = self.retention.forecasts.remove(&serial) else {
            return;
        };
        if !self.clients.contains_key(&forecast.client) {
            if let Some(id) = forecast.bulk {
                self.retention.bulk.remove(&id);
            }
            return;
        }
        match outcome {
            Ok(wire) => match serde_json::from_value::<ThreadFamilyForecastResult>(wire) {
                Ok(branch) => forecast.merge(root, parent.as_ref(), branch),
                Err(_) => forecast.block(
                    root,
                    "family_changed",
                    "A computer gave an invalid answer while HIRD checked this thread. Try again; nothing was changed.",
                ),
            },
            Err(error) => forecast.block(root, error.code.as_str(), error.message),
        }
        self.advance_family_forecast(serial, forecast);
    }

    pub(super) fn expire_family_forecasts(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .retention
            .forecasts
            .iter()
            .filter_map(|(serial, forecast)| (forecast.expires <= now).then_some(*serial))
            .collect();
        for serial in expired {
            if let Some(mut forecast) = self.retention.forecasts.remove(&serial) {
                if let Some(id) = forecast.bulk {
                    forecast.block(
                        forecast.selection.root.clone(),
                        "target_offline",
                        "A computer with workers of this thread did not answer in time. Try again when it is connected.",
                    );
                    let review = forecast.finish(vec![], now);
                    if let Some(bulk) = self.retention.bulk.get_mut(&id) {
                        bulk.reviews.push(review);
                    }
                    self.advance_bulk_family_forecast(id);
                } else {
                    self.reply(
                        forecast.client,
                        forecast.reply,
                        Err(err(
                            ErrorCode::TargetOffline,
                            "A computer with workers of this thread did not answer in time. Try again when it is connected.",
                        )),
                    );
                }
            }
        }
        self.retention.reviews.retain(|(client, _), review| {
            self.clients.contains_key(client) && review.expires > now
        });
    }

    fn family_target_name(&self, id: &hird_protocol::TargetId) -> String {
        self.targets
            .get(id)
            .map_or_else(|| id.to_string(), |target| target.def.name.to_string())
    }
}

fn merge_bulk_reviews(reviews: Vec<Review>, now: Instant) -> Review {
    let selection = reviews[0].view.selection.clone();
    let descendants: BTreeSet<_> = reviews
        .iter()
        .flat_map(|review| {
            review
                .view
                .members
                .iter()
                .filter(|m| m.address != review.view.selection.root)
                .map(|m| m.address.clone())
        })
        .collect();
    let mut members = BTreeMap::new();
    let mut branches = Vec::new();
    let mut blockers = Vec::new();
    for review in reviews {
        let root = &review.view.selection.root;
        if descendants.contains(root) {
            continue;
        }
        if selection.action == ThreadFamilyAction::Archive
            && review.view.members.iter().any(|m| &m.address == root && m.parent.is_some())
        {
            blockers.push(ThreadFamilyBlocker {
                address: root.clone(),
                code: "protected_worker".into(),
                detail: "Select the thread that started this worker instead; its workers follow it.".into(),
            });
            continue;
        }
        if review.view.digest.is_none() {
            for member in &review.view.members {
                blockers.extend(member.blockers.iter().map(|reason| ThreadFamilyBlocker {
                    address: reason.address.clone(),
                    code: reason.code.clone(),
                    detail: format!("Skipped {}. {}", member.title, reason.detail),
                }));
            }
            blockers.extend(review.view.blockers);
            continue;
        }
        if review
            .view
            .members
            .iter()
            .any(|m| members.contains_key(&m.address))
            || members.len() + review.view.members.len() > MAX_MEMBERS
        {
            blockers.push(ThreadFamilyBlocker {
                address: root.clone(),
                code: "family_changed".into(),
                detail:
                    "The selected threads share workers, or there are too many to check at once. Select fewer threads."
                        .into(),
            });
            continue;
        }
        for member in review.view.members {
            members.insert(member.address.clone(), member);
        }
        branches.extend(review.branches);
    }
    let members: Vec<_> = members.into_values().collect();
    let digest = (!members.is_empty()).then(|| digest(&selection, &members));
    let windows_host_disk_unmeasured = branches
        .iter()
        .any(|branch| branch.windows_host_disk_unmeasured == Some(true))
        .then_some(true);
    Review {
        expires: now + REVIEW_TTL,
        branches,
        bulk: true,
        view: HubThreadFamilyForecastResult {
            selection,
            members,
            blockers,
            digest,
            windows_host_disk_unmeasured,
            legacy_write: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{InstanceId, ThreadFamilyAction, ThreadFamilyEdge};

    #[test]
    fn the_wsl_guard_measures_guest_mounts_only_and_reserves_more() {
        let mounts = "1 0 8:1 / / rw - ext4 /dev/sda rw\n\
                      2 1 0:2 / /mnt/c rw - 9p C:\\ rw\n\
                      3 1 8:2 / /srv/guest\\040data rw - ext4 /dev/sdb rw";
        let guest = Path::new("/srv/guest data/archive");
        assert_eq!(guest_measurement_path(guest, mounts), Some(guest));
        assert_eq!(
            guest_measurement_path(Path::new("/mnt/c/archive"), mounts),
            Some(Path::new("/"))
        );
        assert_eq!(
            guest_measurement_path(Path::new("/mnt/c/archive"), ""),
            None
        );
        let foreign = format!("{mounts}\n4 1 0:4 / /unverified rw - 9p virtio rw");
        assert_eq!(
            guest_measurement_path(Path::new("/unverified/store"), &foreign),
            None
        );
        assert_eq!(reserve_floor(4 * 1024_u64.pow(3), true), 1024_u64.pow(3));
        assert_eq!(
            reserve_floor(100 * 1024_u64.pow(3), true),
            4 * 1024_u64.pow(3)
        );
        assert_eq!(
            reserve_floor(100 * 1024_u64.pow(3), false),
            2 * 1024_u64.pow(3)
        );
        assert_eq!(
            reserve_floor(1024 * 1024_u64.pow(3), true),
            8 * 1024_u64.pow(3)
        );
    }

    fn member(raw: &str, parent: Option<&str>) -> ThreadFamilyMember {
        let address = Address(raw.into());
        ThreadFamilyMember {
            title: raw.into(),
            instance: InstanceId::new("fixture-instance"),
            store_key: "fixture-store".into(),
            native_id: raw.into(),
            incarnation: "fixture-incarnation".into(),
            revision: Sha256Hex::new("fixture-revision"),
            archived: false,
            native_scope: address.clone(),
            address,
            parent: parent.map(|value| Address(value.into())),
            blockers: vec![],
        }
    }

    fn branch(root: &str, parent: Option<&str>) -> ThreadFamilyForecastResult {
        ThreadFamilyForecastResult {
            root: Address(root.into()),
            action: ThreadFamilyAction::Archive,
            members: vec![member(root, parent)],
            remote_branches: vec![],
            blockers: vec![],
            windows_host_disk_unmeasured: None,
        }
    }

    fn forecast(now: Instant) -> Forecast {
        Forecast::new(
            1,
            RpcId::Number(4),
            ThreadFamilyForecastParams {
                root: Address("a/root".into()),
                action: ThreadFamilyAction::Archive,
            },
            now,
        )
    }

    #[test]
    fn a_cross_target_worker_must_confirm_the_authoritative_parent() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.remote_branches.push(ThreadFamilyEdge {
            parent: Address("a/root".into()),
            worker: Address("b/child".into()),
        });
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(
            address.clone(),
            parent.as_ref(),
            branch("b/child", Some("a/other")),
        );
        let blocked = plan.finish(vec![], now);
        assert!(blocked.view.digest.is_none());
        assert_eq!(blocked.view.blockers[0].address, address);
        assert_eq!(blocked.view.blockers[0].code, "family_changed");
    }

    #[test]
    fn the_review_includes_remote_members_and_binds_their_archive_state() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.remote_branches.push(ThreadFamilyEdge {
            parent: Address("a/root".into()),
            worker: Address("b/child".into()),
        });
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), branch("b/child", Some("a/root")));
        let review = plan.finish(vec![], now);
        let mut members = review.view.members;
        assert_eq!(
            members
                .iter()
                .map(|m| m.address.as_str())
                .collect::<Vec<_>>(),
            ["a/root", "b/child"]
        );
        let unchanged = digest(&review.view.selection, &members);
        assert_eq!(review.view.digest, Some(unchanged.clone()));
        members[1].archived = true;
        assert_ne!(digest(&review.view.selection, &members), unchanged);
    }

    #[test]
    fn an_incomplete_branch_cannot_authorize_archive() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.members.push(member("a/child", Some("a/missing")));
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        assert!(plan.finish(vec![], now).view.digest.is_none());
    }
}

#[cfg(test)]
mod disconnected_view_tests {
    use super::*;

    #[test]
    fn disconnect_countdown_ends_at_one_hour() {
        let key = (hird_protocol::TargetId::new("pc"), hird_protocol::ThreadId::new("root"));
        let mut retention = Retention::default();
        let disconnected_at = 100_000;
        retention.remember_disconnected_view(StoredViewer {
            connection: "connection".into(), target: key.0.clone(), thread: key.1.clone(),
            owner: Some("window".into()), remote: true, disconnected_at_ms: Some(disconnected_at),
        });
        assert_eq!(retention.disconnected_view(&key, disconnected_at + 12 * 60_000).as_deref(),
            Some("Open on another device · disconnected 12 min ago · stops blocking in 48 min"));
        assert!(retention.disconnected_view(&key, disconnected_at + DISCONNECTED_VIEW_MS - 1).is_some());
        assert!(retention.disconnected_view(&key, disconnected_at + DISCONNECTED_VIEW_MS).is_none());
        retention.prune_expired_views(disconnected_at + DISCONNECTED_VIEW_MS);
        assert!(retention.disconnected_viewers.is_empty());
    }
}
