//! **Move to Tailscale** (docs/design/ssh-to-tailnet-wizard.md, docs/07-ui.md Settings →
//! Targets): the wizard's state and the renderer-neutral view of its five steps (Check, Choose,
//! Review, Move, Done), the card at the top of Settings → Targets, and the phone's read-only run
//! page. egui and the Android view controller draw what this module says; neither decides a
//! wording or a rule of its own.
//!
//! The hub owns every connection and the run (invariant 14): the check is `hub/tailnet/plan`
//! (read-only), the move is `hub/tailnet/migrate`, and the run comes back as
//! `hub/tailnet/migration` notifications. The window keeps only the user's choices. Every
//! state-changing call has its own operation id and an uncertain outcome is shown, never sent
//! again (invariant 10; [`crate::client`]).

use std::collections::{BTreeMap, BTreeSet};

use hird_protocol::attach::{
    HubTailnetKey, HubTailnetMigration, HubTailnetMigrationTarget, HubTailnetMoveState, HubTailnetNodeChoice, HubTailnetNodeSide,
    HubTailnetPlanAction, HubTailnetPlanFix, HubTailnetPlanMachine, HubTailnetPlanResult, HubTailnetPlanRow, HubTailnetPlanState,
    HubTailnetRunState,
};
use hird_protocol::{OpId, TargetId};

/// The wizard's title, and the run page's on the phone.
pub const TITLE: &str = "Move to Tailscale";
/// The SSH section's header button and the card's.
pub const BUTTON: &str = "Move to Tailscale…";
/// The five steps, in order.
pub const STEPS: [&str; 5] = ["Check", "Choose", "Review", "Move", "Done"];
/// Under the SSH section on the phone, which only follows a run.
pub const PHONE_LINE: &str = "Move SSH targets to Tailscale from HIRD on your computer.";
/// The phone's run page, at the end.
pub const PHONE_CHANGE: &str = "Open HIRD on your computer to go back to SSH or move the rest.";
/// The phone's run page, while it runs.
pub const PHONE_FOLLOW: &str = "Open HIRD on your computer to change anything here.";
/// The Move page: the run belongs to the hub.
pub const MOVE_NOTE: &str = "You can close this window. The move carries on in the hub, and Settings · Targets shows where it is.";
/// The Review page's list of what happens.
pub const REVIEW_INTRO: &str = "For each machine, one at a time, HIRD:\n• installs its service there, which starts at login,\n• switches the targets to Tailscale and reconnects,\n• checks that they answer over Tailscale.\nThreads, projects and settings stay the same.";
/// The Review page's key option.
pub const KEY_OPTION: &str = "Remove HIRD's SSH key from each machine once it works over Tailscale";
/// The Review page's wait option (unticked by default).
pub const WAIT_OPTION: &str = "Wait until a machine has no running turns before moving it";
/// The quiet check behind the card runs at most this often.
pub const QUIET_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// The hub's last check (`hub/tailnet/plan`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The last answer, or why there is none.
    pub result: Option<Result<HubTailnetPlanResult, String>>,
    /// A check is out (the list stays as it was until it answers).
    pub asking: bool,
    /// When the last check was asked (the card's quiet check runs at most once an hour).
    pub asked_at: Option<std::time::Instant>,
    /// The question changed while a check was out (a node side): its answer is dropped and the
    /// check is asked again with the new choice.
    pub again: bool,
}

impl Plan {
    pub fn new() -> Self {
        Self { result: None, asking: false, asked_at: None, again: false }
    }

    /// The answered plan, when it has one.
    pub fn ok(&self) -> Option<&HubTailnetPlanResult> {
        self.result.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// The row of a target.
    pub fn row(&self, id: &TargetId) -> Option<(&HubTailnetPlanMachine, &HubTailnetPlanRow)> {
        self.ok()?.machines.iter().find_map(|m| m.rows.iter().find(|r| &r.id == id).map(|r| (m, r)))
    }

    /// Rows that are *Ready*.
    pub fn ready(&self) -> usize {
        self.ok().map_or(0, |p| p.machines.iter().flat_map(|m| &m.rows).filter(|r| r.state == HubTailnetPlanState::Ready).count())
    }
}

impl Default for Plan {
    fn default() -> Self {
        Self::new()
    }
}

/// Which page the wizard shows. Move and Done follow the hub's run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// Check and Choose: one page that fills in as the check answers.
    Choose,
    Review,
    /// The run: Move while it runs, Done once it is over.
    Run,
}

/// `hub/tailnet/migrate` sent from the Review page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// Waiting for the hub's answer.
    Sending(OpId),
    /// Refused (nothing started), or (`uncertain`) the answer was lost: whether the move
    /// started is not known, and it is not sent again.
    Failed { message: String, uncertain: bool },
}

/// **Continue**, **Stop here**, **Stop after this one** or **Close** on the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunCallKind {
    Continue,
    Stop,
    Close,
}

/// A call about the run and what came of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunCall {
    pub kind: RunCallKind,
    /// `None` while the hub works; then the error to show (`true`: not known whether it
    /// happened).
    pub failed: Option<(String, bool)>,
}

