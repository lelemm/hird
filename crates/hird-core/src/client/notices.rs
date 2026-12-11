//! The shared footer and composer notices, including condition lifetimes.

use hird_protocol::{TargetId, attach};

use super::{Client, HostUpdatePhase, ThreadKey};

/// A live condition and the subject that owns its lifetime.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum NoticeCondition {
    HubLink,
    /// The attach link is being checked (its own condition: dismissing it never hides a loss).
    HubLinkCheck,
    TargetLink(TargetId),
    DaemonRestart(TargetId),
    DaemonUpdateFailed(TargetId),
    LiveView(ThreadKey),
    HostUpdate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    Error,
    Warning,
    Info,
}

/// A notice shown in the window or beside a thread's composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientError {
    /// Stable for this notice's lifetime, even when other notices are dismissed.
    pub id: u64,
    /// What it concerns.
    pub key: Option<ThreadKey>,
    /// Text.
    pub text: String,
    pub tone: NoticeTone,
    pub(super) condition: Option<NoticeCondition>,
}

impl NoticeTone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// Uppercase only the leading character of a notice, preserving the rest verbatim.
pub fn notice_sentence(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else { return String::new() };
    first.to_uppercase().chain(chars).collect()
}

impl ClientError {
    pub fn result(id: u64, key: Option<ThreadKey>, text: String) -> Self {
        Self { id, key, text: notice_sentence(&text), tone: NoticeTone::Error, condition: None }
    }
}

impl Client {
    pub(super) fn error(&mut self, key: Option<ThreadKey>, text: impl Into<String>) {
        self.result_notice(key, text.into(), NoticeTone::Error);
    }

    pub(super) fn result_notice(&mut self, key: Option<ThreadKey>, text: String, tone: NoticeTone) {
        let text = notice_sentence(&text);
        if self.errors.iter().any(|notice| notice.condition.is_none() && notice.key == key && notice.text == text && notice.tone == tone) {
            return;
        }
        self.next_error += 1;
        self.errors.push(ClientError { id: self.next_error, key, text, tone, condition: None });
    }

    pub(super) fn condition_notice(&mut self, condition: NoticeCondition, key: Option<ThreadKey>, text: String, tone: NoticeTone) {
        if self.dismissed_conditions.contains(&condition) {
            return;
        }
        if let Some(notice) = self.errors.iter_mut().find(|n| n.condition.as_ref() == Some(&condition)) {
            notice.text = text;
            return;
        }
        self.next_error += 1;
        self.errors.push(ClientError { id: self.next_error, key, text, tone, condition: Some(condition) });
    }

    pub(super) fn clear_condition(&mut self, condition: &NoticeCondition) {
        self.dismissed_conditions.remove(condition);
        self.errors.retain(|n| n.condition.as_ref() != Some(condition));
    }

    /// The current window status slot, shared by all renderers.
    pub fn window_notice(&self) -> Option<&ClientError> {
        self.errors.iter().rfind(|notice| notice.key.is_none())
    }

    /// Dismiss one local notice. A condition stays dismissed until this occurrence ends.
    pub fn dismiss_error(&mut self, id: u64, key: Option<&ThreadKey>) {
        if let Some(index) = self.errors.iter().position(|n| n.id == id && n.key.as_ref() == key) {
            if let Some(condition) = self.errors.remove(index).condition {
                self.dismissed_conditions.insert(condition);
            }
        }
    }

    pub(super) fn sync_target_notices(&mut self) {
        use attach::ConnectionStatus::{Connecting, Offline};
        let active = |condition: &NoticeCondition| match condition {
            NoticeCondition::TargetLink(id) => self.state.target(id).is_some_and(|target|
                target.entry.enabled && !target.daemon_updating() && offline_update_failure(target).is_none() && matches!(target.entry.state.status, Offline | Connecting)),
            NoticeCondition::DaemonUpdateFailed(id) => self.state.target(id).is_some_and(|target| offline_update_failure(target).is_some()),
            NoticeCondition::DaemonRestart(id) => self.state.target(id).is_some_and(|target|
                target.daemon_updating() && self.state.stopped_distro(id).is_none()),
            _ => true,
        };
        self.errors.retain(|n| n.condition.as_ref().is_none_or(&active));
        self.dismissed_conditions.retain(active);
        self.seen_connected_targets.retain(|id| self.state.target(id).is_some());
        self.seen_connected_targets.extend(self.state.targets.iter()
            .filter(|target| target.connected()).map(|target| target.entry.id.clone()));

        let conditions: Vec<_> = self.state.targets.iter().filter_map(|t| {
            let id = &t.entry.id;
            let name = &t.entry.name;
            if t.daemon_updating() && self.state.stopped_distro(id).is_none() {
                Some((NoticeCondition::DaemonRestart(id.clone()), format!("Updating the HIRD daemon on {name}…"), NoticeTone::Info))
            } else if let Some(text) = offline_update_failure(t) {
                Some((NoticeCondition::DaemonUpdateFailed(id.clone()), text, NoticeTone::Warning))
            } else if t.entry.enabled && t.entry.state.status == Offline && self.seen_connected_targets.contains(id) {
                Some((NoticeCondition::TargetLink(id.clone()), format!("Target {name} is offline. Reconnecting…"), NoticeTone::Warning))
            } else {
                None
            }
        }).collect();
        for (condition, text, tone) in conditions {
            self.condition_notice(condition, None, text, tone);
        }
    }

