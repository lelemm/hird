use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use yaac_core::design::sheet::ButtonVariant;
use yaac_core::design::{control, row, space, text};
use yaac_core::settings::preferences::{Choice, ChoiceOption, SettingId};
use yaac_core::settings::skills::{self as model, GUIDANCE};

use super::Draft;
use crate::anchors::Anchor;
use crate::app::YaacApp;
use crate::settings::{
    heading, inline_plate, paragraph, quiet_setting_action, setting_selector, single_line,
};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

const EDITOR: &str = "settings.flow.skillEditor";

pub(crate) fn show(ui: &mut Ui, app: &mut YaacApp) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    let disabled = model::unavailable(app.client.state.hub.attached, app.catalog_settings.busy());
    heading(ui, &p, "Skills", text::TITLE, "settings.title");
    ui.add_space(space::XL);
    header(ui, app, disabled);
    ui.add_space(model::SKILL_ROW_LAYOUT.before_guidance);
    paragraph(ui, &p, GUIDANCE, text::CAPTION);

    let confirming_remove = app.catalog_settings.confirmation;
    let rows = model::rows(&app.client.state.catalog_skills, disabled);
    let mut opened = None;
    ui.add_space(model::SKILL_ROW_LAYOUT.after_guidance);
    for skill in rows {
        if let Some(opener) = skill_row(ui, &p, &skill) {
            opened = Some((skill.id.to_owned(), opener));
        }
    }
    if let Some((id, opener)) = opened {
        app.catalog_settings.opener = Some(opener);
        app.catalog_settings.open(&mut app.client, &id);
    }
    if let Some(message) = &app.client.state.catalog_error {
        status(ui, &p, message, true);
    }
    if let Some((message, error)) = &app.catalog_settings.notice {
        status(ui, &p, message, *error);
    }
    if app.catalog_settings.busy() {
        status(ui, &p, "Working…", false);
    }
    if app.catalog_settings.draft.is_some() {
        ui.add_space(space::L);
        editor(ui, app, disabled);
    } else if let Some(opener) = app
        .catalog_settings
        .opener
        .filter(|_| !app.catalog_settings.busy())
    {
        app.catalog_settings.opener = None;
        ui.memory_mut(|memory| memory.request_focus(opener));
    }
    if confirming_remove
        && app.catalog_settings.confirmation
        && let Some(draft) = &app.catalog_settings.draft
    {
        let view = model::remove_dialog(&draft.id, disabled);
        for event in ux_dialog::show(ui.ctx(), &p, &view) {
            match event {
                ux_dialog::Event::Action(action) if action == "remove" => {
                    app.catalog_settings.remove(&mut app.client)
                }
                ux_dialog::Event::Action(_) => app.catalog_settings.confirmation = false,
                _ => {}
            }
        }
    }
}

fn header(ui: &mut Ui, app: &mut YaacApp, disabled: Option<&str>) {
    let p = app.p;
    let entries = model::HEADER_CONTROLS;
    let widths = entries.map(|(_, label)| button_width(ui, label));
    let cluster = widths.iter().sum::<f32>() + space::S * 2.0;
    let width = ui.available_width();
    let title_width = ux_side::width(ui, model::CATALOG, ux::font(text::SECTION));
    let stacked = title_width + cluster + space::L > width;
    let (head, _) = ui.allocate_exact_size(
        vec2(width, if stacked { row::ONE * 2.0 } else { row::ONE }),
        Sense::hover(),
    );
    let title = head.with_max_y(head.top() + row::ONE);
    let ink = single_line(ui, title, model::CATALOG, text::SECTION, p.text, false);
    ux_side::record_visible(
        ui,
        "settings.section.catalog",
        Anchor {
            visual: title,
            hit: None,
            text: Some(ink),
        },
    );
    let mut x = if stacked {
        head.left() - control::PAD_X
    } else {
        head.right() - cluster
    };
    for ((key, label), width) in entries.into_iter().zip(widths) {
        let id = format!("settings.section.catalog.action.{key}");
        let y = if stacked {
            head.bottom() - control::HEIGHT
        } else {
            head.top()
        };
        let bounds = Rect::from_min_size(pos2(x, y), vec2(width, control::HEIGHT));
        if quiet_setting_action(ui, &p, bounds, &id, label, label, disabled) {
            match key {
                "new" => {
                    app.catalog_settings.opener = Some(Id::unique(&id));
                    app.catalog_settings.edit(Some(Draft::default()));
                }
                "import" => {
                    app.catalog_settings.opener = Some(Id::unique(&id));
                    app.catalog_settings.import(&app.ctx);
                }
                _ => app.client.catalog_list(),
            }
        }
        x += width + space::S;
    }
}

