//! Attention and display state: what mark and word a thread shows, everywhere.
//!
//! Needing the user outranks every other state. A thread's own attention comes from the
//! requests still open on it (its hints, when they are fresher than its summary; otherwise
//! the summary's `needsAttention`) or from its orchestration's budget holding back an
//! agent-started turn while the thread is idle ([`budget_mark`], D164). The merged thread
//! index also tells us which threads are waiting for their HIRD workers (P340).

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::attach::ConnectionStatus;
use hird_protocol::{RunningCommand, ThreadState, ThreadSummary};

use crate::hints::RequestKindWord;
use crate::key::ThreadKey;
use crate::state::AppState;

/// The mark a thread or target shows: a distinct shape plus a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mark {
    /// Play triangle (the symbol alone, D122).
    Running,
    /// Red exclamation.
    NeedsYou,
    /// Pause (an orchestration's budget ran out — it also needs the user).
    Paused,
    /// Hourglass.
    Waiting,
    /// A shell prompt (`>_`): the turn ended, but processes the harness runs in the background
    /// for this thread still run (P439). The tooltip says how many ([`background_tip`]).
    Background,
    /// Check.
    Done,
    /// Cross.
    Failed,
    /// Nothing drawn.
    Idle,
    /// Nothing drawn: unreachable (the row is dimmed).
    Offline,
    /// Nothing drawn: disabled (the row is dimmed).
    Off,
}

impl Mark {
    /// The word shown beside the mark. Idle shows a relative time instead (empty here).
    pub fn word(self) -> &'static str {
        match self {
            Mark::Running => "running",
            Mark::NeedsYou => "needs you",
            Mark::Paused => "paused",
            Mark::Waiting => "waiting",
            Mark::Background => "background",
            Mark::Done => "done",
            Mark::Failed => "failed",
            Mark::Idle => "",
            Mark::Offline => "offline",
            Mark::Off => "off",
        }
    }

    /// Urgency, for "the most urgent state" (lower is more urgent).
    pub fn urgency(self) -> u8 {
        match self {
            Mark::NeedsYou => 0,
            Mark::Paused => 1,
            Mark::Failed => 2,
            Mark::Running => 3,
            Mark::Waiting => 4,
            Mark::Background => 5,
            Mark::Offline => 6,
            Mark::Done => 7,
            Mark::Idle => 8,
            Mark::Off => 9,
        }
    }
}

/// Why a thread needs the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    /// A request is open.
    Request(RequestKindWord),
    /// The summary says so; the kind is not known yet.
    Unspecified,
    /// The orchestration rooted here ran out of budget.
    BudgetReached,
}

impl Attention {
    /// "approval", "question", "budget reached", "needs you".
    pub fn word(self) -> &'static str {
        match self {
            Attention::Request(kind) => kind.word(),
            Attention::Unspecified => "needs you",
            Attention::BudgetReached => "budget reached",
        }
    }
}

/// A thread's own attention, ignoring descendants.
///
/// A thread held by another program or client has none here: the user cannot answer from this
/// window, so it is not "needs you" in this window (its cards say "answer in the other
/// program" instead).
pub fn own_attention(state: &AppState, key: &ThreadKey) -> Option<Attention> {
    own_attention_of(state, key, state.threads.get(key)?)
}

fn own_attention_of(state: &AppState, key: &ThreadKey, rec: &crate::state::ThreadRecord) -> Option<Attention> {
    // Held by another program: not "needs you" here. (A stopped WSL distro does not hide a
    // blocked thread: its question is still the user's.) A harness sub-agent's requests follow
    // its parent's writer (D162). A disconnected native subagent's pending request
    // still belongs in the cycle. This does not enable its answer controls.
    let subagent_offline = rec.summary.subagent.is_some() && state.store_away(key).is_none()
        && state.target(&key.target).is_some_and(|target| !target.connected() || target.daemon_updating());
    // The thread's control without a second lookup or a clone: this runs for every thread on
    // every frame.
    let control = state.transcripts.get(key).and_then(|t| t.control.as_ref()).unwrap_or(&rec.summary.control);
    if !control.may_act() && !state.may_answer(key) && !subagent_offline {
        return None;
    }
    let from_requests = match state.hints.get(key) {
        Some(h) if h.stamp > rec.stamp => h.open_request().map(Attention::Request),
        Some(h) if rec.summary.state == ThreadState::NeedsAttention => {
            Some(h.open_request().map_or(Attention::Unspecified, Attention::Request))
        }
        _ if rec.summary.state == ThreadState::NeedsAttention => Some(Attention::Unspecified),
        _ => None,
    };
    if from_requests.is_some() {
        return from_requests;
    }
    if budget_mark(state, key) == Some(BudgetMark::Paused) {
        return Some(Attention::BudgetReached);
    }
    None
}

