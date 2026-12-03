//! Desktop preference pages with the same section and row vocabulary in both renderers.

use serde::Serialize;
use yaac_protocol::attach::{NotificationSettings, NotificationSound};

use crate::display::{self, Built, DisplayFile, Host, InUse, Renderer};
use crate::prefs::TerminalPrefs;
use crate::voice_language;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingId {
    DesktopRequests,
    IncludeQuestions,
    PlaySound,
    NotificationSound,
    Tray,
    VoiceLanguage,
    Renderer,
    RendererInUse,
    RetryRenderer,
    CopyOnSelect,
    CtrlVToShell,
    ConfirmMultilinePaste,
}

impl SettingId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DesktopRequests => "desktopRequests",
            Self::IncludeQuestions => "includeQuestions",
            Self::PlaySound => "playSound",
            Self::NotificationSound => "notificationSound",
            Self::Tray => "tray",
            Self::VoiceLanguage => "voiceLanguage",
            Self::Renderer => "renderer",
            Self::RendererInUse => "rendererInUse",
            Self::RetryRenderer => "retryRenderer",
            Self::CopyOnSelect => "copyOnSelect",
            Self::CtrlVToShell => "ctrlVToShell",
            Self::ConfirmMultilinePaste => "confirmMultilinePaste",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
    /// A readable name when the configured font is missing glyphs for the native label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_label: Option<String>,
}

impl ChoiceOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            fallback_label: None,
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
    Action {
        label: &'static str,
    },
    ReadOnly,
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

    fn with_caption(mut self, caption: impl Into<String>) -> Self {
        self.caption = Some(caption.into());
        self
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

pub const DEVICE_LANGUAGE: &str = "device";

fn voice_fallback_label(tag: &str) -> Option<&'static str> {
    match tag {
        "ar" => Some("Arabic"),
        "hi-IN" => Some("Hindi"),
        "ja-JP" => Some("Japanese"),
        "ko-KR" => Some("Korean"),
        "zh-CN" => Some("Chinese (Simplified)"),
        "zh-TW" => Some("Chinese (Traditional)"),
        _ => None,
    }
}

#[derive(Debug)]
pub struct WindowInput<'a> {
    pub host: Host,
    pub built: Built,
    pub tray_supported: bool,
    pub tray_on_close: bool,
    pub voice_language: &'a str,
    pub device_language: Option<&'a str>,
    pub display: &'a DisplayFile,
    pub in_use: &'a InUse,
    pub started_with: Renderer,
}

pub fn window(input: WindowInput<'_>) -> PreferencesPage {
    let tray = Row {
        id: SettingId::Tray,
        name: "Keep running in the tray when closed",
        caption: Some(
            if input.tray_supported {
                "Reopen from the tray icon. Its menu has Quit. The hub keeps running either way."
            } else {
                "Closing quits the window. The hub keeps running."
            }
            .into(),
        ),
        control: Control::Toggle {
            on: input.tray_supported && input.tray_on_close,
            disabled: (!input.tray_supported).then_some("The system tray is available on Windows."),
        },
    };

    let same_as_device = input.device_language.map_or_else(
        || voice_language::SAME_AS_DEVICE.to_owned(),
        |tag| {
            format!(
                "{} ({})",
                voice_language::SAME_AS_DEVICE,
                voice_language::label(tag)
            )
        },
    );
    let mut device = ChoiceOption::new(DEVICE_LANGUAGE, &same_as_device);
    device.fallback_label = input
        .device_language
        .and_then(voice_fallback_label)
        .map(|name| format!("{} ({name})", voice_language::SAME_AS_DEVICE));
    let mut languages = vec![device];
    languages.extend(
        voice_language::CHOICES
            .iter()
            .map(|&(tag, label)| ChoiceOption {
                id: tag.into(),
                label: label.into(),
                fallback_label: voice_fallback_label(tag).map(str::to_owned),
            }),
    );
    let language = input.voice_language;
    let (selected, label) = if language.is_empty() {
        (DEVICE_LANGUAGE, same_as_device.as_str())
    } else {
        (language, voice_language::label(language))
    };
    let voice_caption = if languages.iter().any(|option| option.id == selected) {
        "Used in calls and dictation. Code identifiers stay as they are."
    } else {
        "This language is no longer offered. Choose another or follow this device."
    };
    let voice = Row::choice(
        SettingId::VoiceLanguage,
        "Voice call language",
        Choice::new(selected, label, languages),
    )
    .with_caption(voice_caption);

    let current = input.display.renderer;
    let choices = display::offered(input.host, input.built);
    let renderer_caption = if !choices.contains(&current) {
        "This renderer is no longer offered on this device."
    } else if current != input.started_with {
        "Applies when YAAC starts again."
    } else {
        "Applies on restart. YAAC falls back to software rendering if the renderer cannot start."
    };
    let renderer = Row::choice(
        SettingId::Renderer,
        "Renderer",
        Choice::new(
            current.id(),
            current.label(input.host),
            choices
                .into_iter()
                .map(|option| ChoiceOption::new(option.id(), option.label(input.host)))
                .collect(),
        ),
    )
    .with_caption(renderer_caption);
    let in_use = Row {
        id: SettingId::RendererInUse,
        name: "Renderer in use",
        caption: Some(display::in_use_description(input.in_use, input.host)),
        control: Control::ReadOnly,
    };
    let mut display = vec![renderer, in_use];
    if let Some(crashed) = input.display.crashed {
        display.push(Row {
            id: SettingId::RetryRenderer,
            name: "Preferred renderer",
            caption: Some(format!(
                "{} is skipped until you try it again.",
                crashed.label(input.host)
            )),
            control: Control::Action {
                label: "Try it again",
            },
        });
    }

    PreferencesPage {
        title: "Window",
        sections: vec![
            Section {
                id: "closing",
                title: "Closing the window",
                rows: vec![tray],
            },
            Section {
                id: "voice",
                title: "Voice",
                rows: vec![voice],
            },
            Section {
                id: "display",
                title: "Display",
                rows: display,
            },
        ],
    }
}

