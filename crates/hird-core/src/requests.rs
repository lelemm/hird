//! Request cards: what a card shows in each request state (docs/03-protocol.md#request-states).

use hird_protocol::{
    AnsweredBy, ApprovalDecision, ClientId, DecisionKind, ItemBody, RequestBody, RequestItem, RequestResponse,
    RequestState, TurnId, TurnOrigin,
};

use crate::time;
use crate::transcript::Transcript;

/// The mask shown for a secret answer, everywhere.
pub const SECRET_MASK: &str = "••••••••";

pub const OPEN_WORKER: &str = "Open";
pub const OPEN_WORKER_TOOLTIP: &str = "Open worker thread";
pub const WORKER_FROM: &str = "From";
pub const EXPLAINING: &str = "Explaining…";
pub const WAITING_ELSEWHERE: &str = "Waiting for an answer in the other program.";
pub const COMMAND_COPY: &str = "Copy";
pub const COMMAND_COPIED: &str = "Copied";
pub const COMMAND_COPIED_SECONDS: f64 = 1.5;

pub fn approval_actor(has_folder: bool) -> &'static str {
    if has_folder { "· Started by an agent, not by you" } else { "Started by an agent, not by you" }
}

/// Collapsed approval command text and the two toggle captions, if needed.
pub fn approval_command_fold(command: &str) -> Option<(String, String, &'static str)> {
    const LINES: usize = 3;
    let count = command.lines().count();
    (count > LINES).then(|| (
        command.lines().take(LINES).collect::<Vec<_>>().join("\n"),
        format!("Show all {count} lines"),
        "Show fewer lines",
    ))
}

/// The approval details between the command surface and the decision controls.
pub enum ApprovalLine {
    Explaining,
    Change(String),
    Note(String),
    Metadata { folder: Option<String>, actor: Option<&'static str> },
}

pub fn approval_lines(
    approval: &hird_protocol::ApprovalRequest, explaining: bool, by_agent: bool,
) -> Vec<ApprovalLine> {
    let mut lines = Vec::new();
    if explaining { lines.push(ApprovalLine::Explaining); }
    lines.extend(approval.changes.iter().map(|change| ApprovalLine::Change(format!("{} {}", change.change, change.path))));
    lines.extend(approval_reason(approval).into_iter().chain(approval.scope.clone()).map(ApprovalLine::Note));
    if approval.cwd.is_some() || by_agent {
        lines.push(ApprovalLine::Metadata {
            folder: approval.cwd.as_ref().map(|cwd| cwd.as_str().to_owned()),
            actor: by_agent.then(|| approval_actor(approval.cwd.is_some())),
        });
    }
    lines
}

pub const DISMISS_QUESTION: &str = "Don't answer";
pub const DISMISS_CONFIRM: &str = "The agent won't get an answer from you. HIRD will record the question as dismissed by you.";
pub const DISMISS_AND_STOP: &str = "Don't answer and stop turn";
pub const DISMISS_STOP_CONFIRM: &str = "The harness can't dismiss this question on its own. HIRD will stop the agent's current turn. The agent won't get an answer from you, and HIRD will record the question as dismissed by you.";
pub const DISMISS_UNAVAILABLE: &str = "This question can't be dismissed while the harness is waiting for an answer.";
pub const DISMISS_STOP_PENDING: &str = "You chose not to answer. Waiting for the asking turn to end.";
pub const DISMISS_PENDING: &str = "Recording dismissal…";
pub const DISMISS_UNKNOWN: &str = "Outcome unknown · HIRD couldn't confirm whether the question was dismissed. The dismissal won't be sent again.";
pub const DISMISS_DELIVERY_UNKNOWN: &str = "Your dismissal was recorded. HIRD couldn't confirm delivery to the harness and won't send it again.";
pub const DISMISSED: &str = "Question dismissed by you";

pub fn dismissal_confirmation(request: &RequestItem) -> &'static str {
    if request.dismiss_stops_turn == Some(true) { DISMISS_STOP_CONFIRM } else { DISMISS_CONFIRM }
}

/// The exact turn that the confirmation must name to authorize an interruption.
pub fn dismissal_stop_turn<'a>(request: &RequestItem, turn: &'a TurnId) -> Option<&'a TurnId> {
    (request.dismiss_stops_turn == Some(true)).then_some(turn)
}

