//! Native desktop Appearance rows from the shared catalogue and controls.
use super::*;
use crate::theme::Palette;
use hird_core::settings::appearance::{self as shared, FontRow, SizeAction, SYMBOL_SAMPLE};
use hird_core::settings::preferences::{Choice, SettingId};

pub(super) fn view(app: &HirdApp) -> Value {
    let fonts = app.fonts.choices.iter()
        .map(|font| (font.id.as_str(), font.label.as_str())).collect::<Vec<_>>();
    let view = shared::appearance(app.ui.theme, &app.ui.themes, app.ui.font_size, &app.ui.fonts, &fonts);
    let mode = setting(SettingId::ThemeMode.as_str(), shared::THEME_NAME, None, vec![
        with(selector("theme", SettingId::ThemeMode, "appearance.theme", shared::THEME_NAME, &view.mode, app),
            json!({ "menuLayout": hird_core::design::menu::SETTINGS_SELECTOR })),
    ]);
    let font = |setting_id: SettingId, row: &FontRow, command: &str, import: &str, code| {
        let id = setting_id.as_str();
        let base = format!("settings.row.{id}");
        let field = with(selector("font", setting_id, command, row.name, &row.choice, app), json!({
            "sample": row.sample, "codeFont": code,
        }));
        with(setting(id, row.name, row.caption, vec![field]), json!({
            "sampleAnchor": format!("{base}.sample"), "fontSample": row.sample, "fontSymbols": SYMBOL_SAMPLE,
            "codeFontSample": code, "sampleLeadingGap": code,
            "actions": [quiet(import, &format!("{base}.action.import"), shared::IMPORT_FONT,
                app.fonts.importing().then_some(shared::FONT_IMPORT_BUSY))],
        }))
    };
    let stepper = [
        (SizeAction::Reset, "reset", "appearance.reset", shared::RESET_SIZE),
        (SizeAction::Smaller, "smaller", "appearance.smaller", shared::SMALLER_SIZE),
        (SizeAction::Larger, "larger", "appearance.larger", shared::LARGER_SIZE),
    ].map(|(change, key, command, label)| {
        quiet(command, &format!("settings.row.fontSize.action.{key}"), label, view.size.unavailable(change))
    });
    let size = with(setting("fontSize", shared::FONT_SIZE_NAME, Some(shared::FONT_SIZE_CAPTION), vec![]), json!({
        "status": format!("{:.1} pt", view.size.value), "statusAnchor": "settings.row.fontSize.value",
        "tone": "normal", "sizeStepperMaximum": format!("{:.1} pt", view.size.maximum),
        "actions": stepper,
    }));
    let themes = view.themes.iter().map(|theme| {
        let base = format!("settings.row.theme.{}", theme.name);
        let defaults = if theme.base == hird_core::themes::Base::Dark { Palette::DARK } else { Palette::LIGHT };
        let colors = theme.swatches.iter().zip([defaults.bg, defaults.panel, defaults.text, defaults.primary])
            .map(|(value, color)| value.clone().unwrap_or_else(|| format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())))
            .collect::<Vec<_>>();
        with(setting(&base, &theme.name, Some(theme.caption), vec![]), json!({
            "anchor": base, "selected": theme.selected, "themeSwatches": colors,
            "nameAction": args(action("appearance.selectTheme", &theme.name, true), json!({ "name": theme.name })),
        }))
    }).collect();
    let theme_section = with(setting_section("customThemes", "Custom themes", themes), json!({
        "inlineActions": true, "actions": [quiet("appearance.importTheme", "settings.action.importTheme", shared::IMPORT_THEME,
            app.theme_import.importing().then_some(shared::THEME_IMPORT_BUSY))],
    }));
    let mut font_rows = vec![
        font(SettingId::NormalFont, &view.normal, "appearance.normalFont", "appearance.importNormal", false),
        font(SettingId::CodeFont, &view.code, "appearance.codeFont", "appearance.importCode", true),
    ];
    if let Some(error) = app.fonts.error.as_deref() {
        font_rows.push(json!({ "id": "font-error", "status": error, "tone": "error" }));
    }
    let placement = setting(SettingId::ChatAlignment.as_str(), shared::CHAT_ALIGNMENT_NAME, Some(shared::CHAT_ALIGNMENT_CAPTION), vec![
        with(selector("alignment", SettingId::ChatAlignment, "appearance.chatAlignment",
            shared::CHAT_ALIGNMENT_NAME, &shared::chat_alignment(app.ui.chat_alignment), app),
            json!({ "menuLayout": hird_core::design::menu::SETTINGS_SELECTOR })),
    ]);
    let limit = setting(SettingId::PillLimit.as_str(), shared::PILL_LIMIT_NAME, Some(shared::PILL_LIMIT_CAPTION), vec![
        selector("limit", SettingId::PillLimit, "appearance.pillLimit",
            shared::PILL_LIMIT_NAME, &shared::pill_limit(app.ui.pill_limit), app),
    ]);
    let mut sections = vec![setting_section("chatLayout", "Chat layout", vec![placement, limit]),
        setting_section("theme", "Color", vec![mode]), theme_section];
    if let Some(error) = app.theme_import.error.as_deref() {
        sections.push(with(section("theme-import-error", "", vec![json!({ "id": "error", "status": error, "tone": "error" })]),
            json!({ "kind": "settingContinuation" })));
    }
    sections.push(setting_section("fontSize", "Size", vec![size]));
    sections.push(with(setting_section("fonts", "Fonts", font_rows), json!({
        "detail": (!app.fonts.catalog_ready).then_some(shared::FONTS_LOADING),
    })));
    json!({ "sections": sections, "catalogLoading": !app.fonts.catalog_ready })
}

fn setting(id: &str, label: &str, detail: Option<&str>, fields: Vec<Value>) -> Value {
    json!({ "id": id, "anchor": format!("settings.row.{id}"), "layout": "setting",
        "label": label, "detail": detail, "fields": fields })
}

fn selector(field: &str, setting: SettingId, command: &str, name: &str, source: &Choice, app: &HirdApp) -> Value {
    let id = setting.as_str();
    let options = source.options.iter().map(|option| {
        let font = app.fonts.choices.iter().find(|font| font.id == option.id).map(|font| &font.native);
        with(action(&option.id, &option.label, option.disabled.is_none()), json!({
            "fontPreview": font, "detail": option.disabled,
        }))
    }).collect();
    with(choice(field, "", Some(&source.selected), command, options), json!({
        "anchor": format!("settings.row.{id}.choice"), "accessName": name, "placeholder": source.label,
        "type": "selector", "menu": id,
    }))
}

fn quiet(command: &str, anchor: &str, label: &str, reason: Option<&str>) -> Value {
    with(action(command, label, reason.is_none()), json!({ "kind": "quiet", "anchor": anchor, "detail": reason }))
}
