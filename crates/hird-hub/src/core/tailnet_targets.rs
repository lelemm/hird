//! `hub/tailnet/*` (docs/02-architecture.md#tailnet, docs/decisions/tailnet-transport.md): the
//! core's side of **Use Tailscale**, **Add machine…** and the Remove of a tailnet target.
//!
//! ```text
//! switch   the SSH host is not another user's Tailscale machine (by node) ─► tailnet/enroll on the
//!          live SSH connection ─ listening? ─ no ─► answered, nothing changed
//!          └ yes ─► the machine is of the hub's own Tailscale login? ─ no ─► undone, nothing changed
//!          ─► transport := tailnet (same id) ─► SSH connection closed ─► connect over Tailscale and
//!          wait for it (a minute) ─► sshKey/remove of HIRD's key over that connection
//!          (a `hirdd` without `sshKeyRemove`: Revoke in a short SSH session before connecting)
//! add      hub/ssh/reach (window) ─► confirmed key trusted ─► one short SSH session (ssh/add.rs)
//!          ─► hub/targets/add with the tailnet transport ─► connect
//! remove   tailnet/release on the live connection (if any) ─► forget the target (view state kept)
//! ```
//!
//! Every operation carries the window's operation id. An answer that cannot be known (the
//! connection dropped) is said to be unknown and is never sent again (invariant 10). Each step
//! is announced with `hub/tailnet/progress` and recorded on disk ([`super::tailnet_log`]), so an
//! operation the hub's stop cut short is shown as interrupted on the next start.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use hird_protocol::attach::{
    self as attach, ConnectionStatus, HubTailnetAddParams, HubTailnetAddResult, HubTailnetDismissParams, HubTailnetKey, HubTailnetMachinesResult, HubTailnetProgress,
    HubTailnetRemoveParams, HubTailnetRemoveResult, HubTailnetSwitchParams, HubTailnetSwitchResult, TailnetTransport, TargetResult,
    TargetTransport, TargetsAddParams, TargetsRemoveParams,
};
use hird_protocol::methods::{SshKeyRemove, TailnetEnroll, TailnetRelease};
use hird_protocol::rpc::{ErrorCode, ErrorObject, RpcId};
use hird_protocol::{Capability, OpId, SshKeyRemoveParams, TailnetEnrollHub, TailnetEnrollParams, TailnetEnrollResult, TailnetHub, TailnetReleaseParams, TargetId, TargetName};
use hird_transport::tailnet::TailnetSecret;
use zeroize::Zeroizing;

use super::{ClientKey, Core, CoreEvent, Pending, err, hub_err, parse, state, to_value};
use crate::protocol::{SshConnParams, SshRecordKind, codes};
use crate::ssh::setup::{Credential, Fail};
use crate::ssh::{Ident, SshDefaults};
use crate::tailnet::{OwnNodes, TailnetPeer};
use super::tailnet_log::{OpKind, OpLog};

/// How long a switch waits for the target to answer over Tailscale before it answers without
/// removing HIRD's SSH key.
const VERIFY: Duration = Duration::from_secs(60);

/// A request to a target, waiting for its answer.
#[derive(Debug)]
pub(crate) enum Ask {
    /// `tailnet/enroll` of a switch.
    Enroll(OpId),
    /// `tailnet/release` of a remove.
    Release(OpId),
    /// `tailnet/release` undoing the enrolment of a switch the hub refused afterwards (the
    /// machine is already another user's Tailscale target, or of another login). Its answer
    /// changes nothing.
    Undo,
    /// `sshKey/remove` of a switch, over the new Tailscale connection.
    KeyRemove(OpId),
    /// `tailnet/probe` of a plan (`hub/tailnet/plan`).
    Probe(u64),
    /// `tailnet/probe` of a move (`hub/tailnet/migrate`): one check round.
    MigrateProbe(u64),
    /// `sshKey/remove` of a later Revoke (`hub/ssh/revoke`) of a switched server's key, over its
    /// tailnet target's connection.
    Revoke { client: ClientKey, id: RpcId, ident: Ident },
}

/// What a task tells the core.
#[derive(Debug)]
pub(crate) enum Event {
    /// `hub/tailnet/machines`: what Tailscale said.
    Machines { client: ClientKey, id: RpcId, hub: Result<TailnetHub, String>, machines: Result<Vec<TailnetPeer>, String> },
    /// The hub's own node, for an operation.
    Hub { op: OpId, hub: Result<TailnetHub, String> },
    /// A step began (from a task).
    Progress { op: OpId, step: &'static str, text: String },
    /// The Revoke of a switch ended.
    Revoked { op: OpId, ident: Ident, outcome: Result<bool, Fail> },
    /// The hub's own node and its login's machines, for a switch.
    SwitchHub { op: OpId, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String> },
    /// The login's machines again, once the machine enrolled.
    SwitchCheck { op: OpId, target: TargetId, enrolled: TailnetEnrollResult, own: Result<OwnNodes, String> },
    /// The wait for a switched target to answer over Tailscale is over.
    VerifyTimeout { op: OpId },
    /// The add session ended.
    Added { op: OpId, outcome: Result<TailnetEnrollResult, Fail> },
    /// The hub's own node and its login's machines, for a plan.
    PlanTailnet { plan: u64, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String> },
    /// A plan's wait for its targets is over.
    PlanTimeout { plan: u64 },
    /// The hub's own node and its login's machines, for a check round of a move.
    MigrateTailnet { round: u64, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String> },
    /// A move's check round waited long enough.
    MigrateTimeout { round: u64 },
}

#[derive(Debug)]
enum Kind {
    /// `secret`: generated when `tailnet/enroll` is sent, kept only once the switch happens.
    /// `key`: what happened to HIRD's key, once known; `after`: HIRD's key, to remove over the
    /// Tailscale connection once it answers; `waiting`: switched, waiting for it to answer.
    Switch {
        needs: Vec<hird_protocol::TailnetNeed>,
        line: Option<String>,
        secret: Option<TailnetSecret>,
        hub: Option<String>,
        key: Option<HubTailnetKey>,
        after: Option<AfterKey>,
        waiting: bool,
        /// Keep HIRD's key (the move's *Remove HIRD's SSH key* unticked).
        keep_key: bool,
    },
    /// **Back to SSH**.
    Revert,
    /// `secret`: generated for the add session, kept only once the target is added.
    Add { name: TargetName, host: String, secret: TailnetSecret },
    Remove,
}

/// HIRD's key on a switched server, removed over the Tailscale connection once it answers.
#[derive(Debug)]
struct AfterKey {
    ident: Ident,
    line: String,
    comment: String,
}

impl Kind {
    fn switch() -> Self {
        Self::Switch { needs: Vec::new(), line: None, secret: None, hub: None, key: None, after: None, waiting: false, keep_key: false }
    }

