//! The transcript as the user reads it (docs/design/screens.md, "The transcript: the
//! conversation first"): the user's messages and the agent's prose at full size; everything
//! else is **activity** — one muted line each, consecutive lines sitting
//! together as a run, a long run folded into one summary line. What needs the user is never
//! collapsed. Workflow runs, requests and the budget notice each have an inline card.
//! Reasoning with text is always open within its run.
//!
//! Expansion is view state kept in [`Expansion`]; this module decides what each item becomes.

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::{
    Item, ItemBody, ItemId, ItemStatus, MeshPeer, NoticeKind, ReceiptReason, ReceiptStatus, ThreadState, ToolKind, TurnId,
};

use crate::diff::{FileStat, TurnTotals};

use crate::attention::{AttentionMap, Mark, display};
use crate::key::ThreadKey;
use crate::state::AppState;
use crate::transcript::Transcript;

/// Runs longer than this fold into one summary line.
pub const FOLD_AFTER: usize = 6;

/// Reasoning with no text is shown ("Thought for 3s") only when it took at least this many
/// seconds; a shorter one is not shown at all (D148).
pub const SILENT_THOUGHT_SHOWN_AFTER: i64 = 2;

/// Which lines and runs the user opened, per thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expansion {
    /// Activity lines shown expanded.
    pub lines: BTreeSet<(ThreadKey, ItemId)>,
    /// Folded runs opened (keyed by their first item).
    pub runs: BTreeSet<(ThreadKey, ItemId)>,
    /// One file of a file-change item, shown as its diff (item, file index).
    pub files: BTreeSet<(ThreadKey, ItemId, usize)>,
    /// A long diff with "show the rest" opened (item, file index).
    pub rest: BTreeSet<(ThreadKey, ItemId, usize)>,
    /// A turn's "show all": every diff of that turn expanded.
    pub turns: BTreeSet<(ThreadKey, TurnId)>,
    /// A pasted block of a user message opened (item, part index).
    pub pasted: BTreeSet<(ThreadKey, ItemId, usize)>,
    /// A user message's "Context" disclosure opened.
    pub context: BTreeSet<(ThreadKey, ItemId)>,
    /// An agent call's "Raw call" disclosure opened (D150).
    pub raw: BTreeSet<(ThreadKey, ItemId)>,
}

impl Expansion {
    /// Toggle one pasted block of a user message.
    pub fn toggle_pasted(&mut self, key: &ThreadKey, id: &ItemId, part: usize) {
        let k = (key.clone(), id.clone(), part);
        if !self.pasted.remove(&k) {
            self.pasted.insert(k);
        }
    }

    /// Toggle a user message's context disclosure.
    pub fn toggle_context(&mut self, key: &ThreadKey, id: &ItemId) {
        let k = (key.clone(), id.clone());
        if !self.context.remove(&k) {
            self.context.insert(k);
        }
    }

    /// Toggle an agent call's raw input and output.
    pub fn toggle_raw(&mut self, key: &ThreadKey, id: &ItemId) {
        let k = (key.clone(), id.clone());
        if !self.raw.remove(&k) {
            self.raw.insert(k);
        }
    }

    /// Toggle one activity line.
    pub fn toggle_line(&mut self, key: &ThreadKey, id: &ItemId) {
        let k = (key.clone(), id.clone());
        if !self.lines.remove(&k) {
            self.lines.insert(k);
        }
    }

    /// Toggle one file's diff.
    pub fn toggle_file(&mut self, key: &ThreadKey, id: &ItemId, file: usize) {
        let k = (key.clone(), id.clone(), file);
        if !self.files.remove(&k) {
            self.files.insert(k);
        }
    }

    /// Open the rest of a long diff.
    pub fn open_rest(&mut self, key: &ThreadKey, id: &ItemId, file: usize) {
        self.rest.insert((key.clone(), id.clone(), file));
    }

    /// Toggle a turn's "show all". Either way the diffs toggled one by one in that turn are
    /// forgotten: "show all" opens every one, and closing it returns the turn to its collapsed
    /// form. While it shows all, toggling one file hides it (and toggling it again shows it).
    pub fn toggle_turn(&mut self, key: &ThreadKey, turn: &TurnId, items: &[ItemId]) {
        let k = (key.clone(), turn.clone());
        if !self.turns.remove(&k) {
            self.turns.insert(k);
        }
        self.files.retain(|(tk, id, _)| tk != key || !items.contains(id));
    }

    /// Toggle a folded run.
    pub fn toggle_run(&mut self, key: &ThreadKey, first: &ItemId) {
        let k = (key.clone(), first.clone());
        if !self.runs.remove(&k) {
            self.runs.insert(k);
        }
    }
}

/// The small mark at the start of an activity line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMark {
    /// Reasoning.
    Thought,
    /// A tool call.
    Tool,
    /// A message sent to another agent (→).
    Sent,
    /// A message received from another agent (←).
    Received,
    /// Workers started.
    Workers,
    /// Waiting on other agents.
    Waiting,
    /// Another agent started by this one (an agent call, D150).
    Spawn,
    /// A stopped agent resumed with a message (an agent call).
    Resumed,
    /// A notice.
    Notice,
    /// The turn was stopped part-way (D167): a quiet stop mark.
    Interrupted,
    /// The plan.
    Plan,
    /// Something this build does not know.
    Other,
}

/// One muted activity line.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityLine {
    /// Index of the item in the transcript.
    pub index: usize,
    /// The item.
    pub id: ItemId,
    /// Its mark.
    pub mark: LineMark,
    /// The short description.
    pub text: String,
    /// Something went wrong: not muted, failed mark and colour.
    pub failed: bool,
    /// Still under way (spinner).
    pub in_progress: bool,
    /// Expanded in place.
    pub expanded: bool,
    /// The item just navigated to (highlighted).
    pub highlighted: bool,
    /// A file of a file change: its index in the item's diff and its counts. The line reads
    /// "Edited src/frame.rs" followed by `+12 −3`.
    pub diff: Option<DiffPart>,
    /// An agent call (D150): the line drawn with pills. `text` is its plain form.
    pub call: Option<crate::agentcall::CallLine>,
}

impl ActivityLine {
    /// Visible thoughts, image tools, failed tools, hook problems and unknown items stay outside
    /// activity folds: a thought always splits every activity grouper (a script group and a
    /// `N steps` fold alike). A silent thought too short to show has no line at all.
    pub(crate) fn stays_visible(&self, item: &Item) -> bool {
        match &item.body {
            ItemBody::Reasoning(_) => true,
            ItemBody::ToolCall(tool) => self.failed || image_tool(tool),
            ItemBody::Notice(notice) => matches!(notice.notice_kind, NoticeKind::Unknown(_))
                || notice.details.as_ref().and_then(|details| details["hookEvent"].as_str()).is_some(),
            ItemBody::Unknown(_) => true,
            _ => false,
        }
    }
}

/// One file of a file-change item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffPart {
    /// The file's index in the item's diff.
    pub file: usize,
    /// Lines added.
    pub added: u32,
    /// Lines removed.
    pub removed: u32,
}

/// A block of the transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// A request owned by a descendant thread.
    Copy { worker: ThreadKey, item: ItemId },
    /// The user's message, full size — or a `!command` the user ran (P346): its user message,
    /// or a user-run command item no such message took over. [`crate::shell_block::block`]
    /// tells them apart.
    User {
        /// Item index.
        index: usize,
    },
    /// The message that set a spawned thread's task, full size where a user message would
    /// be, labelled "From …".
    Task {
        /// Item index.
        index: usize,
    },
    /// Agent prose, full size.
    Prose {
        /// Item index.
        index: usize,
    },
    /// A card that needs (or needed) the user: a request, or the budget notice.
    Card {
        /// Item index.
        index: usize,
    },
    /// A scheduled wake opening or the final state of its schedule.
    Wake { index: usize },
    /// Inherited history of a fork, with its divider.
    Handoff {
        /// Item index.
        index: usize,
    },
    /// A context boundary (or an in-progress compaction) and its optional archived summary.
    Compaction {
        /// Item index.
        index: usize,
        /// Archived summary when it adds information beyond the boundary.
        summary: Option<ActivityLine>,
    },
    /// A run of activity lines, sitting tight together.
    Run {
        /// The lines.
        lines: Vec<ActivityLine>,
    },
    /// The end of a turn that changed several files: "Changed 3 files  +40 −12 · show all".
    TurnChanges {
        /// The turn.
        turn: TurnId,
        /// Files and lines.
        totals: TurnTotals,
        /// "show all" is open.
        expanded: bool,
        /// The file-change items of the turn.
        items: Vec<ItemId>,
    },
    /// A long run, folded: "12 steps · 9 tools, 3 messages".
    Folded {
        /// The first item (the run's identity).
        first: ItemId,
        /// The summary.
        text: String,
        /// It contains a failure.
        failed: bool,
        /// How many lines it holds.
        count: usize,
        /// Transcript index of the last item in the run.
        last_index: usize,
        /// A run of one language's scripts (P752): the line reads "Ran 5 python scripts" after
        /// the shell prompt mark, and its failures follow in the failed colour.
        script: Option<ScriptGroup>,
    },
    /// A finished turn's work folded into one line (D156): "Worked for 26s ›". Made by
    /// [`crate::turns::collapse`], never by [`blocks`].
    Worked {
        /// The turn.
        turn: TurnId,
        /// "Worked for 26s · interrupted".
        text: String,
        /// The turn failed: the line keeps the failed mark and colour.
        failed: bool,
        /// A failed turn's error, shown under the line even while collapsed.
        error: Option<String>,
        /// The work is shown under it.
        expanded: bool,
    },
}

