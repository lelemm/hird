//! Voice call in the window controller (docs/plan/voice-call.md), shared by egui, Android and
//! Android. `hird-core` keeps the call (start, the SDP answer, what was said); the renderer
//! owns the media — its own WebRTC peer, microphone and speaker — and this decides when a call
//! is offered and builds the composer frame's `call` object. One call per window. Leaving the
//! thread does not end a call: it is a conversation with the thread, not with the composer.

use serde_json::{Value, json};
use hird_core::key::ThreadKey;
use hird_core::voice_call::{CallLine, CallOutcome, CallPhase};
use hird_protocol::VoiceCallRole;

use crate::app::HirdApp;

/// The controller's side of a voice call: the last call's end, for its thread, until the next
/// start there.
#[derive(Debug, Default)]
pub(crate) struct VoiceCallUi {
    last: Option<CallOutcome>,
    /// A start the controller refused (or hird-core did), for its thread.
    pub(crate) refused: Option<(ThreadKey, String)>,
    /// Renderer-local identity so repeated failures with identical text still change the frame.
    pub(crate) attempt: Option<(ThreadKey, String)>,
}

/// Call actions from Telecom are independent of the selected thread and startup snapshot.
/// The controller still validates the thread and invitation before forwarding any offer.
pub(crate) fn live_command(app: &HirdApp, command: &str, payload: &Value) -> bool {
    let id = match command {
        "shell.answerAgentCall" | "shell.dismissAgentCall" => &payload["id"],
        "shell.voiceCallStart" => &payload["incomingCallId"],
        "shell.voiceCallEnd" | "shell.voiceCallPause" | "shell.voiceCallReady" => {
            return app.voice_call.attempt.as_ref().is_some_and(|(key, id)| {
                payload["attemptId"] == *id && app.client.voice_call().is_some_and(|c| &c.key == key)
            });
        }
        _ => return false,
    };
    id.is_string() && app.client.incoming_agent_call.as_ref().is_some_and(|p| p["id"] == *id)
}

/// Where a composer's call is, as the renderers name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Idle,
    Starting,
    Connecting,
    Active,
    Ending,
    Error,
}

impl State {
    pub(crate) fn id(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Starting => "starting",
            State::Connecting => "connecting",
            State::Active => "active",
            State::Ending => "ending",
            State::Error => "error",
        }
    }
}

/// Whether `key` offers a call: the thread's effective capabilities have `voiceCall` (never
/// the provider kind, invariant 4).
pub(crate) fn offered(app: &HirdApp, key: &ThreadKey) -> bool {
    hird_core::voice_call::offered(app.client.state.transcripts.get(key).and_then(|t| t.effective.as_ref()))
}

/// The state of `key`'s call.
pub(crate) fn state(app: &HirdApp, key: &ThreadKey) -> State {
    match app.client.voice_call() {
        Some(c) if &c.key == key => match c.phase {
            CallPhase::Starting => State::Starting,
            CallPhase::Connecting => State::Connecting,
            CallPhase::Active => State::Active,
            CallPhase::Ending => State::Ending,
        },
        _ if error(app, key).is_some() => State::Error,
        _ => State::Idle,
    }
}

fn error<'a>(app: &'a HirdApp, key: &ThreadKey) -> Option<&'a str> {
    if let Some((k, why)) = &app.voice_call.refused
        && k == key
    {
        return Some(why);
    }
    app.voice_call.last.as_ref().filter(|o| &o.key == key).and_then(|o| o.error.as_deref())
}

/// A call runs in this window on another thread.
fn busy_elsewhere(app: &HirdApp, key: &ThreadKey) -> bool {
    app.client.voice_call().is_some_and(|c| &c.key != key)
}

/// `composer.callStart`: start a call with `key` from the renderer's complete SDP offer, in the
/// renderer's `language` or the window's ([`crate::voice_language`]). The last call's words and
/// error on that thread are cleared first.
pub(crate) fn start(app: &mut HirdApp, key: &ThreadKey, sdp_offer: String, language: Option<&str>) -> Result<(), String> {
    if !offered(app, key) {
        return Err("This thread cannot take a voice call.".into());
    }
    app.voice_call.refused = None;
    if app.voice_call.last.as_ref().is_some_and(|o| &o.key == key) {
        app.voice_call.last = None;
    }
    let started = if app.client.dictation().is_some() {
        Err("Finish the dictation first: the microphone is in use.".to_owned())
    } else {
        let language = crate::voice_language::language(app, language);
        app.client.voice_call_start(key, sdp_offer, language)
    };
    if let Err(why) = &started {
        app.voice_call.refused = Some((key.clone(), why.clone()));
    }
    started
}

