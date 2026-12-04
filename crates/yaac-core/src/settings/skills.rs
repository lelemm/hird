//! Shared metadata and actions for the hub-owned skill catalogue.

use serde::Serialize;
use yaac_protocol::CatalogSkillInfo;
pub use yaac_protocol::validate_catalog_description;

use crate::dialog_view::{Action, Block, DialogView, DialogWidth, Span};

pub const GUIDANCE: &str = "Use a yaac. skill ID in chat to load it on the agent’s target. Enable automatic use if the model should also consider it when relevant.";

pub const CATALOG: &str = "Skill catalog";
pub const NEW_SKILL: &str = "New skill";
pub const EDIT_SKILL: &str = "Edit skill";
pub const SAVE_SKILL: &str = "Save skill";
pub const CLOSE_EDITOR: &str = "Close editor";
pub const REMOVE_SKILL: &str = "Remove…";
pub const OPEN_SKILL: &str = "Edit";
pub const ACTIVATION: &str = "Activation";
pub const HEADER_CONTROLS: [(&str, &str); 3] = [
    ("new", NEW_SKILL), ("import", "Import folder…"), ("refresh", "Refresh"),
];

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