/// The wizard on the desktop, while open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wizard {
    pub page: Page,
    /// Opened from a row's **Use Tailscale…** (or **Move the rest**): only these are ticked
    /// by default.
    pub only: Option<BTreeSet<TargetId>>,
    /// Targets the user ticked or unticked; the others follow their row's default.
    pub ticks: BTreeMap<TargetId, bool>,
    /// The user's pick in a *Choose one* machine.
    pub picked: BTreeMap<String, TargetId>,
    /// *Needs a fix* rows the user chose to move anyway (asked once).
    pub anyway: BTreeSet<TargetId>,
    /// The row whose *Move anyway?* question is open.
    pub asking_anyway: Option<TargetId>,
    /// Node sides the user chose (a PC whose Windows and a distro are both signed in).
    pub sides: BTreeMap<String, HubTailnetNodeSide>,
    pub remove_key: bool,
    pub wait_idle: bool,
    pub start: Option<Start>,
    /// *Not connected yet* rows the user chose to wait for (their buttons go).
    pub waiting: BTreeSet<TargetId>,
    /// *Not known* rows the user pressed **Check** on: their row reads the check's answer.
    pub checked: BTreeSet<TargetId>,
}

impl Wizard {
    /// A wizard on the check (ticks follow each row's default), or on `only`.
    pub fn new(only: Option<BTreeSet<TargetId>>) -> Self {
        Self {
            page: Page::Choose,
            only,
            ticks: BTreeMap::new(),
            picked: BTreeMap::new(),
            anyway: BTreeSet::new(),
            asking_anyway: None,
            sides: BTreeMap::new(),
            remove_key: true,
            wait_idle: false,
            start: None,
            waiting: BTreeSet::new(),
            checked: BTreeSet::new(),
        }
    }

    /// The node sides to send with the check and the move.
    pub fn choices(&self) -> Vec<HubTailnetNodeChoice> {
        self.sides.iter().map(|(machine, side)| HubTailnetNodeChoice { machine: machine.clone(), side: side.clone() }).collect()
    }

    /// Whether a row is ticked now (its default unless the user changed it).
    pub fn ticked(&self, machine: &HubTailnetPlanMachine, row: &HubTailnetPlanRow) -> bool {
        match row.state {
            HubTailnetPlanState::ChooseOne => self.picked.get(&machine.key) == Some(&row.id),
            HubTailnetPlanState::NeedsFix => self.anyway.contains(&row.id) && self.ticks.get(&row.id).copied().unwrap_or(true),
            HubTailnetPlanState::Ready => self.ticks.get(&row.id).copied().unwrap_or_else(|| self.default_on(&row.id)),
            HubTailnetPlanState::Through => {
                self.ticks.get(&row.id).copied().unwrap_or_else(|| self.default_on(&row.id)) && self.behind_ok(machine)
            }
            HubTailnetPlanState::CannotMove | HubTailnetPlanState::Offline => false,
        }
    }

    fn default_on(&self, id: &TargetId) -> bool {
        self.only.as_ref().is_none_or(|only| only.contains(id))
    }

    /// A row that moves behind its machine's node can move: the machine's own row is ticked,
    /// or the machine has none in this check (its node already serves this hub).
    pub fn behind_ok(&self, machine: &HubTailnetPlanMachine) -> bool {
        let own: Vec<_> = machine.rows.iter().filter(|r| r.state != HubTailnetPlanState::Through).collect();
        own.is_empty() || own.iter().any(|r| r.state != HubTailnetPlanState::Through && self.ticked(machine, r))
    }

    /// The chosen targets, in the check's order.
    pub fn chosen(&self, plan: &HubTailnetPlanResult) -> Vec<TargetId> {
        plan.machines.iter().flat_map(|m| m.rows.iter().filter(|r| self.ticked(m, r)).map(|r| r.id.clone())).collect()
    }
}

/// A *Needs a fix* row may be ticked anyway (after *Move anyway?*) when every fix is a
/// command the user runs: nothing for HIRD to update, check or connect first.
pub fn anyway_allowed(row: &HubTailnetPlanRow) -> bool {
    row.state == HubTailnetPlanState::NeedsFix && !row.fixes.is_empty() && row.fixes.iter().all(|f| f.command.is_some() && f.action.is_none())
}

/// *Move anyway?* for a *Needs a fix* row.
pub fn anyway_question(row: &HubTailnetPlanRow) -> String {
    format!("Move {} anyway? {} may be offline until someone signs in there.", row.name, row.name)
}

// ── The view ─────────────────────────────────────────────────────────────────────────────────

/// How a line reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Good,
    Working,
    Warning,
    Failed,
    Muted,
}

/// Where a step of the strip is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepMark {
    Done,
    Current,
    Ahead,
}

/// The tick of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    /// A box: ticked or not.
    Box(bool),
    /// A box that cannot be ticked (`[-]`).
    Locked,
    /// One of a *Choose one* machine's radio buttons.
    Radio(bool),
}

/// Something the user can do in the wizard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Cancel,
    Next,
    Back,
    Move,
    StopAfterThis,
    Continue,
    StopHere,
    /// Close the wizard (the run carries on).
    Hide,
    /// Close a finished run's Done page (`hub/tailnet/migration/close`).
    CloseRun,
    /// A new check from the Done page.
    CheckAgain,
    /// The Done page: choose the targets the run did not start.
    MoveRest,
    SelectAllReady,
    Clear,
    /// Tick or untick a row (a *Needs a fix* row asks first).
    Tick(TargetId),
    /// Pick one target of a *Choose one* machine.
    Pick(String, TargetId),
    /// The node side of a PC.
    Side(String, HubTailnetNodeSide),
    /// *Move anyway?* answered.
    MoveAnyway(TargetId),
    KeepOnSsh(TargetId),
    /// Probe again (the whole check runs again; nothing is written).
    Recheck,
    /// **Update now** on a row (`hub/targets/updateDaemon`, which asks when turns would stop).
    UpdateNow(TargetId),
    /// Connect the target (**Retry**).
    Connect(TargetId),
    /// **Copy** a command or a line (HIRD never runs it).
    Copy(String),
    /// Open a web page (the Tailscale download).
    Link(String),
    /// The Review page's options.
    RemoveKey(bool),
    WaitIdle(bool),
    /// **Back to SSH** on a *Not connected yet* row.
    BackToSsh(TargetId),
    /// **Wait** on a *Not connected yet* row.
    Wait(TargetId),
    /// **Check** on a *Not known* row: the read-only check, nothing sent again.
    Check(TargetId),
    /// **Move ‹name›** after a check: a new check with that target alone ticked, then a new
    /// move (a choice the user made, never a re-send).
    MoveOne(TargetId),
}

