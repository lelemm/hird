//! The client's side of schedules (P627): reading each target's schedules, saving a schedule
//! draft, **Run now**, **Pause** and **Delete**. Every call runs on the schedule's target; the
//! hub only relays them and `schedule/changed`.

use hird_protocol::methods::names as m;
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{ScheduleChangedParams, ScheduleListResult, ScheduleResult, TargetId};
use serde_json::{Value, json};

use super::{Call, Client};
use crate::schedules::{self, FormStatus, ScheduleForm, ScheduleKey};
use crate::state::Selection;

/// A schedule action of the header, for its result and error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleAction {
    /// **Run now**.
    RunNow,
    /// **Pause** or **Resume**.
    Pause,
    /// **Delete**.
    Delete,
}

impl ScheduleAction {
    fn words(self) -> &'static str {
        match self {
            ScheduleAction::RunNow => "run the schedule",
            ScheduleAction::Pause => "pause or resume the schedule",
            ScheduleAction::Delete => "delete the schedule",
        }
    }
}

impl Client {
    /// Reads a target's schedules when its `hirdd` keeps them.
    pub(super) fn load_schedules(&mut self, target: &TargetId) {
        if !schedules::supported(&self.state, target) {
            return;
        }
        if self.pending.values().any(|c| matches!(c, Call::ScheduleList(t) if t == target)) {
            return;
        }
        self.routed(target, m::SCHEDULE_LIST, json!({}), Call::ScheduleList(target.clone()));
    }

