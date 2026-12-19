//! `hub/tailnet/migrate` (docs/design/ssh-to-tailnet-wizard.md, Step 4 and 5): the move of
//! **Move to Tailscale**, and the run's record on disk.
//!
//! ```text
//! migrate   check every chosen target (tailnet/probe, read only) ─► group by machine (the
//!           plan's rules) ─► order: idle machines first; the node's own target before the
//!           distros (or Windows) behind it
//! machine   [waitIdle: wait for its turns to end] ─► probe again ─► per target, in order:
//!           host or distro with its own node: the switch of Use Tailscale (enrol, check, switch,
//!           verify, HIRD's key over Tailscale); a distro through its PC: the reroute (no
//!           enrolment) ─► next target
//! after     the first machine failed: pause and ask (continue / stop); later ones: go on
//! stop      finishes the machine under way, the rest stay Not started
//! ```
//!
//! Each target's steps carry an operation id derived from the run's. An answer that is lost
//! makes that target *Not known*; nothing is sent to it again, and the run goes on
//! (invariant 10). The run belongs to the hub: every client sees it
//! (`hub/tailnet/migration`), and it is written to `<data>/tailnet/migration.json` (user only,
//! no secret) before each step and after each answer. A run the hub's stop cut short is
//! *Interrupted* on the next start, its step under way *Not known*; nothing continues by itself.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use hird_protocol::attach::{
    self as attach, HubTailnetKey, HubTailnetMigrateParams, HubTailnetMigration, HubTailnetMigrationGetResult, HubTailnetMigrationOpParams,
    HubTailnetMigrationTarget, HubTailnetMoveState, HubTailnetNodeChoice, HubTailnetPlanKind, HubTailnetPlanMachine, HubTailnetPlanRow,
    HubTailnetPlanState, HubTailnetRunState, HubTailnetSwitchResult, SshTransport, TailnetTransport, TailnetWindows, TargetTransport, WslTransport,
};
use hird_protocol::methods::TailnetProbe;
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{Capability, OpId, TailnetHub, TailnetProbeParams, TailnetProbeResult, TargetId};
use serde_json::Value;

use super::tailnet_plan::{Check, Existing, PlanTarget, decide};
use super::tailnet_targets::{Ask, Event};
use super::{Core, CoreEvent, Pending, err, hub_err, parse, to_value};
use crate::protocol::codes;
use crate::settings::TargetDef;
use crate::tailnet::OwnNodes;

/// The run's record, under the data directory.
pub(crate) const FILE: &str = "tailnet/migration.json";

/// How long a check round waits for the targets' answers.
const ROUND_WAIT: Duration = Duration::from_secs(20);

/// The target definition's field for the kept SSH route (Back to SSH). An older build keeps it
/// as a field it does not know.
const PREVIOUS_SSH: &str = "previousSsh";

