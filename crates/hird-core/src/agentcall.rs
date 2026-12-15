//! Agent calls in the transcript (D150): a tool call that is communication with another agent
//! — a HIRD mesh tool, a harness's own sub-agent tool — shown as one calm line with the other
//! agent as a **pill** (harness logo, title, machine), the message or task as a preview, and a
//! status word, instead of the tool's name and its raw JSON.
//!
//! Every pill is resolved here, in one place ([`resolve`]): a HIRD address to its thread; a
//! harness's own sub-agent id to the thread HIRD keeps for it, beneath the calling thread
//! ([`resolve_subagent`], D151); "its parent" to the caller's parent. An unresolved pill is
//! drawn the same way, not clickable, with the call's own name or a short id.
//!
//! HIRD's mesh tools also leave mesh items in the transcript (`meshSent`, `meshReceived`,
//! `meshSpawn`, `meshWait`). Those that are a call's own echo are folded into the call's line
//! ([`Echoes`]) so the conversation between agents reads once.

use std::{borrow::Cow, collections::BTreeSet};

use hird_protocol::{
    AgentCall, AgentCallKind, AgentCallOutcome, AgentRef, Item, ItemBody, ItemId, ItemStatus, MessageId, ReceiptStatus, ToolCallItem,
};

use crate::attention::{AttentionMap, Mark, display};
use crate::key::ThreadKey;
use crate::state::AppState;
use crate::transcript::Transcript;

/// The other agent of a call, as a pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pill {
    /// Its title, the call's name for it, or a short id.
    pub label: String,
    /// Provider kind, for the harness logo (`None`: no logo is known).
    pub kind: Option<String>,
    /// Its machine, when it is not the caller's.
    pub machine: Option<String>,
    /// The thread it opens; `None`: not clickable.
    pub key: Option<ThreadKey>,
    /// The item to land on in that thread (the message's other end), when known.
    pub at: Option<ItemId>,
    /// A mesh worker whose instance is still unknown while the spawn runs.
    pub starting: bool,
}

/// The identity and live state shown beside a named agent in the transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InlineAgent {
    pub kind: Option<String>,
    pub provider: Option<String>,
    pub finished: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starting: bool,
}

impl InlineAgent {
    pub fn thread(state: &AppState, map: &AttentionMap, key: &ThreadKey) -> Self {
        let provider = state.provider_of(key);
        Self {
            kind: provider.map(|p| p.kind.to_string()),
            provider: provider.map(|p| p.display_name.clone()),
            finished: display(state, map, key).mark == Mark::Done,
            starting: false,
        }
    }

    pub fn peer(state: &AppState, map: &AttentionMap, peer: &hird_protocol::MeshPeer) -> Self {
        let mut identity = state.key_of(&peer.address).as_ref().map_or_else(Self::default, |key| Self::thread(state, map, key));
        if identity.provider.is_none() {
            identity.provider.clone_from(&peer.provider);
        }
        identity
    }

    pub fn pill(state: &AppState, map: &AttentionMap, pill: &Pill) -> Self {
        let mut identity = pill.key.as_ref().map_or_else(Self::default, |key| Self::thread(state, map, key));
        if identity.kind.is_none() {
            identity.kind.clone_from(&pill.kind);
        }
        identity.starting = pill.starting;
        identity
    }
}

/// "Codex · devbox" after a peer's name.
pub fn peer_suffix(peer: &hird_protocol::MeshPeer) -> String {
    let mut parts = Vec::new();
    if let Some(pr) = &peer.provider {
        parts.push(pr.clone());
    }
    if let Some(t) = &peer.target_name {
        parts.push(t.clone());
    }
    if parts.is_empty() { String::new() } else { format!("· {}", parts.join(" · ")) }
}

/// A named span in a row. An unresolved peer still has an icon and a label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineName {
    pub range: std::ops::Range<usize>,
    pub agent: InlineAgent,
    pub key: Option<ThreadKey>,
    pub at: Option<ItemId>,
}

/// An agent's name inside a line (a byte range) and its thread, when HIRD knows it: a link.
pub type NameLink = (std::ops::Range<usize>, Option<ThreadKey>);

