//! Small constructors for demo items. Demo only.

use serde_json::json;
use hird_protocol::{
    Address, AgentMessageItem, ApprovalDecision, ApprovalKind, ApprovalRequest, DecisionKind, FilePart, ImagePart,
    InputPart, Item, ItemBody, ItemId, ItemStatus, MeshMessage, MeshMessageKind, MeshPeer, MeshReceivedItem,
    MeshSentItem, MeshSpawnItem, MeshWaitItem, MessageId, NoticeItem, NoticeKind, Question, QuestionId,
    QuestionOption, QuestionRequest, ReasoningItem, Receipt, ReceiptReason, ReceiptStatus, RequestBody, RequestItem,
    RequestId, RequestResolution, RequestState, SpawnedThread, TargetPath, ThreadState, Timestamp, ToolCallItem,
    ToolKind, TurnId, UploadId, UserMessageItem, WaitTarget,
};

pub(crate) fn item(id: &str, turn: &str, status: ItemStatus, body: ItemBody) -> Item {
    Item { id: ItemId::new(id), turn_id: TurnId::new(turn), status, body, started_at: None, completed_at: None }
}

pub(crate) fn done(id: &str, turn: &str, body: ItemBody) -> Item {
    item(id, turn, ItemStatus::Completed, body)
}

pub(crate) fn user(text: &str, files: &[&str], images: &[&str]) -> ItemBody {
    let mut parts = vec![InputPart::text(text)];
    parts.extend(files.iter().map(|f| InputPart::File(FilePart { upload_id: UploadId::new(*f), name: None, media_type: None })));
    parts.extend(images.iter().map(|f| InputPart::Image(ImagePart { upload_id: UploadId::new(*f), name: None, media_type: None })));
    ItemBody::UserMessage(UserMessageItem { parts, op_id: None, sent_from: None })
}

pub(crate) fn agent(text: &str) -> ItemBody {
    ItemBody::AgentMessage(AgentMessageItem { text: text.to_owned() })
}

pub(crate) fn reasoning(text: &str) -> ItemBody {
    ItemBody::Reasoning(ReasoningItem { reasoning: text.to_owned(), summary: true })
}

pub(crate) fn tool(kind: ToolKind, title: &str, exit: Option<i32>, output: &str) -> ItemBody {
    ItemBody::ToolCall(ToolCallItem {
        tool: kind,
        title: title.to_owned(),
        input: None,
        output: output.to_owned(),
        output_truncated: false,
        output_bytes: None,
        exit_code: exit,
        cwd: None,
        agent_call: None,
        workflow: None,
        skill: None,
        images: vec![],
        source: None,
        duration_ms: None,
        active_title: None,
        name: None,
        holds_label: None,
        quiet: false,
        output_format: None,
        output_redundant: false,
        wake_schedule_id: None,
    })
}

/// A tool call that is communication with another agent (D150), as `hirdd` reads it.
pub(crate) fn agent_tool(kind: ToolKind, title: &str, input: serde_json::Value, output: &str, call: hird_protocol::AgentCall) -> ItemBody {
    ItemBody::ToolCall(ToolCallItem {
        tool: kind,
        title: title.to_owned(),
        input: Some(input),
        output: output.to_owned(),
        output_truncated: false,
        output_bytes: None,
        exit_code: None,
        cwd: None,
        agent_call: Some(call),
        workflow: None,
        skill: None,
        images: vec![],
        source: None,
        duration_ms: None,
        active_title: None,
        name: None,
        holds_label: None,
        quiet: false,
        output_format: None,
        output_redundant: false,
        wake_schedule_id: None,
    })
}

/// An agent call's skeleton: everything optional unset.
pub(crate) fn call(kind: hird_protocol::AgentCallKind, peers: Vec<hird_protocol::AgentRef>) -> hird_protocol::AgentCall {
    hird_protocol::AgentCall {
        kind,
        peers,
        text: None,
        title: None,
        model: None,
        effort: None,
        background: None,
        target: None,
        outcome: None,
        detail: None,
        result: None,
        messages: Vec::new(),
    }
}

pub(crate) fn message(id: &str, from: &Address, to: &Address, kind: MeshMessageKind, text: &str, at: Timestamp) -> MeshMessage {
    MeshMessage {
        id: MessageId::new(id),
        from: from.clone(),
        sender_skips_approvals: None,
        to: to.clone(),
        kind,
        text: text.to_owned(),
        in_reply_to: None,
        sent_at: at,
        seq: 1,
        root: None,
        delivery: None,
        report_reminder: None,
        sender_project: None,
    }
}