/// The optional daemon capability is authoritative. Never offer this on approvals or dialogs.
pub fn question_dismissible(request: &RequestItem) -> Option<bool> {
    (request.state == RequestState::Pending && matches!(&request.body, RequestBody::Question(_) | RequestBody::Form(_)))
        .then_some(request.dismissible).flatten()
}

/// The daemon accepted a confirmed stop-to-dismiss, but the asking turn has not ended yet.
pub fn dismissal_waiting_for_stop(request: &RequestItem) -> bool {
    question_dismissible(request) == Some(false) && request.dismiss_stops_turn == Some(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dismissal {
    Sending,
    Unknown,
}

impl Dismissal {
    pub fn status(self, waiting_for_stop: bool) -> &'static str {
        match (self, waiting_for_stop) {
            (Self::Sending, true) => DISMISS_STOP_PENDING,
            (Self::Sending, false) => DISMISS_PENDING,
            (Self::Unknown, _) => DISMISS_UNKNOWN,
        }
    }
}

pub const QUESTION_TITLE: &str = "Question";
pub const QUESTION_SUBMIT: &str = "Send answers";
pub const QUESTION_OTHER: &str = "Answer in my own words";
pub const QUESTION_TEXT_PLACEHOLDER: &str = "Your answer…";
pub const QUESTION_OTHER_PLACEHOLDER: &str = "Something else…";
pub const SUBMITTED_TITLE: &str = "Submitted";
pub const SUBMITTED_DETAIL: &str = "Sent · waiting for the agent to confirm";
pub const CONFIRMED_TITLE: &str = "Confirmed";
pub const CONFIRMED_BY_YOU: &str = "Answered by you";
pub const ELSEWHERE_TITLE: &str = "Resolved elsewhere";
pub const EXPIRED_TITLE: &str = "Expired";
pub const EXPIRED_DETAIL: &str = "No longer needed · the turn ended before this was answered.";
pub const UNKNOWN_TITLE: &str = "Outcome unknown";
pub const UNKNOWN_DETAIL: &str = "HIRD lost contact while sending your answer. It may or may not have arrived.";
pub const UNKNOWN_CHECK: &str = "Check latest status";
pub const UNKNOWN_NO_RETRY: &str = "Your answer will not be sent again.";

/// A question can be answered by selecting a choice or typing in its permitted free-text
/// field. Returns the first missing answer so both renderers can explain a disabled submit.
pub fn question_blocked(question: &hird_protocol::QuestionRequest, answers: &hird_protocol::QuestionAnswers) -> Option<String> {
    question.questions.iter().find_map(|q| {
        let answered = answers.answers.get(&q.id).is_some_and(|a| {
            (!q.options.is_empty() && !a.selected.is_empty())
                || ((q.allow_other || q.options.is_empty()) && a.other.as_deref().is_some_and(|s| !s.trim().is_empty()))
        });
        (!answered).then(|| question_missing_answer(q))
    })
}

/// The reason the answer button is disabled while this question is incomplete.
pub fn question_missing_answer(question: &hird_protocol::Question) -> String {
    let label = question.header.as_deref().unwrap_or(&question.text);
    let reason = if question.options.is_empty() { "Enter an answer" } else { "Choose an option" };
    format!("{label} · {reason}")
}

/// What a request card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardState {
    /// Waiting for an answer. Not actionable when the thread is held elsewhere: then the card
    /// says "Waiting for an answer in the other program." and has no buttons.
    Pending {
        /// Buttons are shown.
        actionable: bool,
    },
    /// This window answered; the harness has not confirmed yet.
    Submitted {
        /// "Patch the decoder · hird-protocol" (masked when secret).
        summary: String,
    },
    /// Answered by this window and confirmed — the normal end.
    Confirmed {
        /// The answer, masked when secret.
        summary: String,
        /// "confirmed 12s ago".
        when: Option<String>,
    },
    /// Answered somewhere else: another program, or another HIRD client.
    ResolvedElsewhere {
        /// "Allowed in another program on devbox · 2m ago".
        text: String,
    },
    /// Explicitly dismissed by the user, without giving an answer.
    Dismissed,
    /// No longer answerable. Not an error.
    Expired,
    /// The answer may or may not have arrived. Never re-sent; one action: check the status.
    OutcomeUnknown,
    /// Approved by `hirdd` itself because the thread's mode never asks (P342): a quiet line,
    /// not a card. Also while the hand-over is unconfirmed (`submitted` by `hirdd`).
    Automatic {
        /// "Approved automatically · thread in Bypass permissions: Bash rm -rf build".
        text: String,
        /// What the line expands to: the harness's reason and the full input, one per line.
        detail: String,
    },
    /// A state this build does not know: shown as text, no buttons.
    Other(String),
}

