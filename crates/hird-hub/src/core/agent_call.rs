//! Agent-originated invitations. Only the hub can authorize a ring; no microphone is
//! opened until the Android client explicitly starts the ordinary voice call.
use super::*;
use hird_protocol::{AgentCallParams, AgentCallPolicy, AgentCallResult, AgentCallStatus, AgentCallStatusParams, QuestionId, RequestRespondParams, RequestResponse};

const DESKTOP_IDLE: Duration = Duration::from_secs(120);
/// Bounded window for ICE gathering, provider setup and media confirmation after the user answers.
const CONNECT_TTL: Duration = Duration::from_secs(45);
/// Minimum cooldown between new call invitations so an early decline does not block later calls for 15+ min.
const RING_COOLDOWN: Duration = Duration::from_secs(45);
const APPROVAL_TTL: Duration = Duration::from_secs(300);
const MAX_HISTORY: usize = 1024;
type Identity = (TargetId, u64, ThreadId, OpId);

struct Proposal {
    reason: String,
    expires: Instant,
    approved: bool,
}
struct Invite {
    key: Identity,
    id: String,
    reason: String,
    title: String,
    agent: String,
    target_name: Option<TargetName>,
    /// Currently notified Android client, or `None` while waiting for an Android client to reconnect.
    client: Option<ClientKey>,
    expires: Instant,
    phase: Phase,
}

#[derive(PartialEq)]
enum Phase {
    Ringing,
    Preparing,
    Starting,
    Connecting(String), // daemon call ID; SDP acceptance alone cannot answer the invitation
}

impl Invite {
    fn status_at_expiry(&self) -> AgentCallStatus {
        match self.phase {
            Phase::Ringing => AgentCallStatus::NoAnswer,
            Phase::Starting => AgentCallStatus::OutcomeUnknown,
            Phase::Preparing | Phase::Connecting(_) => AgentCallStatus::Unavailable,
        }
    }

    fn matches(&self, client: ClientKey, id: &str) -> bool {
        self.client == Some(client) && self.id == id
    }

    fn claim(&mut self, client: ClientKey, target: &TargetId, thread: &ThreadId, id: &str) -> bool {
        if !matches!(self.phase, Phase::Ringing | Phase::Preparing) || !self.matches(client, id) || &self.key.0 != target || &self.key.2 != thread {
            return false;
        }
        if self.phase == Phase::Ringing {
            self.expires = Instant::now() + CONNECT_TTL;
        }
        self.phase = Phase::Starting;
        true
    }

    fn incoming_payload(&self, now: Instant) -> Value {
        let remaining_secs = self.expires.saturating_duration_since(now).as_secs().max(1);
        json!({
            "id": self.id,
            "threadId": hird_protocol::Address::new(&self.key.0, &self.key.2),
            "reason": self.reason,
            "title": self.title,
            "agent": self.agent,
            "target": self.target_name,
            "ringTimeoutSecs": remaining_secs,
        })
    }
}

#[derive(Default)]
pub(super) struct AgentCalls {
    proposals: HashMap<Identity, Proposal>,
    grants: HashSet<(TargetId, ThreadId)>,
    // Remember consumed operation ids for this hub lifetime; fail closed when full.
    consumed: HashSet<(TargetId, ThreadId, OpId)>,
    outcomes: HashMap<Identity, AgentCallStatus>,
    invite: Option<Invite>,
    last_ring: Option<Instant>,
    /// True once an Android client has attached during this hub session.
    seen_android: bool,
}

impl AgentCalls {
    pub(super) fn answer(&mut self, target: &TargetId, generation: u64, answer: &RequestRespondParams) {
        let Some(op) = answer.request_id.as_str().strip_prefix("mq-") else { return };
        let key = (target.clone(), generation, answer.thread_id.clone(), OpId::new(op));
        let Some(proposal) = self.proposals.get_mut(&key) else { return };
        let allowed = matches!(&answer.response, RequestResponse::Question(a)
            if a.answers.len() == 1 && a.answers.get(&QuestionId::new("q1")).is_some_and(|a|
                a.selected == ["Allow call"] && a.other.is_none() && !a.redacted));
        if allowed && proposal.expires > Instant::now() { proposal.approved = true; }
        else { self.proposals.remove(&key); }
    }
}