    fn log_kind(&self) -> OpKind {
        match self {
            Self::Switch { .. } => OpKind::Switch,
            Self::Add { .. } => OpKind::Add,
            Self::Remove => OpKind::Remove,
            Self::Revert => OpKind::Revert,
        }
    }
}

/// Why a second user's target of a machine cannot use Tailscale (tailnet-hub-secret: one host
/// tailnet target per machine).
fn one_user_per_machine(machine: &str, other: &str) -> String {
    format!("{machine} is already a Tailscale target as {other}; one user per machine over Tailscale")
}

/// A fresh secret for one target (docs/decisions/tailnet-hub-secret.md), from the OS CSPRNG.
fn new_secret() -> Result<TailnetSecret, ErrorObject> {
    TailnetSecret::generate().map_err(|e| unavailable(format!("the hub could not make the machine's secret: {e}")))
}

/// The hub as `tailnet/enroll` sends it: with the target's secret.
pub(crate) fn enroll_hub(hub: TailnetHub, secret: &TailnetSecret) -> TailnetEnrollHub {
    TailnetEnrollHub { node: hub.node, name: hub.name, secret: secret.to_hex() }
}

/// One operation under way.
#[derive(Debug)]
struct Op {
    /// The window's request it answers; `None`: a step of the move, which takes the outcome.
    reply: Option<(ClientKey, RpcId)>,
    target: Option<TargetId>,
    kind: Kind,
}

/// The core's tailnet-target operations, and their record on disk.
#[derive(Debug, Default)]
pub(crate) struct TailnetOps {
    ops: HashMap<OpId, Op>,
    log: OpLog,
    /// Targets switching route: new state-changing requests to them wait here for the new
    /// connection (or the end of the wait), instead of failing as *not connected*.
    holds: HashMap<TargetId, Held>,
}

/// Requests held for a target while it switches route.
#[derive(Debug)]
struct Held {
    until: std::time::Instant,
    requests: Vec<(ClientKey, RpcId, attach::RoutedRequest)>,
}

impl TailnetOps {
    /// The operations of the hub whose data directory is `data_dir`: none running, and those its
    /// last stop cut short shown as interrupted.
    pub(crate) fn load(data_dir: &std::path::Path) -> Self {
        Self { ops: HashMap::new(), log: OpLog::load(data_dir), holds: HashMap::new() }
    }
}

fn unavailable(message: impl Into<String>) -> ErrorObject {
    hub_err(codes::TAILNET_UNAVAILABLE, message)
}

fn not_enrolled(message: impl Into<String>) -> ErrorObject {
    hub_err(codes::TAILNET_NOT_ENROLLED, message)
}

/// The needs, as one sentence for an error.
fn needs_text(needs: &[hird_protocol::TailnetNeed]) -> String {
    needs.iter().map(|n| n.message.trim().trim_end_matches('.').to_owned()).filter(|m| !m.is_empty()).collect::<Vec<_>>().join("; ")
}

impl Core {
    /// A `hub/tailnet/*` request. `None`: answered later.
    pub(super) fn tailnet_request(&mut self, client: ClientKey, id: &RpcId, method: &str, params: Value) -> Option<Result<Value, ErrorObject>> {
        let outcome = match method {
            attach::names::TAILNET_MACHINES => {
                self.tailnet_machines(client, id);
                Ok(None)
            }
            attach::names::TAILNET_SWITCH => parse::<HubTailnetSwitchParams>(params).and_then(|p| self.tailnet_switch(client, id, &p)),
            attach::names::TAILNET_ADD => parse::<HubTailnetAddParams>(params).and_then(|p| self.tailnet_add(client, id, p)),
            attach::names::TAILNET_REMOVE => parse::<HubTailnetRemoveParams>(params).and_then(|p| self.tailnet_remove(client, id, &p)),
            attach::names::TAILNET_PLAN => parse::<attach::HubTailnetPlanParams>(params).map(|p| {
                self.tailnet_plan(client, id, p);
                None
            }),
            attach::names::TAILNET_DISMISS => parse::<HubTailnetDismissParams>(params).map(|p| {
                self.tailnet_ops.log.dismiss(&p.op_id);
                Some(serde_json::json!({}))
            }),
            attach::names::TAILNET_REVERT => parse::<attach::HubTailnetRevertParams>(params).and_then(|p| self.tailnet_revert(client, id, &p)),
            attach::names::TAILNET_FORGET_SSH => parse::<attach::HubTailnetForgetSshParams>(params).and_then(|p| self.tailnet_forget_ssh(&p.id)).map(Some),
            attach::names::TAILNET_MIGRATE
            | attach::names::TAILNET_MIGRATE_CONTINUE
            | attach::names::TAILNET_MIGRATE_STOP
            | attach::names::TAILNET_MIGRATION_GET
            | attach::names::TAILNET_MIGRATION_CLOSE => self.migration_request(method, params).map(Some),
            _ => Err(err(ErrorCode::MethodNotFound, format!("unknown hub method {method}"))),
        };
        match outcome {
            Ok(Some(v)) => Some(Ok(v)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }

    fn tailnet_progress(&mut self, op: &OpId, step: &str, text: impl Into<String>) {
        self.tailnet_ops.log.step(op, step);
        let text = text.into();
        if self.tailnet_ops.ops.get(op).is_some_and(|o| o.reply.is_none()) {
            self.migration_progress(op, step, &text);
        }
        let progress = HubTailnetProgress { op_id: op.clone(), step: step.to_owned(), text };
        self.notify_all(attach::names::TAILNET_PROGRESS, to_value(&progress));
    }

    /// Takes an operation id for a new operation.
    fn tailnet_begin(&mut self, op: &OpId, client: ClientKey, id: &RpcId, target: Option<TargetId>, kind: Kind, name: &str) -> Result<(), ErrorObject> {
        self.tailnet_begin_for(op, Some((client, id.clone())), target, kind, name)
    }

    /// Takes an operation id; `reply: None` for a step of the move, which records itself in
    /// `migration.json` rather than `ops.json`.
    fn tailnet_begin_for(&mut self, op: &OpId, reply: Option<(ClientKey, RpcId)>, target: Option<TargetId>, kind: Kind, name: &str) -> Result<(), ErrorObject> {
        if !crate::transfer::op_id_ok(op.as_str()) {
            return Err(err(ErrorCode::InvalidParams, "invalid operation id"));
        }
        if self.tailnet_ops.ops.contains_key(op) {
            return Err(err(ErrorCode::InvalidParams, "this operation is already under way"));
        }
        if let Some(t) = &target
            && self.tailnet_ops.ops.values().any(|o| o.target.as_ref() == Some(t))
        {
            return Err(unavailable("another Tailscale step is under way for this target"));
        }
        if reply.is_some() {
            self.tailnet_ops.log.begin(op, kind.log_kind(), target.as_ref(), name);
        }
        self.tailnet_ops.ops.insert(op.clone(), Op { reply, target, kind });
        Ok(())
    }

    fn tailnet_finish(&mut self, op: &OpId, outcome: Result<Value, ErrorObject>) {
        if let Some(o) = self.tailnet_ops.ops.remove(op) {
            match o.reply {
                Some((client, id)) => {
                    self.tailnet_ops.log.end(op);
                    self.reply(client, id, outcome);
                }
                None => self.migration_step_done(op, o.target.as_ref(), outcome),
            }
        }
    }

    /// Asks Tailscale for this hub's own node on a task; [`Event::Hub`] carries it back.
    fn tailnet_hub(&self, op: &OpId) {
        let ask = self.cfg.tailnet.hub_node();
        let tx = self.tx.clone();
        let op = op.clone();
        tokio::spawn(async move {
            let hub = ask.await;
            let _ = tx.send(CoreEvent::Tailnet(Event::Hub { op, hub }));
        });
    }

    // ── machines ────────────────────────────────────────────────────────────────────────

    fn tailnet_machines(&self, client: ClientKey, id: &RpcId) {
        let (hub, machines) = (self.cfg.tailnet.hub_node(), self.cfg.tailnet.machines());
        let tx = self.tx.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let (hub, machines) = (hub.await, machines.await);
            let _ = tx.send(CoreEvent::Tailnet(Event::Machines { client, id, hub, machines }));
        });
    }

    // ── switch ──────────────────────────────────────────────────────────────────────────

    fn tailnet_switch(&mut self, client: ClientKey, id: &RpcId, p: &HubTailnetSwitchParams) -> Result<Option<Value>, ErrorObject> {
        self.tailnet_switch_start(Some((client, id.clone())), &p.op_id, &p.id, false).map(|()| None)
    }

