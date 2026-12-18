//! `hub/tailnet/*` (docs/02-architecture.md#tailnet, docs/decisions/tailnet-transport.md): the
//! core's side of **Use Tailscale**, **Add machine…** and the Remove of a tailnet target.
//!
//! ```text
//! switch   tailnet/enroll on the live SSH connection ─ listening? ─ no ─► answered, nothing changed
//!                                                               └ yes ─► transport := tailnet (same id)
//!          ─► SSH connection closed ─► Revoke HIRD's key (if HIRD installed one) ─► connect over Tailscale
//! add      hub/ssh/reach (window) ─► confirmed key trusted ─► one short SSH session (ssh/add.rs)
//!          ─► hub/targets/add with the tailnet transport ─► connect
//! remove   tailnet/release on the live connection (if any) ─► forget the target (view state kept)
//! ```
//!
//! Every operation carries the window's operation id. An answer that cannot be known (the
//! connection dropped) is said to be unknown and is never sent again (invariant 10). Each step
//! is announced with `hub/tailnet/progress`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use hird_protocol::attach::{
    self as attach, ConnectionStatus, HubTailnetAddParams, HubTailnetAddResult, HubTailnetKey, HubTailnetMachinesResult, HubTailnetProgress,
    HubTailnetRemoveParams, HubTailnetRemoveResult, HubTailnetSwitchParams, HubTailnetSwitchResult, TailnetTransport, TargetResult,
    TargetTransport, TargetsAddParams, TargetsRemoveParams,
};
use hird_protocol::methods::{TailnetEnroll, TailnetRelease};
use hird_protocol::rpc::{ErrorCode, ErrorObject, RpcId};
use hird_protocol::{Capability, OpId, TailnetEnrollHub, TailnetEnrollParams, TailnetEnrollResult, TailnetHub, TailnetReleaseParams, TargetId, TargetName};
use hird_transport::tailnet::TailnetSecret;
use zeroize::Zeroizing;

use super::{ClientKey, Core, CoreEvent, Pending, err, hub_err, parse, state, to_value};
use crate::protocol::{SshConnParams, SshRecordKind, codes};
use crate::ssh::setup::{Credential, Fail};
use crate::ssh::{Ident, SshDefaults};
use crate::tailnet::TailnetPeer;

/// A request to a target, waiting for its answer.
#[derive(Debug)]
pub(crate) enum Ask {
    /// `tailnet/enroll` of a switch.
    Enroll(OpId),
    /// `tailnet/release` of a remove.
    Release(OpId),
    /// `tailnet/release` undoing the enrolment of a switch the hub refused afterwards (the
    /// machine is already another user's Tailscale target). Its answer changes nothing.
    Undo,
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
    /// The add session ended.
    Added { op: OpId, outcome: Result<TailnetEnrollResult, Fail> },
}

#[derive(Debug)]
enum Kind {
    /// `secret`: generated when `tailnet/enroll` is sent, kept only once the switch happens.
    Switch { needs: Vec<hird_protocol::TailnetNeed>, line: Option<String>, secret: Option<TailnetSecret>, hub: Option<String> },
    /// `secret`: generated for the add session, kept only once the target is added.
    Add { name: TargetName, host: String, secret: TailnetSecret },
    Remove,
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
    client: ClientKey,
    id: RpcId,
    target: Option<TargetId>,
    kind: Kind,
}