/// What a root thread shows of its orchestration's used-up budget (D164).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetMark {
    /// The quiet note — "Agent budget reached" and **Continue** — beside the thread's real
    /// state: its own turn runs, or nothing an agent started is held back.
    Reached,
    /// ❚❚ "Paused · budget reached": the thread is idle and an agent-started turn is held back.
    Paused,
}

/// Whether the orchestration rooted at this thread has used up its budget, and how loudly to
/// say it. A budget only stops mesh actions (agent-started turns, spawns); it never hides what
/// the thread itself is doing, so a running thread keeps its spinner and gets the quiet note.
pub fn budget_mark(state: &AppState, key: &ThreadKey) -> Option<BudgetMark> {
    // Most windows hold no budget: then no address is built for every thread on every frame.
    if state.budgets.is_empty() {
        return None;
    }
    let b = state.budgets.get(&key.address()).filter(|b| b.exhausted)?;
    // An older target does not say what it holds back: then the budget alone says it.
    let held = b.held.is_none_or(|n| n > 0);
    let busy = matches!(base_mark(state, key), Mark::Running | Mark::Waiting);
    Some(if held && !busy { BudgetMark::Paused } else { BudgetMark::Reached })
}

/// Attention for every thread at once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttentionMap {
    /// Threads that need the user.
    pub own: BTreeMap<ThreadKey, Attention>,
    waiting_for_workers: BTreeSet<ThreadKey>,
}

impl AttentionMap {
    /// Compute from current requests and thread summaries.
    pub fn compute(state: &AppState) -> Self {
        let mut own = BTreeMap::new();
        let mut waiting_for_workers = BTreeSet::new();
        for (key, rec) in &state.threads {
            if let Some(a) = own_attention_of(state, key, rec) {
                own.insert(key.clone(), a);
            }
            let mut worker = &rec.summary;
            if !matches!(worker.state, ThreadState::Running | ThreadState::Waiting | ThreadState::NeedsAttention) {
                continue;
            }
            // A worker waiting on its own workers also keeps its parent waiting. Visit
            // each newly waiting ancestor once, including when several workers reach it.
            while worker.reports_to_parent == Some(true) {
                let Some(parent) = worker.spawned_by.as_ref().and_then(ThreadKey::from_address) else { break };
                let Some(summary) = state.summary(&parent) else { break };
                if !matches!(summary.state, ThreadState::Idle | ThreadState::Done | ThreadState::Failed)
                    || !waiting_for_workers.insert(parent)
                {
                    break;
                }
                worker = summary;
            }
        }
        Self { own, waiting_for_workers }
    }

    /// The thread's own attention.
    pub fn of(&self, key: &ThreadKey) -> Option<Attention> {
        self.own.get(key).copied()
    }

}

/// How a thread is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadDisplay {
    /// The mark.
    pub mark: Mark,
    /// Its own attention.
    pub attention: Option<Attention>,
    /// Held by another program or client: read-only here.
    pub read_only: bool,
    /// Its last turn ended while nobody looked (D114): the cornflower outline. Not drawn
    /// while the thread needs the user, is paused or running — those marks already
    /// say more, and win where both would be drawn.
    pub unseen: bool,
    /// Running in fast mode (D125), as the target reports it: the spinner is yellow and
    /// turns a little faster. Only ever set beside the running mark.
    pub fast: bool,
    /// A running turn launched with Ultrafast.
    pub ultrafast: bool,
}

/// The display of a thread.
pub fn display(state: &AppState, map: &AttentionMap, key: &ThreadKey) -> ThreadDisplay {
    display_of(state, map, key, state.summary(key))
}

/// [`display`] with the thread's summary already looked up: the sidebar draws this for every
/// listed thread.
pub(crate) fn display_of(state: &AppState, map: &AttentionMap, key: &ThreadKey, summary: Option<&ThreadSummary>) -> ThreadDisplay {
    let attention = map.of(key);
    let read_only = summary.is_some_and(|s| !state.transcripts.get(key).and_then(|t| t.control.as_ref()).unwrap_or(&s.control).may_act());
    let mark = match attention {
        Some(Attention::BudgetReached) => Mark::Paused,
        Some(_) => Mark::NeedsYou,
        None => match base_mark_of(state, key, summary) {
            Mark::Idle | Mark::Done | Mark::Failed | Mark::Background if map.waiting_for_workers.contains(key) => Mark::Waiting,
            mark => mark,
        },
    };
    let unseen = state.is_unseen(key) && unseen_shows(mark);
    let summary = summary.filter(|_| mark == Mark::Running);
    let ultrafast = summary.is_some_and(|s| s.ultrafast == Some(true));
    let fast = !ultrafast && summary.is_some_and(|s| s.fast);
    ThreadDisplay { mark, attention, read_only, unseen, fast, ultrafast }
}