    pub(super) fn live_view_unavailable(&self, key: &ThreadKey) -> bool {
        let condition = NoticeCondition::LiveView(key.clone());
        self.dismissed_conditions.contains(&condition)
            || self.errors.iter().any(|notice| notice.condition.as_ref() == Some(&condition))
    }

    /// The shared Start it cards. Starting suppresses the current occurrence until it
    /// resolves, or the request fails and the user can try again.
    pub fn stopped_wsl_notices(&self) -> impl Iterator<Item = (TargetId, String)> + '_ {
        self.state.targets.iter().filter_map(|target| {
            let id = &target.entry.id;
            if self.start_target_pending(id) { return None; }
            self.state.stopped_distro(id)?;
            crate::header::composer_connection_notice(&self.state, id).map(|text| (id.clone(), text))
        })
    }

    /// Floating cards omit the stopped target already represented in the visible composer.
    pub fn floating_stopped_wsl_notices(&self, composer_target: Option<&TargetId>) -> impl Iterator<Item = (TargetId, String)> + '_ {
        let composer_target = composer_target.cloned();
        self.stopped_wsl_notices().filter(move |(id, _)| composer_target.as_ref() != Some(id))
    }

    pub(super) fn target_offline_notice(&mut self, id: &TargetId) {
        use attach::ConnectionStatus::{Connecting, Offline};
        if self.state.hub.reconnecting { return; }
        if let Some(target) = self.state.target(id)
            && target.entry.enabled && !target.daemon_updating()
            && matches!(target.entry.state.status, Connecting | Offline)
        {
            if let Some(text) = offline_update_failure(target) {
                self.condition_notice(NoticeCondition::DaemonUpdateFailed(id.clone()), None, text, NoticeTone::Warning);
            } else {
                let text = format!("Target {} is offline. Reconnecting…", target.entry.name);
                self.condition_notice(NoticeCondition::TargetLink(id.clone()), None, text, NoticeTone::Warning);
            }
        }
    }

    pub(super) fn refresh_host_update_notice(&mut self) {
        if let Some(update) = self.state.hub.host_update.as_ref().filter(|u| u.phase.active()) {
            let number = crate::update::build_number(&update.build).map_or(update.build.as_str().to_owned(), |n| n.to_string());
            let origin = if update.requested_here { "" } else { " (requested from another device)" };
            let text = match update.phase {
                HostUpdatePhase::Installing | HostUpdatePhase::Restarting =>
                    format!("Installing HIRD build {number}{origin}. The hub will restart."),
                _ => format!("Updating the hub to HIRD build {number}{origin}…"),
            };
            self.condition_notice(NoticeCondition::HostUpdate, None, text, NoticeTone::Info);
        } else {
            self.clear_condition(&NoticeCondition::HostUpdate);
        }
    }
}

fn offline_update_failure(target: &crate::state::TargetRecord) -> Option<String> {
    let state = &target.entry.state;
    if !target.entry.enabled || state.status != attach::ConnectionStatus::Offline {
        return None;
    }
    let update = state.update.as_ref().filter(|u| u.phase == attach::DaemonUpdatePhase::Stuck)?;
    let why = update.detail.as_deref().unwrap_or("The new daemon did not answer.");
    Some(format!("HIRD daemon update on {} stopped. {why} Choose Retry in Settings → Targets.", target.entry.name))
}

#[cfg(test)]
mod notice_tests {
    use super::*;
    use crate::client::Call;
    use serde_json::{Value, json};
    use hird_protocol::{ClientId, rpc::{ErrorCode, ErrorObject, Message}};
    use crate::transcript::Transcript;