/// `composer.callEnd`: hang up `key`'s call. Always allowed.
pub(crate) fn end(app: &mut HirdApp, key: &ThreadKey) {
    if app.client.voice_call().is_some_and(|c| &c.key == key) {
        app.client.voice_call_end();
    }
}

/// Every frame: the end of a call is kept for its composer.
pub(crate) fn upkeep(app: &mut HirdApp) {
    if let Some(outcome) = app.client.take_voice_call_outcome() {
        app.voice_call.last = Some(outcome);
    }
}

fn role(r: &VoiceCallRole) -> &'static str {
    match r {
        VoiceCallRole::Assistant => "assistant",
        _ => "user",
    }
}

fn lines(lines: &[CallLine]) -> Value {
    json!(lines.iter().map(|l| json!({ "role": role(&l.role), "text": l.text, "final": l.is_final })).collect::<Vec<_>>())
}

/// The composer frame's `call` object, when `key` offers a call (or one is running there).
pub(crate) fn shell_view(app: &HirdApp) -> Option<Value> {
    let key = app.client.voice_call().map(|c| &c.key)
        .or_else(|| app.voice_call.refused.as_ref().map(|(k, _)| k))
        .or_else(|| app.voice_call.last.as_ref().map(|o| &o.key))?;
    let mut result = view(app, key)?;
    result["key"] = json!(format!("thread:{key}"));
    if let Some((_, id)) = app.voice_call.attempt.as_ref().filter(|(k, _)| k == key) {
        result["attemptId"] = json!(id);
    }
    Some(result)
}

pub(crate) fn invited(app: &mut HirdApp, key: &ThreadKey, sdp: String, language: Option<&str>, invite: &str) {
    app.voice_call.refused = None;
    app.voice_call.last = None;
    let language = crate::voice_language::language(app, language);
    let result = if app.client.dictation().is_some() {
        Err("Finish dictation before answering the call.".into())
    } else {
        app.client.voice_call_start_invited(key, sdp, language, invite)
    };
    if let Err(error) = result { app.voice_call.refused = Some((key.clone(), error)); }
}

pub(crate) fn view(app: &HirdApp, key: &ThreadKey) -> Option<Value> {
    let running = app.client.voice_call().filter(|c| &c.key == key);
    if !offered(app, key) && running.is_none() && error(app, key).is_none() && !app.voice_call.last.as_ref().is_some_and(|o| &o.key == key) {
        return None;
    }
    let state = state(app, key);
    let resumable = running.is_none() && app.client.voice_call_resumable(key);
    let elsewhere = busy_elsewhere(app, key);
    let dictating = app.client.dictation().is_some();
    let (id, label, enabled, detail) = match state {
        State::Starting | State::Connecting => ("composer.callEnd", "Cancel call", true, "Connecting the call…"),
        State::Active => ("composer.callEnd", "End call", true, "Hang up"),
        State::Ending => ("composer.callEnd", "Ending…", false, "Hanging up"),
        State::Idle | State::Error => (
            "composer.callStart",
            if resumable { "Resume call" } else { "Call" },
            !elsewhere && !dictating,
            if elsewhere {
                "Another thread is on a call"
            } else if dictating {
                "Finish the dictation first"
            } else {
                "Talk with this thread — it can start work here, using your Codex plan"
            },
        ),
    };
    let status = if resumable {
        app.client.voice_call_resume_status(key).unwrap_or_default().to_owned()
    } else {
        match state {
            State::Starting | State::Connecting => "Connecting…".to_owned(),
            State::Active => "On a call with this thread".to_owned(),
            State::Ending => "Ending the call…".to_owned(),
            State::Error => error(app, key).unwrap_or_default().to_owned(),
            State::Idle => String::new(),
        }
    };
    let transcript = match running {
        Some(c) => lines(&c.transcript),
        None => app.voice_call.last.as_ref().filter(|o| &o.key == key).map_or_else(|| json!([]), |o| lines(&o.transcript)),
    };
    Some(json!({
        "incoming": app.client.incoming_agent_call.as_ref().filter(|p| p["threadId"].as_str() == Some(key.address().as_str())),
        "state": state.id(),
        "resumable": resumable,
        "callId": running.and_then(|c| c.call_id.as_deref()),
        // The renderer sets this as the remote description once per `callId`.
        "answer": running.filter(|c| matches!(c.phase, CallPhase::Connecting | CallPhase::Active)).and_then(|c| c.answer.as_deref()),
        "error": error(app, key),
        "transcript": transcript,
        "status": status,
        "button": { "id": id, "label": label, "enabled": enabled, "detail": detail },
    }))
}