    /// Starts the switch of the SSH target `target` (Use Tailscale, or a step of the move).
    /// `keep_key`: HIRD's SSH key stays on the server.
    pub(super) fn tailnet_switch_start(&mut self, reply: Option<(ClientKey, RpcId)>, op: &OpId, target: &TargetId, keep_key: bool) -> Result<(), ErrorObject> {
        let p = HubTailnetSwitchParams { op_id: op.clone(), id: target.clone() };
        let t = self.targets.get(&p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        let TargetTransport::Ssh(s) = &t.def.transport else {
            return Err(unavailable("Use Tailscale is for a target reached over SSH"));
        };
        if s.via.is_some() {
            return Err(unavailable("this target is reached through another machine; add that machine over Tailscale instead"));
        }
        let ready = t.conn.as_ref().is_some_and(|c| c.ready);
        if !ready {
            return Err(unavailable(format!("{} is not connected: Use Tailscale runs over its live connection", t.def.name.as_str())));
        }
        let allows = t.conn.as_ref().and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll));
        if !allows {
            return Err(unavailable(format!("the HIRD on {} cannot serve over Tailscale yet: update it first", t.def.name.as_str())));
        }
        // One user per machine over Tailscale: a machine that already has a host tailnet target
        // (known here by its name; after enrolment, by its node) is refused before enrolling.
        let wanted = s.host.trim().trim_end_matches('.').to_ascii_lowercase();
        let taken = self.settings.targets.iter().find_map(|o| match &o.transport {
            TargetTransport::Tailnet(n) if !n.behind_node() && n.host.trim().trim_end_matches('.').eq_ignore_ascii_case(&wanted) => Some((n.host.clone(), o.name.as_str().to_owned())),
            _ => None,
        });
        if let Some((machine, other)) = taken {
            return Err(unavailable(one_user_per_machine(&machine, &other)));
        }
        let name = t.def.name.as_str().to_owned();
        let mut kind = Kind::switch();
        if let Kind::Switch { keep_key: k, .. } = &mut kind {
            *k = keep_key;
        }
        self.tailnet_begin_for(&p.op_id, reply, Some(p.id.clone()), kind, &name)?;
        let (hub, own) = (self.cfg.tailnet.hub_node(), self.cfg.tailnet.own_nodes());
        let tx = self.tx.clone();
        let op = p.op_id.clone();
        tokio::spawn(async move {
            let (hub, own) = (hub.await, own.await);
            let _ = tx.send(CoreEvent::Tailnet(Event::SwitchHub { op, hub, own }));
        });
        Ok(())
    }

