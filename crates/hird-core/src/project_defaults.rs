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
pub const NOTE: &str = "Full access is not offered: a mode that never asks is confirmed on each thread.";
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

fn tier_word(tier: &ProjectDefaultTier) -> &'static str {
    match tier {
        ProjectDefaultTier::Ask => "Ask",
        ProjectDefaultTier::Auto => "Auto",
        _ => "harness default",
    }
}

/// The mode of `tier` a new thread starts in, from the modes its provider declares.
///
/// Only a mode the provider places in exactly that tier counts (never one without a tier, and
/// never one that never asks or that its provider marks `skipsApprovals`, whatever its tier).
/// Among several (P649):
/// - **Auto** (owner's decision, 2026-12-12): the **highest** `autonomy` the provider declares —
///   judged over workspace over edits — so Claude Code starts in its classifier *Auto*, not
///   *Accept edits*. A harness that does not offer that mode (hirdd lists Claude Code's *Auto*
///   only when the account has it) starts in the next one down.
/// - **Ask** (still proposed): the **lowest** `autonomy` — *Ask before acting*, not *Don't ask*.
///
/// Either way a mode that declares no `autonomy` comes last, then the harness default wins, then
/// the first listed. Nothing here names a provider or a mode id (invariant 4).
pub fn mode_for<'a>(modes: &'a [ModeInfo], tier: &ProjectDefaultTier) -> Option<&'a ModeInfo> {
    let wanted = wanted(tier)?;
    let highest = wanted == ModeTier::Auto;
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.tier.as_ref() == Some(&wanted) && !m.never_asks() && !m.skips_approvals)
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
    /// project's tier could not be honoured.
    pub note: Option<String>,
}

/// A draft's start mode under the project's `tier`, on `provider`. `None` when the project has no
/// default (or the provider offers no modes to choose from, as the mode control then shows none).
pub fn draft_start(provider: &ProviderDescriptor, tier: &ProjectDefaultTier) -> Option<DraftStart> {
    wanted(tier)?;
    if !provider.capabilities.contains(&Capability::Modes) || provider.modes.is_empty() {
        return None;
    }
    Some(match mode_for(&provider.modes, tier) {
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

/// The tier of the project a draft is in, when that project has one.
pub fn draft_tier<'a>(state: &'a AppState, draft: &NewThreadDraft) -> Option<&'a ProjectDefaultTier> {
    let project = state.projects.iter().find(|p| Some(&p.id) == draft.project.as_ref())?;
    project.default_tier.as_ref().filter(|t| wanted(t).is_some())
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

/// The mode a draft is sent with: the one the user chose, else its project's default tier's.
pub fn draft_mode(state: &AppState, draft: &NewThreadDraft) -> Option<ModeId> {
    if draft.mode.is_some() {
        return draft.mode.clone();
    }
    let tier = draft_tier(state, draft)?;
    draft_start(draft_provider(state, draft)?, tier)?.mode
}