pub(crate) fn received(msg: MeshMessage, from: MeshPeer) -> ItemBody {
    ItemBody::MeshReceived(MeshReceivedItem { message: msg, from })
}

pub(crate) fn sent(msg: MeshMessage, to: MeshPeer, receipt: Receipt) -> ItemBody {
    ItemBody::MeshSent(MeshSentItem { message: msg, to, receipt })
}

pub(crate) fn delivered(detail: Option<&str>) -> Receipt {
    Receipt { status: ReceiptStatus::Delivered, reason: None, detail: detail.map(str::to_owned), handling: None }
}

pub(crate) fn queued(reason: ReceiptReason) -> Receipt {
    Receipt { status: ReceiptStatus::Queued, reason: Some(reason), detail: None, handling: None }
}

pub(crate) fn failed(reason: ReceiptReason) -> Receipt {
    Receipt { status: ReceiptStatus::Failed, reason: Some(reason), detail: None, handling: None }
}

pub(crate) fn spawn(threads: Vec<(MeshPeer, ThreadState)>) -> ItemBody {
    ItemBody::MeshSpawn(MeshSpawnItem {
        threads: threads.into_iter().map(|(peer, state)| SpawnedThread { peer, state, error: None }).collect(),
    })
}

pub(crate) fn wait(targets: Vec<(MeshPeer, ThreadState)>, for_messages: bool) -> ItemBody {
    ItemBody::MeshWait(MeshWaitItem {
        targets: targets.into_iter().map(|(peer, state)| WaitTarget { peer, state, finished: false }).collect(),
        for_messages,
    })
}

pub(crate) fn notice(kind: NoticeKind, text: &str, details: Option<serde_json::Value>) -> ItemBody {
    ItemBody::Notice(NoticeItem { notice_kind: kind, text: text.to_owned(), body: None, about: None, details })
}

/// A notice with the longer text it opens to.
pub(crate) fn notice_body(kind: NoticeKind, text: &str, body: &str) -> ItemBody {
    ItemBody::Notice(NoticeItem { notice_kind: kind, text: text.to_owned(), body: Some(body.to_owned()), about: None, details: None })
}

pub(crate) fn decision(id: &str, label: &str, kind: DecisionKind) -> ApprovalDecision {
    ApprovalDecision { id: id.to_owned(), label: label.to_owned(), kind, description: None, accepts_reason: false }
}

pub(crate) fn approval(request: &str, command: &str, cwd: &str, decisions: Vec<ApprovalDecision>) -> ItemBody {
    ItemBody::Request(RequestItem {
        dismiss_stops_turn: None,
        dismissible: None,
        request_id: RequestId::new(request),
        blocking: true,
        state: RequestState::Pending,
        resolution: None,
        body: RequestBody::Approval(ApprovalRequest {
            approval_kind: ApprovalKind::Command,
            title: "Run command".to_owned(),
            command: Some(command.to_owned()),
            command_explanation: None,
            cwd: Some(TargetPath::new(cwd)),
            changes: vec![],
            scope: None,
            reason: None,
            decisions,
            details: None,
        }),
    })
}

pub(crate) fn with_state(mut body: ItemBody, state: RequestState, resolution: Option<RequestResolution>) -> ItemBody {
    if let ItemBody::Request(r) = &mut body {
        r.state = state;
        r.resolution = resolution;
    }
    body
}

pub(crate) fn question(request: &str, questions: Vec<Question>) -> ItemBody {
    ItemBody::Request(RequestItem {
        dismiss_stops_turn: None,
        dismissible: None,
        request_id: RequestId::new(request),
        blocking: true,
        state: RequestState::Pending,
        resolution: None,
        body: RequestBody::Question(QuestionRequest { questions }),
    })
}

pub(crate) fn q(id: &str, header: Option<&str>, text: &str, options: &[&str], multi: bool, other: bool, secret: bool) -> Question {
    Question {
        id: QuestionId::new(id),
        header: header.map(str::to_owned),
        text: text.to_owned(),
        options: options
            .iter()
            .map(|o| QuestionOption { label: (*o).to_owned(), description: None, preview: None })
            .collect(),
        multi_select: multi,
        allow_other: other,
        secret,
    }
}

pub(crate) fn budget_details(waiting: u32) -> serde_json::Value {
    json!({ "waitingMessages": waiting })
}
