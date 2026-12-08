//! The desktop Appearance page, backed by core's palette and preference projections.

use egui::{Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use hird_core::design::sheet::ButtonVariant;
use hird_core::design::{control, icon, line, radius, row, settings, shell, space, text};
use hird_core::prefs::ThemePref;
use hird_core::settings::appearance::{self as model, FontRow, SizeAction, SizeStepper, ThemeRow};
use hird_core::settings::preferences::SettingId;
use hird_core::themes::Base;

use crate::anchors::Anchor;
use crate::app::{Action, Menu, HirdApp};
use crate::fonts::Role;
use crate::theme::{self, Palette};
use crate::{ux, ux_side};

use super::{heading, paragraph, preferences, single_line, tip};

pub(super) fn show(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    let available_fonts: Vec<_> = app
        .fonts
        .choices
        .iter()
        .map(|font| (font.id.as_str(), font.label.as_str()))
        .collect();
    let view = model::appearance(
        app.ui.theme,
        &app.ui.themes,
        app.ui.font_size,
        &app.ui.fonts,
        &available_fonts,
    );
    heading(ui, &p, "Appearance", text::TITLE, "settings.title");

    section(ui, &p, "chatLayout", "Chat layout");
    let bounds = row_rect(ui, row::TWO);
    let choice = model::chat_alignment(app.ui.chat_alignment);
    let width = selector_name_width(ui, bounds.width(), &choice.label);
    label(ui, &p, "chatAlignment", model::CHAT_ALIGNMENT_NAME, Some(model::CHAT_ALIGNMENT_CAPTION), bounds, width);
    if let Some(alignment) = preferences::selector(ui, app, SettingId::ChatAlignment,
        model::CHAT_ALIGNMENT_NAME, &choice, bounds.right(), bounds.center().y, None)
        .as_deref().and_then(hird_core::shell_layout::ChatAlignment::from_id)
    {
        app.ui.chat_alignment = alignment;
    }

    let bounds = row_rect(ui, row::TWO);
    let choice = model::pill_limit(app.ui.pill_limit);
    let width = selector_name_width(ui, bounds.width(), &choice.label);
    label(ui, &p, "pillLimit", model::PILL_LIMIT_NAME, Some(model::PILL_LIMIT_CAPTION), bounds, width);
    if let Some(limit) = preferences::selector(ui, app, SettingId::PillLimit,
        model::PILL_LIMIT_NAME, &choice, bounds.right(), bounds.center().y, None)
        .and_then(|id| id.parse::<usize>().ok())
    {
        app.ui.pill_limit = limit.clamp(hird_core::agents::PILL_LIMIT_MIN, hird_core::agents::PILL_MAX);
    }

    section(ui, &p, "theme", "Color");
    let bounds = row_rect(ui, row::ONE);
    let width = selector_name_width(ui, bounds.width(), &view.mode.label);
    label(ui, &p, "themeMode", model::THEME_NAME, None, bounds, width);
    if let Some(id) = preferences::selector(
        ui,
        app,
        SettingId::ThemeMode,
        model::THEME_NAME,
        &view.mode,
        bounds.right(),
        bounds.center().y,
        None,
    ) {
        let choice = match id.as_str() {
            "light" => ThemePref::Light,
            "dark" => ThemePref::Dark,
            "custom" => ThemePref::Custom,
            _ => ThemePref::System,
        };
        actions.push(Action::Theme(choice));
    }

    ui.add_space(space::XL);
    let head = row_rect(ui, row::ONE);
    let import = button_text(model::IMPORT_THEME);
    let button = right_button(ui, head, &import);
    let title = head.with_max_x(button.left() - space::L);
    let ink = single_line(ui, title, "Custom themes", text::SECTION, p.text, false);
    ux_side::record_visible(
        ui,
        "settings.section.customThemes",
        Anchor {
            visual: title,
            hit: None,
            text: Some(ink),
        },
    );
    let reason = app
        .theme_import
        .importing() || app.theme_import.exporting();
    let reason = reason.then_some("A theme file operation is already in progress.");
    if quiet_action(
        ui,
        &p,
        button,
        "settings.action.importTheme",
        model::IMPORT_THEME,
        model::IMPORT_THEME,
        reason,
    ) {
        app.import_theme();
    }
    ui.add_space(space::S);
    for theme in &view.themes {
        let rect = row_rect(ui, row::TWO);
        let export = right_button(ui, rect, &button_text(model::EXPORT_THEME));
        if theme_row(ui, &p, theme, rect.with_max_x(export.left() - space::L)) {
            let _ = app.select_theme(&theme.name);
        }
        let busy = (app.theme_import.importing() || app.theme_import.exporting())
            .then_some("A theme file dialog is already open.");
        if quiet_action(ui, &p, export, &format!("settings.action.exportTheme.{}", theme.name),
            model::EXPORT_THEME, &format!("Export theme {}", theme.name), busy) {
            if let Err(error) = app.export_theme(&theme.name) {
                app.theme_import.error = Some(error);
            }
        }
    }
    if let Some(error) = &app.theme_import.error {
        super::status_message(ui, &p, error, hird_core::dialog_view::Tone::Error);
    }

    section(ui, &p, "fontSize", "Size");
    if let Some(change) = stepper(ui, &p, &view.size) {
        app.ui.font_size = view.size.apply(change);
    }

    section(ui, &p, "fonts", "Fonts");
    if !app.fonts.catalog_ready {
        paragraph(ui, &p, model::FONTS_LOADING, text::CAPTION);
        ui.add_space(space::XS);
    }
    font_row(ui, app, Role::Normal, SettingId::NormalFont, &view.normal);
    ui.add_space(space::S);
    font_row(ui, app, Role::Code, SettingId::CodeFont, &view.code);
    if let Some(error) = &app.fonts.error {
        ui.add_space(space::XS);
        super::status_message(ui, &p, error, hird_core::dialog_view::Tone::Error);
    }
}

fn section(ui: &mut Ui, p: &Palette, id: &str, title: &str) {
    ui.add_space(space::XL);
    heading(
        ui,
        p,
        title,
        text::SECTION,
        &format!("settings.section.{id}"),
    );
    ui.add_space(space::S);
}

fn row_rect(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

fn selector_name_width(ui: &Ui, width: f32, value: &str) -> f32 {
    width - ux_side::width(ui, value, ux::font(text::UI)).min(settings::CHOICE_MAX) - space::L
}

fn label(
    ui: &Ui,
    p: &Palette,
    id: &str,
    name: &str,
    caption: Option<&str>,
    rect: Rect,
    width: f32,
) {
    let text_h = text::UI.line + caption.map_or(0.0, |_| text::CAPTION.line);
    let top = rect.center().y - text_h / 2.0;
    let bounds = Rect::from_min_size(pos2(rect.left(), top), vec2(width, text::UI.line));
    let ink = single_line(ui, bounds, name, text::UI, p.text, false);
    if let Some(caption) = caption {
        let r = Rect::from_min_size(
            pos2(bounds.left(), bounds.bottom()),
            vec2(width, text::CAPTION.line),
        );
        let ink = single_line(ui, r, caption, text::CAPTION, p.text2, false);
        ux_side::record_visible(
            ui,
            format!("settings.row.{id}.caption"),
            Anchor {
                visual: r,
                hit: None,
                text: Some(ink),
            },
        );
    }
    ux_side::record_visible(
        ui,
        format!("settings.row.{id}"),
        Anchor {
            visual: rect,
            hit: None,
            text: Some(ink),
        },
    );
}

fn button_text(label: &str) -> ux::ButtonText<'_> {
    ux::ButtonText {
        variant: ButtonVariant::Quiet,
        label,
        hint: None,
    }
}

fn right_button(ui: &Ui, row: Rect, button: &ux::ButtonText<'_>) -> Rect {
    let size = ux::button_size(ui, button);
    Rect::from_min_size(
        pos2(
            row.right() - size.x + control::PAD_X,
            row.center().y - size.y / 2.0,
        ),
        size,
    )
}

pub(crate) fn quiet_action(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    id: &str,
    label: &str,
    accessible: &str,
    disabled: Option<&str>,
) -> bool {
    let response = ui.interact(
        rect,
        Id::unique(id),
        if disabled.is_some() {
            Sense::focusable_noninteractive()
        } else {
            Sense::click()
        },
    );
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::Button, disabled.is_none(), accessible);
        info.hint_text = disabled.map(str::to_owned);
        info
    });
    let mut state = ux_side::state(&response, id);
    state.disabled |= disabled.is_some();
    let painted = ux::paint_button(ui, p, rect, state, &button_text(label));
    ux_side::record_visible(ui, id, painted);
    if let Some(why) = disabled {
        if state.focused {
            ux::focus_ring(ui.painter(), rect, p.focus);
        }
        tip(ui, p, &response, id, why, state.focused);
    }
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response.clicked()
}