/// What an agent-call line shows, in reading order:
/// `[mark] lead [pill] [pill] after  "preview"  meta · status`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallLine {
    /// What the call does, before the pills ("Started", "Waiting for"); empty for a message
    /// (its arrow says it).
    pub lead: String,
    /// The other agents.
    pub pills: Vec<Pill>,
    /// Words after the pills ("reported back").
    pub after: String,
    /// The message or task, one line (the widget ellipsises it), quoted.
    pub preview: Option<String>,
    /// Quiet facts ("gpt-6.2-sol · medium · background").
    pub meta: Option<String>,
    /// How it went: "delivered", "queued · it is busy", "failed · …", "running".
    pub status: Option<String>,
}

impl CallLine {
    /// The row as every renderer shows it (spec-shell §4, one row grammar for "an agent did
    /// something"): one quiet line — `[lead ]name[ and N more][ after] · status` — and the
    /// first agent's name inside it as a byte range with its thread (the link). The machine,
    /// the model and effort, and the message itself belong to the open body ([`Self::body`]).
    pub fn one_line(&self) -> (String, Option<NameLink>) {
        let (text, names) = self.one_line_names();
        let first = names.into_iter().next().map(|(range, pill)| (range, pill.key.clone()));
        (text, first)
    }

    /// The flat line and every visible agent's range, in reading order.
    pub fn one_line_names(&self) -> (String, Vec<(std::ops::Range<usize>, &Pill)>) {
        let mut text = self.lead.trim_start().to_owned();
        let mut names = Vec::new();
        if let Some(first) = self.pills.first() {
            if !text.is_empty() {
                text.push(' ');
            }
            let start = text.len();
            text.push_str(&first.label);
            names.push((start..text.len(), first));
            match self.pills.as_slice() {
                [_] => {}
                [_, second] => {
                    text.push_str(" and ");
                    let start = text.len();
                    text.push_str(&second.label);
                    names.push((start..text.len(), second));
                }
                pills => text.push_str(&format!(" and {} more", pills.len() - 1)),
            }
        }
        if !self.after.is_empty() {
            if !self.after.starts_with('…') {
                text.push(' ');
            }
            text.push_str(&self.after);
        }
        // A failure's reason is the open body's (one error summary); the line says "failed".
        if let Some(s) = self.status.as_ref().filter(|s| !s.is_empty()) {
            text.push_str(" · ");
            text.push_str(if s.starts_with("failed") { "failed" } else { s });
        }
        (text.trim_end().to_owned(), names)
    }

    /// What the open row shows under it beside the call's own detail: every agent with its
    /// machine, the model and effort, and the message, one per line.
    pub fn body(&self) -> Vec<String> {
        let mut out: Vec<String> = self.pills.iter().map(Pill::plain).collect();
        out.extend(self.meta.clone());
        out.extend(self.preview.as_ref().map(|p| format!("\u{201c}{p}\u{201d}")));
        out
    }

    /// The line as plain text (copy, fold summaries, tests).
    pub fn plain(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut head = self.lead.clone();
        let pills: Vec<String> = self.pills.iter().map(Pill::plain).collect();
        if !pills.is_empty() {
            if !head.is_empty() {
                head.push(' ');
            }
            head.push_str(&pills.join(", "));
        }
        if !self.after.is_empty() {
            head.push(' ');
            head.push_str(&self.after);
        }
        parts.push(head.trim().to_owned());
        if let Some(p) = &self.preview {
            parts.push(format!("\u{201c}{p}\u{201d}"));
        }
        if let Some(m) = &self.meta {
            parts.push(m.clone());
        }
        if let Some(s) = &self.status {
            parts.push(s.clone());
        }
        parts.retain(|p| !p.is_empty());
        parts.join(" · ")
    }
}

impl Pill {
    /// "billing-service · devbox".
    pub fn plain(&self) -> String {
        match &self.machine {
            Some(m) => format!("{} · {m}", self.label),
            None => self.label.clone(),
        }
    }
}

/// In a compact label, show spaced title separators using the same dot as machine names.
pub fn compact_label(title: &str) -> Cow<'_, str> {
    if title.contains(" — ") || title.contains(" – ") {
        Cow::Owned(title.replace(" — ", " · ").replace(" – ", " · "))
    } else {
        Cow::Borrowed(title)
    }
}

