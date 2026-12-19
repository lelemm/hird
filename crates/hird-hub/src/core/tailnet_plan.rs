//! `hub/tailnet/plan` (docs/design/ssh-to-tailnet-wizard.md, Step 1): the read-only check of
//! **Move to Tailscale**.
//!
//! ```text
//! plan   every connected SSH target ─► tailnet/probe on its live connection (in parallel)
//!        the hub's own login and machines (tailscale status) ─┐
//!        answers, or the wait ends ───────────────────────────┴─► group by machine, decide
//!        the node of each machine, judge every row ─► reply
//! ```
//!
//! Nothing is written anywhere: the probe is read only on the target, and the hub changes no
//! setting, secret or record. Every probe goes over the target's existing connection
//! (invariant 1). A target that does not answer in time is shown as such; nothing is re-sent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use hird_protocol::attach::{
    HubTailnetNodeChoice, HubTailnetNodeSide, HubTailnetPlanAction, HubTailnetPlanFix, HubTailnetPlanKind, HubTailnetPlanMachine, HubTailnetPlanParams,
    HubTailnetPlanResult, HubTailnetPlanRow, HubTailnetPlanState, TargetTransport,
};
use hird_protocol::methods::TailnetProbe;
use hird_protocol::rpc::{ErrorCode, ErrorObject, RpcId};
use hird_protocol::{
    Capability, TailnetHub, TailnetProbeLinger, TailnetProbeParams, TailnetProbePortState, TailnetProbeResult, TailnetProbeServiceKind, TailnetProbeState,
    TargetId,
};

use super::tailnet_targets::{Ask, Event};
use super::{ClientKey, Core, CoreEvent, Pending, to_value};
use crate::tailnet::{OwnNode, OwnNodes, same_login};

/// How long the plan waits for the targets' answers.
const PLAN_WAIT: Duration = Duration::from_secs(20);

/// The Tailscale download page, for a machine without Tailscale.
const DOWNLOAD: &str = "https://tailscale.com/download";

// ── the decision (pure) ─────────────────────────────────────────────────────────────────────

/// What the hub learned about one SSH target.
#[derive(Clone, Debug)]
pub(crate) enum Check {
    /// Not connected: not probed.
    Offline,
    /// Its `hirdd` has no `tailnetEnroll` or no `tailnetProbe`.
    OldHird,
    /// The probe failed or did not answer: why, in words for the user.
    Failed(String),
    Probed(Box<TailnetProbeResult>),
}

/// One SSH target, as the plan sees it.
#[derive(Clone, Debug)]
pub(crate) struct PlanTarget {
    pub id: TargetId,
    pub name: String,
    /// The SSH host.
    pub host: String,
    /// The SSH user, when set.
    pub user: Option<String>,
    pub check: Check,
    /// Its `hirdd` has `tailnetWindowsBridge`: a WSL distro whose listener can reach Windows.
    pub bridge: bool,
}

/// A target this hub already reaches over Tailscale.
#[derive(Clone, Debug)]
pub(crate) struct Existing {
    pub name: String,
    pub node: String,
    /// Behind the node (a WSL distro, or Windows behind a distro), not the node's host user.
    pub behind: bool,
    /// Its `hirdd` has `tailnetWindowsBridge` (connected now and a WSL distro with the listener).
    pub bridge: bool,
}

fn fix(text: impl Into<String>) -> HubTailnetPlanFix {
    HubTailnetPlanFix { text: text.into(), command: None, link: None, action: None }
}

fn fix_cmd(text: impl Into<String>, command: impl Into<String>) -> HubTailnetPlanFix {
    HubTailnetPlanFix { command: Some(command.into()), ..fix(text) }
}

fn fix_act(text: impl Into<String>, action: HubTailnetPlanAction) -> HubTailnetPlanFix {
    HubTailnetPlanFix { action: Some(action), ..fix(text) }
}

/// How bad a state is, to keep the worst.
fn rank(s: &HubTailnetPlanState) -> u8 {
    match s {
        HubTailnetPlanState::Ready => 0,
        HubTailnetPlanState::Through => 1,
        HubTailnetPlanState::ChooseOne => 2,
        HubTailnetPlanState::NeedsFix => 3,
        HubTailnetPlanState::Offline => 4,
        HubTailnetPlanState::CannotMove => 5,
    }
}

/// A row being judged.
#[derive(Clone, Debug)]
struct Row {
    row: HubTailnetPlanRow,
}

impl Row {
    fn new(t: &PlanTarget, kind: HubTailnetPlanKind) -> Self {
        let user = t.user.clone().or_else(|| match &t.check {
            Check::Probed(p) if !p.user.is_empty() => Some(p.user.clone()),
            _ => None,
        });
        Self {
            row: HubTailnetPlanRow {
                id: t.id.clone(),
                name: t.name.clone(),
                kind,
                state: HubTailnetPlanState::Ready,
                fixes: Vec::new(),
                warnings: Vec::new(),
                through: None,
                user,
                running_turns: 0,
                serves_hub: false,
            },
        }
    }

    fn worsen(&mut self, state: HubTailnetPlanState, f: HubTailnetPlanFix) {
        if rank(&state) > rank(&self.row.state) {
            self.row.state = state;
        }
        self.row.fixes.push(f);
    }

    fn needs(&mut self, f: HubTailnetPlanFix) {
        self.worsen(HubTailnetPlanState::NeedsFix, f);
    }

    fn cannot(&mut self, f: HubTailnetPlanFix) {
        self.worsen(HubTailnetPlanState::CannotMove, f);
    }

}

/// `tailscale up` as the user types it on that system.
fn up_command(os: &str) -> &'static str {
    if os == "linux" { "sudo tailscale up" } else { "tailscale up" }
}

/// A shell word for a user name in a command shown to the user.
fn sh_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Whether the probe's Tailscale is a node of the hub's login that the hub sees: the node, or why
/// not as a fix on `row`.
fn own_node<'a>(row: &mut Row, name: &str, p: &TailnetProbeResult, own: &'a OwnNodes) -> Option<&'a OwnNode> {
    let t = &p.tailscale;
    match &t.state {
        TailnetProbeState::Missing => {
            let mut f = fix(format!("Install Tailscale on {name} and sign in as {}.", own.login));
            f.link = Some(DOWNLOAD.into());
            row.needs(f);
            None
        }
        TailnetProbeState::NeedsLogin => {
            row.needs(fix_cmd(format!("Tailscale is not signed in on {name}."), up_command(&p.os)));
            None
        }
        TailnetProbeState::Running => {
            let login = t.login.clone().unwrap_or_default();
            if t.tagged {
                row.cannot(fix(format!("{name} is a tagged Tailscale machine, which belongs to no user, so this hub cannot use it. Keep it on SSH.")));
                return None;
            }
            let node = t.node.as_deref().and_then(|n| own.get(n));
            match node {
                Some(n) if same_login(&login, &own.login) || login.is_empty() => {
                    if !n.online {
                        row.needs(fix_act(format!("The hub does not see {name} on the tailnet yet."), HubTailnetPlanAction::CheckAgain));
                    }
                    Some(n)
                }
                None if !login.is_empty() && same_login(&login, &own.login) => {
                    // Signed in to the hub's own login, but not in the hub's list yet.
                    row.needs(fix_act(format!("The hub does not see {name} on the tailnet yet."), HubTailnetPlanAction::CheckAgain));
                    None
                }
                _ => {
                    let other = if login.is_empty() { "another login".to_owned() } else { login };
                    row.cannot(fix(format!(
                        "{name} is signed in to Tailscale as {other}, the hub as {hub}. Sign it in as {hub}, or keep it on SSH.",
                        hub = own.login
                    )));
                    None
                }
            }
        }
        TailnetProbeState::Stopped | TailnetProbeState::Unknown(_) => {
            row.needs(fix_cmd(format!("Tailscale is not running on {name}."), up_command(&p.os)));
            None
        }
    }
}