fn stepper(ui: &mut Ui, p: &Palette, size: &SizeStepper) -> Option<SizeAction> {
    let bounds = row_rect(ui, row::TWO);
    let icon = vec2(control::HEIGHT, control::HEIGHT);
    let largest = format!("{:.1} pt", size.maximum);
    let width = ux_side::width(ui, &largest, ux::font(text::UI));
    let center_y = bounds.center().y;
    let larger = Rect::from_min_size(pos2(bounds.right() - icon.x, center_y - icon.y / 2.0), icon);
    let value = Rect::from_min_max(
        pos2(larger.left() - width, larger.top()),
        pos2(larger.left(), larger.bottom()),
    );
    let smaller = larger.translate(vec2(-width - icon.x, 0.0));
    let reset_bounds = bounds.with_max_x(smaller.left() - space::L);
    let reset = right_button(ui, reset_bounds, &button_text(model::RESET_SIZE));
    label(
        ui,
        p,
        "fontSize",
        model::FONT_SIZE_NAME,
        Some(model::FONT_SIZE_CAPTION),
        bounds,
        reset.left() - bounds.left() - space::L,
    );

    let mut changed = None;
    for (control, id, rect, ink, name) in [
        (SizeAction::Reset, "reset", reset, model::RESET_SIZE, model::RESET_SIZE),
        (SizeAction::Smaller, "smaller", smaller, model::SMALLER_SIZE, "Smaller"),
        (SizeAction::Larger, "larger", larger, model::LARGER_SIZE, "Larger"),
    ] {
        if quiet_action(
            ui,
            p,
            rect,
            &format!("settings.row.fontSize.action.{id}"),
            ink,
            name,
            size.unavailable(control),
        ) {
            changed = Some(control);
        }
    }
    let selected = format!("{:.1} pt", size.value);
    let ink = single_line(ui, value, &selected, text::UI, p.text, true);
    ux_side::record_visible(
        ui,
        "settings.row.fontSize.value",
        Anchor {
            visual: value,
            hit: None,
            text: Some(ink),
        },
    );
    changed
}

