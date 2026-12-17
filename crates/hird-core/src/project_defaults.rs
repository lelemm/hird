//! A project's default permission tier (P628, proposed; docs/07-ui.md#projects): the tier its
//! new threads start in. Settings → Projects → **⋯** → **Defaults…** sets it; the row's status
//! slot says *Starts in Auto*; a draft in the project starts in a mode of that tier, and its mode
//! control can still change it.
//!
//! Everything here is by tier (P437), never by provider kind or mode id (invariant 4), and the
//! one descriptor serves the egui plate and Android's dialog alike. Full access is never a
//! project's default: a mode that never asks is confirmed on one thread each time (D71, N37).
//! HIRD answers no approval itself (invariant 8): the tier only picks the mode a new thread's
//! harness starts in.

use hird_protocol::{Capability, ModeId, ModeInfo, ModeTier, ProjectDefaultTier, ProviderDescriptor};

use crate::projects::Project;
use crate::state::{AppState, NewThreadDraft};

/// The plate's title, and the **⋯** menu item that opens it.
pub const TITLE: &str = "Project defaults";
/// The **⋯** menu item.
pub const MENU_ITEM: &str = "Defaults…";
/// The plate's one field.
pub const FIELD: &str = "New threads start in";
/// Under the choices: why Full access is not one of them.
pub const NOTE: &str = "Full access is not offered: a mode that never asks is confirmed on each thread, or once for a whole target in Settings → Targets.";
/// The plate's submit button.
pub const SAVE: &str = "Save";

/// One choice on the plate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierOption {
    /// The value sent in `project/setDefaultTier`.
    pub tier: ProjectDefaultTier,
    /// "Harness default", "Ask", "Auto".
    pub label: &'static str,
    /// One line under it.
    pub detail: &'static str,
    /// A stable id for anchors and tests (`harnessDefault`, `ask`, `auto`).
    pub key: &'static str,
}

/// The **Defaults…** plate: what egui draws inline and Android shows as a modal dialog (P605).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultsPlate {
    /// "Project defaults".
    pub title: &'static str,
    /// "New threads start in".
    pub field: &'static str,
    /// Harness default, Ask, Auto — never Full access.
    pub options: Vec<TierOption>,
    /// The project's stored tier.
    pub current: ProjectDefaultTier,
    /// Why Full access is missing.
    pub note: &'static str,
}

/// The three choices, least permissive last but the harness default first (as the plate shows).
pub fn options() -> Vec<TierOption> {
    vec![
        TierOption { tier: ProjectDefaultTier::HarnessDefault, label: "Harness default", key: "harnessDefault",
            detail: "Each harness starts in its own default mode." },
        TierOption { tier: ProjectDefaultTier::Ask, label: "Ask", key: "ask",
            detail: "Anything that changes something asks first." },
        TierOption { tier: ProjectDefaultTier::Auto, label: "Auto", key: "auto",
            detail: "On a harness with a classifier, it judges each action and asks when unsure; elsewhere edits and commands in the workspace proceed and the rest asks." },
    ]
}

/// The stored tier as the plate and the draft read it: one this build does not know (or none)
/// counts as the harness default, never as a more permissive tier.
pub fn known(tier: Option<&ProjectDefaultTier>) -> ProjectDefaultTier {
    match tier {
        Some(ProjectDefaultTier::Ask) => ProjectDefaultTier::Ask,
        Some(ProjectDefaultTier::Auto) => ProjectDefaultTier::Auto,
        _ => ProjectDefaultTier::HarnessDefault,
    }
}

/// The plate for `project`, or `None` when its `hirdd` cannot keep a default (no
/// `projectDefaultTier`: the project carries no `defaultTier`), which then has no menu item.
pub fn plate(project: &Project) -> Option<DefaultsPlate> {
    let stored = project.default_tier.as_ref()?;
    Some(DefaultsPlate { title: TITLE, field: FIELD, options: options(), current: known(Some(stored)), note: NOTE })
}

