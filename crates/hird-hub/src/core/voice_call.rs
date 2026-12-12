//! Voice call signalling. Media remains between the renderer and its service.
//! A disconnected renderer has a bounded grace period; a new renderer must explicitly
//! resume with a fresh offer. Never replay a start or reuse a previous peer's SDP.
use super::{
    ClientKey, Core, ErrorCode, ErrorObject, HashMap, Message, Pending, RpcId, Target, TargetId,
    Value, attach, err, names, parse, to_value,
};
use hird_protocol::{ThreadId, VoiceCallEndParams, VoiceCallStartResult};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub(super) struct Calls {
    by_id: HashMap<(TargetId, String), Call>,
}

#[derive(Debug)]
struct Call {
    thread: ThreadId,
    owner: Option<ClientKey>,
    deadline: Option<Instant>,
    ending: bool,
    active: bool,
    provider_ended: bool,
    resume: Option<Resume>,
    media: Media,
    presence: Option<Presence>,
}

#[derive(Debug, PartialEq, Eq)]
enum Media {
    Connecting,
    Parked,
    Ready,
    Lost,
}

#[derive(Debug)]
struct Presence {
    connected: bool,
    remaining: u8,
    next: Instant,
}
impl Presence {
    fn new(connected: bool, now: Instant) -> Self {
        Self {
            connected,
            remaining: if connected { 2 } else { 3 },
            next: now,
        }
    }

    fn take_due(&mut self, now: Instant) -> Option<bool> {
        if self.remaining == 0 || self.next > now {
            return None;
        }
        self.remaining -= 1;
        self.next = now + Duration::from_secs(5);
        Some(self.connected)
    }
}

impl Call {
    fn media_changed(&mut self, connected: bool, now: Instant) {
        if connected {
            if matches!(self.media, Media::Parked | Media::Lost) {
                self.presence = Some(Presence::new(true, now));
            }
            self.media = Media::Ready;
        } else if self.media != Media::Lost {
            self.media = Media::Lost;
            self.presence = Some(Presence::new(false, now));
        }
    }

    fn presence_due(&mut self, now: Instant) -> Option<bool> {
        if self.ending
            || self.provider_ended
            || !self.active
            || self.deadline.is_some_and(|d| d <= now)
        {
            return None;
        }
        self.presence.as_mut()?.take_due(now)
    }
}

#[derive(Debug)]
struct Resume {
    client: ClientKey,
    id: RpcId,
    params: Value,
    parked: bool,
}

#[derive(Clone, Debug)]
pub(super) enum CallAsk {
    Start {
        thread: ThreadId,
        parked: bool,
        invite: Option<String>,
    },
    End,
    Quiet,
}

impl Calls {
    pub(super) fn len(&self) -> usize {
        self.by_id.len()
    }
    fn snapshot(&self) -> Value {
        to_value(
            &self
                .by_id
                .iter()
                .filter(|(_, c)| c.owner.is_none() && !c.ending)
                .map(|((target, id), c)| attach::ResumableVoiceCall {
                    target: target.clone(),
                    thread_id: c.thread.clone(),
                    call_id: id.clone(),
                    provider_ended: c.provider_ended,
                })
                .collect::<Vec<_>>(),
        )
    }
}

impl Core {
    fn voice_call_changed(&self) {
        self.notify_all(
            attach::names::VOICE_CALL_RESUMABLE,
            self.voice_calls.snapshot(),
        );
    }