impl Core {
    fn agent_call_ring_secs(&self) -> u32 {
        self.settings.hub.effective_agent_call_ring_secs()
    }

    fn agent_call_result(&self, status: AgentCallStatus) -> Value {
        to_value(&AgentCallResult {
            status,
            ring_timeout_secs: (status == AgentCallStatus::Ringing).then(|| self.agent_call_ring_secs()),
        })
    }

    pub(super) fn agent_call_request(&mut self, source: &TargetId, generation: u64, id: RpcId, p: AgentCallParams) {
        let result = self.agent_call_invite(source, generation, p).map(|status| self.agent_call_result(status));
        self.respond_peer(source, generation, id, names::AGENT_CALL, result);
    }

    pub(super) fn agent_call_status_request(
        &mut self, source: &TargetId, generation: u64, id: RpcId, p: AgentCallStatusParams,
    ) {
        self.expire_agent_invite(Instant::now());
        let key = (source.clone(), generation, p.thread_id, p.op_id);
        let result = self.agent_calls.outcomes.get(&key).copied()
            .map(|status| self.agent_call_result(status))
            .ok_or_else(|| err(ErrorCode::InvalidParams, "No call outcome for this thread and operation."));
        self.respond_peer(source, generation, id, names::AGENT_CALL_STATUS, result);
    }

