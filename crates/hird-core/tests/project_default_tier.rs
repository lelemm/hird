//! A project's default permission tier (P628, proposed; docs/07-ui.md#projects): chosen by tier,
//! never by provider kind or mode id; never Full access; a draft in the project starts in the
//! tier's mode (P649: Auto the highest declared autonomy, Ask the lowest), its mode control can
//! still change it, and an instance with no
//! mode of the tier starts in its harness default with a note saying so.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{NOW, settle};
use hird_core::client::Client;
use hird_core::controls::draft_row_in;
use hird_core::demo::{DEMO_CLIENT, DemoHub, Scenario};
use hird_core::link::HubLink;
use hird_core::project_defaults::{self as pd, DraftStart};
use hird_core::projects::Project;
use hird_protocol::rpc::Message;
use hird_protocol::{ClientId, ModeInfo, ProjectDefaultTier, ProviderDescriptor};
use serde_json::{Value, json};

fn modes(v: Value) -> Vec<ModeInfo> {
    serde_json::from_value(v).unwrap()
}

/// Modes as the Claude Code adapter declares them (daemon/src/providers/claude/index.ts).
fn two_auto_modes() -> Vec<ModeInfo> {
    modes(json!([
        { "id": "default", "displayName": "Ask before acting", "isDefault": true, "autonomy": "ask", "tier": "ask" },
        { "id": "acceptEdits", "displayName": "Accept edits", "autonomy": "edits", "tier": "auto" },
        { "id": "plan", "displayName": "Plan only", "autonomy": "readOnly", "tier": "readOnly" },
        { "id": "dontAsk", "displayName": "Don't ask", "autonomy": "ask", "tier": "ask" },
        { "id": "auto", "displayName": "Auto", "autonomy": "judged", "tier": "auto" },
        { "id": "bypassPermissions", "displayName": "Bypass permissions", "skipsApprovals": true, "autonomy": "full", "tier": "fullAccess" }
    ]))
}

/// Modes as the Codex adapter declares them: one per tier.
fn one_mode_per_tier() -> Vec<ModeInfo> {
    modes(json!([
        { "id": "codex:read-only", "displayName": "Read only", "isDefault": true, "autonomy": "ask", "tier": "ask" },
        { "id": "codex:auto", "displayName": "Auto", "autonomy": "workspace", "tier": "auto" },
        { "id": "codex:full-access", "displayName": "Full access", "skipsApprovals": true, "autonomy": "full", "tier": "fullAccess" }
    ]))
}

fn id(m: Option<&ModeInfo>) -> Option<&str> {
    m.map(|m| m.id.as_str())
}

#[test]
fn auto_takes_the_highest_declared_autonomy_and_ask_the_lowest_on_every_provider() {
    let two = two_auto_modes();
    // Two modes in `auto`: the owner's decision (P649) — the highest declared autonomy, the classifier.
    assert_eq!(id(pd::mode_for(&two, &ProjectDefaultTier::Auto)), Some("auto"));
    // Without the classifier (hirdd lists it only when the account has it): the next one down.
    let no_classifier: Vec<_> = two.iter().filter(|m| m.id.as_str() != "auto").cloned().collect();
    assert_eq!(id(pd::mode_for(&no_classifier, &ProjectDefaultTier::Auto)), Some("acceptEdits"));
    // Two in `ask` with the same autonomy (still proposed: the lowest): the harness default, not Don't ask.
    assert_eq!(id(pd::mode_for(&two, &ProjectDefaultTier::Ask)), Some("default"));
    let one = one_mode_per_tier();
    assert_eq!(id(pd::mode_for(&one, &ProjectDefaultTier::Auto)), Some("codex:auto"));
    assert_eq!(id(pd::mode_for(&one, &ProjectDefaultTier::Ask)), Some("codex:read-only"));
    // The order the provider lists them in does not change the choice.
    let mut reversed = two.clone();
    reversed.reverse();
    assert_eq!(id(pd::mode_for(&reversed, &ProjectDefaultTier::Auto)), Some("auto"));
    assert_eq!(id(pd::mode_for(&reversed, &ProjectDefaultTier::Ask)), Some("default"));
    // Ask takes the lowest autonomy even when it is not the default.
    let ask_two = modes(json!([
        { "id": "loose", "displayName": "Loose", "isDefault": true, "autonomy": "edits", "tier": "ask" },
        { "id": "strict", "displayName": "Strict", "autonomy": "ask", "tier": "ask" }
    ]));
    assert_eq!(id(pd::mode_for(&ask_two, &ProjectDefaultTier::Ask)), Some("strict"));
    // The harness default picks no mode at all.
    assert_eq!(pd::mode_for(&two, &ProjectDefaultTier::HarnessDefault), None);
}

