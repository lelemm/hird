//! Desktop preference pages with the same section and row vocabulary in both renderers.

use serde::Serialize;
use hird_protocol::attach::{NotificationSettings, NotificationSound};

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
    ApprovalMain,
    ApprovalFallback,
    ThemeMode,
    ChatAlignment,
    PillLimit,
    NormalFont,
    CodeFont,
    SkillActivation,
    ProviderTarget,
    ProviderKind,
    TransferTarget,
    SendKey,
    DiagnosticTarget,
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
            Self::ApprovalMain => "approvalMain",
            Self::ApprovalFallback => "approvalFallback",
            Self::ThemeMode => "themeMode",
            Self::ChatAlignment => "chatAlignment",
            Self::PillLimit => "pillLimit",
            Self::NormalFont => "normalFont",
            Self::CodeFont => "codeFont",
            Self::SkillActivation => "skillActivation",
            Self::ProviderTarget => "providerTarget",
            Self::ProviderKind => "providerKind",
            Self::TransferTarget => "transferTarget",
            Self::SendKey => "sendKey",
            Self::DiagnosticTarget => "diagnosticTarget",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
    /// The native label for accessibility and type-ahead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
}

impl ChoiceOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            native_label: None,
            disabled: None,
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
    pub(super) fn new(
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
    ReadOnly {
        value: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: SettingId,
    pub name: &'static str,
    pub caption: Option<String>,
    /// Why this remains editable but currently has no effect.
    pub inert: Option<&'static str>,
    pub control: Control,
}

impl Row {
    fn toggle(id: SettingId, name: &'static str, on: bool) -> Self {
        Self {
            id,
            name,
            caption: None,
            inert: None,
            control: Control::Toggle { on, disabled: None },
        }
    }

    fn with_caption(mut self, caption: impl Into<String>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    fn when_inert(mut self, reason: Option<&'static str>) -> Self {
        self.inert = reason;
        self
    }

    fn choice(id: SettingId, name: &'static str, choice: Choice) -> Self {
        Self {
            id,
            name,
            caption: None,
            inert: None,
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
    let master_off =
        (!prefs.enabled).then_some("Has no effect while desktop request notifications are off.");
    let sound_off =
        master_off.or((!prefs.sound).then_some("Has no effect while Play a sound is off."));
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
                )
                .when_inert(master_off),
                Row::toggle(SettingId::PlaySound, "Play a sound", prefs.sound)
                    .when_inert(master_off),
                Row::choice(SettingId::NotificationSound, "Sound", sound).when_inert(sound_off),
            ],
        }],
    }
}

pub const DEVICE_LANGUAGE: &str = "device";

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

/// English labels for the Settings picker. Other callers retain native names.
pub fn voice_language_label(tag: &str) -> &str {
    match tag {
        "pt-BR" => "Portuguese (Brazil)",
        "pt-PT" => "Portuguese (Portugal)",
        "es-ES" => "Spanish (Spain)",
        "es-419" => "Spanish (Latin America)",
        "fr-FR" => "French",
        "de-DE" => "German",
        "it-IT" => "Italian",
        "nl-NL" => "Dutch",
        "pl-PL" => "Polish",
        "ru-RU" => "Russian",
        "uk-UA" => "Ukrainian",
        "tr-TR" => "Turkish",
        "ar" => "Arabic",
        "hi-IN" => "Hindi",
        "ja-JP" => "Japanese",
        "ko-KR" => "Korean",
        "zh-CN" => "Chinese (Simplified)",
        "zh-TW" => "Chinese (Traditional)",
        _ => voice_language::label(tag),
    }
}

