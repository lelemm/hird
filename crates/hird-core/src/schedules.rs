//! Schedules (P627, *Proposed*; docs/07-ui.md#schedules-tab): saved prompts that start
//! threads by themselves, in a tab of their own. The shared model the desktop sidebar and the
//! Android client draw: the **Threads | Schedules | Desktops** switch, the list, and a schedule's draft.
//!
//! A schedule opens as a new-thread draft ([`crate::state::NewThreadDraft`]) carrying a
//! [`ScheduleForm`]: the same sentence, prompt and control row, with a *when* in front and
//! **Save** as its primary button. Its runs are ordinary threads whose summary names the
//! schedule.

use std::collections::BTreeMap;

use hird_protocol::{
    ForgeEventKind, ForgeWhen, InstanceId, ModeId, OpId, Schedule, ScheduleDraft, ScheduleId, ScheduleRunMode, ScheduleRunOutcome, ScheduleWhen,
    TargetId, TargetPath, WeeklyWhen,
};

use crate::key::ThreadKey;
use crate::state::{AppState, NewThreadDraft};
use crate::time;

/// The switch's words.
pub const THREADS: &str = "Threads";
/// The switch's words.
pub const SCHEDULES: &str = "Schedules";
pub const DESKTOPS: &str = "Desktops";
/// What a schedule's sentence says after the *when* ("Every weekday at 08:00, create a thread
/// for ‹project› in the worktree ‹worktree›").
pub const LEAD: &str = "create a thread for";
/// The primary button of a schedule draft.
pub const SAVE: &str = "Save";
/// N37: a never-ask mode is confirmed on one thread each time and never remembered.
pub const NEVER_ASK: &str = "A mode that never asks cannot be saved in a schedule. Choose another mode.";
/// No mode chosen, and the harness does not say which mode it starts in.
pub const UNKNOWN_MODE: &str = "Choose a mode: this harness does not say which mode it starts in, and a schedule runs with nobody there to approve.";
/// Saving needs the hub's user time, which the schedule keeps so it can fire with the hub away.
pub const NO_ZONE: &str = "The hub's time zone is not known yet.";
/// A schedule draft with no project yet.
pub const CHOOSE_PROJECT: &str = "Choose a project for the schedule.";
/// An empty prompt.
pub const EMPTY_PROMPT: &str = "Write the prompt each run sends.";
/// No days.
pub const NO_DAYS: &str = "Choose at least one day.";
/// A schedule saves its prompt's text only.
pub const NO_ATTACHMENTS: &str = "A schedule saves only the prompt's text. Remove the attachments and code excerpts first.";
/// A saved schedule's draft was moved to a project on another machine.
pub const SAVED_ELSEWHERE: &str = "A schedule stays on the machine it was saved on.";
/// A proposal is saved on the machine of the thread that proposed it.
pub const PROPOSAL_ELSEWHERE: &str = "A proposed schedule is saved on the machine that proposed it.";
/// Plan Mode is on: a schedule's runs do not start in it.
pub const NO_PLAN: &str = "A schedule's runs do not start in Plan Mode. Turn Plan off first.";
/// The target's `hirdd` predates schedules.
pub const UNSUPPORTED: &str = "This machine's hirdd cannot keep schedules yet; update it.";
/// The empty list.
pub const EMPTY: &str = "No schedules yet. New starts one.";
/// The run-mode choices, in menu order.
pub const RUN_MODES: [(ScheduleRunMode, &str); 2] =
    [(ScheduleRunMode::NewThread, "A new thread each run"), (ScheduleRunMode::SameThread, "Continue the same thread")];

/// Which list the sidebar shows (P627).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SidebarTab {
    /// The thread list.
    #[default]
    Threads,
    /// The schedules.
    Schedules,
    Desktops,
}

impl SidebarTab {
    /// Its word in the switch.
    pub fn label(self) -> &'static str {
        match self {
            SidebarTab::Threads => THREADS,
            SidebarTab::Schedules => SCHEDULES,
            SidebarTab::Desktops => DESKTOPS,
        }
    }
}

/// A schedule on a target.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScheduleKey {
    /// Its target.
    pub target: TargetId,
    /// The schedule there.
    pub id: ScheduleId,
}

/// Where saving a schedule draft is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FormStatus {
    /// Being edited.
    #[default]
    Editing,
    /// `schedule/save` was sent.
    Saving,
    /// The target refused, in words.
    Failed(String),
}

