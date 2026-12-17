//! Voice call (docs/plan/voice-call.md): a speech-to-speech conversation with a thread through
//! its harness's own realtime surface. The client is the media peer; only SDP text and
//! transcript text cross HIRD's wire, never audio.
use super::{OpId, ThreadId};
use crate::macros::open_enum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

open_enum! {
    /// Where a call is.
    pub enum VoiceCallState fallback Unknown {
        /// The harness accepted the start; the SDP answer has not been sent yet.
        Connecting = "connecting",
        /// The answer was sent; media flows between the client and the service.
        Active = "active",
        /// The call is over: the last message for it.
        Ended = "ended",
    }
}

open_enum! {
    /// Who is speaking in a call transcript.
    pub enum VoiceCallRole fallback Unknown {
        /// The user.
        User = "user",
        /// The realtime model.
        Assistant = "assistant",
    }
}

/// A daily do-not-disturb range in the hub's local civil time (minutes after midnight).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallQuietPeriod {
    pub start_minute: u16,
    pub end_minute: u16,
}
impl AgentCallQuietPeriod {
    pub fn valid(self) -> bool {
        self.start_minute < 1440 && self.end_minute < 1440 && self.start_minute != self.end_minute
    }
    pub fn contains(self, minute: u16) -> bool {
        self.valid() && if self.start_minute < self.end_minute {
            self.start_minute <= minute && minute < self.end_minute
        } else {
            self.start_minute <= minute || minute < self.end_minute
        }
    }
}

/// The hub's effective IANA time zone for user-facing schedules and replies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserTimeZoneResult { pub time_zone: String }

/// Hub-owned policy for calls initiated by agents. Disabled by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentCallPolicy {
    #[default]
    Disabled,
    Ask,
    Always,
}

/// Current hub policy used to determine whether the MCP tool is published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallPolicyResult {
    pub policy: AgentCallPolicy,
}

/// The daemon stamps the thread and operation; confirmation is checked by the hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallParams {
    pub thread_id: ThreadId,
    pub op_id: OpId,
    pub reason: String,
    pub title: String,
    pub agent: String,
    pub confirm: bool,
}

/// Admission or terminal outcome of an agent-originated call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallResult {
    pub status: AgentCallStatus,
    /// Configured wait/ring timeout in seconds when `status` is `Ringing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_timeout_secs: Option<u32>,
}

/// Read-only lookup using the operation issued by this thread on this connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCallStatusParams {
    pub thread_id: ThreadId,
    pub op_id: OpId,
}

/// Typed outcome; only a timed callback choice requests a later call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentCallStatus {
    ApprovalRequired,
    Ringing,
    Answered,
    Declined,
    CallBackIn15Minutes,
    CallBackIn30Minutes,
    CallBackIn60Minutes,
    UserWillCallBackLater,
    NoAnswer,
    Withdrawn,
    Unavailable,
    OutcomeUnknown,
}

/// `voiceCall/start`: begin a call with a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallStartParams {
    /// Operation identity: an uncertain start is shown, never re-sent.
    pub op_id: OpId,
    /// The thread the call talks with (and acts in).
    pub thread_id: ThreadId,
    /// The client's complete (non-trickle) SDP offer: an audio track and the realtime events
    /// data channel.
    pub sdp_offer: String,
    /// The language to speak with the user, as a BCP-47 tag (`pt-BR`). Absent: the harness's
    /// own default. Sent only where the thread's effective capabilities contain
    /// `voiceCallLanguage`; `hirdd` turns it into the least invasive instruction the harness
    /// takes (docs/plan/voice-call.md § Language).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Hub-only: a replacement call is parked until its media peer is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<bool>,
    /// Hub-only: reason of the exact accepted agent call invitation. Context, not authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_reason: Option<String>,
}

/// The call that started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallStartResult {
    /// Opaque, unique on its target.
    pub call_id: String,
}

/// `voiceCall/end`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallEndParams {
    /// The call.
    pub call_id: String,
}

/// Hub-owned presence signal for a live call. No arbitrary text or user impersonation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallPresenceParams {
    pub call_id: String,
    pub connected: bool,
}

/// `voiceCall/answer`: the service's SDP answer, once per call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallAnswerParams {
    /// The call.
    pub call_id: String,
    /// The remote description for the client's peer.
    pub sdp_answer: String,
}

/// `voiceCall/state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallStateParams {
    /// The call.
    pub call_id: String,
    /// Where it is now.
    pub state: VoiceCallState,
    /// Why it ended, in words for the user; absent after a normal end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `voiceCall/transcript`: what is being said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCallTranscriptParams {
    /// The call.
    pub call_id: String,
    /// Who speaks.
    pub role: VoiceCallRole,
    /// The whole current utterance of `role`; it **replaces** the previous `text` for `role`.
    pub text: String,
    /// The utterance is complete; the next message for `role` starts a new one.
    #[serde(rename = "final")]
    pub is_final: bool,
}