    pub(super) fn voice_call_request(
        &mut self,
        client: ClientKey,
        id: &RpcId,
        method: &str,
        params: Value,
    ) -> Option<Result<Value, ErrorObject>> {
        if method == attach::names::VOICE_CALL_LIST {
            self.send_to(
                client,
                Message::notification(
                    attach::names::VOICE_CALL_RESUMABLE,
                    self.voice_calls.snapshot(),
                ),
            );
            return Some(Ok(serde_json::json!({})));
        }
        if method == attach::names::VOICE_CALL_START {
            let request = match parse::<attach::HubVoiceCallStartParams>(params) {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            };
            let thread = request.start.thread_id.clone();
            if request.incoming_call_id.is_some() && request.resume_call_id.is_some() {
                return Some(Err(err(
                    ErrorCode::InvalidParams,
                    "An incoming call cannot resume an interrupted call.",
                )));
            }
            if request.start.sdp_offer.trim().is_empty()
                || request.start.sdp_offer.len() > 64 * 1024
            {
                return Some(Err(err(
                    ErrorCode::InvalidParams,
                    "sdpOffer must be an SDP offer of at most 64 KiB",
                )));
            }
            let mut target_params = to_value(&request.start);
            // Only the hub can park a replacement or attach a claimed invitation reason.
            if let Some(fields) = target_params.as_object_mut() {
                fields.remove("parked");
                fields.remove("callReason");
            }
            let parked = request.reports_media_ready
                && request.resume_call_id.is_some()
                && self
                    .targets
                    .get(&request.target)
                    .and_then(|t| t.conn.as_ref())
                    .and_then(|c| c.session.features())
                    .is_some_and(|f| f.allows(&hird_protocol::Capability::VoiceCallPresence));
            if parked {
                target_params["parked"] = Value::Bool(true);
            }
            if let Some(call_id) = request.resume_call_id {
                let key = (request.target.clone(), call_id.clone());
                let Some(call) = self.voice_calls.by_id.get_mut(&key).filter(|c| {
                    c.thread == thread
                        && c.owner.is_none()
                        && !c.ending
                        && c.deadline.is_some_and(|d| d > Instant::now())
                }) else {
                    return Some(Err(err(
                        ErrorCode::InvalidParams,
                        "the interrupted call is no longer available; call again to start a new one",
                    )));
                };
                if call.provider_ended {
                    self.voice_calls.by_id.remove(&key);
                    self.voice_call_changed();
                    return self.voice_call_forward(
                        &request.target,
                        client,
                        id,
                        names::VOICE_CALL_START,
                        target_params,
                        CallAsk::Start {
                            thread,
                            parked,
                            invite: None,
                        },
                    );
                }
                // The installed harness exposes start/stop, not renegotiation with a new peer.
                // Wait for a definite end before opening the new transport on the same thread.
                call.ending = true;
                call.deadline = Some(Instant::now() + self.cfg.voice_call_stop_limit);
                call.resume = Some(Resume {
                    client,
                    id: id.clone(),
                    params: target_params,
                    parked,
                });
                self.voice_call_changed();
                self.voice_call_end_quietly(&request.target, &call_id);
                self.flush(&request.target);
                return None;
            }
            if self
                .voice_calls
                .by_id
                .iter()
                .any(|((target, _), c)| target == &request.target && c.thread == thread)
            {
                return Some(Err(err(
                    ErrorCode::LimitExceeded,
                    "a call is already running or interrupted on this thread; call again to resume when available",
                )));
            }
            if let Some(invite) = request.incoming_call_id.as_deref() {
                let Some(reason) = self.claim_agent_invite(client, &request.target, &thread, invite) else {
                    return Some(Err(err(
                        ErrorCode::PolicyDenied,
                        "This incoming call has expired, was answered, or was withdrawn.",
                    )));
                };
                target_params["callReason"] = Value::String(reason);
            }
            let result = self.voice_call_forward(
                &request.target,
                client,
                id,
                names::VOICE_CALL_START,
                target_params,
                CallAsk::Start {
                    thread,
                    parked,
                    invite: request.incoming_call_id.clone(),
                },
            );
            if result.is_some()
                && let Some(invite) = request.incoming_call_id.as_deref()
            {
                self.fail_agent_invite(invite);
            }
            return result;
        }
        let request = match parse::<attach::TargetVoiceCall<Value>>(params) {
            Ok(p) => p,
            Err(e) => return Some(Err(e)),
        };
        if !matches!(
            method,
            attach::names::VOICE_CALL_END
                | attach::names::VOICE_CALL_PAUSE
                | attach::names::VOICE_CALL_READY
        ) {
            return Some(Err(err(
                ErrorCode::MethodNotFound,
                "unknown voice call method",
            )));
        }
        let Some(call) = request
            .params
            .get("callId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Some(Err(err(ErrorCode::InvalidParams, "missing callId")));
        };
        let Some(active) = self
            .voice_calls
            .by_id
            .get_mut(&(request.target.clone(), call.clone()))
        else {
            return Some(Ok(serde_json::json!({})));
        };
        if active.owner != Some(client) {
            return Some(Err(err(ErrorCode::InvalidParams, "no such call")));
        }
        if method == attach::names::VOICE_CALL_READY {
            let connected = match request.params.get("connected") {
                None => true,
                Some(Value::Bool(connected)) => *connected,
                _ => {
                    return Some(Err(err(
                        ErrorCode::InvalidParams,
                        "connected must be a boolean",
                    )));
                }
            };
            if !active.ending {
                active.media_changed(connected, Instant::now());
                if connected && active.active {
                    self.agent_call_media_result(&request.target, &call, true);
                }
            }
            return Some(Ok(serde_json::json!({})));
        }
        if method == attach::names::VOICE_CALL_PAUSE {
            if !active.ending {
                active.owner = None;
                active.media_changed(false, Instant::now());
                active.deadline = Some(Instant::now() + self.cfg.voice_call_grace);
                self.agent_call_media_result(&request.target, &call, false);
                self.voice_call_changed();
            }
            return Some(Ok(serde_json::json!({})));
        }
        active.ending = true;
        active.deadline = Some(Instant::now() + self.cfg.voice_call_stop_limit);
        self.agent_call_media_result(&request.target, &call, false);
        self.voice_call_forward(
            &request.target,
            client,
            id,
            names::VOICE_CALL_END,
            request.params,
            CallAsk::End,
        )
    }

