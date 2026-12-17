//! A target's default permission tier (target-default-tier, proposed; docs/07-ui.md#targets):
//! the tier new threads on that target start in. Settings → Targets → a row's **Defaults…**
//! sets it; the row's caption begins *Starts in Auto*; a draft on the target starts in a mode of
//! that tier, and its mode control can still change it. The target's default wins over its
//! project's (P628; the owner's decision, 2026-12-17).
//!
//! Unlike a project's, a target's default may be **Full access** (the owner's decision,
//! 2026-12-17): the user confirms it once, when saving it, in a confirmation that names the
//! target; after that its new threads start in the never-ask mode without asking again. A worker
//! started by an agent never gets it (it starts on its own machine, N8), and a schedule never
//! does (N37): [`crate::project_defaults::scheduled_mode`].
//!
//! Everything here is by tier (P437), never by provider kind or mode id (invariant 4), and the
//! one descriptor serves the egui plate and Android's panel alike.

use hird_protocol::TargetId;
use hird_protocol::attach::TargetDefaultTier;

use crate::state::AppState;

/// The plate's title.
pub const TITLE: &str = "Target defaults";
/// The row action that opens it.
pub const MENU_ITEM: &str = "Defaults…";
/// The plate's one field.
pub const FIELD: &str = "New threads start in";
/// Under the choices.
pub const NOTE: &str = "A thread's mode control can still change it. This target's default wins over its project's.";
/// The plate's submit button.
pub const SAVE: &str = "Save";
/// The Full access confirmation's button.
pub const CONFIRM_FULL_ACCESS: &str = "Use Full access";

/// One choice on the plate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierOption {
    /// The value sent in `hub/targets/update`.
    pub tier: TargetDefaultTier,
    /// "Harness default", "Read only", "Ask", "Auto", "Full access".
    pub label: &'static str,
    /// One line under it.
    pub detail: &'static str,
    /// A stable id for anchors, commands and tests.
    pub key: &'static str,
}

/// The five choices, least permissive first after the harness default.
pub fn options() -> Vec<TierOption> {
    vec![
        TierOption { tier: TargetDefaultTier::HarnessDefault, label: "Harness default", key: "harnessDefault",
            detail: "Each harness starts in its own default mode, or the project's default when it has one." },
        TierOption { tier: TargetDefaultTier::ReadOnly, label: "Read only", key: "readOnly",
            detail: "It reads, plans and answers; it changes nothing." },
        TierOption { tier: TargetDefaultTier::Ask, label: "Ask", key: "ask",
            detail: "Anything that changes something asks first." },
        TierOption { tier: TargetDefaultTier::Auto, label: "Auto", key: "auto",
            detail: "Some changes proceed (or the harness judges each action) and the rest asks." },
        TierOption { tier: TargetDefaultTier::FullAccess, label: "Full access", key: "fullAccess",
            detail: "It never asks: every edit and command runs. You confirm it once, here." },
    ]
}

/// The option for `key`.
pub fn option(key: &str) -> Option<TierOption> {
    options().into_iter().find(|o| o.key == key)
}

/// The stored tier as the plate reads it: one this build does not know counts as the harness
/// default, never as a more permissive tier.
pub fn known(tier: Option<&TargetDefaultTier>) -> TargetDefaultTier {
    match tier {
        Some(t) if !matches!(t, TargetDefaultTier::Other(_)) => t.clone(),
        _ => TargetDefaultTier::HarnessDefault,
    }
}

/// The target's stored default, or `None` when its hub cannot keep one (an older hub: the entry
/// carries no `defaultTier`), which then has no **Defaults…** action.
pub fn current(state: &AppState, target: &TargetId) -> Option<TargetDefaultTier> {
    Some(known(Some(state.target(target)?.entry.default_tier.as_ref()?)))
}

/// The row's caption part: *Starts in Auto*; nothing for the harness default.
pub fn status(tier: &TargetDefaultTier) -> Option<String> {
    let o = options().into_iter().find(|o| &o.tier == tier && o.tier != TargetDefaultTier::HarnessDefault)?;
    Some(format!("Starts in {}", o.label))
}

/// The Full access confirmation: what is granted, and where.
pub fn confirm_title(target_name: &str) -> String {
    format!("Start new threads on {target_name} in Full access?")
}

/// Its body.
pub fn confirm_body(target_name: &str) -> String {
    format!(
        "Every new thread you start on {target_name} will run edits and commands without asking. \
         This is asked once, now, not for each thread. Workers started by agents and schedules \
         keep their own modes. You can change it here at any time."
    )
}

/// The Defaults plate in progress, shared by egui and the view controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plate {
    /// Whose default.
    pub target: TargetId,
    /// The choice shown (a key from [`options`]).
    pub key: &'static str,
    /// The Full access confirmation is open.
    pub confirming: bool,
    /// A save's error.
    pub error: Option<String>,
}

impl Plate {
    /// Open on `target` with its stored tier, or `None` when its hub cannot keep one.
    pub fn open(state: &AppState, target: &TargetId) -> Option<Self> {
        let tier = current(state, target)?;
        let key = options().into_iter().find(|o| o.tier == tier).map_or("harnessDefault", |o| o.key);
        Some(Self { target: target.clone(), key, confirming: false, error: None })
    }

    /// Why Save is unavailable, if it is.
    pub fn save_blocked(&self, state: &AppState) -> Option<&'static str> {
        let stored = current(state, &self.target)?;
        option(self.key).is_some_and(|o| o.tier == stored).then_some("Nothing changed")
    }

    /// Whether saving the chosen tier needs the Full access confirmation first.
    pub fn needs_confirmation(&self) -> bool {
        self.key == "fullAccess"
    }
}