fn peer_title(p: &MeshPeer) -> String {
    crate::agentcall::compact_label(p.title.as_deref().unwrap_or(p.address.as_str())).into_owned()
}

fn clip(text: &str, max: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    let mut s: String = one.chars().take(max).collect();
    s.push('…');
    s
}

/// Backticks are markdown, not text, in a one-line description.
fn plain(s: &str) -> String {
    s.replace('`', "")
}

/// The short receipt of a sent message: "delivered", "queued, staging is offline",
/// "failed — that thread was deleted on staging".
pub fn short_receipt(sent: &hird_protocol::MeshSentItem) -> String {
    let target = sent.to.target_name.clone().unwrap_or_default();
    let r = &sent.receipt;
    let why = match &r.reason {
        Some(ReceiptReason::TargetOffline) => format!("{target} is offline"),
        Some(ReceiptReason::ThreadDeleted) => format!("that thread was deleted on {target}"),
        Some(ReceiptReason::RecipientDeleting) => format!("that thread is reserved for Delete on {target}"),
        Some(ReceiptReason::UnknownAddress) => "there is no such thread".to_owned(),
        Some(ReceiptReason::RecipientBusy) => "the recipient is busy".to_owned(),
        Some(ReceiptReason::AwaitingUser) => "the recipient is waiting for you".to_owned(),
        Some(ReceiptReason::InUseElsewhere) => "another program holds it".to_owned(),
        Some(ReceiptReason::BudgetExhausted) => "the budget ran out".to_owned(),
        Some(ReceiptReason::HubUnavailable) => "no hub is running".to_owned(),
        Some(ReceiptReason::LimitExceeded) => "a limit was exceeded".to_owned(),
        Some(ReceiptReason::PolicyDenied) => "the policy refused it".to_owned(),
        Some(ReceiptReason::RemoteDisallowed) => format!("{target} accepts no messages from other machines"),
        Some(ReceiptReason::Stopped) => "the thread was stopped".to_owned(),
        Some(ReceiptReason::NotBeneathSender) => "it was queued: the thread is not beneath the sender".to_owned(),
        Some(ReceiptReason::Unknown(s)) => s.clone(),
        None => String::new(),
    };
    match &r.status {
        ReceiptStatus::Delivered => match &r.detail {
            Some(d) => format!("delivered, {d}"),
            None => "delivered".to_owned(),
        },
        ReceiptStatus::Queued => {
            let w = r.detail.clone().unwrap_or(why);
            if w.is_empty() { "queued".to_owned() } else { format!("queued, {w}") }
        }
        ReceiptStatus::Failed => {
            let w = r.detail.clone().unwrap_or(why);
            if w.is_empty() { "failed".to_owned() } else { format!("failed · {w}") }
        }
        ReceiptStatus::OutcomeUnknown => crate::header::receipt_text(&r.status, r.reason.as_ref(), r.detail.as_deref(), &target),
        ReceiptStatus::Unknown(s) => s.clone(),
    }
}

/// The activity line an item becomes, or `None` when it is not activity.
pub fn line_of(state: &AppState, map: &AttentionMap, key: &ThreadKey, index: usize, item: &Item) -> Option<ActivityLine> {
    // The pending-delivery notices can stay in the journal, but are no
    // longer current once this exact question has been dismissed.
    if matches!(&item.body, ItemBody::Notice(_))
        && let Some(request) = item.id.as_str().strip_prefix("notice:mesh-answer-pending:")
        && let Some(question) = state.transcripts.get(key).and_then(|t| {
            let request = request.strip_suffix(":offered").unwrap_or(request);
            t.item(&ItemId::new(format!("request:{request}")))
        })
        && matches!(&question.body, ItemBody::Request(r) if r.state == hird_protocol::RequestState::Dismissed)
    {
        return None;
    }
    let in_progress = item.status == ItemStatus::InProgress;
    if let Some((_, call)) = crate::agentcall::of(item) {
        use hird_protocol::{AgentCallKind as K, AgentCallOutcome as O};
        let line = crate::agentcall::line(state, map, key, state.transcripts.get(key), item, call);
        let failed = item.status == ItemStatus::Failed || call.outcome == Some(O::Failed);
        let mark = match (&call.kind, &call.outcome) {
            (K::Message, Some(O::Resumed)) | (K::Resume, _) => LineMark::Resumed,
            (K::Message, _) => LineMark::Sent,
            (K::Spawn, _) => LineMark::Spawn,
            (K::Wait, Some(O::Returned)) if !in_progress => LineMark::Received,
            (K::Wait, _) => LineMark::Waiting,
            _ => LineMark::Tool,
        };
        let text = line.plain();
        return Some(ActivityLine { index, id: item.id.clone(), mark, text, failed, in_progress, expanded: false, highlighted: false, diff: None, call: Some(line) });
    }
    let (mark, text, failed) = match &item.body {
        ItemBody::Reasoning(_) => {
            let took = item
                .started_at
                .as_ref()
                .zip(item.completed_at.as_ref())
                .and_then(|(a, b)| Some(crate::time::secs(b)? - crate::time::secs(a)?))
                .filter(|s| *s >= 0);
            // Reasoning with nothing to read (Codex's hidden reasoning has an empty summary;
            // a thinking block can be empty) is not a line of its own unless it took long
            // enough to explain a pause (D148). Under way, it has no duration yet: it shows
            // only once it has text.
            let has_text = thought_text(item).is_some();
            let text = match (in_progress, took) {
                (true, _) if has_text => "Thinking…".to_owned(),
                (false, Some(s)) if has_text || s >= SILENT_THOUGHT_SHOWN_AFTER => format!("Thought for {}", crate::time::duration(s)),
                (false, None) if has_text => "Thought".to_owned(),
                _ => return None,
            };
            (LineMark::Thought, text, false)
        }
        ItemBody::ToolCall(t) => {
            // Harness plumbing is hidden while it runs and on success (and so counts for no
            // `N steps` or `Worked for`, P216); a failure shows normally.
            if t.quiet && item.status != ItemStatus::Failed {
                return None;
            }
            // `hirdd` decides failure per harness; a non-zero exit alone is not one.
            let failed = item.status == ItemStatus::Failed;
            let title = if in_progress { t.active_title.as_deref().unwrap_or(&t.title) } else { &t.title };
            let mut text = plain(title);
            // A skill's instructions were loaded (the harness confirmed it): say which skill.
            if let Some(skill) = &t.skill {
                text.push_str(&format!(" · {}", skill.name));
            }
            if failed {
                match t.exit_code {
                    Some(c) if c != 0 => text.push_str(&format!(" · failed (exit {c})")),
                    _ => text.push_str(" · failed"),
                }
            }
            if item.status == ItemStatus::Declined {
                text.push_str(" · declined");
            }
            (LineMark::Tool, text, failed)
        }
        ItemBody::MeshSent(_) | ItemBody::MeshReceived(_) | ItemBody::MeshSpawn(_) | ItemBody::MeshWait(_) => {
            let m = mesh_line(state, map, item)?;
            (m.mark, m.text, m.failed)
        }
        ItemBody::Notice(n) if n.notice_kind == NoticeKind::Interrupted => (LineMark::Interrupted, crate::message::one_line(&n.text), false),
        ItemBody::Notice(n) if n.notice_kind != NoticeKind::BudgetExhausted => {
            (LineMark::Notice, crate::message::one_line(notice_text(n)), n.notice_kind == NoticeKind::Error)
        }
        ItemBody::ProposedPlan(p) => (LineMark::Plan, format!("Plan v{} ready", p.revision), false),
        ItemBody::Plan(p) => {
            let done = p.steps.iter().filter(|s| s.state == hird_protocol::PlanStepState::Completed).count();
            (LineMark::Plan, format!("Plan · {done} of {} done", p.steps.len()), false)
        }
        ItemBody::Unknown(u) => (LineMark::Other, format!("{} (not shown by this version)", u.tag("kind")), false),
        _ => return None,
    };
    Some(ActivityLine { index, id: item.id.clone(), mark, text, failed, in_progress, expanded: false, highlighted: false, diff: None, call: None })
}

/// A mesh row as every renderer shows it (spec-shell §4): one quiet line of text — the agent's
/// name a link — after the slot's mark, ending in what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshLine {
    /// Its mark (the direction for a message; workers; waiting).
    pub mark: LineMark,
    /// "CI integration · delivered", "billing-service · Migration merged. 14 tests…",
    /// "Started 3 workers · 2 of 3 finished", "Waiting for search-service…".
    pub text: String,
    /// The agent's name inside `text` (a byte range) and its thread, when the line names one
    /// agent: the link.
    pub link: Option<(std::ops::Range<usize>, Option<ThreadKey>)>,
    /// Every named agent's icon and destination, in text order.
    pub names: Vec<crate::agentcall::InlineName>,
    /// A sent message's full receipt, for the open body ("Delivered · stored in its mailbox…").
    pub receipt: Option<String>,
    /// Something went wrong.
    pub failed: bool,
}

