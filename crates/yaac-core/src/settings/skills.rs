//! Shared metadata and actions for the hub-owned skill catalogue.

use serde::Serialize;
use yaac_protocol::CatalogSkillInfo;
pub use yaac_protocol::validate_catalog_description;

use crate::design::{control, radius, row, space};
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

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RowColumn {
    Name,
    Gap,
    Status,
    Action,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowLayout {
    pub columns: [RowColumn; 5],
    pub column_gap: f32,
    pub before_guidance: f32,
    pub after_guidance: f32,
    pub height: f32,
    pub pad_y: f32,
    pub name_line_height: f32,
    pub status_sample: &'static str,
}

pub const SKILL_ROW_LAYOUT: RowLayout = RowLayout {
    columns: [RowColumn::Name, RowColumn::Gap, RowColumn::Status, RowColumn::Gap, RowColumn::Action],
    column_gap: crate::design::space::L,
    before_guidance: crate::design::space::S,
    after_guidance: crate::design::space::S,
    height: crate::design::row::TWO,
    pad_y: crate::design::row::PAD_Y,
    name_line_height: crate::design::text::UI.line,
    status_sample: mode(true),
};

impl RowLayout {
    pub fn column_right_edges(self, right: f32, status_width: f32, action_width: f32) -> (f32, f32) {
        let status_right = right - action_width - self.column_gap;
        let name_right = status_right - status_width - self.column_gap;
        (name_right, status_right)
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorField {
    pub id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub lines: u32,
    pub height: f32,
    pub pad_y: f32,
    pub wrap_single_line: bool,
}

impl EditorField {
    const fn new(id: &'static str, label: &'static str, placeholder: &'static str, lines: u32, wrap_single_line: bool) -> Self {
        Self {
            id, label, placeholder, lines, wrap_single_line,
            height: control::field_height(lines),
            pad_y: if lines == 1 { control::INPUT_PAD_Y } else { space::M },
        }
    }
}

pub const SKILL_ID: EditorField = EditorField::new("skillId", "Skill ID", "yaac.my-skill", 1, false);
pub const DESCRIPTION: EditorField = EditorField::new("description", "Description", "", 3, true);
pub const MARKDOWN: EditorField = EditorField::new("markdown", "SKILL.md", "", 5, false);
pub const ACTIVATION_ANCHOR: &str = "settings.row.skillActivation.choice";

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorLayout {
    pub panel_gap: f32,
    pub panel_padding: f32,
    pub radius: f32,
    pub field_gap: f32,
    pub label_gap: f32,
    pub input_pad_x: f32,
    pub activation_height: f32,
    pub choice_padding: f32,
    pub choice_text_max: f32,
    pub summary_gap: f32,
    pub actions_gap: f32,
    pub action_spacing: f32,
    pub reveal_bottom_inset: f32,
}

pub const EDITOR_LAYOUT: EditorLayout = EditorLayout {
    panel_gap: space::L,
    panel_padding: space::L,
    radius: radius::CARD,
    field_gap: space::L,
    label_gap: space::LABEL_GAP,
    input_pad_x: control::INPUT_PAD_X,
    activation_height: row::ONE,
    choice_padding: space::S,
    choice_text_max: crate::design::settings::CHOICE_MAX,
    summary_gap: space::XS,
    actions_gap: space::XL,
    action_spacing: space::ITEM_GAP_X,
    reveal_bottom_inset: space::ITEM_GAP_Y,
};

pub fn file_summary(count: usize) -> String {
    format!("{count} supporting files")
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row<'a> {
    pub id: &'a str,
    pub description: &'a str,
    pub mode: &'static str,
    pub unavailable: Option<&'static str>,
}

pub const fn mode(automatic: bool) -> &'static str {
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