/// The SSH route a moved target had, kept for **Back to SSH**.
pub(crate) fn previous_ssh(def: &TargetDef) -> Option<SshTransport> {
    def.extra.get(PREVIOUS_SSH).and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Keeps (or forgets) the SSH route of a moved target.
pub(crate) fn set_previous_ssh(def: &mut TargetDef, ssh: Option<&SshTransport>) {
    match ssh {
        Some(s) => {
            def.extra.insert(PREVIOUS_SSH.into(), serde_json::to_value(s).expect("an SSH route serializes"));
        }
        None => {
            def.extra.remove(PREVIOUS_SSH);
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What a step the hub's stop cut short may have done.
fn not_known_text(name: &str, step: &str) -> String {
    match step {
        "enroll" | "check" => format!("The hub stopped before {name} answered. {name} may serve this hub over Tailscale now. Nothing was switched."),
        "key" | "revoke" => format!("{name} uses Tailscale now. The hub stopped while it removed HIRD's SSH key, so the key may still be there."),
        _ => format!("{name} may use Tailscale now, but the hub stopped before it checked that {name} answers there."),
    }
}

fn not_started(t: &mut HubTailnetMigrationTarget, text: &str) {
    t.state = HubTailnetMoveState::NotStarted;
    t.step = None;
    text.clone_into(&mut t.text);
}

/// A check round: the targets probed, and Tailscale's answer.
#[derive(Debug)]
struct Round {
    id: u64,
    targets: Vec<TargetId>,
    first: bool,
    waiting: HashSet<TargetId>,
    answers: HashMap<TargetId, Result<TailnetProbeResult, String>>,
    tailnet: Option<(Result<TailnetHub, String>, Result<OwnNodes, String>)>,
}

/// What a target's last check said.
#[derive(Debug, Clone)]
struct Judged {
    row: HubTailnetPlanRow,
    /// The machine's node, when it has one.
    node: Option<String>,
    probe: Option<TailnetProbeResult>,
}

/// The run under way, in memory.
#[derive(Debug, Default)]
struct Live {
    choices: Vec<HubTailnetNodeChoice>,
    anyway: HashSet<TargetId>,
    /// Per machine, its chosen targets in order.
    machines: Vec<Vec<TargetId>>,
    /// The machine under way, or the next one.
    machine: usize,
    under_way: bool,
    /// Waiting for the machine's turns to end (`waitIdle`).
    waiting: bool,
    queue: VecDeque<TargetId>,
    judged: HashMap<TargetId, Judged>,
    round: Option<Round>,
    /// The step under way: its operation id and target.
    step: Option<(OpId, TargetId)>,
    /// A machine was done already: later failures do not pause.
    tried: bool,
    stop: bool,
}

/// The hub's move: the run (kept until closed), and its record on disk.
#[derive(Debug, Default)]
pub(crate) struct Migrations {
    path: Option<PathBuf>,
    run: Option<HubTailnetMigration>,
    live: Option<Live>,
    rounds: u64,
}

impl Migrations {
    /// The run of the hub whose data directory is `data_dir`. A run that was under way when
    /// the hub stopped is interrupted: its step under way is *Not known*, the rest *Not started*.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(FILE);
        let run: Option<HubTailnetMigration> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let mut m = Self { path: Some(path), run, live: None, rounds: 0 };
        if let Some(r) = m.run.as_mut()
            && !matches!(r.state, HubTailnetRunState::Finished | HubTailnetRunState::Interrupted)
        {
            r.state = HubTailnetRunState::Interrupted;
            r.question = None;
            r.ended_at_ms = Some(now_ms());
            for t in &mut r.targets {
                match (&t.state, t.step.as_deref()) {
                    (HubTailnetMoveState::Moving, Some(step)) if !matches!(step, "probe" | "wait") => {
                        t.state = HubTailnetMoveState::NotKnown;
                        t.text = not_known_text(&t.name, step);
                    }
                    (HubTailnetMoveState::Moving | HubTailnetMoveState::Waiting | HubTailnetMoveState::NotStarted, _) => {
                        not_started(t, "Not started: the hub stopped before it. Nothing was changed.");
                    }
                    _ => {}
                }
            }
            m.save();
        }
        m
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Some(run) = &self.run else {
            let _ = std::fs::remove_file(path);
            return;
        };
        let Some(dir) = path.parent() else { return };
        if crate::paths::ensure_private_dir(dir).is_err() {
            return;
        }
        let mut text = serde_json::to_vec_pretty(run).expect("the run serializes");
        text.push(b'\n');
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() {
            let _ = crate::paths::make_private_file(&tmp);
            let _ = std::fs::rename(&tmp, path);
        }
    }

    fn target(&mut self, id: &TargetId) -> Option<&mut HubTailnetMigrationTarget> {
        self.run.as_mut().and_then(|r| r.targets.iter_mut().find(|t| t.id == *id))
    }
}

fn unavailable(message: impl Into<String>) -> ErrorObject {
    hub_err(codes::TAILNET_UNAVAILABLE, message)
}

/// Adds *Nothing was changed.* unless the sentence says so already.
fn nothing_changed(text: &str) -> String {
    let t = text.trim();
    if t.contains("Nothing was") {
        return t.to_owned();
    }
    let t = t.trim_end_matches('.');
    if t.is_empty() { "Nothing was changed.".into() } else { format!("{t}. Nothing was changed.") }
}

impl Core {
    /// Turns running on `target` now.
    pub(super) fn running_turns(&self, target: &TargetId) -> u32 {
        let n = self.thread_states.iter().filter(|((t, _), s)| t == target && **s == hird_protocol::ThreadState::Running).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// `hub/tailnet/migrate`, `…/continue`, `…/stop`, `hub/tailnet/migration/get`, `…/close`.
    pub(super) fn migration_request(&mut self, method: &str, params: Value) -> Result<Value, ErrorObject> {
        match method {
            attach::names::TAILNET_MIGRATE => parse::<HubTailnetMigrateParams>(params).and_then(|p| self.migrate_start(p)),
            attach::names::TAILNET_MIGRATE_CONTINUE => parse::<HubTailnetMigrationOpParams>(params).and_then(|p| self.migrate_continue(&p.op_id)),
            attach::names::TAILNET_MIGRATE_STOP => parse::<HubTailnetMigrationOpParams>(params).and_then(|p| self.migrate_stop(&p.op_id)),
            attach::names::TAILNET_MIGRATION_CLOSE => parse::<HubTailnetMigrationOpParams>(params).and_then(|p| self.migrate_close(&p.op_id)),
            _ => Ok(to_value(&HubTailnetMigrationGetResult { migration: self.tailnet_migration.run.clone() })),
        }
    }

    /// The run changed: written to disk, then told to every client.
    fn migration_changed(&mut self) {
        self.tailnet_migration.save();
        let now = HubTailnetMigrationGetResult { migration: self.tailnet_migration.run.clone() };
        self.notify_all(attach::names::TAILNET_MIGRATION, to_value(&now));
    }

    fn migrate_start(&mut self, p: HubTailnetMigrateParams) -> Result<Value, ErrorObject> {
        if !crate::transfer::op_id_ok(p.op_id.as_str()) || p.op_id.as_str().len() > 64 {
            return Err(err(ErrorCode::InvalidParams, "invalid operation id"));
        }
        if let Some(r) = &self.tailnet_migration.run
            && !matches!(r.state, HubTailnetRunState::Finished | HubTailnetRunState::Interrupted)
        {
            if r.op_id == p.op_id {
                // The same request again: the run under way, nothing started twice.
                return Ok(to_value(r));
            }
            return Err(unavailable("a move to Tailscale is under way already"));
        }
        let mut seen = HashSet::new();
        let ids: Vec<TargetId> = p.targets.iter().filter(|t| seen.insert((*t).clone())).cloned().collect();
        if ids.is_empty() {
            return Err(err(ErrorCode::InvalidParams, "no targets chosen"));
        }
        let mut targets = Vec::new();
        for id in &ids {
            let def = self.settings.targets.iter().find(|t| t.id == *id).ok_or_else(|| err(ErrorCode::TargetUnknown, format!("no target {id}")))?;
            if !matches!(def.transport, TargetTransport::Ssh(_)) {
                return Err(unavailable(format!("{} is not reached over SSH", def.name.as_str())));
            }
            targets.push(HubTailnetMigrationTarget {
                id: id.clone(),
                name: def.name.as_str().to_owned(),
                machine: def.name.as_str().to_owned(),
                state: HubTailnetMoveState::NotStarted,
                step: None,
                text: String::new(),
                reroute: false,
                key: None,
                needs: Vec::new(),
                running_turns: self.running_turns(id),
            });
        }
        let run = HubTailnetMigration {
            op_id: p.op_id.clone(),
            state: HubTailnetRunState::Checking,
            remove_key: p.remove_key,
            wait_idle: p.wait_idle,
            targets,
            question: None,
            started_at_ms: now_ms(),
            ended_at_ms: None,
        };
        self.tailnet_migration.run = Some(run);
        self.tailnet_migration.live = Some(Live { choices: p.choices, anyway: p.anyway.into_iter().collect(), ..Live::default() });
        self.migration_changed();
        self.migration_round(ids, true);
        Ok(to_value(self.tailnet_migration.run.as_ref().expect("the run just began")))
    }

    fn migrate_continue(&mut self, op: &OpId) -> Result<Value, ErrorObject> {
        match &mut self.tailnet_migration.run {
            Some(r) if r.op_id == *op && r.state == HubTailnetRunState::Paused => {
                r.state = HubTailnetRunState::Running;
                r.question = None;
            }
            _ => return Err(unavailable("this move is not waiting for an answer")),
        }
        self.migration_changed();
        self.migration_next_machine();
        Ok(serde_json::json!({}))
    }

    fn migrate_stop(&mut self, op: &OpId) -> Result<Value, ErrorObject> {
        let Some(r) = &self.tailnet_migration.run else { return Err(unavailable("no move is under way")) };
        if r.op_id != *op {
            return Err(unavailable("no such move"));
        }
        match r.state {
            HubTailnetRunState::Finished | HubTailnetRunState::Interrupted | HubTailnetRunState::Stopping => {}
            HubTailnetRunState::Paused => self.migration_finish(),
            HubTailnetRunState::Checking | HubTailnetRunState::Running => {
                let busy = self.tailnet_migration.live.as_ref().is_some_and(|l| l.under_way || l.round.is_some());
                if busy {
                    if let Some(l) = self.tailnet_migration.live.as_mut() {
                        l.stop = true;
                    }
                    if let Some(r) = self.tailnet_migration.run.as_mut() {
                        r.state = HubTailnetRunState::Stopping;
                    }
                    self.migration_changed();
                } else {
                    self.migration_finish();
                }
            }
        }
        Ok(serde_json::json!({}))
    }

    fn migrate_close(&mut self, op: &OpId) -> Result<Value, ErrorObject> {
        match &self.tailnet_migration.run {
            Some(r) if r.op_id == *op && matches!(r.state, HubTailnetRunState::Finished | HubTailnetRunState::Interrupted) => {}
            Some(r) if r.op_id == *op => return Err(unavailable("the move is still under way: stop it first")),
            _ => return Ok(serde_json::json!({})),
        }
        self.tailnet_migration.run = None;
        self.migration_changed();
        Ok(serde_json::json!({}))
    }

    /// The run is over: what did not start says so.
    fn migration_finish(&mut self) {
        self.tailnet_migration.live = None;
        let Some(r) = self.tailnet_migration.run.as_mut() else { return };
        r.state = HubTailnetRunState::Finished;
        r.question = None;
        r.ended_at_ms = Some(now_ms());
        for t in &mut r.targets {
            if matches!(t.state, HubTailnetMoveState::NotStarted | HubTailnetMoveState::Waiting | HubTailnetMoveState::Moving) && t.text.is_empty()
                || t.state == HubTailnetMoveState::Waiting
            {
                not_started(t, "Not started. It can be moved later. Nothing was changed.");
            }
        }
        self.migration_changed();
    }

    // ── check rounds ────────────────────────────────────────────────────────────────────

    /// Probes `targets` (read only, each over its live connection) and asks Tailscale for the
    /// hub's node and its login's machines.
    fn migration_round(&mut self, targets: Vec<TargetId>, first: bool) {
        self.tailnet_migration.rounds += 1;
        let id = self.tailnet_migration.rounds;
        let mut waiting = HashSet::new();
        for target in &targets {
            let can = self
                .targets
                .get(target)
                .and_then(|t| t.conn.as_ref())
                .filter(|c| c.ready)
                .and_then(|c| c.session.features())
                .is_some_and(|f| f.allows(&Capability::TailnetEnroll) && f.allows(&Capability::TailnetProbe));
            if can && self.send::<TailnetProbe>(target, &TailnetProbeParams::default(), Pending::Tailnet(Ask::MigrateProbe(id))) {
                self.flush(target);
                waiting.insert(target.clone());
            }
        }
        if let Some(l) = self.tailnet_migration.live.as_mut() {
            l.round = Some(Round { id, targets, first, waiting, answers: HashMap::new(), tailnet: None });
        }
        let (hub, own) = (self.cfg.tailnet.hub_node(), self.cfg.tailnet.own_nodes());
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let (hub, own) = (hub.await, own.await);
            let _ = tx.send(CoreEvent::Tailnet(Event::MigrateTailnet { round: id, hub, own }));
        });
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ROUND_WAIT).await;
            let _ = tx.send(CoreEvent::Tailnet(Event::MigrateTimeout { round: id }));
        });
    }

    fn migration_round_mut(&mut self, round: u64) -> Option<&mut Round> {
        self.tailnet_migration.live.as_mut().and_then(|l| l.round.as_mut()).filter(|r| r.id == round)
    }

    /// A target answered `tailnet/probe` of a round (or its connection dropped: a probe
    /// changes nothing, so that only says it could not be checked).
    pub(super) fn migration_probed(&mut self, target: &TargetId, round: u64, outcome: Result<Value, ErrorObject>) {
        let name = self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_default();
        let answer = match outcome.and_then(|wire| self.decode_typed::<TailnetProbe>(target, wire)) {
            Ok(r) => Ok(r),
            Err(e) if e.code == ErrorCode::OutcomeUnknown => Err(format!("The connection to {name} dropped while HIRD checked it.")),
            Err(e) => Err(format!("HIRD could not check {name}: {}", e.message)),
        };
        let Some(r) = self.migration_round_mut(round) else { return };
        if r.waiting.remove(target) {
            r.answers.insert(target.clone(), answer);
        }
        self.migration_round_try(round, false);
    }

    pub(super) fn migration_tailnet(&mut self, round: u64, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String>) {
        if let Some(r) = self.migration_round_mut(round) {
            r.tailnet = Some((hub, own));
        }
        self.migration_round_try(round, false);
    }

    /// Goes on once Tailscale and every target answered the round, or its wait is over.
    pub(super) fn migration_round_try(&mut self, round: u64, timed_out: bool) {
        let Some(r) = self.migration_round_mut(round) else { return };
        if !timed_out && (r.tailnet.is_none() || !r.waiting.is_empty()) {
            return;
        }
        let Some(mut r) = self.tailnet_migration.live.as_mut().and_then(|l| l.round.take()) else { return };
        for t in std::mem::take(&mut r.waiting) {
            let why = format!("{} did not answer the check in time.", self.migration_name(&t));
            r.answers.insert(t, Err(why));
        }
        let machines = match r.tailnet.take() {
            Some((Ok(hub), Ok(own))) => {
                let probes: HashMap<TargetId, TailnetProbeResult> = r.answers.iter().filter_map(|(t, a)| a.as_ref().ok().map(|p| (t.clone(), p.clone()))).collect();
                let targets = self.migration_plan_targets(&r.targets, &mut r.answers);
                let existing: Vec<Existing> = self
                    .settings
                    .targets
                    .iter()
                    .filter_map(|t| match &t.transport {
                        TargetTransport::Tailnet(n) => Some(Existing { name: t.name.as_str().to_owned(), node: n.node.clone(), behind: n.behind_node(), bridge: self.allows(&t.id, &Capability::TailnetWindowsBridge) }),
                        _ => None,
                    })
                    .collect();
                let choices = self.tailnet_migration.live.as_ref().map(|l| l.choices.clone()).unwrap_or_default();
                let machines = decide(&targets, &own, &hub, &existing, &choices);
                if let Some(l) = self.tailnet_migration.live.as_mut() {
                    for m in &machines {
                        for row in &m.rows {
                            l.judged.insert(row.id.clone(), Judged { row: row.clone(), node: m.node.clone(), probe: probes.get(&row.id).cloned() });
                        }
                    }
                }
                Some(machines)
            }
            _ => None,
        };
        let Some(machines) = machines else {
            // Tailscale on the hub's computer did not say who it is: nothing can move.
            for id in &r.targets {
                self.migration_set(id, HubTailnetMoveState::Stayed, None, "Tailscale is not running on the hub's computer, or not signed in. Nothing was changed.".into());
            }
            if r.first {
                return self.migration_finish();
            }
            return self.migration_machine_done();
        };
        if r.first {
            self.migration_order(&machines);
        } else {
            let queue: VecDeque<TargetId> = self.tailnet_migration.live.as_ref().and_then(|l| l.machines.get(l.machine)).cloned().unwrap_or_default().into();
            if let Some(l) = self.tailnet_migration.live.as_mut() {
                l.queue = queue;
            }
            self.migration_next_target();
        }
    }

    fn migration_name(&self, target: &TargetId) -> String {
        self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_else(|| target.as_str().to_owned())
    }

    /// The chosen SSH targets with what is known of them.
    fn migration_plan_targets(&self, ids: &[TargetId], answers: &mut HashMap<TargetId, Result<TailnetProbeResult, String>>) -> Vec<PlanTarget> {
        ids.iter()
            .filter_map(|id| {
                let def = self.settings.targets.iter().find(|t| t.id == *id)?;
                let TargetTransport::Ssh(s) = &def.transport else { return None };
                let conn = self.targets.get(id).and_then(|t| t.conn.as_ref()).filter(|c| c.ready);
                let check = match answers.remove(id) {
                    Some(Ok(p)) => Check::Probed(Box::new(p)),
                    Some(Err(why)) => Check::Failed(why),
                    None if conn.is_none() => Check::Offline,
                    None => {
                        let new = conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll) && f.allows(&Capability::TailnetProbe));
                        if new { Check::Failed(format!("HIRD could not ask {}.", def.name.as_str())) } else { Check::OldHird }
                    }
                };
                Some(PlanTarget { id: id.clone(), name: def.name.as_str().to_owned(), host: s.host.clone(), user: s.user.clone(), check, bridge: conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetWindowsBridge)) })
            })
            .collect()
    }

    /// After the first check: one machine at a time, idle machines first; within a machine the
    /// node's own target before the targets behind it.
    fn migration_order(&mut self, machines: &[HubTailnetPlanMachine]) {
        let behind = |k: &HubTailnetPlanKind| matches!(k, HubTailnetPlanKind::DistroThroughPc | HubTailnetPlanKind::WindowsThroughDistro);
        let mut order: Vec<(bool, String, Vec<TargetId>)> = machines
            .iter()
            .map(|m| {
                let mut rows: Vec<&HubTailnetPlanRow> = m.rows.iter().collect();
                rows.sort_by_key(|r| behind(&r.kind));
                let ids: Vec<TargetId> = rows.iter().map(|r| r.id.clone()).collect();
                let busy = ids.iter().any(|id| self.running_turns(id) > 0);
                (busy, m.name.clone(), ids)
            })
            .collect();
        order.sort_by_key(|(busy, _, _)| *busy);
        let turns: HashMap<TargetId, u32> = order.iter().flat_map(|(_, _, ids)| ids.iter().map(|id| (id.clone(), self.running_turns(id)))).collect();
        if let Some(r) = self.tailnet_migration.run.as_mut() {
            let mut targets = Vec::new();
            for (_, machine, ids) in &order {
                for id in ids {
                    if let Some(pos) = r.targets.iter().position(|t| t.id == *id) {
                        let mut t = r.targets.remove(pos);
                        machine.clone_into(&mut t.machine);
                        t.running_turns = turns.get(id).copied().unwrap_or(0);
                        targets.push(t);
                    }
                }
            }
            targets.append(&mut r.targets);
            r.targets = targets;
            r.state = HubTailnetRunState::Running;
        }
        if let Some(l) = self.tailnet_migration.live.as_mut() {
            l.machines = order.into_iter().map(|(_, _, ids)| ids).collect();
            l.machine = 0;
        }
        self.migration_changed();
        self.migration_next_machine();
    }

    fn migration_set(&mut self, id: &TargetId, state: HubTailnetMoveState, step: Option<&str>, text: String) {
        if let Some(t) = self.tailnet_migration.target(id) {
            t.state = state;
            t.step = step.map(str::to_owned);
            t.text = text;
        }
        self.migration_changed();
    }

    // ── machines and targets ────────────────────────────────────────────────────────────

    fn migration_next_machine(&mut self) {
        let Some(l) = self.tailnet_migration.live.as_ref() else { return };
        if l.stop || l.machine >= l.machines.len() {
            return self.migration_finish();
        }
        let ids = l.machines[l.machine].clone();
        let wait_idle = self.tailnet_migration.run.as_ref().is_some_and(|r| r.wait_idle);
        let turns: u32 = ids.iter().map(|id| self.running_turns(id)).sum();
        if wait_idle && turns > 0 {
            if let Some(l) = self.tailnet_migration.live.as_mut() {
                l.waiting = true;
            }
            let text = if turns == 1 { "Waiting for 1 turn to finish.".to_owned() } else { format!("Waiting for {turns} turns to finish.") };
            for id in &ids {
                let n = self.running_turns(id);
                if let Some(t) = self.tailnet_migration.target(id) {
                    t.state = HubTailnetMoveState::Waiting;
                    t.step = Some("wait".into());
                    t.text.clone_from(&text);
                    t.running_turns = n;
                }
            }
            return self.migration_changed();
        }
        if let Some(l) = self.tailnet_migration.live.as_mut() {
            l.waiting = false;
            l.under_way = true;
        }
        for id in &ids {
            let name = self.migration_name(id);
            if let Some(t) = self.tailnet_migration.target(id) {
                t.state = HubTailnetMoveState::Moving;
                t.step = Some("probe".into());
                t.text = format!("Checking {name} again…");
            }
        }
        self.migration_changed();
        self.migration_round(ids, false);
    }

    /// While a machine waits for its turns to end: goes on once it is idle.
    pub(super) fn migration_tick(&mut self) {
        let Some(l) = self.tailnet_migration.live.as_ref() else { return };
        if !l.waiting {
            return;
        }
        let ids = l.machines.get(l.machine).cloned().unwrap_or_default();
        let counts: Vec<(TargetId, u32)> = ids.iter().map(|id| (id.clone(), self.running_turns(id))).collect();
        let total: u32 = counts.iter().map(|(_, n)| n).sum();
        if total == 0 {
            return self.migration_next_machine();
        }
        let mut changed = false;
        let text = if total == 1 { "Waiting for 1 turn to finish.".to_owned() } else { format!("Waiting for {total} turns to finish.") };
        for (id, n) in counts {
            if let Some(t) = self.tailnet_migration.target(&id)
                && (t.running_turns != n || t.text != text)
            {
                t.running_turns = n;
                t.text.clone_from(&text);
                changed = true;
            }
        }
        if changed {
            self.migration_changed();
        }
    }

    /// The operation id of `target`'s step in the run `batch`.
    fn migration_op(batch: &OpId, target: &TargetId, index: usize) -> OpId {
        let derived = format!("{}-{}", batch.as_str(), target.as_str());
        if crate::transfer::op_id_ok(&derived) && derived.len() <= 100 { OpId::new(derived) } else { OpId::new(format!("{}-t{index}", batch.as_str())) }
    }

    /// The next target of the machine under way, or the machine is done.
    fn migration_next_target(&mut self) {
        let Some(id) = self.tailnet_migration.live.as_mut().and_then(|l| l.queue.pop_front()) else {
            return self.migration_machine_done();
        };
        let name = self.migration_name(&id);
        let judged = self.tailnet_migration.live.as_ref().and_then(|l| l.judged.get(&id)).cloned();
        let anyway = self.tailnet_migration.live.as_ref().is_some_and(|l| l.anyway.contains(&id));
        let Some(Judged { row, node, probe }) = judged else {
            self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("HIRD could not check {name} again. Nothing was changed."));
            return self.migration_next_target();
        };
        let Some(run) = self.tailnet_migration.run.as_ref() else { return };
        let (batch, keep_key) = (run.op_id.clone(), !run.remove_key);
        let index = run.targets.iter().position(|t| t.id == id).unwrap_or(0);
        let op = Self::migration_op(&batch, &id, index);
        let movable = matches!(row.state, HubTailnetPlanState::Ready | HubTailnetPlanState::ChooseOne) || (row.state == HubTailnetPlanState::NeedsFix && anyway);
        match (&row.kind, &row.state) {
            (HubTailnetPlanKind::DistroThroughPc, HubTailnetPlanState::Through) => {
                let pc = node.as_deref().and_then(|node| {
                    self.settings.targets.iter().find_map(|t| match &t.transport {
                        TargetTransport::Tailnet(n) if n.node == node && !n.behind_node() => Some((n.node.clone(), n.host.clone())),
                        _ => None,
                    })
                });
                let through = row.through.clone().unwrap_or_else(|| "its PC".into());
                let Some((pc_node, pc_host)) = pc else {
                    self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("{through} does not use Tailscale in this hub, so {name} stays on SSH. Nothing was changed."));
                    return self.migration_next_target();
                };
                let ssh_user = match self.settings.targets.iter().find(|t| t.id == id).map(|t| &t.transport) {
                    Some(TargetTransport::Ssh(s)) => s.user.clone(),
                    _ => None,
                };
                let Some(wsl) = probe.as_ref().and_then(|p| p.wsl.as_ref().map(|w| (w.distro.clone(), Some(p.user.clone()).filter(|u| !u.is_empty()).or(ssh_user.clone())))) else {
                    self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("HIRD could not tell which WSL distro {name} is. Nothing was changed."));
                    return self.migration_next_target();
                };
                if let Some(t) = self.tailnet_migration.target(&id) {
                    t.reroute = true;
                    t.state = HubTailnetMoveState::Moving;
                }
                if let Some(l) = self.tailnet_migration.live.as_mut() {
                    l.step = Some((op.clone(), id.clone()));
                }
                let transport = TailnetTransport { node: pc_node, host: pc_host, wsl: Some(WslTransport { distro: wsl.0, user: wsl.1 }), windows: None };
                if let Err(e) = self.tailnet_reroute_start(&op, &id, transport, keep_key) {
                    self.migration_step_failed(&id, &e.message);
                }
            }
            // Windows behind a distro's own node: the reroute, once the distro serves this hub
            // (it moved first, or before this run) and its HIRD can reach Windows through
            // interop. No enrolment: the distro node's entry and secret serve it.
            (HubTailnetPlanKind::WindowsThroughDistro, state) if *state == HubTailnetPlanState::Through || (*state == HubTailnetPlanState::NeedsFix && anyway) => {
                let through = row.through.clone().unwrap_or_else(|| "its distro".into());
                let distro = node.as_deref().and_then(|node| {
                    self.settings.targets.iter().find_map(|t| match &t.transport {
                        TargetTransport::Tailnet(n) if n.node == node && !n.behind_node() => Some((t.id.clone(), n.node.clone(), n.host.clone())),
                        _ => None,
                    })
                });
                let Some((distro_id, d_node, d_host)) = distro else {
                    self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("{through} does not use Tailscale in this hub, so {name} stays on SSH. Nothing was changed."));
                    return self.migration_next_target();
                };
                let connected = self.targets.get(&distro_id).and_then(|t| t.conn.as_ref()).is_some_and(|c| c.ready);
                if !connected {
                    self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("{through} is not connected, so {name} cannot be reached through it yet and stays on SSH. Nothing was changed."));
                    return self.migration_next_target();
                }
                if !self.allows(&distro_id, &Capability::TailnetWindowsBridge) {
                    self.migration_set(&id, HubTailnetMoveState::Stayed, None, format!("The HIRD in {through} cannot reach Windows yet (update it), so {name} stays on SSH. Nothing was changed."));
                    return self.migration_next_target();
                }
                if let Some(t) = self.tailnet_migration.target(&id) {
                    t.reroute = true;
                    t.state = HubTailnetMoveState::Moving;
                }
                if let Some(l) = self.tailnet_migration.live.as_mut() {
                    l.step = Some((op.clone(), id.clone()));
                }
                let transport = TailnetTransport { node: d_node, host: d_host, wsl: None, windows: Some(TailnetWindows {}) };
                if let Err(e) = self.tailnet_reroute_start(&op, &id, transport, keep_key) {
                    self.migration_step_failed(&id, &e.message);
                }
            }
            (_, HubTailnetPlanState::Offline) => {
                self.migration_set(&id, HubTailnetMoveState::NotStarted, None, "Offline · connect it first. Nothing was changed.".into());
                self.migration_next_target();
            }
            _ if movable => {
                if let Some(t) = self.tailnet_migration.target(&id) {
                    t.state = HubTailnetMoveState::Moving;
                }
                if let Some(l) = self.tailnet_migration.live.as_mut() {
                    l.step = Some((op.clone(), id.clone()));
                }
                if let Err(e) = self.tailnet_switch_start(None, &op, &id, keep_key) {
                    self.migration_step_failed(&id, &e.message);
                }
            }
            _ => {
                let why: Vec<&str> = row.fixes.iter().map(|f| f.text.as_str()).collect();
                let text = nothing_changed(&why.join(" "));
                self.migration_set(&id, HubTailnetMoveState::Stayed, None, text);
                self.migration_next_target();
            }
        }
    }

    /// A step could not even begin: the target stays on SSH.
    fn migration_step_failed(&mut self, id: &TargetId, why: &str) {
        if let Some(l) = self.tailnet_migration.live.as_mut() {
            l.step = None;
        }
        self.migration_set(id, HubTailnetMoveState::Stayed, None, nothing_changed(why));
        self.migration_next_target();
    }

    /// A step of the move began (`hub/tailnet/progress` of its operation).
    pub(super) fn migration_progress(&mut self, op: &OpId, step: &str, text: &str) {
        let Some((_, id)) = self.tailnet_migration.live.as_ref().and_then(|l| l.step.clone()).filter(|(o, _)| o == op) else { return };
        if let Some(t) = self.tailnet_migration.target(&id) {
            t.state = HubTailnetMoveState::Moving;
            t.step = Some(step.to_owned());
            text.clone_into(&mut t.text);
        }
        self.migration_changed();
    }

    /// The switch (or reroute) of a target answered.
    pub(super) fn migration_step_done(&mut self, op: &OpId, target: Option<&TargetId>, outcome: Result<Value, ErrorObject>) {
        let matches = self.tailnet_migration.live.as_ref().and_then(|l| l.step.as_ref()).is_some_and(|(o, _)| o == op);
        if !matches {
            return;
        }
        let Some((_, id)) = self.tailnet_migration.live.as_mut().and_then(|l| l.step.take()) else { return };
        let id = target.cloned().unwrap_or(id);
        let name = self.migration_name(&id);
        let (state, text, key, needs) = match outcome.and_then(|v| serde_json::from_value::<HubTailnetSwitchResult>(v).map_err(|e| err(ErrorCode::InternalError, e.to_string()))) {
            Ok(r) if !r.switched => {
                let why: Vec<&str> = r.needs.iter().map(|n| n.message.as_str()).collect();
                let why = if why.is_empty() { format!("{name} is not listening on Tailscale yet.") } else { why.join(" ") };
                (HubTailnetMoveState::Stayed, nothing_changed(&why), None, r.needs)
            }
            Ok(r) if r.connected == Some(false) => {
                (HubTailnetMoveState::NotConnected, format!("{name} does not answer over Tailscale yet. Back to SSH, or wait: HIRD keeps trying."), r.key, r.needs)
            }
            Ok(r) => {
                let key = match &r.key {
                    Some(HubTailnetKey::Revoked) => " · HIRD's key removed",
                    Some(HubTailnetKey::Kept { .. }) => " · HIRD's key kept",
                    Some(HubTailnetKey::RemoveByHand { .. }) => " · remove HIRD's key by hand",
                    _ => "",
                };
                (HubTailnetMoveState::Moved, format!("Moved · Ready over Tailscale{key}"), r.key, r.needs)
            }
            Err(e) if e.code == ErrorCode::OutcomeUnknown => (
                HubTailnetMoveState::NotKnown,
                format!("The connection to {name} dropped before it answered. {name} may serve this hub over Tailscale now. Nothing was switched."),
                None,
                Vec::new(),
            ),
            Err(e) => (HubTailnetMoveState::Stayed, nothing_changed(&e.message), None, Vec::new()),
        };
        if let Some(t) = self.tailnet_migration.target(&id) {
            t.state = state;
            t.text = text;
            t.key = key;
            t.needs = needs;
        }
        self.migration_changed();
        self.migration_next_target();
    }

    /// Every target of the machine is done: pause after a failure on the first machine.
    fn migration_machine_done(&mut self) {
        let Some(l) = self.tailnet_migration.live.as_mut() else { return };
        let ids = l.machines.get(l.machine).cloned().unwrap_or_default();
        l.machine += 1;
        l.under_way = false;
        let first = !l.tried;
        l.tried = true;
        let (stop, more) = (l.stop, l.machine < l.machines.len());
        if stop {
            return self.migration_finish();
        }
        let failed = self.tailnet_migration.run.as_ref().and_then(|r| {
            r.targets.iter().filter(|t| ids.contains(&t.id)).find(|t| {
                matches!(t.state, HubTailnetMoveState::Stayed | HubTailnetMoveState::NotKnown | HubTailnetMoveState::NotConnected)
            }).map(|t| format!("{} did not move: {}", t.name, t.text.trim_end_matches('.')))
        });
        if first && more && let Some(why) = failed {
            if let Some(r) = self.tailnet_migration.run.as_mut() {
                r.state = HubTailnetRunState::Paused;
                r.question = Some(format!("{why}. Move the others anyway?"));
            }
            return self.migration_changed();
        }
        self.migration_next_machine();
    }

    /// A target is ready: one the move left *Not connected yet* has moved after all.
    pub(super) fn migration_target_ready(&mut self, target: &TargetId) {
        let under_way = self.tailnet_migration.live.as_ref().and_then(|l| l.step.as_ref()).is_some_and(|(_, t)| t == target);
        if under_way {
            return;
        }
        let tailnet = self.targets.get(target).is_some_and(|t| matches!(t.def.transport, TargetTransport::Tailnet(_)));
        let Some(t) = self.tailnet_migration.target(target).filter(|t| t.state == HubTailnetMoveState::NotConnected) else { return };
        if !tailnet {
            return;
        }
        t.state = HubTailnetMoveState::Moved;
        t.text = "Moved · Ready over Tailscale · HIRD's key kept".into();
        self.migration_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(state: HubTailnetMoveState, step: Option<&str>) -> HubTailnetMigrationTarget {
        HubTailnetMigrationTarget {
            id: TargetId::new("t"),
            name: "box".into(),
            machine: "box".into(),
            state,
            step: step.map(str::to_owned),
            text: String::new(),
            reroute: false,
            key: None,
            needs: Vec::new(),
            running_turns: 0,
        }
    }

    #[test]
    fn a_run_the_hubs_stop_cut_short_is_interrupted_with_its_step_under_way_not_known() {
        let dir = tempfile::tempdir().unwrap();
        let run = HubTailnetMigration {
            op_id: OpId::new("mv"),
            state: HubTailnetRunState::Running,
            remove_key: true,
            wait_idle: false,
            targets: vec![
                target(HubTailnetMoveState::Moved, Some("key")),
                target(HubTailnetMoveState::Moving, Some("enroll")),
                target(HubTailnetMoveState::Moving, Some("probe")),
                target(HubTailnetMoveState::NotStarted, None),
            ],
            question: None,
            started_at_ms: 1,
            ended_at_ms: None,
        };
        let file = dir.path().join(FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_vec(&run).unwrap()).unwrap();
        let m = Migrations::load(dir.path());
        let r = m.run.as_ref().unwrap();
        assert_eq!(r.state, HubTailnetRunState::Interrupted);
        let states: Vec<_> = r.targets.iter().map(|t| t.state.clone()).collect();
        assert_eq!(states, vec![HubTailnetMoveState::Moved, HubTailnetMoveState::NotKnown, HubTailnetMoveState::NotStarted, HubTailnetMoveState::NotStarted]);
        assert!(r.targets[1].text.contains("may serve this hub over Tailscale now"), "{}", r.targets[1].text);
        // Written back at once, and the same on the next start.
        let again = Migrations::load(dir.path());
        assert_eq!(again.run, m.run);
    }

    #[test]
    fn the_kept_ssh_route_is_a_field_of_the_target_definition() {
        let mut def: TargetDef = serde_json::from_value(serde_json::json!({ "id": "t", "name": "box", "transport": { "kind": "local" }, "enabled": true })).unwrap();
        assert!(previous_ssh(&def).is_none());
        let ssh = SshTransport { host: "box.lan".into(), port: Some(2222), user: Some("dev".into()), via: None };
        set_previous_ssh(&mut def, Some(&ssh));
        let text = serde_json::to_value(&def).unwrap();
        assert_eq!(text["previousSsh"], serde_json::json!({ "host": "box.lan", "port": 2222, "user": "dev" }));
        let back: TargetDef = serde_json::from_value(text).unwrap();
        assert_eq!(previous_ssh(&back), Some(ssh));
        set_previous_ssh(&mut def, None);
        assert!(serde_json::to_value(&def).unwrap().get("previousSsh").is_none());
    }
}