/// The schedule part of a new-thread draft: the *when*, the run mode, and which schedule it
/// edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleForm {
    /// The schedule it edits; `None` for a new one.
    pub id: Option<ScheduleId>,
    /// The title; the prompt's first line when empty.
    pub title: String,
    /// ISO weekdays, 1 (Monday) through 7 (Sunday), ascending.
    pub days: Vec<u8>,
    /// Hour, 0–23, in the hub's user time.
    pub hour: u8,
    /// Minute, 0–59.
    pub minute: u8,
    /// New thread each run, or the same thread.
    pub run_mode: ScheduleRunMode,
    /// Saving.
    pub status: FormStatus,
    /// The operation id of the save in flight, kept until it is answered (no blind retries).
    pub op: Option<OpId>,
    /// **Edit…** on an agent's proposal: Save answers that request (the thread, the request)
    /// instead of sending `schedule/save`.
    pub proposal: Option<(ThreadKey, hird_protocol::RequestId)>,
    /// A forge event instead of days and an hour (P627), with the branch for checks.
    pub forge: Option<ForgeEventKind>,
    /// The branch whose checks are watched (`checksFailed`).
    pub branch: String,
    /// What was sent under `op`: an uncertain save is settled with exactly this before an
    /// edited draft is sent as a new operation.
    pub sent: Option<serde_json::Value>,
    /// The machine `sent` went to: an uncertain save is settled there, wherever the draft's
    /// project is now.
    pub sent_to: Option<hird_protocol::TargetId>,
    /// The machine a saved schedule is on (with `id`): it stays there, whatever project the
    /// draft is pointed at.
    pub owner: Option<TargetId>,
    /// The time zone a saved schedule's hour is in. Kept when it is edited, so a change of the
    /// hub's zone does not move its runs; `None` for a new one, which takes the hub's.
    pub zone: Option<String>,
}

impl Default for ScheduleForm {
    fn default() -> Self {
        Self { id: None, title: String::new(), days: vec![1, 2, 3, 4, 5], hour: 8, minute: 0,
            run_mode: ScheduleRunMode::NewThread, status: FormStatus::Editing, op: None, proposal: None,
            forge: None, branch: String::new(), sent: None, sent_to: None, owner: None, zone: None }
    }
}

impl ScheduleForm {
    /// The form of a saved schedule.
    pub fn of(schedule: &Schedule) -> Self {
        let mut form = Self { id: Some(schedule.id.clone()), title: schedule.draft.title.clone(),
            run_mode: schedule.draft.run_mode.clone(), ..Self::default() };
        match &schedule.draft.when {
            ScheduleWhen::Weekly(w) => {
                form.days = normal_days(&w.days);
                form.hour = w.hour.min(23);
                form.minute = w.minute.min(59);
                form.zone = Some(w.time_zone.clone()).filter(|z| !z.is_empty());
            }
            ScheduleWhen::Forge(f) => {
                form.forge = Some(f.event.clone());
                form.branch = f.branch.clone().unwrap_or_default();
            }
            ScheduleWhen::Unknown(_) => {}
        }
        form
    }

    /// Adds or removes one day (ISO 1–7).
    pub fn toggle_day(&mut self, day: u8) {
        if !(1..=7).contains(&day) {
            return;
        }
        if let Some(i) = self.days.iter().position(|d| *d == day) {
            self.days.remove(i);
        } else {
            self.days.push(day);
            self.days.sort_unstable();
        }
    }