/// The line of a mesh item (a message sent or received, workers started, a wait); `None` for
/// any other item. Agent calls (D150) have their own line: [`crate::agentcall::line`].
pub fn mesh_line(state: &AppState, map: &AttentionMap, item: &Item) -> Option<MeshLine> {
    use crate::agentcall::{InlineAgent, InlineName};

    let in_progress = item.status == ItemStatus::InProgress;
    let name = |peer: &MeshPeer, text: &mut String| {
        let start = text.len();
        text.push_str(&peer_title(peer));
        InlineName {
            range: start..text.len(),
            agent: InlineAgent::peer(state, map, peer),
            key: state.key_of(&peer.address),
            at: None,
        }
    };
    let named = |peer: &MeshPeer, rest: String| {
        let mut text = String::new();
        let peer = name(peer, &mut text);
        text.push_str(&rest);
        let link = Some((peer.range.clone(), peer.key.clone()));
        (text, link, vec![peer])
    };
    Some(match &item.body {
        ItemBody::MeshSent(s) => {
            let receipt = if in_progress { "sending…".to_owned() } else { short_receipt(s) };
            let (text, link, names) = named(&s.to, format!(" · {receipt}"));
            let target = s.to.target_name.clone().unwrap_or_default();
            let full = crate::header::receipt_text(&s.receipt.status, s.receipt.reason.as_ref(), s.receipt.detail.as_deref(), &target);
            MeshLine { mark: LineMark::Sent, text, link, names, receipt: Some(full), failed: s.receipt.status == ReceiptStatus::Failed }
        }
        ItemBody::MeshReceived(r) => {
            let (text, link, names) = named(&r.from, format!(" · {}", clip(&plain(&r.message.text), 60)));
            MeshLine { mark: LineMark::Received, text, link, names, receipt: None, failed: false }
        }
        ItemBody::MeshSpawn(s) => {
            let n = s.threads.len();
            let finished = s.threads.iter().filter(|t| match state.key_of(&t.peer.address) {
                Some(k) => matches!(display(state, map, &k).mark, Mark::Done | Mark::Idle),
                None => matches!(t.state, ThreadState::Idle),
            }).count();
            let noun = if n == 1 { "worker" } else { "workers" };
            MeshLine {
                mark: LineMark::Workers,
                text: format!("Started {n} {noun} · {finished} of {n} finished"),
                link: None,
                names: Vec::new(),
                receipt: None,
                failed: s.threads.iter().any(|t| t.error.is_some()),
            }
        }
        ItemBody::MeshWait(w) => {
            let mut text = if in_progress { "Waiting for " } else { "Waited for " }.to_owned();
            if w.targets.is_empty() {
                text.push_str("a message");
            }
            let names: Vec<_> = w.targets.iter().enumerate().map(|(i, target)| {
                if i > 0 { text.push_str(", "); }
                name(&target.peer, &mut text)
            }).collect();
            if in_progress { text.push('…'); }
            let link = match names.as_slice() {
                [one] => Some((one.range.clone(), one.key.clone())),
                _ => None,
            };
            MeshLine { mark: LineMark::Waiting, text, link, names, receipt: None, failed: false }
        }
        _ => return None,
    })
}

/// Native image calls are identified even before their result arrives. Generic tools can
/// return image previews too, regardless of kind or name.
fn image_tool(tool: &hird_protocol::ToolCallItem) -> bool {
    // An incidental image (a browser action's `observe` frame) folds into its run.
    tool.tool == ToolKind::Image || tool.images.iter().any(|image| !image.incidental)
        || tool.name.as_deref().is_some_and(|name| matches!(name, "imageView" | "imageGeneration"))
        // Legacy normalized image calls may be replayed without the new kind.
        || (tool.tool == ToolKind::Other && matches!(tool.title.as_str(), "View image" | "Generate image"))
}

/// The files of a file-change item whose output is a diff.
pub fn file_stats(item: &Item) -> Option<Vec<FileStat>> {
    match &item.body {
        ItemBody::ToolCall(t) if t.tool == ToolKind::FileChange && !image_tool(t) && item.status != ItemStatus::Failed => crate::diff::stats(&t.output),
        _ => None,
    }
}

/// Consecutive scripts of one language fold into one line from this many on (P752; a lone
/// script too, thoughts-split-groups).
pub const SCRIPT_GROUP_MIN: usize = 1;

/// A folded run of one language's scripts (P752): "Ran 5 python scripts · 2 failed".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptGroup {
    /// `python`, `bash`, `node`… ([`crate::scripts::language`]).
    pub language: &'static str,
    /// How many scripts. A thought ends a group, so none lies between them.
    pub scripts: usize,
    /// How many of them failed.
    pub failed: usize,
    /// One is still running.
    pub running: bool,
}

impl ScriptGroup {
    /// "Running 3 python scripts", "Ran 3 python scripts".
    pub fn text(&self) -> String {
        let verb = if self.running { "Running" } else { "Ran" };
        let noun = if self.scripts == 1 { "script" } else { "scripts" };
        format!("{verb} {} {} {noun}", self.scripts, self.language)
    }

    /// "2 failed", drawn in the failed colour; `None` when none failed.
    pub fn failures(&self) -> Option<String> {
        (self.failed > 0).then(|| format!("{} failed", self.failed))
    }

    /// The whole line as one string (copy, accessibility).
    pub fn plain(&self) -> String {
        match self.failures() {
            Some(f) => format!("{} · {f}", self.text()),
            None => self.text(),
        }
    }
}

/// The language of a line that is an agent's shell command, for script groups.
fn script_language(item: &Item, line: &ActivityLine) -> Option<&'static str> {
    if line.call.is_some() || line.diff.is_some() {
        return None;
    }
    let ItemBody::ToolCall(t) = &item.body else { return None };
    if t.tool != ToolKind::Command || image_tool(t) || t.source.is_some() || t.workflow.is_some() || t.skill.is_some() {
        return None;
    }
    let command = t.input.as_ref().and_then(|i| i.get("command")).and_then(|c| c.as_str()).unwrap_or(&t.title);
    Some(crate::scripts::language(command))
}

/// A run split into its parts: lengths, each a script group (its language) or other lines.
/// A group is [`SCRIPT_GROUP_MIN`] or more consecutive scripts of one language; any visible
/// thought between two scripts splits them.
fn script_parts(lines: &[ActivityLine], items: &[Item]) -> Vec<(usize, Option<&'static str>)> {
    let lang = |i: usize| script_language(&items[lines[i].index], &lines[i]);
    let mut parts = Vec::new();
    let (mut i, mut plain) = (0, 0);
    while i < lines.len() {
        if let Some(language) = lang(i) {
            let (mut j, mut end, mut n) = (i + 1, i + 1, 1);
            while j < lines.len() {
                match lang(j) {
                    Some(l) if l == language => {
                        n += 1;
                        j += 1;
                        end = j;
                    }
                    _ => break,
                }
            }
            if n >= SCRIPT_GROUP_MIN {
                if i > plain {
                    parts.push((i - plain, None));
                }
                parts.push((end - i, Some(language)));
                i = end;
                plain = end;
                continue;
            }
        }
        i += 1;
    }
    if lines.len() > plain {
        parts.push((lines.len() - plain, None));
    }
    parts
}

/// A turn that changed at least this many files ends with a summary line. (One file's own
/// line already says everything the summary would.)
pub const TURN_SUMMARY_FILES: usize = 2;

fn fold_summary(lines: &[ActivityLine]) -> String {
    let tools = lines.iter().filter(|l| l.mark == LineMark::Tool && l.call.is_none()).count();
    let messages = lines.iter().filter(|l| l.call.is_some() || matches!(l.mark, LineMark::Sent | LineMark::Received)).count();
    let mut parts = Vec::new();
    if tools > 0 {
        parts.push(format!("{tools} {}", if tools == 1 { "tool" } else { "tools" }));
    }
    if messages > 0 {
        parts.push(format!("{messages} {}", if messages == 1 { "message" } else { "messages" }));
    }
    if parts.is_empty() {
        format!("{} steps", lines.len())
    } else {
        format!("{} steps · {}", lines.len(), parts.join(", "))
    }
}

/// Transfer explicit run disclosures to their current first item after prepending history.
pub fn rebase_open_runs(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &mut Expansion) {
    let Some(t) = state.transcripts.get(key) else { return };
    let runs: Vec<_> = expansion.runs.iter().filter(|(thread, _)| thread == key)
        .filter_map(|(_, id)| t.index_of(id).map(|index| (id.clone(), index))).collect();
    if runs.is_empty() { return; }
    for block in blocks_with_wakes(state, map, key, &Expansion::default()) {
        if let Block::Folded { first, last_index, .. } = block
            && let Some(start) = t.index_of(&first)
        {
            for (old, index) in &runs {
                if *old != first && (start..=last_index).contains(index) {
                    expansion.runs.remove(&(key.clone(), old.clone()));
                    expansion.runs.insert((key.clone(), first.clone()));
                }
            }
        }
    }
}

/// An opened run's summary row: its text, whether it failed, the transcript index of its last
/// item, and its script group.
pub type OpenRun = (String, bool, usize, Option<ScriptGroup>);

/// The summary rows that remain available for explicitly opened runs.
pub fn open_runs(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion) -> BTreeMap<ItemId, OpenRun> {
    open_runs_for_projection(state, map, key, expansion, false)
}

/// Build opened run summaries from the same projection as the displayed transcript.
pub fn open_runs_for_projection(
    state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion, show_wakes: bool,
) -> BTreeMap<ItemId, OpenRun> {
    if !expansion.runs.iter().any(|(thread, _)| thread == key) {
        return BTreeMap::new();
    }
    build_blocks(state, map, key, &Expansion::default(), show_wakes)
        .into_iter()
        .filter_map(|block| match block {
            Block::Folded { first, text, failed, last_index, script, .. } if expansion.runs.contains(&(key.clone(), first.clone())) => {
                Some((first, (text, failed, last_index, script)))
            }
            _ => None,
        })
        .collect()
}

/// The blocks of a thread's transcript.
pub fn blocks(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion) -> Vec<Block> {
    build_blocks(state, map, key, expansion, false)
}

/// Chat blocks for renderers with the scheduled wake card and divider.
pub fn blocks_with_wakes(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion) -> Vec<Block> {
    build_blocks(state, map, key, expansion, true)
}