/// The agent call of an item, if it is one.
pub fn of(item: &Item) -> Option<(&ToolCallItem, &AgentCall)> {
    match &item.body {
        ItemBody::ToolCall(t) => t.agent_call.as_ref().map(|c| (t, c)),
        _ => None,
    }
}

/// The thread HIRD keeps for a harness's own sub-agent (D151): a thread beneath `caller`
/// whose harness id is `agent_id`. The one place that answers this, so that every pill (and
/// whatever else needs it) agrees.
pub fn resolve_subagent(state: &AppState, caller: &ThreadKey, agent_id: &str) -> Option<ThreadKey> {
    let parent = caller.address();
    state.threads.iter().find_map(|(k, rec)| {
        let s = &rec.summary;
        let beneath = s.spawned_by.as_ref() == Some(&parent);
        // The harness's id for the agent as hirdd reports it (`subagent.agentId`), else its
        // conversation id (a Codex sub-agent's thread id is both).
        let same = s.subagent.as_ref().and_then(|sub| sub.agent_id.as_deref()) == Some(agent_id)
            || s.native_id.as_deref() == Some(agent_id)
            || k.thread.as_str() == agent_id;
        (beneath && same).then(|| k.clone())
    })
}

/// The thread a call's peer is, when HIRD knows it.
pub fn resolve(state: &AppState, caller: &ThreadKey, r: &AgentRef) -> Option<ThreadKey> {
    if let Some(a) = &r.address {
        return state.key_of(a);
    }
    if r.parent {
        return state.summary(caller).and_then(|s| s.spawned_by.as_ref()).and_then(|a| state.key_of(a));
    }
    r.agent_id.as_deref().and_then(|id| resolve_subagent(state, caller, id))
}

/// Eight characters of an id: the thread part of an address.
pub fn short_id(id: &str) -> String {
    let tail = id.rsplit('/').next().unwrap_or(id);
    tail.chars().take(8).collect()
}

/// A peer as a pill.
pub fn pill(state: &AppState, caller: &ThreadKey, r: &AgentRef) -> Pill {
    let key = resolve(state, caller, r);
    let harness_own = r.address.is_none();
    match &key {
        Some(k) => Pill {
            label: state.summary(k).map(|s| s.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| short_id(k.thread.as_str())),
            kind: state.provider_of(k).map(|p| p.kind.to_string()),
            machine: (k.target != caller.target).then(|| state.target_name(&k.target)),
            key,
            at: None,
            starting: false,
        },
        None => {
            let label = if r.parent {
                r.name.clone().unwrap_or_else(|| "its parent".to_owned())
            } else {
                r.name.clone().or_else(|| r.agent_id.as_deref().map(short_id)).or_else(|| r.address.as_ref().map(|a| short_id(a.as_str()))).unwrap_or_else(|| "an agent".to_owned())
            };
            // A harness's own sub-agent runs in the caller's harness; an unknown address has
            // no harness HIRD can name.
            let kind = harness_own.then(|| state.provider_of(caller).map(|p| p.kind.to_string())).flatten();
            let machine = r.address.as_ref().and_then(|a| a.target()).filter(|t| *t != caller.target).map(|t| state.target_name(&t));
            Pill { label, kind, machine, key: None, at: None, starting: false }
        }
    }
}

/// Indexed HIRD thread addresses in prose, with byte ranges in the source text.
pub fn references(state: &AppState, caller: &ThreadKey, text: &str) -> Vec<(std::ops::Range<usize>, Pill)> {
    if !text.contains("hird-") {
        return Vec::new();
    }
    let separator = |c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '/');
    let mut offset = 0;
    let mut result = Vec::new();
    for token in text.split(separator) {
        let start = offset;
        offset += token.len();
        let end = offset;
        offset += text[end..].chars().next().map_or(0, char::len_utf8);
        let (target, thread) = token.split_once('/').map_or((None, token), |(target, thread)| (Some(target), thread));
        let Some(uuid) = thread.strip_prefix("hird-") else { continue };
        if uuid.len() != 36 || !uuid.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }
        }) {
            continue;
        }
        let key = ThreadKey::new(target.map_or_else(|| caller.target.clone(), hird_protocol::TargetId::new), thread);
        let key = if state.summary(&key).is_some() {
            key
        } else if target.is_none() {
            let mut matches = state.threads.keys().filter(|k| k.thread.as_str() == thread);
            let Some(only) = matches.next() else { continue };
            if matches.next().is_some() { continue; }
            only.clone()
        } else {
            continue;
        };
        let reference = AgentRef { address: Some(key.address()), agent_id: None, name: None, parent: false };
        result.push((start..end, pill(state, caller, &reference)));
    }
    result
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").replace('`', "")
}