    /// The hour as typed: "08:00".
    pub fn clock(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// Sets the hour from "8", "08:30", "8.30" or "0830"; false when it is not a time.
    pub fn set_clock(&mut self, text: &str) -> bool {
        match parse_clock(text) {
            Some((h, m)) => {
                self.hour = h;
                self.minute = m;
                true
            }
            None => false,
        }
    }
}

/// Parses a time of day: "8", "08:30", "8.30", "0830".
pub fn parse_clock(text: &str) -> Option<(u8, u8)> {
    let t = text.trim();
    let (h, m) = match t.split_once([':', '.', 'h']) {
        Some((h, m)) => (h, if m.is_empty() { "0" } else { m }),
        None if t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()) => (&t[..2], &t[2..]),
        None => (t, "0"),
    };
    let (h, m) = (h.trim().parse::<u8>().ok()?, m.trim().parse::<u8>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

fn normal_days(days: &[u8]) -> Vec<u8> {
    let mut d: Vec<u8> = days.iter().copied().filter(|d| (1..=7).contains(d)).collect();
    d.sort_unstable();
    d.dedup();
    d
}

const SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const LONG: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// The day choices of the sentence's day menu: the three sets, then each day (toggled).
pub const DAY_SETS: [(&str, &[u8]); 3] = [("Every day", &[1, 2, 3, 4, 5, 6, 7]), ("Weekdays", &[1, 2, 3, 4, 5]), ("Weekends", &[6, 7])];

/// A day's full name (ISO 1–7).
pub fn day_name(day: u8) -> &'static str {
    LONG.get(usize::from(day.clamp(1, 7) - 1)).copied().unwrap_or("Monday")
}

/// The day selector's value in the sentence, after "Every": "day", "weekday", "weekend day",
/// "Monday", "Mon, Wed, Fri".
pub fn days_selector(days: &[u8]) -> String {
    let d = normal_days(days);
    match d.as_slice() {
        [] => "…".to_owned(),
        [1, 2, 3, 4, 5, 6, 7] => "day".to_owned(),
        [1, 2, 3, 4, 5] => "weekday".to_owned(),
        [6, 7] => "weekend day".to_owned(),
        [one] => day_name(*one).to_owned(),
        many => many.iter().map(|d| SHORT[usize::from(d - 1)]).collect::<Vec<_>>().join(", "),
    }
}

/// The *when* in words, for the list's line 2 and the run divider: "Weekdays 08:00",
/// "Every day 08:00", "Mondays 08:00", "Mon, Wed 08:00".
pub fn when_words(when: &ScheduleWhen) -> String {
    match when {
        ScheduleWhen::Weekly(w) => {
            let d = normal_days(&w.days);
            let days = match d.as_slice() {
                [1, 2, 3, 4, 5, 6, 7] => "Every day".to_owned(),
                [1, 2, 3, 4, 5] => "Weekdays".to_owned(),
                [6, 7] => "Weekends".to_owned(),
                [one] => format!("{}s", day_name(*one)),
                many => many.iter().map(|d| SHORT[usize::from(d - 1)]).collect::<Vec<_>>().join(", "),
            };
            format!("{days} {:02}:{:02}", w.hour.min(23), w.minute.min(59))
        }
        ScheduleWhen::Forge(f) => forge_words(&f.event, f.branch.as_deref()),
        ScheduleWhen::Unknown(_) => "Unknown schedule".to_owned(),
    }
}

/// The forge events a schedule can run on, in menu order, with their words (P627).
pub const FORGE_EVENTS: [(ForgeEventKind, &str); 3] = [
    (ForgeEventKind::ChecksFailed, "When checks fail on"),
    (ForgeEventKind::ReviewRequested, "When a review is asked of you"),
    (ForgeEventKind::IssueAssigned, "When an issue is assigned to you"),
];

/// "When checks fail on main", "When a review is asked of you", …
pub fn forge_words(event: &ForgeEventKind, branch: Option<&str>) -> String {
    match event {
        ForgeEventKind::ChecksFailed => format!("When checks fail on {}", branch.filter(|b| !b.is_empty()).unwrap_or("…")),
        ForgeEventKind::ReviewRequested => FORGE_EVENTS[1].1.to_owned(),
        ForgeEventKind::IssueAssigned => FORGE_EVENTS[2].1.to_owned(),
        ForgeEventKind::Unknown(other) => format!("When {other}"),
    }
}

/// The *when* kind choices of a schedule draft: days and an hour, then the forge events when
/// the target's `hirdd` reads them. The id is `weekly` or the event's wire name.
pub fn when_kinds(state: &AppState, target: Option<&TargetId>) -> Vec<(String, &'static str)> {
    let mut kinds = vec![("weekly".to_owned(), "Every …")];
    if target.is_some_and(|t| forge_supported(state, t)) {
        kinds.extend(FORGE_EVENTS.iter().map(|(e, words)| (e.to_string(), *words)));
    }
    kinds
}

/// Sets the *when* kind from its id (`weekly` or a forge event).
pub fn set_kind(form: &mut ScheduleForm, id: &str) {
    form.forge = FORGE_EVENTS.iter().map(|(e, _)| e).find(|e| e.to_string() == id).cloned();
}

/// Whether the target's `hirdd` runs schedules on forge events.
pub fn forge_supported(state: &AppState, target: &TargetId) -> bool {
    supported(state, target) && state.target(target).is_some_and(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.schedule_forge_events))
}

/// A forge *when* needs a branch for checks.
pub const NO_BRANCH: &str = "Name the branch whose checks are watched.";
/// The target cannot read forge events.
pub const NO_FORGE: &str = "This machine's hirdd cannot run schedules on forge events yet; update it.";

/// Whether the target's `hirdd` keeps schedules.
pub fn supported(state: &AppState, target: &TargetId) -> bool {
    state.target(target).is_some_and(|t| t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.schedules))
}