fn build_blocks(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion, show_wakes: bool) -> Vec<Block> {
    let Some(t) = state.transcripts.get(key) else { return Vec::new() };
    use crate::wake::{self, Entry};
    let active = show_wakes.then(|| wake::sticky(state, key)).flatten();
    let schedule_ids: std::collections::HashSet<_> = if show_wakes {
        t.items().iter().filter_map(|item| match wake::entry(item) {
            Some(Entry::Active(id)) if state.hub.thread_wake => Some(id),
            Some(Entry::Ended { id, .. }) => Some(id),
            _ => None,
        }).chain(active.map(|wake| wake.id.as_str())).collect()
    } else {
        std::collections::HashSet::new()
    };
    let spawned = state.summary(key).is_some_and(|s| s.spawned_by.is_some());
    let thread_cwd = state.summary(key).map(|s| s.cwd.as_str());
    let focus = state.focus_item.as_ref().filter(|(k, _)| k == key).map(|(_, id)| id);
    let mut out = Vec::new();
    let mut run: Vec<ActivityLine> = Vec::new();
    let emit_run = |lines: Vec<ActivityLine>, out: &mut Vec<Block>, fold: bool, script: Option<&'static str>| {
        let Some(first) = lines.first().map(|l| l.id.clone()) else { return };
        let opened = expansion.runs.contains(&(key.clone(), first.clone()))
            || lines.iter().any(|l| l.highlighted || l.expanded && l.mark != LineMark::Thought);
        // A script group folds even with one script (thoughts-split-groups), unless that one
        // must stay in view (a failure is never muted) or was declined (a group cannot say so);
        // other runs fold from two.
        let lone_script = script.is_some() && lines.len() == 1 && {
            let item = &t.items()[lines[0].index];
            !lines[0].stays_visible(item) && item.status != ItemStatus::Declined
        };
        if fold && (lines.len() > 1 || lone_script) && !opened {
            let script = script.map(|language| {
                ScriptGroup {
                    language,
                    scripts: lines.len(),
                    failed: lines.iter().filter(|l| l.failed).count(),
                    running: lines.iter().any(|l| l.in_progress),
                }
            });
            out.push(Block::Folded {
                text: script.as_ref().map_or_else(|| fold_summary(&lines), ScriptGroup::text),
                failed: lines.iter().any(|l| l.failed),
                count: lines.len(),
                last_index: lines.last().expect("nonempty activity run").index,
                first,
                script,
            });
        } else {
            out.push(Block::Run { lines });
        }
    };
    let emit_plain = |lines: Vec<ActivityLine>, out: &mut Vec<Block>, fold: bool| {
        if !lines.iter().any(|line| line.stays_visible(&t.items()[line.index])) {
            emit_run(lines, out, fold, None);
            return;
        }
        let mut group = Vec::new();
        for line in lines {
            if line.stays_visible(&t.items()[line.index]) {
                emit_run(std::mem::take(&mut group), out, fold, None);
                out.push(Block::Run { lines: vec![line] });
            } else {
                group.push(line);
            }
        }
        emit_run(group, out, fold, None);
    };
    let flush = |run: &mut Vec<ActivityLine>, out: &mut Vec<Block>| {
        let lines = std::mem::take(run);
        // Consecutive scripts of one language always fold into one line, failures included
        // (P752); a group counts as one line towards the run's length.
        let parts = script_parts(&lines, t.items());
        // A thought never folds, so it does not make the run longer.
        let thoughts = lines.iter().filter(|l| l.mark == LineMark::Thought).count();
        let units = parts.iter().map(|(n, script)| if script.is_some() { 1 } else { *n }).sum::<usize>() - thoughts;
        // Splitting a long run must keep its smaller groups folded, too.
        let fold = units > FOLD_AFTER;
        let mut lines = lines.into_iter();
        for (n, script) in parts {
            let part: Vec<_> = lines.by_ref().take(n).collect();
            match script {
                Some(_) => emit_run(part, out, true, script),
                None => emit_plain(part, out, fold),
            }
        }
    };
    let mut seen_prompt = false;
    // Mesh items that only echo an agent call's line.
    let echoes = crate::agentcall::Echoes::of(t.items());
    // The items a `!command` block takes over: its toolCall and Claude Code's output (P346).
    let absorbed = crate::shell_block::absorbed(t.items());
    // The turn being read, with the files it changed so far.
    let mut turn: Option<(TurnId, TurnTotals, Vec<ItemId>)> = None;
    let end_turn = |turn: &mut Option<(TurnId, TurnTotals, Vec<ItemId>)>, run: &mut Vec<ActivityLine>, out: &mut Vec<Block>| {
        if let Some((id, totals, items)) = turn.take()
            && totals.files >= TURN_SUMMARY_FILES
        {
            flush(run, out);
            let expanded = expansion.turns.contains(&(key.clone(), id.clone()));
            out.push(Block::TurnChanges { turn: id, totals, expanded, items });
        }
    };
    for (index, item) in t.items().iter().enumerate() {
        if echoes.hides(item) || absorbed[index] {
            continue;
        }
        if turn.as_ref().is_none_or(|(id, _, _)| *id != item.turn_id) {
            end_turn(&mut turn, &mut run, &mut out);
            // A run never spans two turns, so a finished turn can fold on its own (D156).
            flush(&mut run, &mut out);
            turn = Some((item.turn_id.clone(), TurnTotals::default(), Vec::new()));
        }
        // A schedule's run opens with a divider (P627), whether or not wakes are shown.
        if matches!(wake::entry(item), Some(Entry::ScheduleRun(_))) {
            flush(&mut run, &mut out);
            out.push(Block::Wake { index });
            continue;
        }
        if show_wakes {
            match wake::entry(item) {
                Some(Entry::Active(_)) if state.hub.thread_wake => continue,
                Some(Entry::UncertainNotice(id)) if t.item(&wake::item_id(id))
                    .and_then(wake::entry).is_some_and(|entry| matches!(entry, Entry::Ended { state: "uncertain", .. })) => continue,
                Some(Entry::Ended { .. } | Entry::Delivery { .. }) => {
                    flush(&mut run, &mut out);
                    out.push(Block::Wake { index });
                    continue;
                }
                _ if wake::tool_schedule(item).is_some_and(|id| schedule_ids.contains(id)) => continue,
                _ => {}
            }
        }
        let block = match &item.body {
            ItemBody::UserMessage(_) => {
                seen_prompt = true;
                Some(Block::User { index })
            }
            ItemBody::MeshReceived(_) if spawned && !seen_prompt => {
                seen_prompt = true;
                Some(Block::Task { index })
            }
            // A user-run command no `!command` message took over (Codex history): its own
            // command block, where the user's message would be (P346).
            ItemBody::ToolCall(c) if c.source == Some(hird_protocol::ToolCallSource::UserShell) => {
                seen_prompt = true;
                Some(Block::User { index })
            }
            ItemBody::AgentMessage(_) => Some(Block::Prose { index }),
            ItemBody::Request(_) => Some(Block::Card { index }),
            ItemBody::ToolCall(_) if crate::workflow::card(state, key, item).is_some() => Some(Block::Card { index }),
            ItemBody::Notice(n) if n.notice_kind == NoticeKind::BudgetExhausted => Some(Block::Card { index }),
            ItemBody::Notice(n) if n.notice_kind == NoticeKind::Compaction => {
                let summary = notice_detail(n).and_then(|_| line_of(state, map, key, index, item)).map(|mut line| {
                    line.text = COMPACTION_SUMMARY.into();
                    line.expanded = expansion.lines.contains(&(key.clone(), item.id.clone()));
                    line
                });
                Some(Block::Compaction { index, summary })
            }
            ItemBody::Handoff(_) => Some(Block::Handoff { index }),
            _ => None,
        };
        match block {
            Some(b) => {
                flush(&mut run, &mut out);
                out.push(b);
            }
            None => {
                if let Some(files) = file_stats(item) {
                    // A file change: one line per file, each its own diff.
                    let highlighted = focus == Some(&item.id);
                    let all = expansion.turns.contains(&(key.clone(), item.turn_id.clone()));
                    for (n, f) in files.iter().enumerate() {
                        if let Some((_, totals, items)) = &mut turn {
                            totals.add(f);
                            if !items.contains(&item.id) {
                                items.push(item.id.clone());
                            }
                        }
                        // While the turn shows all, a file toggled one by one is one the user
                        // hid; otherwise it is one the user opened.
                        let toggled = expansion.files.contains(&(key.clone(), item.id.clone(), n));
                        let expanded = if all { !toggled } else { (highlighted && n == 0) || toggled };
                        run.push(ActivityLine {
                            index,
                            id: item.id.clone(),
                            mark: LineMark::Tool,
                            text: relative_to(&f.title, thread_cwd),
                            failed: false,
                            in_progress: item.status == ItemStatus::InProgress,
                            expanded,
                            highlighted,
                            diff: Some(DiffPart { file: n, added: f.added, removed: f.removed }),
                            call: None,
                        });
                    }
                } else if let Some(mut line) = line_of(state, map, key, index, item) {
                    line.highlighted = focus == Some(&item.id);
                    let entry = (key.clone(), item.id.clone());
                    line.expanded = if line.mark == LineMark::Thought {
                        thought_text(item).is_some()
                    } else {
                        holds_with_cwd(Some(t), thread_cwd, item, &line).is_some() && (line.highlighted || expansion.lines.contains(&entry))
                    };
                    run.push(line);
                }
            }
        }
    }
    end_turn(&mut turn, &mut run, &mut out);
    flush(&mut run, &mut out);
    out
}

/// Caption at a completed context boundary.
pub const COMPACTED: &str = "Context compacted";
const COMPACTION_SUMMARY: &str = "Compaction summary";