fn button_width(ui: &Ui, label: &str) -> f32 {
    ux::button_size(
        ui,
        &ux::ButtonText {
            variant: ButtonVariant::Quiet,
            label,
            hint: None,
        },
    )
    .x
}

fn skill_row(ui: &mut Ui, p: &Palette, row: &model::Row<'_>) -> Option<Id> {
    let anchor = format!("settings.row.skill.{}", row.id);
    let layout = model::SKILL_ROW_LAYOUT;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), layout.height), Sense::hover());
    let action_w = button_width(ui, model::OPEN_SKILL);
    let edit = Rect::from_center_size(
        pos2(rect.right() - action_w / 2.0, rect.center().y),
        vec2(action_w, control::HEIGHT),
    );
    let status_w = ux_side::width(ui, layout.status_sample, ux::font(text::UI));
    let (name_right, status_right) = layout.column_right_edges(rect.right(), status_w, action_w);
    let name = Rect::from_min_max(
        rect.left_top() + vec2(0.0, layout.pad_y),
        pos2(name_right, rect.top() + layout.pad_y + layout.name_line_height),
    );
    let response = ui.interact(
        name,
        Id::unique(&anchor),
        if row.unavailable.is_none() {
            Sense::click()
        } else {
            Sense::focusable_noninteractive()
        },
    );
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::Button, row.unavailable.is_none(), row.id);
        info.hint_text = row.unavailable.map(str::to_owned);
        info
    });
    let mut state = ux_side::state(&response, &anchor);
    state.disabled |= row.unavailable.is_some();
    ux::row_back(ui.painter(), p, name, state);
    let ink = single_line(ui, name, row.id, text::ROW_TITLE, p.text, false);
    ux::row_front(ui.painter(), p, name, state);
    ux_side::record_visible(
        ui,
        &anchor,
        Anchor {
            visual: rect,
            hit: Some(name),
            text: Some(ink),
        },
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let caption = Rect::from_min_size(name.left_bottom(), vec2(name.width(), text::CAPTION.line));
    let description = single_line(ui, caption, row.description, text::CAPTION, p.text2, false);
    ui.interact(caption, Id::unique((&anchor, "caption")), Sense::hover())
        .on_hover_text(row.description);
    ux_side::record_visible(
        ui,
        format!("{anchor}.caption"),
        Anchor {
            visual: caption,
            hit: None,
            text: Some(description),
        },
    );
    let status = Rect::from_center_size(
        pos2(status_right - status_w / 2.0, rect.center().y),
        vec2(status_w, text::UI.line),
    );
    let ink = single_line(ui, status, row.mode, text::UI, p.text2, true);
    ux_side::record_visible(
        ui,
        format!("{anchor}.status"),
        Anchor {
            visual: status,
            hit: None,
            text: Some(ink),
        },
    );
    let edit_id = format!("{anchor}.action.edit");
    if quiet_setting_action(ui, p, edit, &edit_id, model::OPEN_SKILL, model::EDIT_SKILL, row.unavailable) {
        Some(Id::unique(edit_id))
    } else {
        response.clicked().then_some(response.id)
    }
}

fn status(ui: &mut Ui, p: &Palette, message: &str, error: bool) {
    use yaac_core::dialog_view::Tone;
    ui.add_space(space::XS);
    crate::settings::status_message(ui, p, message, if error { Tone::Error } else { Tone::Info });
}