/// The row's status slot: *Starts in Auto* or *Starts in Ask*; nothing for the harness default.
pub fn status(project: &Project) -> Option<&'static str> {
    match known(project.default_tier.as_ref()) {
        ProjectDefaultTier::Ask => Some("Starts in Ask"),
        ProjectDefaultTier::Auto => Some("Starts in Auto"),
        _ => None,
    }
}

fn wanted(tier: &ProjectDefaultTier) -> Option<ModeTier> {
    match tier {
        ProjectDefaultTier::Ask => Some(ModeTier::Ask),
        ProjectDefaultTier::Auto => Some(ModeTier::Auto),
        _ => None,
    }
}

fn tier_word(tier: &ModeTier) -> &'static str {
    match tier {
        ModeTier::ReadOnly => "Read only",
        ModeTier::Ask => "Ask",
        ModeTier::Auto => "Auto",
        ModeTier::FullAccess => "Full access",
        ModeTier::Other(_) => "harness default",
    }
}

/// The mode of a project's `tier` a new thread starts in, from the modes its provider declares
/// ([`mode_in`] for that tier; never one for the harness default).
pub fn mode_for<'a>(modes: &'a [ModeInfo], tier: &ProjectDefaultTier) -> Option<&'a ModeInfo> {
    mode_in(modes, &wanted(tier)?)
}

/// The mode of `tier` a new thread starts in, from the modes its provider declares.
///
/// For **Full access** (a target's default only, target-default-tier): a mode that never asks
/// (`ModeInfo::never_asks`), the harness default first, then the first listed. For any other
/// tier only a mode the provider places in exactly that tier counts (never one without a tier,
/// and never one that never asks or that its provider marks `skipsApprovals`, whatever its
/// tier). Among several (P649):
/// - **Auto** (owner's decision, 2026-12-12): the **highest** `autonomy` the provider declares —
///   judged over workspace over edits — so Claude Code starts in its classifier *Auto*, not
///   *Accept edits*. A harness that does not offer that mode (hirdd lists Claude Code's *Auto*
///   only when the account has it) starts in the next one down.
/// - **Ask** and **Read only** (still proposed): the **lowest** `autonomy` — *Ask before
///   acting*, not *Don't ask*.
///
/// Either way a mode that declares no `autonomy` comes last, then the harness default wins, then
/// the first listed. Nothing here names a provider or a mode id (invariant 4).
pub fn mode_in<'a>(modes: &'a [ModeInfo], wanted: &ModeTier) -> Option<&'a ModeInfo> {
    if matches!(wanted, ModeTier::Other(_)) {
        return None;
    }
    if *wanted == ModeTier::FullAccess {
        return modes.iter().enumerate().filter(|(_, m)| m.never_asks()).min_by_key(|(i, m)| (!m.is_default, *i)).map(|(_, m)| m);
    }
    let highest = *wanted == ModeTier::Auto;
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.tier.as_ref() == Some(wanted) && !m.never_asks() && !m.skips_approvals)
        .min_by_key(|(i, m)| {
            // Smaller is preferred: the autonomy order the tier asks for, unknown autonomy last.
            let level = m.autonomy_rank().map_or(i32::MAX, |a| if highest { -i32::from(a) } else { i32::from(a) });
            (level, !m.is_default, *i)
        })
        .map(|(_, m)| m)
}

/// What a draft starts in when the user has not chosen a mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftStart {
    /// The mode to send on `thread/start`; `None`: the harness's own default.
    pub mode: Option<ModeId>,
    /// "Claude Code has no Auto mode: it starts in its default mode." — only when the
    /// default tier could not be honoured.
    pub note: Option<String>,
}

/// A draft's start mode under the project's `tier`, on `provider`. `None` when the project has no
/// default (or the provider offers no modes to choose from, as the mode control then shows none).
pub fn draft_start(provider: &ProviderDescriptor, tier: &ProjectDefaultTier) -> Option<DraftStart> {
    draft_start_in(provider, &wanted(tier)?)
}