    /// Starts a schedule draft (**New** in the Schedules tab) and selects it.
    pub fn new_schedule(&mut self) -> u64 {
        let id = self.blank_thread();
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            d.schedule = Some(ScheduleForm::default());
        }
        id
    }

    /// Opens a saved schedule as its draft: the one already open for it, or a new one.
    pub fn open_schedule(&mut self, key: &ScheduleKey) -> Option<u64> {
        if let Some(d) = self.state.new_threads.iter().find(|d| schedules::key_of(d).as_ref() == Some(key)) {
            let id = d.id;
            self.state.selection = Selection::NewThread(id);
            return Some(id);
        }
        let schedule = schedules::find(&self.state, key)?.clone();
        let id = self.blank_thread();
        let state = &self.state;
        let mut draft = state.new_threads.iter().find(|d| d.id == id)?.clone();
        schedules::fill_draft(state, &key.target, &schedule, &mut draft);
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            *d = draft;
        }
        if let Some(p) = self.state.new_threads.iter().find(|d| d.id == id).and_then(|d| d.project.clone()) {
            self.want_worktrees(&p);
        }
        Some(id)
    }

    /// **Edit…** on a proposal card: the proposal as a schedule draft, selected. Its Save
    /// answers the proposal.
    pub fn edit_proposal(&mut self, key: &crate::key::ThreadKey, request: &hird_protocol::RequestId) -> Option<u64> {
        if let Some(d) = self.state.new_threads.iter().find(|d| d.schedule.as_ref().and_then(|f| f.proposal.as_ref()) == Some(&(key.clone(), request.clone()))) {
            let id = d.id;
            self.state.selection = Selection::NewThread(id);
            return Some(id);
        }
        let proposal = self.state.transcripts.get(key)?.items().iter().find_map(|item| match &item.body {
            hird_protocol::ItemBody::Request(r) if &r.request_id == request => match &r.body {
                hird_protocol::RequestBody::ScheduleProposal(p) => Some(p.draft.clone()),
                _ => None,
            },
            _ => None,
        })?;
        let id = self.blank_thread();
        let mut draft = self.state.new_threads.iter().find(|d| d.id == id)?.clone();
        schedules::fill_from_proposal(&self.state, key, request, &proposal, &mut draft);
        if let Some(d) = self.state.new_threads.iter_mut().find(|d| d.id == id) {
            *d = draft;
        }
        Some(id)
    }

    /// The schedule draft open in the centre, if any.
    pub fn open_schedule_key(&self) -> Option<ScheduleKey> {
        let Selection::NewThread(id) = self.state.selection else { return None };
        self.state.new_threads.iter().find(|d| d.id == id).and_then(schedules::key_of)
    }

    /// **Save**: `schedule/save` for a schedule draft. False when it cannot be saved (the
    /// draft says why) or a save is already in flight.
    pub fn save_schedule(&mut self, draft_id: u64) -> bool {
        let Some(d) = self.state.new_threads.iter().find(|d| d.id == draft_id) else { return false };
        let Some(form) = d.schedule.as_ref() else { return false };
        if form.status == FormStatus::Saving {
            return false;
        }
        let wire = match schedules::wire_draft(&self.state, d) {
            Ok(w) => w,
            Err(why) => {
                if let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft_id).and_then(|d| d.schedule.as_mut()) {
                    f.status = FormStatus::Failed(why.to_owned());
                }
                return false;
            }
        };
        let Some(target) = d.target.clone() else { return false };
        // A proposal opened with **Edit…**: Save answers it with the edited schedule; `hirdd`
        // saves it and tells the proposing agent.
        if let Some((key, request)) = form.proposal.clone() {
            // A proposal is answered on the machine that proposed it: a project chosen on
            // another machine would be saved there with this one's identifiers.
            if key.target != target {
                let machine = self.state.target_name(&key.target);
                self.schedule_save_failed(draft_id, format!("{} Choose a project on {machine}.", schedules::PROPOSAL_ELSEWHERE));
                return false;
            }
            // Saved unchanged, it is the proposal as proposed: no edit is sent.
            let proposed = self.state.transcripts.get(&key).and_then(|t| t.items().iter().find_map(|item| match &item.body {
                hird_protocol::ItemBody::Request(r) if r.request_id == request => match &r.body {
                    hird_protocol::RequestBody::ScheduleProposal(p) => Some(p.draft.clone()),
                    _ => None,
                },
                _ => None,
            }));
            let edited = (proposed.as_ref() != Some(&wire)).then_some(wire);
            let summary = if edited.is_some() { schedules::SAVED_EDITED } else { schedules::SAVED };
            let response = schedules::proposal_response(true, edited);
            if let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft_id).and_then(|d| d.schedule.as_mut()) {
                f.status = FormStatus::Saving;
            }
            self.respond(&key, &request, &response, summary.to_owned());
            return true;
        }
        // A saved schedule stays on its machine: a project chosen on another one would send this
        // machine's schedule id there. (An uncertain save is settled first, below, wherever it went.)
        if form.op.is_none() && form.id.is_some() && form.owner.as_ref().is_some_and(|owner| owner != &target) {
            let machine = self.state.target_name(form.owner.as_ref().unwrap());
            self.schedule_save_failed(draft_id, format!("{} It is saved on {machine}: choose a project there to change it.", schedules::SAVED_ELSEWHERE));
            return false;
        }
        let mut body = json!({ "draft": wire });
        if let Some(id) = form.id.clone() {
            body["id"] = json!(id);
        }
        // The same operation id until the target answers (invariant 10), and only ever with what
        // was first sent under it: a draft edited since an uncertain save first settles that save
        // (the target applies it once, or answers what it did), then goes as a new operation.
        // It is settled on the machine it went to, even when the draft's project is now on another.
        let (op, mut params, to, edited) = match (form.op.clone(), form.sent.clone()) {
            (Some(op), Some(sent)) => {
                let to = form.sent_to.clone().unwrap_or_else(|| target.clone());
                let edited = sent != body || to != target;
                (op, sent, to, edited)
            }
            _ => (self.op_id(), body, target.clone(), false),
        };
        if let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft_id).and_then(|d| d.schedule.as_mut()) {
            f.status = FormStatus::Saving;
            f.op = Some(op.clone());
            f.sent = Some(params.clone());
            f.sent_to = Some(to.clone());
        }
        params["opId"] = json!(op);
        self.routed(&to, m::SCHEDULE_SAVE, params, Call::ScheduleSave { draft: draft_id, target: to.clone(), edited });
        true
    }

    /// **Run now**.
    pub fn run_schedule_now(&mut self, key: &ScheduleKey) {
        let op = self.op_id();
        self.routed(&key.target, m::SCHEDULE_RUN_NOW, json!({ "opId": op, "id": key.id }),
            Call::ScheduleAction { key: key.clone(), action: ScheduleAction::RunNow });
    }

    /// **Pause** (`paused`) or **Resume**.
    pub fn pause_schedule(&mut self, key: &ScheduleKey, paused: bool) {
        let op = self.op_id();
        self.routed(&key.target, m::SCHEDULE_SET_PAUSED, json!({ "opId": op, "id": key.id, "paused": paused }),
            Call::ScheduleAction { key: key.clone(), action: ScheduleAction::Pause });
    }

    /// **Delete**. Its runs stay as ordinary threads.
    pub fn delete_schedule(&mut self, key: &ScheduleKey) {
        let op = self.op_id();
        self.routed(&key.target, m::SCHEDULE_DELETE, json!({ "opId": op, "id": key.id }),
            Call::ScheduleAction { key: key.clone(), action: ScheduleAction::Delete });
    }

    pub(super) fn schedule_result(&mut self, call: Call, result: Value) {
        match call {
            Call::ScheduleList(target) => {
                if let Ok(r) = serde_json::from_value::<ScheduleListResult>(result) {
                    self.state.schedules.insert(target, r.schedules);
                }
            }
            Call::ScheduleSave { draft, target, edited } => {
                let Ok(r) = serde_json::from_value::<ScheduleResult>(result) else {
                    self.schedule_save_failed(draft, "The machine's answer could not be read.".to_owned());
                    return;
                };
                let id = r.schedule.id.clone();
                // From now on its hour is in the zone it was saved with.
                let zone = match &r.schedule.draft.when {
                    hird_protocol::ScheduleWhen::Weekly(w) => Some(w.time_zone.clone()),
                    _ => None,
                };
                schedules::upsert(&mut self.state.schedules, &target, r.schedule);
                if let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft).and_then(|d| d.schedule.as_mut()) {
                    f.id = Some(id);
                    f.owner = Some(target.clone());
                    if zone.is_some() {
                        f.zone = zone;
                    }
                    f.status = FormStatus::Editing;
                    f.op = None;
                    f.sent = None;
                    f.sent_to = None;
                }
                // The earlier save is settled: now the draft as the user edited it — on the same
                // machine only. A schedule does not move to another one.
                let moved = self.state.new_threads.iter().find(|d| d.id == draft).and_then(|d| d.target.clone())
                    .is_some_and(|now| now != target);
                if edited && moved {
                    let machine = self.state.target_name(&target);
                    self.schedule_save_failed(draft, format!("{} It is saved on {machine}: choose a project there to change it.", schedules::SAVED_ELSEWHERE));
                } else if edited {
                    self.save_schedule(draft);
                }
            }
            Call::ScheduleAction { key, action } => {
                if action == ScheduleAction::Delete {
                    self.schedule_deleted(&key);
                } else if let Ok(r) = serde_json::from_value::<ScheduleResult>(result) {
                    schedules::upsert(&mut self.state.schedules, &key.target, r.schedule);
                }
            }
            _ => {}
        }
    }

    pub(super) fn schedule_error(&mut self, call: Call, error: &ErrorObject) {
        match call {
            Call::ScheduleList(_) => {}
            Call::ScheduleSave { draft, .. } => {
                let text = if error.code == ErrorCode::OutcomeUnknown {
                    // Not sent again by itself: the list shows whether it was saved.
                    format!("Could not confirm whether the schedule was saved: {}", error.message)
                } else {
                    error.message.clone()
                };
                if error.code != ErrorCode::OutcomeUnknown
                    && let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft).and_then(|d| d.schedule.as_mut())
                {
                    f.op = None;
                    f.sent = None;
                    f.sent_to = None;
                }
                self.schedule_save_failed(draft, text);
            }
            Call::ScheduleAction { action, .. } => {
                self.error(None, format!("Could not {}: {}", action.words(), error.message));
            }
            _ => {}
        }
    }

    /// `request/respond` for a proposal failed: its editor, waiting in Saving, can be corrected
    /// and saved again.
    pub(super) fn proposal_answer_failed(&mut self, key: &crate::key::ThreadKey, request: &hird_protocol::RequestId, error: &ErrorObject) {
        let text = if error.code == ErrorCode::OutcomeUnknown {
            format!("Could not confirm whether the schedule was saved: {}", error.message)
        } else {
            error.message.clone()
        };
        let waiting: Vec<u64> = self.state.new_threads.iter().filter(|d| d.schedule.as_ref().is_some_and(|f|
            f.status == FormStatus::Saving && f.proposal.as_ref() == Some(&(key.clone(), request.clone())))).map(|d| d.id).collect();
        for id in waiting {
            self.schedule_save_failed(id, text.clone());
        }
    }

    fn schedule_save_failed(&mut self, draft: u64, text: String) {
        if let Some(f) = self.state.new_threads.iter_mut().find(|d| d.id == draft).and_then(|d| d.schedule.as_mut()) {
            f.status = FormStatus::Failed(text);
        }
    }

    /// A schedule is gone: its open draft closes.
    fn schedule_deleted(&mut self, key: &ScheduleKey) {
        schedules::remove(&mut self.state.schedules, &key.target, &key.id);
        let open: Vec<u64> = self.state.new_threads.iter().filter(|d| schedules::key_of(d).as_ref() == Some(key)).map(|d| d.id).collect();
        for id in open {
            self.state.new_threads.retain(|d| d.id != id);
            if self.state.selection == Selection::NewThread(id) {
                self.state.selection = Selection::None;
            }
        }
    }

    /// `schedule/changed`.
    pub(super) fn on_schedule_changed(&mut self, target: &TargetId, params: Value) {
        let Ok(p) = serde_json::from_value::<ScheduleChangedParams>(params) else { return };
        if let Some(s) = p.schedule {
            // A proposal saved from its draft: the draft now edits the saved schedule.
            if let Some(origin) = &s.proposal {
                for d in &mut self.state.new_threads {
                    if let Some(f) = d.schedule.as_mut()
                        && f.proposal.as_ref().is_some_and(|(k, r)| &k.target == target && k.thread == origin.thread_id && r == &origin.request_id)
                    {
                        f.proposal = None;
                        f.id = Some(s.id.clone());
                        f.status = FormStatus::Editing;
                    }
                }
            }
            schedules::upsert(&mut self.state.schedules, target, s);
        }
        if let Some(id) = p.deleted {
            self.schedule_deleted(&ScheduleKey { target: target.clone(), id });
        }
    }
}