/// A button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub act: Act,
    pub label: String,
    pub enabled: bool,
    /// Why it is not available.
    pub reason: Option<String>,
    pub primary: bool,
}

impl Button {
    fn new(act: Act, label: impl Into<String>) -> Self {
        Self { act, label: label.into(), enabled: true, reason: None, primary: false }
    }

    fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    fn off(mut self, reason: impl Into<String>) -> Self {
        self.enabled = false;
        self.reason = Some(reason.into());
        self
    }
}

/// A line under a row: a reason or fix, with its command or link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub tone: Tone,
    /// A command or key line shown as code, with **Copy**.
    pub code: Option<String>,
    pub buttons: Vec<Button>,
}

impl Line {
    fn text(text: impl Into<String>, tone: Tone) -> Self {
        Self { text: text.into(), tone, code: None, buttons: Vec::new() }
    }
}

/// One target on a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub target: TargetId,
    /// "devbox (leandro)".
    pub label: String,
    /// "Ready", "Needs a fix", "Moved · Ready over Tailscale · HIRD's key removed".
    pub state: String,
    pub tone: Tone,
    pub tick: Option<Tick>,
    pub lines: Vec<Line>,
}

/// A machine's group on the Choose page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupView {
    pub key: String,
    /// "devbox · Linux · devbox.tail1234.ts.net".
    pub heading: String,
    /// The node side choice of a PC with both sides signed in: (label, side, chosen).
    pub sides: Vec<(String, HubTailnetNodeSide, bool)>,
    pub rows: Vec<RowView>,
}

/// One of the wizard's pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WizardView {
    pub title: String,
    pub steps: Vec<(String, StepMark)>,
    /// Which step is current (0-based), for anchors.
    pub step: usize,
    pub intro: Option<String>,
    /// The Choose page's groups.
    pub groups: Vec<GroupView>,
    /// The Review, Move and Done pages' rows.
    pub rows: Vec<RowView>,
    /// Ticks on the Review page: (act to flip, label, on).
    pub options: Vec<(Act, String, bool)>,
    /// Under the key option: which servers have HIRD's key.
    pub option_note: Option<String>,
    /// The *Move anyway?* question, while open: (text, Move anyway, Keep on SSH).
    pub question: Option<(String, Vec<Button>)>,
    /// "Checked 4 of 6 · 2 offline", "2 moved, 1 stayed on SSH.".
    pub summary: Option<String>,
    /// What is wrong with the whole page (the hub cannot say its node, a lost answer).
    pub problem: Option<Line>,
    pub notes: Vec<String>,
    /// Above the list (Select all ready, Clear).
    pub tools: Vec<Button>,
    pub buttons: Vec<Button>,
    /// Busy: waiting for the hub.
    pub busy: bool,
}

impl WizardView {
    fn new(step: usize) -> Self {
        let steps = STEPS
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mark = match i.cmp(&step) {
                    std::cmp::Ordering::Less => StepMark::Done,
                    std::cmp::Ordering::Equal => StepMark::Current,
                    std::cmp::Ordering::Greater => StepMark::Ahead,
                };
                (format!("{} {s}", i + 1), mark)
            })
            .collect();
        Self {
            title: TITLE.into(),
            steps,
            step,
            intro: None,
            groups: Vec::new(),
            rows: Vec::new(),
            options: Vec::new(),
            option_note: None,
            question: None,
            summary: None,
            problem: None,
            notes: Vec::new(),
            tools: Vec::new(),
            buttons: Vec::new(),
            busy: false,
        }
    }
}

/// Facts about the hub's targets the pages need, from the client's state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Targets HIRD installed its SSH key on (the Review page names them).
    pub hird_key: BTreeSet<TargetId>,
    /// Targets reached over Tailscale now.
    pub on_tailnet: BTreeSet<TargetId>,
    /// Targets that keep their SSH route (**Back to SSH** is possible).
    pub previous_ssh: BTreeSet<TargetId>,
}

impl Facts {
    pub fn of(state: &crate::state::AppState) -> Self {
        let mut f = Self::default();
        for t in &state.targets {
            let id = &t.entry.id;
            if state.ssh_records.get(id).and_then(crate::ssh_setup::SetupRecord::installed).is_some() {
                f.hird_key.insert(id.clone());
            }
            if matches!(t.entry.transport, hird_protocol::attach::TargetTransport::Tailnet(_)) {
                f.on_tailnet.insert(id.clone());
            }
            if t.entry.previous_ssh.is_some() {
                f.previous_ssh.insert(id.clone());
            }
        }
        f
    }
}

fn n_targets(n: usize) -> String {
    if n == 1 { "1 target".into() } else { format!("{n} targets") }
}