/// The live receipt of the call's own sent message, when its `meshSent` is in the transcript.
fn live_receipt<'a>(t: &'a Transcript, ids: &[MessageId]) -> Option<&'a hird_protocol::MeshSentItem> {
    t.items().iter().find_map(|i| match &i.body {
        ItemBody::MeshSent(s) if ids.contains(&s.message.id) => Some(s),
        _ => None,
    })
}

fn outcome_word(o: &AgentCallOutcome, detail: Option<&str>) -> String {
    let with = |w: &str| match detail {
        Some(d) if !d.is_empty() => format!("{w} · {d}"),
        _ => w.to_owned(),
    };
    match o {
        AgentCallOutcome::Delivered => "delivered".to_owned(),
        AgentCallOutcome::Queued => with("queued"),
        AgentCallOutcome::Failed => with("failed"),
        AgentCallOutcome::Started => "started".to_owned(),
        AgentCallOutcome::Completed => "finished".to_owned(),
        AgentCallOutcome::Resumed => "resumed".to_owned(),
        AgentCallOutcome::Stopped => "stopped".to_owned(),
        AgentCallOutcome::NotRunning => "was not running".to_owned(),
        AgentCallOutcome::Returned => "returned".to_owned(),
        AgentCallOutcome::NothingYet => "nothing yet".to_owned(),
        AgentCallOutcome::Registered => "registered".to_owned(),
        AgentCallOutcome::Unknown(s) => s.clone(),
    }
}

/// Both adapters keep the mesh MCP arguments in ToolCallItem.input. A native subagent has
/// no mesh tool signature, even though it can share the same structured spawn kind.
fn mesh_spawn_args(item: &Item) -> Option<&serde_json::Value> {
    let (tool, _) = of(item)?;
    let input = tool.input.as_ref()?;
    let mesh = input.get("name").and_then(serde_json::Value::as_str) == Some("mcp__hird__spawn_thread")
        || (input.get("server").and_then(serde_json::Value::as_str) == Some("hird")
            && input.get("tool").and_then(serde_json::Value::as_str) == Some("spawn_thread"));
    mesh.then(|| input.get("arguments").filter(|args| args.is_object()).unwrap_or(input))
}

fn spawn_target<'a>(state: &'a AppState, caller: &ThreadKey, target: Option<&str>) -> Option<&'a crate::state::TargetRecord> {
    let Some(name) = target.map(str::trim).filter(|name| !name.is_empty() && *name != "local") else {
        return state.target(&caller.target);
    };
    state.target(&hird_protocol::TargetId::new(name)).or_else(|| {
        state.targets.iter().find(|target| target.entry.name.as_str().eq_ignore_ascii_case(name))
    })
}