fn font_row(ui: &mut Ui, app: &mut HirdApp, role: Role, setting: SettingId, row: &FontRow) {
    let p = app.p;
    let id = setting.as_str();
    let bounds = row_rect(
        ui,
        if row.caption.is_some() {
            row::TWO
        } else {
            row::ONE
        },
    );
    let right = selector_name_width(ui, bounds.right(), &row.choice.label);
    let button = right_button(
        ui,
        bounds.with_max_x(right - control::PAD_X),
        &button_text(model::IMPORT_FONT),
    );
    label(
        ui,
        &p,
        id,
        row.name,
        row.caption,
        bounds,
        button.left() - bounds.left() - space::L,
    );
    let disabled = app
        .fonts
        .importing()
        .then_some(model::FONT_IMPORT_BUSY);
    if quiet_action(
        ui,
        &p,
        button,
        &format!("settings.row.{id}.action.import"),
        model::IMPORT_FONT,
        model::IMPORT_FONT,
        disabled,
    ) {
        app.import_font(role);
    }
    if let Some(key) = preferences::selector(
        ui,
        app,
        setting,
        row.name,
        &row.choice,
        bounds.right(),
        bounds.center().y,
        None,
    ) {
        let key = if key == model::FONT_DEFAULT_ID {
            String::new()
        } else {
            key
        };
        role.set(&mut app.ui.fonts, key);
        ui.ctx().request_repaint();
    }
    let trigger = Id::unique(format!("settings.row.{id}.choice"));
    let hover = (app.ui.menu == Some(Menu::Preference(setting)))
        .then(|| {
            ux_side::menu_cursor_index(ui.ctx(), trigger.with("options"))
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| row.choice.options.get(index))
        })
        .flatten();
    let mut font = match role {
        Role::Normal => theme::ui(text::UI.size),
        Role::Code => theme::mono(text::MONO.size),
    };
    let mut waiting = false;
    if let Some(hover) = hover {
        let key = if hover.id == model::FONT_DEFAULT_ID {
            ""
        } else {
            &hover.id
        };
        app.fonts.preview(role, key, ui.ctx());
        if let Some(preview) = app.fonts.preview_font(role, key, font.size) {
            font = preview;
        } else {
            waiting = true;
        }
    }
    let (preview, _) = ui.allocate_exact_size(
        vec2(
            shell::COLUMN_MIN.min(ui.available_width()),
            text::UI.line * 2.0 + space::M * 2.0,
        ),
        Sense::hover(),
    );
    ui.painter().rect_filled(preview, radius::CARD, p.faint);
    let inner = preview.shrink(space::M);
    let sample = if waiting {
        "Loading preview…"
    } else {
        row.sample
    };
    let ink = ux_side::put(
        ui.painter(),
        ux_side::elided(ui, sample, &font, p.text, inner.width()),
        inner.left(),
        inner.top(),
        text::UI.line,
        p.text,
    );
    ux_side::put(
        ui.painter(),
        ux_side::elided(ui, model::SYMBOL_SAMPLE, &font, p.text2, inner.width()),
        inner.left(),
        inner.top() + text::UI.line,
        text::UI.line,
        p.text2,
    );
    ux_side::record_visible(
        ui,
        format!("settings.row.{id}.sample"),
        Anchor {
            visual: preview,
            hit: None,
            text: Some(ink),
        },
    );
}