fn list(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

fn os_word(os: &str) -> &str {
    match os {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    }
}

fn plan_state(state: &HubTailnetPlanState, row: &HubTailnetPlanRow) -> (String, Tone) {
    match state {
        HubTailnetPlanState::Ready => ("Ready".into(), Tone::Good),
        HubTailnetPlanState::NeedsFix => ("Needs a fix".into(), Tone::Warning),
        HubTailnetPlanState::CannotMove => ("Cannot move".into(), Tone::Failed),
        HubTailnetPlanState::Offline => ("Offline · connect it first".into(), Tone::Muted),
        HubTailnetPlanState::ChooseOne => ("Choose one".into(), Tone::Warning),
        HubTailnetPlanState::Through => (format!("Through {}", row.through.as_deref().unwrap_or("its machine")), Tone::Good),
    }
}

fn fix_line(fix: &HubTailnetPlanFix, row: &HubTailnetPlanRow) -> Line {
    let mut line = Line::text(&fix.text, Tone::Normal);
    if let Some(command) = &fix.command {
        line.code = Some(command.clone());
        line.buttons.push(Button::new(Act::Copy(command.clone()), "Copy"));
    }
    if let Some(link) = &fix.link {
        line.buttons.push(Button::new(Act::Link(link.clone()), "Download Tailscale"));
    }
    match fix.action {
        Some(HubTailnetPlanAction::UpdateDaemon) => line.buttons.push(Button::new(Act::UpdateNow(row.id.clone()), "Update now")),
        Some(HubTailnetPlanAction::Connect) => line.buttons.push(Button::new(Act::Connect(row.id.clone()), "Retry")),
        Some(HubTailnetPlanAction::CheckAgain) | None => {}
    }
    if fix.command.is_some() || fix.action == Some(HubTailnetPlanAction::CheckAgain) {
        line.buttons.push(Button::new(Act::Recheck, "Check again"));
    }
    line
}

/// The row's label: "name (user)" when the check knows the user.
fn row_label(row: &HubTailnetPlanRow) -> String {
    match &row.user {
        Some(u) if !u.is_empty() && !row.name.contains(&format!("({u})")) => format!("{} ({u})", row.name),
        _ => row.name.clone(),
    }
}

/// The wizard's page, from the client's state.
pub fn view(wizard: &Wizard, plan: &Plan, run: Option<&HubTailnetMigration>, run_call: Option<&RunCall>, facts: &Facts) -> WizardView {
    match (wizard.page, run) {
        (Page::Run, Some(run)) => run_view(wizard, plan, run, run_call, facts, true),
        (Page::Run, None) => {
            // The run was closed elsewhere, or the start's answer is out.
            let mut v = WizardView::new(3);
            match &wizard.start {
                Some(Start::Sending(_)) => {
                    v.busy = true;
                    v.summary = Some("Starting the move…".into());
                }
                Some(Start::Failed { message, uncertain }) => v.problem = Some(start_problem(message, *uncertain)),
                None => v.summary = Some("The move is over and was closed.".into()),
            }
            v.buttons.push(Button::new(Act::Hide, "Close"));
            v
        }
        (Page::Review, _) => review_view(wizard, plan, facts),
        (Page::Choose, _) => choose_view(wizard, plan, run),
    }
}

fn start_problem(message: &str, uncertain: bool) -> Line {
    let text = if uncertain {
        "The connection to the hub was lost before it answered: whether the move started is not known. Settings · Targets shows the run once the hub is back; nothing was sent again.".to_owned()
    } else {
        message.to_owned()
    };
    Line::text(text, if uncertain { Tone::Warning } else { Tone::Failed })
}

fn choose_view(wizard: &Wizard, plan: &Plan, run: Option<&HubTailnetMigration>) -> WizardView {
    let loaded = plan.ok();
    let mut v = WizardView::new(if loaded.is_some() { 1 } else { 0 });
    match &plan.result {
        None => {
            v.busy = true;
            v.summary = Some("Checking every SSH target…".into());
        }
        Some(Err(e)) => v.problem = Some(Line::text(format!("The hub could not check the targets: {e}"), Tone::Failed)),
        Some(Ok(p)) => {
            if let Some(fix) = &p.unavailable {
                let mut line = Line::text(&fix.text, Tone::Failed);
                if let Some(command) = &fix.command {
                    line.code = Some(command.clone());
                    line.buttons.push(Button::new(Act::Copy(command.clone()), "Copy"));
                }
                line.buttons.push(Button::new(Act::Recheck, "Check again"));
                v.problem = Some(line);
            }
            let login = p.login.as_deref().unwrap_or("your login");
            if p.unavailable.is_none() {
                v.intro = Some(format!("HIRD will reach these machines over Tailscale (signed in as {login}) instead of SSH. Nothing changes until you press Move."));
            }
            for m in &p.machines {
                let mut heading = m.name.clone();
                if let Some(os) = &m.os {
                    heading.push_str(" · ");
                    heading.push_str(os_word(os));
                }
                if let Some(host) = &m.host {
                    heading.push_str(" · ");
                    heading.push_str(host);
                }
                let chosen_side = wizard.sides.get(&m.key).or(m.side.as_ref());
                let sides = m
                    .sides
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let label = match s {
                            HubTailnetNodeSide::Windows if i == 0 => "Windows (recommended)".to_owned(),
                            HubTailnetNodeSide::Windows => "Windows".to_owned(),
                            HubTailnetNodeSide::Distro { distro } => format!("{distro}'s own Tailscale"),
                        };
                        (label, s.clone(), chosen_side == Some(s))
                    })
                    .collect();
                let rows = m.rows.iter().map(|r| choose_row(wizard, m, r)).collect();
                v.groups.push(GroupView { key: m.key.clone(), heading, sides, rows });
            }
            let rows: Vec<_> = p.machines.iter().flat_map(|m| &m.rows).collect();
            let offline = rows.iter().filter(|r| r.state == HubTailnetPlanState::Offline).count();
            let checked = rows.len() - offline;
            let mut summary = format!("Checked {checked} of {}", rows.len());
            if offline > 0 {
                summary.push_str(&format!(" · {offline} offline"));
            }
            if plan.asking {
                summary.push_str(" · checking again…");
            }
            v.summary = Some(summary);
            if rows.len() > 5 {
                v.tools.push(Button::new(Act::SelectAllReady, "Select all ready"));
                v.tools.push(Button::new(Act::Clear, "Clear"));
            }
            if let Some(id) = &wizard.asking_anyway
                && let Some((_, row)) = plan.row(id)
            {
                v.question = Some((
                    anyway_question(row),
                    vec![Button::new(Act::MoveAnyway(id.clone()), "Move anyway").primary(), Button::new(Act::KeepOnSsh(id.clone()), "Keep on SSH")],
                ));
            }
        }
    }
    if plan.asking {
        v.busy = true;
    }
    v.buttons.push(Button::new(Act::Cancel, "Cancel"));
    let n = loaded.map_or(0, |p| wizard.chosen(p).len());
    let next = Button::new(Act::Next, format!("Next: {}", n_targets(n))).primary();
    v.buttons.push(if run.is_some_and(|r| !over(r)) {
        next.off("A move to Tailscale is under way. Open it from Settings · Targets.")
    } else if loaded.is_none() || plan.asking {
        next.off("Wait for the check to finish.")
    } else if n == 0 {
        next.off("Tick at least one target.")
    } else {
        next
    });
    v
}