#[test]
fn a_mode_without_a_tier_or_one_that_never_asks_is_never_chosen() {
    // An older hirdd: no tiers at all. Nothing is compared, so nothing is chosen.
    let untiered = modes(json!([
        { "id": "a", "displayName": "A", "autonomy": "edits" },
        { "id": "b", "displayName": "B", "skipsApprovals": true }
    ]));
    assert_eq!(pd::mode_for(&untiered, &ProjectDefaultTier::Auto), None);
    // A mode that claims `auto` but never asks is not taken for one.
    let odd = modes(json!([{ "id": "x", "displayName": "X", "skipsApprovals": true, "tier": "auto" }]));
    assert_eq!(pd::mode_for(&odd, &ProjectDefaultTier::Auto), None, "never_asks wins over a declared tier");
    // An unknown stored tier reads as the harness default, never as something more permissive.
    let unknown: ProjectDefaultTier = serde_json::from_value(json!("fullAccess")).unwrap();
    assert_eq!(pd::known(Some(&unknown)), ProjectDefaultTier::HarnessDefault);
    assert_eq!(pd::mode_for(&two_auto_modes(), &unknown), None);
}

#[test]
fn the_plate_offers_harness_default_ask_and_auto_never_full_access() {
    let mut p = project(None);
    assert_eq!(pd::plate(&p), None, "an older hirdd: no Defaults… item");
    assert_eq!(pd::status(&p), None);
    p.default_tier = Some(ProjectDefaultTier::HarnessDefault);
    let plate = pd::plate(&p).unwrap();
    let labels: Vec<_> = plate.options.iter().map(|o| o.label).collect();
    assert_eq!(labels, ["Harness default", "Ask", "Auto"]);
    assert!(plate.options.iter().all(|o| !matches!(o.tier, ProjectDefaultTier::Other(_))));
    assert_eq!((plate.title, plate.field), ("Project defaults", "New threads start in"));
    assert_eq!(plate.current, ProjectDefaultTier::HarnessDefault);
    assert_eq!(pd::status(&p), None, "the harness default says nothing in the status slot");
    p.default_tier = Some(ProjectDefaultTier::Auto);
    assert_eq!(pd::status(&p), Some("Starts in Auto"));
    p.default_tier = Some(ProjectDefaultTier::Ask);
    assert_eq!(pd::status(&p), Some("Starts in Ask"));
}

#[test]
fn an_instance_with_no_mode_of_the_tier_starts_in_its_default_and_says_so() {
    let provider: ProviderDescriptor = provider(modes(json!([
        { "id": "only", "displayName": "Only", "isDefault": true, "autonomy": "ask", "tier": "ask" }
    ])));
    assert_eq!(
        pd::draft_start(&provider, &ProjectDefaultTier::Auto),
        Some(DraftStart { mode: None, note: Some("Fake has no Auto mode: this thread starts in its default mode.".into()) })
    );
    assert_eq!(pd::draft_start(&provider, &ProjectDefaultTier::Ask), Some(DraftStart { mode: Some("only".into()), note: None }));
    assert_eq!(pd::draft_start(&provider, &ProjectDefaultTier::HarnessDefault), None);
    // A provider without the `modes` capability offers no control and gets no mode.
    let mut no_modes = provider.clone();
    no_modes.capabilities.clear();
    assert_eq!(pd::draft_start(&no_modes, &ProjectDefaultTier::Auto), None);
}

// ── The draft, end to end through the client ──────────────────────────────────────────────

#[derive(Default)]
struct Wire {
    starts: Vec<Value>,
}

struct Recording {
    inner: DemoHub,
    wire: Rc<RefCell<Wire>>,
}

impl HubLink for Recording {
    fn send(&mut self, message: Message) {
        if let Message::Request { params, .. } = &message
            && params.get("method").and_then(Value::as_str) == Some("thread/start")
        {
            self.wire.borrow_mut().starts.push(params["params"].clone());
            return;
        }
        self.inner.send(message);
    }
    fn poll(&mut self) -> Option<Message> {
        self.inner.poll()
    }
}