fn theme_row(ui: &mut Ui, p: &Palette, theme: &ThemeRow, rect: Rect) -> bool {
    let id = format!("settings.row.theme.{}", theme.name);
    let response = ui.interact(rect, Id::unique(&id), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, theme.selected, &theme.name)
    });
    let state = ux_side::state(&response, &id);
    ux::row_back(ui.painter(), p, rect, state);
    let origin = pos2(rect.left() + row::SLOT / 2.0, rect.center().y);
    if theme.selected {
        ux::glyph(ui.painter(), origin, row::ICON, icon::CHECK, p.primary);
    }
    let swatch = settings::THEME_SWATCH;
    let width = swatch * 4.0 + space::XS * 3.0;
    let strip = Rect::from_min_size(
        pos2(rect.right() - width, rect.center().y - swatch / 2.0),
        vec2(width, swatch),
    );
    let base = if theme.base == Base::Dark {
        Palette::DARK
    } else {
        Palette::LIGHT
    };
    for (i, (color, fallback)) in theme
        .swatches
        .iter()
        .zip([base.bg, base.panel, base.text, base.primary])
        .enumerate()
    {
        let color = color
            .as_deref()
            .and_then(|s| s.strip_prefix('#'))
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .map_or(fallback, |rgb| {
                let [_, r, g, b] = rgb.to_be_bytes();
                egui::Color32::from_rgb(r, g, b)
            });
        let square = Rect::from_min_size(
            strip.min + vec2(i as f32 * (swatch + space::XS), 0.0),
            vec2(swatch, swatch),
        );
        ui.painter().rect(
            square,
            settings::THEME_SWATCH_RADIUS,
            color,
            Stroke::new(line::HAIRLINE, p.border),
            StrokeKind::Inside,
        );
    }
    let text = Rect::from_min_max(
        pos2(rect.left() + row::SLOT + row::GAP, rect.top() + row::PAD_Y),
        pos2(
            strip.left() - space::L,
            rect.top() + row::PAD_Y + text::UI.line,
        ),
    );
    let ink = single_line(ui, text, &theme.name, text::ROW_TITLE, p.text, false);
    let caption = text
        .translate(vec2(0.0, text::UI.line))
        .with_max_y(text.bottom() + text::CAPTION.line);
    single_line(ui, caption, theme.caption, text::CAPTION, p.text2, false);
    ux::row_front(ui.painter(), p, rect, state);
    ux_side::record_visible(
        ui,
        &id,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: Some(ink),
        },
    );
    ux_side::record_visible(
        ui,
        format!("{id}.status"),
        Anchor {
            visual: strip,
            hit: None,
            text: None,
        },
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response.clicked()
}