fn choose_row(wizard: &Wizard, machine: &HubTailnetPlanMachine, row: &HubTailnetPlanRow) -> RowView {
    let (state, tone) = plan_state(&row.state, row);
    let tick = match row.state {
        HubTailnetPlanState::Ready | HubTailnetPlanState::Through => Some(Tick::Box(wizard.ticked(machine, row))),
        HubTailnetPlanState::NeedsFix if anyway_allowed(row) => Some(Tick::Box(wizard.ticked(machine, row))),
        HubTailnetPlanState::ChooseOne => Some(Tick::Radio(wizard.ticked(machine, row))),
        _ => Some(Tick::Locked),
    };
    let mut lines: Vec<Line> = row.fixes.iter().map(|f| fix_line(f, row)).collect();
    // One "Check again" per row is enough.
    let mut seen = false;
    for line in &mut lines {
        line.buttons.retain(|b| b.act != Act::Recheck || !std::mem::replace(&mut seen, true));
    }
    if row.state == HubTailnetPlanState::Through && !wizard.behind_ok(machine) {
        lines.push(Line::text(format!("It moves only with {}.", row.through.as_deref().unwrap_or(&machine.name)), Tone::Muted));
    }
    if row.state == HubTailnetPlanState::NeedsFix && wizard.anyway.contains(&row.id) {
        lines.push(Line::text("Moves anyway: you chose to move it before the fix.", Tone::Warning));
    }
    lines.extend(row.warnings.iter().map(|w| Line::text(w, Tone::Muted)));
    RowView { target: row.id.clone(), label: row_label(row), state, tone, tick, lines }
}

fn review_view(wizard: &Wizard, plan: &Plan, facts: &Facts) -> WizardView {
    let mut v = WizardView::new(2);
    v.intro = Some(REVIEW_INTRO.into());
    let chosen = plan.ok().map(|p| wizard.chosen(p)).unwrap_or_default();
    for id in &chosen {
        let Some((_, row)) = plan.row(id) else { continue };
        let (state, tone) = match row.running_turns {
            0 => ("idle".to_owned(), Tone::Muted),
            1 => ("1 turn running: it keeps running and shows again when it reconnects, a few seconds later.".to_owned(), Tone::Normal),
            n => (format!("{n} turns running: they keep running and show again when it reconnects, a few seconds later."), Tone::Normal),
        };
        let mut lines = Vec::new();
        if wizard.anyway.contains(id) {
            lines.extend(row.fixes.iter().map(|f| Line::text(&f.text, Tone::Warning)));
        }
        v.rows.push(RowView { target: id.clone(), label: row_label(row), state, tone, tick: None, lines });
    }
    let keyed: Vec<String> = chosen.iter().filter(|id| facts.hird_key.contains(*id)).filter_map(|id| plan.row(id).map(|(_, r)| r.name.clone())).collect();
    if !keyed.is_empty() {
        v.options.push((Act::RemoveKey(!wizard.remove_key), KEY_OPTION.into(), wizard.remove_key));
        let verb = if keyed.len() == 1 { "has" } else { "have" };
        v.option_note = Some(format!(
            "{} {verb} a key HIRD installed. Your own keys are never touched. You can still go back to SSH by signing in once.",
            list(&keyed)
        ));
    }
    v.options.push((Act::WaitIdle(!wizard.wait_idle), WAIT_OPTION.into(), wizard.wait_idle));
    match &wizard.start {
        Some(Start::Sending(_)) => v.busy = true,
        Some(Start::Failed { message, uncertain }) => v.problem = Some(start_problem(message, *uncertain)),
        None => {}
    }
    v.buttons.push(Button::new(Act::Back, "Back"));
    let label = format!("Move {}", n_targets(chosen.len()));
    let go = Button::new(Act::Move, label).primary();
    v.buttons.push(match &wizard.start {
        Some(Start::Sending(_)) => go.off("Starting the move…"),
        Some(Start::Failed { uncertain: true, .. }) => go.off("Whether the move started is not known. Close the wizard and check Settings · Targets."),
        _ if chosen.is_empty() => go.off("Nothing is chosen."),
        _ => go,
    });
    v
}