/// The checks of a machine that serves the hub itself (kind 1, and kind 3 inside its distro):
/// its own Tailscale, a service that keeps the listener running, linger, port 47381, other hubs.
fn host_checks(row: &mut Row, name: &str, p: &TailnetProbeResult, own: &OwnNodes, hub: &TailnetHub) -> Option<String> {
    let node = own_node(row, name, p, own).map(|n| n.node.clone());
    match &p.service.kind {
        TailnetProbeServiceKind::NoManager => match &p.wsl {
            // A distro runs systemd once `wsl.conf` asks for it: a fix, not a dead end.
            Some(w) => row.needs(fix_act(
                format!(
                    "{name} has no systemd user manager. Turn systemd on in {distro}: add systemd=true under [boot] in /etc/wsl.conf, then restart WSL (wsl --shutdown).",
                    distro = if w.distro.is_empty() { "the distro" } else { w.distro.as_str() }
                ),
                HubTailnetPlanAction::CheckAgain,
            )),
            None => row.cannot(fix(format!("Cannot move: {name} has no systemd user manager."))),
        },
        TailnetProbeServiceKind::Systemd => match p.service.linger {
            Some(TailnetProbeLinger::On) => {}
            _ => row.needs(fix_cmd(
                format!("Without linger, HIRD's service on {name} stops when the SSH session ends, and the move would leave it unreachable."),
                format!("sudo loginctl enable-linger {}", sh_word(&p.user)),
            )),
        },
        TailnetProbeServiceKind::Launchd => row.row.warnings.push("Not checked on macOS yet.".into()),
        TailnetProbeServiceKind::Windows => row
            .row
            .warnings
            .push(format!("HIRD's service on {name} starts when you sign in to Windows. While nobody is signed in there, {name} is offline.")),
        TailnetProbeServiceKind::Unknown(_) => {}
    }
    match &p.port.state {
        TailnetProbePortState::Other => {
            let by = p.port.holder.as_deref().map(|h| format!(" ({h})")).unwrap_or_default();
            row.needs(fix_act(format!("Another program on {name} uses port 47381{by}."), HubTailnetPlanAction::CheckAgain));
        }
        TailnetProbePortState::Windows => row.needs(fix_act("Port 47381 is in use by Windows on this PC.", HubTailnetPlanAction::CheckAgain)),
        _ => {}
    }
    row.row.serves_hub = p.hubs.iter().any(|h| h.node == hub.node);
    for other in p.hubs.iter().filter(|h| h.node != hub.node) {
        row.row.warnings.push(format!("{name} also serves the hub on {}. Both will be able to reach it.", other.name));
    }
    node
}

/// The base row of a target that was not probed.
fn unprobed(t: &PlanTarget) -> Option<Row> {
    let mut row = Row::new(t, HubTailnetPlanKind::Unknown);
    match &t.check {
        Check::Offline => row.worsen(HubTailnetPlanState::Offline, fix_act("Offline · connect it first", HubTailnetPlanAction::Connect)),
        Check::OldHird => row.needs(fix_act(format!("Update HIRD on {} first.", t.name), HubTailnetPlanAction::UpdateDaemon)),
        Check::Failed(why) => row.needs(fix_act(why.clone(), HubTailnetPlanAction::CheckAgain)),
        Check::Probed(_) => return None,
    }
    Some(row)
}

/// Only one host user per node: rows of the same node that could move become *Choose one*,
/// or *Cannot move* when the node already has a host tailnet target.
fn one_user_per_machine(rows: &mut [&mut Row], machine: &str, node: Option<&str>, existing: &[Existing]) {
    if let Some(node) = node
        && let Some(e) = existing.iter().find(|e| e.node == node && !e.behind)
    {
        for r in rows.iter_mut() {
            let name = r.row.name.clone();
            r.cannot(fix(format!("{machine} already uses Tailscale as {}; {name} stays on SSH.", e.name)));
        }
        return;
    }
    let live: Vec<usize> = (0..rows.len()).filter(|&i| !matches!(rows[i].row.state, HubTailnetPlanState::CannotMove | HubTailnetPlanState::Offline)).collect();
    if live.len() < 2 {
        return;
    }
    let who = live
        .iter()
        .map(|&i| match &rows[i].row.user {
            Some(u) => format!("{} ({u})", rows[i].row.name),
            None => rows[i].row.name.clone(),
        })
        .collect::<Vec<_>>();
    let list = match who.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => who.join(""),
    };
    let text = format!("{machine} has {} SSH targets, {list}. Only one user per machine can use Tailscale.", live.len());
    for &i in &live {
        if rows[i].row.state == HubTailnetPlanState::Ready {
            rows[i].row.state = HubTailnetPlanState::ChooseOne;
        }
        rows[i].row.fixes.push(fix(text.clone()));
    }
}

/// Which machine a target is on: its key and its name.
fn machine_of(t: &PlanTarget, own: &OwnNodes) -> (String, String) {
    let by_host = |host: &str| -> Option<(String, String)> {
        own.named_by(host).map(|n| {
            if n.os == "windows" { (format!("pc:{}", n.name.to_lowercase()), n.name.clone()) } else { (format!("node:{}", n.node), n.name.clone()) }
        })
    };
    if let Check::Probed(p) = &t.check {
        if let Some(w) = &p.wsl {
            let pc = w.pc_name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| p.hostname.clone());
            return (format!("pc:{}", pc.to_lowercase()), pc);
        }
        if p.os == "windows" && !p.hostname.is_empty() {
            return (format!("pc:{}", p.hostname.to_lowercase()), p.hostname.clone());
        }
        if p.tailscale.state == TailnetProbeState::Running
            && let Some(node) = &p.tailscale.node
        {
            let name = own.get(node).map_or_else(|| p.hostname.clone(), |n| n.name.clone());
            return (format!("node:{node}"), if name.is_empty() { t.host.clone() } else { name });
        }
        if let Some(found) = by_host(&t.host) {
            return found;
        }
        let name = if p.hostname.is_empty() { t.host.clone() } else { p.hostname.clone() };
        return (format!("host:{}", t.host.to_lowercase()), name);
    }
    by_host(&t.host).unwrap_or_else(|| (format!("host:{}", t.host.to_lowercase()), t.host.clone()))
}

fn probed(t: &PlanTarget) -> Option<&TailnetProbeResult> {
    match &t.check {
        Check::Probed(p) => Some(p),
        _ => None,
    }
}

/// A side is a candidate node when it runs Tailscale signed in to the hub's login, untagged, and
/// the hub sees it online.
fn candidate<'a>(p: &TailnetProbeResult, own: &'a OwnNodes) -> Option<&'a OwnNode> {
    let t = &p.tailscale;
    if t.state != TailnetProbeState::Running || t.tagged {
        return None;
    }
    if let Some(l) = &t.login
        && !same_login(l, &own.login)
    {
        return None;
    }
    t.node.as_deref().and_then(|n| own.get(n)).filter(|n| n.online)
}