fn rig() -> (Client, Rc<RefCell<Wire>>) {
    let (c, wire, _) = rig_with_hub();
    (c, wire)
}

fn rig_with_hub() -> (Client, Rc<RefCell<Wire>>, DemoHub) {
    let hub = DemoHub::new(Scenario::Fleet, NOW);
    let wire = Rc::new(RefCell::new(Wire::default()));
    let mut c = Client::new(Box::new(Recording { inner: hub.clone(), wire: wire.clone() }), "test", ClientId::new(DEMO_CLIENT));
    c.set_warm(hub.all_threads());
    DemoHub::apply_seams(&mut c.state);
    settle(&mut c, &hub);
    // The local target's first ready instance declares two modes in `auto`, as Claude Code does.
    let target = c.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "local").unwrap();
    let ready = target.providers.iter_mut().find(|p| p.status == hird_protocol::ProviderStatus::Ready).unwrap();
    ready.modes = two_auto_modes();
    if !ready.capabilities.contains(&hird_protocol::Capability::Modes) {
        ready.capabilities.push(hird_protocol::Capability::Modes);
    }
    c.state.projects.push(project(Some(ProjectDefaultTier::Auto)));
    (c, wire, hub)
}

fn project(tier: Option<ProjectDefaultTier>) -> Project {
    Project {
        id: "local/pj_tier".into(),
        wire_id: "pj_tier".into(),
        name: "Tiered".into(),
        target: "local".into(),
        folder: "/home/dev/tiered".into(),
        repo: None,
        discovery: Some(true),
        change_folder_supported: true,
        folder_missing: Some(false),
        default_tier: tier,
        identity: None,
        created_at: 0,
    }
}

/// A provider as the demo describes one, named "Fake", offering `modes`.
fn provider(modes: Vec<ModeInfo>) -> ProviderDescriptor {
    let (c, _) = common::boot();
    let mut p = c.state.targets.iter().flat_map(|t| t.providers.iter()).next().unwrap().clone();
    p.display_name = "Fake".into();
    p.capabilities = vec![hird_protocol::Capability::Modes];
    p.modes = modes;
    p
}

fn draft_in_project(c: &mut Client, text: &str) -> u64 {
    let id = c.new_thread("local".into(), None);
    c.set_draft_project(id, "local/pj_tier");
    c.state.new_threads.iter_mut().find(|d| d.id == id).unwrap().draft.text = text.into();
    id
}

#[test]
fn a_draft_in_the_project_starts_in_its_tier_and_the_mode_control_can_change_it() {
    let (mut c, wire) = rig();
    let id = draft_in_project(&mut c, "In the project's tier.");
    let draft = c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    assert_eq!(draft.mode, None, "nothing chosen by the user yet");
    let providers = c.state.target(&"local".into()).unwrap().providers.clone();
    let row = draft_row_in(&providers, "local", &draft, pd::draft_tier(&c.state, &draft), &|_| None);
    let mode = row.mode.unwrap();
    assert_eq!(mode.current.as_ref().map(|m| m.as_str()), Some("auto"), "the control shows the tier's mode: the classifier");
    assert!(!mode.warn, "never a mode that never asks");
    assert_eq!(row.note, None);
    assert!(c.start_thread(id));

    // The mode control still decides: the user picks Accept edits on a second draft.
    let other = draft_in_project(&mut c, "With the user's mode.");
    c.choose_mode(hird_core::mode_confirm::ModeTarget::Draft(other), "acceptEdits".into());
    assert!(c.start_thread(other));

    // A draft outside any project with a default sends no mode (the harness default).
    let plain = c.new_thread("local".into(), Some("/home/dev/api".into()));
    c.state.new_threads.iter_mut().find(|d| d.id == plain).unwrap().draft.text = "Elsewhere.".into();
    assert!(c.start_thread(plain));

    let starts = wire.borrow().starts.clone();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[0]["mode"], "auto");
    assert_eq!(starts[1]["mode"], "acceptEdits");
    assert!(starts[2].get("mode").is_none(), "no project default: no mode sent");
}