/// The run is over (finished, stopped or interrupted).
pub fn over(run: &HubTailnetMigration) -> bool {
    matches!(run.state, HubTailnetRunState::Finished | HubTailnetRunState::Interrupted)
}

/// "2 moved, 1 stayed on SSH." (each count that is not zero).
pub fn tally(run: &HubTailnetMigration) -> String {
    let count = |s: HubTailnetMoveState| run.targets.iter().filter(|t| t.state == s).count();
    let parts: Vec<String> = [
        (HubTailnetMoveState::Moved, "moved"),
        (HubTailnetMoveState::NotConnected, "not connected yet"),
        (HubTailnetMoveState::Stayed, "stayed on SSH"),
        (HubTailnetMoveState::NotKnown, "not known"),
        (HubTailnetMoveState::NotStarted, "not started"),
    ]
    .into_iter()
    .filter_map(|(s, word)| match count(s) {
        0 => None,
        n => Some(format!("{n} {word}")),
    })
    .collect();
    if parts.is_empty() { "Nothing was moved.".into() } else { format!("{}.", parts.join(", ")) }
}

/// How far the run is: (done, total).
pub fn progress(run: &HubTailnetMigration) -> (usize, usize) {
    let done = run
        .targets
        .iter()
        .filter(|t| !matches!(t.state, HubTailnetMoveState::NotStarted | HubTailnetMoveState::Waiting | HubTailnetMoveState::Moving))
        .count();
    (done, run.targets.len())
}

fn key_words(key: Option<&HubTailnetKey>) -> Option<String> {
    match key? {
        HubTailnetKey::None => None,
        HubTailnetKey::Revoked => Some("HIRD's key removed".into()),
        HubTailnetKey::Kept { .. } => Some("HIRD's key kept".into()),
        HubTailnetKey::RemoveByHand { .. } => Some("remove HIRD's key by hand".into()),
    }
}

/// One target of a run: its words, and (`actions`) the desktop's buttons.
/// What the read-only check says about a *Not known* row whose **Check** was pressed.
#[derive(Clone, Copy, Debug)]
pub enum Checked<'a> {
    /// The check is out.
    Asking,
    /// The check's row for the target.
    Row(&'a HubTailnetPlanRow),
    /// The check answered without this target (it is no longer an SSH target).
    Missing,
}

pub fn run_row(t: &HubTailnetMigrationTarget, wizard: Option<&Wizard>, facts: Option<&Facts>, checked: Option<Checked<'_>>) -> RowView {
    let mut lines = Vec::new();
    let (state, tone) = match t.state {
        HubTailnetMoveState::NotStarted => ("Not started".to_owned(), Tone::Muted),
        HubTailnetMoveState::Waiting => (if t.text.is_empty() { "Waiting for its turns to finish".to_owned() } else { t.text.clone() }, Tone::Working),
        HubTailnetMoveState::Moving => (if t.text.is_empty() { "Moving…".to_owned() } else { t.text.clone() }, Tone::Working),
        HubTailnetMoveState::Moved => {
            let mut s = "Moved · Ready over Tailscale".to_owned();
            if let Some(k) = key_words(t.key.as_ref()) {
                s.push_str(" · ");
                s.push_str(&k);
            }
            (s, Tone::Good)
        }
        HubTailnetMoveState::NotConnected => ("Not connected yet".to_owned(), Tone::Warning),
        HubTailnetMoveState::Stayed => ("Stayed on SSH".to_owned(), Tone::Normal),
        HubTailnetMoveState::NotKnown => ("Not known".to_owned(), Tone::Warning),
    };
    match t.state {
        HubTailnetMoveState::Stayed => {
            if !t.text.is_empty() {
                lines.push(Line::text(&t.text, Tone::Normal));
            }
            lines.push(Line::text("Nothing was changed.", Tone::Muted));
        }
        HubTailnetMoveState::NotStarted if !t.text.is_empty() => lines.push(Line::text(&t.text, Tone::Muted)),
        HubTailnetMoveState::NotConnected => {
            let mut line = Line::text(format!("{} does not answer over Tailscale yet.", t.name), Tone::Warning);
            if let (Some(w), Some(f)) = (wizard, facts)
                && !w.waiting.contains(&t.id)
                && f.previous_ssh.contains(&t.id)
            {
                line.buttons.push(Button::new(Act::BackToSsh(t.id.clone()), "Back to SSH"));
                line.buttons.push(Button::new(Act::Wait(t.id.clone()), "Wait"));
            }
            lines.push(line);
        }
        HubTailnetMoveState::NotKnown => {
            let text = if t.text.is_empty() {
                format!("The connection to {} dropped before it answered. {} may serve this hub over Tailscale now. Nothing was switched.", t.name, t.name)
            } else {
                t.text.clone()
            };
            let mut line = Line::text(text, Tone::Warning);
            if let Some(f) = facts {
                if f.on_tailnet.contains(&t.id) {
                    line.buttons.clear();
                    lines.push(line);
                    lines.push(Line::text(format!("{} is reached over Tailscale now.", t.name), Tone::Good));
                } else {
                    match (wizard.is_some(), checked) {
                        (true, None) => line.buttons.push(Button::new(Act::Check(t.id.clone()), "Check")),
                        (true, Some(Checked::Asking)) => line.buttons.push(Button::new(Act::Check(t.id.clone()), "Check").off("Checking…")),
                        _ => {}
                    }
                    lines.push(line);
                    if let Some(c) = checked {
                        lines.push(check_line(t, c));
                    }
                }
            } else {
                lines.push(line);
            }
        }
        _ => {}
    }
    if let Some(HubTailnetKey::Kept { reason }) = &t.key {
        lines.push(Line::text(format!("HIRD's key was kept: {reason}"), Tone::Muted));
    }
    if let Some(HubTailnetKey::RemoveByHand { line, reason }) = &t.key {
        let mut l = Line::text(format!("HIRD could not remove its key: {reason} Remove this line from ~/.ssh/authorized_keys on {}:", t.name), Tone::Warning);
        l.code = Some(line.clone());
        if wizard.is_some() {
            l.buttons.push(Button::new(Act::Copy(line.clone()), "Copy"));
        }
        lines.push(l);
    }
    if t.state == HubTailnetMoveState::Moved && !t.needs.is_empty() {
        for need in &t.needs {
            let mut l = Line::text(format!("Still to do on {}: {}", t.machine, need.message), Tone::Warning);
            if let Some(c) = &need.command {
                l.code = Some(c.clone());
                if wizard.is_some() {
                    l.buttons.push(Button::new(Act::Copy(c.clone()), "Copy"));
                }
            }
            lines.push(l);
        }
    }
    if matches!(t.state, HubTailnetMoveState::NotStarted | HubTailnetMoveState::Waiting) && t.running_turns > 0 {
        lines.push(Line::text(turns(t.running_turns), Tone::Muted));
    }
    RowView { target: t.id.clone(), label: t.name.clone(), state, tone, tick: None, lines }
}