/// A draft's start mode under a default `tier` (its target's or its project's), on `provider`.
pub fn draft_start_in(provider: &ProviderDescriptor, tier: &ModeTier) -> Option<DraftStart> {
    if matches!(tier, ModeTier::Other(_)) {
        return None;
    }
    if !provider.capabilities.contains(&Capability::Modes) || provider.modes.is_empty() {
        return None;
    }
    Some(match mode_in(&provider.modes, tier) {
        Some(m) => DraftStart { mode: Some(m.id.clone()), note: None },
        None => DraftStart {
            mode: None,
            note: Some(format!(
                "{} has no {} mode: this thread starts in its default mode.",
                provider.display_name,
                tier_word(tier)
            )),
        },
    })
}

/// The default tier of the target a draft is on, when it has one (target-default-tier).
pub fn target_tier(state: &AppState, draft: &NewThreadDraft) -> Option<ModeTier> {
    state.target(draft.target.as_ref()?)?.entry.default_tier.as_ref()?.mode_tier()
}

/// The default tier a draft starts in: its target's when the target has one (the owner's
/// decision, 2026-12-17: the target wins), else its project's (P628).
pub fn draft_tier(state: &AppState, draft: &NewThreadDraft) -> Option<ModeTier> {
    target_tier(state, draft).or_else(|| {
        let project = state.projects.iter().find(|p| Some(&p.id) == draft.project.as_ref())?;
        wanted(project.default_tier.as_ref()?)
    })
}

/// The draft's instance: the one chosen, else the first ready one on its target (as the control
/// row and the send path pick it).
fn draft_provider<'a>(state: &'a AppState, draft: &NewThreadDraft) -> Option<&'a ProviderDescriptor> {
    let target = state.target(draft.target.as_ref()?)?;
    let instance = draft.instance.clone().or_else(|| {
        target.providers.iter().find(|p| p.status == hird_protocol::ProviderStatus::Ready).map(|p| p.instance.clone())
    })?;
    target.provider(&instance)
}

/// The mode a draft is sent with: the one the user chose, else its default tier's
/// ([`draft_tier`]).
pub fn draft_mode(state: &AppState, draft: &NewThreadDraft) -> Option<ModeId> {
    if draft.mode.is_some() {
        return draft.mode.clone();
    }
    let tier = draft_tier(state, draft)?;
    draft_start_in(draft_provider(state, draft)?, &tier)?.mode
}

/// The default tier a schedule saved from a draft runs in: as [`draft_tier`], except that a
/// target's Full access default is not carried into a schedule (N37: a schedule never runs in a
/// mode that never asks); the project's default applies instead.
pub fn schedule_tier(state: &AppState, draft: &NewThreadDraft) -> Option<ModeTier> {
    target_tier(state, draft).filter(|t| *t != ModeTier::FullAccess).or_else(|| {
        let project = state.projects.iter().find(|p| Some(&p.id) == draft.project.as_ref())?;
        wanted(project.default_tier.as_ref()?)
    })
}

/// The default tier a draft's control row shows: a schedule draft's ([`schedule_tier`]) when it
/// is one, so the row shows the mode the schedule saves; else [`draft_tier`].
pub fn row_tier(state: &AppState, draft: &NewThreadDraft) -> Option<ModeTier> {
    if draft.schedule.is_some() { schedule_tier(state, draft) } else { draft_tier(state, draft) }
}

/// The mode a schedule saved from a draft runs in: the one chosen, else [`schedule_tier`]'s.
pub fn scheduled_mode(state: &AppState, draft: &NewThreadDraft) -> Option<ModeId> {
    if draft.mode.is_some() {
        return draft.mode.clone();
    }
    let tier = schedule_tier(state, draft)?;
    draft_start_in(draft_provider(state, draft)?, &tier)?.mode
}