fn spawn_provider<'a>(target: &'a crate::state::TargetRecord, instance: &str) -> Option<&'a hird_protocol::ProviderDescriptor> {
    let name = instance.trim();
    if name.is_empty() {
        return None;
    }
    target.provider(&hird_protocol::InstanceId::new(name)).or_else(|| {
        // The daemon also accepts a unique display-name match or a kind alias supplied by
        // the caller. Read those aliases from this target's descriptors.
        let name = name.to_lowercase();
        let mut matches = target.providers.iter().filter(|p| {
            p.kind.as_str().eq_ignore_ascii_case(&name) || p.display_name.to_lowercase().contains(&name)
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    })
}

/// The line an agent call becomes, in thread `caller`.
pub fn line(state: &AppState, map: &AttentionMap, caller: &ThreadKey, t: Option<&Transcript>, item: &Item, call: &AgentCall) -> CallLine {
    let in_progress = item.status == ItemStatus::InProgress;
    let failed = item.status == ItemStatus::Failed || call.outcome == Some(AgentCallOutcome::Failed);
    let mut pills: Vec<Pill> = call.peers.iter().map(|r| pill(state, caller, r)).collect();
    let preview = call.text.as_deref().map(one_line).filter(|s| !s.is_empty());
    let detail = call.detail.as_deref();
    let status_of = |o: &Option<AgentCallOutcome>| -> Option<String> {
        if failed {
            return Some(outcome_word(&AgentCallOutcome::Failed, detail));
        }
        o.as_ref().map(|o| outcome_word(o, detail))
    };
    let mut l = CallLine { lead: String::new(), pills: Vec::new(), after: String::new(), preview: None, meta: None, status: None };
    match &call.kind {
        AgentCallKind::Message => {
            // The other end of the message, to land on when the pill is followed.
            for p in &mut pills {
                if let (Some(k), Some(id)) = (&p.key, call.messages.first()) {
                    p.at = state.transcripts.get(k).and_then(|tt| {
                        tt.items().iter().find_map(|i| match &i.body {
                            ItemBody::MeshReceived(r) if &r.message.id == id => Some(i.id.clone()),
                            _ => None,
                        })
                    });
                }
            }
            l.preview = preview;
            l.status = match t.and_then(|t| live_receipt(t, &call.messages)) {
                // A HIRD message's receipt moves on after the call (queued → delivered).
                Some(s) if !failed => Some(match &s.receipt.status {
                    ReceiptStatus::Delivered if s.receipt.handling == Some(hird_protocol::DeliveryHandling::NextBoundary) => {
                        "accepted for the next boundary".to_owned()
                    }
                    ReceiptStatus::Delivered => "delivered".to_owned(),
                    _ => crate::activity::short_receipt(s).replacen(", ", " · ", 1),
                }),
                _ if in_progress => Some("sending…".to_owned()),
                _ => status_of(&call.outcome),
            };
            if call.outcome == Some(AgentCallOutcome::Resumed) && !failed {
                let harness_own = call.peers.iter().all(|r| r.address.is_none());
                l.lead = if harness_own { "Resumed subagent" } else { "Resumed" }.to_owned();
                l.status = None;
            }
        }
        AgentCallKind::Spawn => {
            let mesh = mesh_spawn_args(item);
            let harness_own = mesh.is_none() && call.peers.iter().all(|r| r.address.is_none())
                && of(item).is_some_and(|(tool, _)| tool.tool == hird_protocol::ToolKind::Subagent);
            let target = mesh.and_then(|args| spawn_target(state, caller,
                args.get("target").and_then(serde_json::Value::as_str).or(call.target.as_deref())));
            let instance = mesh.and_then(|args| args.get("instance")).and_then(serde_json::Value::as_str);
            let requested = target.zip(instance).and_then(|(target, instance)| spawn_provider(target, instance));
            l.lead = if harness_own { "Subagent".to_owned() } else if in_progress { "Starting".to_owned() } else { "Started".to_owned() };
            if pills.is_empty() || (harness_own && pills.iter().all(|p| p.key.is_none())) {
                // A pending spawn uses its requested instance until the worker has an indexed
                // thread. Only a native subagent belongs to the calling harness by definition.
                let label = call.title.clone().or_else(|| pills.first().map(|p| p.label.clone())).unwrap_or_else(|| "an agent".to_owned());
                let provider = if harness_own { state.provider_of(caller) } else { requested };
                let kind = provider.map(|p| p.kind.to_string());
                let machine = target.filter(|t| t.entry.id != caller.target).map(|t| t.entry.name.to_string());
                pills = vec![Pill { label, kind, machine, key: None, at: None, starting: false }];
            } else if let [pill] = pills.as_mut_slice() {
                if pill.key.is_none() && let Some(title) = &call.title {
                    pill.label.clone_from(title);
                }
                if pill.kind.is_none() || (!harness_own && pill.key.is_none()) {
                    pill.kind = requested.map(|p| p.kind.to_string());
                }
            }
            for pill in &mut pills {
                pill.starting = in_progress && !harness_own && pill.kind.is_none();
            }
            let model = match pills.first().and_then(|p| p.key.as_ref()) {
                Some(k) => crate::agents::model_label(state, k).or_else(|| call.model.clone()),
                None => call.model.clone(),
            };
            let mut meta: Vec<String> = model.into_iter().collect();
            meta.extend(call.effort.clone());
            if call.background == Some(true) {
                meta.push("background".to_owned());
            }
            l.meta = (!meta.is_empty()).then(|| meta.join(" · "));
            // A worker that is a thread says how it is doing; otherwise the call's outcome.
            let live = pills.first().and_then(|p| p.key.as_ref()).map(|k| display(state, map, k).mark).filter(|m| *m != Mark::Idle);
            l.status = if failed {
                status_of(&call.outcome)
            } else if in_progress {
                Some(if harness_own { "running…".to_owned() } else { "starting…".to_owned() })
            } else {
                live.map(|m| m.word().to_owned()).or_else(|| status_of(&call.outcome).filter(|s| s != "started"))
            };
            l.preview = if harness_own { None } else { call.title.is_none().then_some(preview).flatten() };
        }
        AgentCallKind::Wait => {
            match (&call.outcome, in_progress) {
                (_, true) => {
                    l.lead = "Waiting for".to_owned();
                    if pills.is_empty() {
                        l.lead = "Waiting for a message…".to_owned();
                    } else {
                        l.after = "…".to_owned();
                    }
                }
                (Some(AgentCallOutcome::Returned), _) => {
                    l.after = if pills.is_empty() { "Something came back".to_owned() } else { "reported back".to_owned() };
                }
                _ => {
                    l.lead = if pills.is_empty() { "Waited for messages".to_owned() } else { "Waited for".to_owned() };
                    l.status = status_of(&call.outcome);
                }
            }
            if failed {
                l.status = status_of(&call.outcome);
            }
        }
        AgentCallKind::Resume => {
            l.lead = "Resumed".to_owned();
            l.preview = preview;
            l.status = if failed { status_of(&call.outcome) } else { None };
        }
        AgentCallKind::Read => {
            l.lead = "Read".to_owned();
            l.status = if failed { status_of(&call.outcome) } else { None };
        }
        AgentCallKind::Stop => {
            l.lead = if pills.is_empty() { "Stopped every worker".to_owned() } else { "Stopped".to_owned() };
            l.status = if failed || call.outcome == Some(AgentCallOutcome::NotRunning) { status_of(&call.outcome) } else { None };
        }
        AgentCallKind::Notify => {
            l.lead = "Will tell".to_owned();
            l.after = "when this turn ends".to_owned();
            l.status = if failed { status_of(&call.outcome) } else { None };
        }
        AgentCallKind::List => {
            l.lead = "Looked up agents".to_owned();
            l.preview = preview;
            l.status = if failed { status_of(&call.outcome) } else { None };
        }
        AgentCallKind::Unknown(k) => {
            l.lead = k.clone();
            l.preview = preview;
            l.status = status_of(&call.outcome);
        }
    }
    for pill in &mut pills {
        if let Cow::Owned(label) = compact_label(&pill.label) {
            pill.label = label;
        }
    }
    l.pills = pills;
    l
}

/// What an expanded agent-call line shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallDetail {
    /// "Message to", "Task for", "Waited for": heading the pills.
    pub heading: String,
    /// The message, prompt, or task, in full (markdown).
    pub text: Option<String>,
    /// What came back (markdown): a sub-agent's answer, what a wait returned, a transcript.
    pub result: Option<String>,
    /// A full receipt or reason, one line.
    pub status: Option<String>,
    /// The raw call, for the "raw" disclosure: its input as JSON.
    pub raw_input: String,
    /// … and its raw output.
    pub raw_output: String,
}