    fn client() -> Client {
        let mut c = Client::new(Box::new(crate::link::DetachedLink), "test", ClientId::new("window"));
        c.on_result(Call::Hello, json!({ "build": "test", "targets": [
            { "id": "remote", "name": "devBox", "enabled": true, "transport": { "kind": "local" }, "state": { "status": "connected" } },
            { "id": "guest", "name": "WSL", "enabled": true, "transport": { "kind": "wsl", "distro": "ubuntu" }, "state": { "status": "connected" } }
        ] }));
        c.pending.clear();
        c
    }

    fn target(c: &mut Client, id: &str, state: Value) {
        c.handle(Message::notification(attach::names::TARGET_STATE, json!({ "id": id, "state": state })));
    }

    fn pending_id(c: &Client, by_call: impl Fn(&Call) -> bool) -> hird_protocol::rpc::RpcId {
        let mut ids = c.pending.iter().filter(|(_, call)| by_call(call)).map(|(id, _)| id);
        let id = ids.next().expect("expected a pending RPC").clone();
        assert!(ids.next().is_none(), "duplicate pending RPC");
        id
    }

    fn assert_occurrences(c: &mut Client, mut raise: impl FnMut(&mut Client), mut resolve: impl FnMut(&mut Client), condition: NoticeCondition) {
        let notices = |c: &Client| c.errors.iter().filter(|n| n.condition.as_ref() == Some(&condition)).map(|n| n.id).collect::<Vec<_>>();
        raise(c);
        let first = notices(c);
        assert_eq!(first.len(), 1);
        raise(c);
        assert_eq!(notices(c), first);
        resolve(c);
        assert!(notices(c).is_empty());
        raise(c);
        let second = notices(c);
        assert_eq!(second.len(), 1);
        assert_ne!(first, second);
        let key = c.errors.iter().find(|n| n.id == second[0]).unwrap().key.clone();
        c.dismiss_error(second[0], key.as_ref());
        raise(c);
        assert!(notices(c).is_empty());
        resolve(c);
        raise(c);
        let third = notices(c);
        assert_eq!(third.len(), 1);
        assert_ne!(second, third);
        c.dismiss_error(second[0], key.as_ref());
        assert_eq!(notices(c), third);
    }

    #[test]
    fn target_notice_clears_on_reconnect_and_reappears_for_each_outage() {
        let mut c = client();
        assert_occurrences(&mut c, |c| target(c, "remote", json!({ "status": "offline" })),
            |c| {
                target(c, "remote", json!({ "status": "connecting" }));
                target(c, "remote", json!({ "status": "connected" }));
            },
            NoticeCondition::TargetLink(TargetId::new("remote")));
        target(&mut c, "guest", json!({ "status": "offline" }));
        assert_eq!(c.errors.len(), 2);
        target(&mut c, "remote", json!({ "status": "connected" }));
        assert_eq!(c.errors.len(), 1);
        assert!(c.errors[0].text.contains("WSL"));
    }

    #[test]
    fn stuck_daemon_handover_shows_the_reason_and_retry_instead_of_reconnecting() {
        let mut c = client();
        target(&mut c, "remote", json!({ "status": "offline", "update": {
            "from": "0.1.0+1087", "to": "0.1.0+1090", "phase": "stuck",
            "forced": true, "detail": "previous writer has not finished stopping"
        } }));
        let notice = c.window_notice().unwrap();
        assert!(notice.text.contains("previous writer has not finished stopping"));
        assert!(notice.text.contains("Retry"));
        assert_eq!(notice.condition, Some(NoticeCondition::DaemonUpdateFailed(TargetId::new("remote"))));
        target(&mut c, "remote", json!({ "status": "connected" }));
        assert!(c.window_notice().is_none());
    }

    #[test]
    fn reconnection_preserves_an_unconfirmed_action_result() {
        let mut c = client();
        target(&mut c, "remote", json!({ "status": "offline" }));
        let error = ErrorObject::new(ErrorCode::OutcomeUnknown, "the project change may have taken effect");
        c.on_error(Call::TargetAction { target: TargetId::new("remote"), action: "change the project" }, &error);
        target(&mut c, "remote", json!({ "status": "connected" }));
        assert_eq!(c.errors.len(), 1);
        assert_eq!(c.errors[0].text, "Could not confirm the action to change the project on devBox: the project change may have taken effect");
        assert_eq!(c.errors[0].tone, NoticeTone::Error);
    }