/// The boundary's label and time. An unfinished event is a status rather than a boundary.
pub fn compaction(item: &Item) -> Option<(&str, Option<i64>, bool)> {
    let ItemBody::Notice(notice) = &item.body else { return None };
    if notice.notice_kind != NoticeKind::Compaction {
        return None;
    }
    let label = match item.status {
        ItemStatus::Completed => COMPACTED,
        ItemStatus::InProgress => "Compacting context…",
        ItemStatus::Failed => "Context compaction failed",
        ItemStatus::Declined => "Context compaction declined",
        ItemStatus::Unknown(_) => &notice.text,
    };
    let at = item.completed_at.as_ref().or(item.started_at.as_ref()).and_then(crate::time::secs);
    Some((label, at, item.status == ItemStatus::Completed))
}

/// The notice body only when it adds something to the text that is already shown.
pub fn notice_detail(notice: &hird_protocol::NoticeItem) -> Option<&str> {
    let detail = notice.body.as_deref()?;
    let normalized = normalized_detail(detail);
    (!normalized.is_empty() && normalized != normalized_detail(&notice.text)).then_some(detail)
}

fn normalized_detail(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` without ANSI escape sequences (colours, cursor moves, window titles), for display
/// only: the raw text is never altered.
pub fn strip_ansi(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\u{1b}') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters, intermediates, then a final byte 0x40–0x7E.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: up to BEL or the string terminator `ESC \`.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            // Any other two-byte escape.
            _ => {}
        }
    }
    std::borrow::Cow::Owned(out)
}

fn one_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The next word of `s` and what follows it.
fn next_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    s.find(char::is_whitespace).map_or((s, ""), |i| s.split_at(i))
}

/// A command without the shell that wraps it: `/bin/bash -lc '…'`, `bash -c '…'`,
/// `pwsh -Command …`, `powershell -Command …`, `cmd /c …`, with the outer quotes removed.
fn unwrap_shell(command: &str) -> &str {
    let command = command.trim();
    let (first, mut rest) = next_word(command);
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    let found = match base {
        "bash" | "sh" | "zsh" | "dash" => loop {
            let (flag, after) = next_word(rest);
            if !flag.starts_with('-') || flag.starts_with("--") {
                break false;
            }
            rest = after;
            if flag.contains('c') {
                break true;
            }
        },
        "pwsh" | "powershell" => loop {
            let (flag, after) = next_word(rest);
            if !flag.starts_with('-') {
                break false;
            }
            rest = after;
            if flag.eq_ignore_ascii_case("-command") || flag.eq_ignore_ascii_case("-c") {
                break true;
            }
        },
        "cmd" => {
            let (flag, after) = next_word(rest);
            rest = after;
            flag.eq_ignore_ascii_case("/c")
        }
        _ => false,
    };
    if !found {
        return command;
    }
    let rest = rest.trim();
    for quote in ['\'', '"'] {
        if let Some(inner) = rest.strip_prefix(quote).and_then(|r| r.strip_suffix(quote)) {
            return inner;
        }
    }
    rest
}

/// A title as a bare command: no `Ran `/`Running `, no backticks, no trailing ellipsis.
fn title_command(title: &str) -> String {
    let title = title.trim();
    let title = title.strip_prefix("Ran ").or_else(|| title.strip_prefix("Running ")).unwrap_or(title);
    one_space(&title.replace('`', "")).trim_end_matches('…').trim_end().to_owned()
}

/// A recorded shell command, only when it carries more than the tool's title says: the same
/// command in `/bin/bash -lc '…'` or backticks is not worth opening a row for.
pub fn command_detail(tool: &hird_protocol::ToolCallItem) -> Option<&str> {
    if tool.tool != ToolKind::Command {
        return None;
    }
    let recorded = tool.input.as_ref().and_then(|input| input.get("command").or_else(|| input.get("CommandLine"))).and_then(|c| c.as_str());
    let Some(command) = recorded else {
        // No recorded input: a title of several lines is the command itself, and the row
        // shows it on one line only, so the open body keeps it whole.
        return tool.title.trim().contains(['\n', '\r']).then_some(tool.title.as_str());
    };
    if command.trim().is_empty() {
        return None;
    }
    // The open body shows the command without its `/bin/bash -lc '…'` wrapper (Show raw keeps it).
    let unwrapped = unwrap_shell(command);
    let bare = one_space(unwrapped);
    let title = title_command(&tool.title);
    (!bare.is_empty() && bare != title && !title.contains(&bare)).then_some(unwrapped)
}

/// A notice's words. A background command's start says only that: the command, cut short on
/// one line, could not be read anyway, and the running commands list shows it. Older `hirdd`
/// journaled the command after a colon.
fn notice_text(n: &hird_protocol::NoticeItem) -> &str {
    const STARTED: &str = "Started background command";
    if n.notice_kind == NoticeKind::Info && n.text.starts_with(STARTED) && n.text[STARTED.len()..].starts_with(':') {
        STARTED
    } else {
        &n.text
    }
}

/// A file line's words with the thread's own folder dropped from its paths: a harness that
/// writes absolute paths in its diff headers reads like one that writes relative ones.
fn relative_to(title: &str, thread_cwd: Option<&str>) -> String {
    match thread_cwd.map(|c| c.trim_end_matches(['/', '\\'])).filter(|c| !c.is_empty()) {
        Some(cwd) => title.replace(&format!("{cwd}/"), "").replace(&format!("{cwd}\\"), ""),
        None => title.to_owned(),
    }
}

/// The working directory, only when it is not the thread's own: that one is not news.
pub fn cwd_detail<'a>(tool: &'a hird_protocol::ToolCallItem, thread_cwd: Option<&str>) -> Option<&'a str> {
    let cwd = tool.cwd.as_ref()?.as_str();
    let normal = |p: &str| p.trim().replace('\\', "/").trim_end_matches('/').to_owned();
    (!cwd.trim().is_empty() && thread_cwd.is_none_or(|t| normal(t) != normal(cwd))).then_some(cwd)
}

/// The text of a title or an output, to tell whether one only repeats the other: case,
/// spacing, backticks, a leading verb and trailing punctuation do not count.
fn echo_of(text: &str) -> String {
    let flat = one_space(&text.replace('`', "")).to_lowercase();
    let bare = ["ran ", "read ", "settled ", "stopped ", "listed "].iter().find_map(|v| flat.strip_prefix(v)).unwrap_or(&flat);
    bare.trim_end_matches(['.', ':', '…', '!', ' ']).to_owned()
}

/// Output to show below an ordinary tool row: not a self-contained acknowledgement, not
/// empty, and not just the title said again.
pub fn tool_output_detail(tool: &hird_protocol::ToolCallItem) -> Option<&str> {
    let text = tool.output.trim();
    if tool.output_redundant || text.is_empty() || text == "Command exited with code 0." || echo_of(text) == echo_of(&tool.title) {
        return None;
    }
    Some(tool.output.as_str())
}

pub const RAW_CALL: &str = "Raw call";
pub const HIDE_RAW_CALL: &str = "Hide raw call";
pub const SHOW_RAW: &str = "Show raw";
pub const HIDE_RAW: &str = "Hide raw";
pub const RAW_MENU: &str = "transcript.tool";
pub const RAW_ACTION: &str = "transcript.tool.raw";
pub const RAW_INPUT: &str = "Input";
pub const RAW_OUTPUT: &str = "Output";

pub fn raw_truncation(tool: &hird_protocol::ToolCallItem) -> Option<String> {
    tool.output_truncated.then(|| tool.output_bytes.map_or_else(
        || "Output is longer. The rest is on the target.".to_owned(),
        |bytes| format!("Output is longer ({bytes} bytes). The rest is on the target."),
    ))
}

pub fn has_raw_tool_payload(tool: &hird_protocol::ToolCallItem) -> bool {
    tool.input.is_some() || !tool.output.is_empty() || tool.output_truncated
}

/// The disclosure label, only for steps with content beyond the collapsed row.
pub fn holds(item: &Item, line: &ActivityLine) -> Option<String> {
    holds_with_cwd(None, None, item, line)
}

/// As [`holds`], knowing the transcript (an agent call's live receipt) and the thread's own
/// working directory (a tool's `cwd` that is the same one is not a detail).
pub fn holds_with_cwd(transcript: Option<&Transcript>, thread_cwd: Option<&str>, item: &Item, line: &ActivityLine) -> Option<String> {
    if line.diff.is_some() {
        return Some("diff".into());
    }
    if line.mark == LineMark::Thought {
        return None;
    }
    let has_details = match &item.body {
        ItemBody::ToolCall(tc) if line.call.is_some() => {
            // Agent calls expose the receipt, the peers, the task or the result, when the
            // open body holds more than the line.
            tc.agent_call.as_ref().zip(line.call.as_ref()).is_some_and(|(ac, call)| crate::agentcall::has_detail(transcript, tc, ac, call))
        }
        ItemBody::ToolCall(tc) => {
            let out = tool_output_detail(tc);
            let has_other = command_detail(tc).is_some() || cwd_detail(tc, thread_cwd).is_some() || tc.output_truncated || !tc.images.is_empty();
            if let Some(label) = tc.holds_label.as_deref().filter(|s| !s.trim().is_empty())
                && (out.is_some() || has_other)
            {
                return Some(label.to_owned());
            }
            if let Some(out) = out {
                // Markdown is read, not counted: its source lines say nothing about its length.
                if tc.output_format == Some(hird_protocol::ToolOutputFormat::Markdown) {
                    return Some(GENERIC_HOLDS.into());
                }
                let n = out.trim_end().lines().count();
                // One line is shown on hover only (`Details`); more is counted.
                return Some(if tc.output_truncated {
                    format!("{n}+ lines")
                } else if n >= 2 {
                    format!("{n} lines")
                } else {
                    GENERIC_HOLDS.into()
                });
            }
            has_other
        }
        ItemBody::Notice(n) => notice_detail(n).is_some(),
        // Sent and received messages also show direction, peer details and receipt or time.
        ItemBody::MeshSent(_) | ItemBody::MeshReceived(_) => true,
        ItemBody::MeshSpawn(spawn) => !spawn.threads.is_empty(),
        ItemBody::MeshWait(wait) => wait.for_messages,
        ItemBody::Plan(plan) => !plan.steps.is_empty() || plan.explanation.as_ref().is_some_and(|text| !text.trim().is_empty()),
        _ => false,
    };
    has_details.then(|| GENERIC_HOLDS.into())
}