/// Whether the unseen outline is drawn beside this mark (D114's precedence): needs you,
/// paused and running take precedence. Failed retains the unread outline like Done.
pub fn unseen_shows(mark: Mark) -> bool {
    !matches!(mark, Mark::NeedsYou | Mark::Paused | Mark::Running)
}

/// The mark from the thread's own state, without attention.
fn base_mark(state: &AppState, key: &ThreadKey) -> Mark {
    base_mark_of(state, key, state.summary(key))
}

fn base_mark_of(state: &AppState, key: &ThreadKey, summary: Option<&ThreadSummary>) -> Mark {
    let target = state.target(&key.target);
    if let Some(t) = target {
        if !t.entry.enabled || matches!(t.entry.state.status, ConnectionStatus::Disabled | ConnectionStatus::Stopped) {
            return Mark::Off;
        }
        if t.entry.state.status == ConnectionStatus::Offline {
            return Mark::Offline;
        }
    }
    let Some(s) = summary else { return Mark::Idle };
    // The target reports explicit waits, waits for harness sub-agents, and completed work.
    match &s.state {
        ThreadState::Running => Mark::Running,
        ThreadState::NeedsAttention if state.hints.get(key).is_some_and(|h| h.running_turn.is_some()) => Mark::Running,
        ThreadState::Waiting => Mark::Waiting,
        ThreadState::Failed => Mark::Failed,
        // The turn is over but its background processes still run (P439).
        _ if !background_commands_of(target, s).is_empty() => Mark::Background,
        ThreadState::Done => Mark::Done,
        _ => Mark::Idle,
    }
}

/// The processes the thread's harness reports running in the background for it, once its
/// turn has ended (P439): `ThreadSummary.runningCommands`, which only an adapter that can see
/// them fills. Empty while a turn runs, and whenever the list cannot be trusted: the target is
/// not connected or has not refreshed it since connecting, or the thread's store is away.
pub fn background_commands<'a>(state: &'a AppState, key: &ThreadKey) -> &'a [RunningCommand] {
    match state.summary(key) {
        Some(s) => background_commands_of(state.target(&key.target), s),
        None => &[],
    }
}

fn background_commands_of<'a>(target: Option<&crate::state::TargetRecord>, s: &'a ThreadSummary) -> &'a [RunningCommand] {
    let current = target.is_some_and(|t| t.connected() && t.commands_current);
    if !current || s.unavailable.is_some() || s.turn_active == Some(true) {
        return &[];
    }
    s.running_commands.as_deref().unwrap_or_default()
}

/// The background mark's detail (P439): "Waiting on 1 background process: npm run dev", or
/// "Waiting on 3 background processes". `None` when the thread has none.
pub fn background_tip(state: &AppState, key: &ThreadKey) -> Option<String> {
    match background_commands(state, key) {
        [] => None,
        [one] => Some(match one.command.lines().map(str::trim).find(|l| !l.is_empty()) {
            Some(line) => format!("{}: {}", background_tag(1), elide(line, 80)),
            None => background_tag(1),
        }),
        many => Some(background_tag(many.len())),
    }
}

/// The header tag of the background mark: the tip without the command.
pub fn background_tag(count: usize) -> String {
    if count == 1 { "Waiting on 1 background process".to_owned() } else { format!("Waiting on {count} background processes") }
}

fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The mark of a target's connection.
pub fn target_mark(state: &AppState, target: &hird_protocol::TargetId) -> Mark {
    match state.target(target) {
        Some(t) if !t.entry.enabled => Mark::Off,
        Some(t) => match t.entry.state.status {
            ConnectionStatus::Connected => Mark::Done,
            ConnectionStatus::Connecting => Mark::Running,
            ConnectionStatus::Disabled | ConnectionStatus::Stopped => Mark::Off,
            ConnectionStatus::Incompatible => Mark::Failed,
            _ => Mark::Offline,
        },
        None => Mark::Offline,
    }
}