#[test]
fn a_draft_whose_instance_lacks_the_tier_starts_in_its_default_and_its_row_says_so() {
    let (mut c, wire) = rig();
    let target = c.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "local").unwrap();
    let ready = target.providers.iter_mut().find(|p| p.status == hird_protocol::ProviderStatus::Ready).unwrap();
    ready.modes.retain(|m| m.tier.as_ref().is_none_or(|t| *t != hird_protocol::ModeTier::Auto));
    let name = ready.display_name.clone();
    let id = draft_in_project(&mut c, "No Auto here.");
    let draft = c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    let providers = c.state.target(&"local".into()).unwrap().providers.clone();
    let row = draft_row_in(&providers, "local", &draft, pd::draft_tier(&c.state, &draft), &|_| None);
    assert_eq!(row.note, Some(format!("{name} has no Auto mode: this thread starts in its default mode.")));
    assert_eq!(row.mode.unwrap().current.as_ref().map(|m| m.as_str()), Some("default"));
    assert!(c.start_thread(id));
    assert!(wire.borrow().starts[0].get("mode").is_none(), "the harness default: no mode sent");
}

// ── A target's default tier (target-default-tier) ──────────────────────────────────────────

fn set_target_tier(c: &mut Client, tier: hird_protocol::attach::TargetDefaultTier) {
    c.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "local").unwrap().entry.default_tier = Some(tier);
}

#[test]
fn full_access_picks_the_mode_that_never_asks_by_tier_on_every_provider() {
    use hird_protocol::ModeTier;
    assert_eq!(id(pd::mode_in(&two_auto_modes(), &ModeTier::FullAccess)), Some("bypassPermissions"));
    assert_eq!(id(pd::mode_in(&one_mode_per_tier(), &ModeTier::FullAccess)), Some("codex:full-access"));
    assert_eq!(id(pd::mode_in(&two_auto_modes(), &ModeTier::ReadOnly)), Some("plan"));
    // Codex declares no read-only tier: none, so the draft starts in its harness default.
    assert_eq!(id(pd::mode_in(&one_mode_per_tier(), &ModeTier::ReadOnly)), None);
    // A mode without a tier (an older hirdd) still counts for Full access when it skips approvals.
    let untiered = modes(json!([
        { "id": "ask", "displayName": "Ask", "isDefault": true },
        { "id": "yolo", "displayName": "Yolo", "skipsApprovals": true }
    ]));
    assert_eq!(id(pd::mode_in(&untiered, &ModeTier::FullAccess)), Some("yolo"));
}

#[test]
fn the_targets_default_wins_over_the_projects_and_full_access_is_sent_without_asking_again() {
    use hird_protocol::attach::TargetDefaultTier;
    let (mut c, wire) = rig();
    // The project starts in Auto; the target in Full access: the target wins.
    set_target_tier(&mut c, TargetDefaultTier::FullAccess);
    let id = draft_in_project(&mut c, "On the target's tier.");
    let draft = c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    let providers = c.state.target(&"local".into()).unwrap().providers.clone();
    let row = draft_row_in(&providers, "local", &draft, pd::draft_tier(&c.state, &draft), &|_| None);
    let mode = row.mode.unwrap();
    assert_eq!(mode.current.as_ref().map(|m| m.as_str()), Some("bypassPermissions"));
    assert!(mode.warn, "the control shows it is a mode that never asks");
    assert!(c.state.mode_confirm.is_none(), "confirmed once in Settings, not on each thread");
    assert!(c.start_thread(id));

    // The harness default on the target: the project's default applies again.
    set_target_tier(&mut c, TargetDefaultTier::HarnessDefault);
    let again = draft_in_project(&mut c, "On the project's tier.");
    assert!(c.start_thread(again));

    // Read only on the target, outside any project.
    set_target_tier(&mut c, TargetDefaultTier::ReadOnly);
    let plain = c.new_thread("local".into(), Some("/home/dev/api".into()));
    c.state.new_threads.iter_mut().find(|d| d.id == plain).unwrap().draft.text = "Read only.".into();
    assert!(c.start_thread(plain));

    let starts = wire.borrow().starts.clone();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[0]["mode"], "bypassPermissions");
    assert_eq!(starts[1]["mode"], "auto");
    assert_eq!(starts[2]["mode"], "plan");
}