/// Whether a mode skips approvals (N37): refused in a schedule.
pub fn never_asks(state: &AppState, target: &TargetId, instance: &InstanceId, mode: &ModeId) -> bool {
    state.target(target).and_then(|t| t.provider(instance))
        .and_then(|p| p.modes.iter().find(|m| &m.id == mode))
        .is_some_and(hird_protocol::ModeInfo::never_asks)
}

/// The instance a draft would use: the chosen one, else the target's first ready one.
pub fn instance_of(state: &AppState, draft: &NewThreadDraft) -> Option<InstanceId> {
    let target = state.target(draft.target.as_ref()?)?;
    draft.instance.clone().or_else(|| {
        target.providers.iter().find(|p| p.status == hird_protocol::ProviderStatus::Ready).map(|p| p.instance.clone())
    })
}

/// Why a schedule draft cannot be saved yet, in words; `None` when it can.
pub fn blocked(state: &AppState, draft: &NewThreadDraft) -> Option<&'static str> {
    let form = draft.schedule.as_ref()?;
    let Some(target) = draft.target.as_ref() else { return Some(CHOOSE_PROJECT) };
    if !supported(state, target) {
        return Some(UNSUPPORTED);
    }
    if draft.cwd.is_none() {
        return Some(CHOOSE_PROJECT);
    }
    match &form.forge {
        None if form.days.is_empty() => return Some(NO_DAYS),
        Some(_) if !forge_supported(state, target) => return Some(NO_FORGE),
        Some(ForgeEventKind::ChecksFailed) if form.branch.trim().is_empty() => return Some(NO_BRANCH),
        _ => {}
    }
    if let Some(instance) = instance_of(state, draft) {
        // The mode the draft shows: the one chosen, else its project's default tier's (P628).
        // None runs in the harness's default, which `hirdd` refuses too when it never asks —
        // and when the harness does not say which mode that is (it may never ask).
        let provider = state.target(target).and_then(|t| t.provider(&instance));
        let mode = crate::project_defaults::scheduled_mode(state, draft)
            .or_else(|| provider.and_then(|p| p.modes.iter().find(|m| m.is_default).map(|m| m.id.clone())));
        match mode {
            Some(mode) if never_asks(state, target, &instance, &mode) => return Some(NEVER_ASK),
            None if provider.is_some() => return Some(UNKNOWN_MODE),
            _ => {}
        }
    }
    if draft.draft.text.trim().is_empty() {
        return Some(EMPTY_PROMPT);
    }
    // Only the prompt's text is saved: attached files and code excerpts would be lost.
    if !draft.draft.attachments.is_empty() || !draft.draft.excerpts.is_empty() {
        return Some(NO_ATTACHMENTS);
    }
    // Plan Mode is not part of what a schedule saves: its runs would start outside it.
    if draft.plan_mode {
        return Some(NO_PLAN);
    }
    if form.forge.is_none() && form_zone(state, form).is_none() {
        return Some(NO_ZONE);
    }
    None
}

/// The time zone a schedule draft's hour is in: its saved one, else the hub's.
pub fn form_zone(state: &AppState, form: &ScheduleForm) -> Option<String> {
    form.zone.clone().or_else(|| state.hub.effective_time_zone.clone())
}

/// What `schedule/save` sends for a schedule draft, or why it cannot be saved.
pub fn wire_draft(state: &AppState, draft: &NewThreadDraft) -> Result<ScheduleDraft, &'static str> {
    if let Some(why) = blocked(state, draft) {
        return Err(why);
    }
    let form = draft.schedule.as_ref().ok_or(CHOOSE_PROJECT)?;
    let instance = instance_of(state, draft).ok_or(CHOOSE_PROJECT)?;
    let cwd: TargetPath = draft.cwd.clone().ok_or(CHOOSE_PROJECT)?;
    let zone = form_zone(state, form).unwrap_or_default();
    let project = draft.project.as_deref().and_then(|id| state.project(id)).map(|p| hird_protocol::ProjectId::new(p.wire_id.clone()));
    let prompt = draft.draft.text.trim().to_owned();
    let title = if form.title.trim().is_empty() { first_line(&prompt) } else { form.title.trim().to_owned() };
    Ok(ScheduleDraft {
        title,
        when: match &form.forge {
            None => ScheduleWhen::Weekly(WeeklyWhen { days: normal_days(&form.days), hour: form.hour, minute: form.minute, time_zone: zone }),
            Some(event) => ScheduleWhen::Forge(ForgeWhen {
                event: event.clone(),
                branch: (*event == ForgeEventKind::ChecksFailed).then(|| form.branch.trim().to_owned()),
            }),
        },
        instance,
        project,
        cwd,
        model: draft.model.clone(),
        effort: draft.effort.clone(),
        // As shown and as an ordinary start sends it: the project's default tier's mode when
        // none was chosen.
        mode: crate::project_defaults::scheduled_mode(state, draft),
        prompt,
        run_mode: form.run_mode.clone(),
    })
}

fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("Schedule").trim();
    line.chars().take(80).collect()
}

/// Fills a new-thread draft from a saved schedule (window-unique project id, prompt text).
pub fn fill_draft(state: &AppState, target: &TargetId, schedule: &Schedule, draft: &mut NewThreadDraft) {
    let s = &schedule.draft;
    draft.target = Some(target.clone());
    draft.project = s.project.as_ref().and_then(|wire| {
        state.projects.iter().find(|p| &p.target == target && p.wire_id == wire.as_str()).map(|p| p.id.clone())
    });
    draft.cwd = Some(s.cwd.clone());
    draft.instance = Some(s.instance.clone());
    draft.model = s.model.clone();
    draft.effort = s.effort.clone();
    draft.mode = s.mode.clone();
    draft.draft.text = s.prompt.clone();
    draft.schedule = Some(ScheduleForm { owner: Some(target.clone()), ..ScheduleForm::of(schedule) });
}

/// A new schedule's header title.
pub const NEW_SCHEDULE: &str = "New schedule";

/// The header title of a draft: a schedule draft's title ("New schedule" until it has one);
/// `None` for a thread draft, which reads "New thread".
pub fn draft_title(draft: &NewThreadDraft) -> Option<String> {
    let form = draft.schedule.as_ref()?;
    Some(if !form.title.trim().is_empty() {
        form.title.trim().to_owned()
    } else if form.id.is_some() && !draft.draft.text.trim().is_empty() {
        first_line(&draft.draft.text)
    } else {
        NEW_SCHEDULE.to_owned()
    })
}

/// The open schedule's key, if the draft edits a saved schedule.
pub fn key_of(draft: &NewThreadDraft) -> Option<ScheduleKey> {
    let form = draft.schedule.as_ref()?;
    Some(ScheduleKey { target: form.owner.clone().or_else(|| draft.target.clone())?, id: form.id.clone()? })
}

/// A saved schedule.
pub fn find<'a>(state: &'a AppState, key: &ScheduleKey) -> Option<&'a Schedule> {
    state.schedules.get(&key.target)?.iter().find(|s| s.id == key.id)
}

/// Puts a schedule into the state, replacing the stored one with the same id.
pub fn upsert(schedules: &mut BTreeMap<TargetId, Vec<Schedule>>, target: &TargetId, schedule: Schedule) {
    let list = schedules.entry(target.clone()).or_default();
    match list.iter_mut().find(|s| s.id == schedule.id) {
        Some(s) => *s = schedule,
        None => list.push(schedule),
    }
}

/// Removes a schedule from the state.
pub fn remove(schedules: &mut BTreeMap<TargetId, Vec<Schedule>>, target: &TargetId, id: &ScheduleId) {
    if let Some(list) = schedules.get_mut(target) {
        list.retain(|s| &s.id != id);
    }
}

/// The runs of a schedule: the threads on its target that name it, newest first.
pub fn runs(state: &AppState, key: &ScheduleKey) -> Vec<ThreadKey> {
    // The threads it started carry its id. The thread it continues, and the ones its recorded
    // runs name, count too: a schedule saved from a proposal continues the proposing thread,
    // which the user started and which is not marked as a run.
    let named: std::collections::HashSet<&hird_protocol::ThreadId> = find(state, key).map(|s| s.thread_id.iter()
        .chain(s.runs.iter().filter_map(|r| r.thread_id.as_ref())).collect()).unwrap_or_default();
    let mut rows: Vec<(&hird_protocol::Timestamp, &ThreadKey)> = state.threads.iter()
        .filter(|(k, r)| k.target == key.target && (r.summary.schedule.as_ref() == Some(&key.id) || named.contains(&k.thread)))
        .map(|(k, r)| (&r.summary.created_at, k))
        .collect();
    rows.sort_by(|a, b| b.0.cmp(a.0));
    rows.into_iter().map(|(_, k)| k.clone()).collect()
}

/// The schedule a thread is a run of, by name (P627): its title, or "Schedule" once the
/// schedule is gone or not known yet. `None` for a thread no schedule started.
pub fn run_of(state: &AppState, key: &ThreadKey) -> Option<String> {
    let id = state.summary(key)?.schedule.as_ref()?;
    let name = state.schedules.get(&key.target).and_then(|l| l.iter().find(|s| &s.id == id))
        .map(|s| if s.draft.title.is_empty() { first_line(&s.draft.prompt) } else { s.draft.title.clone() });
    Some(name.unwrap_or_else(|| "Schedule".to_owned()))
}