/// The core's tailnet-target operations.
#[derive(Debug, Default)]
pub(crate) struct TailnetOps {
    ops: HashMap<OpId, Op>,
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
            _ => Err(err(ErrorCode::MethodNotFound, format!("unknown hub method {method}"))),
        };
        match outcome {
            Ok(Some(v)) => Some(Ok(v)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }

    fn tailnet_progress(&self, op: &OpId, step: &str, text: impl Into<String>) {
        let progress = HubTailnetProgress { op_id: op.clone(), step: step.to_owned(), text: text.into() };
        self.notify_all(attach::names::TAILNET_PROGRESS, to_value(&progress));
    }

    /// Takes an operation id for a new operation.
    fn tailnet_begin(&mut self, op: &OpId, client: ClientKey, id: &RpcId, target: Option<TargetId>, kind: Kind) -> Result<(), ErrorObject> {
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
        self.tailnet_ops.ops.insert(op.clone(), Op { client, id: id.clone(), target, kind });
        Ok(())
    }

    fn tailnet_finish(&mut self, op: &OpId, outcome: Result<Value, ErrorObject>) {
        if let Some(o) = self.tailnet_ops.ops.remove(op) {
            self.reply(o.client, o.id, outcome);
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
            TargetTransport::Tailnet(n) if n.wsl.is_none() && n.host.trim().trim_end_matches('.').eq_ignore_ascii_case(&wanted) => Some((n.host.clone(), o.name.as_str().to_owned())),
            _ => None,
        });
        if let Some((machine, other)) = taken {
            return Err(unavailable(one_user_per_machine(&machine, &other)));
        }
        self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Switch { needs: Vec::new(), line: None, secret: None, hub: None })?;
        self.tailnet_hub(&p.op_id);
        Ok(None)
    }

    /// The hub knows its node: send `tailnet/enroll` (switch) or `tailnet/release` (remove).
    #[allow(clippy::needless_pass_by_value, reason = "the event's value is handed over")]
    fn tailnet_on_hub(&mut self, op: OpId, hub: Result<TailnetHub, String>) {
        let Some(o) = self.tailnet_ops.ops.get(&op) else { return };
        let Some(target) = o.target.clone() else { return };
        let name = self.targets.get(&target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        match (&o.kind, hub) {
            (Kind::Switch { .. }, Err(e)) => self.tailnet_finish(&op, Err(unavailable(format!("this hub's own machine is not known to Tailscale: {e}")))),
            (Kind::Switch { .. }, Ok(hub)) => {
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
                if !self.send::<TailnetEnroll>(&target, &params, Pending::Tailnet(Ask::Enroll(op.clone()))) {
                    self.tailnet_finish(&op, Err(unavailable(format!("{name} is not connected any more; nothing was changed"))));
                }
            }
            (Kind::Remove, Err(e)) => {
                let note = format!("Tailscale did not say which machine this hub is ({e}), so {name} was not told: it still lists this hub.");
                self.tailnet_forget(&op, &target, None, Some(note));
            }
            (Kind::Remove, Ok(hub)) => {
                self.tailnet_progress(&op, "release", format!("Telling {name} to stop serving this hub…"));
                let params = TailnetReleaseParams { op_id: op.clone(), node: hub.node };
                if !self.send::<TailnetRelease>(&target, &params, Pending::Tailnet(Ask::Release(op.clone()))) {
                    let note = format!("{name} was not connected, so it was not told: it still lists this hub.");
                    self.tailnet_forget(&op, &target, None, Some(note));
                }
            }
            (Kind::Add { .. }, _) => {}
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
                        let outcome = entry.map(|target| to_value(&HubTailnetSwitchResult { switched: false, target, needs: r.needs, key: None })).ok_or_else(|| err(ErrorCode::TargetUnknown, "no such target"));
                        self.tailnet_finish(&op, outcome);
                    }
                    Ok(r) => match self.tailnet_host_target(&r.node, Some(target)) {
                        None => self.tailnet_switch_now(&op, target, r),
                        Some(other) => {
                            // Undo the machine's enrolment over the live connection that made
                            // it, so this user's listener does not hold the machine's port.
                            let hub = match self.tailnet_ops.ops.get(&op) {
                                Some(Op { kind: Kind::Switch { hub, .. }, .. }) => hub.clone(),
                                _ => None,
                            };
                            if let Some(node) = hub {
                                let params = TailnetReleaseParams { op_id: OpId::new(format!("{}-undo", op.as_str())), node };
                                let _ = self.send::<TailnetRelease>(target, &params, Pending::Tailnet(Ask::Undo));
                            }
                            let machine = if r.host.trim().is_empty() { r.node.clone() } else { r.host.trim().trim_end_matches('.').to_owned() };
                            self.tailnet_finish(&op, Err(unavailable(format!("{}. Nothing was switched.", one_user_per_machine(&machine, &other)))));
                        }
                    },
                }
            }
            Ask::Undo => {}
            Ask::Release(op) => {
                let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
                let (released, note) = match outcome.and_then(|wire| self.decode_typed::<TailnetRelease>(target, wire)) {
                    Ok(r) => (Some(r), None),
                    Err(e) if e.code == ErrorCode::OutcomeUnknown => (None, Some(format!("The connection to {name} dropped before it answered: it may still list this hub."))),
                    Err(e) => (None, Some(format!("{name} could not stop serving this hub ({}): it still lists this hub.", e.message))),
                };
                self.tailnet_forget(&op, target, released, note);
            }
        }
    }

    /// The machine listens over Tailscale: switch the target's transport (same id), close the
    /// SSH connection, revoke HIRD's key if it installed one, and connect.
    fn tailnet_switch_now(&mut self, op: &OpId, target: &TargetId, r: TailnetEnrollResult) {
        let Some(index) = self.settings.targets.iter().position(|t| t.id == *target) else {
            return self.tailnet_finish(op, Err(err(ErrorCode::TargetUnknown, "the target was removed meanwhile")));
        };
        let before = self.settings.targets[index].clone();
        let TargetTransport::Ssh(ssh) = before.transport.clone() else {
            return self.tailnet_finish(op, Err(unavailable("the target's route changed meanwhile; nothing was switched")));
        };
        let ident = Ident::from_transport(&ssh);
        let host = if r.host.trim().is_empty() { ssh.host.clone() } else { r.host.trim().trim_end_matches('.').to_owned() };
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
        enum Plan {
            Done(HubTailnetKey),
            Revoke { d: Arc<SshDefaults>, line: String, comment: String },
        }
        let plan = match (installed, defaults) {
            (None, _) => Plan::Done(HubTailnetKey::None),
            (Some(_), _) if !others.is_empty() => {
                Plan::Done(HubTailnetKey::Kept { reason: format!("{} still reaches this server over SSH with it.", others.join(", ")) })
            }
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
        // The secret the machine now holds, kept under the target's id before the switch: the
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
        // The new route, under the same id: threads and view state stay.
        let transport = TargetTransport::Tailnet(TailnetTransport { node: r.node.clone(), host, wsl: None });
        self.settings.targets[index].transport = transport;
        if let Err(e) = self.save_settings() {
            self.settings.targets[index] = before;
            let _ = secrets.restore(&r.node, previous.as_ref());
            return self.tailnet_finish(op, Err(hub_err(codes::TAILNET_UNAVAILABLE, format!("{} served over Tailscale, but the hub could not save the change: {}", ssh.host, e.message))));
        }
        let def = self.settings.targets[index].clone();
        if let Some(t) = self.targets.get_mut(target) {
            t.def = def;
        }
        self.tailnet_secret_renewed(&r.node, target);
        // Closing the SSH connection releases the server for Revoke (invariant 1).
        self.stop_target(target, state(ConnectionStatus::Connecting, Some("switching to Tailscale".into())));
        self.targets_changed();
        if let Some(Op { kind: Kind::Switch { needs, line, .. }, .. }) = self.tailnet_ops.ops.get_mut(op) {
            *needs = r.needs;
            if let Plan::Revoke { line: l, .. } = &plan {
                *line = Some(l.clone());
            }
        }
        match plan {
            Plan::Done(key) => self.tailnet_switched(op, target, key),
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
        self.tailnet_switched(op, &target, key);
    }

    fn tailnet_switched(&mut self, op: &OpId, target: &TargetId, key: HubTailnetKey) {
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        self.tailnet_progress(op, "switch", format!("Connecting to {name} over Tailscale…"));
        if self.targets.get(target).is_some_and(|t| t.def.enabled) {
            self.set_state(target, state(ConnectionStatus::Connecting, None));
            self.start_target(target);
        }
        let needs = match self.tailnet_ops.ops.get_mut(op) {
            Some(Op { kind: Kind::Switch { needs, .. }, .. }) => std::mem::take(needs),
            _ => Vec::new(),
        };
        let outcome = match self.targets.get(target) {
            Some(t) => Ok(to_value(&HubTailnetSwitchResult { switched: true, target: t.entry(), needs, key: Some(key) })),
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
        self.tailnet_begin(&op_id, client, id, None, Kind::Add { name: TargetName::new(trimmed), host, secret })?;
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
        let transport = TargetTransport::Tailnet(TailnetTransport { node: r.node.clone(), host, wsl: None });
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
            self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove)?;
            let note = format!("{sibling} is on the same machine and still uses it, so the machine keeps serving this hub.");
            self.tailnet_forget(&p.op_id, &p.id, None, Some(note));
            return Ok(None);
        }
        // The hub's entry lives on the machine's host side (`hubs.json` of the user whose listener
        // serves it); a WSL distro's `hirdd` has none, so a WSL target is never asked to release.
        if n.wsl.is_some() {
            self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove)?;
            let note = format!("{name} is a WSL distro, so its machine was not told: the machine still lists this hub.");
            self.tailnet_forget(&p.op_id, &p.id, None, Some(note));
            return Ok(None);
        }
        let conn = t.conn.as_ref().filter(|c| c.ready);
        let can_release = conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll));
        let connected = conn.is_some();
        self.tailnet_begin(&p.op_id, client, id, Some(p.id.clone()), Kind::Remove)?;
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

    // ── the machine's secret ────────────────────────────────────────────────────────────

    /// The name of the host (non-WSL) tailnet target of the machine `node`, other than `except`.
    pub(super) fn tailnet_host_target(&self, node: &str, except: Option<&TargetId>) -> Option<String> {
        self.settings
            .targets
            .iter()
            .find(|t| Some(&t.id) != except && matches!(&t.transport, TargetTransport::Tailnet(n) if n.node == node && n.wsl.is_none()))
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
                let result = HubTailnetMachinesResult { hub: hub.ok(), tailnet };
                self.reply(client, id, Ok(to_value(&result)));
            }
            Event::Hub { op, hub } => self.tailnet_on_hub(op, hub),
            Event::Progress { op, step, text } => {
                if self.tailnet_ops.ops.contains_key(&op) {
                    self.tailnet_progress(&op, step, text);
                }
            }
            Event::Revoked { op, ident, outcome } => self.tailnet_on_revoked(&op, ident, outcome),
            Event::Added { op, outcome } => self.tailnet_on_added(&op, outcome),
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
