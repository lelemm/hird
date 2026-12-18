//! `hub/tailnet/*` from Settings → Targets (docs/decisions/tailnet-transport.md): the machines
//! the hub can add, **Use Tailscale** on a connected SSH target, **Add machine…** through one
//! short SSH session the hub runs, and **Remove** of a tailnet target. The window holds only
//! what it shows ([`crate::tailnet_targets`]); the hub owns every connection (invariant 14).
//!
//! Each state-changing call has a fresh operation id. A lost answer is shown as not known,
//! never sent again (invariant 10). A password or passphrase leaves its zeroised
//! [`crate::ssh_setup::Secret`] only to be written into the one `hub/tailnet/add` request,
//! which is sent at once; it is never kept or logged (invariant 12).

use serde_json::{Value, json};
use hird_protocol::attach::{
    self, HubTailnetAddParams, HubTailnetAddResult, HubTailnetMachinesResult, HubTailnetProgress,
    HubTailnetRemoveParams, HubTailnetRemoveResult, HubTailnetSwitchParams, HubTailnetSwitchResult, TargetEntry,
};
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{TailnetNeed, TargetId, TargetName};

use super::{Call, Client, hub_names};
use crate::key::ThreadKey;
use crate::ssh_setup::Credential;
use crate::tailnet_targets::{AddMachine, AddPhase, MachineKey, TailnetOp, TailnetOpKind, TailnetOutcome};

/// The error code of `hub/tailnet/add` when the machine needs a password or key file.
const SIGN_IN_NEEDED: &str = "ssh_sign_in_needed";
/// The error code of `hub/ssh/reach` and `hub/tailnet/add` when no SSH server answers.
const UNREACHABLE: &str = "ssh_unreachable";

impl Client {
    /// Ask the hub for its own node and the machines it can add (on attach, when Settings →
    /// Targets opens, after the targets changed). Not asked of a hub without `hub/tailnet/*`.
    pub fn load_tailnet_machines(&mut self) {
        if !self.state.hub.tailnet_targets {
            self.state.tailnet.machines = None;
            return;
        }
        self.request(attach::names::TAILNET_MACHINES, json!({}), Call::TailnetMachines);
    }

    /// Which targets there are and how each is reached: a change asks for the machines again.
    pub(super) fn tailnet_roster(&self) -> Vec<(TargetId, Value)> {
        self.state.targets.iter().map(|t| (t.entry.id.clone(), serde_json::to_value(&t.entry.transport).unwrap_or_default())).collect()
    }

    pub(super) fn targets_changed_for_tailnet(&mut self, before: &[(TargetId, Value)]) {
        let present: Vec<TargetId> = self.state.targets.iter().map(|t| t.entry.id.clone()).collect();
        self.state.tailnet.warnings.retain(|id, _| present.contains(id));
        if self.tailnet_roster() != before {
            self.load_tailnet_machines();
        }
    }

    /// **Use Tailscale** on a connected SSH target, confirmed by the user. Returns whether it
    /// was sent (not while another tailnet operation waits for the hub).
    pub fn tailnet_switch(&mut self, target: &TargetId) -> bool {
        self.tailnet_op(target, TailnetOpKind::Switch)
    }

    /// **Remove** of a tailnet target, confirmed by the user: the hub tells the machine to stop
    /// serving it, then forgets it.
    pub fn tailnet_remove(&mut self, target: &TargetId) -> bool {
        self.tailnet_op(target, TailnetOpKind::Remove)
    }

    /// **Back to SSH** of a moved target that keeps its SSH route, confirmed by the user.
    pub fn tailnet_revert(&mut self, target: &TargetId) -> bool {
        if !self.state.target(target).is_some_and(|t| t.entry.previous_ssh.is_some()) {
            return false;
        }
        self.tailnet_op(target, TailnetOpKind::Revert)
    }