/// A row's mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleMark {
    /// Waiting for its next run.
    Clock,
    /// Paused.
    Paused,
    /// The last run failed.
    Failed,
}

/// One schedule in the list: line 1 is the mark, the title and the next run; line 2 the
/// harness logo, the branch and the *when* in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleRow {
    /// The schedule.
    pub key: ScheduleKey,
    /// Title.
    pub title: String,
    /// Mark.
    pub mark: ScheduleMark,
    /// Where a thread shows its age: "in 3h", "Paused".
    pub right: String,
    /// The provider kind, for the logo (display only — never branched on).
    pub kind: Option<String>,
    /// The branch of its folder; empty outside git or when not known.
    pub branch: String,
    /// "Weekdays 08:00".
    pub when: String,
    /// "Last run skipped", "Last run failed": what the last run did when it did not start.
    pub note: Option<String>,
    /// This schedule is open.
    pub selected: bool,
}

/// A group of the list: the project (and machine) like the thread list's headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleSection {
    /// Stable id.
    pub id: String,
    /// The project name, or the folder.
    pub left: String,
    /// The machine.
    pub machine: String,
    /// Rows, by title.
    pub rows: Vec<ScheduleRow>,
}

/// The right end of a row: "in 3h", "now", "Paused".
pub fn next_words(now: i64, schedule: &Schedule) -> String {
    if schedule.paused {
        return "Paused".to_owned();
    }
    match schedule.next_run_at.as_ref().and_then(time::secs) {
        Some(at) if at - now >= 60 => format!("in {}", time::short_age(at - now)),
        Some(_) => "now".to_owned(),
        None => String::new(),
    }
}

/// The list, grouped by machine and project, filtered by the search text.
pub fn sections(state: &AppState, filter: &str, now: i64, open: Option<&ScheduleKey>) -> Vec<ScheduleSection> {
    let needle = filter.trim().to_lowercase();
    let mut groups: BTreeMap<(String, String, String), ScheduleSection> = BTreeMap::new();
    for (target, list) in &state.schedules {
        let machine = state.target_name(target);
        for s in list {
            let when = when_words(&s.draft.when);
            if !needle.is_empty() && !s.draft.title.to_lowercase().contains(&needle) && !when.to_lowercase().contains(&needle)
                && !s.draft.prompt.to_lowercase().contains(&needle)
            {
                continue;
            }
            let project = s.draft.project.as_ref()
                .and_then(|wire| state.projects.iter().find(|p| &p.target == target && p.wire_id == wire.as_str()));
            let left = project.map_or_else(|| s.draft.cwd.as_str().to_owned(), |p| p.name.clone());
            let branch = project.and_then(|p| state.worktrees.get(&p.id))
                .and_then(|ws| ws.iter().find(|w| w.folder == s.draft.cwd || w.root == s.draft.cwd))
                .and_then(|w| w.branch.clone()).unwrap_or_default();
            let last = s.runs.first();
            let mark = if s.paused {
                ScheduleMark::Paused
            } else if last.is_some_and(|r| r.outcome == ScheduleRunOutcome::Failed) {
                ScheduleMark::Failed
            } else {
                ScheduleMark::Clock
            };
            let note = last.and_then(|r| match r.outcome {
                ScheduleRunOutcome::Skipped => Some("Last run skipped: the previous one was still running".to_owned()),
                ScheduleRunOutcome::Failed => Some(r.message.clone().map_or_else(|| "Last run failed".to_owned(), |m| format!("Last run failed: {m}"))),
                _ => None,
            });
            let key = ScheduleKey { target: target.clone(), id: s.id.clone() };
            let row = ScheduleRow {
                selected: open == Some(&key),
                key,
                title: if s.draft.title.is_empty() { first_line(&s.draft.prompt) } else { s.draft.title.clone() },
                mark,
                right: next_words(now, s),
                kind: state.target(target).and_then(|t| t.provider(&s.draft.instance)).map(|p| p.kind.to_string()),
                branch,
                when,
                note,
            };
            let gid = (machine.clone(), left.to_lowercase(), target.to_string());
            groups.entry(gid).or_insert_with(|| ScheduleSection {
                id: format!("schedules:{target}:{left}"), left: left.clone(), machine: machine.clone(), rows: vec![],
            }).rows.push(row);
        }
    }
    let mut out: Vec<ScheduleSection> = groups.into_values().collect();
    for s in &mut out {
        s.rows.sort_by(|a, b| crate::sidebar::natural_cmp(&a.title, &b.title));
    }
    out
}