/// What a step holds when nothing more specific can be said.
pub const GENERIC_HOLDS: &str = "Details";

/// The label at the end of a step: what it holds while closed, `Hide` while open.
pub fn step_label(holds: &str, open: bool) -> &str {
    if open { "Hide" } else { holds }
}

/// The label a step shows now: as [`step_label`], except that the generic `Details` shows
/// only while the row is under the pointer or has keyboard focus (`active`); its width stays
/// reserved, so nothing moves. A named label (`14 lines`, `reasoning`, `diff`) and `Hide`
/// always show.
pub fn step_label_at(holds: &str, open: bool, active: bool) -> Option<&str> {
    if !open && holds == GENERIC_HOLDS && !active { None } else { Some(step_label(holds, open)) }
}

/// The original Markdown of a thought with text.
pub fn thought_text(item: &Item) -> Option<&str> {
    match &item.body {
        ItemBody::Reasoning(r) if !r.reasoning.trim().is_empty() => Some(&r.reasoning),
        _ => None,
    }
}

/// Preserve the disclosure above a run that the user explicitly opened.
pub fn with_open_run_headers(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &Expansion, visible: Vec<Block>) -> Vec<Block> {
    if !expansion.runs.iter().any(|(thread, _)| thread == key) {
        return visible;
    }

    let mut headers = std::collections::BTreeMap::new();
    for block in blocks_with_wakes(state, map, key, &Expansion::default()) {
        if let Block::Folded { first, .. } = &block
            && expansion.runs.contains(&(key.clone(), first.clone()))
        {
            headers.insert(first.clone(), block);
        }
    }

    let mut result = Vec::with_capacity(visible.len() + headers.len());
    for block in visible {
        if let Block::Run { lines } = &block
            && let Some(header) = lines.first().and_then(|line| headers.remove(&line.id))
        {
            result.push(header);
        }
        result.push(block);
    }
    result
}

/// "Expand all tool lines": every folded run of the thread opens and every activity line in
/// it is expanded (file diffs keep their own state: a turn's "show all" opens those).
pub fn expand_all(state: &AppState, map: &AttentionMap, key: &ThreadKey, expansion: &mut Expansion) {
    for b in blocks(state, map, key, expansion) {
        if let Block::Folded { first, .. } = b {
            expansion.runs.insert((key.clone(), first));
        }
    }
    let Some(t) = state.transcripts.get(key) else { return };
    let thread_cwd = state.summary(key).map(|s| s.cwd.as_str());
    for b in blocks(state, map, key, expansion) {
        match b {
            Block::Run { lines } => {
                for l in lines.into_iter().filter(|l| l.diff.is_none() && l.mark != LineMark::Thought
                    && holds_with_cwd(Some(t), thread_cwd, &t.items()[l.index], l).is_some())
                {
                    expansion.lines.insert((key.clone(), l.id));
                }
            }
            Block::Compaction { summary: Some(line), .. } => {
                expansion.lines.insert((key.clone(), line.id));
            }
            _ => {}
        }
    }
}

