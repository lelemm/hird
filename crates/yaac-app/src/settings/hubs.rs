//! Saved hub rows and inline forms. Connections and mutations are dispatched by the app.

use egui::{Id, Key, Modifiers, Rect, Sense, Ui, pos2, vec2};
use yaac_core::design::sheet::ButtonVariant;
use yaac_core::design::{control, icon, row, settings, space, text};
use yaac_core::dialog_view::Tone;
use yaac_core::settings::hubs::{Confirmation, HubRow, LifecycleAction};

use super::{heading, inline_plate, paragraph, quiet_setting_action, single_line};
use crate::anchors::Anchor;
use crate::app::{Action, YaacApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

#[cfg(feature = "hub")]
pub(super) fn show(ui: &mut Ui, app: &mut YaacApp, actions: &mut Vec<Action>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    heading(ui, &p, "Hubs", text::TITLE, "settings.title");
    ui.add_space(space::XL);
    if app.desk_hubs.is_none() {
        paragraph(
            ui,
            &p,
            "Hubs are kept by the app on this device.",
            text::CAPTION,
        );
        return;
    }

    let add_id = "settings.section.savedHubs.action.add";
    if header(
        ui,
        &p,
        "savedHubs",
        "Saved hubs",
        Some((add_id, "Add a hub", None)),
    ) {
        app.ui.set.hub_add_open = true;
        focus(ui, "settings.flow.addHub.field.address");
    }
    paragraph(
        ui,
        &p,
        "This window is attached to one hub at a time. Turns on other hubs keep running when you switch.",
        text::CAPTION,
    );
    ui.add_space(space::S);
    let existing_confirm = app.ui.hub_remove_confirm.clone();
    let rows = app.hub_rows();
    for hub in &rows {
        hub_row(ui, app, hub, actions);
    }
    if let Some(key) = existing_confirm {
        if let Some(hub) = rows
            .iter()
            .find(|hub| hub.key == key && hub.removable && !hub.local)
        {
            let title = format!("Remove {}?", hub.name);
            if let Some(confirm) = confirm(
                ui,
                &p,
                Confirmation::RemoveSaved,
                title,
                "Forgets this saved hub on this device. The hub and its data are kept.",
            ) {
                app.ui.hub_remove_confirm = None;
                if confirm {
                    actions.push(Action::RemoveHub(hub.index));
                }
            }
        } else {
            app.ui.hub_remove_confirm = None;
        }
    }
    if app.ui.set.hub_add_open {
        add(ui, app, actions, add_id);
    }
    super::remove_local_panel(ui, app, actions);
    if let Some(line) = app.local_hub_busy() {
        paragraph(ui, &p, line, text::CAPTION);
    }
    if let Some(error) = app.local_hub_error() {
        status(ui, &p, error, true);
    }
    super::reclaim_offer(ui, app, actions);
    if app.can_run_hub_here() {
        ui.add_space(space::XL);
        let (clicked, _) = action_row(
            ui,
            &p,
            "runHubHere",
            "Local hub",
            Some(crate::app::local_choice::copy::RUN_HERE_DETAIL),
            Some((
                crate::app::local_choice::copy::RUN_HERE,
                None,
                LifecycleAction::StartLocalHub.explicit(),
            )),
        );
        if clicked {
            actions.push(Action::UseThisComputer);
        }
    }
}

#[cfg(feature = "hub")]
fn hub_row(ui: &mut Ui, app: &mut YaacApp, hub: &HubRow, actions: &mut Vec<Action>) {
    let p = app.p;
    let base = format!("settings.row.hub.{}", hub.key);
    let busy = app.hub_change_unavailable();
    let labels = ["Switch to this hub", "Retry", "Rename…", "Remove"];
    let widths = labels.map(|label| button_size(ui, label).x);
    let status_width = ux_side::width(ui, "Not reachable", ux::font(text::UI));
    let cluster = widths.iter().sum::<f32>();
    let stacked =
        ui.available_width() - cluster - status_width - space::L * 2.0 < settings::NAME_COLUMN_MIN;
    let full = bounds(ui, row::TWO + if stacked { row::ONE } else { 0.0 });
    let name = full.with_max_y(full.top() + row::TWO);
    let status_x = if stacked {
        full.right()
    } else {
        full.right() - cluster - space::L
    };
    let status_y = if stacked {
        name.top() + row::PAD_Y + text::UI.line / 2.0
    } else {
        name.center().y
    };
    let state = Rect::from_center_size(
        pos2(status_x - status_width / 2.0, status_y),
        vec2(status_width, text::UI.line),
    );
    let check_x = name.left() + control::HEIGHT / 2.0;
    let title = name
        .with_min_x(name.left() + control::HEIGHT)
        .with_max_x(state.left() - space::L);
    if hub.selected {
        ui.painter().text(
            pos2(check_x, name.top() + row::PAD_Y + text::UI.line / 2.0),
            egui::Align2::CENTER_CENTER,
            "✓",
            ux::font(text::UI),
            p.primary,
        );
    }
    label(ui, &p, title, &base, &hub.name, Some(&hub.detail));
    let ink = single_line(ui, state, &hub.status, text::UI, p.text2, true);
    ux_side::record_visible(
        ui,
        format!("{base}.status"),
        Anchor {
            visual: state,
            hit: None,
            text: Some(ink),
        },
    );
    let actions_y = if stacked {
        full.bottom() - row::ONE / 2.0
    } else {
        name.center().y
    };
    let mut x = full.right() - cluster;
    for ((id, visible, reason), (label, width)) in [
        ("switch", !hub.selected, busy),
        ("retry", hub.retry, busy),
        ("rename", true, None),
        (
            "remove",
            true,
            (!hub.removable)
                .then_some("Switch to another hub first.")
                .or(if hub.local { None } else { busy }),
        ),
    ]
    .into_iter()
    .zip(labels.into_iter().zip(widths))
    {
        let rect = Rect::from_min_size(
            pos2(x, actions_y - control::HEIGHT / 2.0),
            vec2(width, control::HEIGHT),
        );
        x += width;
        let widget = format!("{base}.action.{id}");
        let explicit = match id {
            "switch" => LifecycleAction::SwitchHub.explicit(),
            "retry" => LifecycleAction::RetryHub.explicit(),
            _ => false,
        };
        guard_explicit(ui, &widget, explicit);
        if !visible
            || !quiet_setting_action(
                ui,
                &p,
                rect,
                &widget,
                label,
                &format!("{label} · {}", hub.name),
                reason,
            )
        {
            continue;
        }
        match id {
            "switch" => actions.push(Action::SelectHub(hub.index)),
            "retry" => actions.push(Action::RetryHub),
            "rename" => {
                app.ui.hub_rename = Some((hub.key.clone(), hub.label.clone()));
                focus(ui, "settings.flow.renameHub.field.label");
            }
            "remove" if hub.local => {
                focus(ui, &widget);
                actions.push(Action::RemoveLocalOpen);
            }
            "remove" => {
                focus(ui, &widget);
                app.ui.hub_remove_confirm = Some(hub.key.clone());
                ui.ctx().request_repaint();
            }
            _ => unreachable!(),
        }
    }
    if app
        .ui
        .hub_rename
        .as_ref()
        .is_some_and(|(key, _)| key == &hub.key)
    {
        let mut save = false;
        let mut cancel = false;
        ui.add_space(space::L);
        let title = format!("Rename {}", hub.name);
        let plate = inline_plate(ui, &p, "settings.flow.renameHub", &title, |ui, p| {
            let (_, value) = app.ui.hub_rename.as_mut().unwrap();
            let response = field(
                ui,
                p,
                "settings.flow.renameHub.field.label",
                "Label",
                value,
                &format!("Default: {}", hub.own_name),
            );
            ui.add_space(space::XL);
            (save, cancel) = form_actions(ui, p, "renameHub", "Save", None);
            save |= enter(ui, &response);
        });
        cancel |= escape(ui, plate.response.rect);
        if save || cancel {
            if let Some((key, value)) = app.ui.hub_rename.take()
                && save
                && !cancel
            {
                actions.push(Action::RenameHub(key, value));
            }
            focus(ui, &format!("{base}.action.rename"));
        }
        ui.add_space(space::L);
    }
}

#[cfg(feature = "hub")]
fn add(ui: &mut Ui, app: &mut YaacApp, actions: &mut Vec<Action>, opener: &str) {
    let p = app.p;
    ui.add_space(space::L);
    let mut save = false;
    let mut cancel = false;
    let error = app.hub_add_error().map(str::to_owned);
    let plate = inline_plate(ui, &p, "settings.flow.addHub", "Add a hub", |ui, p| {
        let (address, label) = &mut app.ui.hub_add;
        let address_field = field(
            ui,
            p,
            "settings.flow.addHub.field.address",
            "Tailscale name or address",
            address,
            "",
        );
        let label_field = field(
            ui,
            p,
            "settings.flow.addHub.field.label",
            "Label (optional)",
            label,
            "",
        );
        ui.add_space(space::L);
        paragraph(
            ui,
            p,
            "On the hub, allow clients over Tailscale in Android settings.",
            text::CAPTION,
        );
        if let Some(error) = &error {
            status(ui, p, error, true);
        }
        ui.add_space(space::XL);
        let reason = address
            .trim()
            .is_empty()
            .then_some("Enter the hub’s Tailscale name or address.");
        (save, cancel) = form_actions(ui, p, "addHub", "Add hub", reason);
        save |= reason.is_none() && (enter(ui, &address_field) || enter(ui, &label_field));
    });
    cancel |= escape(ui, plate.response.rect);
    if save && !cancel {
        let (address, label) = std::mem::take(&mut app.ui.hub_add);
        actions.push(Action::AddHub(address, label));
    }
    if cancel {
        app.ui.set.hub_add_open = false;
        focus(ui, opener);
    }
}

fn enter(ui: &Ui, response: &egui::Response) -> bool {
    response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

pub(super) fn escape(ui: &Ui, bounds: Rect) -> bool {
    let key = ui.scope_id().with((
        "inline-flow-focus",
        bounds.min.x.to_bits(),
        bounds.width().to_bits(),
    ));
    let current = ui.memory(|memory| memory.focused());
    let prior = ui.data_mut(|data| {
        let previous = data.get_temp::<Id>(key);
        if let Some(id) = current {
            data.insert_temp(key, id);
        }
        previous
    });
    current
        .or_else(|| prior.filter(|id| ui.memory(|memory| memory.had_focus_last_frame(*id))))
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|response| {
            response.layer_id == ui.layer_id() && bounds.contains(response.rect.center())
        })
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
}

pub(super) fn confirm(
    ui: &Ui,
    p: &Palette,
    kind: Confirmation,
    title: impl Into<String>,
    body: impl Into<String>,
) -> Option<bool> {
    ux_dialog::show(ui.ctx(), p, &kind.dialog(title, body))
        .into_iter()
        .find_map(|event| match event {
            ux_dialog::Event::Action(id) => Some(id == "confirm"),
            _ => None,
        })
}

pub(super) fn bounds(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

fn button_size(ui: &Ui, label: &str) -> egui::Vec2 {
    ux::button_size(
        ui,
        &ux::ButtonText {
            variant: ButtonVariant::Quiet,
            label,
            hint: None,
        },
    )
}

pub(super) fn header(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    title: &str,
    action: Option<(&str, &str, Option<&str>)>,
) -> bool {
    let Some((button, value, reason)) = action else {
        heading(
            ui,
            p,
            title,
            text::SECTION,
            &format!("settings.section.{id}"),
        );
        return false;
    };
    let bounds = bounds(ui, row::ONE);
    let width = button_size(ui, value).x;
    let hit = bounds.with_min_x(bounds.right() - width + control::PAD_X);
    let hit = Rect::from_min_size(hit.min, vec2(width, control::HEIGHT));
    let title_box = bounds.with_max_x(hit.left() - space::L);
    let ink = single_line(ui, title_box, title, text::SECTION, p.text, false);
    ux_side::record_visible(
        ui,
        format!("settings.section.{id}"),
        Anchor {
            visual: title_box,
            hit: None,
            text: Some(ink),
        },
    );
    quiet_setting_action(ui, p, hit, button, value, value, reason)
}

pub(super) fn label(ui: &Ui, p: &Palette, rect: Rect, id: &str, name: &str, detail: Option<&str>) {
    let height = text::UI.line + detail.map_or(0.0, |_| text::CAPTION.line);
    let title = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - height / 2.0),
        vec2(rect.width(), text::UI.line),
    );
    let ink = single_line(
        ui,
        title,
        name,
        if detail.is_some() {
            text::ROW_TITLE
        } else {
            text::UI
        },
        p.text,
        false,
    );
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: rect,
            hit: None,
            text: Some(ink),
        },
    );
    if let Some(detail) = detail {
        let caption =
            Rect::from_min_size(title.left_bottom(), vec2(rect.width(), text::CAPTION.line));
        let ink = single_line(ui, caption, detail, text::CAPTION, p.text2, false);
        ux_side::record_visible(
            ui,
            format!("{id}.caption"),
            Anchor {
                visual: caption,
                hit: None,
                text: Some(ink),
            },
        );
        ui.interact(caption, Id::unique((id, "detail")), Sense::hover())
            .on_hover_text(detail);
    }
}