    pub(super) fn tailnet_op(&mut self, target: &TargetId, kind: TailnetOpKind) -> bool {
        if !self.state.hub.tailnet_targets || self.state.tailnet.busy() {
            return false;
        }
        let Some(name) = self.state.target(target).map(|t| t.entry.name.to_string()) else { return false };
        let op_id = self.op_id();
        let (method, params, call) = match kind {
            TailnetOpKind::Switch => (
                attach::names::TAILNET_SWITCH,
                serde_json::to_value(HubTailnetSwitchParams { op_id: op_id.clone(), id: target.clone() }),
                Call::TailnetSwitch(op_id.clone()),
            ),
            TailnetOpKind::Remove => (
                attach::names::TAILNET_REMOVE,
                serde_json::to_value(HubTailnetRemoveParams { op_id: op_id.clone(), id: target.clone() }),
                Call::TailnetRemove(op_id.clone()),
            ),
            TailnetOpKind::Revert => (
                attach::names::TAILNET_REVERT,
                serde_json::to_value(attach::HubTailnetRevertParams { op_id: op_id.clone(), id: target.clone() }),
                Call::TailnetRevert(op_id.clone()),
            ),
        };
        self.state.tailnet.add = None;
        self.state.tailnet.op = Some(TailnetOp { op_id, kind, target: target.clone(), name, progress: None, outcome: None });
        self.request(method, params.unwrap_or_default(), call);
        true
    }

    /// Close the finished operation's panel.
    pub fn tailnet_close_op(&mut self) {
        if self.state.tailnet.op.as_ref().is_some_and(|op| !op.running()) {
            self.state.tailnet.op = None;
        }
    }

    /// **Dismiss** under the operations the hub's stop cut short: the hub forgets them
    /// (`hub/tailnet/dismiss`, one per operation), and they are no longer shown.
    pub fn tailnet_dismiss_interrupted(&mut self) {
        let Some(Ok(r)) = &mut self.state.tailnet.machines else { return };
        let ops: Vec<_> = std::mem::take(&mut r.interrupted).into_iter().map(|i| i.op_id).collect();
        for op in ops {
            self.request(attach::names::TAILNET_DISMISS, json!({ "opId": op }), Call::Ignore);
        }
    }

    /// **Add machine…**: open the flow on the machine list (asked of the hub again).
    pub fn tailnet_add_open(&mut self) -> bool {
        if !self.state.hub.tailnet_targets || self.state.tailnet.busy() {
            return false;
        }
        self.state.tailnet.op = None;
        self.state.tailnet.add = Some(AddMachine::new());
        self.load_tailnet_machines();
        true
    }

    /// The user chose a listed machine (by its node id): its name and user come next.
    pub fn tailnet_add_choose(&mut self, node: &str) -> bool {
        let Some(machine) = self.state.tailnet.listed().iter().find(|m| !m.node.is_empty() && m.node == node).cloned() else {
            return false;
        };
        let Some(add) = self.state.tailnet.add.as_mut().filter(|a| a.phase == AddPhase::Choose) else { return false };
        add.name = machine.name.clone();
        add.machine = Some(machine);
        add.phase = AddPhase::Form;
        true
    }

    /// Back from the name and user to the machine list.
    pub fn tailnet_add_back(&mut self) {
        if let Some(add) = self.state.tailnet.add.as_mut().filter(|a| a.phase == AddPhase::Form) {
            add.phase = AddPhase::Choose;
            add.machine = None;
        }
    }

    /// Read the machine's host key (`hub/ssh/reach`) for the user to confirm, as SSH setup does.
    pub fn tailnet_add_reach(&mut self, name: &str, user: &str) -> bool {
        let Some(add) = self.state.tailnet.add.as_mut().filter(|a| matches!(a.phase, AddPhase::Form)) else { return false };
        let Some(machine) = &add.machine else { return false };
        let name = name.trim();
        add.name = if name.is_empty() { machine.name.clone() } else { name.to_owned() };
        add.user = Some(user.trim().to_owned()).filter(|u| !u.is_empty());
        add.key = None;
        add.progress = None;
        add.phase = AddPhase::Reaching;
        let params = json!({ "host": machine.host, "user": add.user });
        self.request(hub_names::SSH_REACH, params, Call::TailnetReach);
        true
    }

    /// The user confirmed the fingerprint: add the machine with no credentials (Tailscale SSH
    /// or the user's own `ssh` setup).
    pub fn tailnet_add_confirm(&mut self) -> bool {
        if !self.state.tailnet.add.as_ref().is_some_and(|a| a.phase == AddPhase::ConfirmHost) {
            return false;
        }
        self.tailnet_add_send(None)
    }