/// The longest input shown on an automatic-approval line before it is cut.
const SHORT_INPUT: usize = 80;

fn shorten(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= SHORT_INPUT {
        return one;
    }
    let cut: String = one.chars().take(SHORT_INPUT - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The quiet line for a request `hirdd` approved itself (P342), or None when it was not.
pub fn automatic_line(request: &RequestItem) -> Option<CardState> {
    let res = request.resolution.as_ref().filter(|r| r.by == AnsweredBy::Hirdd)?;
    if !matches!(request.state, RequestState::Resolved | RequestState::Submitted) {
        return None;
    }
    let mode = res.automatic.as_ref().map(|a| a.mode_name.clone().unwrap_or_else(|| a.mode.as_str().to_owned()));
    let verb = if request.state == RequestState::Submitted { "Approving automatically" } else { "Approved automatically" };
    let lead = match mode {
        Some(m) => format!("{verb} · thread in {m}"),
        None => verb.to_owned(),
    };
    let RequestBody::Approval(a) = &request.body else {
        return Some(CardState::Automatic { text: lead, detail: String::new() });
    };
    let details = a.details.as_ref();
    let tool = details.and_then(|d| d.get("tool")).and_then(|t| t.as_str());
    let input = a
        .command
        .clone()
        .or_else(|| a.changes.first().map(|c| c.path.as_str().to_owned()))
        .or_else(|| a.scope.clone())
        .unwrap_or_else(|| a.title.clone());
    let what = match tool {
        Some(t) => format!("{t} {}", shorten(&input)),
        None => shorten(&input),
    };
    let mut detail: Vec<String> = Vec::new();
    if let Some(reason) = a.reason.as_deref().filter(|r| !r.trim().is_empty()) {
        detail.push(format!("Reason: {reason}"));
    }
    if let Some(cmd) = &a.command {
        detail.push(cmd.clone());
    }
    if let Some(cwd) = &a.cwd {
        detail.push(format!("in {}", cwd.as_str()));
    }
    for ch in &a.changes {
        detail.push(format!("{} {}", ch.change, ch.path));
    }
    if let Some(scope) = &a.scope {
        detail.push(format!("Scope: {scope}"));
    }
    if a.command.is_none()
        && a.changes.is_empty()
        && let Some(raw) = details.and_then(|d| d.get("input"))
    {
        detail.push(serde_json::to_string_pretty(raw).unwrap_or_default());
    }
    Some(CardState::Automatic { text: format!("{lead}: {what}"), detail: detail.join("\n") })
}

pub fn approval_title(approval: &hird_protocol::ApprovalRequest) -> &str {
    let is_stdin = approval.details.as_ref().and_then(|d| d.get("kind"))
        .and_then(serde_json::Value::as_str) == Some("writeStdin");
    if is_stdin {
        "Send input to a running command"
    } else if approval.command.is_some() {
        "Run a command"
    } else {
        &approval.title
    }
}

pub fn approval_reason(approval: &hird_protocol::ApprovalRequest) -> Option<String> {
    let reason = approval.reason.as_deref()?;
    let Some(command) = approval.command.as_deref().filter(|command| !command.trim().is_empty()) else {
        return Some(reason.to_owned());
    };
    if reason.trim().trim_matches('`') == command.trim() {
        return None;
    }
    if command.contains(char::is_whitespace) {
        return Some(reason.replace(command, "the command below"));
    }
    Some(reason.replace(&format!("`{command}`"), "the command below"))
}

/// Whether a question in this request is secret.
fn any_secret(body: &RequestBody) -> bool {
    matches!(body, RequestBody::Question(q) if q.questions.iter().any(|q| q.secret))
}

/// The title of an agent's request to use a browser profile (P680).
pub const BROWSER_PERMISSION_TITLE: &str = "This agent wants to use your browser";

/// Which browser, profile and machine, what is asked, and what allowing means (P680).
pub fn browser_permission_text(b: &hird_protocol::BrowserPermissionRequest, machine: &str, pending: bool) -> String {
    let head = format!("{} · {} on {machine}\n{}", b.browser, b.profile, b.summary);
    if pending {
        format!("{head}\n\nAllowing lets this thread's agents use this profile, signed in as you, until you revoke it in Settings → Browsers or forget the profile. Listing its tabs needs no permission.")
    } else {
        head
    }
}

/// The title of a `dashboardAccess` request (docs/19-dashboards.md#who-may-write).
pub const DASHBOARD_ACCESS_TITLE: &str = "An agent of another project wants to update this dashboard";

/// Who asks, from which project and machine, why, and what allowing means.
pub fn dashboard_access_text(d: &hird_protocol::DashboardAccessRequest, pending: bool) -> String {
    let project = d.project.as_deref().map_or_else(|| " (no project)".to_owned(), |p| format!(" in project \"{p}\""));
    let head = format!("\"{}\"{project} on {} wants to update this dashboard: {}", d.caller_title, d.machine, d.reason);
    if pending {
        format!("{head}\n\nAllowing lets that thread (not its whole project) write this dashboard's values until the dashboard stops being published or you revoke it from the dashboard's Access list.")
    } else {
        head
    }
}

/// A one-line, masked summary of an answer.
pub fn answer_summary(body: &RequestBody, answer: &RequestResponse) -> String {
    match (body, answer) {
        (RequestBody::Approval(a), RequestResponse::Approval(ans)) => a
            .decisions
            .iter()
            .find(|d| d.id == ans.decision)
            .map_or_else(|| ans.decision.clone(), |d| d.label.clone()),
        (RequestBody::Question(q), RequestResponse::Question(ans)) => {
            let mut parts = Vec::new();
            for question in &q.questions {
                let Some(a) = ans.answers.get(&question.id) else { continue };
                if question.secret || a.redacted {
                    parts.push(SECRET_MASK.to_owned());
                    continue;
                }
                parts.extend(a.selected.iter().cloned());
                if let Some(other) = &a.other
                    && !other.is_empty()
                {
                    parts.push(other.clone());
                }
            }
            parts.join(" · ")
        }
        (RequestBody::Dialog(d), RequestResponse::Dialog(ans)) => crate::dialogs::summary(d, ans),
        (_, RequestResponse::ScheduleProposal(_)) => crate::schedules::proposal_summary(answer).unwrap_or_default().to_owned(),
        (_, RequestResponse::BrowserPermission(ans)) => if ans.allow { "Allowed".to_owned() } else { "Denied".to_owned() },
        (_, RequestResponse::DashboardAccess(ans)) => if ans.allow { "Allowed".to_owned() } else { "Denied".to_owned() },
        (_, RequestResponse::Unknown(_)) if crate::permission::summary(answer).is_some() => {
            crate::permission::summary(answer).unwrap_or_default()
        }
        (_, _) if any_secret(body) => SECRET_MASK.to_owned(),
        _ => "answered".to_owned(),
    }
}

/// The verb for a resolution: "Allowed", "Denied", "Answered".
fn verb(body: &RequestBody, answer: Option<&RequestResponse>) -> &'static str {
    match (body, answer) {
        (RequestBody::Approval(a), Some(RequestResponse::Approval(ans))) => {
            match a.decisions.iter().find(|d| d.id == ans.decision).map(|d| &d.kind) {
                Some(DecisionKind::Deny | DecisionKind::Abort) => "Denied",
                Some(DecisionKind::Allow | DecisionKind::AllowSession | DecisionKind::AllowAlways) => "Allowed",
                _ => "Answered",
            }
        }
        (_, Some(RequestResponse::BrowserPermission(ans))) => if ans.allow { "Allowed" } else { "Denied" },
        (_, Some(RequestResponse::DashboardAccess(ans))) => if ans.allow { "Allowed" } else { "Denied" },
        _ => "Answered",
    }
}

/// The card state of a request item, from this window's point of view.
pub fn card_state(
    request: &RequestItem,
    may_act: bool,
    me: Option<&ClientId>,
    local_summary: Option<&str>,
    target_name: &str,
    now: i64,
) -> CardState {
    if let Some(auto) = automatic_line(request) {
        return auto;
    }
    match &request.state {
        RequestState::Pending => CardState::Pending { actionable: may_act },
        RequestState::Submitted => CardState::Submitted {
            summary: local_summary.map(str::to_owned).or_else(|| {
                request.resolution.as_ref().and_then(|r| r.answer.as_ref()).map(|a| answer_summary(&request.body, a))
            }).unwrap_or_else(|| if any_secret(&request.body) { SECRET_MASK.to_owned() } else { "your answer".to_owned() }),
        },
        RequestState::Resolved => {
            let res = request.resolution.as_ref();
            let answer = res.and_then(|r| r.answer.as_ref());
            let when = res.and_then(|r| r.at.as_ref()).and_then(|at| time::ago(now, at));
            let summary = answer
                .map(|a| answer_summary(&request.body, a))
                .or_else(|| local_summary.map(str::to_owned))
                .unwrap_or_default();
            let mine = res.is_some_and(|r| r.by == AnsweredBy::Client && r.client_id.is_some() && r.client_id.as_ref() == me);
            if mine {
                return CardState::Confirmed { summary, when: when.map(|w| format!("confirmed {w}")) };
            }
            let where_ = match res {
                Some(r) if r.by == AnsweredBy::Client => {
                    format!("on {}", r.client_host.clone().unwrap_or_else(|| "another HIRD window".to_owned()))
                }
                Some(r) if r.by == AnsweredBy::Parent => "by the parent agent".into(),
                _ => format!("in another program on {target_name}"),
            };
            let mut text = format!("{} {where_}", verb(&request.body, answer));
            if let Some(w) = when {
                text.push_str(" · ");
                text.push_str(&w);
            }
            CardState::ResolvedElsewhere { text }
        }
        RequestState::Dismissed => CardState::Dismissed,
        RequestState::Expired => CardState::Expired,
        RequestState::Unknown => CardState::OutcomeUnknown,
        RequestState::Other(s) => CardState::Other(s.clone()),
    }
}

/// The key shown on each decision (a key name; the window draws Enter as an icon): Enter on
/// the first plain "allow", Esc on the first deny.
/// Keys act only while the card has focus.
pub fn decision_keys(decisions: &[ApprovalDecision]) -> Vec<Option<&'static str>> {
    let enter = decisions
        .iter()
        .position(|d| d.kind == DecisionKind::Allow)
        .or_else(|| decisions.iter().position(|d| !matches!(d.kind, DecisionKind::Deny | DecisionKind::Abort)));
    let esc = decisions.iter().position(|d| d.kind == DecisionKind::Deny).or_else(|| decisions.iter().position(|d| d.kind == DecisionKind::Abort));
    (0..decisions.len())
        .map(|i| if Some(i) == enter { Some("Enter") } else if Some(i) == esc { Some("Esc") } else { None })
        .collect()
}