pub(crate) fn guard_explicit(ui: &Ui, id: &str, explicit: bool) {
    if explicit && ui.memory(|memory| memory.has_focus(Id::unique(id))) {
        ui.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        ..
                    }
                )
            })
        });
    }
}

pub(super) fn action_row(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    name: &str,
    detail: Option<&str>,
    action: Option<(&str, Option<&str>, bool)>,
) -> (bool, Rect) {
    let base = format!("settings.row.{id}");
    let width = action.map_or(0.0, |(value, _, _)| button_size(ui, value).x);
    let stacked =
        action.is_some() && ui.available_width() - width - space::L < settings::NAME_COLUMN_MIN;
    let row_height = if detail.is_some() { row::TWO } else { row::ONE };
    let full = bounds(ui, row_height + if stacked { row::ONE } else { 0.0 });
    let label_box =
        full.with_max_y(full.top() + row_height)
            .with_max_x(if stacked || action.is_none() {
                full.right()
            } else {
                full.right() - width - space::L
            });
    label(ui, p, label_box, &base, name, detail);
    let Some((value, reason, explicit)) = action else {
        return (false, full);
    };
    let id = format!("{base}.action.activate");
    guard_explicit(ui, &id, explicit);
    let y = if stacked {
        full.bottom() - control::HEIGHT
    } else {
        full.center().y - control::HEIGHT / 2.0
    };
    let button = Rect::from_min_size(pos2(full.right() - width, y), vec2(width, control::HEIGHT));
    (
        quiet_setting_action(
            ui,
            p,
            button,
            &id,
            value,
            &format!("{value} · {name}"),
            reason,
        ),
        full,
    )
}