fn editor(ui: &mut Ui, app: &mut YaacApp, disabled: Option<&str>) {
    let p = app.p;
    if app.catalog_settings.editor_focused
        && app.ui.menu.is_none()
        && !app.catalog_settings.confirmation
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.catalog_settings.edit(None);
        return;
    }
    let focus = app.catalog_settings.editor_revision_shown != Some(app.catalog_settings.reset);
    let existing = app
        .catalog_settings
        .draft
        .as_ref()
        .is_some_and(|draft| draft.revision.is_some());
    let rendered = inline_plate(
        ui,
        &p,
        EDITOR,
        if existing { model::EDIT_SKILL } else { model::NEW_SKILL },
        |ui, p| {
            {
                let draft = app.catalog_settings.draft.as_mut().unwrap();
                field(
                    ui,
                    p,
                    "skillId",
                    "Skill ID",
                    &mut draft.id,
                    "yaac.my-skill",
                    1,
                    disabled.is_none() && !existing,
                    focus && !existing,
                );
                field(
                    ui,
                    p,
                    "description",
                    "Description",
                    &mut draft.description,
                    "",
                    3,
                    disabled.is_none(),
                    focus && existing,
                );
            }
            ui.add_space(space::L);
            let automatic = app.catalog_settings.draft.as_ref().unwrap().automatic;
            let activation = Choice {
                selected: if automatic {
                    "auto".into()
                } else {
                    "manual".into()
                },
                label: model::mode(automatic).into(),
                options: vec![
                    ChoiceOption::new("manual", model::mode(false)),
                    ChoiceOption::new("auto", model::mode(true)),
                ],
            };
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), row::ONE), Sense::hover());
            single_line(
                ui,
                rect.with_max_x(rect.center().x),
                model::ACTIVATION,
                text::CAPTION,
                p.text2,
                false,
            );
            if disabled.is_none()
                && let Some(value) = setting_selector(
                    ui,
                    app,
                    SettingId::SkillActivation,
                    model::ACTIVATION,
                    &activation,
                    rect.right(),
                    rect.center().y,
                    None,
                )
            {
                app.catalog_settings.draft.as_mut().unwrap().automatic = value == "auto";
            }
            let draft = app.catalog_settings.draft.as_mut().unwrap();
            field(
                ui,
                p,
                "markdown",
                "SKILL.md",
                &mut draft.markdown,
                "",
                5,
                disabled.is_none(),
                false,
            );
            ui.add_space(space::XS);
            paragraph(
                ui,
                p,
                &format!("{} supporting files", draft.files.len()),
                text::CAPTION,
            );
            let disabled =
                disabled.or(model::validate_catalog_description(draft.description.trim()).err());
            let removable = existing && !draft.bundled;
            ui.add_space(space::XL);
            ui.horizontal(|ui| {
                let save = ux::ButtonText {
                    variant: ButtonVariant::Primary,
                    label: model::SAVE_SKILL,
                    hint: None,
                };
                let (rect, _) = ui.allocate_exact_size(ux::button_size(ui, &save), Sense::hover());
                let id = format!("{EDITOR}.action.save");
                let response = ui.interact(
                    rect,
                    Id::unique(&id),
                    if disabled.is_none() {
                        Sense::click()
                    } else {
                        Sense::focusable_noninteractive()
                    },
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, disabled.is_none(), model::SAVE_SKILL)
                });
                let mut state = ux_side::state(&response, &id);
                state.disabled |= disabled.is_some();
                ux_side::record_visible(ui, &id, ux::paint_button(ui, p, rect, state, &save));
                if response.clicked() {
                    app.catalog_settings.save(&mut app.client);
                }
                for (key, label) in [("close", model::CLOSE_EDITOR), ("remove", model::REMOVE_SKILL)] {
                    if key == "remove" && !removable {
                        continue;
                    }
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(button_width(ui, label), control::HEIGHT),
                        Sense::hover(),
                    );
                    let id = format!("{EDITOR}.action.{key}");
                    if quiet_setting_action(ui, p, rect, &id, label, label, disabled) {
                        if key == "remove" {
                            app.catalog_settings.confirmation = true;
                            ui.memory_mut(|m| m.request_focus(Id::unique(&id)));
                            ui.ctx().request_repaint();
                        } else {
                            app.catalog_settings.edit(None);
                        }
                    }
                }
            });
        },
    );
    if focus {
        app.catalog_settings.editor_revision_shown = Some(app.catalog_settings.reset);
        ui.scroll_to_rect(rendered.response.rect, Some(egui::Align::Max));
    }
    app.catalog_settings.editor_focused = ui
        .memory(|memory| memory.focused())
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|response| rendered.response.rect.intersects(response.rect));
}

fn field(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    name: &str,
    value: &mut String,
    placeholder: &str,
    lines: u32,
    enabled: bool,
    focus: bool,
) {
    ui.add_space(space::L);
    paragraph(ui, p, name, text::CAPTION);
    ui.add_space(space::LABEL_GAP);
    let height = ux_dialog::field_h(lines);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let anchor = format!("{EDITOR}.field.{id}");
    let widget = Id::unique(&anchor);
    let hover = ui.interact(rect, widget.with("plate"), Sense::hover());
    let mut state = ux_side::state(&hover, &anchor);
    state.focused |= ui.memory(|memory| memory.has_focus(widget));
    let description = id == "description";
    let error = description
        .then(|| model::validate_catalog_description(value.trim()).err())
        .flatten();
    state.invalid = error.is_some() && !value.is_empty();
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            if description {
                ux_dialog::edit_wrapping_line(ui, p, rect, widget, value, state)
            } else {
                ux_dialog::edit_text(ui, p, rect, widget, value, placeholder, lines, state)
            }
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, enabled, name));
    if state.invalid
        && let Some(error) = error
    {
        ui.add_space(space::XS);
        paragraph(ui, p, error, text::CAPTION);
    }
    if focus {
        response.request_focus();
    }
    ux_side::record_visible(
        ui,
        anchor,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: None,
        },
    );
}