    #[test]
    fn an_offline_action_refusal_survives_target_recovery() {
        for status in ["offline", "stopped", "incompatible"] {
            let mut c = client();
            target(&mut c, "remote", json!({ "status": status }));
            c.rename(&ThreadKey::new("remote", "chat"), "New title");
            let id = pending_id(&c, |call| matches!(call, Call::TargetAction { .. }));
            c.handle(Message::Error { id: Some(id), error: ErrorObject::new(ErrorCode::TargetOffline, "devBox is not connected") });
            target(&mut c, "remote", json!({ "status": "connected" }));
            let result = c.window_notice().unwrap();
            assert_eq!(result.text, "Could not rename the thread on devBox: devBox is not connected");
            assert_eq!(result.tone, NoticeTone::Error);
            assert!(result.condition.is_none());
            assert_eq!(c.errors.len(), 1);
        }
    }

    #[test]
    fn daemon_notice_clears_when_handover_ends() {
        assert_occurrences(&mut client(), |c| target(c, "remote", json!({
            "status": "connecting", "update": { "phase": "updating", "from": "old", "to": "new" }
        })), |c| target(c, "remote", json!({ "status": "connected" })),
            NoticeCondition::DaemonRestart(TargetId::new("remote")));
    }

    #[test]
    fn checking_the_hub_link_is_said_while_it_lasts_and_gives_way_to_a_loss() {
        let mut c = client();
        let checking = |c: &Client| c.errors.iter().filter(|n| n.condition == Some(NoticeCondition::HubLinkCheck)).count();
        c.set_link_checking(true);
        c.set_link_checking(true);
        assert_eq!(checking(&c), 1, "said once");
        assert!(c.state.hub.link_checking);
        c.set_link_checking(false);
        assert_eq!(checking(&c), 0, "gone when the hub answers");
        c.set_link_checking(true);
        c.connection_lost();
        assert_eq!(checking(&c), 0, "the loss replaces it");
        assert!(!c.state.hub.link_checking);
        assert!(c.errors.iter().any(|n| n.condition == Some(NoticeCondition::HubLink)));
        c.set_link_checking(true);
        assert_eq!(checking(&c), 0, "never while detached");
    }

    #[test]
    fn hub_notice_clears_only_after_a_successful_hello() {
        assert_occurrences(&mut client(), Client::connection_lost,
            |c| c.on_result(Call::Hello, json!({ "build": "test", "targets": [] })),
            NoticeCondition::HubLink);
    }

    #[test]
    fn stopped_distro_card_returns_on_a_new_stop_after_starting() {
        let mut c = client();
        let stopped = || json!({ "status": "stopped" });
        let guest = TargetId::new("guest");
        target(&mut c, "guest", stopped());
        target(&mut c, "guest", stopped());
        assert_eq!(c.stopped_wsl_notices().count(), 1);
        assert_eq!(c.floating_stopped_wsl_notices(None).count(), 1);
        assert_eq!(c.floating_stopped_wsl_notices(Some(&guest)).count(), 0);
        c.start_target(&guest);
        let id = pending_id(&c, |call| matches!(call, Call::StartTarget(_)));
        target(&mut c, "guest", json!({ "status": "connecting" }));
        target(&mut c, "guest", stopped());
        assert_eq!(c.stopped_wsl_notices().count(), 0, "a late Stopped report cannot restore the card");
        c.start_target(&guest);
        assert_eq!(pending_id(&c, |call| matches!(call, Call::StartTarget(_))), id);
        c.handle(Message::Response { id, result: json!({}) });
        target(&mut c, "guest", json!({ "status": "connected" }));
        assert_eq!(c.stopped_wsl_notices().count(), 0);
        target(&mut c, "guest", stopped());
        assert_eq!(c.stopped_wsl_notices().count(), 1);
    }

    #[test]
    fn live_view_recovery_retries_even_after_fallback_history_loaded() {
        for reconnect in [false, true] {
            let mut c = client();
            let key = ThreadKey::new("remote", "chat");
            c.open(&key);
            let id = pending_id(&c, |call| matches!(call, Call::Subscribe(k) if k == &key));
            c.handle(Message::Error { id: Some(id), error: ErrorObject::new(
                ErrorCode::from_wire("retention_journal_unavailable"), "storage is unavailable"
            ) });
            let history = pending_id(&c, |call| matches!(call, Call::Read(k) if k == &key));
            c.handle(Message::Response { id: history, result: json!({
                "items": [], "position": { "epoch": 1, "seq": 1 }, "prompts": []
            }) });
            assert!(c.state.transcripts[&key].is_loaded());
            assert!(c.live_view_unavailable(&key));
            if reconnect {
                target(&mut c, "remote", json!({ "status": "offline" }));
                target(&mut c, "remote", json!({ "status": "connected" }));
            } else {
                c.open(&key);
                c.open(&key);
            }
            let id = pending_id(&c, |call| matches!(call, Call::Subscribe(k) if k == &key));
            c.handle(Message::Response { id, result: json!({
                "mode": "reset", "epoch": 1, "headSeq": 1, "control": "free"
            }) });
            assert!(!c.live_view_unavailable(&key));
            assert!(c.errors.is_empty());
        }
    }