pub(super) fn field(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    label: &str,
    value: &mut String,
    placeholder: &str,
) -> egui::Response {
    ui.add_space(space::L);
    paragraph(ui, p, label, text::CAPTION);
    ui.add_space(space::LABEL_GAP);
    let rect = bounds(ui, control::HEIGHT);
    let widget = Id::unique(id);
    let response = ui.interact(rect, widget.with("plate"), Sense::hover());
    let state = ux_side::state(&response, id);
    let response = ux_dialog::edit_text(ui, p, rect, widget, value, placeholder, 1, state);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: None,
        },
    );
    response
}

pub(super) fn form_actions(
    ui: &mut Ui,
    p: &Palette,
    form: &str,
    primary: &str,
    reason: Option<&str>,
) -> (bool, bool) {
    ui.horizontal(|ui| {
        let button = ux::ButtonText {
            variant: ButtonVariant::Primary,
            label: primary,
            hint: None,
        };
        let (rect, _) = ui.allocate_exact_size(ux::button_size(ui, &button), Sense::hover());
        let id = format!("settings.flow.{form}.action.submit");
        let response = ui.interact(
            rect,
            Id::unique(&id),
            if reason.is_some() {
                Sense::focusable_noninteractive()
            } else {
                Sense::click()
            },
        );
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Button, reason.is_none(), primary);
            info.hint_text = reason.map(str::to_owned);
            info
        });
        let mut state = ux_side::state(&response, &id);
        state.disabled |= reason.is_some();
        ux_side::record_visible(ui, &id, ux::paint_button(ui, p, rect, state, &button));
        if let Some(reason) = reason {
            super::tip(ui, p, &response, &id, reason, state.focused);
        }
        let (cancel, _) = ui.allocate_exact_size(button_size(ui, "Cancel"), Sense::hover());
        let cancel = quiet_setting_action(
            ui,
            p,
            cancel,
            &format!("settings.flow.{form}.action.cancel"),
            "Cancel",
            "Cancel",
            None,
        );
        (response.clicked(), cancel)
    })
    .inner
}