pub fn terminal(prefs: TerminalPrefs) -> PreferencesPage {
    PreferencesPage {
        title: "Terminal",
        sections: vec![Section {
            id: "clipboard",
            title: "Clipboard",
            rows: vec![
                Row::toggle(
                    SettingId::CopyOnSelect,
                    "Copy on select",
                    prefs.copy_on_select,
                )
                .with_caption("Selecting terminal text copies it immediately."),
                Row::toggle(
                    SettingId::CtrlVToShell,
                    "Ctrl+V goes to the shell",
                    prefs.ctrl_v_to_shell,
                )
                .with_caption("Paste with Ctrl+Shift+V or right-click."),
                Row::toggle(
                    SettingId::ConfirmMultilinePaste,
                    "Ask before pasting several lines",
                    prefs.confirm_multiline_paste,
                )
                .with_caption("Applies when the shell runs each pasted line as it arrives."),
            ],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_choices_keep_unoffered_values_and_expose_retry_and_tray_reason() {
        let display = DisplayFile {
            renderer: Renderer::WindowsWpf,
            crashed: Some(Renderer::Glow),
            ..Default::default()
        };
        let in_use = InUse {
            renderer: Renderer::Software,
            software: true,
            ..Default::default()
        };
        let page = window(WindowInput {
            host: Host::Unix,
            built: Built {
                glow: true,
                wgpu: true,
                wpf: false,
            },
            tray_supported: false,
            tray_on_close: true,
            voice_language: "eo",
            device_language: Some("en-GB"),
            display: &display,
            in_use: &in_use,
            started_with: Renderer::Auto,
        });
        let tray = &page.sections[0].rows[0];
        assert!(matches!(
            tray.control,
            Control::Toggle {
                on: false,
                disabled: Some(_)
            }
        ));
        let voice = &page.sections[1].rows[0];
        let Control::Choice(language) = &voice.control else {
            panic!("voice choice")
        };
        assert_eq!(language.selected, "eo");
        assert_eq!(language.label, "eo");
        assert!(!language.options.iter().any(|option| option.id == "eo"));
        let japanese = language
            .options
            .iter()
            .find(|option| option.id == "ja-JP")
            .unwrap();
        assert_eq!(japanese.label, "日本語");
        assert_eq!(japanese.fallback_label.as_deref(), Some("Japanese"));
        assert!(
            voice
                .caption
                .as_deref()
                .unwrap()
                .contains("no longer offered")
        );
        assert_eq!(
            language.options[0].label,
            "Same as this device (English (United Kingdom))"
        );

        let rows = &page.sections[2].rows;
        let Control::Choice(renderer) = &rows[0].control else {
            panic!("renderer choice")
        };
        assert_eq!(renderer.label, "Windows WPF");
        assert!(
            !renderer
                .options
                .iter()
                .any(|option| option.id == "windows-wpf")
        );
        assert!(
            rows[0]
                .caption
                .as_deref()
                .unwrap()
                .contains("no longer offered")
        );
        assert!(rows[1].caption.as_deref().unwrap().contains("software"));
        assert_eq!(rows[2].id, SettingId::RetryRenderer);
    }

    #[test]
    fn terminal_uses_the_persisted_preferences_and_has_only_clipboard_controls() {
        let prefs = TerminalPrefs {
            copy_on_select: true,
            ctrl_v_to_shell: true,
            confirm_multiline_paste: false,
            panel_share: 0.6,
        };
        let page = terminal(prefs);
        let rows = &page.sections[0].rows;
        assert_eq!(rows.len(), 3);
        for (row, expected) in rows.iter().zip([true, true, false]) {
            assert!(
                matches!(row.control, Control::Toggle { on, disabled: None } if on == expected)
            );
            assert!(row.caption.is_some());
        }
    }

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