#[test]
fn a_schedule_never_takes_the_targets_full_access_default() {
    use hird_protocol::attach::TargetDefaultTier;
    let (mut c, _) = rig();
    set_target_tier(&mut c, TargetDefaultTier::FullAccess);
    let id = draft_in_project(&mut c, "Every morning.");
    let draft = c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    assert_eq!(pd::draft_mode(&c.state, &draft).as_ref().map(|m| m.as_str()), Some("bypassPermissions"));
    assert_eq!(pd::scheduled_mode(&c.state, &draft).as_ref().map(|m| m.as_str()), Some("auto"), "the project's default instead");
    set_target_tier(&mut c, TargetDefaultTier::Ask);
    assert_eq!(pd::scheduled_mode(&c.state, &draft).as_ref().map(|m| m.as_str()), Some("default"), "any other target default applies");
}

#[test]
fn an_older_hub_without_a_default_tier_offers_no_defaults_action() {
    let (mut c, _) = rig();
    let page = |c: &Client| hird_core::settings::targets_page::targets_page(&c.state, false, None, None);
    let has = |c: &Client| page(c).sections.iter().flat_map(|s| &s.rows)
        .filter(|r| r.target.as_ref().is_some_and(|t| t.as_str() == "local"))
        .any(|r| r.actions.iter().any(|a| a.id == hird_core::settings::targets_page::ActionId::Defaults));
    assert!(has(&c), "the demo hub keeps a default");
    set_target_tier(&mut c, hird_protocol::attach::TargetDefaultTier::Auto);
    let caption = page(&c).sections.iter().flat_map(|s| &s.rows).find(|r| r.target.as_ref().is_some_and(|t| t.as_str() == "local")).unwrap().caption.clone();
    assert!(caption.unwrap().starts_with("Starts in Auto"));
    c.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "local").unwrap().entry.default_tier = None;
    assert!(!has(&c));
}

#[test]
fn the_window_takes_a_targets_default_only_from_the_hubs_answer() {
    use hird_protocol::attach::TargetDefaultTier;
    let (mut c, _, hub) = rig_with_hub();
    let local = hird_protocol::TargetId::new("local");
    let tier = |c: &Client| c.state.target(&local).unwrap().entry.default_tier.clone();
    assert_eq!(tier(&c), Some(TargetDefaultTier::HarnessDefault));
    // Refused by the hub: this window never holds the tier it asked for.
    assert!(c.set_target_default_tier(&local, TargetDefaultTier::Other("sometimes".into())));
    assert_eq!(tier(&c), Some(TargetDefaultTier::HarnessDefault), "not applied before the answer");
    settle(&mut c, &hub);
    assert_eq!(tier(&c), Some(TargetDefaultTier::HarnessDefault), "a refused save changes nothing here");
    // Accepted: applied once the hub's target list says so.
    assert!(c.set_target_default_tier(&local, TargetDefaultTier::FullAccess));
    assert_eq!(tier(&c), Some(TargetDefaultTier::HarnessDefault), "not applied before the answer");
    settle(&mut c, &hub);
    assert_eq!(tier(&c), Some(TargetDefaultTier::FullAccess));
}

#[test]
fn a_schedule_drafts_row_shows_the_mode_the_schedule_saves() {
    use hird_protocol::attach::TargetDefaultTier;
    let (mut c, _) = rig();
    set_target_tier(&mut c, TargetDefaultTier::FullAccess);
    let id = draft_in_project(&mut c, "Every morning.");
    c.state.new_threads.iter_mut().find(|d| d.id == id).unwrap().schedule = Some(Default::default());
    let draft = c.state.new_threads.iter().find(|d| d.id == id).unwrap().clone();
    let providers = c.state.target(&"local".into()).unwrap().providers.clone();
    let row = draft_row_in(&providers, "local", &draft, pd::row_tier(&c.state, &draft), &|_| None);
    let mode = row.mode.unwrap();
    assert_eq!(mode.current.as_ref().map(|m| m.as_str()), Some("auto"), "the project's tier, as the schedule saves it");
    assert!(!mode.warn, "never a never-ask mode on a schedule");
    assert_eq!(pd::scheduled_mode(&c.state, &draft).as_ref().map(|m| m.as_str()), Some("auto"));
    // The same draft as an ordinary new thread shows the target's Full access.
    let mut plain = draft.clone();
    plain.schedule = None;
    let row = draft_row_in(&providers, "local", &plain, pd::row_tier(&c.state, &plain), &|_| None);
    assert_eq!(row.mode.unwrap().current.as_ref().map(|m| m.as_str()), Some("bypassPermissions"));
}