/// The expanded view of an agent call.
pub fn detail(t: Option<&Transcript>, tc: &ToolCallItem, call: &AgentCall) -> CallDetail {
    let heading = match &call.kind {
        AgentCallKind::Message => "To",
        AgentCallKind::Spawn => "Task for",
        AgentCallKind::Wait => "Waited for",
        AgentCallKind::Resume => "Resumed",
        AgentCallKind::Read => "Read",
        AgentCallKind::Stop => "Stopped",
        AgentCallKind::Notify => "Will tell",
        _ => "With",
    }
    .to_owned();
    let status = match t.and_then(|t| live_receipt(t, &call.messages)) {
        Some(s) => {
            let target = s.to.target_name.clone().unwrap_or_default();
            Some(crate::header::receipt_text(&s.receipt.status, s.receipt.reason.as_ref(), s.receipt.detail.as_deref(), &target))
        }
        None => call.detail.clone(),
    };
    let raw_input = tc.input.as_ref().map(|v| serde_json::to_string_pretty(v).unwrap_or_default()).unwrap_or_default();
    CallDetail { heading, text: call.text.clone(), result: call.result.clone(), status, raw_input, raw_output: tc.output.clone() }
}

/// The longest message the collapsed line can be trusted to show whole; a longer one is
/// ellipsised by the row, so the open body holds the rest.
const PREVIEW_FITS: usize = 60;