/// "Collapse all tool lines": the thread's currently loaded lines, runs and diffs collapse.
pub fn collapse_all(_state: &AppState, key: &ThreadKey, expansion: &mut Expansion) {
    expansion.lines.retain(|(k, _)| k != key);
    expansion.runs.retain(|(k, _)| k != key);
    expansion.files.retain(|(k, _, _)| k != key);
    expansion.rest.retain(|(k, _, _)| k != key);
    expansion.turns.retain(|(k, _)| k != key);
    expansion.raw.retain(|(k, _)| k != key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_output_holds_details_not_a_line_count() {
        let it = wire_tool("i", "completed", serde_json::json!({ "tool": "other", "title": "Checked CI on #25", "output": "# CI\n\n- a\n- b\n", "outputFormat": "markdown" }));
        let row = ActivityLine { index: 0, id: "i".into(), mark: LineMark::Tool, text: String::new(), failed: false, in_progress: false, expanded: false, highlighted: false, diff: None, call: None };
        assert_eq!(holds(&it, &row).as_deref(), Some(GENERIC_HOLDS));
    }

    #[test]
    fn a_background_start_does_not_name_its_command() {
        let notice = |text: &str| hird_protocol::NoticeItem { notice_kind: NoticeKind::Info, text: text.into(), ..serde_json::from_value(serde_json::json!({ "noticeKind": "info", "text": "" })).unwrap() };
        assert_eq!(notice_text(&notice("Started background command: CARGO_TARGET_DIR=$PWD/t cargo build")), "Started background command");
        assert_eq!(notice_text(&notice("Started background command")), "Started background command");
        assert_eq!(notice_text(&notice("Started something else: x")), "Started something else: x");
    }

    #[test]
    fn a_file_line_drops_the_threads_own_folder() {
        let cwd = Some("/home/dev/hird/");
        assert_eq!(relative_to("Edited /home/dev/hird/daemon/src/a.ts", cwd), "Edited daemon/src/a.ts");
        assert_eq!(relative_to("Renamed /home/dev/hird/a.rs → /home/dev/hird/b.rs", cwd), "Renamed a.rs → b.rs");
        assert_eq!(relative_to("Edited /tmp/x.rs", cwd), "Edited /tmp/x.rs");
        assert_eq!(relative_to("Edited C:\\w\\a.rs", Some("C:\\w")), "Edited a.rs");
        assert_eq!(relative_to("Edited src/a.rs", None), "Edited src/a.rs");
    }
    use hird_protocol::{ReasoningItem, TargetId, ThreadId};

    /// The lines one reasoning item becomes, alone in a transcript.
    fn lines_of(text: &str, status: ItemStatus, took: Option<i64>) -> Vec<String> {
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("t"));
        let item = Item {
            id: ItemId::new("r1"),
            turn_id: TurnId::new("t1"),
            status,
            body: ItemBody::Reasoning(ReasoningItem { reasoning: text.to_owned(), summary: true }),
            started_at: Some(crate::time::timestamp(1_000)),
            completed_at: took.map(|s| crate::time::timestamp(1_000 + s)),
        };
        let mut t = crate::transcript::Transcript::new();
        t.upsert(item, 1);
        let mut state = AppState::default();
        state.transcripts.insert(key.clone(), t);
        let map = AttentionMap::compute(&state);
        blocks(&state, &map, &key, &Expansion::default())
            .into_iter()
            .flat_map(|b| match b {
                Block::Run { lines } => lines.into_iter().map(|l| l.text).collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn line(mark: LineMark, diff: Option<DiffPart>) -> ActivityLine {
        ActivityLine {
            index: 0,
            id: ItemId::new("i"),
            mark,
            text: String::new(),
            failed: false,
            in_progress: false,
            expanded: false,
            highlighted: false,
            diff,
            call: None,
        }
    }

    fn item(body: ItemBody) -> Item {
        Item { id: ItemId::new("i"), turn_id: TurnId::new("t1"), status: ItemStatus::Completed, body, started_at: None, completed_at: None }
    }

    #[test]
    fn dismissed_questions_hide_only_their_stale_delivery_notices() {
        use serde_json::json;
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("t"));
        let question: Item = serde_json::from_value(json!({
            "id": "request:mq-1", "turnId": "t1", "kind": "request", "status": "inProgress",
            "requestId": "mq-1", "requestKind": "question", "state": "pending",
            "questions": [{"id":"q1", "text":"Volume?"}]
        })).unwrap();
        let notice = |id: &str| serde_json::from_value::<Item>(json!({
            "id": id, "turnId": "t1", "kind": "notice", "noticeKind": "info",
            "status": "completed", "text": "Your answer is saved. Waiting to deliver."
        })).unwrap();
        let matching = notice("notice:mesh-answer-pending:mq-1");
        let offered = notice("notice:mesh-answer-pending:mq-1:offered");
        let other = notice("notice:mesh-answer-pending:mq-2");
        let mut state = AppState::default();
        let mut t = crate::transcript::Transcript::new();
        t.upsert(question, 1);
        state.transcripts.insert(key.clone(), t);
        let map = AttentionMap::compute(&state);
        assert!(line_of(&state, &map, &key, 0, &matching).is_some());
        state.transcripts.get_mut(&key).unwrap().set_request_state(
            &hird_protocol::RequestId::new("mq-1"), hird_protocol::RequestState::Dismissed, 2,
        );
        let map = AttentionMap::compute(&state);
        assert!(line_of(&state, &map, &key, 0, &matching).is_none());
        assert!(line_of(&state, &map, &key, 0, &offered).is_none());
        assert!(line_of(&state, &map, &key, 0, &other).is_some());
    }

    #[test]
    fn a_mesh_line_names_its_agent_as_a_link() {
        let peer: MeshPeer = serde_json::from_value(serde_json::json!({ "address": "hird://devbox/t-ci", "title": "CI integration", "targetName": "devbox" })).expect("peer");
        let sent: hird_protocol::MeshSentItem = serde_json::from_value(serde_json::json!({
            "to": peer, "message": { "id": "m1", "from": "hird://local/t-orch", "to": "hird://devbox/t-ci", "kind": "message", "text": "billing is merged", "sentAt": "2026-12-02T10:00:00Z", "seq": 1 },
            "receipt": { "status": "delivered" }
        }))
        .expect("sent");
        let state = AppState::default();
        let map = AttentionMap::compute(&state);
        let m = mesh_line(&state, &map, &item(ItemBody::MeshSent(sent))).expect("line");
        assert_eq!(m.mark, LineMark::Sent);
        assert!(m.text.starts_with("CI integration · "), "{}", m.text);
        assert_eq!(&m.text[m.link.as_ref().expect("link").0.clone()], "CI integration");
        assert!(m.receipt.is_some());
        let wait: hird_protocol::MeshWaitItem = serde_json::from_value(serde_json::json!({ "targets": [{ "peer": peer, "state": "running" }] })).expect("wait");
        let mut w = item(ItemBody::MeshWait(wait));
        w.status = ItemStatus::InProgress;
        let m = mesh_line(&state, &map, &w).expect("line");
        assert_eq!(m.text, "Waiting for CI integration…");
        assert_eq!(&m.text[m.link.expect("link").0], "CI integration");
        assert_eq!(mesh_line(&state, &map, &item(ItemBody::Reasoning(ReasoningItem { reasoning: "x".into(), summary: true }))), None);
    }

    #[test]
    fn a_step_says_what_it_holds() {
        let thought = item(ItemBody::Reasoning(ReasoningItem { reasoning: "Check the prefix.".into(), summary: true }));
        assert_eq!(holds(&thought, &line(LineMark::Thought, None)), None);
        let silent = item(ItemBody::Reasoning(ReasoningItem { reasoning: " ".into(), summary: true }));
        assert_eq!(holds(&silent, &line(LineMark::Thought, None)), None);
        let mut tc: hird_protocol::ToolCallItem = serde_json::from_value(serde_json::json!({ "title": "cargo test", "tool": "command" })).expect("tool call");
        tc.output = (1..=14).map(|i| format!("line {i}\n")).collect();
        let run = item(ItemBody::ToolCall(tc.clone()));
        assert_eq!(holds(&run, &line(LineMark::Tool, None)).as_deref(), Some("14 lines"));
        tc.output = "ok".into();
        assert_eq!(holds(&item(ItemBody::ToolCall(tc.clone())), &line(LineMark::Tool, None)).as_deref(), Some("Details"));
        // The same output on one line is only a hover; many are counted; a cut one says so.
        tc.output = "a\nb\n".into();
        assert_eq!(holds(&item(ItemBody::ToolCall(tc.clone())), &line(LineMark::Tool, None)).as_deref(), Some("2 lines"));
        tc.output_truncated = true;
        assert_eq!(holds(&item(ItemBody::ToolCall(tc.clone())), &line(LineMark::Tool, None)).as_deref(), Some("2+ lines"));
        tc.output_truncated = false;
        tc.output = "ok".into();
        let diff = Some(DiffPart { file: 0, added: 1, removed: 1 });
        assert_eq!(holds(&run, &line(LineMark::Tool, diff)).as_deref(), Some("diff"));
        tc.output.clear();
        assert_eq!(holds(&item(ItemBody::ToolCall(tc)), &line(LineMark::Tool, None)), None);
        assert_eq!(step_label("14 lines", false), "14 lines");
        assert_eq!(step_label("14 lines", true), "Hide");
        assert_eq!(step_label_at("Details", false, false), None);
        assert_eq!(step_label_at("Details", false, true), Some("Details"));
        assert_eq!(step_label_at("Details", true, false), Some("Hide"));
        assert_eq!(step_label_at("14 lines", false, false), Some("14 lines"));
    }

    #[test]
    fn only_new_painted_detail_enables_activity_disclosure() {
        use serde_json::json;
        let state = AppState::default();
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("t"));
        let map = AttentionMap::compute(&state);
        let notice = |kind, text, body| json!({"kind": "notice", "noticeKind": kind, "text": text, "body": body});
        let cases = [
            (notice("info", "Entered review mode", None), None),
            (notice("modelRerouted", "Model changed", Some("  Model changed  ")), None),
            (notice("interrupted", "Interrupted", Some(" ")), None),
            (notice("warning", "Retry failed", Some("The worker is offline")), Some("Details")),
            (json!({"kind": "toolCall", "tool": "command", "title": "Ran `true`","input": {"command": "true"}, "exitCode": 0}), None),
            (json!({"kind": "toolCall", "tool": "command", "title": "Ran a shell script", "input": {"command": "make verify"}}), Some("Details")),
            (json!({"kind": "toolCall", "tool": "command", "title": "Checked", "cwd": "/tmp"}), Some("Details")),
            (json!({"kind": "toolCall", "tool": "mcp", "title": "Checked", "output": " "}), None),
            (json!({"kind": "toolCall", "tool": "mcp", "title": "Checked", "output": "Checked\n"}), None),
            (json!({"kind": "toolCall", "tool": "mcp", "title": "Read log", "outputTruncated": true}), Some("Details")),
            (json!({"kind": "plan", "steps": []}), None),
            (json!({"kind": "plan", "steps": [], "explanation": "Still deciding"}), Some("Details")),
            (json!({"kind": "futureStatus"}), None),
        ];
        for (wire, want) in cases {
            let it = item(serde_json::from_value(wire.clone()).unwrap());
            let row = line_of(&state, &map, &key, 0, &it).unwrap();
            assert_eq!(holds(&it, &row).as_deref(), want, "{wire}");
        }

        let mut state = state;
        let mut transcript = crate::transcript::Transcript::new();
        let entry = (key.clone(), ItemId::new("i"));
        transcript.upsert(item(serde_json::from_value(notice("info", "Entered review mode", None)).unwrap()), 1);
        state.transcripts.insert(key.clone(), transcript);
        let mut expansion = Expansion::default();
        expansion.lines.insert(entry.clone());
        state.focus_item = Some(entry.clone());
        let visible = blocks(&state, &map, &key, &expansion);
        assert!(matches!(&visible[..], [Block::Run { lines }] if lines[0].highlighted && !lines[0].expanded));
        expansion.lines.clear();
        expand_all(&state, &map, &key, &mut expansion);
        assert!(!expansion.lines.contains(&entry));
    }

    #[test]
    fn empty_reasoning_is_not_a_line() {
        assert!(lines_of("", ItemStatus::Completed, Some(0)).is_empty());
        assert!(lines_of("  \n\n ", ItemStatus::Completed, Some(1)).is_empty());
        assert!(lines_of("", ItemStatus::Completed, None).is_empty());
    }

    #[test]
    fn empty_reasoning_that_took_a_while_reads_as_a_pause() {
        assert_eq!(lines_of("", ItemStatus::Completed, Some(SILENT_THOUGHT_SHOWN_AFTER)), ["Thought for 2s"]);
        assert_eq!(lines_of(" ", ItemStatus::Completed, Some(75)), ["Thought for 1m"]);
    }

    #[test]
    fn reasoning_with_text_keeps_its_line() {
        assert_eq!(lines_of("Check the prefix.", ItemStatus::Completed, Some(0)), ["Thought for 0s"]);
        assert_eq!(lines_of("Check the prefix.", ItemStatus::Completed, Some(4)), ["Thought for 4s"]);
        assert_eq!(lines_of("Check the prefix.", ItemStatus::Completed, None), ["Thought"]);
    }

    #[test]
    fn reasoning_under_way_has_no_duration() {
        assert_eq!(lines_of("Check the", ItemStatus::InProgress, None), ["Thinking…"]);
        // Nothing to read yet: no line, and never "Thought for 0s".
        assert!(lines_of("", ItemStatus::InProgress, None).is_empty());
        assert!(lines_of("", ItemStatus::InProgress, Some(0)).is_empty());
    }

    #[test]
    fn a_confirmed_skill_load_names_the_skill_and_other_tools_do_not() {
        use hird_protocol::{SkillLoad, ToolCallItem, ToolKind};
        let tool = |title: &str, skill: Option<&str>| ToolCallItem {
            tool: ToolKind::Other,
            title: title.to_owned(),
            input: None,
            output: String::new(),
            output_truncated: false,
            output_bytes: None,
            exit_code: None,
            cwd: None,
            agent_call: None,
            workflow: None,
            skill: skill.map(|n| SkillLoad { name: n.to_owned() }),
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
        };
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("t"));
        let mut t = crate::transcript::Transcript::new();
        for (n, body) in [("a", tool("Skill loaded", Some("review"))), ("b", tool("Read skill instructions", Some("plan"))), ("c", tool("Skill", None))] {
            let item = Item { id: ItemId::new(n), turn_id: TurnId::new("t1"), status: ItemStatus::Completed, body: ItemBody::ToolCall(body), started_at: None, completed_at: None };
            t.upsert(item, 1);
        }
        let mut state = AppState::default();
        state.transcripts.insert(key.clone(), t);
        let map = AttentionMap::compute(&state);
        let lines: Vec<String> = blocks(&state, &map, &key, &Expansion::default())
            .into_iter()
            .flat_map(|b| match b {
                Block::Run { lines } => lines.into_iter().map(|l| l.text).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(lines, ["Skill loaded · review", "Read skill instructions · plan", "Skill"]);
    }

    fn wire_tool(id: &str, status: &str, tool: serde_json::Value) -> Item {
        let mut v = serde_json::json!({ "id": id, "turnId": "t1", "kind": "toolCall", "status": status });
        v.as_object_mut().unwrap().extend(tool.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn bash(id: &str) -> Item {
        wire_tool(id, "completed", serde_json::json!({ "tool": "command", "title": format!("echo {id}"), "input": { "command": format!("echo {id}") }, "exitCode": 0 }))
    }

    fn thought_item(id: &str) -> Item {
        serde_json::from_value(serde_json::json!({
            "id": id, "turnId": "t1", "kind": "reasoning", "status": "completed", "reasoning": "Consider the options.", "summary": true
        })).unwrap()
    }

    /// The blocks of a transcript of just these items, as short strings.
    fn shape_of(items: Vec<Item>) -> Vec<String> {
        let key = ThreadKey::new(TargetId::new("local"), ThreadId::new("t"));
        let mut t = crate::transcript::Transcript::new();
        for (n, item) in items.into_iter().enumerate() {
            t.upsert(item, n as u64 + 1);
        }
        let mut state = AppState::default();
        state.transcripts.insert(key.clone(), t);
        let map = AttentionMap::compute(&state);
        blocks(&state, &map, &key, &Expansion::default()).into_iter().map(|b| match b {
            Block::Run { lines } => format!("run[{}]", lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" | ")),
            Block::Folded { text, failed, .. } => format!("folded[{text}{}]", if failed { " !" } else { "" }),
            _ => "other".to_owned(),
        }).collect()
    }

    #[test]
    fn a_thought_splits_a_script_group() {
        let mut items: Vec<Item> = (1..=4).map(|n| bash(&format!("a{n}"))).collect();
        items.push(thought_item("th"));
        items.extend((1..=4).map(|n| bash(&format!("b{n}"))));
        assert_eq!(shape_of(items), ["folded[Ran 4 bash scripts]", "run[Thought]", "folded[Ran 4 bash scripts]"]);
        // A script left alone by the thought is a group of one, too.
        let items = vec![bash("p1"), thought_item("th"), bash("p2"), bash("p3")];
        assert_eq!(shape_of(items), ["folded[Ran 1 bash script]", "run[Thought]", "folded[Ran 2 bash scripts]"]);
    }

    #[test]
    fn a_thought_splits_a_folded_run() {
        let step = |n: usize| wire_tool(&format!("s{n}"), "completed", serde_json::json!({ "tool": "other", "title": format!("Read file{n}") }));
        let mut items: Vec<Item> = (1..=4).map(step).collect();
        items.push(thought_item("th"));
        items.extend((5..=11).map(step));
        assert_eq!(shape_of(items), ["folded[4 steps · 4 tools]", "run[Thought]", "folded[7 steps · 7 tools]"]);
        // The 5 steps on each side stay a short run, a thought between them or not.
        let mut items: Vec<Item> = (1..=3).map(step).collect();
        items.push(thought_item("th"));
        items.extend((4..=6).map(step));
        assert_eq!(shape_of(items), ["run[Read file1 | Read file2 | Read file3]", "run[Thought]", "run[Read file4 | Read file5 | Read file6]"]);
    }

    #[test]
    fn a_quiet_call_is_hidden_unless_it_failed_and_failure_is_the_status_alone() {
        let quiet = |status: &str| wire_tool("q", status, serde_json::json!({ "tool": "other", "title": "Loaded tools", "quiet": true }));
        assert!(shape_of(vec![quiet("completed")]).is_empty());
        assert!(shape_of(vec![quiet("inProgress")]).is_empty());
        assert_eq!(shape_of(vec![quiet("failed")]), ["run[Loaded tools · failed]"]);
        // A non-zero exit that `hirdd` did not call a failure is not one.
        let exit = |status: &str| wire_tool("e", status, serde_json::json!({ "tool": "command", "title": "Ran grep x", "exitCode": 1 }));
        // (a lone script folds into its group of one; not failed, it has no failed mark)
        assert_eq!(shape_of(vec![exit("completed")]), ["folded[Ran 1 bash script]"]);
        assert_eq!(shape_of(vec![exit("failed")]), ["run[Ran grep x · failed (exit 1)]"]);
        assert_eq!(shape_of(vec![exit("declined")]), ["run[Ran grep x · declined]"]);
    }

    #[test]
    fn a_running_call_reads_in_the_running_tense() {
        let call = |status: &str| wire_tool("c", status, serde_json::json!({
            "tool": "other", "title": "Read src/a.rs", "activeTitle": "Reading src/a.rs"
        }));
        assert_eq!(shape_of(vec![call("inProgress")]), ["run[Reading src/a.rs]"]);
        assert_eq!(shape_of(vec![call("completed")]), ["run[Read src/a.rs]"]);
        // A lone command is its script group's one script, which says it runs.
        let command = |status: &str| wire_tool("c", status, serde_json::json!({
            "tool": "command", "title": "Ran cargo check", "activeTitle": "Running cargo check"
        }));
        assert_eq!(shape_of(vec![command("inProgress")]), ["folded[Running 1 bash script]"]);
    }

    #[test]
    fn only_a_meant_image_splits_a_run() {
        let browser = |n: usize, incidental: bool| wire_tool(&format!("b{n}"), "completed", serde_json::json!({
            "tool": "other", "title": "Clicked in browser", "images": [{ "uploadId": "u", "name": "frame.png", "incidental": incidental }]
        }));
        let items = vec![browser(1, true), browser(2, true), browser(3, false), browser(4, true)];
        assert_eq!(
            shape_of(items),
            ["run[Clicked in browser | Clicked in browser]", "run[Clicked in browser]", "run[Clicked in browser]"]
        );
        let named = wire_tool("n", "completed", serde_json::json!({ "tool": "other", "title": "Looked", "name": "imageView" }));
        assert!(image_tool(match &named.body { ItemBody::ToolCall(t) => t, _ => unreachable!() }));
    }

    #[test]
    fn ansi_is_stripped_for_display_only() {
        assert!(matches!(strip_ansi("plain\ttext"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: no \u{1b}]0;title\u{7}file\u{1b}]8;;http://x\u{1b}\\link"), "error: no filelink");
    }

    fn command_tool(wire: serde_json::Value) -> hird_protocol::ToolCallItem {
        let mut v = serde_json::json!({ "tool": "command", "title": "x" });
        v.as_object_mut().unwrap().extend(wire.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_command_is_a_detail_only_when_it_says_more_than_the_title() {
        let detail = |title: &str, command: &str| command_detail(&command_tool(serde_json::json!({ "title": title, "input": { "command": command } }))).is_some();
        assert!(!detail("Ran cargo test", "cargo test"));
        assert!(!detail("Ran cargo test", "/bin/bash -lc 'cargo test'"));
        assert!(!detail("Ran `cargo  test`", "bash -c \"cargo test\""));
        assert!(!detail("Ran Get-Date", "pwsh -Command Get-Date"));
        assert!(!detail("Ran dir", "cmd /c dir"));
        assert!(detail("Inspect memory pressure", "free -h && cat /proc/pressure/memory"));
        assert!(detail("Ran cargo test", "/bin/bash -lc 'cargo test -p hird-core'"));
        let antigravity = command_tool(serde_json::json!({ "title": "Run the build", "input": { "CommandLine": "make all" } }));
        assert_eq!(command_detail(&antigravity), Some("make all"));
    }

    #[test]
    fn a_working_directory_is_a_detail_only_when_it_is_not_the_threads_own() {
        let tool = command_tool(serde_json::json!({ "cwd": "/home/me/hird/" }));
        assert_eq!(cwd_detail(&tool, Some("/home/me/hird")), None);
        assert_eq!(cwd_detail(&tool, Some("/home/me/other")), Some("/home/me/hird/"));
        assert_eq!(cwd_detail(&tool, None), Some("/home/me/hird/"));
        let win = command_tool(serde_json::json!({ "cwd": "C:\\work\\app\\" }));
        assert_eq!(cwd_detail(&win, Some("C:/work/app")), None);
        assert_eq!(cwd_detail(&command_tool(serde_json::json!({ "cwd": "  " })), None), None);
    }

    #[test]
    fn an_output_that_only_repeats_the_row_is_not_a_detail() {
        let output = |title: &str, output: &str, redundant: bool| {
            let t = command_tool(serde_json::json!({ "title": title, "output": output, "outputRedundant": redundant }));
            tool_output_detail(&t).is_some()
        };
        assert!(!output("Ran make", "", false));
        assert!(!output("Settled thread", "Thread settled.", true));
        assert!(!output("Ran cargo test", "cargo test\n", false));
        assert!(!output("Stopped cargo watch", "Stopped Cargo Watch.", false));
        assert!(!output("Ran make", "Command exited with code 0.", false));
        assert!(output("Ran make", "error: no rule\n", false));
    }

    #[test]
    fn a_row_holds_what_its_structured_label_and_its_detail_say() {
        let with = |wire: serde_json::Value| {
            let it = item(ItemBody::ToolCall(command_tool(wire)));
            holds_with_cwd(None, Some("/p"), &it, &line(LineMark::Tool, None))
        };
        // Nothing beyond the row: not expandable.
        assert_eq!(with(serde_json::json!({ "title": "Waited 30s", "tool": "other", "cwd": "/p/" })), None);
        // The label is the disclosure, once there is something to open.
        let found = serde_json::json!({ "tool": "other", "title": "Searched x", "holdsLabel": "14 matches", "output": "a\nb\n" });
        assert_eq!(with(found).as_deref(), Some("14 matches"));
        assert_eq!(with(serde_json::json!({ "tool": "other", "title": "Searched y", "holdsLabel": "8 files" })), None);
        // A different working directory is a detail of its own.
        assert_eq!(with(serde_json::json!({ "tool": "other", "title": "Ran x", "cwd": "/q" })).as_deref(), Some("Details"));
    }
}
