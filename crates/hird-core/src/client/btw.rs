//! A volatile conversation owned by this window. It never uses the origin's draft or turn.
use super::*;
use hird_protocol::BtwSnapshot;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Operation {
    Start,
    Get,
    Send,
    Interrupt,
    Close,
    Promote,
}

pub struct BtwSession {
    pub source: ThreadKey,
    owner: String,
    pub draft: String,
    pub snapshot: Option<BtwSnapshot>,
    pub error: Option<String>,
    started: bool,
    busy: Option<Operation>,
    generation: u64,
    send_after_stop: bool,
    next_get: Instant,
    pub expired: bool,
    pub uncertain: bool,
}

impl BtwSession {
    pub fn busy(&self) -> bool {
        self.send_after_stop || self.busy.is_some_and(|op| op != Operation::Get)
    }
    pub fn promoting(&self) -> bool {
        self.busy == Some(Operation::Promote)
    }
    pub fn running(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.state == "running")
    }
    pub fn can_send(&self) -> bool {
        !self.expired
            && !self.uncertain
            && !self.busy()
            && !self.running()
            && !self.draft.trim().is_empty()
    }
    pub fn can_promote(&self) -> bool {
        !self.expired
            && !self.uncertain
            && !self.busy()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.state == "idle" || s.state == "stopped")
    }
}