    /// Add again with a password or key file (a new operation). The secret is wiped as soon
    /// as the request is written.
    pub fn tailnet_add_sign_in(&mut self, credential: Credential) -> bool {
        let Some(add) = self.state.tailnet.add.as_mut().filter(|a| matches!(a.phase, AddPhase::SignIn { .. })) else {
            return false;
        };
        if matches!(&credential, Credential::KeyFile { path, .. } if path.trim().is_empty()) {
            // Asked before contacting the machine, as SSH setup does.
            add.phase = AddPhase::SignIn { error: Some("Choose a key file.".into()) };
            return false;
        }
        self.tailnet_add_send(Some(credential))
    }

    fn tailnet_add_send(&mut self, credential: Option<Credential>) -> bool {
        let op_id = self.op_id();
        let Some(add) = self.state.tailnet.add.as_mut() else { return false };
        let (Some(machine), Some(key)) = (&add.machine, &add.key) else { return false };
        let mut params = HubTailnetAddParams {
            op_id: op_id.clone(),
            name: TargetName::new(add.name.clone()),
            node: machine.node.clone(),
            host: machine.host.clone(),
            port: None,
            user: add.user.clone(),
            fingerprint: key.fingerprint.clone(),
            password: None,
            key_file: None,
            passphrase: None,
        };
        let with_credential = credential.is_some();
        match &credential {
            Some(Credential::Password(secret)) => params.password = Some(secret.expose().to_owned()),
            Some(Credential::KeyFile { path, passphrase }) => {
                params.key_file = Some(path.clone());
                params.passphrase = passphrase.as_ref().map(|p| p.expose().to_owned());
            }
            None => {}
        }
        drop(credential);
        let value = serde_json::to_value(&params).unwrap_or_default();
        // The copies in `params` are dropped here; the JSON goes out at once.
        drop(params);
        add.progress = None;
        add.phase = AddPhase::Adding { op: op_id.clone(), credential: with_credential };
        self.request(attach::names::TAILNET_ADD, value, Call::TailnetAdd(op_id));
        true
    }

    /// **Try again** after a failure: sign in again when the attempt used a credential, else
    /// start over from the name and user (the host key is read again).
    pub fn tailnet_add_try_again(&mut self) {
        let Some(add) = self.state.tailnet.add.as_mut() else { return };
        match &add.phase {
            AddPhase::Failed { credential: true, uncertain: false, .. } => add.phase = AddPhase::SignIn { error: None },
            AddPhase::Failed { .. } | AddPhase::Unreachable { .. } => {
                add.phase = AddPhase::Form;
                add.key = None;
            }
            _ => {}
        }
    }

    /// Close the flow (not while it waits for the hub).
    pub fn tailnet_add_close(&mut self) {
        if self.state.tailnet.add.as_ref().is_some_and(|a| !a.working()) {
            self.state.tailnet.add = None;
        }
    }

    pub(super) fn on_tailnet_progress(&mut self, params: Value) {
        let Ok(p) = serde_json::from_value::<HubTailnetProgress>(params) else { return };
        let tailnet = &mut self.state.tailnet;
        if let Some(op) = tailnet.op.as_mut().filter(|op| op.op_id == p.op_id && op.running()) {
            op.progress = Some(p.text);
        } else if let Some(add) = tailnet.add.as_mut().filter(|a| matches!(&a.phase, AddPhase::Adding { op, .. } if *op == p.op_id)) {
            add.progress = Some(p.text);
        }
    }