    fn voice_call_forward(
        &mut self,
        target: &TargetId,
        client: ClientKey,
        id: &RpcId,
        method: &'static str,
        params: Value,
        ask: CallAsk,
    ) -> Option<Result<Value, ErrorObject>> {
        let Some(target_state) = self.targets.get_mut(target) else {
            return Some(Err(err(ErrorCode::TargetUnknown, "no such target")));
        };
        let Some(conn) = target_state.ready_conn() else {
            return Some(Err(err(ErrorCode::TargetOffline, "target offline")));
        };
        if !conn
            .session
            .features()
            .is_some_and(|f| f.allows(&hird_protocol::Capability::VoiceCall))
        {
            return Some(Err(err(
                ErrorCode::CapabilityMissing,
                "voice calls are unavailable on this target",
            )));
        }
        match conn.session.request_value(method, params) {
            Ok(rid) => {
                conn.pending.insert(
                    rid,
                    Pending::VoiceCall {
                        client,
                        id: id.clone(),
                        ask,
                    },
                );
                self.flush(target);
                None
            }
            Err(e) => Some(Err(err(ErrorCode::InvalidParams, e.to_string()))),
        }
    }

    pub(super) fn voice_call_response(
        &mut self,
        target: &TargetId,
        client: ClientKey,
        id: RpcId,
        method: &str,
        ask: CallAsk,
        outcome: Result<Value, ErrorObject>,
    ) {
        if matches!(ask, CallAsk::Quiet) {
            return;
        }
        let invite = match &ask {
            CallAsk::Start { invite, .. } => invite.clone(),
            _ => None,
        };
        let outcome = outcome
            .and_then(|wire| self.decode_current(target, method, wire))
            .and_then(|result| {
                if let CallAsk::Start { thread, parked, .. } = ask {
                    let started: VoiceCallStartResult = parse(result.clone())?;
                    let owner = self.clients.contains_key(&client).then_some(client);
                    // A dropped window keeps its explicit resume path. A late start
                    // after setup expired on a still-attached phone must not outlive it.
                    if let Some(id) = invite.as_deref()
                        && owner.is_some()
                        && !self.agent_call_started(id, &started.call_id)
                    {
                        self.voice_call_end_quietly(target, &started.call_id);
                        return Err(err(ErrorCode::OutcomeUnknown, "The incoming call timed out before the service was ready."));
                    }
                    self.voice_calls.by_id.insert(
                        (target.clone(), started.call_id),
                        Call {
                            thread,
                            owner,
                            deadline: owner
                                .is_none()
                                .then(|| Instant::now() + self.cfg.voice_call_grace),
                            ending: false,
                            active: false,
                            provider_ended: false,
                            resume: None,
                            media: if owner.is_none() {
                                Media::Lost
                            } else if parked {
                                Media::Parked
                            } else {
                                Media::Connecting
                            },
                            presence: owner
                                .is_none()
                                .then(|| Presence::new(false, Instant::now())),
                        },
                    );
                    if owner.is_none() {
                        self.voice_call_changed();
                    }
                }
                Ok(result)
            });
        if outcome.is_err() && let Some(invite) = invite.as_deref() {
            self.fail_agent_invite(invite);
        }
        if let Some(c) = self.clients.get(&client) {
            let message = match outcome {
                Ok(result) => Message::Response { id, result },
                Err(error) => Message::Error {
                    id: Some(id),
                    error,
                },
            };
            let _ = c.tx.terminal_reply(message);
        }
        self.flush(target);
    }