/// The answer of **Check** on a *Not known* row (the design's *Uncertain outcomes*): whether the
/// machine serves this hub although the target was not switched, and **Move ‹name›**.
fn check_line(t: &HubTailnetMigrationTarget, c: Checked<'_>) -> Line {
    let name = &t.name;
    let movable = |r: &HubTailnetPlanRow| matches!(r.state, HubTailnetPlanState::Ready | HubTailnetPlanState::NeedsFix | HubTailnetPlanState::Through);
    match c {
        Checked::Asking => Line::text(format!("Checking {name}…"), Tone::Working),
        Checked::Missing => Line::text(format!("{name} is no longer an SSH target of this hub."), Tone::Muted),
        Checked::Row(r) => {
            let (state, _) = plan_state(&r.state, r);
            let mut line = if r.serves_hub {
                Line::text(format!("{name} serves this hub but was not switched. It still uses SSH."), Tone::Warning)
            } else if r.state == HubTailnetPlanState::Offline {
                Line::text(format!("{name} is offline, so it could not be checked. Connect it first."), Tone::Muted)
            } else {
                Line::text(format!("{name} does not serve this hub: nothing was enrolled. It still uses SSH. Checked now: {state}."), Tone::Normal)
            };
            if movable(r) {
                line.buttons.push(Button::new(Act::MoveOne(t.id.clone()), format!("Move {name}")));
            }
            line
        }
    }
}

fn turns(n: u32) -> String {
    if n == 1 { "1 turn running.".into() } else { format!("{n} turns running.") }
}

fn run_view(wizard: &Wizard, plan: &Plan, run: &HubTailnetMigration, call: Option<&RunCall>, facts: &Facts, desktop: bool) -> WizardView {
    let done = over(run);
    let mut v = WizardView::new(if done { 4 } else { 3 });
    let checked = |id: &TargetId| {
        if !wizard.checked.contains(id) {
            None
        } else if plan.asking || plan.result.is_none() {
            Some(Checked::Asking)
        } else {
            Some(plan.row(id).map_or(Checked::Missing, |(_, r)| Checked::Row(r)))
        }
    };
    v.rows = run.targets.iter().map(|t| run_row(t, desktop.then_some(wizard), desktop.then_some(facts), checked(&t.id))).collect();
    let waiting = call.is_some_and(|c| c.failed.is_none());
    if let Some(RunCall { failed: Some((message, uncertain)), kind }) = call {
        let what = match kind {
            RunCallKind::Continue => "continue",
            RunCallKind::Stop => "stop",
            RunCallKind::Close => "close the run",
        };
        let text = if *uncertain {
            format!("The connection to the hub was lost before it answered: whether it will {what} is not known. The list follows the hub once it is back.")
        } else {
            message.clone()
        };
        v.problem = Some(Line::text(text, Tone::Warning));
    }
    match run.state {
        HubTailnetRunState::Checking => v.summary = Some("Checking the targets again before the first machine…".into()),
        HubTailnetRunState::Running => {
            let (d, n) = progress(run);
            v.summary = Some(format!("Moving to Tailscale · {d} of {n}"));
        }
        HubTailnetRunState::Paused => {
            v.summary = Some(run.question.clone().unwrap_or_else(|| "The first machine did not move. Move the others anyway?".into()));
        }
        HubTailnetRunState::Stopping => v.summary = Some("Stopping after the machine under way…".into()),
        HubTailnetRunState::Finished => v.summary = Some(tally(run)),
        HubTailnetRunState::Interrupted => {
            v.summary = Some(format!("The move to Tailscale stopped when the hub restarted. {}", tally(run)));
            v.notes.push("Nothing continues by itself. Check finds out what happened without sending anything again.".into());
        }
    }
    if !done {
        v.notes.push(MOVE_NOTE.into());
    }
    match run.state {
        HubTailnetRunState::Paused => {
            let mut c = Button::new(Act::Continue, "Continue").primary();
            let mut s = Button::new(Act::StopHere, "Stop here");
            if waiting {
                c = c.off("Waiting for the hub.");
                s = s.off("Waiting for the hub.");
            }
            v.buttons.push(Button::new(Act::Hide, "Close"));
            v.buttons.push(s);
            v.buttons.push(c);
        }
        HubTailnetRunState::Checking | HubTailnetRunState::Running => {
            v.buttons.push(Button::new(Act::Hide, "Close"));
            let stop = Button::new(Act::StopAfterThis, "Stop after this one");
            v.buttons.push(if waiting { stop.off("Waiting for the hub.") } else { stop });
        }
        HubTailnetRunState::Stopping => {
            v.buttons.push(Button::new(Act::Hide, "Close"));
            v.buttons.push(Button::new(Act::StopAfterThis, "Stop after this one").off("Stopping after the machine under way."));
        }
        HubTailnetRunState::Finished | HubTailnetRunState::Interrupted => {
            if run.targets.iter().any(|t| t.state == HubTailnetMoveState::NotStarted) {
                v.buttons.push(Button::new(Act::MoveRest, "Move the rest"));
            }
            v.buttons.push(Button::new(Act::CheckAgain, "Check again"));
            let close = Button::new(Act::CloseRun, "Close").primary();
            v.buttons.push(if waiting { close.off("Waiting for the hub.") } else { close });
        }
    }
    v.busy = waiting;
    v
}