fn token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes)
        .map_err(|e| format!("Could not create a private BTW session: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Client {
    pub fn btw_supported(&self, k: &ThreadKey) -> bool {
        self.state
            .transcripts
            .get(k)
            .and_then(|t| t.effective.as_ref())
            .is_some_and(|e| {
                e.capabilities
                    .contains(&hird_protocol::Capability::SideChat)
            })
    }
    pub fn btw_new(&mut self, key: &ThreadKey, draft: String) -> Result<String, String> {
        if !self.btw_supported(key) {
            return Err("BTW is unavailable for this conversation.".into());
        }
        let id = token()?;
        self.btw.insert(
            id.clone(),
            BtwSession {
                source: key.clone(),
                owner: token()?,
                draft,
                snapshot: None,
                error: None,
                started: false,
                busy: None,
                generation: 0,
                send_after_stop: false,
                next_get: Instant::now(),
                expired: false,
                uncertain: false,
            },
        );
        Ok(id)
    }

    pub fn btw_send(&mut self, id: &str) {
        let Some(s) = self.btw.get(id).filter(|s| s.can_send()) else {
            return;
        };
        let op = if s.started {
            Operation::Send
        } else {
            Operation::Start
        };
        self.btw_request(id, op);
    }
    pub fn btw_interrupt(&mut self, id: &str) {
        if self
            .btw
            .get(id)
            .is_some_and(|s| s.running() && !s.busy() && !s.expired)
        {
            self.btw_request(id, Operation::Interrupt);
        }
    }
    pub fn btw_stop_and_send(&mut self, id: &str) {
        if let Some(s) = self.btw.get_mut(id)
            && s.running()
            && !s.busy()
            && !s.expired
            && !s.uncertain
            && !s.draft.trim().is_empty()
            && self.state.hub.attached
            && !self.state.hub.reconnecting
        {
            s.send_after_stop = true;
            self.btw_request(id, Operation::Interrupt);
        }
    }
    pub fn btw_promote(&mut self, id: &str) {
        if self.btw.get(id).is_some_and(BtwSession::can_promote) {
            self.btw_request(id, Operation::Promote);
        }
    }
    pub fn btw_close(&mut self, id: &str) {
        if self.btw.get(id).is_some_and(BtwSession::promoting) {
            return;
        }
        if self.btw.get(id).is_some_and(|s| s.started && !s.expired) {
            self.btw_request(id, Operation::Close);
        }
        self.btw.remove(id);
    }

    /// Poll only a visible tab. Idle viewers keep the lease, while a running turn updates faster.
    pub fn btw_poll(&mut self, id: &str) -> Option<Duration> {
        let s = self.btw.get(id)?;
        if !s.started
            || s.expired
            || s.busy.is_some()
            || !self.state.hub.attached
            || self.state.hub.reconnecting
        {
            return None;
        }
        let delay = s.next_get.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            self.btw_request(id, Operation::Get);
            None
        } else {
            Some(delay)
        }
    }
    fn btw_request(&mut self, id: &str, op: Operation) {
        if !self.state.hub.attached || self.state.hub.reconnecting {
            return;
        }
        let op_id = (op == Operation::Promote).then(|| self.op_id());
        let Some(s) = self.btw.get_mut(id) else {
            return;
        };
        let mut params = json!({"btwId":id,"owner":s.owner});
        let method = match op {
            Operation::Start => {
                params["threadId"] = json!(s.source.thread);
                params["text"] = json!(s.draft);
                s.started = true;
                m::BTW_START
            }
            Operation::Send => {
                params["text"] = json!(s.draft);
                m::BTW_SEND
            }
            Operation::Get => m::BTW_GET,
            Operation::Close => m::BTW_CLOSE,
            Operation::Interrupt => m::BTW_INTERRUPT,
            Operation::Promote => {
                params["opId"] = json!(op_id);
                m::BTW_PROMOTE
            }
        };
        s.busy = Some(op);
        s.generation += 1;
        let gen_id = s.generation;
        let target = s.source.target.clone();
        self.routed(&target, method, params, Call::Btw(id.into(), op, gen_id));
    }
    pub(super) fn btw_result(
        &mut self,
        id: String,
        op: Operation,
        generation: u64,
        response: Result<Value, &ErrorObject>,
    ) {
        let Some(s) = self.btw.get_mut(&id).filter(|s| s.generation == generation) else {
            return;
        };
        s.busy = None;
        match response {
            Err(e) => {
                s.send_after_stop = false;
                s.error = Some(e.message.clone());
                if e.code == ErrorCode::OutcomeUnknown {
                    if op != Operation::Get {
                        s.uncertain = true;
                    }
                } else if op == Operation::Start {
                    s.started = false;
                } else if op == Operation::Get
                    && matches!(
                        e.code.as_str(),
                        "thread_not_found"
                            | "not_found"
                            | "unknown_session"
                            | "session_not_found"
                            | "invalid_params"
                            | "policy_denied"
                    )
                {
                    s.expired = true;
                    s.snapshot = None;
                    s.error =
                        Some("Nothing was saved. This BTW session is no longer available.".into());
                }
                s.next_get = Instant::now() + Duration::from_secs(5);
            }
            Ok(value) if op == Operation::Promote => {
                if let Ok(promoted) =
                    serde_json::from_value::<hird_protocol::BtwPromoteResult>(value)
                {
                    let k = ThreadKey::new(s.source.target.clone(), promoted.thread_id);
                    self.btw.remove(&id);
                    self.open(&k);
                } else {
                    s.uncertain = true;
                    s.error = Some("The promoted thread identity was not confirmed.".into());
                }
            }
            Ok(value) => {
                let Ok(snapshot) = serde_json::from_value::<BtwSnapshot>(value) else {
                    s.expired = true;
                    s.snapshot = None;
                    s.error = Some("Invalid BTW snapshot.".into());
                    return;
                };
                if snapshot.thread_id != s.source.thread || snapshot.btw_id != id {
                    s.expired = true;
                    s.snapshot = None;
                    s.error = Some("BTW snapshot identity changed.".into());
                    return;
                }
                if matches!(op, Operation::Start | Operation::Send) {
                    s.draft.clear();
                }
                s.error = if s.uncertain {
                    s.error.take()
                } else {
                    snapshot.error.clone()
                };
                let delay = if snapshot.state == "running" {
                    Duration::from_millis(750)
                } else {
                    Duration::from_secs(30)
                };
                s.next_get = Instant::now() + delay;
                let follow_up =
                    s.send_after_stop && matches!(snapshot.state.as_str(), "idle" | "stopped");
                if snapshot.state != "running" {
                    s.send_after_stop = false;
                }
                s.snapshot = Some(snapshot);
                if follow_up {
                    self.btw_send(&id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> (Client, String) {
        let mut c = Client::new(
            Box::new(crate::link::DetachedLink),
            "test",
            ClientId::new("fixture"),
        );
        let source = ThreadKey::new(TargetId::new("local"), ThreadId::new("origin"));
        let mut t = crate::transcript::Transcript::new();
        t.effective = Some(
            serde_json::from_value(json!({"capabilities":["sideChat"],"imageInput":"unknown"}))
                .unwrap(),
        );
        c.state.transcripts.insert(source.clone(), t);
        c.state.hub.attached = true;
        let id = c.btw_new(&source, "First question".into()).unwrap();
        c.btw_send(&id);
        (c, id)
    }

    fn snapshot(id: &str, state: &str) -> Value {
        json!({"btwId":id,"threadId":"origin","cutoff":"turn","state":state,"entries":[]})
    }
    #[test]
    fn only_a_confirmed_side_stop_sends_the_follow_up_once() {
        let (mut c, id) = opened();
        c.btw_result(
            id.clone(),
            Operation::Start,
            1,
            Ok(snapshot(&id, "running")),
        );
        c.btw.get_mut(&id).unwrap().draft = "Follow-up".into();
        c.btw_stop_and_send(&id);
        c.btw_result(
            id.clone(),
            Operation::Interrupt,
            2,
            Ok(snapshot(&id, "running")),
        );
        assert!(c.btw[&id].busy());
        c.btw_request(&id, Operation::Get);
        c.btw_result(id.clone(), Operation::Get, 3, Ok(snapshot(&id, "stopped")));
        assert_eq!(c.btw[&id].busy, Some(Operation::Send));
        assert_eq!(c.btw[&id].generation, 4);
        c.btw_result(id.clone(), Operation::Get, 3, Ok(snapshot(&id, "stopped")));
        assert_eq!(c.btw[&id].generation, 4);
        c.btw_result(
            id.clone(),
            Operation::Send,
            4,
            Err(&ErrorObject::new(
                ErrorCode::OutcomeUnknown,
                "connection lost",
            )),
        );
        assert!(c.btw[&id].uncertain);
        assert_eq!(c.btw[&id].draft, "Follow-up");
        c.btw_send(&id);
        assert_eq!(c.btw[&id].generation, 4);
    }

    #[test]
    fn different_origin_and_expired_snapshots_disclose_no_content() {
        let (mut c, id) = opened();
        let mut forged = snapshot(&id, "idle");
        forged["threadId"] = json!("different");
        c.btw_result(id.clone(), Operation::Start, 1, Ok(forged));
        assert!(c.btw[&id].expired && c.btw[&id].snapshot.is_none());
        let (mut c, id) = opened();
        c.btw_result(id.clone(), Operation::Start, 1, Ok(snapshot(&id, "idle")));
        c.btw_request(&id, Operation::Get);
        c.btw_result(
            id.clone(),
            Operation::Get,
            2,
            Err(&ErrorObject::new(ErrorCode::ThreadNotFound, "expired")),
        );
        assert!(c.btw[&id].expired && c.btw[&id].snapshot.is_none());
    }
}