fn focus(ui: &Ui, id: &str) {
    ui.input_mut(|input| {
        input.consume_key(Modifiers::NONE, Key::Enter);
    });
    ui.memory_mut(|m| m.request_focus(Id::unique(id)));
}

pub(super) fn status(ui: &mut Ui, p: &Palette, value: &str, failed: bool) {
    if failed {
        status_message(ui, p, value, Tone::Error);
    } else {
        paragraph(ui, p, value, text::CAPTION);
    }
}

pub(crate) fn status_message(ui: &mut Ui, p: &Palette, value: &str, tone: Tone) {
    let (glyph, ink) = match tone {
        Tone::Info => (icon::INFO, p.text2),
        Tone::Warning => (icon::WARNING, p.needs),
        Tone::Error => (icon::ERROR, p.failed),
    };
    let width = ui.available_width();
    let indent = row::SLOT + row::GAP;
    let galley = ux_dialog::wrapped(ui, value, text::UI, p.text, width - indent);
    let height = text::UI.line * galley.rows.len().max(1) as f32;
    let rect = bounds(ui, height);
    ux::glyph(
        ui.painter(),
        rect.left_top() + vec2(row::SLOT / 2.0, text::UI.line / 2.0),
        row::ICON,
        glyph,
        ink,
    );
    let mut detail =
        ui.new_child(egui::UiBuilder::new().max_rect(rect.with_min_x(rect.left() + indent)));
    detail.set_clip_rect(detail.clip_rect().intersect(rect));
    detail.add(egui::Label::new(galley).selectable(true));
}