/// A schedule row as every renderer paints it: drawn like a thread row. Line 2 is the harness
/// logo, the branch, and the *when* in words. A `Clock` row has no state mark of its own: the
/// renderer draws the scheduled-wake clock in the lead slot.
pub fn row_view(state: &AppState, row: &ScheduleRow) -> crate::row_view::RowView {
    use crate::attention::Mark;
    use crate::row_view::{LeadMark, MetaItem, MetaKind, RowView};
    let mark = match row.mark {
        ScheduleMark::Clock => Mark::Idle,
        ScheduleMark::Paused => Mark::Paused,
        ScheduleMark::Failed => Mark::Failed,
    };
    let name = find(state, &row.key).and_then(|s| state.target(&row.key.target).and_then(|t| t.provider(&s.draft.instance)))
        .map(|p| p.display_name.clone());
    let mut meta = vec![MetaItem { kind: MetaKind::Provider { kind: row.kind.clone(), name }, drop: None }];
    if !row.branch.is_empty() {
        meta.push(MetaItem { kind: MetaKind::Branch { name: row.branch.clone() }, drop: Some(0) });
    }
    meta.push(MetaItem { kind: MetaKind::Location { name: row.when.clone() }, drop: None });
    RowView {
        title: row.title.clone(),
        quiet: row.mark == ScheduleMark::Paused,
        unread: false,
        lead: LeadMark { word: mark.word(), mark, fast: false, ultrafast: false },
        locked: false,
        forked: false,
        bell: false,
        flow: None,
        state: None,
        trailing: row.right.clone(),
        doing: None,
        meta,
        meta_trailing: None,
        menu: false,
        is_self: false,
    }
}

// ── Proposals (`propose_schedule`) ──────────────────────────────────────────────────────────

/// The card's title.
pub const PROPOSED: &str = "Schedule proposed";
/// The card's buttons.
pub const SAVE_PROPOSAL: &str = "Save schedule";
/// Opens the proposal as a schedule draft.
pub const EDIT_PROPOSAL: &str = "Edit…";
/// Leaves nothing behind.
pub const DISMISS_PROPOSAL: &str = "Dismiss";
/// The answered card, saved as proposed.
pub const SAVED: &str = "Saved as a schedule";
/// The answered card, saved after editing.
pub const SAVED_EDITED: &str = "Saved as a schedule, edited";
/// The answered card, dismissed.
pub const DISMISSED: &str = "Dismissed";

/// What a proposal card shows: everything the schedule would do, the whole prompt included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalView {
    /// "Schedule proposed · Weekdays 08:00".
    pub title: String,
    /// The schedule's title.
    pub name: String,
    /// "Project hird · worktree feature-x" or the folder.
    pub place: String,
    /// "Mode Ask", or "The harness's default mode".
    pub mode: String,
    /// "A new thread each run" / "Continue this thread".
    pub runs: String,
    /// The whole prompt.
    pub prompt: String,
    /// The hub's zone the hour is in.
    pub zone: String,
}

/// The card of a `scheduleProposal` request in `key`'s thread.
pub fn proposal_view(state: &AppState, key: &ThreadKey, body: &hird_protocol::RequestBody) -> Option<ProposalView> {
    let hird_protocol::RequestBody::ScheduleProposal(p) = body else { return None };
    let d = &p.draft;
    let project = d.project.as_ref().and_then(|wire| state.projects.iter().find(|x| x.target == key.target && x.wire_id == wire.as_str()));
    let branch = project.and_then(|x| state.worktrees.get(&x.id))
        .and_then(|ws| ws.iter().find(|w| w.folder == d.cwd || w.root == d.cwd)).and_then(|w| w.branch.clone());
    let place = match (project, branch) {
        (Some(x), Some(b)) => format!("{} · worktree {b}", x.name),
        (Some(x), None) => format!("{} · {}", x.name, d.cwd),
        (None, _) => d.cwd.to_string(),
    };
    let mode = d.mode.as_ref().map_or_else(|| "The harness's default mode".to_owned(), |m| {
        let name = state.target(&key.target).and_then(|t| t.provider(&d.instance))
            .and_then(|p| p.modes.iter().find(|x| &x.id == m)).map_or_else(|| m.to_string(), |x| x.display_name.clone());
        format!("Mode {name}")
    });
    let zone = match &d.when { ScheduleWhen::Weekly(w) => w.time_zone.clone(), _ => String::new() };
    Some(ProposalView {
        title: format!("{PROPOSED} · {}", when_words(&d.when)),
        name: if d.title.trim().is_empty() { first_line(&d.prompt) } else { d.title.clone() },
        place,
        mode,
        runs: if d.run_mode == ScheduleRunMode::SameThread { "Continue this thread".to_owned() } else { RUN_MODES[0].1.to_owned() },
        prompt: d.prompt.clone(),
        zone,
    })
}

