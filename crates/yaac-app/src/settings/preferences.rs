//! Paint the preference pages from core and send their effects through the existing owners.

use egui::{Id, Rect, Response, Sense, Ui, pos2, vec2};
use yaac_core::design::sheet::SelectorStyle;
use yaac_core::design::{control, menu, row, settings, space, text};
use yaac_core::settings::preferences::{
    self as model, Choice, Control, PreferencesPage, Row, SettingId,
};
use yaac_protocol::attach::NotificationSound;

use crate::anchors::Anchor;
use crate::app::{Menu, YaacApp};
use crate::theme::Palette;
use crate::{ux, ux_side};

use super::{heading, single_line, tip};

pub(super) fn notifications(ui: &mut Ui, app: &mut YaacApp) {
    let original = app.client.state.hub.notifications;
    let mut prefs = original;
    for (id, value) in paint(ui, app, &model::notifications(original)) {
        match (id, value) {
            (SettingId::DesktopRequests, Value::Toggle(on)) => prefs.enabled = on,
            (SettingId::IncludeQuestions, Value::Toggle(on)) => prefs.include_questions = on,
            (SettingId::PlaySound, Value::Toggle(on)) => prefs.sound = on,
            (SettingId::NotificationSound, Value::Choice(value)) => {
                prefs.sound_choice = match value.as_str() {
                    "reminder" => NotificationSound::Reminder,
                    "default" => NotificationSound::Default,
                    _ => continue,
                };
            }
            _ => {}
        }
    }
    if prefs != original {
        app.client.set_notifications(prefs);
    }
}

enum Value {
    Toggle(bool),
    Choice(String),
}

fn paint(ui: &mut Ui, app: &mut YaacApp, page: &PreferencesPage) -> Vec<(SettingId, Value)> {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    heading(ui, &p, page.title, text::TITLE, "settings.title");
    let mut changes = Vec::new();
    for section in &page.sections {
        ui.add_space(space::XL);
        heading(
            ui,
            &p,
            section.title,
            text::SECTION,
            &format!("settings.section.{}", section.id),
        );
        ui.add_space(space::S);
        let control_width = section
            .rows
            .iter()
            .map(|row| control_width(ui, &row.control))
            .fold(0.0, f32::max);
        let name_width = ui.available_width() - control_width - space::L;
        let stacked = name_width < settings::NAME_COLUMN_MIN;
        for row in &section.rows {
            if let Some(value) = paint_row(ui, app, row, name_width, stacked) {
                changes.push((row.id, value));
            }
        }
    }
    changes
}

fn control_width(ui: &Ui, control: &Control) -> f32 {
    match control {
        Control::Toggle { .. } => control::TOGGLE_W,
        Control::Choice(choice) => {
            ux_side::width(ui, &choice.label, ux::font(text::UI)).min(settings::CHOICE_MAX)
        }
    }
}

fn paint_row(
    ui: &mut Ui,
    app: &mut YaacApp,
    row: &Row,
    name_width: f32,
    stacked: bool,
) -> Option<Value> {
    let p = app.p;
    let id = format!("settings.row.{}", row.id.as_str());
    let label_height = if row.caption.is_some() {
        row::TWO
    } else {
        row::ONE
    };
    let height = label_height + if stacked { row::ONE } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let width = if stacked { rect.width() } else { name_width };
    let center_y = rect.bottom() - if stacked { row::ONE } else { label_height } / 2.0;
    let text_height = text::UI.line + row.caption.as_ref().map_or(0.0, |_| text::CAPTION.line);
    let label = Rect::from_min_size(
        pos2(rect.left(), rect.top() + (label_height - text_height) / 2.0),
        vec2(width, text::UI.line),
    );
    let ink = single_line(ui, label, row.name, text::UI, p.text, false);
    let name = ui.interact(label, Id::unique((&id, "name")), Sense::hover());
    name.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, row.name));
    if ux_side::width(ui, row.name, ux::font(text::UI)) > width {
        name.on_hover_text(row.name);
    }
    if let Some(caption) = &row.caption {
        let line = Rect::from_min_size(
            pos2(label.left(), label.bottom()),
            vec2(width, text::CAPTION.line),
        );
        let caption_ink = single_line(ui, line, caption, text::CAPTION, p.text2, false);
        ui.interact(line, Id::unique((&id, "caption")), Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, caption));
        if ux_side::width(ui, caption, ux::font(text::CAPTION)) > width {
            ui.interact(caption_ink, Id::unique((&id, "captionTip")), Sense::hover())
                .on_hover_text(caption);
        }
        ux_side::record_visible(
            ui,
            format!("{id}.caption"),
            Anchor {
                visual: line,
                hit: None,
                text: Some(caption_ink),
            },
        );
    }
    ux_side::record_visible(
        ui,
        &id,
        Anchor {
            visual: rect,
            hit: None,
            text: Some(ink),
        },
    );

    match &row.control {
        Control::Toggle { on, disabled } => toggle(
            ui,
            &p,
            row.name,
            &format!("{id}.toggle"),
            rect.right(),
            center_y,
            *on,
            *disabled,
        )
        .clicked()
        .then_some(Value::Toggle(!on)),
        Control::Choice(choice) => {
            selector(ui, app, row.id, row.name, choice, rect.right(), center_y).map(Value::Choice)
        }
    }
}