/// Whether the open body of an agent call shows anything the collapsed line does not. A
/// self-contained call (`notify_when_done`, a bare `stop_thread`, a plan decision with no
/// feedback, a wait that brought nothing back) holds nothing and cannot be opened.
pub fn has_detail(t: Option<&Transcript>, tc: &ToolCallItem, ac: &AgentCall, line: &CallLine) -> bool {
    let blank = |s: &str| s.trim().is_empty();
    let d = detail(t, tc, ac);
    // What the line already says whole: a short one-line message is its own preview.
    let text_adds = d.text.as_deref().is_some_and(|text| {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('`', "");
        !blank(text)
            && !(line.preview.as_deref() == Some(flat.as_str()) && !text.trim().contains('\n') && flat.chars().count() <= PREVIEW_FITS)
    });
    let collapsed_status = line.status.as_deref().map(|s| s.trim().to_lowercase());
    let status_adds = d.status.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_some_and(|s| {
        collapsed_status.as_deref() != Some(s.trim_end_matches(['.', '…']).to_lowercase().as_str())
    });
    let failed = ac.outcome == Some(AgentCallOutcome::Failed);
    let failure_adds = failed && d.status.as_deref().is_none_or(blank) && tc.output.lines().any(|l| !blank(l));
    let result_adds = d.result.as_deref().is_some_and(|r| !blank(r) && !(failed && d.status.as_deref().map(str::trim) == Some(r.trim())));
    // The open body names every agent with its machine; the line names the first (or two).
    let peers_add = line.pills.len() > 2 || line.pills.iter().any(|p| p.machine.is_some());
    text_adds || status_adds || failure_adds || result_adds || peers_add || line.meta.is_some() || !tc.images.is_empty()
}

/// Mesh items that are an agent call's own echo, in one transcript: hidden, because the
/// call's line already says it.
#[derive(Clone, Debug, Default)]
pub struct Echoes {
    messages: BTreeSet<MessageId>,
    spawned: BTreeSet<hird_protocol::Address>,
    waits: BTreeSet<hird_protocol::TurnId>,
}

impl Echoes {
    /// Collects the echoes of every agent call in `items`.
    pub fn of(items: &[Item]) -> Self {
        let mut e = Self::default();
        for item in items {
            let Some((_, call)) = of(item) else { continue };
            e.messages.extend(call.messages.iter().cloned());
            if call.kind == AgentCallKind::Spawn {
                e.spawned.extend(call.peers.iter().filter_map(|r| r.address.clone()));
            }
            // A wait of the mesh (its peers are addresses, or it waits for messages).
            if call.kind == AgentCallKind::Wait && call.peers.iter().all(|r| r.agent_id.is_none()) {
                e.waits.insert(item.turn_id.clone());
            }
        }
        e
    }

    /// Whether this item is an echo.
    pub fn hides(&self, item: &Item) -> bool {
        match &item.body {
            ItemBody::MeshSent(s) => self.messages.contains(&s.message.id),
            ItemBody::MeshReceived(r) => self.messages.contains(&r.message.id),
            ItemBody::MeshSpawn(s) => !s.threads.is_empty() && s.threads.iter().all(|t| self.spawned.contains(&t.peer.address)),
            ItemBody::MeshWait(_) => self.waits.contains(&item.turn_id),
            _ => false,
        }
    }
}

#[cfg(test)]
mod one_line_tests {
    use super::{CallLine, Pill};

    fn pill(label: &str) -> Pill {
        Pill { label: label.into(), kind: None, machine: Some("devbox".into()), key: None, at: None, starting: false }
    }