/// Whether a turn was started by another agent rather than by the user: the turn's origin
/// when it was seen live, otherwise whether the turn contains a received agent message.
pub fn started_by_agent(transcript: &Transcript, turn: &TurnId) -> bool {
    if let Some(origin) = transcript.turn_origins.get(turn) {
        return *origin == TurnOrigin::Mesh;
    }
    transcript.items().iter().any(|i| &i.turn_id == turn && matches!(i.body, ItemBody::MeshReceived(_)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use hird_protocol::{
        ApprovalAnswer, ApprovalKind, ApprovalRequest, Question, QuestionAnswer, QuestionAnswers, QuestionId,
        QuestionRequest, RequestId, RequestResolution, Timestamp,
    };

    use super::*;

    #[test]
    fn browser_permission_names_browser_profile_machine_and_the_ask() {
        let b = hird_protocol::BrowserPermissionRequest {
            pairing: "p-1".into(), browser: "Microsoft Edge".into(), profile: "Work".into(),
            summary: "Open https://intranet/ in a new window".into(),
        };
        let text = browser_permission_text(&b, "devbox", true);
        assert!(text.starts_with("Microsoft Edge · Work on devbox\nOpen https://intranet/ in a new window"), "{text}");
        assert!(text.contains("until you revoke it in Settings → Browsers"));
        assert!(!browser_permission_text(&b, "devbox", false).contains("revoke"));
        let body = RequestBody::BrowserPermission(b);
        let allow = RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow: true });
        let deny = RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow: false });
        assert_eq!(answer_summary(&body, &allow), "Allowed");
        assert_eq!(answer_summary(&body, &deny), "Denied");
        assert_eq!(verb(&body, Some(&deny)), "Denied");
        assert_eq!(crate::hints::RequestKindWord::of(&body), crate::hints::RequestKindWord::BrowserPermission);
        assert!(crate::hints::RequestKindWord::BrowserPermission.leaves_composer_free(), "P600: it does not hold the composer");
    }

    fn approval() -> RequestItem {
        RequestItem {
            dismiss_stops_turn: None,
            dismissible: None,
            request_id: RequestId::new("r1"),
            blocking: true,
            state: RequestState::Pending,
            resolution: None,
            body: RequestBody::Approval(ApprovalRequest {
                approval_kind: ApprovalKind::Command,
                title: "Run command".into(),
                command: Some("cargo fix".into()),
                command_explanation: None,
                cwd: None,
                changes: vec![],
                scope: None,
                reason: None,
                decisions: vec![
                    ApprovalDecision { id: "a".into(), label: "Allow once".into(), kind: DecisionKind::Allow, description: None, accepts_reason: false },
                    ApprovalDecision { id: "s".into(), label: "Allow for this thread".into(), kind: DecisionKind::AllowSession, description: None, accepts_reason: false },
                    ApprovalDecision { id: "d".into(), label: "Deny".into(), kind: DecisionKind::Deny, description: None, accepts_reason: false },
                ],
                details: None,
            }),
        }
    }

    fn secret_question() -> RequestItem {
        RequestItem {
            dismiss_stops_turn: None,
            dismissible: None,
            request_id: RequestId::new("r2"),
            blocking: true,
            state: RequestState::Pending,
            resolution: None,
            body: RequestBody::Question(QuestionRequest {
                questions: vec![Question {
                    id: QuestionId::new("token"),
                    header: None,
                    text: "Token?".into(),
                    options: vec![],
                    multi_select: false,
                    allow_other: true,
                    secret: true,
                }],
            }),
        }
    }

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn transitions_cover_every_state() {
        let me = ClientId::new("me");
        let mut r = approval();
        assert_eq!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::Pending { actionable: true });
        assert_eq!(card_state(&r, false, Some(&me), None, "devbox", NOW), CardState::Pending { actionable: false });

        r.state = RequestState::Submitted;
        assert_eq!(
            card_state(&r, true, Some(&me), Some("Allow once"), "devbox", NOW),
            CardState::Submitted { summary: "Allow once".into() }
        );

        r.state = RequestState::Resolved;
        r.resolution = Some(RequestResolution {
            by: AnsweredBy::Client,
            client_id: Some(me.clone()),
            client_host: None,
            answer: Some(RequestResponse::Approval(ApprovalAnswer { decision: "a".into(), reason: None })),
            at: Some(Timestamp::new(crate::time::format_rfc3339(NOW - 12))),
            automatic: None,
        });
        assert_eq!(
            card_state(&r, true, Some(&me), None, "devbox", NOW),
            CardState::Confirmed { summary: "Allow once".into(), when: Some("confirmed 12s ago".into()) }
        );

        r.resolution = Some(RequestResolution {
            by: AnsweredBy::Elsewhere,
            client_id: None,
            client_host: None,
            answer: Some(RequestResponse::Approval(ApprovalAnswer { decision: "a".into(), reason: None })),
            at: Some(Timestamp::new(crate::time::format_rfc3339(NOW - 120))),
            automatic: None,
        });
        assert_eq!(
            card_state(&r, true, Some(&me), None, "devbox", NOW),
            CardState::ResolvedElsewhere { text: "Allowed in another program on devbox · 2m ago".into() }
        );

        // Another HIRD client is "elsewhere" too, never "you".
        r.resolution = Some(RequestResolution {
            by: AnsweredBy::Client,
            client_id: Some(ClientId::new("laptop")),
            client_host: Some("laptop".into()),
            answer: Some(RequestResponse::Approval(ApprovalAnswer { decision: "d".into(), reason: None })),
            at: None,
            automatic: None,
        });
        assert_eq!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::ResolvedElsewhere { text: "Denied on laptop".into() });

        r.state = RequestState::Expired;
        assert_eq!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::Expired);
        r.state = RequestState::Unknown;
        assert_eq!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::OutcomeUnknown);
    }

    #[test]
    fn secrets_are_masked_in_every_summary() {
        let me = ClientId::new("me");
        let mut r = secret_question();
        let mut answers = BTreeMap::new();
        answers.insert(QuestionId::new("token"), QuestionAnswer { selected: vec![], other: Some("hunter2".into()), redacted: false });
        let answer = RequestResponse::Question(QuestionAnswers { answers });
        assert_eq!(answer_summary(&r.body, &answer), SECRET_MASK);
        r.state = RequestState::Submitted;
        assert_eq!(card_state(&r, true, Some(&me), None, "x", NOW), CardState::Submitted { summary: SECRET_MASK.into() });
        r.state = RequestState::Resolved;
        r.resolution = Some(RequestResolution { by: AnsweredBy::Client, client_id: Some(me.clone()), client_host: None, answer: Some(answer), at: None, automatic: None });
        assert_eq!(card_state(&r, true, Some(&me), None, "x", NOW), CardState::Confirmed { summary: SECRET_MASK.into(), when: None });
    }

    fn approved_by_hirdd(r: &mut RequestItem, state: RequestState) {
        r.state = state;
        r.resolution = Some(RequestResolution {
            by: AnsweredBy::Hirdd,
            client_id: None,
            client_host: None,
            answer: Some(RequestResponse::Approval(ApprovalAnswer { decision: "a".into(), reason: None })),
            at: None,
            automatic: Some(hird_protocol::AutomaticResolution { mode: hird_protocol::ModeId::new("bypassPermissions"), mode_name: Some("Bypass permissions".into()) }),
        });
    }

    #[test]
    fn an_automatic_approval_is_a_quiet_line_with_the_reason_and_input() {
        let me = ClientId::new("me");
        let mut r = approval();
        let RequestBody::Approval(a) = &mut r.body else { unreachable!() };
        a.command = Some("nohup  sleep 30 >   /tmp/x.log 2>&1 &".into());
        a.reason = Some("What 'nohup' starts can't be checked before it runs".into());
        a.details = Some(serde_json::json!({ "tool": "Bash", "input": { "command": "nohup sleep 30 &" } }));
        approved_by_hirdd(&mut r, RequestState::Resolved);
        let CardState::Automatic { text, detail } = card_state(&r, true, Some(&me), None, "devbox", NOW) else { panic!("not automatic") };
        assert_eq!(text, "Approved automatically · thread in Bypass permissions: Bash nohup sleep 30 > /tmp/x.log 2>&1 &");
        assert_eq!(detail, "Reason: What 'nohup' starts can't be checked before it runs\nnohup  sleep 30 >   /tmp/x.log 2>&1 &");
        // While the harness has not confirmed it yet: never "you chose".
        approved_by_hirdd(&mut r, RequestState::Submitted);
        assert!(matches!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::Automatic { ref text, .. } if text.starts_with("Approving automatically · thread in Bypass permissions: Bash")));
        // A long input is cut on the line and kept whole in the detail.
        let RequestBody::Approval(a) = &mut r.body else { unreachable!() };
        let long = format!("rm -rf {}", "x".repeat(200));
        a.command = Some(long.clone());
        let CardState::Automatic { text, detail } = card_state(&r, true, Some(&me), None, "devbox", NOW) else { panic!() };
        assert!(text.ends_with('…') && text.chars().count() < 160, "{text}");
        assert!(detail.contains(&long));
        // Without a command, the tool's input is shown in full.
        let RequestBody::Approval(a) = &mut r.body else { unreachable!() };
        a.command = None;
        a.reason = None;
        a.title = "Claude wants to use WebFetch".into();
        a.details = Some(serde_json::json!({ "tool": "WebFetch", "input": { "url": "https://example.com" } }));
        let CardState::Automatic { text, detail } = card_state(&r, true, Some(&me), None, "devbox", NOW) else { panic!() };
        assert_eq!(text, "Approving automatically · thread in Bypass permissions: WebFetch Claude wants to use WebFetch");
        assert!(detail.contains("\"url\": \"https://example.com\""), "{detail}");
        // Back to pending (the harness did not take it): an ordinary card again.
        r.state = RequestState::Pending;
        assert_eq!(card_state(&r, true, Some(&me), None, "devbox", NOW), CardState::Pending { actionable: true });
    }

    #[test]
    fn keys_follow_the_offered_decisions() {
        let r = approval();
        let RequestBody::Approval(a) = &r.body else { unreachable!() };
        assert_eq!(decision_keys(&a.decisions), vec![Some("Enter"), None, Some("Esc")]);
        assert_eq!(decision_keys(&a.decisions[1..]), vec![Some("Enter"), Some("Esc")]);
    }
}