pub fn window(input: WindowInput<'_>) -> PreferencesPage {
    let tray = Row {
        id: SettingId::Tray,
        inert: None,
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
                voice_language_label(tag)
            )
        },
    );
    let mut languages = vec![ChoiceOption::new(DEVICE_LANGUAGE, &same_as_device)];
    languages.extend(
        voice_language::CHOICES
            .iter()
            .map(|&(tag, native)| ChoiceOption {
                id: tag.into(),
                label: voice_language_label(tag).into(),
                native_label: Some(native.to_owned()),
                disabled: None,
            }),
    );
    let language = input.voice_language;
    let (selected, label) = if language.is_empty() {
        (DEVICE_LANGUAGE, same_as_device.as_str())
    } else {
        (language, voice_language_label(language))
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

    let mut display = Vec::new();
    if Renderer::WindowsWpf.offered(input.host, input.built) {
        let choices = display::offered(input.host, input.built);
        let current = input.display.renderer;
        let renderer_caption = if !choices.contains(&current) {
            "This renderer is no longer offered on this device."
        } else if current != input.started_with {
            "Applies when HIRD starts again."
        } else {
            "Applies on restart. HIRD falls back to software rendering if the renderer cannot start."
        };
        display.push(Row::choice(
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
        .with_caption(renderer_caption));
    }
    display.push(Row {
        id: SettingId::RendererInUse,
        name: "Renderer in use",
        caption: display::in_use_detail(input.in_use, input.host),
        inert: None,
        control: Control::ReadOnly {
            value: display::in_use_name(input.in_use, input.host),
        },
    });
    if let Some(crashed) = input.display.crashed {
        display.push(Row {
            id: SettingId::RetryRenderer,
            inert: None,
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

/// Stable option ID for a configured explanation model, including the explicit None choice.
pub fn explanation_option_id(value: Option<&hird_protocol::ExplanationModel>) -> String {
    serde_json::to_string(&value).expect("explanation model identifiers are strings")
}

pub fn approvals(state: &crate::state::AppState) -> PreferencesPage {
    let live = super::explanation_choices(state);
    let mut names = std::collections::BTreeMap::new();
    for (_, label) in &live {
        *names.entry(label.as_str()).or_insert(0) += 1;
    }
    let options = || {
        std::iter::once(ChoiceOption::new(explanation_option_id(None), "None"))
            .chain(live.iter().map(|(value, label)| {
                let name = if names[label.as_str()] == 1 {
                    label.clone()
                } else {
                    format!("{label} · {} / {}", value.instance, value.model)
                };
                ChoiceOption::new(explanation_option_id(Some(value)), name)
            }))
            .collect::<Vec<_>>()
    };
    let row = |id, name, current: Option<&hird_protocol::ExplanationModel>| {
        let options = options();
        let selected = explanation_option_id(current);
        let present = options.iter().find(|option| option.id == selected);
        let label = present
            .map(|option| option.label.clone())
            .unwrap_or_else(|| {
                let value = current.expect("None is always offered");
                state
                    .targets
                    .iter()
                    .flat_map(|target| &target.providers)
                    .find_map(|provider| {
                        if provider.instance != value.instance {
                            return None;
                        }
                        provider
                            .models
                            .iter()
                            .find(|model| model.id == value.model)
                            .map(|model| {
                                format!("{} · {}", provider.display_name, model.display_name)
                            })
                    })
                    .unwrap_or_else(|| format!("{} · {}", value.instance, value.model))
            });
        let stale = present.is_none();
        let mut row = Row::choice(id, name, Choice::new(selected, label, options));
        if stale {
            row = row.with_caption("This model is no longer offered by a connected target.");
        }
        row
    };
    let selected = &state.hub.explanations;
    PreferencesPage {
        title: "Approvals",
        sections: vec![Section {
            id: "approvalExplanations",
            title: "Explain commands with",
            rows: vec![
                row(
                    SettingId::ApprovalMain,
                    "Main model",
                    selected.main.as_ref(),
                ),
                row(
                    SettingId::ApprovalFallback,
                    "Fallback model",
                    selected.fallback.as_ref(),
                ),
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
            renderer: Renderer::Vulkan,
            crashed: Some(Renderer::Glow),
            ..Default::default()
        };
        let in_use = InUse {
            renderer: Renderer::Software,
            software: true,
            ..Default::default()
        };
        let page = window(WindowInput {
            host: Host::Windows,
            built: Built {
                glow: true,
                wgpu: false,
                wpf: true,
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
        assert_eq!(japanese.label, "Japanese");
        assert_eq!(japanese.native_label.as_deref(), Some("日本語"));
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
        assert_eq!(renderer.label, "Vulkan");
        assert!(
            !renderer
                .options
                .iter()
                .any(|option| option.id == "vulkan")
        );
        assert!(
            rows[0]
                .caption
                .as_deref()
                .unwrap()
                .contains("no longer offered")
        );
        assert!(
            matches!(&rows[1].control, Control::ReadOnly { value } if value.contains("software"))
        );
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
    fn sound_choice_is_inert_if_only_play_sound_is_off() {
        let page = notifications(NotificationSettings {
            sound: false,
            ..Default::default()
        });
        let rows = &page.sections[0].rows;
        assert!(rows[..3].iter().all(|row| row.inert.is_none()));
        assert_eq!(
            rows[3].inert,
            Some("Has no effect while Play a sound is off.")
        );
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
        assert!(rows[0]["inert"].is_null());
        assert_eq!(
            rows[1]["inert"],
            "Has no effect while desktop request notifications are off."
        );
        assert_eq!(rows[3]["inert"], rows[1]["inert"]);
        assert_eq!(rows[3]["control"]["selected"], "default");
        assert_eq!(rows[3]["control"]["options"].as_array().unwrap().len(), 2);
    }
}