// ── The card at the top of Settings → Targets ────────────────────────────────────────────────

/// The card: its text and buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub text: String,
    /// The target under way and its step (a run in progress).
    pub detail: Option<String>,
    pub buttons: Vec<CardButton>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardAct {
    /// Open the wizard on the check.
    Start,
    /// Open the run (the wizard on the desktop, the read-only page on the phone).
    Open,
    /// **Not now**: hidden for this hub until a new SSH target is added.
    NotNow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardButton {
    pub act: CardAct,
    pub label: &'static str,
    pub primary: bool,
}

/// The card about a run (both platforms): under way, waiting for the user, over.
pub fn run_card(run: &HubTailnetMigration, phone: bool) -> Card {
    let open = CardButton { act: CardAct::Open, label: "Open", primary: true };
    let (d, n) = progress(run);
    let under_way = run.targets.iter().find(|t| matches!(t.state, HubTailnetMoveState::Moving | HubTailnetMoveState::Waiting));
    let detail = under_way.map(|t| if t.text.is_empty() { t.name.clone() } else { format!("{}: {}", t.name, t.text) });
    let text = match run.state {
        HubTailnetRunState::Checking | HubTailnetRunState::Running | HubTailnetRunState::Stopping => format!("Moving to Tailscale · {d} of {n}"),
        HubTailnetRunState::Paused if phone => "Moving to Tailscale is waiting for an answer on your computer.".to_owned(),
        HubTailnetRunState::Paused => run.question.clone().unwrap_or_else(|| "The move to Tailscale is waiting for you.".into()),
        HubTailnetRunState::Finished => format!("Move to Tailscale finished: {}", tally(run)),
        HubTailnetRunState::Interrupted => format!("The move to Tailscale stopped when the hub restarted. {}", tally(run)),
    };
    Card { text, detail, buttons: vec![open] }
}

/// The SSH targets the card was dismissed for (`ui_state`), and the SSH targets now.
pub fn card_dismissed(dismissed: &BTreeSet<String>, ssh: &[TargetId]) -> bool {
    !dismissed.is_empty() && ssh.iter().all(|id| dismissed.contains(id.as_str()))
}

/// The desktop's card: a run first, else the readiness the quiet check found.
/// `ssh`: the targets still reached over SSH. A plan from before a move still lists the moved
/// ones as *Ready*; they are not counted.
pub fn desktop_card(plan: &Plan, run: Option<&HubTailnetMigration>, dismissed: bool, ssh: &[TargetId]) -> Option<Card> {
    if let Some(run) = run {
        return Some(run_card(run, false));
    }
    let ready = plan.ok().map_or(0, |p| {
        p.machines.iter().flat_map(|m| &m.rows).filter(|r| r.state == HubTailnetPlanState::Ready && ssh.contains(&r.id)).count()
    });
    if dismissed || ready == 0 || plan.ok().is_some_and(|p| p.unavailable.is_some()) {
        return None;
    }
    let text = if ready == 1 {
        "1 SSH target can use Tailscale instead. HIRD then reaches it without SSH keys.".to_owned()
    } else {
        format!("{ready} SSH targets can use Tailscale instead. HIRD then reaches them without SSH keys.")
    };
    Some(Card {
        text,
        detail: None,
        buttons: vec![
            CardButton { act: CardAct::Start, label: BUTTON, primary: true },
            CardButton { act: CardAct::NotNow, label: "Not now", primary: false },
        ],
    })
}

/// The phone's read-only run page.
pub fn phone_view(run: &HubTailnetMigration) -> WizardView {
    let done = over(run);
    let mut v = WizardView::new(if done { 4 } else { 3 });
    v.intro = Some("Started on your computer".into());
    v.rows = run.targets.iter().map(|t| run_row(t, None, None, None)).collect();
    v.summary = Some(match run.state {
        HubTailnetRunState::Finished | HubTailnetRunState::Interrupted => run_card(run, true).text,
        _ => {
            let (d, n) = progress(run);
            format!("Moving to Tailscale · {d} of {n}")
        }
    });
    v.notes.push(if done { PHONE_CHANGE } else { PHONE_FOLLOW }.into());
    v
}

/// The phone's one notification when a run ends: (key, title, the counts).
pub fn end_notice(run: &HubTailnetMigration) -> Option<(String, String, String)> {
    if !over(run) {
        return None;
    }
    let title = match run.state {
        HubTailnetRunState::Interrupted => "Move to Tailscale stopped",
        _ => "Move to Tailscale finished",
    };
    Some((run.op_id.to_string(), title.into(), tally(run)))
}

#[cfg(test)]
pub(crate) mod tests;