    /// The hub knows its node and its login's machines: refuse a machine that already has
    /// another user's Tailscale target (by node, when the SSH host names a machine of the
    /// login), else send `tailnet/enroll` with a fresh secret.
    #[allow(clippy::needless_pass_by_value, reason = "the event's values are handed over")]
    fn tailnet_on_switch_hub(&mut self, op: OpId, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String>) {
        let Some(target) = self.tailnet_ops.ops.get(&op).and_then(|o| o.target.clone()) else { return };
        let hub = match hub {
            Ok(hub) => hub,
            Err(e) => return self.tailnet_finish(&op, Err(unavailable(format!("this hub's own machine is not known to Tailscale: {e}")))),
        };
        let Some((name, host)) = self.targets.get(&target).map(|t| {
            let host = match &t.def.transport {
                TargetTransport::Ssh(s) => s.host.clone(),
                _ => String::new(),
            };
            (t.def.name.as_str().to_owned(), host)
        }) else {
            return self.tailnet_finish(&op, Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")));
        };
        if let Ok(own) = &own
            && let Some(machine) = own.named_by(&host)
            && let Some(other) = self.tailnet_host_target(&machine.node, Some(&target))
        {
            let label = machine.dns_name.clone().unwrap_or_else(|| machine.name.clone());
            return self.tailnet_finish(&op, Err(unavailable(one_user_per_machine(&label, &other))));
        }
        let secret = match new_secret() {
            Ok(secret) => secret,
            Err(e) => return self.tailnet_finish(&op, Err(e)),
        };
        let hub = enroll_hub(hub, &secret);
        if let Some(Op { kind: Kind::Switch { secret: kept, hub: node, .. }, .. }) = self.tailnet_ops.ops.get_mut(&op) {
            *kept = Some(secret);
            *node = Some(hub.node.clone());
        }
        self.tailnet_progress(&op, "enroll", format!("Asking {name} to serve this hub over Tailscale…"));
        let params = TailnetEnrollParams { op_id: op.clone(), hub };
        let sent = self.send::<TailnetEnroll>(&target, &params, Pending::Tailnet(Ask::Enroll(op.clone())));
        self.flush(&target);
        if !sent {
            self.tailnet_finish(&op, Err(unavailable(format!("{name} is not connected any more; nothing was changed"))));
        }
    }

    /// The machine enrolled and listens: it must be a machine of the hub's own Tailscale login
    /// (the listener admits only that login, so another one could never be reached), and not
    /// already another user's Tailscale target. Otherwise the enrolment is undone over the same
    /// connection and nothing is switched.
    #[allow(clippy::needless_pass_by_value, reason = "the event's values are handed over")]
    fn tailnet_on_switch_check(&mut self, op: OpId, target: TargetId, r: TailnetEnrollResult, own: Result<OwnNodes, String>) {
        let hub = match self.tailnet_ops.ops.get(&op) {
            Some(Op { kind: Kind::Switch { hub, .. }, .. }) => hub.clone(),
            _ => return,
        };
        let machine = if r.host.trim().is_empty() { r.node.clone() } else { r.host.trim().trim_end_matches('.').to_owned() };
        let refused = match &own {
            Err(e) => Some(format!("HIRD could not check that {machine} is signed in to this hub's Tailscale login ({e}). Nothing was switched.")),
            Ok(own) if own.get(&r.node).is_none() => Some(format!(
                "{machine} is not signed in to Tailscale as {login}, this hub's login, so this hub could not reach it there. Sign it in to Tailscale as {login}, or keep it on SSH. Nothing was switched.",
                login = own.login
            )),
            Ok(_) => self.tailnet_host_target(&r.node, Some(&target)).map(|other| format!("{}. Nothing was switched.", one_user_per_machine(&machine, &other))),
        };
        match refused {
            None => self.tailnet_switch_now(&op, &target, r),
            Some(why) => {
                // Undo the machine's enrolment over the live connection that made it, so its
                // listener does not keep serving this hub.
                if let Some(node) = hub {
                    let params = TailnetReleaseParams { op_id: OpId::new(format!("{}-undo", op.as_str())), node };
                    let _ = self.send::<TailnetRelease>(&target, &params, Pending::Tailnet(Ask::Undo));
                    self.flush(&target);
                }
                self.tailnet_finish(&op, Err(unavailable(why)));
            }
        }
    }

    /// The hub knows its node: send `tailnet/release` (remove).
    #[allow(clippy::needless_pass_by_value, reason = "the event's value is handed over")]
    fn tailnet_on_hub(&mut self, op: OpId, hub: Result<TailnetHub, String>) {
        let Some(o) = self.tailnet_ops.ops.get(&op) else { return };
        let Some(target) = o.target.clone() else { return };
        let name = self.targets.get(&target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        match (&o.kind, hub) {
            (Kind::Remove, Err(e)) => {
                let note = format!("Tailscale did not say which machine this hub is ({e}), so {name} was not told: it still lists this hub.");
                self.tailnet_forget(&op, &target, None, Some(note));
            }
            (Kind::Remove, Ok(hub)) => {
                self.tailnet_progress(&op, "release", format!("Telling {name} to stop serving this hub…"));
                let params = TailnetReleaseParams { op_id: op.clone(), node: hub.node };
                let sent = self.send::<TailnetRelease>(&target, &params, Pending::Tailnet(Ask::Release(op.clone())));
                self.flush(&target);
                if !sent {
                    let note = format!("{name} was not connected, so it was not told: it still lists this hub.");
                    self.tailnet_forget(&op, &target, None, Some(note));
                }
            }
            (Kind::Revert, Err(e)) => {
                let note = format!("Tailscale did not say which machine this hub is ({e}), so {name} was not told: it still lists this hub.");
                self.tailnet_revert_back(&op, &target, None, Some(note));
            }
            (Kind::Revert, Ok(hub)) => {
                self.tailnet_progress(&op, "release", format!("Telling {name} to stop serving this hub…"));
                let params = TailnetReleaseParams { op_id: op.clone(), node: hub.node };
                let sent = self.send::<TailnetRelease>(&target, &params, Pending::Tailnet(Ask::Release(op.clone())));
                self.flush(&target);
                if !sent {
                    let note = format!("{name} was not connected, so it was not told: it still lists this hub.");
                    self.tailnet_revert_back(&op, &target, None, Some(note));
                }
            }
            (Kind::Add { .. } | Kind::Switch { .. }, _) => {}
        }
    }

    /// A target answered `tailnet/enroll` or `tailnet/release` (or its connection dropped:
    /// `outcome` is `OutcomeUnknown`).
    pub(super) fn tailnet_response(&mut self, target: &TargetId, ask: Ask, outcome: Result<Value, ErrorObject>) {
        match ask {
            Ask::Enroll(op) => {
                let result = outcome.and_then(|wire| self.decode_typed::<TailnetEnroll>(target, wire));
                match result {
                    Err(e) if e.code == ErrorCode::OutcomeUnknown => self.tailnet_finish(&op, Err(e)),
                    Err(e) => self.tailnet_finish(&op, Err(not_enrolled(format!("the machine could not be set up for Tailscale: {}", e.message)))),
                    Ok(r) if !r.listening => {
                        // Nothing changes: the target stays on SSH.
                        let entry = self.targets.get(target).map(super::Target::entry);
                        let outcome = entry.map(|target| to_value(&HubTailnetSwitchResult { switched: false, target, needs: r.needs, key: None, connected: None })).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"));
                        self.tailnet_finish(&op, outcome);
                    }
                    Ok(r) => {
                        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
                        self.tailnet_progress(&op, "check", format!("Checking that {name} is on this hub's Tailscale login…"));
                        let own = self.cfg.tailnet.own_nodes();
                        let tx = self.tx.clone();
                        let target = target.clone();
                        tokio::spawn(async move {
                            let own = own.await;
                            let _ = tx.send(CoreEvent::Tailnet(Event::SwitchCheck { op, target, enrolled: r, own }));
                        });
                    }
                }
            }
            Ask::Undo => {}
            Ask::Probe(plan) => self.tailnet_plan_probed(target, plan, outcome),
            Ask::MigrateProbe(round) => self.migration_probed(target, round, outcome),
            Ask::KeyRemove(op) => self.tailnet_on_key_removed(target, &op, outcome),
            Ask::Revoke { client, id, ident } => {
                let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
                let reply = match outcome.and_then(|wire| self.decode_typed::<SshKeyRemove>(target, wire)) {
                    Ok(r) => {
                        if let Some(d) = self.cfg.ssh.clone() {
                            crate::ssh::setup::forget_key(&d, &ident);
                        }
                        self.on_ssh(super::ssh::SshEvent::Record { ident, record: super::ssh::record(SshRecordKind::Revoked, None) });
                        Ok(to_value(&crate::protocol::SshRevokeResult { removed: r.removed }))
                    }
                    Err(e) if e.code == ErrorCode::OutcomeUnknown => Err(hub_err(
                        codes::SSH_UNREACHABLE,
                        format!("The connection to {name} dropped before it answered, so HIRD's key may or may not be gone. Try again once {name} is connected."),
                    )),
                    Err(e) => Err(hub_err(codes::SSH_FAILED, format!("{name} could not remove HIRD's key: {}", e.message))),
                };
                self.reply(client, id, reply);
            }
            Ask::Release(op) => {
                let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
                let (released, note) = match outcome.and_then(|wire| self.decode_typed::<TailnetRelease>(target, wire)) {
                    Ok(r) => (Some(r), None),
                    Err(e) if e.code == ErrorCode::OutcomeUnknown => (None, Some(format!("The connection to {name} dropped before it answered: it may still list this hub."))),
                    Err(e) => (None, Some(format!("{name} could not stop serving this hub ({}): it still lists this hub.", e.message))),
                };
                if matches!(self.tailnet_ops.ops.get(&op), Some(Op { kind: Kind::Revert, .. })) {
                    self.tailnet_revert_back(&op, target, released, note);
                } else {
                    self.tailnet_forget(&op, target, released, note);
                }
            }
        }
    }

    /// The machine listens over Tailscale: keep its secret, then switch the target's route.
    fn tailnet_switch_now(&mut self, op: &OpId, target: &TargetId, r: TailnetEnrollResult) {
        let Some(TargetTransport::Ssh(ssh)) = self.settings.targets.iter().find(|t| t.id == *target).map(|t| t.transport.clone()) else {
            return self.tailnet_finish(op, Err(unavailable("the target's route changed meanwhile; nothing was switched")));
        };
        let host = if r.host.trim().is_empty() { ssh.host.clone() } else { r.host.trim().trim_end_matches('.').to_owned() };
        // The secret the machine now holds, kept under the machine's node before the switch: the
        // new connector proves it from its first attempt.
        let secret = match self.tailnet_ops.ops.get_mut(op) {
            Some(Op { kind: Kind::Switch { secret, .. }, .. }) => secret.take(),
            _ => None,
        };
        let Some(secret) = secret else {
            return self.tailnet_finish(op, Err(unavailable("the machine's secret was lost; nothing was switched")));
        };
        let secrets = crate::tailnet_secrets::SecretStore::new(&self.cfg.paths.data_dir);
        let previous = match secrets.get(&r.node).and_then(|before| secrets.put(&r.node, &secret).map(|()| before)) {
            Ok(before) => before,
            Err(e) => {
                return self.tailnet_finish(op, Err(hub_err(codes::TAILNET_UNAVAILABLE, format!("{} served over Tailscale, but the hub could not keep its secret ({e}); nothing was switched", ssh.host))));
            }
        };
        let transport = TailnetTransport { node: r.node.clone(), host, wsl: None, windows: None };
        if !self.tailnet_route_switch(op, target, transport, r.needs) {
            let _ = secrets.restore(&r.node, previous.as_ref());
            return;
        }
        self.tailnet_secret_renewed(&r.node, target);
    }

    /// Starts the reroute of a WSL distro reached over SSH to `tailnet { node: PC, wsl }` through
    /// its PC, which already serves this hub (no enrolment: the PC's `hubs.json` entry and secret
    /// cover it). A step of the move.
    pub(super) fn tailnet_reroute_start(&mut self, op: &OpId, target: &TargetId, transport: TailnetTransport, keep_key: bool) -> Result<(), ErrorObject> {
        let t = self.targets.get(target).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        if !matches!(t.def.transport, TargetTransport::Ssh(_)) {
            return Err(unavailable("this target is not reached over SSH"));
        }
        let name = t.def.name.as_str().to_owned();
        let mut kind = Kind::switch();
        if let Kind::Switch { keep_key: k, .. } = &mut kind {
            *k = keep_key;
        }
        self.tailnet_begin_for(op, None, Some(target.clone()), kind, &name)?;
        self.tailnet_progress(op, "reroute", format!("Reaching {name} through {} over Tailscale…", transport.host));
        self.tailnet_route_switch(op, target, transport, Vec::new());
        Ok(())
    }

    /// Switches the SSH target `target` to `transport` under the same id, keeping its SSH route
    /// as `previousSsh`, closes the SSH connection and connects over Tailscale. HIRD's key on the
    /// server is removed over the new connection once it answers (or kept, or revoked in a
    /// short SSH session before connecting for a `hirdd` without `sshKeyRemove`). False: nothing
    /// was switched (the operation answered).
    fn tailnet_route_switch(&mut self, op: &OpId, target: &TargetId, transport: TailnetTransport, needs: Vec<hird_protocol::TailnetNeed>) -> bool {
        let Some(index) = self.settings.targets.iter().position(|t| t.id == *target) else {
            self.tailnet_finish(op, Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")));
            return false;
        };
        let before = self.settings.targets[index].clone();
        let TargetTransport::Ssh(ssh) = before.transport.clone() else {
            self.tailnet_finish(op, Err(unavailable("the target's route changed meanwhile; nothing was switched")));
            return false;
        };
        let ident = Ident::from_transport(&ssh);
        let keep_key = matches!(self.tailnet_ops.ops.get(op), Some(Op { kind: Kind::Switch { keep_key: true, .. }, .. }));
        // HIRD's key on that server: revoke it, unless another target still uses it.
        let defaults = self.cfg.ssh.clone();
        let record = self.ssh_record(&ident).cloned();
        let installed = record.as_ref().filter(|rec| matches!(rec.kind, SshRecordKind::InstalledByHird | SshRecordKind::Installing));
        let others: Vec<String> = self
            .ssh_targets(&ident)
            .into_iter()
            .filter(|t| t != target)
            .filter_map(|t| self.targets.get(&t).map(|x| x.def.name.as_str().to_owned()))
            .collect();
        // A `hirdd` that removes HIRD's key itself does it over the Tailscale connection, once
        // that answers; an older one is revoked in a short SSH session before connecting.
        let removes_key = self
            .targets
            .get(target)
            .and_then(|t| t.conn.as_ref())
            .and_then(|c| c.session.features())
            .is_some_and(|f| f.allows(&Capability::SshKeyRemove));
        enum Plan {
            Done(HubTailnetKey),
            AfterConnect(AfterKey),
            Revoke { d: Arc<SshDefaults>, line: String, comment: String },
        }
        let plan = match (installed, defaults) {
            (None, _) => Plan::Done(HubTailnetKey::None),
            (Some(_), _) if !others.is_empty() => {
                Plan::Done(HubTailnetKey::Kept { reason: format!("{} still reaches this server over SSH with it.", others.join(", ")) })
            }
            (Some(_), _) if keep_key => Plan::Done(HubTailnetKey::Kept {
                reason: "You chose to keep it. Revoke in Settings → Targets removes it over Tailscale.".into(),
            }),
            (Some(rec), _) if removes_key && rec.line.is_some() && rec.comment.is_some() => Plan::AfterConnect(AfterKey {
                ident: ident.clone(),
                line: rec.line.clone().unwrap_or_default(),
                comment: rec.comment.clone().unwrap_or_default(),
            }),
            (Some(rec), Some(d)) => match (rec.line.clone(), rec.comment.clone()) {
                (Some(line), Some(comment)) => Plan::Revoke { d, line, comment },
                (line, _) => Plan::Done(HubTailnetKey::RemoveByHand {
                    line: line.unwrap_or_default(),
                    reason: "HIRD's record of the installed line is incomplete, so it cannot remove it.".into(),
                }),
            },
            (Some(rec), None) => Plan::Done(HubTailnetKey::RemoveByHand {
                line: rec.line.clone().unwrap_or_default(),
                reason: "SSH is not available in this hub.".into(),
            }),
        };
        // The new route, under the same id: threads and view state stay. The SSH route is kept
        // for Back to SSH.
        let label = ssh.host.clone();
        self.settings.targets[index].transport = TargetTransport::Tailnet(transport);
        super::tailnet_migrate::set_previous_ssh(&mut self.settings.targets[index], Some(&ssh));
        if let Err(e) = self.save_settings() {
            self.settings.targets[index] = before;
            self.tailnet_finish(op, Err(hub_err(codes::TAILNET_UNAVAILABLE, format!("{label} served over Tailscale, but the hub could not save the change: {}", e.message))));
            return false;
        }
        let def = self.settings.targets[index].clone();
        if let Some(t) = self.targets.get_mut(target) {
            t.def = def;
        }
        // While HIRD's key stays on the server (until it is removed over Tailscale, or for good
        // when this ends without removing it), a Revoke goes through this target's connection.
        if others.is_empty()
            && let Some(mut rec) = record.clone().filter(crate::protocol::SshRecord::has_key)
        {
            rec.tailnet = Some(target.clone());
            self.on_ssh(super::ssh::SshEvent::Record { ident: ident.clone(), record: rec });
        }
        // New requests to the target wait for the new connection.
        self.tailnet_hold(target, VERIFY + Duration::from_secs(15));
        // Closing the SSH connection releases the server for Revoke (invariant 1).
        self.stop_target(target, state(ConnectionStatus::Connecting, Some("switching to Tailscale".into())));
        self.targets_changed();
        if let Some(Op { kind: Kind::Switch { needs: n, line, .. }, .. }) = self.tailnet_ops.ops.get_mut(op) {
            *n = needs;
            if let Plan::Revoke { line: l, .. } = &plan {
                *line = Some(l.clone());
            }
        }
        match plan {
            Plan::Done(key) => self.tailnet_switched(op, target, Some(key)),
            Plan::AfterConnect(after) => {
                if let Some(Op { kind: Kind::Switch { after: slot, .. }, .. }) = self.tailnet_ops.ops.get_mut(op) {
                    *slot = Some(after);
                }
                self.tailnet_switched(op, target, None);
            }
            Plan::Revoke { d, line, comment } => {
                self.tailnet_progress(op, "revoke", format!("Removing HIRD's SSH key from {}…", ident.label()));
                let tx = self.tx.clone();
                let op = op.clone();
                tokio::spawn(async move {
                    let outcome = match d.gate.setup_within(&ident, Duration::from_secs(15)).await {
                        None => Err(Fail { code: codes::TARGET_CONNECTED, message: "the SSH connection did not close in time".into() }),
                        Some(token) => {
                            let outcome = crate::ssh::setup::revoke(&d, &ident, &line, &comment).await;
                            drop(token);
                            outcome
                        }
                    };
                    let _ = tx.send(CoreEvent::Tailnet(Event::Revoked { op, ident, outcome }));
                });
            }
        }
        true
    }

    fn tailnet_on_revoked(&mut self, op: &OpId, ident: Ident, outcome: Result<bool, Fail>) {
        let Some(Op { target: Some(target), kind: Kind::Switch { line, .. }, .. }) = self.tailnet_ops.ops.get(op) else { return };
        let (target, line) = (target.clone(), line.clone().unwrap_or_default());
        let key = match outcome {
            Ok(_) => {
                self.on_ssh(super::ssh::SshEvent::Record { ident, record: super::ssh::record(SshRecordKind::Revoked, None) });
                HubTailnetKey::Revoked
            }
            // The record and the key stay, as after a Revoke that could not reach the server.
            Err(f) => HubTailnetKey::RemoveByHand { line, reason: f.message },
        };
        self.tailnet_switched(op, &target, Some(key));
    }

    /// Switched: connect over Tailscale and wait (at most [`VERIFY`]) for the target to answer
    /// there. `key`: what happened to HIRD's key already; `None` when it is removed once the
    /// target answers.
    fn tailnet_switched(&mut self, op: &OpId, target: &TargetId, key: Option<HubTailnetKey>) {
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        self.tailnet_progress(op, "verify", format!("Connecting to {name} over Tailscale…"));
        if let Some(Op { kind: Kind::Switch { key: slot, waiting, .. }, .. }) = self.tailnet_ops.ops.get_mut(op) {
            *slot = key;
            *waiting = true;
        }
        if self.targets.get(target).is_some_and(|t| t.def.enabled) {
            self.set_state(target, state(ConnectionStatus::Connecting, None));
            self.start_target(target);
            let tx = self.tx.clone();
            let op = op.clone();
            tokio::spawn(async move {
                tokio::time::sleep(VERIFY).await;
                let _ = tx.send(CoreEvent::Tailnet(Event::VerifyTimeout { op }));
            });
        } else {
            // Turned off meanwhile: nothing to wait for.
            self.tailnet_verified(op, false);
        }
    }

    /// A target is ready: a switch waiting for it goes on, removing HIRD's key over this
    /// connection when that is still to do.
    pub(super) fn tailnet_on_ready(&mut self, target: &TargetId) {
        self.tailnet_unhold(target, true);
        self.migration_target_ready(target);
        let Some(op) = self.tailnet_ops.ops.iter().find_map(|(op, o)| {
            (o.target.as_ref() == Some(target) && matches!(o.kind, Kind::Switch { waiting: true, .. })).then(|| op.clone())
        }) else {
            return;
        };
        let after = match self.tailnet_ops.ops.get_mut(&op) {
            Some(Op { kind: Kind::Switch { waiting, after, .. }, .. }) => {
                *waiting = false;
                after.as_ref().map(|a| (a.line.clone(), a.comment.clone()))
            }
            _ => return,
        };
        let Some((line, comment)) = after else { return self.tailnet_verified(&op, true) };
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        let removes = self.targets.get(target).and_then(|t| t.conn.as_ref()).and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::SshKeyRemove));
        let key = line.split_whitespace().nth(1).unwrap_or_default().to_owned();
        let id = comment.rsplit(':').next().unwrap_or_default().to_owned();
        if removes && !key.is_empty() && !id.is_empty() {
            self.tailnet_progress(&op, "key", format!("Removing HIRD's SSH key from {name}…"));
            let params = SshKeyRemoveParams { op_id: OpId::new(format!("{}-key", op.as_str())), key, id };
            let sent = self.send::<SshKeyRemove>(target, &params, Pending::Tailnet(Ask::KeyRemove(op.clone())));
            self.flush(target);
            if sent {
                return;
            }
        }
        let reason = format!("The HIRD on {name} could not be asked to remove it over Tailscale.");
        self.tailnet_key_done(&op, HubTailnetKey::RemoveByHand { line, reason });
    }

    /// The wait for a switched target is over: if it has not answered, the switch answers now,
    /// keeping HIRD's key when it was to be removed over Tailscale.
    fn tailnet_on_verify_timeout(&mut self, op: &OpId) {
        if matches!(self.tailnet_ops.ops.get(op), Some(Op { kind: Kind::Switch { waiting: true, .. }, .. })) {
            self.tailnet_verified(op, false);
        }
    }

    /// The switch answers: `connected` says whether the target answered over Tailscale.
    fn tailnet_verified(&mut self, op: &OpId, connected: bool) {
        let Some(o) = self.tailnet_ops.ops.get_mut(op) else { return };
        let Some(target) = o.target.clone() else { return };
        if !connected {
            self.tailnet_unhold(&target, false);
        }
        let Some(o) = self.tailnet_ops.ops.get_mut(op) else { return };
        let (key, after) = match &mut o.kind {
            Kind::Switch { key, after, waiting, .. } => {
                *waiting = false;
                (key.take(), after.take())
            }
            _ => return,
        };
        let name = self.targets.get(&target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        let key = match (key, after) {
            (Some(key), _) => key,
            (None, Some(_)) => HubTailnetKey::Kept {
                reason: format!("{name} did not answer over Tailscale within a minute, so HIRD kept its SSH key there: {name} can still be reached over SSH with it. HIRD keeps trying over Tailscale."),
            },
            (None, None) => HubTailnetKey::None,
        };
        self.tailnet_switch_answer(op, &target, Some(connected), key);
    }

    /// `sshKey/remove` answered (or its connection dropped).
    fn tailnet_on_key_removed(&mut self, target: &TargetId, op: &OpId, outcome: Result<Value, ErrorObject>) {
        let after = match self.tailnet_ops.ops.get_mut(op) {
            Some(Op { kind: Kind::Switch { after, .. }, .. }) => after.take(),
            _ => return,
        };
        let Some(after) = after else { return };
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        let key = match outcome.and_then(|wire| self.decode_typed::<SshKeyRemove>(target, wire)) {
            Ok(_) => {
                // The line is gone from the server: HIRD's own key goes too.
                if let Some(d) = self.cfg.ssh.clone() {
                    crate::ssh::setup::forget_key(&d, &after.ident);
                }
                self.on_ssh(super::ssh::SshEvent::Record { ident: after.ident, record: super::ssh::record(SshRecordKind::Revoked, None) });
                HubTailnetKey::Revoked
            }
            Err(e) if e.code == ErrorCode::OutcomeUnknown => HubTailnetKey::RemoveByHand {
                line: after.line,
                reason: format!("The connection to {name} dropped before it answered, so HIRD's key may or may not be gone. If this line is still in its authorized_keys, remove it."),
            },
            Err(e) => HubTailnetKey::RemoveByHand { line: after.line, reason: format!("{name} could not remove it: {}", e.message) },
        };
        self.tailnet_key_done(op, key);
    }

    /// **Revoke** of HIRD's key on a server whose machine is the tailnet target `target` now:
    /// `sshKey/remove` over that target's live connection, or a refusal saying why. Never an SSH
    /// session beside the live connection (invariant 1).
    pub(super) fn tailnet_revoke(&mut self, client: ClientKey, id: &RpcId, target: &TargetId, ident: Ident, line: &str, comment: &str) -> Result<(), ErrorObject> {
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        let removes = self
            .targets
            .get(target)
            .and_then(|t| t.conn.as_ref().filter(|c| c.ready))
            .and_then(|c| c.session.features())
            .is_some_and(|f| f.allows(&Capability::SshKeyRemove));
        if !removes {
            return Err(hub_err(
                codes::TARGET_CONNECTED,
                format!("{name} is reached over Tailscale now, so HIRD removes its SSH key over that connection, not by signing in over SSH. Connect {name} and try again, or remove the line by hand."),
            ));
        }
        let key = line.split_whitespace().nth(1).unwrap_or_default().to_owned();
        let key_id = comment.rsplit(':').next().unwrap_or_default().to_owned();
        let op_id = OpId::new(format!("revoke-{key_id}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())));
        let params = SshKeyRemoveParams { op_id, key, id: key_id };
        let sent = self.send::<SshKeyRemove>(target, &params, Pending::Tailnet(Ask::Revoke { client, id: id.clone(), ident }));
        self.flush(target);
        if sent { Ok(()) } else { Err(hub_err(codes::TARGET_CONNECTED, format!("{name} is not connected any more; try again once it is"))) }
    }

    fn tailnet_key_done(&mut self, op: &OpId, key: HubTailnetKey) {
        let Some(target) = self.tailnet_ops.ops.get(op).and_then(|o| o.target.clone()) else { return };
        if let Some(Op { kind: Kind::Switch { after, .. }, .. }) = self.tailnet_ops.ops.get_mut(op) {
            *after = None;
        }
        self.tailnet_switch_answer(op, &target, Some(true), key);
    }

    fn tailnet_switch_answer(&mut self, op: &OpId, target: &TargetId, connected: Option<bool>, key: HubTailnetKey) {
        let needs = match self.tailnet_ops.ops.get_mut(op) {
            Some(Op { kind: Kind::Switch { needs, .. }, .. }) => std::mem::take(needs),
            _ => Vec::new(),
        };
        let outcome = match self.targets.get(target) {
            Some(t) => Ok(to_value(&HubTailnetSwitchResult { switched: true, target: t.entry(), needs, key: Some(key), connected })),
            None => Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")),
        };
        self.tailnet_finish(op, outcome);
    }

    // ── add ─────────────────────────────────────────────────────────────────────────────

    fn tailnet_add(&mut self, client: ClientKey, id: &RpcId, p: HubTailnetAddParams) -> Result<Option<Value>, ErrorObject> {
        let HubTailnetAddParams { op_id, name, node, host, port, user, fingerprint, password, key_file, passphrase } = p;
        // The secrets go into wiped buffers at once; nothing below copies them.
        let credential = Credential {
            password: password.map(Zeroizing::new),
            key_file: key_file.filter(|k| !k.trim().is_empty()).map(std::path::PathBuf::from),
            passphrase: passphrase.filter(|s| !s.is_empty()).map(Zeroizing::new),
        };
        let d = self.ssh_defaults()?;
        let trimmed = name.as_str().trim();
        if trimmed.is_empty() || !self.settings.name_is_free(trimmed, None) {
            return Err(hub_err(crate::protocol::codes::NAME_TAKEN, format!("a target named {trimmed:?} already exists, or the name is empty")));
        }
        if let Some(other) = self.tailnet_host_target(&node, None).filter(|_| !node.is_empty()) {
            return Err(unavailable(one_user_per_machine(&host, &other)));
        }
        let ident = Ident::from_params(&SshConnParams { host: host.clone(), port, user });
        if !ident.valid() {
            return Err(hub_err(codes::SSH_FAILED, "invalid host or user"));
        }
        let key = self.ssh.confirmed(&ident, &fingerprint).ok_or_else(|| hub_err(codes::SSH_FAILED, "that is not the host key HIRD read from this machine: reach it again"))?;
        crate::ssh::setup::trust(&d, &key).map_err(|f| hub_err(f.code, f.message))?;
        let token = d.gate.setup(&ident).ok_or_else(|| {
            hub_err(codes::TARGET_CONNECTED, format!("{} is connected (or being set up): the add session runs only while it has no live connection", ident.label()))
        })?;
        let secret = new_secret()?;
        let enroll_secret = secret.clone();
        self.tailnet_begin(&op_id, client, id, None, Kind::Add { name: TargetName::new(trimmed), host, secret }, trimmed)?;
        let client_info = crate::ssh::add::Client { build: self.cfg.build.clone(), host: self.cfg.host_name.clone(), id: self.settings.client_id.clone() };
        let hub = self.cfg.tailnet.hub_node();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let outcome = async {
                let hub = hub.await.map_err(|e| Fail { code: codes::TAILNET_UNAVAILABLE, message: format!("this hub's own machine is not known to Tailscale: {e}") })?;
                let _ = tx.send(CoreEvent::Tailnet(Event::Progress {
                    op: op_id.clone(),
                    step: "signIn",
                    text: format!("Signing in to {} and setting HIRD up there…", ident.label()),
                }));
                crate::ssh::add::enroll(&d, &ident, credential, client_info, op_id.clone(), enroll_hub(hub, &enroll_secret)).await
            }
            .await;
            drop(token);
            let _ = tx.send(CoreEvent::Tailnet(Event::Added { op: op_id, outcome }));
        });
        Ok(None)
    }

    fn tailnet_on_added(&mut self, op: &OpId, outcome: Result<TailnetEnrollResult, Fail>) {
        let Some(Op { kind: Kind::Add { name, host, secret }, .. }) = self.tailnet_ops.ops.get(op) else { return };
        let (name, host, secret) = (name.clone(), host.clone(), secret.clone());
        let r = match outcome {
            Err(f) => return self.tailnet_finish(op, Err(hub_err(f.code, f.message))),
            Ok(r) => r,
        };
        if !r.listening {
            let why = needs_text(&r.needs);
            let why = if why.is_empty() { String::new() } else { format!(": {why}") };
            return self.tailnet_finish(op, Err(not_enrolled(format!("HIRD was set up on {host}, but it is not listening on Tailscale yet{why}. Fix that, then add it again."))));
        }
        let host = if r.host.trim().is_empty() { host } else { r.host.trim().trim_end_matches('.').to_owned() };
        self.tailnet_progress(op, "add", format!("Adding {} and connecting over Tailscale…", name.as_str()));
        let transport = TargetTransport::Tailnet(TailnetTransport { node: r.node.clone(), host, wsl: None, windows: None });
        let outcome = self
            .targets_add_with_secret(TargetsAddParams { name, transport, enabled: true }, Some((&r.node, &secret)))
            .and_then(|v| serde_json::from_value::<TargetResult>(v).map_err(|e| err(ErrorCode::InternalError, e.to_string())))
            .map(|t| to_value(&HubTailnetAddResult { target: t.target, needs: r.needs }));
        self.tailnet_finish(op, outcome);
    }

    // ── remove ──────────────────────────────────────────────────────────────────────────

    fn tailnet_remove(&mut self, client: ClientKey, id: &RpcId, p: &HubTailnetRemoveParams) -> Result<Option<Value>, ErrorObject> {
        let t = self.targets.get(&p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        let TargetTransport::Tailnet(n) = &t.def.transport else {
            return Err(unavailable("this target is not reached over Tailscale: remove it with hub/targets/remove"));
        };
        let name = t.def.name.as_str().to_owned();
        // The machine keeps one entry (and one secret) per hub for all its targets: while another
        // target of it stays, the machine is not told to stop serving this hub.
        let sibling = self
            .settings
            .targets
            .iter()
            .find(|o| o.id != p.id && matches!(&o.transport, TargetTransport::Tailnet(m) if m.node == n.node))
            .map(|o| o.name.as_str().to_owned());
        if let Some(sibling) = sibling {
            self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove, &name)?;
            let note = format!("{sibling} is on the same machine and still uses it, so the machine keeps serving this hub.");
            self.tailnet_forget(&p.op_id, &p.id, None, Some(note));
            return Ok(None);
        }
        // The hub's entry lives on the machine's host side (`hubs.json` of the user whose listener
        // serves it); a target behind the node (a WSL distro of a Windows node, or Windows behind a
        // distro node) has none, so it is never asked to release.
        if n.behind_node() {
            let note = if n.windows.is_some() {
                format!("{name} is reached through {}, so that machine was not told: it still lists this hub.", n.host)
            } else {
                format!("{name} is a WSL distro, so its machine was not told: the machine still lists this hub.")
            };
            self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove, &name)?;
            self.tailnet_forget(&p.op_id, &p.id, None, Some(note));
            return Ok(None);
        }
        let conn = t.conn.as_ref().filter(|c| c.ready);
        let can_release = conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll));
        let connected = conn.is_some();
        self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove, &name)?;
        if can_release {
            self.tailnet_hub(&p.op_id);
        } else {
            let note = if connected {
                format!("The HIRD on {name} cannot be told to stop serving this hub: it still lists this hub.")
            } else {
                format!("{name} was not connected, so it was not told: it still lists this hub.")
            };
            self.tailnet_forget(&p.op_id, &p.id, None, Some(note));
        }
        Ok(None)
    }

    fn tailnet_forget(&mut self, op: &OpId, target: &TargetId, released: Option<hird_protocol::TailnetReleaseResult>, note: Option<String>) {
        if let Some(name) = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()) {
            self.tailnet_progress(op, "remove", format!("Forgetting {name}…"));
        }
        let outcome = self.targets_remove(&TargetsRemoveParams { id: target.clone() }).map(|_| to_value(&HubTailnetRemoveResult { released, note }));
        self.tailnet_finish(op, outcome);
    }

    // ── the send hold while a target switches route ─────────────────────────────────────

    /// New state-changing requests to `target` wait (at most `wait`) for its next connection.
    pub(super) fn tailnet_hold(&mut self, target: &TargetId, wait: Duration) {
        let until = std::time::Instant::now() + wait;
        self.tailnet_ops.holds.entry(target.clone()).or_insert_with(|| Held { until, requests: Vec::new() }).until = until;
    }

    /// A routed request to a target that is switching and not connected now: kept until it
    /// connects (true), instead of failing as *not connected*.
    pub(super) fn tailnet_held(&mut self, client: ClientKey, rid: &RpcId, request: &attach::RoutedRequest) -> bool {
        let Some(held) = self.tailnet_ops.holds.get_mut(&request.target) else { return false };
        let state_changing = hird_protocol::methods::request_info(&request.method).is_some_and(|i| i.state_changing);
        let connected = self.targets.get(&request.target).is_some_and(|t| t.conn.as_ref().is_some_and(|c| c.ready));
        if !state_changing || connected {
            return false;
        }
        held.requests.push((client, rid.clone(), request.clone()));
        true
    }

    /// The switch window of `target` ended: its held requests go out on the new connection
    /// (`connected`), or fail as not sent. Nothing was sent before, so nothing is sent twice.
    pub(super) fn tailnet_unhold(&mut self, target: &TargetId, connected: bool) {
        let Some(held) = self.tailnet_ops.holds.remove(target) else { return };
        for (client, rid, request) in held.requests {
            if connected {
                if let Some(outcome) = self.on_routed(client, &rid, request) {
                    self.reply(client, rid, outcome);
                }
            } else {
                let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
                self.reply(client, rid, Err(err(ErrorCode::TargetOffline, format!("{name} did not connect after changing its route; this was not sent"))));
            }
        }
    }

    /// Ends the holds whose wait is over.
    pub(super) fn tailnet_hold_tick(&mut self, now: std::time::Instant) {
        let over: Vec<TargetId> = self.tailnet_ops.holds.iter().filter(|(_, h)| h.until <= now).map(|(t, _)| t.clone()).collect();
        for t in over {
            self.tailnet_unhold(&t, false);
        }
    }

    // ── back to SSH ─────────────────────────────────────────────────────────────────────

    /// **Back to SSH**: `tailnet/release` over the live tailnet connection (when this is the
    /// machine's last target of this hub, and not a WSL distro behind its PC), then the kept SSH
    /// route under the same id, then the SSH connection. Release first and close the tailnet
    /// connection before any SSH session starts (invariant 1).
    fn tailnet_revert(&mut self, client: ClientKey, id: &RpcId, p: &attach::HubTailnetRevertParams) -> Result<Option<Value>, ErrorObject> {
        let t = self.targets.get(&p.id).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        let TargetTransport::Tailnet(n) = &t.def.transport else {
            return Err(unavailable("this target is not reached over Tailscale"));
        };
        if super::tailnet_migrate::previous_ssh(&t.def).is_none() {
            return Err(unavailable(format!("HIRD kept no SSH route for {}: change its route by hand", t.def.name.as_str())));
        }
        let name = t.def.name.as_str().to_owned();
        let sibling = self
            .settings
            .targets
            .iter()
            .find(|o| o.id != p.id && matches!(&o.transport, TargetTransport::Tailnet(m) if m.node == n.node))
            .map(|o| o.name.as_str().to_owned());
        let behind = n.behind_node();
        let conn = t.conn.as_ref().filter(|c| c.ready);
        let can_release = conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll));
        let connected = conn.is_some();
        self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Revert, &name)?;
        if let Some(sibling) = sibling {
            let note = format!("{sibling} is on the same machine and still uses Tailscale, so the machine keeps serving this hub.");
            self.tailnet_revert_back(&p.op_id, &p.id, None, Some(note));
        } else if behind {
            self.tailnet_revert_back(&p.op_id, &p.id, None, None);
        } else if can_release {
            self.tailnet_hub(&p.op_id);
        } else {
            let note = if connected {
                format!("The HIRD on {name} cannot be told to stop serving this hub: it still lists this hub.")
            } else {
                format!("{name} was not connected, so it was not told: it still lists this hub.")
            };
            self.tailnet_revert_back(&p.op_id, &p.id, None, Some(note));
        }
        Ok(None)
    }

    /// The machine was told (or could not be): the target takes its kept SSH route again.
    fn tailnet_revert_back(&mut self, op: &OpId, target: &TargetId, released: Option<hird_protocol::TailnetReleaseResult>, note: Option<String>) {
        let Some(index) = self.settings.targets.iter().position(|t| t.id == *target) else {
            return self.tailnet_finish(op, Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")));
        };
        let before = self.settings.targets[index].clone();
        let (TargetTransport::Tailnet(n), Some(ssh)) = (before.transport.clone(), super::tailnet_migrate::previous_ssh(&before)) else {
            return self.tailnet_finish(op, Err(unavailable("the target's route changed meanwhile")));
        };
        let name = before.name.as_str().to_owned();
        self.tailnet_progress(op, "ssh", format!("Reconnecting {name} over SSH…"));
        self.settings.targets[index].transport = TargetTransport::Ssh(ssh.clone());
        super::tailnet_migrate::set_previous_ssh(&mut self.settings.targets[index], None);
        if let Err(e) = self.save_settings() {
            self.settings.targets[index] = before;
            return self.tailnet_finish(op, Err(hub_err(codes::TAILNET_UNAVAILABLE, format!("the hub could not save the change: {}", e.message))));
        }
        let def = self.settings.targets[index].clone();
        if let Some(t) = self.targets.get_mut(target) {
            t.def = def;
        }
        // The machine's secret goes with its last tailnet target.
        if !self.tailnet_node_in_use(&n.node)
            && let Err(e) = crate::tailnet_secrets::SecretStore::new(&self.cfg.paths.data_dir).remove(&n.node)
        {
            super::log(format!("tailnet: cannot forget the secret of {name}: {e}"));
        }
        // HIRD's key on the server: a Revoke goes over SSH again; gone, the user signs in once.
        let ident = Ident::from_transport(&ssh);
        let record = self.ssh_record(&ident).cloned();
        if let Some(mut rec) = record.clone().filter(|r| r.tailnet.as_ref() == Some(target)) {
            rec.tailnet = None;
            self.on_ssh(super::ssh::SshEvent::Record { ident, record: rec });
        }
        let setup_needed = record.is_some_and(|r| r.kind == SshRecordKind::Revoked);
        let note = match (note, setup_needed) {
            (n, false) => n,
            (n, true) => {
                let s = format!("HIRD's SSH key was removed from {name}: set SSH up again (one sign-in).");
                Some(n.map_or(s.clone(), |n| format!("{n} {s}")))
            }
        };
        // The tailnet connection closes before the SSH one starts (invariant 1).
        self.tailnet_hold(target, VERIFY);
        self.stop_target(target, state(ConnectionStatus::Connecting, Some("going back to SSH".into())));
        self.targets_changed();
        if self.targets.get(target).is_some_and(|t| t.def.enabled) {
            self.start_target(target);
        }
        let outcome = match self.targets.get(target) {
            Some(t) => Ok(to_value(&attach::HubTailnetRevertResult { target: t.entry(), released, note, setup_needed })),
            None => Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")),
        };
        self.tailnet_finish(op, outcome);
    }

    /// **Forget SSH route**: drops `previousSsh`. Never done by HIRD on its own.
    fn tailnet_forget_ssh(&mut self, target: &TargetId) -> Result<Value, ErrorObject> {
        let index = self.settings.targets.iter().position(|t| t.id == *target).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))?;
        let before = self.settings.targets[index].clone();
        super::tailnet_migrate::set_previous_ssh(&mut self.settings.targets[index], None);
        if let Err(e) = self.save_settings() {
            self.settings.targets[index] = before;
            return Err(e);
        }
        let def = self.settings.targets[index].clone();
        if let Some(t) = self.targets.get_mut(target) {
            t.def = def;
        }
        self.targets_changed();
        self.targets.get(target).map(|t| to_value(&TargetResult { target: t.entry() })).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"))
    }

    // ── the machine's secret ────────────────────────────────────────────────────────────

    /// The name of the host (non-WSL) tailnet target of the machine `node`, other than `except`.
    pub(super) fn tailnet_host_target(&self, node: &str, except: Option<&TargetId>) -> Option<String> {
        self.settings
            .targets
            .iter()
            .find(|t| Some(&t.id) != except && matches!(&t.transport, TargetTransport::Tailnet(n) if n.node == node && !n.behind_node()))
            .map(|t| t.name.as_str().to_owned())
    }

    /// Whether a tailnet target of the machine `node` is still configured.
    pub(super) fn tailnet_node_in_use(&self, node: &str) -> bool {
        self.settings.targets.iter().any(|t| matches!(&t.transport, TargetTransport::Tailnet(n) if n.node == node))
    }

    /// The machine `node` was enrolled again with a new secret (`hubs.json` keeps one per hub):
    /// its other running tailnet targets reconnect, so their connectors prove the new one.
    pub(super) fn tailnet_secret_renewed(&mut self, node: &str, except: &TargetId) {
        let others: Vec<TargetId> = self
            .targets
            .iter()
            .filter(|(id, t)| *id != except && t.supervisor.is_some() && matches!(&t.def.transport, TargetTransport::Tailnet(n) if n.node == node))
            .map(|(id, _)| id.clone())
            .collect();
        for id in others {
            self.stop_target(&id, state(ConnectionStatus::Connecting, Some("the machine's Tailscale secret was renewed".into())));
            self.start_target(&id);
        }
    }

    // ── events ──────────────────────────────────────────────────────────────────────────

    pub(super) fn tailnet_event(&mut self, event: Event) {
        match event {
            Event::Machines { client, id, hub, machines } => {
                let tailnet = self.tailnet_group(Some(machines));
                let result = HubTailnetMachinesResult { hub: hub.ok(), tailnet, interrupted: self.tailnet_ops.log.interrupted() };
                self.reply(client, id, Ok(to_value(&result)));
            }
            Event::Hub { op, hub } => self.tailnet_on_hub(op, hub),
            Event::Progress { op, step, text } => {
                if self.tailnet_ops.ops.contains_key(&op) {
                    self.tailnet_progress(&op, step, text);
                }
            }
            Event::Revoked { op, ident, outcome } => self.tailnet_on_revoked(&op, ident, outcome),
            Event::SwitchHub { op, hub, own } => self.tailnet_on_switch_hub(op, hub, own),
            Event::SwitchCheck { op, target, enrolled, own } => self.tailnet_on_switch_check(op, target, enrolled, own),
            Event::VerifyTimeout { op } => self.tailnet_on_verify_timeout(&op),
            Event::Added { op, outcome } => self.tailnet_on_added(&op, outcome),
            Event::PlanTailnet { plan, hub, own } => self.tailnet_plan_tailnet(plan, hub, own),
            Event::PlanTimeout { plan } => self.tailnet_plan_timeout(plan),
            Event::MigrateTailnet { round, hub, own } => self.migration_tailnet(round, hub, own),
            Event::MigrateTimeout { round } => self.migration_round_try(round, true),
        }
    }

    /// A target's connection closed with `tailnet/*` requests unanswered: their outcome is
    /// unknown, and they are not sent again.
    pub(super) fn tailnet_closed(&mut self, target: &TargetId, asks: Vec<Ask>) {
        for ask in asks {
            let e = err(ErrorCode::OutcomeUnknown, "the connection dropped before the machine answered; it may or may not have taken effect");
            self.tailnet_response(target, ask, Err(e));
        }
    }
}