    fn agent_call_invite(&mut self, source: &TargetId, generation: u64, p: AgentCallParams) -> Result<AgentCallStatus, ErrorObject> {
        let policy = self.settings.hub.agent_call_policy;
        if policy == AgentCallPolicy::Disabled {
            return Err(err(ErrorCode::PolicyDenied, "Agent calls are disabled in HIRD Settings."));
        }
        if p.reason.trim().is_empty() || p.reason.len() > 400 || p.reason.chars().any(char::is_control)
            || p.op_id.as_str().len() != 36 || !p.op_id.as_str().bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(err(ErrorCode::InvalidParams, "Invalid call reason or operation identity."));
        }
        if self.retention.contains(&(source.clone(), p.thread_id.clone())) {
            return Err(err(ErrorCode::PolicyDenied, "The thread is reserved for a family action."));
        }
        let key = (source.clone(), generation, p.thread_id.clone(), p.op_id.clone());
        let used = (source.clone(), p.thread_id.clone(), p.op_id);
        if self.agent_calls.consumed.contains(&used) {
            return self.agent_calls.outcomes.get(&key).copied()
                .ok_or_else(|| err(ErrorCode::PolicyDenied, "This call operation was already submitted on another connection."));
        }
        if self.agent_calls.consumed.len() >= MAX_HISTORY {
            return Err(err(ErrorCode::LimitExceeded, "Agent call history is full."));
        }
        let client = self.clients.iter().filter(|(_, c)| c.hello == Hello::Attached
            && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Android))
            .map(|(id, _)| *id).min();
        if client.is_none() && !self.settings.hub.tailscale_attach && !self.agent_calls.seen_android {
            return Err(err(ErrorCode::TargetOffline, "No Android client is connected."));
        }
        if self.agent_calls.invite.is_some() || self.voice_calls.len() != 0
            || self.agent_calls.last_ring.is_some_and(|t| t.elapsed() < RING_COOLDOWN) {
            return Err(err(ErrorCode::LimitExceeded, "A call is already pending, active, or recently requested."));
        }
        if !p.confirm && self.agent_call_quiet_now() {
            return Err(err(ErrorCode::PolicyDenied, "The hub is in a Do not disturb period. Do not call the user now."));
        }
        if policy == AgentCallPolicy::Ask && !self.agent_calls.grants.contains(&(key.0.clone(), key.2.clone())) {
            if !p.confirm {
                if self.agent_calls.proposals.len() >= 32 || self.agent_calls.proposals.contains_key(&key) {
                    return Err(err(ErrorCode::LimitExceeded, "Duplicate or too many pending call requests."));
                }
                self.agent_calls.proposals.insert(key, Proposal { reason: p.reason, expires: Instant::now() + APPROVAL_TTL, approved: false });
                return Ok(AgentCallStatus::ApprovalRequired);
            }
            let approved = self.agent_calls.proposals.remove(&key).is_some_and(|a| a.approved && a.expires > Instant::now() && a.reason == p.reason);
            if !approved { return Err(err(ErrorCode::PolicyDenied, "No matching user authorization for this agent.")); }
            self.agent_calls.grants.insert((key.0.clone(), key.2.clone()));
        }
        if self.agent_call_quiet_now() {
            return Err(err(ErrorCode::PolicyDenied, "The hub is in a Do not disturb period. Do not call the user now."));
        }
        if self.clients.values().any(|c| c.hello == Hello::Attached
            && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Egui)
            && c.last_user_activity.is_some_and(|t| t.elapsed() < DESKTOP_IDLE)) {
            return Err(err(ErrorCode::PolicyDenied, "The user is active in a HIRD desktop client. Communicate in chat instead."));
        }
        let now = Instant::now();
        let ring_ttl = Duration::from_secs(u64::from(self.agent_call_ring_secs()));
        self.agent_calls.consumed.insert(used);
        self.agent_calls.last_ring = Some(now);
        // An invitation is not the operation identity. Every authorized call, including
        // a later callback, has its own fresh operation and a separate action identifier.
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_nanos();
        let invite_id = format!("invite-{stamp:x}-{}", self.agent_calls.consumed.len());
        let invite = Invite {
            key: key.clone(),
            id: invite_id,
            reason: p.reason,
            title: p.title.chars().filter(|c| !c.is_control()).take(120).collect(),
            agent: p.agent.chars().filter(|c| !c.is_control()).take(80).collect(),
            target_name: self.targets.get(source).map(|t| t.def.name.clone()),
            client,
            expires: now + ring_ttl,
            phase: Phase::Ringing,
        };
        if let Some(phone) = client {
            self.send_to(phone, Message::notification(attach::names::AGENT_CALL_INCOMING, invite.incoming_payload(now)));
        }
        self.agent_calls.outcomes.insert(key, AgentCallStatus::Ringing);
        self.agent_calls.invite = Some(invite);
        Ok(AgentCallStatus::Ringing)
    }

    /// "Call me" on a finished thread (P629): the phone rings as for an agent's call, with
    /// the same gates except the prior question — the user's own menu choice is the
    /// authorization *Require prior authorization* asks for. Do not disturb and desktop
    /// activity were checked by the caller. `Err` says why it cannot ring now.
    pub(super) fn finish_ring(&mut self, key: &Key, title: &str, state: &ThreadState) -> Result<(), &'static str> {
        if self.settings.hub.agent_call_policy == AgentCallPolicy::Disabled {
            return Err("Calls from agents is off");
        }
        let Some(conn) = self.targets.get(&key.0).and_then(|t| t.conn.as_ref()).filter(|c| c.ready) else {
            return Err("the target is not connected");
        };
        if !conn.session.features().is_some_and(|f| f.allows(&hird_protocol::Capability::VoiceCall)) {
            return Err("the target cannot hold a voice call");
        }
        // The connection offers calls for every thread; the thread's own instance decides
        // (`voiceCall/start` refuses a thread whose harness has none). Unknown: no ring.
        let instance = self.index_feed.sent.get(key).map(|(s, _)| &s.instance);
        if !instance.and_then(|i| conn.transcribers.iter().find(|p| &p.instance == i))
            .is_some_and(|p| hird_protocol::has_capability(&p.capabilities, &hird_protocol::Capability::VoiceCall)) {
            return Err("this thread's harness cannot hold a voice call");
        }
        let generation = conn.generation;
        let client = self.clients.iter().filter(|(_, c)| c.hello == Hello::Attached
            && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Android))
            .map(|(id, _)| *id).min()
            .ok_or("no phone is attached")?;
        if self.agent_calls.invite.is_some() || self.voice_calls.len() != 0
            || self.agent_calls.last_ring.is_some_and(|t| t.elapsed() < RING_COOLDOWN) {
            return Err("a call is pending, active, or was just made");
        }
        if self.agent_calls.outcomes.len() >= MAX_HISTORY {
            return Err("the call history is full");
        }
        let now = Instant::now();
        let ring_ttl = Duration::from_secs(u64::from(self.agent_call_ring_secs()));
        self.agent_calls.last_ring = Some(now);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_nanos();
        let invite_id = format!("finished-{stamp:x}");
        let reason = format!("You asked to be called when this thread finished. It finished: {}.",
            super::finish_notice::state_word(state).to_lowercase());
        let op = OpId::new(&invite_id);
        let ident = (key.0.clone(), generation, key.1.clone(), op);
        let invite = Invite {
            key: ident.clone(),
            id: invite_id,
            reason,
            title: title.chars().filter(|c| !c.is_control()).take(120).collect(),
            agent: "HIRD".into(),
            target_name: self.targets.get(&key.0).map(|t| t.def.name.clone()),
            client: Some(client),
            expires: now + ring_ttl,
            phase: Phase::Ringing,
        };
        self.send_to(client, Message::notification(attach::names::AGENT_CALL_INCOMING, invite.incoming_payload(now)));
        self.agent_calls.outcomes.insert(ident, AgentCallStatus::Ringing);
        self.agent_calls.invite = Some(invite);
        Ok(())
    }

    fn clear_agent_invite(&mut self, status: AgentCallStatus) {
        if let Some(invite) = self.agent_calls.invite.take() {
            self.agent_calls.outcomes.insert(invite.key, status);
            if let Some(client) = invite.client {
                self.send_to(client, Message::notification(attach::names::AGENT_CALL_INCOMING, Value::Null));
            }
        }
    }

    fn expire_agent_invite(&mut self, now: Instant) {
        if let Some(invite) = self.agent_calls.invite.as_ref().filter(|i| i.expires <= now) {
            let stop = match &invite.phase {
                Phase::Connecting(id) => Some((invite.key.0.clone(), id.clone())),
                _ => None,
            };
            self.clear_agent_invite(invite.status_at_expiry());
            if let Some((target, id)) = stop {
                self.voice_call_connect_timeout(&target, &id);
            }
        }
    }

    fn withdraw_ringing_agent_invite(&mut self) {
        if self.agent_calls.invite.as_ref().is_some_and(|i| i.phase == Phase::Ringing) {
            self.clear_agent_invite(AgentCallStatus::Withdrawn);
        }
    }

    pub(super) fn agent_call_user_activity(&mut self, client: ClientKey) {
        if let Some(c) = self.clients.get_mut(&client)
            && c.hello == Hello::Attached
            && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Egui) {
            c.last_user_activity = Some(Instant::now());
            self.withdraw_ringing_agent_invite();
        }
    }

    pub(super) fn agent_call_policy_changed(&mut self) {
        self.agent_calls.proposals.clear();
        self.agent_calls.grants.clear();
        self.withdraw_ringing_agent_invite();
    }
    pub(super) fn agent_call_android_attached(&mut self, client: ClientKey) {
        self.agent_calls.seen_android = true;
        let now = Instant::now();
        self.expire_agent_invite(now);
        if let Some(invite) = self.agent_calls.invite.as_mut()
            && invite.client.is_none()
            && invite.phase == Phase::Ringing
        {
            invite.client = Some(client);
            let payload = invite.incoming_payload(now);
            self.send_to(client, Message::notification(attach::names::AGENT_CALL_INCOMING, payload));
        }
    }

    pub(super) fn agent_call_window_closed(&mut self, client: ClientKey) {
        let now = Instant::now();
        self.expire_agent_invite(now);
        if let Some(invite) = self.agent_calls.invite.as_mut().filter(|i| i.client == Some(client)) {
            if invite.phase == Phase::Ringing && invite.expires > now {
                // Keep the invitation alive within its configured wait window so a phone that
                // drops and reconnects still rings. A phone often reattaches before its old
                // link is noticed closed: hand the ring to an Android client already attached.
                invite.client = None;
                let next = self.clients.iter().filter(|(id, c)| **id != client && c.hello == Hello::Attached
                    && c.message_device.as_ref().is_some_and(|d| d.kind == hird_protocol::MessageClientKind::Android))
                    .map(|(id, _)| *id).min();
                if let Some(next) = next {
                    self.agent_call_android_attached(next);
                }
            } else {
                let status = if invite.phase != Phase::Ringing { AgentCallStatus::OutcomeUnknown } else { AgentCallStatus::NoAnswer };
                self.clear_agent_invite(status);
            }
        }
    }
    pub(super) fn agent_call_target_closed(&mut self, target: &TargetId) {
        self.agent_calls.proposals.retain(|k, _| &k.0 != target);
        self.agent_calls.grants.retain(|(t, _)| t != target);
        if let Some(invite) = self.agent_calls.invite.as_ref().filter(|i| &i.key.0 == target) {
            let status = if invite.phase != Phase::Ringing { AgentCallStatus::OutcomeUnknown } else { AgentCallStatus::Withdrawn };
            self.clear_agent_invite(status);
        }
    }
    pub(super) fn agent_call_quiet_now(&self) -> bool {
        if self.settings.hub.agent_call_quiet_periods.is_empty() { return false; }
        use chrono::Timelike;
        let zone = self.settings.hub.effective_time_zone().parse::<chrono_tz::Tz>().unwrap_or(chrono_tz::UTC);
        let local = chrono::Utc::now().with_timezone(&zone);
        let minute = (local.hour() * 60 + local.minute()) as u16;
        self.settings.hub.agent_call_quiet_periods.iter().any(|p| p.contains(minute))
    }

    pub(super) fn agent_call_quiet_changed(&mut self) {
        if self.agent_calls.invite.is_some() && self.agent_call_quiet_now() { self.withdraw_ringing_agent_invite(); }
    }

    pub(super) fn agent_call_tick(&mut self, now: Instant) {
        self.expire_agent_invite(now);
        self.agent_call_quiet_changed();
        self.agent_calls.proposals.retain(|_, p| p.expires > now);
    }
    pub(super) fn agent_call_answer(&mut self, client: ClientKey, p: Value) -> Result<Value, ErrorObject> {
        let now = Instant::now();
        self.expire_agent_invite(now);
        let id = p["id"].as_str().ok_or_else(|| err(ErrorCode::InvalidParams, "Missing invitation ID"))?;
        if let Some(i) = self.agent_calls.invite.as_mut().filter(|i| i.matches(client, id) && i.phase == Phase::Ringing) {
            // One bounded extension for ICE gathering, provider setup and media confirmation.
            i.phase = Phase::Preparing;
            i.expires = now + CONNECT_TTL;
        }
        Ok(json!({}))
    }

    pub(super) fn agent_call_dismiss(&mut self, client: ClientKey, p: Value) -> Result<Value, ErrorObject> {
        let action: attach::AgentCallDismissParams = parse(p)?;
        self.expire_agent_invite(Instant::now());
        if self.agent_calls.invite.as_ref().is_some_and(|i| matches!(i.phase, Phase::Ringing | Phase::Preparing) && i.matches(client, &action.id)) {
            self.clear_agent_invite(action_status(action.action));
        }
        Ok(json!({}))
    }
    pub(super) fn claim_agent_invite(&mut self, client: ClientKey, target: &TargetId, thread: &ThreadId, id: &str) -> Option<String> {
        self.expire_agent_invite(Instant::now());
        self.agent_calls.invite.as_mut().and_then(|i| {
            i.claim(client, target, thread, id).then(|| i.reason.clone())
        })
    }

    pub(super) fn agent_call_started(&mut self, id: &str, call: &str) -> bool {
        self.expire_agent_invite(Instant::now());
        let Some(i) = self.agent_calls.invite.as_mut().filter(|i| i.id == id && i.phase == Phase::Starting) else {
            return false;
        };
        i.phase = Phase::Connecting(call.to_owned());
        true
    }

    pub(super) fn fail_agent_invite(&mut self, id: &str) {
        if self.agent_calls.invite.as_ref().is_some_and(|i| i.id == id && i.phase == Phase::Starting) {
            self.clear_agent_invite(AgentCallStatus::Unavailable);
        }
    }

    pub(super) fn agent_call_media_result(&mut self, target: &TargetId, call: &str, success: bool) {
        if success {
            self.expire_agent_invite(Instant::now());
        }
        if self.agent_calls.invite.as_ref().is_some_and(|i| &i.key.0 == target && matches!(&i.phase, Phase::Connecting(c) if c == call)) {
            self.clear_agent_invite(if success { AgentCallStatus::Answered } else { AgentCallStatus::Unavailable });
        }
    }
}