    #[test]
    fn reconnect_during_fallback_history_resubscribes_after_the_read() {
        for read_succeeds in [true, false] {
            let mut c = client();
            let key = ThreadKey::new("remote", "chat");
            c.open(&key);
            let id = pending_id(&c, |call| matches!(call, Call::Subscribe(k) if k == &key));
            c.handle(Message::Error { id: Some(id), error: ErrorObject::new(
                ErrorCode::from_wire("retention_journal_unavailable"), "storage is unavailable"
            ) });
            let history = pending_id(&c, |call| matches!(call, Call::Read(k) if k == &key));
            target(&mut c, "remote", json!({ "status": "offline" }));
            target(&mut c, "remote", json!({ "status": "connected" }));
            assert!(!c.pending.values().any(|call| matches!(call, Call::Subscribe(_))));

            c.handle(if read_succeeds {
                Message::Response { id: history, result: json!({
                    "items": [], "position": { "epoch": 1, "seq": 1 }, "prompts": []
                }) }
            } else {
                Message::Error { id: Some(history), error: ErrorObject::new(ErrorCode::TargetOffline, "the read lost its connection") }
            });
            let id = pending_id(&c, |call| matches!(call, Call::Subscribe(k) if k == &key));
            assert!(c.live_view_unavailable(&key));
            c.handle(Message::Response { id, result: json!({
                "mode": "reset", "epoch": 1, "headSeq": 1, "control": "free"
            }) });
            assert!(c.errors.is_empty());
        }
    }

    #[test]
    fn live_view_warning_clears_when_the_subscription_succeeds() {
        let key = ThreadKey::new("remote", "chat");
        let mut c = client();
        c.state.transcripts.insert(key.clone(), Transcript::new());
        assert_occurrences(&mut c,
            |c| c.on_error(Call::Subscribe(key.clone()), &ErrorObject::new(
                ErrorCode::from_wire("retention_journal_unavailable"), "storage is unavailable")),
            |c| c.on_result(Call::Subscribe(key.clone()), json!({ "mode": "reset", "epoch": 1, "headSeq": 1, "control": "free" })),
            NoticeCondition::LiveView(key.clone()));
    }

    #[test]
    fn host_update_progress_is_one_notice_until_the_operation_ends() {
        assert_occurrences(&mut client(), |c| c.on_host_update_progress(json!({
            "opId": "external", "build": "0.1.0+1200", "phase": "installing"
        })), |c| {
            c.on_host_update_progress(json!({ "opId": "external", "build": "0.1.0+1200", "phase": "succeeded" }));
        }, NoticeCondition::HostUpdate);
    }

    #[test]
    fn a_late_stop_is_quiet_but_a_real_failure_is_visible() {
        let mut c = client();
        let key = ThreadKey::new("remote", "chat");
        let t = c.state.transcripts.entry(key.clone()).or_default();
        t.active_turn = Some(hird_protocol::TurnId::new("ending"));
        for error in [
            ErrorObject::new(ErrorCode::TurnMismatch, "turn ending is not the running turn"),
            ErrorObject::new(ErrorCode::InternalError, "no active turn to interrupt"),
            ErrorObject::new(ErrorCode::PolicyDenied, "permission denied"),
        ] {
            let benign = error.code != ErrorCode::PolicyDenied;
            c.interrupt(&key);
            let id = c.pending.iter().find(|(_, call)| matches!(call, Call::Interrupt(k) if k == &key)).unwrap().0.clone();
            c.handle(Message::Error { id: Some(id), error });
            if benign { assert!(c.errors.is_empty()); }
        }
        assert_eq!(c.errors[0].text, "Could not stop the turn: permission denied");
    }

    #[test]
    fn notice_capitalization_preserves_paths_ids_and_unicode() {
        let mut c = client();
        c.error(None, "échec: /srv/Builds/HIRD.log (req-aBc)");
        c.error(None, "Échec: /srv/Builds/HIRD.log (req-aBc)");
        assert_eq!(c.errors.len(), 1);
        assert_eq!(c.errors[0].text, "Échec: /srv/Builds/HIRD.log (req-aBc)");
        assert_eq!(notice_sentence(""), "");
        assert_eq!(notice_sentence("/srv/Builds/HIRD.log"), "/srv/Builds/HIRD.log");
    }
}
