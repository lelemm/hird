//! Appearance controls and catalogue rows shared by desktop renderers.

use serde::Serialize;

use super::preferences::{Choice, ChoiceOption};
use crate::prefs::{FontPrefs, ThemePref};
use crate::themes::{Base, Catalog};

pub const FONT_SIZE_MIN: f32 = 11.0;
pub const FONT_SIZE_MAX: f32 = 18.0;
pub const FONT_SIZE_STEP: f32 = 0.5;
pub const FONT_SIZE_DEFAULT: f32 = 13.5;
pub const FONT_DEFAULT_ID: &str = "default";

pub const THEME_NAME: &str = "Theme";
pub const CHAT_ALIGNMENT_NAME: &str = "Chat alignment";
pub const CHAT_ALIGNMENT_CAPTION: &str = "Positions the conversation and composer inside the chat pane.";

pub fn chat_alignment(value: crate::shell_layout::ChatAlignment) -> Choice {
    use crate::shell_layout::ChatAlignment;
    let options = [ChoiceOption::new(ChatAlignment::Centered.id(), "Centered"),
        ChoiceOption::new(ChatAlignment::Left.id(), "Left aligned")];
    let label = options[usize::from(value == ChatAlignment::Left)].label.clone();
    Choice::new(value.id(), label, options.into())
}
pub const PILL_LIMIT_NAME: &str = "Floating worker limit";
pub const PILL_LIMIT_CAPTION: &str = "Fewer shortcuts appear if space is limited.";
pub fn pill_limit(value: usize) -> Choice {
    let options = (crate::agents::PILL_LIMIT_MIN..=crate::agents::PILL_MAX)
        .map(|n| ChoiceOption::new(n.to_string(), n.to_string())).collect();
    Choice::new(value.to_string(), value.to_string(), options)
}
pub const FONT_SIZE_NAME: &str = "Font size";
pub const FONT_SIZE_CAPTION: &str = "Scales the whole window.";
pub const EXPORT_THEME: &str = "Export theme…";
pub const IMPORT_THEME: &str = "Import JSON…";
pub const THEME_IMPORT_BUSY: &str = "A theme import is already in progress.";
pub const IMPORT_FONT: &str = "Import font…";
pub const FONT_IMPORT_BUSY: &str = "A font import is already in progress.";
pub const FONTS_LOADING: &str = "Loading installed fonts…";
pub const RESET_SIZE: &str = "Reset";
pub const SMALLER_SIZE: &str = "−";
pub const LARGER_SIZE: &str = "+";

pub const NORMAL_SAMPLE: &str = "Aa Bb · Rotação · 0123";
pub const CODE_SAMPLE: &str = "let count = 42;  0 O  1 l";
pub const SYMBOL_SAMPLE: &str = "\u{f09b}  \u{e0a0}  \u{f07b}  \u{f120}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeAction {
    Smaller,
    Larger,
    Reset,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeStepper {
    pub value: f32,
    pub minimum: f32,
    pub maximum: f32,
    pub step: f32,
    pub default: f32,
}

impl SizeStepper {
    pub fn new(value: f32) -> Self {
        Self { value, minimum: FONT_SIZE_MIN, maximum: FONT_SIZE_MAX, step: FONT_SIZE_STEP, default: FONT_SIZE_DEFAULT }
    }

    pub fn apply(&self, action: SizeAction) -> f32 {
        match action {
            SizeAction::Smaller => (self.value - self.step).max(self.minimum),
            SizeAction::Larger => (self.value + self.step).min(self.maximum),
            SizeAction::Reset => self.default,
        }
    }

    pub fn unavailable(&self, action: SizeAction) -> Option<&'static str> {
        match action {
            SizeAction::Smaller if self.value <= self.minimum => {
                Some("The smallest text size is already selected.")
            }
            SizeAction::Larger if self.value >= self.maximum => {
                Some("The largest text size is already selected.")
            }
            SizeAction::Reset if (self.value - self.default).abs() <= 0.01 => {
                Some("The default text size is already selected.")
            }
            _ => None,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontRow {
    pub name: &'static str,
    pub choice: Choice,
    pub caption: Option<&'static str>,
    pub sample: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeRow {
    pub name: String,
    pub caption: &'static str,
    pub selected: bool,
    /// Canvas, panel, text and primary, using the theme's base where an override is absent.
    pub base: Base,
    pub swatches: [Option<String>; 4],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceView {
    pub mode: Choice,
    pub size: SizeStepper,
    pub normal: FontRow,
    pub code: FontRow,
    pub themes: Vec<ThemeRow>,
}

pub fn appearance(
    theme: ThemePref,
    catalog: &Catalog,
    font_size: f32,
    fonts: &FontPrefs,
    available_fonts: &[(&str, &str)],
) -> AppearanceView {
    let modes = [
        (ThemePref::System, "Follow the system"),
        (ThemePref::Light, "Light"),
        (ThemePref::Dark, "Dark"),
        (ThemePref::Custom, "Custom"),
    ];
    let label = modes
        .iter()
        .find(|(mode, _)| *mode == theme)
        .map_or("", |(_, label)| *label);
    let mode = Choice::new(
        theme.id(),
        label,
        modes
            .into_iter()
            .map(|(mode, label)| ChoiceOption::new(mode.id(), label))
            .collect(),
    );
    let font = |name, selected: &str, sample| {
        let selected = if selected.is_empty() {
            FONT_DEFAULT_ID
        } else {
            selected
        };
        let options = std::iter::once(ChoiceOption::new(FONT_DEFAULT_ID, "HIRD default"))
            .chain(
                available_fonts
                    .iter()
                    .map(|&(id, label)| ChoiceOption::new(id, label)),
            )
            .collect::<Vec<_>>();
        let current = options.iter().find(|option| option.id == selected);
        let label = current
            .map_or(selected, |option| option.label.as_str())
            .to_owned();
        let caption = current
            .is_none()
            .then_some("This font is no longer available. Using the HIRD default.");
        FontRow {
            name,
            choice: Choice::new(selected, label, options),
            caption,
            sample,
        }
    };
    AppearanceView {
        mode,
        size: SizeStepper::new(font_size),
        normal: font("Normal font", &fonts.normal, NORMAL_SAMPLE),
        code: font("Code font", &fonts.code, CODE_SAMPLE),
        themes: catalog
            .entries
            .values()
            .map(|theme_data| ThemeRow {
                name: theme_data.name.clone(),
                caption: "Imported theme",
                selected: theme == ThemePref::Custom && catalog.selected == theme_data.name,
                base: theme_data.base,
                swatches: ["bg", "panel", "text", "primary"]
                    .map(|role| theme_data.colors.get(role).cloned()),
            })
            .collect(),
    }
}