    pub(super) fn voice_call_event(&mut self, target: &TargetId, method: &str, mut params: Value) {
        let Some(call) = params
            .get("callId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let key = (target.clone(), call);
        let Some(active) = self.voice_calls.by_id.get_mut(&key) else {
            return;
        };
        let owner = active.owner;
        if method == names::VOICE_CALL_STATE && params["state"] == "active" {
            active.active = true;
            if !active.ending && active.media == Media::Ready {
                self.agent_call_media_result(target, &key.1, true);
            }
        } else if method == names::VOICE_CALL_STATE && params["state"] == "ended" {
            if !active.ending
                && (active.owner.is_none() || (active.active && params["error"].is_string()))
            {
                // The service itself may have closed when the media path vanished.
                // Keep only the logical resume marker until the original deadline.
                active.owner = None;
                active.provider_ended = true;
                active
                    .deadline
                    .get_or_insert_with(|| Instant::now() + self.cfg.voice_call_grace);
                self.voice_call_changed();
            } else {
                let active = self.voice_calls.by_id.remove(&key).unwrap();
                if owner.is_none() {
                    self.voice_call_changed();
                }
                if let Some(resume) = active
                    .resume
                    .filter(|r| self.clients.contains_key(&r.client))
                {
                    let outcome = self.voice_call_forward(
                        target,
                        resume.client,
                        &resume.id,
                        names::VOICE_CALL_START,
                        resume.params,
                        CallAsk::Start {
                            thread: active.thread,
                            parked: resume.parked,
                            invite: None,
                        },
                    );
                    if let Some(outcome) = outcome {
                        self.reply(resume.client, resume.id, outcome);
                    }
                }
            }
            self.agent_call_media_result(target, &key.1, false);
        }
        let Some(client) = owner else { return };
        let name = match method {
            names::VOICE_CALL_ANSWER => attach::names::VOICE_CALL_ANSWER,
            names::VOICE_CALL_STATE => attach::names::VOICE_CALL_STATE,
            _ => attach::names::VOICE_CALL_TRANSCRIPT,
        };
        params["target"] = to_value(target);
        self.send_to(client, Message::notification(name, params));
    }

    pub(super) fn voice_call_connect_timeout(&mut self, target: &TargetId, id: &str) {
        let Some(call) = self.voice_calls.by_id.remove(&(target.clone(), id.to_owned())) else { return };
        if let Some(client) = call.owner {
            self.send_to(client, Message::notification(attach::names::VOICE_CALL_STATE,
                serde_json::json!({"target":target, "callId":id, "state":"ended",
                    "error":"The phone did not confirm a media connection in time."})));
        }
        self.voice_call_end_quietly(target, id);
        self.flush(target);
    }

    fn voice_call_end_quietly(&mut self, target: &TargetId, call: &str) {
        if let Some(c) = self.targets.get_mut(target).and_then(Target::ready_conn)
            && let Ok(rid) =
                c.session
                    .request::<hird_protocol::methods::VoiceCallEnd>(&VoiceCallEndParams {
                        call_id: call.to_owned(),
                    })
        {
            c.pending.insert(
                rid,
                Pending::VoiceCall {
                    client: 0,
                    id: RpcId::Number(0),
                    ask: CallAsk::Quiet,
                },
            );
        }
    }

    pub(super) fn voice_call_window_closed(&mut self, client: ClientKey) {
        let mut changed = false;
        for call in self.voice_calls.by_id.values_mut() {
            if call.owner == Some(client) {
                call.owner = None;
                call.media_changed(false, Instant::now());
                call.deadline = Some(
                    Instant::now()
                        + if call.ending {
                            self.cfg.voice_call_stop_limit
                        } else {
                            self.cfg.voice_call_grace
                        },
                );
                changed = true;
            }
            if call.resume.as_ref().is_some_and(|r| r.client == client) {
                call.resume = None;
            }
        }
        if changed {
            self.voice_call_changed();
        }
    }

    pub(super) fn voice_call_tick(&mut self, now: Instant) {
        let due: Vec<_> = self
            .voice_calls
            .by_id
            .iter_mut()
            .filter_map(|((target, id), call)| {
                let connected = call.presence_due(now)?;
                Some((target.clone(), id.clone(), connected))
            })
            .collect();
        for (target, call_id, connected) in due {
            if let Some(c) = self.targets.get_mut(&target).and_then(Target::ready_conn)
                && c.session
                    .features()
                    .is_some_and(|f| f.allows(&hird_protocol::Capability::VoiceCallPresence))
                && let Ok(rid) = c
                    .session
                    .request::<hird_protocol::methods::VoiceCallPresence>(
                        &hird_protocol::VoiceCallPresenceParams { call_id, connected },
                    )
            {
                c.pending.insert(
                    rid,
                    Pending::VoiceCall {
                        client: 0,
                        id: RpcId::Number(0),
                        ask: CallAsk::Quiet,
                    },
                );
                self.flush(&target);
            }
        }
        let expired: Vec<_> = self
            .voice_calls
            .by_id
            .iter()
            .filter(|(_, c)| c.deadline.is_some_and(|d| d <= now))
            .map(|(k, _)| k.clone())
            .collect();
        for (target, id) in expired {
            let call = self
                .voice_calls
                .by_id
                .remove(&(target.clone(), id.clone()))
                .unwrap();
            if let Some(resume) = call.resume {
                self.reply(
                    resume.client,
                    resume.id,
                    Err(err(
                        ErrorCode::OutcomeUnknown,
                        "the previous call did not confirm its end; no new call was started",
                    )),
                );
            }
            if let Some(client) = call.owner {
                self.send_to(
                    client,
                    Message::notification(
                        attach::names::VOICE_CALL_STATE,
                        serde_json::json!({"target": target, "callId": id, "state": "ended",
                        "error": "The target did not confirm the call ended."}),
                    ),
                );
            }
            if !call.ending && !call.provider_ended {
                self.voice_call_end_quietly(&target, &id);
                self.flush(&target);
            }
            self.voice_call_changed();
        }
    }

    pub(super) fn voice_call_target_closed(&mut self, target: &TargetId) {
        let calls: Vec<_> = self
            .voice_calls
            .by_id
            .keys()
            .filter(|(t, _)| t == target)
            .cloned()
            .collect();
        if calls.is_empty() {
            return;
        }
        for key in calls {
            let call = self.voice_calls.by_id.remove(&key).unwrap();
            if let Some(resume) = call.resume {
                self.reply(
                    resume.client,
                    resume.id,
                    Err(err(
                        ErrorCode::TargetOffline,
                        "the connection to the target dropped",
                    )),
                );
            }
            if let Some(client) = call.owner {
                let params = serde_json::json!({ "target": target, "callId": key.1, "state": "ended", "error": "the connection to the target dropped" });
                self.send_to(
                    client,
                    Message::notification(attach::names::VOICE_CALL_STATE, params),
                );
            }
        }
        self.voice_call_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_is_bounded_per_transition_and_stale_repetitions_are_replaced() {
        let now = Instant::now();
        let mut call = Call {
            thread: ThreadId::new("thread"),
            owner: None,
            deadline: None,
            ending: false,
            active: true,
            provider_ended: false,
            resume: None,
            media: Media::Connecting,
            presence: None,
        };
        call.media_changed(true, now);
        assert!(
            call.presence.is_none(),
            "a fresh call does not announce a reconnection"
        );
        call.media_changed(false, now);
        let every = Duration::from_secs(5);
        for i in 0..3 {
            let at = now + every * i;
            // A duplicate lost event (including pause after media failure) must not renew the burst.
            call.media_changed(false, at);
            let burst = call.presence.as_mut().unwrap();
            assert_eq!(burst.take_due(at), Some(false));
            assert_eq!(burst.take_due(at), None);
        }
        assert_eq!(
            call.presence.as_mut().unwrap().take_due(now + 3 * every),
            None
        );
        call.media_changed(true, now + 3 * every);
        let burst = call.presence.as_mut().unwrap();
        assert_eq!(burst.take_due(now + 3 * every), Some(true));
        assert_eq!(burst.take_due(now + 4 * every), Some(true));
        assert_eq!(burst.take_due(now + 5 * every), None);

        call.media = Media::Parked;
        call.presence = None;
        call.media_changed(true, now + 6 * every);
        assert_eq!(
            call.presence.as_mut().unwrap().take_due(now + 6 * every),
            Some(true)
        );
        call.media_changed(false, now + 7 * every);
        assert_eq!(
            call.presence.as_mut().unwrap().take_due(now + 7 * every),
            Some(false)
        );
        let next = now + 8 * every;
        call.ending = true;
        assert_eq!(
            call.presence_due(next),
            None,
            "End cancels outstanding notices"
        );
        call.ending = false;
        call.provider_ended = true;
        assert_eq!(
            call.presence_due(next),
            None,
            "provider closure cancels notices"
        );
        call.provider_ended = false;
        call.deadline = Some(next);
        assert_eq!(
            call.presence_due(next),
            None,
            "grace expiry cancels notices"
        );
    }
}