/// The rows of a machine without WSL distros among its targets: every target is a host user.
fn host_machine(targets: &[&PlanTarget], machine: &str, own: &OwnNodes, hub: &TailnetHub, existing: &[Existing]) -> (Vec<Row>, Option<String>) {
    let mut rows = Vec::new();
    let mut node = None;
    for t in targets {
        if let Some(r) = unprobed(t) {
            rows.push(r);
            continue;
        }
        let Some(p) = probed(t) else { continue };
        let mut row = Row::new(t, HubTailnetPlanKind::Host);
        if let Some(n) = host_checks(&mut row, &t.name, p, own, hub) {
            node.get_or_insert(n);
        }
        rows.push(row);
    }
    let mut hosts: Vec<&mut Row> = rows.iter_mut().filter(|r| r.row.kind == HubTailnetPlanKind::Host).collect();
    one_user_per_machine(&mut hosts, machine, node.as_deref(), existing);
    (rows, node)
}

/// The rows of a PC with WSL distros among its targets: one node per machine, Windows or a
/// distro's own Tailscale (design: "Tailscale on Windows and in the distro").
fn pc_machine(
    key: &str,
    targets: &[&PlanTarget],
    pc: &str,
    own: &OwnNodes,
    hub: &TailnetHub,
    existing: &[Existing],
    choices: &[HubTailnetNodeChoice],
) -> (Vec<Row>, Option<String>, Option<HubTailnetNodeSide>, Vec<HubTailnetNodeSide>) {
    let windows: Vec<&PlanTarget> = targets.iter().copied().filter(|t| probed(t).is_some_and(|p| p.wsl.is_none())).collect();
    let distros: Vec<&PlanTarget> = targets.iter().copied().filter(|t| probed(t).is_some_and(|p| p.wsl.is_some())).collect();
    let distro_name = |t: &PlanTarget| probed(t).and_then(|p| p.wsl.as_ref()).map(|w| w.distro.clone()).unwrap_or_default();
    // Windows' node: from a Windows target's probe, else the hub's own peer with the PC's name.
    let win_node: Option<&OwnNode> = windows.iter().find_map(|t| probed(t).and_then(|p| candidate(p, own))).or_else(|| {
        if windows.is_empty() { own.nodes.iter().find(|n| n.os == "windows" && n.online && n.name.eq_ignore_ascii_case(pc)) } else { None }
    });
    let distro_nodes: Vec<(String, &OwnNode)> = {
        let mut seen = HashSet::new();
        distros
            .iter()
            .filter_map(|t| probed(t).and_then(|p| candidate(p, own)).map(|n| (distro_name(t), n)))
            .filter(|(_, n)| win_node.is_none_or(|w| w.node != n.node))
            .filter(|(d, _)| seen.insert(d.clone()))
            .collect()
    };
    // A side of this PC that already serves this hub stays its one node (never two nodes per
    // machine), whether it is online now or not. An existing tailnet target is of this PC when
    // its node is a distro's own node a probe named, or the hub's own peer of the PC's name.
    let served: Option<(HubTailnetNodeSide, String)> = existing.iter().find_map(|e| {
        if let Some(t) = distros.iter().find(|t| probed(t).and_then(|p| p.tailscale.node.as_deref()) == Some(e.node.as_str())) {
            return Some((HubTailnetNodeSide::Distro { distro: distro_name(t) }, e.node.clone()));
        }
        let n = own.get(&e.node).filter(|n| n.name.eq_ignore_ascii_case(pc))?;
        match n.os.as_str() {
            "windows" => Some((HubTailnetNodeSide::Windows, e.node.clone())),
            "linux" => Some((HubTailnetNodeSide::Distro { distro: n.name.clone() }, e.node.clone())),
            _ => None,
        }
    });
    let win_node: Option<&OwnNode> = match &served {
        Some((HubTailnetNodeSide::Windows, node)) => own.get(node),
        Some(_) => None,
        None => win_node,
    };
    let distro_nodes: Vec<(String, &OwnNode)> = match &served {
        Some((HubTailnetNodeSide::Distro { distro }, node)) => own.get(node).map(|n| (distro.clone(), n)).into_iter().collect(),
        Some(_) => Vec::new(),
        None => distro_nodes,
    };
    let mut sides = Vec::new();
    if served.is_none() && win_node.is_some() && !distro_nodes.is_empty() {
        sides.push(HubTailnetNodeSide::Windows);
        sides.extend(distro_nodes.iter().map(|(d, _)| HubTailnetNodeSide::Distro { distro: d.clone() }));
    }
    let chosen = if served.is_some() { None } else { choices.iter().find(|c| c.machine == key).map(|c| c.side.clone()) };
    let side = match (&chosen, win_node, distro_nodes.first()) {
        (Some(HubTailnetNodeSide::Distro { distro }), _, _) if distro_nodes.iter().any(|(d, _)| d == distro) => Some(HubTailnetNodeSide::Distro { distro: distro.clone() }),
        (_, Some(_), _) => Some(HubTailnetNodeSide::Windows),
        (_, None, Some((d, _))) => Some(HubTailnetNodeSide::Distro { distro: d.clone() }),
        (_, None, None) => None,
    };
    let mut rows: Vec<Row> = targets.iter().filter_map(|t| unprobed(t)).collect();
    match &side {
        None => {
            // Neither side is signed in to the hub's login: nothing on this PC can move.
            let first = distros.first().map(|t| distro_name(t)).unwrap_or_else(|| "the distro".into());
            let mut text = format!("Sign in to Tailscale as {} on Windows (recommended) or in {first}.", own.login);
            let other = |t: &PlanTarget| {
                probed(t).filter(|p| p.tailscale.state == TailnetProbeState::Running).and_then(|p| p.tailscale.login.clone()).filter(|l| !same_login(l, &own.login))
            };
            if let Some(l) = windows.iter().find_map(|t| other(t)) {
                text.push_str(&format!(" Windows is signed in as {l}."));
            } else if windows.is_empty() {
                text.push_str(&format!(" Windows on {pc} is not on your tailnet."));
            }
            for t in &distros {
                if let Some(l) = other(t) {
                    text.push_str(&format!(" {} is signed in as {l}.", distro_name(t)));
                }
            }
            for t in &windows {
                let mut r = Row::new(t, HubTailnetPlanKind::Host);
                r.cannot(fix(text.clone()));
                rows.push(r);
            }
            for t in &distros {
                let mut r = Row::new(t, HubTailnetPlanKind::DistroThroughPc);
                r.cannot(fix(text.clone()));
                rows.push(r);
            }
            (rows, None, None, sides)
        }
        Some(HubTailnetNodeSide::Windows) => {
            let node = win_node.map(|n| n.node.clone());
            let mut win_rows: Vec<Row> = windows
                .iter()
                .map(|t| {
                    let mut r = Row::new(t, HubTailnetPlanKind::Host);
                    if let Some(p) = probed(t) {
                        host_checks(&mut r, &t.name, p, own, hub);
                    }
                    r
                })
                .collect();
            {
                let mut refs: Vec<&mut Row> = win_rows.iter_mut().collect();
                one_user_per_machine(&mut refs, pc, node.as_deref(), existing);
            }
            // The PC's Windows side already serves this hub, or moves in the same run.
            let served = node.as_deref().and_then(|n| existing.iter().find(|e| e.node == n && !e.behind));
            let best = win_rows.iter().min_by_key(|r| rank(&r.row.state)).map(|r| r.row.state.clone());
            for t in &distros {
                let mut r = Row::new(t, HubTailnetPlanKind::DistroThroughPc);
                r.row.through = Some(pc.to_owned());
                match (served, &best) {
                    (Some(_), _) | (None, Some(HubTailnetPlanState::Ready | HubTailnetPlanState::ChooseOne)) => r.row.state = HubTailnetPlanState::Through,
                    (None, Some(HubTailnetPlanState::CannotMove)) => r.cannot(fix(format!("{pc} cannot move, so this distro stays on SSH."))),
                    (None, Some(_)) => r.needs(fix(format!("{pc} needs a fix first; this distro moves after it."))),
                    (None, None) => r.needs(fix(format!("Add {pc} first (install HIRD on Windows, or Add machine…), then move this distro."))),
                }
                rows.push(r);
            }
            rows.extend(win_rows);
            (rows, node, side, sides)
        }
        Some(HubTailnetNodeSide::Distro { distro }) => {
            let node = distro_nodes.iter().find(|(d, _)| d == distro).map(|(_, n)| n.node.clone());
            let mut own_rows: Vec<Row> = Vec::new();
            for t in &distros {
                let p = probed(t).expect("distros are probed");
                if distro_name(t) == *distro {
                    let mut r = Row::new(t, HubTailnetPlanKind::DistroOwnNode);
                    host_checks(&mut r, &t.name, p, own, hub);
                    if p.wsl.as_ref().and_then(|w| w.tailscaled_at_boot) == Some(false) {
                        r.needs(fix_cmd(format!("Tailscale in {distro} does not start with the distro, so {} would stay offline after a restart.", t.name), "sudo systemctl enable tailscaled"));
                    }
                    own_rows.push(r);
                } else {
                    let mut r = Row::new(t, HubTailnetPlanKind::DistroThroughPc);
                    r.cannot(fix(format!("Only Windows and {distro} itself can use {distro}'s Tailscale; {} stays on SSH.", t.name)));
                    rows.push(r);
                }
            }
            {
                let mut refs: Vec<&mut Row> = own_rows.iter_mut().collect();
                one_user_per_machine(&mut refs, distro, node.as_deref(), existing);
            }
            // A distro that already serves this hub is as good as Ready for Windows behind it.
            let best = if served.is_some() {
                Some(HubTailnetPlanState::Ready)
            } else {
                own_rows.iter().min_by_key(|r| rank(&r.row.state)).map(|r| r.row.state.clone())
            };
            let mine: Vec<&PlanTarget> = distros.iter().copied().filter(|t| distro_name(t) == *distro).collect();
            let probes: Vec<&TailnetProbeResult> = mine.iter().filter_map(|t| probed(t)).collect();
            let interop = probes.is_empty() || probes.iter().any(|p| p.wsl.as_ref().is_some_and(|w| w.interop));
            // The distro's HIRD reaches Windows (`tailnetWindowsBridge`): from its SSH target, or
            // from its tailnet target when it already serves this hub.
            let bridge = mine.iter().any(|t| t.bridge) || node.as_deref().is_some_and(|n| existing.iter().any(|e| e.node == n && !e.behind && e.bridge));
            // Whether the Windows HIRD was found through interop; unknown counts as found (the
            // run's check says so if not).
            let windows_hird = !probes.iter().any(|p| p.wsl.as_ref().is_some_and(|w| w.interop && w.windows_hird == Some(false)));
            let mut win_rows: Vec<Row> = Vec::new();
            for t in &windows {
                let mut r = Row::new(t, HubTailnetPlanKind::WindowsThroughDistro);
                r.row.through = Some(distro.clone());
                match &best {
                    Some(HubTailnetPlanState::CannotMove) | None => r.cannot(fix(format!("{distro} cannot move, so Windows stays on SSH."))),
                    Some(HubTailnetPlanState::Ready | HubTailnetPlanState::ChooseOne) => r.row.state = HubTailnetPlanState::Through,
                    Some(_) => r.needs(fix(format!("{distro} needs a fix first; Windows moves after it."))),
                }
                if !interop {
                    r.needs(fix(format!("Turn on interop in {distro}.")));
                } else if !windows_hird {
                    r.needs(fix(format!("Install HIRD on Windows on {pc}.")));
                }
                if !bridge {
                    r.needs(fix(format!("Update HIRD in {distro}: this version cannot reach Windows through it.")));
                }
                win_rows.push(r);
            }
            {
                // Windows behind the distro is the Windows user who started it: one of them.
                let mut refs: Vec<&mut Row> = win_rows.iter_mut().collect();
                one_user_per_machine(&mut refs, pc, None, &[]);
            }
            rows.extend(own_rows);
            rows.extend(win_rows);
            (rows, node, side, sides)
        }
    }
}