/// The answer **Save schedule** (as proposed, or with the user's `edited` draft) or
/// **Dismiss** sends.
pub fn proposal_response(save: bool, edited: Option<ScheduleDraft>) -> hird_protocol::RequestResponse {
    use hird_protocol::{ScheduleProposalAnswer, ScheduleProposalDecision};
    hird_protocol::RequestResponse::ScheduleProposal(ScheduleProposalAnswer {
        decision: if save { ScheduleProposalDecision::Save } else { ScheduleProposalDecision::Dismiss },
        draft: if save { edited } else { None },
        schedule_id: None,
    })
}

/// "Saved as a schedule", "Saved as a schedule, edited", "Dismissed".
pub fn proposal_summary(answer: &hird_protocol::RequestResponse) -> Option<&'static str> {
    let hird_protocol::RequestResponse::ScheduleProposal(a) = answer else { return None };
    Some(match (&a.decision, a.draft.is_some()) {
        (hird_protocol::ScheduleProposalDecision::Save, false) => SAVED,
        (hird_protocol::ScheduleProposalDecision::Save, true) => SAVED_EDITED,
        _ => DISMISSED,
    })
}

/// A proposal as a schedule draft (**Edit…**): the same fields, with Save answering it.
pub fn fill_from_proposal(state: &AppState, key: &ThreadKey, request: &hird_protocol::RequestId, proposal: &ScheduleDraft, draft: &mut NewThreadDraft) {
    let schedule = Schedule { id: ScheduleId::new(""), draft: proposal.clone(), paused: false, next_run_at: None,
        thread_id: None, runs: vec![], created_at: hird_protocol::Timestamp::default(), proposal: None };
    fill_draft(state, &key.target, &schedule, draft);
    if let Some(f) = draft.schedule.as_mut() {
        f.id = None;
        f.owner = None;
        f.proposal = Some((key.clone(), request.clone()));
    }
}

/// The header of an open schedule: its actions, by what the schedule is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// **Run now** is offered (a saved schedule on a connected target).
    pub run_now: bool,
    /// "Pause" or "Resume".
    pub pause: Option<&'static str>,
    /// **Delete** is offered.
    pub delete: bool,
    /// The next run, in the hub's user time, in words: "Next run Mon 08:00".
    pub next: Option<String>,
}

/// What a schedule draft's header offers.
pub fn header(state: &AppState, draft: &NewThreadDraft, zone: time::Zone) -> Header {
    let saved = key_of(draft).and_then(|k| find(state, &k).map(|s| (k, s)));
    match saved {
        Some((k, s)) => {
            let live = supported(state, &k.target);
            Header {
                run_now: live,
                pause: live.then_some(if s.paused { "Resume" } else { "Pause" }),
                delete: live,
                next: (!s.paused).then(|| s.next_run_at.as_ref().and_then(time::secs))
                    .flatten().map(|at| format!("Next run {}", time::moment_in(at, zone))),
            }
        }
        None => Header { run_now: false, pause: None, delete: false, next: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_read_as_words() {
        let w = |days: &[u8]| when_words(&ScheduleWhen::Weekly(WeeklyWhen { days: days.to_vec(), hour: 8, minute: 0, time_zone: "UTC".into() }));
        assert_eq!(w(&[1, 2, 3, 4, 5]), "Weekdays 08:00");
        assert_eq!(w(&[7, 6]), "Weekends 08:00");
        assert_eq!(w(&[1, 2, 3, 4, 5, 6, 7]), "Every day 08:00");
        assert_eq!(w(&[3]), "Wednesdays 08:00");
        assert_eq!(w(&[1, 3, 3, 9]), "Mon, Wed 08:00");
        assert_eq!(days_selector(&[1, 2, 3, 4, 5]), "weekday");
        assert_eq!(days_selector(&[2]), "Tuesday");
    }

    #[test]
    fn a_time_is_read_as_typed() {
        assert_eq!(parse_clock("8"), Some((8, 0)));
        assert_eq!(parse_clock("08:30"), Some((8, 30)));
        assert_eq!(parse_clock("8.05"), Some((8, 5)));
        assert_eq!(parse_clock("0830"), Some((8, 30)));
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_clock("noon"), None);
        let mut f = ScheduleForm::default();
        f.toggle_day(6);
        f.toggle_day(1);
        assert_eq!(f.days, vec![2, 3, 4, 5, 6]);
    }
}