fn toggle(
    ui: &Ui,
    p: &Palette,
    name: &str,
    id: &str,
    right: f32,
    y: f32,
    on: bool,
    disabled: Option<&str>,
) -> Response {
    let hit = ux::toggle_hit(right - control::TOGGLE_W - space::XS, y);
    let sense = if disabled.is_none() {
        Sense::click()
    } else {
        Sense::focusable_noninteractive()
    };
    let response = ui.interact(hit, Id::unique(id), sense);
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::selected(egui::Role::CheckBox, disabled.is_none(), on, name);
        info.hint_text = disabled.map(str::to_owned);
        info
    });
    let mut state = ux_side::state(&response, id);
    state.disabled |= disabled.is_some();
    ux_side::record_visible(ui, id, ux::paint_toggle(ui.painter(), p, hit, state, on));
    if let Some(reason) = disabled {
        if state.focused {
            ux::focus_ring(ui.painter(), hit, p.focus);
        }
        tip(ui, p, &response, id, reason, state.focused);
    }
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response
}

fn selector(
    ui: &mut Ui,
    app: &mut YaacApp,
    setting: SettingId,
    name: &str,
    choice: &Choice,
    right: f32,
    y: f32,
) -> Option<String> {
    let p = app.p;
    let id = format!("settings.row.{}.choice", setting.as_str());
    let width = ux_side::width(ui, &choice.label, ux::font(text::UI)).min(settings::CHOICE_MAX);
    let value_box = Rect::from_min_size(
        pos2(right - width, y - text::UI.line / 2.0),
        vec2(width, text::UI.line),
    );
    let hit = Rect::from_center_size(
        value_box.center(),
        vec2(width + 2.0 * space::S, control::HEIGHT),
    );
    let response = ui.interact(hit, Id::unique(&id), Sense::click());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name);
        info.current_text_value = Some(choice.label.clone());
        info
    });
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let menu = Menu::Preference(setting);
    if response.clicked() {
        app.ui.toggle_menu(menu.clone());
    }
    let mut open = app.ui.menu.as_ref() == Some(&menu);
    if open && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        response.request_focus();
        app.ui.menu = None;
        open = false;
    }
    let mut state = ux_side::state(&response, &id);
    state.open |= open;
    ux::paint_selector_plate(ui.painter(), &p, hit, SelectorStyle::S1, state);
    let ink = single_line(ui, value_box, &choice.label, text::UI, p.text, true);
    ux_side::record_visible(
        ui,
        &id,
        Anchor {
            visual: hit,
            hit: Some(hit),
            text: Some(ink),
        },
    );

    if !open {
        return None;
    }
    let scope = format!("settings.{}", setting.as_str());
    let mut entries = vec![ux_side::Entry::Scope(scope.clone())];
    entries.extend(choice.options.iter().map(|option| {
        ux_side::Entry::Item(
            ux_side::MenuRow::new(&option.label)
                .checked(option.id == choice.selected)
                .id(format!("{scope}.{}", option.id)),
        )
    }));
    let picked = ux_side::placed(
        ux_side::popup(egui::Popup::from_response(&response)),
        response.rect,
    )
    .kind(egui::PopupKind::Menu)
    .open_bool(&mut open)
    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
    .show(|ui| {
        ux_side::menu_body(
            ui,
            &p,
            response.id.with("options"),
            &entries,
            menu::WIDTH,
            response.id,
        )
    })
    .and_then(|output| output.inner)
    .and_then(|index| index.checked_sub(1));
    if picked.is_some() {
        response.request_focus();
        open = false;
    }
    if !open && app.ui.menu.as_ref() == Some(&menu) {
        app.ui.menu = None;
    }
    picked.map(|index| choice.options[index].id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, tests::demo_app};
    use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput};
    use yaac_core::settings::Page;

    struct Screen {
        ctx: Context,
        app: YaacApp,
        viewport: egui::Vec2,
    }

    impl Screen {
        fn open(page: Page) -> Self {
            let ctx = Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::SettingsPage(page)]);
            let viewport = egui::Vec2::from(crate::DESKTOP_MIN_INNER_SIZE);
            let mut screen = Self { ctx, app, viewport };
            screen.frame(vec![]);
            screen.frame(vec![]);
            screen
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.app.pump_demo();
            let mut output = self.ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.viewport)),
                    events,
                    ..Default::default()
                },
                |ui| self.app.paint_window(ui),
            );
            output.textures_delta.clear();
        }

        fn key(&mut self, key: Key) {
            for pressed in [true, false] {
                self.frame(vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]);
            }
        }

        fn tab_to(&mut self, id: Id) {
            for _ in 0..32 {
                if self.ctx.memory(|memory| memory.has_focus(id)) {
                    return;
                }
                self.key(Key::Tab);
            }
            panic!("Tab did not reach {id:?}");
        }

        fn click(&mut self, id: Id) {
            let hit = self.ctx.read_response(id).expect("control was drawn").rect;
            assert!(
                Rect::from_min_size(egui::Pos2::ZERO, self.viewport).contains_rect(hit),
                "{hit:?}"
            );
            let pos = hit.center();
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
                if pressed {
                    assert!(
                        self.ctx
                            .read_response(id)
                            .unwrap()
                            .is_pointer_button_down_on(),
                        "{id:?} accepts the pointer"
                    );
                }
            }
        }

        fn notification_requests(&self) -> Vec<yaac_protocol::attach::NotificationSettings> {
            self.app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .filter_map(|(_, method, params)| {
                    if method != yaac_core::client::hub_names::SETTINGS_UPDATE {
                        return None;
                    }
                    serde_json::from_value(params.get("notifications")?.clone()).ok()
                })
                .collect()
        }
    }

    #[test]
    fn notifications_toggles_and_sound_send_exact_changes_at_the_minimum_window() {
        let mut screen = Screen::open(Page::Notifications);
        let mut expected = screen.app.client.state.hub.notifications;
        assert_eq!(expected, Default::default());
        assert!(screen.notification_requests().is_empty());

        let toggles: [(
            &str,
            fn(&mut yaac_protocol::attach::NotificationSettings) -> &mut bool,
        ); 3] = [
            ("desktopRequests", |prefs| &mut prefs.enabled),
            ("includeQuestions", |prefs| &mut prefs.include_questions),
            ("playSound", |prefs| &mut prefs.sound),
        ];
        let mut updates = vec![];
        for (key, field) in toggles {
            assert!(*field(&mut expected));
            *field(&mut expected) = false;
            assert_ne!(screen.app.client.state.hub.notifications, expected);
            screen.click(Id::unique(format!("settings.row.{key}.toggle")));
            updates.push(expected);
            assert_eq!(screen.app.client.state.hub.notifications, expected);
            assert_eq!(screen.notification_requests(), updates);
        }

        let sound = Id::unique("settings.row.notificationSound.choice");
        screen.tab_to(sound);
        screen.key(Key::Enter);
        assert_eq!(
            screen.app.ui.menu,
            Some(Menu::Preference(SettingId::NotificationSound))
        );
        assert_eq!(
            screen.notification_requests(),
            updates,
            "opening does not apply a selection"
        );
        screen.key(Key::ArrowDown);
        assert_eq!(expected.sound_choice, NotificationSound::Reminder);
        expected.sound_choice = NotificationSound::Default;
        assert_ne!(screen.app.client.state.hub.notifications, expected);
        screen.key(Key::Enter);
        updates.push(expected);
        assert_eq!(screen.app.client.state.hub.notifications, expected);
        assert_eq!(screen.notification_requests(), updates);
        assert!(screen.ctx.memory(|memory| memory.has_focus(sound)));

        screen.key(Key::Space);
        assert_eq!(
            screen.app.ui.menu,
            Some(Menu::Preference(SettingId::NotificationSound))
        );
        screen.key(Key::Escape);
        assert_eq!(screen.app.ui.menu, None);
        assert!(screen.app.ui.settings);
        assert!(screen.ctx.memory(|memory| memory.has_focus(sound)));
        assert_eq!(screen.notification_requests(), updates);
    }
}
