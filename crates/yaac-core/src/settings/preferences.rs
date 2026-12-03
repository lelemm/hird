//! Desktop preference pages with the same section and row vocabulary in both renderers.

use serde::Serialize;
use yaac_protocol::attach::{NotificationSettings, NotificationSound};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingId {
    DesktopRequests,
    IncludeQuestions,
    PlaySound,
    NotificationSound,
}

impl SettingId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DesktopRequests => "desktopRequests",
            Self::IncludeQuestions => "includeQuestions",
            Self::PlaySound => "playSound",
            Self::NotificationSound => "notificationSound",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
}

impl ChoiceOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub selected: String,
    pub label: String,
    pub options: Vec<ChoiceOption>,
}

impl Choice {
    fn new(
        selected: impl Into<String>,
        label: impl Into<String>,
        options: Vec<ChoiceOption>,
    ) -> Self {
        Self {
            selected: selected.into(),
            label: label.into(),
            options,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Control {
    Toggle {
        on: bool,
        disabled: Option<&'static str>,
    },
    Choice(Choice),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: SettingId,
    pub name: &'static str,
    pub caption: Option<String>,
    pub control: Control,
}

impl Row {
    fn toggle(id: SettingId, name: &'static str, on: bool) -> Self {
        Self {
            id,
            name,
            caption: None,
            control: Control::Toggle { on, disabled: None },
        }
    }

    fn choice(id: SettingId, name: &'static str, choice: Choice) -> Self {
        Self {
            id,
            name,
            caption: None,
            control: Control::Choice(choice),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub rows: Vec<Row>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreferencesPage {
    pub title: &'static str,
    pub sections: Vec<Section>,
}

pub fn notifications(prefs: NotificationSettings) -> PreferencesPage {
    let (selected, label) = match prefs.sound_choice {
        NotificationSound::Reminder => ("reminder", "Reminder"),
        NotificationSound::Default => ("default", "Default"),
    };
    let sound = Choice::new(
        selected,
        label,
        vec![
            ChoiceOption::new("reminder", "Reminder"),
            ChoiceOption::new("default", "Default"),
        ],
    );
    PreferencesPage {
        title: "Notifications",
        sections: vec![Section {
            id: "desktopRequests",
            title: "Desktop requests",
            rows: vec![
                Row::toggle(
                    SettingId::DesktopRequests,
                    "Show desktop request notifications",
                    prefs.enabled,
                ),
                Row::toggle(
                    SettingId::IncludeQuestions,
                    "Include questions",
                    prefs.include_questions,
                ),
                Row::toggle(SettingId::PlaySound, "Play a sound", prefs.sound),
                Row::choice(SettingId::NotificationSound, "Sound", sound),
            ],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_controls_keep_their_values_and_availability_when_the_master_is_off() {
        let page = notifications(NotificationSettings {
            enabled: false,
            include_questions: true,
            sound: false,
            sound_choice: NotificationSound::Default,
        });
        let json = serde_json::to_value(page).unwrap();
        let rows = json["sections"][0]["rows"].as_array().unwrap();
        assert_eq!(
            rows[0]["control"],
            serde_json::json!({"kind": "toggle", "on": false, "disabled": null})
        );
        assert_eq!(rows[1]["control"]["on"], true);
        assert_eq!(rows[1]["control"]["disabled"], serde_json::Value::Null);
        assert_eq!(rows[2]["control"]["on"], false);
        assert_eq!(rows[3]["control"]["selected"], "default");
        assert_eq!(rows[3]["control"]["options"].as_array().unwrap().len(), 2);
    }
}
