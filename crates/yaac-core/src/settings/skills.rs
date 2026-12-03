//! Shared metadata and actions for the hub-owned skill catalogue.

use serde::Serialize;
use yaac_protocol::CatalogSkillInfo;

use crate::dialog_view::{Action, Block, DialogView, DialogWidth, Span};

/// Error shown beside the catalogue description field.
pub fn description_error(description: &str) -> Option<&'static str> {
    (!valid_description(description)).then_some("Enter a description of 1–240 bytes on one line.")
}

// Mirrors the hub's catalogue rule while the preview keeps release 1083's hub and protocol
// byte for byte. Use the shared protocol validator when the redesign lands on main.
fn valid_description(description: &str) -> bool {
    !description.trim().is_empty()
        && description.len() <= 240
        && !description.chars().any(char::is_control)
}

pub const GUIDANCE: &str = "Use a yaac. skill ID in chat to load it on the agent’s target. Enable automatic use if the model should also consider it when relevant.";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row<'a> {
    pub id: &'a str,
    pub description: &'a str,
    pub mode: &'static str,
    pub unavailable: Option<&'static str>,
}

pub fn mode(automatic: bool) -> &'static str {
    if automatic {
        "Auto when relevant"
    } else {
        "Manual"
    }
}

pub fn unavailable(attached: bool, busy: bool) -> Option<&'static str> {
    if !attached {
        Some("Connect to a hub to use the skill catalogue.")
    } else if busy {
        Some("Wait for the current skill operation to finish.")
    } else {
        None
    }
}

pub fn rows<'a>(skills: &'a [CatalogSkillInfo], unavailable: Option<&'static str>) -> Vec<Row<'a>> {
    skills
        .iter()
        .map(|skill| Row {
            id: &skill.id,
            description: &skill.description,
            mode: mode(skill.automatic),
            unavailable,
        })
        .collect()
}

pub fn remove_dialog(skill: &str, unavailable: Option<&str>) -> DialogView {
    let mut view = DialogView::new("removeSkill", "Remove skill?", DialogWidth::Confirm);
    view.body.push(Block::Prose {
        spans: vec![Span {
            text: format!("Remove {skill} from the hub’s skill catalogue?"),
            bold: false,
        }],
    });
    view.actions
        .push(Action::danger("remove", "Remove skill").disabled(unavailable));
    view.actions.push(Action::cancel());
    view
}
