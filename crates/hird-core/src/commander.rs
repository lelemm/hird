//! The renderable Commander catalogue and choice lists (D130).
//!
//! The command table decides availability and search order. This view adds the display copy
//! and semantic ids, while keeping the source row index for dispatch against that same list.

use serde::{Deserialize, Serialize};

use crate::commands::{self, Avail, Bindings, Cmd, ListRow, StepItem, StepValue};

/// One result from the command table.
#[derive(Debug)]
pub enum Row {
    /// A command in the root catalogue.
    Cmd(ListRow),
    /// A choice in a command's step.
    Step(StepItem),
}

/// The contents of one Commander level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// The sub-mode label, when choosing an argument.
    pub chip: Option<String>,
    /// Placeholder for the query field.
    pub placeholder: String,
    /// Copy shown when no entries match.
    pub empty: String,
    /// Whether the unfiltered level reserves a slot for current choices.
    pub leading_check: bool,
    /// Sections and items in display order.
    pub entries: Vec<Entry>,
}

impl View {
    /// The cursor starts on the current enabled choice in an unfiltered step,
    /// or on the first enabled result when no current choice takes precedence.
    pub fn initial_entry(&self, query: &str) -> Option<usize> {
        let enabled = self.entries.iter().enumerate().filter(|(_, entry)| {
            matches!(entry, Entry::Item { reason: None, .. })
        });
        if self.chip.is_some() && query.is_empty()
            && let Some((index, _)) = enabled.clone().find(|(_, entry)| {
                matches!(entry, Entry::Item { checked: Some(true), .. })
            })
        {
            return Some(index);
        }
        enabled.map(|(index, _)| index).next()
    }
}

/// A caption header or an actionable row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Entry {
    /// A section of the root catalogue.
    Section {
        /// Suffix of `menu.header.commander`.
        id: String,
        /// Caption.
        label: String,
    },
    /// A command or an argument, including disabled options.
    Item {
        /// Command id or a semantic id scoped to the step. Suffix of `menu.item`.
        id: String,
        /// Index into the results from which this view was built.
        index: usize,
        /// Primary line.
        label: String,
        /// Secondary line, including the reason when disabled.
        detail: Option<String>,
        /// Right-aligned shortcut or default marker.
        trailing: Option<String>,
        /// A toggle value or current choice, if applicable.
        checked: Option<bool>,
        /// Why the item cannot be activated.
        reason: Option<String>,
    },
}

/// Build a view from the current level and its filtered results.
pub fn view(step: Option<Cmd>, rows: &[Row], bindings: &Bindings, leading_check: bool) -> View {
    let mut entries = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        match row {
            Row::Cmd(row) => {
                let def = commands::def_of(row.cmd);
                if let Some(label) = row.heading {
                    let id = if label == commands::RECENT_HEADING { "recent" } else { def.group.id() };
                    entries.push(Entry::Section { id: id.to_owned(), label: label.to_owned() });
                }
                let reason = match &row.avail {
                    Avail::Disabled(why) => Some(why.clone()),
                    _ => None,
                };
                let key = bindings.label(row.cmd);
                entries.push(Entry::Item {
                    id: def.id.to_owned(),
                    index,
                    label: row.name.clone(),
                    detail: Some(reason.clone().unwrap_or_else(|| def.explain.to_owned())),
                    trailing: (!key.is_empty()).then_some(key),
                    checked: row.checked,
                    reason,
                });
            }
            Row::Step(row) => {
                let scope = step.map_or("commander", |cmd| commands::def_of(cmd).id);
                entries.push(Entry::Item {
                    id: format!("{scope}.{}", choice_id(&row.value)),
                    index,
                    label: row.label.clone(),
                    detail: row.reason.clone().or_else(|| row.detail.clone()),
                    trailing: row.trailing.clone(),
                    checked: choice_checked(step, row),
                    reason: row.reason.clone(),
                });
            }
        }
    }
    View {
        chip: step.map(|cmd| commands::def_of(cmd).name.trim_end_matches('…').to_owned()),
        placeholder: if step.is_some() { "Choose…" } else { "Type a command…" }.to_owned(),
        empty: if step.is_some() { "Nothing to choose here." } else { "No command matches." }.to_owned(),
        leading_check,
        entries,
    }
}

/// Whether the root catalogue reserves the leading slot, independently of its query.
pub fn catalogue_checks(ctx: &commands::Ctx<'_>) -> bool {
    commands::COMMANDS.iter().any(|def| {
        commands::checked(def.cmd, ctx).is_some() && commands::availability(def.cmd, ctx) != Avail::Hidden
    })
}

/// Whether a choice in a Commander level can carry the current-choice check.
pub fn choice_checked(step: Option<Cmd>, row: &StepItem) -> Option<bool> {
    match row.value {
        StepValue::Thread(_) if step == Some(Cmd::FindThread) => Some(row.current),
        StepValue::Model(..) | StepValue::Effort(_) | StepValue::Mode(_) | StepValue::Agents(_)
        | StepValue::MoveTo(_) | StepValue::Order(_) | StepValue::Grouping(_) | StepValue::Theme(_)
        | StepValue::TargetEnabled(..) => Some(row.current),
        _ => None,
    }
}

/// The secondary line for a history choice.
pub fn history_detail(forward: bool, detail: Option<&str>) -> String {
    let direction = if forward { "Forward" } else { "Back" };
    detail.map_or_else(|| direction.to_owned(), |detail| format!("{direction} · {detail}"))
}

fn part(id: &str) -> String {
    id.replace('%', "%25").replace('/', "%2F")
}

fn choice_id(value: &StepValue) -> String {
    match value {
        StepValue::Thread(k) => format!("{}/{}", part(k.target.as_str()), part(k.thread.as_str())),
        StepValue::Nav(n) => n.to_string(),
        StepValue::Page(p) => format!("{p:?}").to_lowercase(),
        StepValue::Model(instance, model) if model.as_str().is_empty() => format!("{}/provider", part(instance.as_str())),
        StepValue::Model(instance, model) => format!("{}/model/{}", part(instance.as_str()), part(model.as_str())),
        StepValue::Effort(e) => part(e.as_str()),
        StepValue::Mode(m) => part(m.as_str()),
        StepValue::Agents(p) => format!("{p:?}").to_lowercase(),
        StepValue::MuteFor(Some(seconds)) => seconds.to_string(),
        StepValue::MuteFor(None) => "until-unmuted".to_owned(),
        StepValue::MuteDate => "until-date".to_owned(),
        StepValue::MoveTo(dest) => match &dest.worktree {
            Some(root) => format!("{}/{}", part(&dest.project), part(root)),
            None => part(&dest.project),
        },
        StepValue::Order(o) => format!("{o:?}").to_lowercase(),
        StepValue::Grouping(field) => format!("{field:?}").to_lowercase(),
        StepValue::DiscoveredSessions(section) => part(section),
        StepValue::Theme(t) => t.id().to_owned(),
        StepValue::Retry(t) | StepValue::TargetEnabled(t, _) | StepValue::Refresh(t) => part(t.as_str()),
        StepValue::Shell(path, _) => part(path),
        StepValue::TargetBrowser(pairing) => part(pairing),
    }
}