    #[test]
    fn a_call_reads_as_one_line_with_its_agent_as_the_link() {
        let l = CallLine { lead: "Started".into(), pills: vec![pill("users-service")], after: String::new(), preview: None, meta: Some("opus-5.5".into()), status: Some("running".into()) };
        let (text, link) = l.one_line();
        assert_eq!(text, "Started users-service · running");
        assert_eq!(&text[link.expect("link").0], "users-service");
        let l = CallLine {
            lead: String::new(),
            pills: vec![pill("billing-service"), pill("search-service"), pill("index")],
            after: String::new(),
            preview: Some("billing is merged".into()),
            meta: None,
            status: Some("delivered".into()),
        };
        assert_eq!(l.one_line().0, "billing-service and 2 more · delivered");
        assert_eq!(l.body(), ["billing-service · devbox", "search-service · devbox", "index · devbox", "\u{201c}billing is merged\u{201d}"]);
        let l = CallLine { lead: "Waiting for".into(), pills: vec![pill("search-service")], after: "…".into(), preview: None, meta: None, status: None };
        assert_eq!(l.one_line().0, "Waiting for search-service…");
        let l = CallLine { lead: String::new(), pills: vec![pill("billing-service")], after: String::new(), preview: None, meta: None, status: Some("failed · thread not found".into()) };
        assert_eq!(l.one_line().0, "billing-service · failed");
    }

    fn peer(machine: Option<&str>) -> Pill {
        Pill { label: "users-service".into(), kind: None, machine: machine.map(str::to_owned), key: None, at: None, starting: false }
    }

    /// An agent call's tool call, its call and its collapsed line, from small pieces.
    fn parts(kind: hird_protocol::AgentCallKind, pills: Vec<Pill>, status: Option<&str>, edit: impl FnOnce(&mut hird_protocol::AgentCall)) -> (hird_protocol::ToolCallItem, hird_protocol::AgentCall, CallLine) {
        let mut ac = hird_protocol::AgentCall {
            kind, peers: Vec::new(), text: None, title: None, model: None, effort: None, background: None, target: None,
            outcome: None, detail: None, result: None, messages: Vec::new(),
        };
        edit(&mut ac);
        let tc: hird_protocol::ToolCallItem = serde_json::from_value(serde_json::json!({ "tool": "mcp", "title": "x" })).unwrap();
        let line = CallLine { lead: String::new(), pills, after: String::new(), preview: ac.text.clone(), meta: None, status: status.map(str::to_owned) };
        (tc, ac, line)
    }

    #[test]
    fn a_call_is_expandable_only_when_it_holds_more_than_its_line() {
        use hird_protocol::AgentCallKind as K;
        let has = |k, pills, status, edit: &dyn Fn(&mut hird_protocol::AgentCall)| {
            let (tc, ac, line) = parts(k, pills, status, |ac| edit(ac));
            super::has_detail(None, &tc, &ac, &line)
        };
        // Self-contained: a notification, a bare stop, a plan decision with no feedback, a wait
        // that brought nothing back.
        assert!(!has(K::Notify, vec![peer(None)], None, &|_| {}));
        assert!(!has(K::Stop, vec![peer(None)], None, &|_| {}));
        assert!(!has(K::Unknown("Approved plan for".into()), vec![peer(None)], None, &|_| {}));
        assert!(!has(K::Wait, vec![peer(None)], None, &|_| {}));
        // A short message the line already shows whole; a long or multi-line one is not.
        assert!(!has(K::Message, vec![peer(None)], Some("delivered"), &|ac| ac.text = Some("Ship it.".into())));
        assert!(has(K::Message, vec![peer(None)], Some("delivered"), &|ac| ac.text = Some("x".repeat(200))));
        assert!(has(K::Message, vec![peer(None)], Some("delivered"), &|ac| ac.text = Some("one\ntwo".into())));
        // A result, another machine, many peers, and a reason beyond the status word.
        assert!(has(K::Wait, vec![peer(None)], None, &|ac| ac.result = Some("It is done.".into())));
        assert!(has(K::Message, vec![peer(Some("devbox"))], Some("delivered"), &|_| {}));
        assert!(has(K::Wait, vec![peer(None), peer(None), peer(None)], None, &|_| {}));
        assert!(has(K::Message, vec![peer(None)], Some("failed"), &|ac| ac.detail = Some("thread was deleted".into())));
    }
}