/// Groups the SSH targets by machine and judges every one.
pub(crate) fn decide(targets: &[PlanTarget], own: &OwnNodes, hub: &TailnetHub, existing: &[Existing], choices: &[HubTailnetNodeChoice]) -> Vec<HubTailnetPlanMachine> {
    let mut groups: BTreeMap<String, (String, Vec<&PlanTarget>)> = BTreeMap::new();
    for t in targets {
        let (key, name) = machine_of(t, own);
        groups.entry(key).or_insert_with(|| (name, Vec::new())).1.push(t);
    }
    let mut out: Vec<HubTailnetPlanMachine> = groups
        .into_iter()
        .map(|(key, (name, ts))| {
            // A PC whose distro already serves this hub on its own node is judged as a PC even
            // when only Windows is still on SSH: Windows then goes behind that node.
            let distro_serves = key.starts_with("pc:")
                && existing.iter().any(|e| own.get(&e.node).is_some_and(|n| n.os == "linux" && n.name.eq_ignore_ascii_case(&name)));
            let has_distro = distro_serves || ts.iter().any(|t| probed(t).is_some_and(|p| p.wsl.is_some()));
            let os = ts.iter().find_map(|t| probed(t).filter(|p| p.wsl.is_none()).map(|p| p.os.clone())).or_else(|| has_distro.then(|| "windows".to_owned()));
            let (rows, node, side, sides) = if has_distro {
                pc_machine(&key, &ts, &name, own, hub, existing, choices)
            } else {
                let (rows, node) = host_machine(&ts, &name, own, hub, existing);
                (rows, node, None, Vec::new())
            };
            let host = node.as_deref().and_then(|n| own.get(n)).and_then(|n| n.dns_name.clone());
            let mut rows: Vec<HubTailnetPlanRow> = rows.into_iter().map(|r| r.row).collect();
            rows.sort_by_key(|r| r.name.to_lowercase());
            HubTailnetPlanMachine { key, name, os, node, host, side, sides, rows }
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.key.cmp(&b.key)));
    out
}

/// What Tailscale on the hub's computer said: its node, and its login's machines.
pub(crate) type HubTailscale = (Result<TailnetHub, String>, Result<OwnNodes, String>);

/// Why Tailscale on the hub's computer could not say who it is, with the fix: slow (the read
/// timed out, or the wait for it ended first: check again) is not the same as not running or
/// not signed in (`tailscale up`).
pub(crate) fn hub_tailscale_problem(tailnet: Option<&HubTailscale>) -> HubTailnetPlanFix {
    let slow = match tailnet {
        None => true,
        Some((hub, own)) => [hub.as_ref().err(), own.as_ref().err()].into_iter().flatten().any(|e| e == crate::tailnet::SLOW),
    };
    if slow {
        fix_act("Tailscale on the hub's computer did not answer in time. Check again in a moment.", HubTailnetPlanAction::CheckAgain)
    } else {
        fix_cmd("Tailscale is not running on the hub's computer, or not signed in.", "tailscale up")
    }
}

// ── the core's side ─────────────────────────────────────────────────────────────────────────

/// A plan waiting for its answers.
#[derive(Debug)]
pub(crate) struct PlanRun {
    client: ClientKey,
    id: RpcId,
    choices: Vec<HubTailnetNodeChoice>,
    /// Asked, not answered yet.
    waiting: HashSet<TargetId>,
    answers: HashMap<TargetId, Result<TailnetProbeResult, String>>,
    tailnet: Option<(Result<TailnetHub, String>, Result<OwnNodes, String>)>,
}