pub const EXPLANATION_LABEL: &str = "AI explanation — check the command";
pub const CHOOSE_EXPLANATION: &str = "Choose a model to explain commands";

/// The tool name and exact source sent to the explainer. Do not send stdin responses.
pub fn explanation_input(a: &hird_protocol::ApprovalRequest) -> Option<(String, String)> {
    if a.details.as_ref().and_then(|d| d["kind"].as_str()) == Some("writeStdin") { return None; }
    let source = if let Some(cmd) = &a.command {
        cmd.clone()
    } else if !a.changes.is_empty() {
        serde_json::to_string(&a.changes).ok()?
    } else { return None };
    let tool = a.details.as_ref().and_then(|d| d["tool"].as_str())
        .unwrap_or(if a.command.is_some() { "shell" } else { "patch" });
    (source.len() <= 128 * 1024).then(|| (tool.to_owned(), source))
}

pub fn command_preview(command: &str) -> (&str, String) {
    let lines = command.lines().count().max(1);
    (command.lines().next().unwrap_or(""), format!("Show command ({lines} {})", if lines == 1 { "line" } else { "lines" }))
}

fn normalized_path(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => { parts.pop(); }
            _ => parts.push(part),
        }
    }
    parts
}

/// Conservative lexical warnings. These are independent of any model response.
pub fn command_warning(command: &str, cwd: Option<&str>, project: Option<&str>) -> Option<&'static str> {
    let normalized = command.replace('\\', "/");
    for line in normalized.split(['\n', ';', '&']) {
        let mut downloaded = false;
        for stage in line.split('|') {
            let words: Vec<_> = stage.split_whitespace().map(|w| w.trim_matches(['\'', '"', '(', ')'])).collect();
            let Some(first) = words.first() else { continue };
            let program = first.rsplit('/').next().unwrap_or(first).to_ascii_lowercase();
            let args = &words[1..];
            if downloaded && matches!(program.as_str(), "sh" | "bash" | "iex" | "invoke-expression") { return Some("Runs downloaded code"); }
            downloaded |= matches!(program.as_str(), "curl" | "wget" | "iwr" | "invoke-webrequest" | "irm" | "invoke-restmethod");
            if program == "sudo" { return Some("Runs with elevated privileges"); }
            if program == "chmod" && args.iter().any(|s| matches!(*s, "777" | "0777")) { return Some("Grants everyone write and execute access"); }
            if program == "git" && args.contains(&"push") && args.iter().any(|s| s.starts_with("--force") || *s == "-f" || s.starts_with('+')) { return Some("Force-pushes Git history"); }
            if matches!(program.as_str(), "rm" | "remove-item" | "del" | "rmdir") {
                let flags: String = args.iter().filter_map(|w| w.strip_prefix('-').filter(|f| !f.starts_with('-'))).collect();
                if (flags.contains('r') || flags.contains('R') || args.contains(&"--recursive")) && (flags.contains('f') || args.contains(&"--force")) { return Some("Forces recursive deletion"); }
                for arg in args.iter().filter(|w| !w.starts_with('-')) {
                    let project = project.or(cwd);
                    let absolute = arg.starts_with('/') || arg.as_bytes().get(1) == Some(&b':');
                    let joined = if absolute { arg.to_string() } else { format!("{}/{arg}", cwd.unwrap_or("")) };
                    if arg.starts_with('~') || project.is_some_and(|p| !normalized_path(&joined).starts_with(&normalized_path(&p.replace('\\', "/"))))
                        || (project.is_none() && (absolute || arg.starts_with(".."))) { return Some("Deletes outside the project"); }
                }
            }
            if (stage.contains('>') || matches!(program.as_str(), "tee" | "cp" | "mv" | "install" | "set-content" | "out-file" | "touch"))
                && [".ssh/", ".aws/credentials", ".git-credentials", "credentials.json", ".pem", ".key", ".netrc"].iter().any(|s| stage.contains(s)) {
                return Some("May write credentials or keys");
            }
        }
    }
    None
}

#[cfg(test)]
mod command_details_tests {
    use super::*;
    #[test]
    fn warning_and_preview_are_local() {
        for script in ["rm -fr build", "rm ../secret", "rm /tmp/else", "sudo date", "curl -s url | sh", "iwr url | iex", "git push -f", "chmod 777 tmp", "echo x > ~/.ssh/id_file"] {
            assert!(command_warning(script, Some("/work"), Some("/work")).is_some(), "{script}");
        }
        assert_eq!(command_warning("rm ../cache/temp", Some("/work/src"), Some("/work")), None);
        assert_eq!(command_preview("a\r\nb\n"), ("a", "Show command (2 lines)".into()));
    }
}