    pub(super) fn on_tailnet_result(&mut self, call: Call, result: Value) {
        match call {
            Call::TailnetMachines => {
                self.state.tailnet.machines = Some(
                    serde_json::from_value::<HubTailnetMachinesResult>(result).map_err(|_| "The hub's answer could not be read.".to_owned()),
                );
            }
            Call::TailnetSwitch(op) => {
                let outcome = match serde_json::from_value::<HubTailnetSwitchResult>(result) {
                    Ok(r) if r.switched => {
                        self.tailnet_warn(&r.target.id, r.needs.clone());
                        self.tailnet_entry(r.target);
                        TailnetOutcome::Switched { needs: r.needs, key: r.key, connected: r.connected }
                    }
                    Ok(r) => TailnetOutcome::NotSwitched { needs: r.needs },
                    Err(_) => TailnetOutcome::Failed { message: "The hub's answer could not be read.".into(), uncertain: true },
                };
                self.tailnet_finish(&op, outcome);
            }
            Call::TailnetRevert(op) => {
                let outcome = match serde_json::from_value::<attach::HubTailnetRevertResult>(result) {
                    Ok(r) => {
                        self.state.tailnet.warnings.remove(&r.target.id);
                        self.tailnet_entry(r.target);
                        TailnetOutcome::Reverted { note: r.note, setup_needed: r.setup_needed }
                    }
                    Err(_) => TailnetOutcome::Failed { message: "The hub's answer could not be read.".into(), uncertain: true },
                };
                self.tailnet_finish(&op, outcome);
            }
            Call::TailnetRemove(op) => {
                let (note, released) = match serde_json::from_value::<HubTailnetRemoveResult>(result) {
                    Ok(r) => (r.note, r.released),
                    Err(_) => (None, None),
                };
                if let Some(target) = self.state.tailnet.op.as_ref().filter(|o| o.op_id == op).map(|o| o.target.clone()) {
                    self.forget_target(&target);
                }
                self.tailnet_finish(&op, TailnetOutcome::Removed { note, released });
            }
            Call::TailnetReach => {
                let Some(add) = self.state.tailnet.add.as_mut().filter(|a| a.phase == AddPhase::Reaching) else { return };
                let algorithm = result["algorithm"].as_str().unwrap_or_default().to_owned();
                let fingerprint = result["fingerprint"].as_str().unwrap_or_default().to_owned();
                if fingerprint.is_empty() {
                    add.phase = AddPhase::Failed { message: "The hub did not say what the machine's host key is.".into(), credential: false, uncertain: false };
                } else {
                    add.key = Some(MachineKey { algorithm, fingerprint });
                    add.phase = AddPhase::ConfirmHost;
                }
            }
            Call::TailnetAdd(op) => {
                if !self.tailnet_adding(&op) {
                    return;
                }
                match serde_json::from_value::<HubTailnetAddResult>(result) {
                    Ok(r) => {
                        let target = r.target.id.clone();
                        self.tailnet_warn(&target, r.needs.clone());
                        self.tailnet_entry(r.target);
                        if let Some(add) = self.state.tailnet.add.as_mut() {
                            add.phase = AddPhase::Added { target, needs: r.needs };
                        }
                    }
                    Err(_) => {
                        if let Some(add) = self.state.tailnet.add.as_mut() {
                            add.phase = AddPhase::Failed {
                                message: "The hub's answer could not be read: whether the machine was added is not known.".into(),
                                credential: false,
                                uncertain: true,
                            };
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_tailnet_error(&mut self, call: Call, error: &ErrorObject) {
        let uncertain = error.code == ErrorCode::OutcomeUnknown;
        match call {
            Call::TailnetMachines => self.state.tailnet.machines = Some(Err(error.message.clone())),
            Call::TailnetSwitch(op) | Call::TailnetRemove(op) | Call::TailnetRevert(op) => {
                let Some(current) = self.state.tailnet.op.as_ref().filter(|o| o.op_id == op) else { return };
                let message = if uncertain {
                    let what = match current.kind {
                        TailnetOpKind::Switch => "switched to Tailscale",
                        TailnetOpKind::Remove => "removed",
                        TailnetOpKind::Revert => "switched back to SSH",
                    };
                    format!("The connection to the hub was lost before it answered: whether {} was {what} is not known. Check its row before trying again.", current.name)
                } else {
                    error.message.clone()
                };
                self.tailnet_finish(&op, TailnetOutcome::Failed { message, uncertain });
            }
            Call::TailnetReach => {
                let Some(add) = self.state.tailnet.add.as_mut().filter(|a| a.phase == AddPhase::Reaching) else { return };
                add.phase = if error.code.as_str() == UNREACHABLE {
                    AddPhase::Unreachable { message: error.message.clone() }
                } else {
                    AddPhase::Failed { message: error.message.clone(), credential: false, uncertain: false }
                };
            }
            Call::TailnetAdd(op) => {
                if !self.tailnet_adding(&op) {
                    return;
                }
                let Some(add) = self.state.tailnet.add.as_mut() else { return };
                let AddPhase::Adding { credential, .. } = add.phase else { return };
                add.progress = None;
                add.phase = if uncertain {
                    AddPhase::Failed {
                        message: format!(
                            "The connection to the hub was lost before it answered: whether {} was added is not known. Check the Tailscale list before trying again.",
                            add.name
                        ),
                        credential,
                        uncertain: true,
                    }
                } else if error.code.as_str() == SIGN_IN_NEEDED {
                    AddPhase::SignIn { error: credential.then(|| error.message.clone()) }
                } else if error.code.as_str() == UNREACHABLE {
                    AddPhase::Unreachable { message: error.message.clone() }
                } else {
                    AddPhase::Failed { message: error.message.clone(), credential, uncertain: false }
                };
            }
            _ => {}
        }
    }

    fn tailnet_adding(&self, op: &hird_protocol::OpId) -> bool {
        self.state.tailnet.add.as_ref().is_some_and(|a| matches!(&a.phase, AddPhase::Adding { op: o, .. } if o == op))
    }

    fn tailnet_finish(&mut self, op: &hird_protocol::OpId, outcome: TailnetOutcome) {
        if let Some(current) = self.state.tailnet.op.as_mut().filter(|o| &o.op_id == op) {
            current.outcome = Some(outcome);
            current.progress = None;
        }
    }

    /// What the machine still needs, as warnings on its row (forgotten when it has nothing).
    fn tailnet_warn(&mut self, target: &TargetId, needs: Vec<TailnetNeed>) {
        if needs.is_empty() {
            self.state.tailnet.warnings.remove(target);
        } else {
            self.state.tailnet.warnings.insert(target.clone(), needs);
        }
    }

    /// The hub's answer carries the target as it is now: show it before `hub/targets/changed`.
    pub(super) fn tailnet_entry(&mut self, entry: TargetEntry) {
        let before = self.tailnet_roster();
        let mut entries: Vec<TargetEntry> = self.state.targets.iter().map(|t| t.entry.clone()).collect();
        match entries.iter_mut().find(|e| e.id == entry.id) {
            Some(e) => *e = entry,
            None => entries.push(entry),
        }
        self.state.set_targets(entries);
        self.sync_target_notices();
        self.targets_changed_for_tailnet(&before);
    }

    /// A removed target leaves the window with its cached threads, as **Remove** does. The
    /// hub keeps their pinned, muted and settled marks by target id.
    fn forget_target(&mut self, target: &TargetId) {
        let before = self.tailnet_roster();
        self.state.targets.retain(|t| &t.entry.id != target);
        self.state.ssh_records.remove(target);
        let keys: Vec<ThreadKey> = self.state.threads.keys().filter(|k| &k.target == target).cloned().collect();
        for k in keys {
            self.state.remove_thread(&k);
        }
        self.targets_changed_for_tailnet(&before);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use hird_protocol::ClientId;
    use hird_protocol::attach::TargetTransport;
    use hird_protocol::rpc::{Message, RpcId};

    use super::*;
    use crate::link::HubLink;
    use crate::ssh_setup::Secret;

    #[derive(Default)]
    struct Wire {
        sent: Vec<Message>,
        inbox: VecDeque<Message>,
    }

    struct Mock(Rc<RefCell<Wire>>);

    impl HubLink for Mock {
        fn send(&mut self, message: Message) {
            self.0.borrow_mut().sent.push(message);
        }
        fn poll(&mut self) -> Option<Message> {
            self.0.borrow_mut().inbox.pop_front()
        }
    }

    fn last(wire: &Rc<RefCell<Wire>>, method: &str) -> (RpcId, Value) {
        wire.borrow()
            .sent
            .iter()
            .rev()
            .find_map(|m| match m {
                Message::Request { id, method: m, params } if m == method => Some((id.clone(), params.clone())),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{method} was not sent"))
    }

    fn sent(wire: &Rc<RefCell<Wire>>, method: &str) -> usize {
        wire.borrow().sent.iter().filter(|m| matches!(m, Message::Request { method: m, .. } if m == method)).count()
    }

    fn answer(wire: &Rc<RefCell<Wire>>, method: &str, result: Value) {
        let (id, _) = last(wire, method);
        wire.borrow_mut().inbox.push_back(Message::Response { id, result });
    }

    fn fail(wire: &Rc<RefCell<Wire>>, method: &str, code: &str, message: &str) {
        let (id, _) = last(wire, method);
        let error = ErrorObject::new(ErrorCode::from_wire(code), message);
        wire.borrow_mut().inbox.push_back(Message::Error { id: Some(id), error });
    }

    fn notify(wire: &Rc<RefCell<Wire>>, method: &str, params: Value) {
        wire.borrow_mut().inbox.push_back(Message::Notification { method: method.into(), params });
    }

    fn ssh_target() -> Value {
        json!({ "id": "s1", "name": "box", "transport": { "kind": "ssh", "host": "box.example.com" }, "enabled": true,
            "state": { "status": "connected", "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": true } } })
    }

    fn tailnet_target(id: &str, name: &str, node: &str) -> Value {
        json!({ "id": id, "name": name, "transport": { "kind": "tailnet", "node": node, "host": format!("{name}.tail0.ts.net") }, "enabled": true,
            "state": { "status": "connected" } })
    }

    fn attached() -> (Client, Rc<RefCell<Wire>>) {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
        answer(&wire, "hub/hello", json!({ "build": "b", "tailnetTargets": true, "targets": [ssh_target()] }));
        c.pump();
        assert!(c.state.hub.tailnet_targets);
        answer(&wire, attach::names::TAILNET_MACHINES, json!({
            "hub": { "node": "nHub", "name": "hub" },
            "tailnet": { "machines": [{ "name": "spare", "host": "spare.tail0.ts.net", "os": "linux", "tailscaleSsh": true, "node": "nSpare" }] }
        }));
        c.pump();
        assert!(c.state.tailnet.hub_known());
        (c, wire)
    }

    #[test]
    fn dismissing_interrupted_operations_tells_the_hub_once_each() {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
        answer(&wire, "hub/hello", json!({ "build": "b", "tailnetTargets": true, "targets": [ssh_target()] }));
        c.pump();
        answer(&wire, attach::names::TAILNET_MACHINES, json!({
            "hub": { "node": "nHub", "name": "hub" },
            "tailnet": { "machines": [] },
            "interrupted": [{ "opId": "op-8", "text": "a", "atMs": 1 }, { "opId": "op-9", "text": "b", "atMs": 2 }]
        }));
        c.pump();
        assert_eq!(c.state.tailnet.interrupted().len(), 2);
        c.tailnet_dismiss_interrupted();
        c.pump();
        assert!(c.state.tailnet.interrupted().is_empty());
        assert_eq!(sent(&wire, attach::names::TAILNET_DISMISS), 2);
        let (_, params) = last(&wire, attach::names::TAILNET_DISMISS);
        assert_eq!(params, json!({ "opId": "op-9" }));
        c.tailnet_dismiss_interrupted();
        c.pump();
        assert_eq!(sent(&wire, attach::names::TAILNET_DISMISS), 2, "nothing left to dismiss");
    }

    #[test]
    fn an_older_hub_is_never_asked_for_its_tailnet() {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
        answer(&wire, "hub/hello", json!({ "build": "b", "targets": [ssh_target()] }));
        c.pump();
        assert_eq!(sent(&wire, attach::names::TAILNET_MACHINES), 0);
        assert!(!c.tailnet_switch(&TargetId::new("s1")) && !c.tailnet_add_open());
        assert_eq!(sent(&wire, attach::names::TAILNET_SWITCH), 0);
    }

    #[test]
    fn use_tailscale_follows_progress_and_switches_the_same_target_with_its_warnings() {
        let (mut c, wire) = attached();
        let s1 = TargetId::new("s1");
        assert!(c.tailnet_switch(&s1));
        assert!(!c.tailnet_switch(&s1), "one operation at a time");
        let (_, params) = last(&wire, attach::names::TAILNET_SWITCH);
        assert_eq!(params["id"], "s1");
        let op = params["opId"].as_str().unwrap().to_owned();
        notify(&wire, attach::names::TAILNET_PROGRESS, json!({ "opId": op, "step": "enroll", "text": "Installing HIRD's service on box…" }));
        notify(&wire, attach::names::TAILNET_PROGRESS, json!({ "opId": "op-other", "step": "revoke", "text": "not ours" }));
        c.pump();
        assert_eq!(c.state.tailnet.op.as_ref().unwrap().progress.as_deref(), Some("Installing HIRD's service on box…"));
        answer(&wire, attach::names::TAILNET_SWITCH, json!({
            "switched": true, "target": tailnet_target("s1", "box", "nBox"),
            "needs": [{ "kind": "linger", "message": "The service stops when you log out.", "command": "sudo loginctl enable-linger me" }],
            "key": { "kind": "removeByHand", "line": "ssh-ed25519 AAAA hird:h:1", "reason": "authorized_keys is read-only" }
        }));
        c.pump();
        assert!(matches!(c.state.target(&s1).unwrap().entry.transport, TargetTransport::Tailnet(_)), "the same id, now over Tailscale");
        assert_eq!(c.state.tailnet.warnings[&s1][0].kind, "linger");
        let op = c.state.tailnet.op.as_ref().unwrap();
        assert!(matches!(&op.outcome, Some(TailnetOutcome::Switched { key: Some(attach::HubTailnetKey::RemoveByHand { .. }), .. })));
        assert_eq!(sent(&wire, attach::names::TAILNET_SWITCH), 1);
        c.tailnet_close_op();
        assert!(c.state.tailnet.op.is_none());
    }

    #[test]
    fn a_machine_that_is_not_listening_is_not_switched_and_a_lost_answer_is_not_sent_again() {
        let (mut c, wire) = attached();
        let s1 = TargetId::new("s1");
        c.tailnet_switch(&s1);
        answer(&wire, attach::names::TAILNET_SWITCH, json!({
            "switched": false, "target": ssh_target(), "needs": [{ "kind": "tailscale", "message": "Tailscale is not running on box." }]
        }));
        c.pump();
        assert!(matches!(&c.state.tailnet.op.as_ref().unwrap().outcome, Some(TailnetOutcome::NotSwitched { needs }) if needs.len() == 1));
        assert!(matches!(c.state.target(&s1).unwrap().entry.transport, TargetTransport::Ssh(_)));
        assert!(c.state.tailnet.warnings.is_empty(), "the reason is the outcome, not a row warning");
        c.tailnet_close_op();

        c.tailnet_switch(&s1);
        c.connection_lost();
        let op = c.state.tailnet.op.as_ref().unwrap();
        assert!(matches!(&op.outcome, Some(TailnetOutcome::Failed { uncertain: true, message }) if message.contains("not known")));
        assert_eq!(sent(&wire, attach::names::TAILNET_SWITCH), 2, "never sent again on its own");
    }

    #[test]
    fn add_machine_confirms_the_host_key_then_signs_in_only_when_asked_with_a_new_operation() {
        let (mut c, wire) = attached();
        assert!(c.tailnet_add_open());
        assert!(!c.tailnet_add_choose("nOther"), "only a listed machine");
        assert!(c.tailnet_add_choose("nSpare"));
        assert_eq!(c.state.tailnet.add.as_ref().unwrap().name, "spare");
        assert!(c.tailnet_add_reach("", "dev"));
        let (_, reach) = last(&wire, hub_names::SSH_REACH);
        assert_eq!((reach["host"].as_str(), reach["user"].as_str()), (Some("spare.tail0.ts.net"), Some("dev")));
        answer(&wire, hub_names::SSH_REACH, json!({ "algorithm": "ssh-ed25519", "fingerprint": "SHA256:abc" }));
        c.pump();
        assert_eq!(c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::ConfirmHost);
        assert!(c.tailnet_add_confirm());
        let (_, first) = last(&wire, attach::names::TAILNET_ADD);
        assert_eq!((first["node"].as_str(), first["name"].as_str(), first["fingerprint"].as_str()), (Some("nSpare"), Some("spare"), Some("SHA256:abc")));
        assert!(first.get("password").is_none() && first.get("keyFile").is_none(), "Tailscale SSH or the user's own setup first");
        notify(&wire, attach::names::TAILNET_PROGRESS, json!({ "opId": first["opId"], "step": "signIn", "text": "Signing in to spare…" }));
        fail(&wire, attach::names::TAILNET_ADD, SIGN_IN_NEEDED, "spare asked for a password.");
        c.pump();
        assert_eq!(c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::SignIn { error: None });

        let mut secret = Secret::new();
        "hunter2".chars().for_each(|ch| secret.push(ch));
        assert!(!c.tailnet_add_sign_in(Credential::KeyFile { path: " ".into(), passphrase: None }), "a key file is asked for first");
        assert_eq!(sent(&wire, attach::names::TAILNET_ADD), 1);
        assert!(c.tailnet_add_sign_in(Credential::Password(secret)));
        let (_, second) = last(&wire, attach::names::TAILNET_ADD);
        assert_eq!(second["password"], "hunter2");
        assert_ne!(second["opId"], first["opId"], "each attempt is its own operation");
        fail(&wire, attach::names::TAILNET_ADD, "ssh_failed", "Permission denied.");
        c.pump();
        assert!(matches!(&c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::Failed { credential: true, message, .. } if message == "Permission denied."));
        c.tailnet_add_try_again();
        assert_eq!(c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::SignIn { error: None });
        let mut secret = Secret::new();
        "right".chars().for_each(|ch| secret.push(ch));
        c.tailnet_add_sign_in(Credential::Password(secret));
        answer(&wire, attach::names::TAILNET_ADD, json!({
            "target": tailnet_target("t9", "spare", "nSpare"), "needs": [{ "kind": "service", "message": "systemd refused." }]
        }));
        c.pump();
        let t9 = TargetId::new("t9");
        assert!(matches!(&c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::Added { target, .. } if *target == t9));
        assert!(c.state.target(&t9).is_some());
        assert_eq!(c.state.tailnet.warnings[&t9][0].message, "systemd refused.");
        assert_eq!(sent(&wire, attach::names::TAILNET_MACHINES), 3, "attach, Add machine…, and the new target");
        c.tailnet_add_close();
        assert!(c.state.tailnet.add.is_none());
    }

    #[test]
    fn a_machine_with_no_ssh_server_says_it_must_join_from_itself() {
        let (mut c, wire) = attached();
        c.tailnet_add_open();
        c.tailnet_add_choose("nSpare");
        c.tailnet_add_reach("spare", "");
        assert!(last(&wire, hub_names::SSH_REACH).1["user"].is_null());
        fail(&wire, hub_names::SSH_REACH, UNREACHABLE, "Connection refused.");
        c.pump();
        assert!(matches!(&c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::Unreachable { message } if message == "Connection refused."));
        c.tailnet_add_try_again();
        assert_eq!(c.state.tailnet.add.as_ref().unwrap().phase, AddPhase::Form);
    }

    #[test]
    fn removing_a_tailnet_target_forgets_it_and_keeps_the_hubs_note() {
        let wire = Rc::new(RefCell::new(Wire::default()));
        let mut c = Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w"));
        answer(&wire, "hub/hello", json!({ "build": "b", "tailnetTargets": true, "targets": [tailnet_target("t1", "box", "nBox")] }));
        c.pump();
        let t1 = TargetId::new("t1");
        c.state.tailnet.warnings.insert(t1.clone(), vec![TailnetNeed { kind: "linger".into(), message: "m".into(), command: None }]);
        assert!(c.tailnet_remove(&t1));
        assert_eq!(last(&wire, attach::names::TAILNET_REMOVE).1["id"], "t1");
        assert_eq!(sent(&wire, attach::names::TARGETS_REMOVE), 0, "a tailnet target is released, not only forgotten");
        answer(&wire, attach::names::TAILNET_REMOVE, json!({ "note": "box still lists this hub." }));
        c.pump();
        assert!(c.state.target(&t1).is_none());
        assert!(c.state.tailnet.warnings.is_empty());
        assert!(matches!(&c.state.tailnet.op.as_ref().unwrap().outcome, Some(TailnetOutcome::Removed { note: Some(n), .. }) if n.contains("still lists")));
    }
}