/// The plans under way.
#[derive(Debug, Default)]
pub(crate) struct Plans {
    runs: HashMap<u64, PlanRun>,
    next: u64,
}

impl Core {
    pub(super) fn tailnet_plan(&mut self, client: ClientKey, id: &RpcId, p: HubTailnetPlanParams) {
        self.tailnet_plans.next += 1;
        let plan = self.tailnet_plans.next;
        let ssh: Vec<TargetId> = self.settings.targets.iter().filter(|t| matches!(t.transport, TargetTransport::Ssh(_))).map(|t| t.id.clone()).collect();
        let mut waiting = HashSet::new();
        for target in ssh {
            let can = self
                .targets
                .get(&target)
                .and_then(|t| t.conn.as_ref())
                .filter(|c| c.ready)
                .and_then(|c| c.session.features())
                .is_some_and(|f| f.allows(&Capability::TailnetEnroll) && f.allows(&Capability::TailnetProbe));
            if can && self.send::<TailnetProbe>(&target, &TailnetProbeParams::default(), Pending::Tailnet(Ask::Probe(plan))) {
                self.flush(&target);
                waiting.insert(target);
            }
        }
        self.tailnet_plans.runs.insert(plan, PlanRun { client, id: id.clone(), choices: p.choices, waiting, answers: HashMap::new(), tailnet: None });
        let (hub, own) = (self.cfg.tailnet.hub_node(), self.cfg.tailnet.own_nodes());
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let (hub, own) = (hub.await, own.await);
            let _ = tx.send(CoreEvent::Tailnet(Event::PlanTailnet { plan, hub, own }));
        });
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PLAN_WAIT).await;
            let _ = tx.send(CoreEvent::Tailnet(Event::PlanTimeout { plan }));
        });
    }

    /// A target answered `tailnet/probe` (or its connection dropped).
    pub(super) fn tailnet_plan_probed(&mut self, target: &TargetId, plan: u64, outcome: Result<serde_json::Value, ErrorObject>) {
        let answer = match outcome.and_then(|wire| self.decode_typed::<TailnetProbe>(target, wire)) {
            Ok(r) => Ok(r),
            Err(e) if e.code == ErrorCode::OutcomeUnknown => Err(format!("The connection to {} dropped while HIRD checked it.", self.target_name(target))),
            Err(e) => Err(format!("HIRD could not check {}: {}", self.target_name(target), e.message)),
        };
        let Some(run) = self.tailnet_plans.runs.get_mut(&plan) else { return };
        if run.waiting.remove(target) {
            run.answers.insert(target.clone(), answer);
        }
        self.tailnet_plan_try(plan, false);
    }

    pub(super) fn tailnet_plan_tailnet(&mut self, plan: u64, hub: Result<TailnetHub, String>, own: Result<OwnNodes, String>) {
        if let Some(run) = self.tailnet_plans.runs.get_mut(&plan) {
            run.tailnet = Some((hub, own));
        }
        self.tailnet_plan_try(plan, false);
    }

    pub(super) fn tailnet_plan_timeout(&mut self, plan: u64) {
        self.tailnet_plan_try(plan, true);
    }

    /// Whether `target` is connected now and its `hirdd` has `capability`.
    pub(super) fn allows(&self, target: &TargetId, capability: &Capability) -> bool {
        self.targets
            .get(target)
            .and_then(|t| t.conn.as_ref())
            .filter(|c| c.ready)
            .and_then(|c| c.session.features())
            .is_some_and(|f| f.allows(capability))
    }

    pub(super) fn target_name(&self, target: &TargetId) -> String {
        self.targets.get(target).map(|t| t.def.name.as_str().to_owned()).unwrap_or_else(|| target.as_str().to_owned())
    }

    /// Answers the plan once Tailscale and every target answered, or the wait is over.
    fn tailnet_plan_try(&mut self, plan: u64, timed_out: bool) {
        let Some(run) = self.tailnet_plans.runs.get(&plan) else { return };
        if !timed_out && (run.tailnet.is_none() || !run.waiting.is_empty()) {
            return;
        }
        let Some(mut run) = self.tailnet_plans.runs.remove(&plan) else { return };
        for t in std::mem::take(&mut run.waiting) {
            let why = format!("{} did not answer the check in time.", self.target_name(&t));
            run.answers.insert(t, Err(why));
        }
        let unavailable = hub_tailscale_problem(run.tailnet.as_ref());
        let result = match run.tailnet {
            Some((Ok(hub), Ok(own))) => {
                let targets = self.tailnet_plan_targets(&mut run.answers);
                let existing: Vec<Existing> = self
                    .settings
                    .targets
                    .iter()
                    .filter_map(|t| match &t.transport {
                        TargetTransport::Tailnet(n) => Some(Existing { name: t.name.as_str().to_owned(), node: n.node.clone(), behind: n.behind_node(), bridge: self.allows(&t.id, &Capability::TailnetWindowsBridge) }),
                        _ => None,
                    })
                    .collect();
                let mut machines = decide(&targets, &own, &hub, &existing, &run.choices);
                for row in machines.iter_mut().flat_map(|m| m.rows.iter_mut()) {
                    row.running_turns = self.running_turns(&row.id);
                }
                HubTailnetPlanResult { hub: Some(hub), login: Some(own.login), unavailable: None, machines }
            }
            Some((hub, _)) => HubTailnetPlanResult { hub: hub.ok(), login: None, unavailable: Some(unavailable), machines: Vec::new() },
            None => HubTailnetPlanResult { hub: None, login: None, unavailable: Some(unavailable), machines: Vec::new() },
        };
        self.reply(run.client, run.id, Ok(to_value(&result)));
    }

    /// Every SSH target with what is known of it.
    fn tailnet_plan_targets(&self, answers: &mut HashMap<TargetId, Result<TailnetProbeResult, String>>) -> Vec<PlanTarget> {
        self.settings
            .targets
            .iter()
            .filter_map(|def| {
                let TargetTransport::Ssh(s) = &def.transport else { return None };
                let t = self.targets.get(&def.id);
                let conn = t.and_then(|t| t.conn.as_ref()).filter(|c| c.ready);
                let check = match answers.remove(&def.id) {
                    Some(Ok(p)) => Check::Probed(Box::new(p)),
                    Some(Err(why)) => Check::Failed(why),
                    None if conn.is_none() => Check::Offline,
                    None => {
                        let new = conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetEnroll) && f.allows(&Capability::TailnetProbe));
                        if new { Check::Failed(format!("HIRD could not ask {}.", def.name.as_str())) } else { Check::OldHird }
                    }
                };
                Some(PlanTarget { id: def.id.clone(), name: def.name.as_str().to_owned(), host: s.host.clone(), user: s.user.clone(), check, bridge: conn.and_then(|c| c.session.features()).is_some_and(|f| f.allows(&Capability::TailnetWindowsBridge)) })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{TailnetProbePort, TailnetProbeService, TailnetProbeTailscale, TailnetProbeWsl};
    use std::net::IpAddr;

    const LOGIN: &str = "me@example.com";

    fn node(id: &str, name: &str, os: &str, online: bool) -> OwnNode {
        OwnNode { node: id.into(), name: name.into(), dns_name: Some(format!("{name}.tail0.ts.net")), addresses: vec![IpAddr::from([100, 64, 0, 9])], os: os.into(), online }
    }

    fn own(nodes: Vec<OwnNode>) -> OwnNodes {
        let mut all = vec![node("nHub", "hub", "linux", true)];
        all.extend(nodes);
        OwnNodes { login: LOGIN.into(), nodes: all }
    }

    fn hub() -> TailnetHub {
        TailnetHub { node: "nHub".into(), name: "hub.tail0.ts.net".into() }
    }

    fn running(node: &str, login: &str) -> TailnetProbeTailscale {
        TailnetProbeTailscale {
            state: TailnetProbeState::Running,
            node: Some(node.into()),
            host: None,
            login: Some(login.into()),
            user_id: Some("7".into()),
            tagged: false,
            detail: None,
        }
    }

    fn off(state: TailnetProbeState) -> TailnetProbeTailscale {
        TailnetProbeTailscale { state, node: None, host: None, login: None, user_id: None, tagged: false, detail: None }
    }

    fn linux(tailscale: TailnetProbeTailscale, user: &str) -> TailnetProbeResult {
        TailnetProbeResult {
            os: "linux".into(),
            hostname: "box".into(),
            user: user.into(),
            tailscale,
            service: TailnetProbeService { kind: TailnetProbeServiceKind::Systemd, linger: Some(TailnetProbeLinger::On), detail: None },
            port: TailnetProbePort { state: TailnetProbePortState::Free, holder: None },
            listening: false,
            hubs: Vec::new(),
            wsl: None,
            key: None,
        }
    }

    fn windows(tailscale: TailnetProbeTailscale, pc: &str) -> TailnetProbeResult {
        TailnetProbeResult {
            os: "windows".into(),
            hostname: pc.into(),
            service: TailnetProbeService { kind: TailnetProbeServiceKind::Windows, linger: None, detail: None },
            ..linux(tailscale, "me")
        }
    }

    fn distro(tailscale: TailnetProbeTailscale, distro: &str, pc: &str) -> TailnetProbeResult {
        TailnetProbeResult {
            hostname: pc.to_lowercase(),
            wsl: Some(TailnetProbeWsl { distro: distro.into(), networking_mode: Some("nat".into()), pc_name: Some(pc.into()), interop: true, tailscaled_at_boot: Some(true), windows_hird: Some(true) }),
            ..linux(tailscale, "leandro")
        }
    }

    fn target(id: &str, host: &str, check: Check) -> PlanTarget {
        PlanTarget { id: TargetId::new(id), name: id.into(), host: host.into(), user: None, check, bridge: true }
    }

    fn checked(p: TailnetProbeResult) -> Check {
        Check::Probed(Box::new(p))
    }

    fn row<'a>(m: &'a [HubTailnetPlanMachine], id: &str) -> &'a HubTailnetPlanRow {
        m.iter().flat_map(|m| &m.rows).find(|r| r.id.as_str() == id).unwrap_or_else(|| panic!("no row {id}"))
    }

    fn plan(targets: &[PlanTarget], own: &OwnNodes) -> Vec<HubTailnetPlanMachine> {
        decide(targets, own, &hub(), &[], &[])
    }

    #[test]
    fn a_linux_machine_of_the_hubs_login_with_linger_is_ready() {
        let own = own(vec![node("nBox", "box", "linux", true)]);
        let m = plan(&[target("devbox", "box", checked(linux(running("nBox", LOGIN), "alice")))], &own);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].key, "node:nBox");
        assert_eq!(m[0].node.as_deref(), Some("nBox"));
        assert_eq!(m[0].host.as_deref(), Some("box.tail0.ts.net"));
        let r = row(&m, "devbox");
        assert_eq!(r.state, HubTailnetPlanState::Ready, "{r:?}");
        assert_eq!(r.kind, HubTailnetPlanKind::Host);
        assert!(r.fixes.is_empty());
    }

    #[test]
    fn linger_off_needs_a_fix_with_the_command_and_never_more() {
        let own = own(vec![node("nBox", "box", "linux", true)]);
        let mut p = linux(running("nBox", LOGIN), "ci");
        p.service.linger = Some(TailnetProbeLinger::Off);
        let m = plan(&[target("buildsrv", "box", checked(p))], &own);
        let r = row(&m, "buildsrv");
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(r.fixes[0].command.as_deref(), Some("sudo loginctl enable-linger ci"));
        assert!(r.fixes[0].text.starts_with("Without linger, HIRD's service on buildsrv stops when the SSH session ends"));
    }

    #[test]
    fn another_login_or_a_tag_cannot_move_and_says_both_logins() {
        let own = own(vec![]);
        let m = plan(&[target("vps", "vps", checked(linux(running("nVps", "work@example.com"), "root")))], &own);
        let r = row(&m, "vps");
        assert_eq!(r.state, HubTailnetPlanState::CannotMove);
        assert_eq!(r.fixes[0].text, "vps is signed in to Tailscale as work@example.com, the hub as me@example.com. Sign it in as me@example.com, or keep it on SSH.");
        let own = own_with_box();
        let mut tagged = running("nBox", LOGIN);
        tagged.tagged = true;
        assert_eq!(row(&plan(&[target("t", "box", checked(linux(tagged, "a")))], &own), "t").state, HubTailnetPlanState::CannotMove);
    }

    fn own_with_box() -> OwnNodes {
        own(vec![node("nBox", "box", "linux", true)])
    }

    #[test]
    fn tailscale_missing_stopped_or_signed_out_needs_a_fix_with_the_link_or_command() {
        let own = own_with_box();
        let m = plan(
            &[
                target("a", "a", checked(linux(off(TailnetProbeState::Missing), "u"))),
                target("b", "b", checked(linux(off(TailnetProbeState::Stopped), "u"))),
                target("c", "c", checked(linux(off(TailnetProbeState::NeedsLogin), "u"))),
            ],
            &own,
        );
        let a = row(&m, "a");
        assert_eq!(a.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(a.fixes[0].text, "Install Tailscale on a and sign in as me@example.com.");
        assert_eq!(a.fixes[0].link.as_deref(), Some(DOWNLOAD));
        assert_eq!(row(&m, "b").fixes[0].command.as_deref(), Some("sudo tailscale up"));
        assert_eq!(row(&m, "c").fixes[0].text, "Tailscale is not signed in on c.");
    }

    #[test]
    fn a_peer_the_hub_does_not_see_online_needs_check_again() {
        let own = own(vec![node("nBox", "box", "linux", false)]);
        let r = plan(&[target("devbox", "box", checked(linux(running("nBox", LOGIN), "a")))], &own).remove(0).rows.remove(0);
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(r.fixes[0].text, "The hub does not see devbox on the tailnet yet.");
        assert_eq!(r.fixes[0].action, Some(HubTailnetPlanAction::CheckAgain));
    }

    #[test]
    fn no_systemd_user_manager_cannot_move_and_a_held_port_needs_a_fix() {
        let own = own_with_box();
        let mut p = linux(running("nBox", LOGIN), "a");
        p.service = TailnetProbeService { kind: TailnetProbeServiceKind::NoManager, linger: None, detail: Some("no bus".into()) };
        assert_eq!(row(&plan(&[target("x", "box", checked(p))], &own), "x").fixes[0].text, "Cannot move: x has no systemd user manager.");
        let mut p = linux(running("nBox", LOGIN), "a");
        p.port = TailnetProbePort { state: TailnetProbePortState::Other, holder: Some("caddy (pid 1)".into()) };
        let r = plan(&[target("y", "box", checked(p))], &own).remove(0).rows.remove(0);
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(r.fixes[0].text, "Another program on y uses port 47381 (caddy (pid 1)).");
    }

    #[test]
    fn offline_old_and_failed_targets_say_so_and_group_by_host() {
        let own = own_with_box();
        let m = plan(
            &[
                target("laptop", "old-laptop", Check::Offline),
                target("old", "box", Check::OldHird),
                target("slow", "slow", Check::Failed("slow did not answer the check in time.".into())),
            ],
            &own,
        );
        assert_eq!(row(&m, "laptop").state, HubTailnetPlanState::Offline);
        assert_eq!(row(&m, "laptop").fixes[0].action, Some(HubTailnetPlanAction::Connect));
        let old = row(&m, "old");
        assert_eq!(old.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(old.fixes[0].text, "Update HIRD on old first.");
        assert_eq!(old.fixes[0].action, Some(HubTailnetPlanAction::UpdateDaemon));
        assert_eq!(row(&m, "slow").fixes[0].action, Some(HubTailnetPlanAction::CheckAgain));
        assert!(m.iter().any(|g| g.key == "node:nBox" && g.rows.iter().any(|r| r.name == "old")), "an unprobed host that names a machine of the login is grouped by its node");
        assert!(m.iter().any(|g| g.key == "host:old-laptop"));
    }

    #[test]
    fn two_users_of_one_machine_choose_one_and_a_machine_already_on_tailscale_keeps_its_user() {
        let own = own_with_box();
        let mut a = target("nas-admin", "box", checked(linux(running("nBox", LOGIN), "admin")));
        a.user = Some("admin".into());
        let b = target("nas-backup", "100.64.0.9", checked(linux(running("nBox", LOGIN), "backup")));
        let m = plan(&[a, b.clone()], &own);
        assert_eq!(m.len(), 1, "grouped by node, whatever the SSH host says");
        for id in ["nas-admin", "nas-backup"] {
            let r = row(&m, id);
            assert_eq!(r.state, HubTailnetPlanState::ChooseOne);
            assert_eq!(r.fixes[0].text, "box has 2 SSH targets, nas-admin (admin) and nas-backup (backup). Only one user per machine can use Tailscale.");
        }
        let existing = [Existing { name: "nas".into(), node: "nBox".into(), behind: false, bridge: true }];
        let m = decide(&[b], &own, &hub(), &existing, &[]);
        let r = row(&m, "nas-backup");
        assert_eq!(r.state, HubTailnetPlanState::CannotMove);
        assert_eq!(r.fixes[0].text, "box already uses Tailscale as nas; nas-backup stays on SSH.");
    }

    #[test]
    fn another_hub_and_windows_and_macos_are_warnings_only() {
        let own = own(vec![node("nPc", "gaming-pc", "windows", true), node("nMac", "mac", "macos", true)]);
        let mut p = windows(running("nPc", LOGIN), "gaming-pc");
        p.hubs = vec![TailnetHub { node: "nOther".into(), name: "work-hub".into() }, TailnetHub { node: "nHub".into(), name: "hub".into() }];
        let mut mac = linux(running("nMac", LOGIN), "me");
        mac.os = "macos".into();
        mac.service = TailnetProbeService { kind: TailnetProbeServiceKind::Launchd, linger: None, detail: None };
        let m = plan(&[target("gaming-pc", "gaming-pc", checked(p)), target("mac", "mac", checked(mac))], &own);
        let r = row(&m, "gaming-pc");
        assert_eq!(r.state, HubTailnetPlanState::Ready);
        assert_eq!(
            r.warnings,
            vec![
                "HIRD's service on gaming-pc starts when you sign in to Windows. While nobody is signed in there, gaming-pc is offline.".to_owned(),
                "gaming-pc also serves the hub on work-hub. Both will be able to reach it.".to_owned(),
            ]
        );
        assert_eq!(row(&m, "mac").warnings, vec!["Not checked on macOS yet.".to_owned()]);
        assert_eq!(row(&m, "mac").state, HubTailnetPlanState::Ready);
        assert!(r.serves_hub, "its hubs.json lists this hub: a lost answer can be told apart");
        assert!(!row(&m, "mac").serves_hub);
    }

    #[test]
    fn a_distro_without_its_own_node_moves_through_its_pc() {
        let own = own(vec![node("nPc", "GAMING-PC", "windows", true)]);
        let m = plan(
            &[
                target("gaming-pc", "gaming-pc", checked(windows(running("nPc", LOGIN), "GAMING-PC"))),
                target("ubuntu", "ubuntu.local", checked(distro(off(TailnetProbeState::Missing), "Ubuntu", "GAMING-PC"))),
            ],
            &own,
        );
        assert_eq!(m.len(), 1, "{m:#?}");
        assert_eq!(m[0].key, "pc:gaming-pc");
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Windows));
        assert_eq!(m[0].node.as_deref(), Some("nPc"));
        assert!(m[0].sides.is_empty(), "no choice when only Windows is signed in");
        assert_eq!(row(&m, "gaming-pc").state, HubTailnetPlanState::Ready);
        let d = row(&m, "ubuntu");
        assert_eq!(d.state, HubTailnetPlanState::Through);
        assert_eq!(d.kind, HubTailnetPlanKind::DistroThroughPc);
        assert_eq!(d.through.as_deref(), Some("GAMING-PC"));
    }

    #[test]
    fn a_distro_whose_pc_is_not_a_target_says_add_it_first_or_goes_through_its_tailnet_target() {
        let own = own(vec![node("nPc", "gaming-pc", "windows", true)]);
        let t = [target("ubuntu", "u", checked(distro(off(TailnetProbeState::Missing), "Ubuntu", "gaming-pc")))];
        let r = row(&plan(&t, &own), "ubuntu").clone();
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(r.fixes[0].text, "Add gaming-pc first (install HIRD on Windows, or Add machine…), then move this distro.");
        let existing = [Existing { name: "gaming-pc".into(), node: "nPc".into(), behind: false, bridge: true }];
        assert_eq!(row(&decide(&t, &own, &hub(), &existing, &[]), "ubuntu").state, HubTailnetPlanState::Through);
    }

    #[test]
    fn both_sides_signed_in_default_to_windows_and_the_distro_can_be_chosen() {
        let own = own(vec![node("nPc", "gaming-pc", "windows", true), node("nUbu", "ubuntu-node", "linux", true)]);
        let t = [
            target("gaming-pc", "gaming-pc", checked(windows(running("nPc", LOGIN), "gaming-pc"))),
            target("ubuntu", "u", checked(distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc"))),
        ];
        let m = plan(&t, &own);
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Windows));
        assert_eq!(m[0].sides, vec![HubTailnetNodeSide::Windows, HubTailnetNodeSide::Distro { distro: "Ubuntu".into() }]);
        assert_eq!(row(&m, "ubuntu").state, HubTailnetPlanState::Through);
        let choice = [HubTailnetNodeChoice { machine: "pc:gaming-pc".into(), side: HubTailnetNodeSide::Distro { distro: "Ubuntu".into() } }];
        let m = decide(&t, &own, &hub(), &[], &choice);
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Distro { distro: "Ubuntu".into() }));
        assert_eq!(m[0].node.as_deref(), Some("nUbu"));
        let u = row(&m, "ubuntu");
        assert_eq!((u.kind.clone(), u.state.clone()), (HubTailnetPlanKind::DistroOwnNode, HubTailnetPlanState::Ready));
        let w = row(&m, "gaming-pc");
        assert_eq!((w.kind.clone(), w.state.clone(), w.through.as_deref()), (HubTailnetPlanKind::WindowsThroughDistro, HubTailnetPlanState::Through, Some("Ubuntu")));
    }

    #[test]
    fn only_the_distro_signed_in_makes_it_the_node_with_its_own_checks() {
        let own = own(vec![node("nUbu", "ubuntu-node", "linux", true)]);
        let mut d = distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc");
        if let Some(w) = d.wsl.as_mut() {
            w.tailscaled_at_boot = Some(false);
            w.interop = false;
        }
        let m = plan(
            &[target("gaming-pc", "gaming-pc", checked(windows(off(TailnetProbeState::Stopped), "gaming-pc"))), target("ubuntu", "u", checked(d))],
            &own,
        );
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Distro { distro: "Ubuntu".into() }));
        let u = row(&m, "ubuntu");
        assert_eq!(u.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(u.fixes[0].command.as_deref(), Some("sudo systemctl enable tailscaled"));
        let w = row(&m, "gaming-pc");
        assert_eq!(w.state, HubTailnetPlanState::NeedsFix);
        assert!(w.fixes.iter().any(|f| f.text == "Turn on interop in Ubuntu."), "{w:?}");
    }

    #[test]
    fn neither_side_signed_in_cannot_move_and_names_the_other_login() {
        let own = own(vec![]);
        let m = plan(
            &[
                target("gaming-pc", "gaming-pc", checked(windows(running("nPc", "work@example.com"), "gaming-pc"))),
                target("ubuntu", "u", checked(distro(off(TailnetProbeState::Missing), "Ubuntu", "gaming-pc"))),
            ],
            &own,
        );
        assert_eq!(m[0].side, None);
        for id in ["gaming-pc", "ubuntu"] {
            let r = row(&m, id);
            assert_eq!(r.state, HubTailnetPlanState::CannotMove);
            assert_eq!(r.fixes[0].text, "Sign in to Tailscale as me@example.com on Windows (recommended) or in Ubuntu. Windows is signed in as work@example.com.");
        }
    }

    #[test]
    fn a_distro_alone_finds_windows_among_the_hubs_peers_by_the_pc_name() {
        let own = own(vec![node("nPc", "Gaming-PC", "windows", true)]);
        let m = plan(&[target("ubuntu", "u", checked(distro(off(TailnetProbeState::Missing), "Ubuntu", "GAMING-PC")))], &own);
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Windows));
        assert_eq!(m[0].node.as_deref(), Some("nPc"));
    }

    #[test]
    fn a_pc_whose_windows_already_serves_the_hub_keeps_windows_as_its_node_even_offline() {
        // Windows moved (node nPc, offline now); Ubuntu is still on SSH with its own node.
        let own = own(vec![node("nPc", "gaming-pc", "windows", false), node("nUbu", "ubuntu-node", "linux", true)]);
        let existing = [Existing { name: "gaming-pc".into(), node: "nPc".into(), behind: false, bridge: true }];
        let t = [target("ubuntu", "u", checked(distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc")))];
        let m = decide(&t, &own, &hub(), &existing, &[]);
        assert_eq!(m[0].side, Some(HubTailnetNodeSide::Windows));
        assert_eq!(m[0].node.as_deref(), Some("nPc"));
        assert!(m[0].sides.is_empty(), "no second node is offered");
        let u = row(&m, "ubuntu");
        assert_eq!((u.kind.clone(), u.state.clone()), (HubTailnetPlanKind::DistroThroughPc, HubTailnetPlanState::Through));
        // A choice of the distro is ignored: the PC already has its node.
        let choice = [HubTailnetNodeChoice { machine: "pc:gaming-pc".into(), side: HubTailnetNodeSide::Distro { distro: "Ubuntu".into() } }];
        assert_eq!(decide(&t, &own, &hub(), &existing, &choice)[0].side, Some(HubTailnetNodeSide::Windows));
    }

    #[test]
    fn a_pc_whose_distro_already_serves_the_hub_puts_windows_behind_it() {
        // Ubuntu moved on its own node (HostName gaming-pc, as WSL names it); Windows is still on
        // SSH and signed in too: it must not become a second node.
        let own = own(vec![node("nPc", "gaming-pc", "windows", true), node("nUbu", "gaming-pc", "linux", true)]);
        let existing = [Existing { name: "ubuntu".into(), node: "nUbu".into(), behind: false, bridge: true }];
        let t = [target("gaming-pc", "gaming-pc", checked(windows(running("nPc", LOGIN), "gaming-pc")))];
        let m = decide(&t, &own, &hub(), &existing, &[]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].node.as_deref(), Some("nUbu"));
        let w = row(&m, "gaming-pc");
        assert_eq!((w.kind.clone(), w.state.clone()), (HubTailnetPlanKind::WindowsThroughDistro, HubTailnetPlanState::Through), "{w:?}");
        assert_eq!(row(&plan(&t, &own), "gaming-pc").state, HubTailnetPlanState::Ready, "without the moved distro, Windows is its own node");
    }

    #[test]
    fn windows_behind_a_distro_needs_its_hird_to_reach_windows() {
        let own = own(vec![node("nUbu", "ubuntu-node", "linux", true)]);
        let win = || target("gaming-pc", "gaming-pc", checked(windows(off(TailnetProbeState::Stopped), "gaming-pc")));
        let fixes = |m: &[HubTailnetPlanMachine]| row(m, "gaming-pc").fixes.iter().map(|f| f.text.clone()).collect::<Vec<_>>();
        // An older HIRD in the distro: Update.
        let mut old = target("ubuntu", "u", checked(distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc")));
        old.bridge = false;
        let m = plan(&[win(), old], &own);
        assert_eq!(row(&m, "gaming-pc").state, HubTailnetPlanState::NeedsFix);
        assert_eq!(fixes(&m), vec!["Update HIRD in Ubuntu: this version cannot reach Windows through it.".to_owned()]);
        // No HIRD on Windows: Install.
        let mut d = distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc");
        if let Some(w) = d.wsl.as_mut() {
            w.windows_hird = Some(false);
        }
        let m = plan(&[win(), target("ubuntu", "u", checked(d))], &own);
        assert_eq!(fixes(&m), vec!["Install HIRD on Windows on gaming-pc.".to_owned()]);
        // A distro that already serves this hub, with a HIRD that reaches Windows: Through.
        let existing = [Existing { name: "ubuntu".into(), node: "nUbu".into(), behind: false, bridge: true }];
        let own2 = super::tests::own(vec![node("nUbu", "gaming-pc", "linux", true)]);
        assert_eq!(row(&decide(&[win()], &own2, &hub(), &existing, &[]), "gaming-pc").state, HubTailnetPlanState::Through);
        let existing = [Existing { bridge: false, ..existing[0].clone() }];
        assert_eq!(row(&decide(&[win()], &own2, &hub(), &existing, &[]), "gaming-pc").state, HubTailnetPlanState::NeedsFix);
    }

    #[test]
    fn the_same_login_not_yet_in_the_hubs_list_needs_check_again() {
        let own = own(vec![]);
        let r = plan(&[target("new", "new", checked(linux(running("nNew", LOGIN), "a")))], &own).remove(0).rows.remove(0);
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert_eq!(r.fixes[0].text, "The hub does not see new on the tailnet yet.");
        assert_eq!(r.fixes[0].action, Some(HubTailnetPlanAction::CheckAgain));
    }

    #[test]
    fn a_distro_node_without_systemd_needs_a_fix_in_wsl_conf() {
        let own = own(vec![node("nUbu", "ubuntu-node", "linux", true)]);
        let mut d = distro(running("nUbu", LOGIN), "Ubuntu", "gaming-pc");
        d.service = TailnetProbeService { kind: TailnetProbeServiceKind::NoManager, linger: None, detail: None };
        let r = row(&plan(&[target("ubuntu", "u", checked(d))], &own), "ubuntu").clone();
        assert_eq!(r.state, HubTailnetPlanState::NeedsFix);
        assert!(r.fixes.iter().any(|f| f.text.contains("systemd=true") && f.text.contains("/etc/wsl.conf")), "{r:?}");
    }

}