fn action_status(action: attach::AgentCallAction) -> AgentCallStatus {
    use attach::AgentCallAction::*;
    match action {
        Decline => AgentCallStatus::Declined,
        CallBackIn15Minutes => AgentCallStatus::CallBackIn15Minutes,
        CallBackIn30Minutes => AgentCallStatus::CallBackIn30Minutes,
        CallBackIn60Minutes => AgentCallStatus::CallBackIn60Minutes,
        UserWillCallBackLater => AgentCallStatus::UserWillCallBackLater,
        Unavailable => AgentCallStatus::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_invitation_can_be_claimed_and_only_once() {
        let target = TargetId::new("target");
        let thread = ThreadId::new("thread");
        let mut invite = Invite {
            key: (target.clone(), 42, thread.clone(), OpId::new("call-operation")),
            id: "new-invite".into(),
            reason: "Need confirmation".into(),
            title: "Task".into(),
            agent: "Codex".into(),
            target_name: Some(TargetName::new("box")),
            client: Some(8),
            expires: Instant::now() + CONNECT_TTL,
            phase: Phase::Ringing,
        };

        assert!(!invite.claim(8, &target, &thread, "previous-invite"));
        assert!(!invite.claim(9, &target, &thread, "new-invite"));
        assert!(!invite.claim(8, &target, &ThreadId::new("other-thread"), "new-invite"));
        assert_eq!(invite.status_at_expiry(), AgentCallStatus::NoAnswer);
        assert!(invite.claim(8, &target, &thread, "new-invite"));
        assert!(!invite.claim(8, &target, &thread, "new-invite"));
        assert_eq!(invite.status_at_expiry(), AgentCallStatus::OutcomeUnknown);
    }

    #[test]
    fn incoming_actions_have_distinct_terminal_outcomes() {
        for (params, expected) in [
            (json!({"id":"old-client"}), "declined"),
            (json!({"id":"invite","action":"callBackIn15Minutes"}), "callBackIn15Minutes"),
            (json!({"id":"invite","action":"callBackIn30Minutes"}), "callBackIn30Minutes"),
            (json!({"id":"invite","action":"callBackIn60Minutes"}), "callBackIn60Minutes"),
            (json!({"id":"invite","action":"userWillCallBackLater"}), "userWillCallBackLater"),
            (json!({"id":"invite","action":"unavailable"}), "unavailable"),
        ] {
            let request: attach::AgentCallDismissParams = serde_json::from_value(params).unwrap();
            assert_eq!(to_value(&AgentCallResult { status: action_status(request.action), ring_timeout_secs: None }), json!({"status":expected}));
        }
        assert!(serde_json::from_value::<attach::AgentCallDismissParams>(
            json!({"id":"invite","action":"callBackIn5Minutes"})
        ).is_err());
    }
}
