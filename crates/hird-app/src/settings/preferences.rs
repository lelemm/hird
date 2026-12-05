//! Paint the preference pages from core and send their effects through the existing owners.

use egui::{Id, Rect, Response, Sense, Ui, pos2, vec2};
use hird_core::design::sheet::{ButtonVariant, SelectorStyle};
use hird_core::design::{control, row, settings, space, text};
use hird_core::display::{Host, Renderer};
use hird_core::settings::preferences::{
    self as model, Choice, Control, PreferencesPage, Row, SettingId,
};
use hird_protocol::attach::NotificationSound;

use crate::anchors::Anchor;
use crate::app::{Menu, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_side};

use super::{heading, single_line, tip};

pub(super) fn notifications(ui: &mut Ui, app: &mut HirdApp) {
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

pub(super) fn window(ui: &mut Ui, app: &mut HirdApp) {
    window_for_host(ui, app, crate::tray::Shell::supported());
}

fn window_for_host(ui: &mut Ui, app: &mut HirdApp, tray_supported: bool) {
    let device = crate::voice_language::settings_device_language(app);
    let view = model::window(model::WindowInput {
        host: Host::current(),
        built: crate::display::built(),
        tray_supported,
        tray_on_close: app.ui.tray_on_close,
        voice_language: &app.ui.voice_language,
        device_language: device.as_deref(),
        display: &app.display.file,
        in_use: &app.display.in_use,
        started_with: app.display.started_with,
    });
    for (id, value) in paint(ui, app, &view) {
        match (id, value) {
            (SettingId::Tray, Value::Toggle(on)) => app.ui.tray_on_close = on,
            (SettingId::VoiceLanguage, Value::Choice(id)) => {
                app.ui.voice_language = if id == model::DEVICE_LANGUAGE {
                    String::new()
                } else {
                    id
                };
            }
            (SettingId::Renderer, Value::Choice(id)) => {
                if let Some(renderer) = Renderer::from_id(&id) {
                    app.display.choose(renderer);
                }
            }
            (SettingId::RetryRenderer, Value::Action) => {
                app.display.choose(app.display.file.renderer)
            }
            _ => {}
        }
    }
}

pub(super) fn terminal(ui: &mut Ui, app: &mut HirdApp) {
    let view = model::terminal(app.ui.terminal);
    for (id, value) in paint(ui, app, &view) {
        match (id, value) {
            (SettingId::CopyOnSelect, Value::Toggle(on)) => app.ui.terminal.copy_on_select = on,
            (SettingId::CtrlVToShell, Value::Toggle(on)) => app.ui.terminal.ctrl_v_to_shell = on,
            (SettingId::ConfirmMultilinePaste, Value::Toggle(on)) => {
                app.ui.terminal.confirm_multiline_paste = on;
            }
            _ => {}
        }
    }
}

pub(super) fn approvals(ui: &mut Ui, app: &mut HirdApp) {
    let original = app.client.state.hub.explanations.clone();
    let mut chosen = original.clone();
    let view = model::approvals(&app.client.state);
    for (id, value) in paint(ui, app, &view) {
        let Value::Choice(value) = value else {
            continue;
        };
        let Ok(model) = serde_json::from_str(&value) else {
            continue;
        };
        match id {
            SettingId::ApprovalMain => chosen.main = model,
            SettingId::ApprovalFallback => chosen.fallback = model,
            _ => {}
        }
    }
    if chosen != original {
        app.client.set_explanations(chosen);
    }
}

enum Value {
    Toggle(bool),
    Choice(String),
    Action,
}

fn paint(ui: &mut Ui, app: &mut HirdApp, page: &PreferencesPage) -> Vec<(SettingId, Value)> {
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
        Control::Action { label } => ux::button_size(ui, &quiet(label)).x,
        Control::ReadOnly { value } => {
            ux_side::width(ui, value, ux::font(text::UI)).min(settings::CHOICE_MAX)
        }
    }
}

fn quiet(label: &str) -> ux::ButtonText<'_> {
    ux::ButtonText {
        variant: ButtonVariant::Quiet,
        label,
        hint: None,
    }
}

fn paint_row(
    ui: &mut Ui,
    app: &mut HirdApp,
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
    let read_only = matches!(row.control, Control::ReadOnly { .. });
    let height = label_height + if stacked && !read_only { row::ONE } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let width = if stacked && read_only {
        rect.width() - control_width(ui, &row.control) - space::L
    } else if stacked {
        rect.width()
    } else {
        name_width
    };
    let center_y = rect.bottom() - if stacked { row::ONE } else { label_height } / 2.0;
    let text_height = text::UI.line + row.caption.as_ref().map_or(0.0, |_| text::CAPTION.line);
    let label = Rect::from_min_size(
        pos2(rect.left(), rect.top() + (label_height - text_height) / 2.0),
        vec2(width, text::UI.line),
    );
    let color = if row.inert.is_some() { p.text2 } else { p.text };
    let ink = single_line(ui, label, row.name, text::UI, color, false);
    let name = ui.interact(label, Id::unique((&id, "name")), Sense::hover());
    name.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Label, true, row.name);
        info.hint_text = row.inert.map(str::to_owned);
        info
    });
    if let Some(reason) = row.inert {
        name.on_hover_text(reason);
    } else if ux_side::width(ui, row.name, ux::font(text::UI)) > width {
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
            row.inert,
        )
        .clicked()
        .then_some(Value::Toggle(!on)),
        Control::Choice(choice) => selector(
            ui,
            app,
            row.id,
            row.name,
            choice,
            rect.right(),
            center_y,
            row.inert,
        )
        .map(Value::Choice),
        Control::Action { label } => {
            let button = quiet(label);
            let size = ux::button_size(ui, &button);
            let rect = Rect::from_min_size(
                pos2(
                    rect.right() - size.x + control::PAD_X,
                    center_y - size.y / 2.0,
                ),
                size,
            );
            let id = format!("{id}.action.{}", row.id.as_str());
            let response = ui.interact(rect, Id::unique(&id), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *label));
            let state = ux_side::state(&response, &id);
            ux_side::record_visible(ui, id, ux::paint_button(ui, &p, rect, state, &button));
            if response.gained_focus() {
                response.scroll_to_me(None);
            }
            response.clicked().then_some(Value::Action)
        }
        Control::ReadOnly { value } => {
            let slot = Rect::from_min_max(
                pos2(label.right() + space::L, label.top()),
                pos2(rect.right(), label.bottom()),
            );
            let ink = single_line(ui, slot, value, text::UI, p.text2, true);
            let response = ui.interact(ink, Id::unique((&id, "status")), Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, value));
            if ux_side::width(ui, value, ux::font(text::UI)) > slot.width() {
                response.on_hover_text(value);
            }
            ux_side::record_visible(
                ui,
                format!("{id}.status"),
                Anchor {
                    visual: slot,
                    hit: None,
                    text: Some(ink),
                },
            );
            None
        }
    }
}

pub(crate) fn toggle(
    ui: &Ui,
    p: &Palette,
    name: &str,
    id: &str,
    right: f32,
    y: f32,
    on: bool,
    disabled: Option<&str>,
    inert: Option<&str>,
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
        info.hint_text = disabled.or(inert).map(str::to_owned);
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
    } else if let Some(reason) = inert {
        tip(ui, p, &response, id, reason, state.focused);
    }
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response
}

pub(crate) fn selector(
    ui: &mut Ui,
    app: &mut HirdApp,
    setting: SettingId,
    name: &str,
    choice: &Choice,
    right: f32,
    y: f32,
    inert: Option<&str>,
) -> Option<String> {
    let p = app.p;
    let id = format!("settings.row.{}.choice", setting.as_str());
    let label = choice.label.as_str();
    let natural_width = ux_side::width(ui, label, ux::font(text::UI));
    let width = natural_width.min(settings::CHOICE_MAX);
    let value_box = Rect::from_min_size(
        pos2(right - width, y - text::UI.line / 2.0),
        vec2(width, text::UI.line),
    );
    let hit = Rect::from_center_size(
        value_box.center(),
        vec2(width + 2.0 * settings::CHOICE_HIT_PAD, control::HEIGHT),
    );
    let response = ui.interact(hit, Id::unique(&id), Sense::click());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name);
        info.current_text_value = Some(choice.label.clone());
        info.hint_text = inert.map(str::to_owned).or_else(|| {
            choice
                .options
                .iter()
                .find(|option| option.id == choice.selected)?
                .native_label
                .clone()
        });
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
    let ink = single_line(ui, value_box, label, text::UI, p.text, true);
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
        if let Some(reason) = inert {
            tip(ui, &p, &response, &id, reason, state.focused);
        } else if natural_width > width {
            response.on_hover_text(label);
        }
        return None;
    }
    let scope = format!("settings.{}", setting.as_str());
    let mut entries = vec![ux_side::Entry::Scope(scope.clone())];
    entries.extend(choice.options.iter().map(|option| {
        ux_side::Entry::Item(ux_side::MenuRow {
            native_label: option.native_label.clone(),
            disabled: option.disabled.is_some(),
            reason: option.disabled.clone(),
            ..ux_side::MenuRow::new(&option.label)
                .checked(option.id == choice.selected)
                .id(format!("{scope}.{}", option.id))
        })
    }));
    let layout = hird_core::design::menu::SETTINGS_SELECTOR;
    let edge = if layout.right_aligned { ux_side::AnchorEdge::Right } else { ux_side::AnchorEdge::Left };
    let picked = ux_side::selector_menu(ui, &p, &response, &entries, edge, &mut open)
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
#[path = "preferences_review.rs"]
mod review;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, tests::demo_app};
    use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput};
    use hird_core::settings::Page;

    pub(super) struct Screen {
        pub(super) ctx: Context,
        pub(super) app: HirdApp,
        pub(super) viewport: egui::Vec2,
        paint: fn(&mut Ui, &mut HirdApp),
        copied: Option<String>,
    }

    impl Screen {
        pub(super) fn open(page: Page) -> Self {
            Self::with_painter(page, |ui, app| app.paint_window(ui))
        }

        fn with_painter(page: Page, paint: fn(&mut Ui, &mut HirdApp)) -> Self {
            let ctx = Context::default();
            let mut app = demo_app(&ctx);
            app.apply(vec![Action::SettingsPage(page)]);
            let viewport = egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE);
            let mut screen = Self {
                ctx,
                app,
                viewport,
                paint,
                copied: None,
            };
            screen.frame(vec![]);
            screen.frame(vec![]);
            screen
        }

        pub(super) fn frame(&mut self, events: Vec<Event>) {
            self.app.pump_demo();
            self.app
                .catalog_settings
                .upkeep(&mut self.app.client, &self.ctx);
            let mut output = self.ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.viewport)),
                    events,
                    ..Default::default()
                },
                |ui| (self.paint)(ui, &mut self.app),
            );
            output.textures_delta.clear();
            if let Some(text) = output
                .platform_output
                .commands
                .into_iter()
                .find_map(|command| match command {
                    egui::OutputCommand::CopyText(value) => Some(value),
                    _ => None,
                })
            {
                self.copied = Some(text);
            }
        }

        pub(super) fn key(&mut self, key: Key) {
            self.key_with(key, Modifiers::NONE);
        }

        pub(super) fn key_with(&mut self, key: Key, modifiers: Modifiers) {
            for pressed in [true, false] {
                self.frame(vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                }]);
            }
        }

        pub(super) fn tab_to(&mut self, id: Id) {
            for _ in 0..96 {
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
            self.click_at(id, hit.center());
        }

        pub(super) fn click_at(&mut self, id: Id, pos: egui::Pos2) {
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

        fn notification_requests(&self) -> Vec<hird_protocol::attach::NotificationSettings> {
            self.app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .filter_map(|(_, method, params)| {
                    if method != hird_core::client::hub_names::SETTINGS_UPDATE {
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
        let mut expected = hird_protocol::attach::NotificationSettings::default();
        assert_eq!(screen.app.client.state.hub.notifications, expected);
        assert!(screen.notification_requests().is_empty());

        let toggles: [(
            &str,
            fn(&mut hird_protocol::attach::NotificationSettings) -> &mut bool,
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

    #[test]
    fn android_toggle_sends_the_new_tailscale_setting_once() {
        let mut screen = Screen::open(Page::Android);
        screen.app.client.state.hub.tailscale_attach = Some(false);
        screen.frame(vec![]);
        let requests = |screen: &Screen| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .into_iter()
                .filter_map(|(_, method, params)| {
                    (method == hird_core::client::hub_names::SETTINGS_UPDATE)
                        .then(|| params["tailscaleAttach"].as_bool())
                        .flatten()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(screen.app.client.state.hub.tailscale_attach, Some(false));
        assert!(requests(&screen).is_empty());
        screen.tab_to(Id::unique("settings.row.tailscaleAttach.toggle"));
        screen.key(Key::Space);
        screen.frame(vec![]);
        assert_eq!(requests(&screen), vec![true]);
    }

    #[test]
    fn advanced_can_change_send_key() {
        use hird_core::prefs::SendKey;
        let mut screen = Screen::open(Page::Advanced);
        screen.app.ui.send_key = SendKey::Enter;
        let choice = Id::unique("settings.row.sendKey.choice");
        screen.tab_to(choice);
        screen.key(Key::Enter);
        assert_eq!(screen.app.ui.send_key, SendKey::Enter);
        screen.key(Key::End);
        screen.key(Key::Enter);
        assert_eq!(screen.app.ui.send_key, SendKey::CtrlEnter);
    }

    #[test]
    fn clear_cache_requires_confirmation_and_cancel_or_escape_clear_nothing() {
        let mut screen = Screen::open(Page::Advanced);
        let count = |screen: &Screen| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .filter(|(_, method, _)| method == hird_core::client::hub_names::CACHE_CLEAR)
                .count()
        };
        let opener = Id::unique("settings.row.clearCache.action.activate");
        let dialog = Id::unique(("ux-dialog", "clearCache"));
        let cancel = dialog.with("action.cancel");
        let confirm = dialog.with("action.confirm");

        for leave in [Key::Escape, Key::Space] {
            screen.tab_to(opener);
            assert!(!screen.app.ui.set.clear_cache_confirm);
            assert_eq!(count(&screen), 0);
            screen.key(Key::Enter);
            screen.frame(vec![]);
            assert!(screen.app.ui.set.clear_cache_confirm);
            assert!(screen.ctx.memory(|m| m.has_focus(cancel)));
            assert_eq!(count(&screen), 0);
            screen.key(leave);
            screen.frame(vec![]);
            assert!(!screen.app.ui.set.clear_cache_confirm);
            assert!(screen.app.ui.settings);
            assert!(screen.ctx.memory(|m| m.has_focus(opener)));
            assert_eq!(count(&screen), 0);
        }

        assert!(!screen.app.ui.set.clear_cache_confirm);
        assert_eq!(count(&screen), 0);
        screen.key(Key::Enter);
        screen.frame(vec![]);
        assert!(screen.ctx.memory(|m| m.has_focus(cancel)));
        screen.tab_to(confirm);
        screen.key(Key::Enter);
        screen.frame(vec![]);
        assert!(screen.app.ui.set.clear_cache_confirm);
        assert_eq!(count(&screen), 0);
        screen.key(Key::Space);
        screen.frame(vec![]);
        assert!(!screen.app.ui.set.clear_cache_confirm);
        assert_eq!(count(&screen), 1);
        assert!(screen.ctx.memory(|m| m.has_focus(opener)));
    }

    #[cfg(feature = "hub")]
    #[test]
    fn hubs_add_saves_the_address_and_label_and_returns_focus_to_the_opener() {
        use crate::app::{
            DeskHubs,
            hubs::{SavedHub, SavedHubs},
        };
        let mut screen = Screen::open(Page::Hubs);
        screen.app.desk_hubs = Some(DeskHubs::for_test(SavedHubs::in_memory(
            vec![SavedHub::default()],
            0,
        )));
        screen.frame(vec![]);
        let opener = Id::unique("settings.section.savedHubs.action.add");
        let address = Id::unique("settings.flow.addHub.field.address");
        let label = Id::unique("settings.flow.addHub.field.label");
        screen.tab_to(opener);
        screen.key(Key::Enter);
        assert!(screen.ctx.memory(|memory| memory.has_focus(address)));
        screen.frame(vec![Event::Text("workstation.example.test:9876".into())]);
        screen.tab_to(label);
        screen.frame(vec![Event::Text("Workstation".into())]);
        let submit = Id::unique("settings.flow.addHub.action.submit");
        screen.tab_to(submit);
        assert!(screen.ctx.memory(|memory| memory.has_focus(submit)));
        assert_eq!(screen.app.hub_rows().len(), 1);
        screen.key(Key::Space);
        assert!(!screen.app.ui.set.hub_add_open);
        assert!(screen.ctx.memory(|memory| memory.has_focus(opener)));
        let hubs = screen.app.hub_rows();
        assert_eq!(hubs.len(), 2);
        assert_eq!(hubs[1].key, "workstation.example.test:9876");
        assert_eq!(hubs[1].name, "Workstation");
    }

    #[cfg(feature = "hub")]
    #[test]
    fn hubs_saved_remove_opens_on_cancel_and_removes_only_the_displayed_hub() {
        use crate::app::{
            DeskHubs,
            hubs::{SavedHub, SavedHubs},
        };

        let mut screen = Screen::open(Page::Hubs);
        let remote = SavedHub {
            address: Some("workstation.example.test:9876".into()),
            label: Some("Workstation".into()),
            ..Default::default()
        };
        let other = SavedHub {
            address: Some("lab.example.test:9876".into()),
            ..Default::default()
        };
        let remote_key = remote.key();
        let other_key = other.key();
        screen.app.desk_hubs = Some(DeskHubs::for_test(SavedHubs::in_memory(
            vec![SavedHub::default(), remote, other],
            0,
        )));
        screen.frame(vec![]);
        let remove = Id::unique(format!("settings.row.hub.{remote_key}.action.remove"));
        let dialog = Id::unique(("ux-dialog", "hubRemoveSaved"));
        let cancel = dialog.with("action.cancel");
        let confirm = dialog.with("action.confirm");
        let keys = |screen: &Screen| {
            screen
                .app
                .hub_rows()
                .into_iter()
                .map(|row| row.key)
                .collect::<Vec<_>>()
        };
        assert!(keys(&screen).contains(&remote_key));
        screen.tab_to(remove);
        screen.key(Key::Enter);
        screen.frame(vec![]);
        assert!(screen.ctx.memory(|memory| memory.has_focus(cancel)));
        assert!(keys(&screen).contains(&remote_key));
        screen.key(Key::Escape);
        assert!(screen.app.ui.hub_remove_confirm.is_none());
        assert!(keys(&screen).contains(&remote_key));

        screen.tab_to(remove);
        screen.key(Key::Enter);
        screen.frame(vec![]);
        assert!(screen.ctx.memory(|memory| memory.has_focus(cancel)));
        screen.tab_to(confirm);
        screen.key(Key::Enter);
        assert!(keys(&screen).contains(&remote_key));
        assert!(screen.app.ui.hub_remove_confirm.is_some());
        screen.key(Key::Space);
        assert!(!keys(&screen).contains(&remote_key));
        assert!(keys(&screen).contains(&other_key));
    }

    #[cfg(feature = "hub")]
    #[test]
    fn transfer_confirmation_sends_exactly_one_request_for_the_selected_destination() {
        use hird_protocol::attach::{HubTransferCandidate, names};
        let mut screen = Screen::open(Page::Advanced);
        let target = hird_protocol::TargetId::new("devbox");
        screen.app.client.state.hub.transfer_candidates = Some(Ok(vec![
            HubTransferCandidate {
                target_id: target.clone(),
                label: "devbox".into(),
                eligible: true,
                reason: None,
                warning: None,
            },
            HubTransferCandidate {
                target_id: "staging".into(),
                label: "staging".into(),
                eligible: false,
                reason: Some("Offline".into()),
                warning: None,
            },
        ]));
        screen.frame(vec![]);
        assert!(screen.app.ui.transfer_target.is_none());
        screen.tab_to(Id::unique("settings.row.transferTarget.choice"));
        screen.key(Key::Enter);
        screen.key(Key::Home);
        screen.key(Key::Enter);
        assert_eq!(screen.app.ui.transfer_target.as_ref(), Some(&target));
        let requests = |screen: &Screen| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .into_iter()
                .filter(|(_, method, _)| method == names::TRANSFER_START)
                .collect::<Vec<_>>()
        };
        assert!(requests(&screen).is_empty());
        screen.tab_to(Id::unique("settings.row.transferStart.action.activate"));
        screen.key(Key::Enter);
        screen.frame(vec![]);
        let dialog = Id::unique(("ux-dialog", "hubTransfer"));
        assert!(
            screen
                .ctx
                .memory(|memory| memory.has_focus(dialog.with("action.cancel")))
        );
        screen.tab_to(dialog.with("action.confirm"));
        screen.key(Key::Enter);
        screen.frame(vec![]);
        assert!(requests(&screen).is_empty());
        screen.key(Key::Space);
        screen.frame(vec![]);
        let starts = requests(&screen);
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].2["targetId"], target.as_str());
    }

    #[test]
    fn about_refresh_requests_components_and_copy_reads_the_current_handoff() {
        let mut screen = Screen::open(Page::About);
        let count = |screen: &Screen| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .filter(|(_, method, _)| method == hird_protocol::attach::names::TARGETS_LIST)
                .count()
        };
        let before = count(&screen);
        screen.tab_to(Id::unique("settings.section.components.action.refresh"));
        screen.key(Key::Space);
        screen.frame(vec![]);
        assert_eq!(count(&screen), before + 1);
        screen.app.troubleshoot.open = true;
        screen.app.troubleshoot.report = "Original report".into();
        screen.copied = None;
        screen.frame(vec![]);
        screen.tab_to(Id::unique("settings.flow.troubleshoot.field.report"));
        screen.key_with(Key::A, Modifiers::COMMAND);
        let edited = "The edited developer handoff.\nSecond line.";
        screen.frame(vec![Event::Paste(edited.into())]);
        assert_eq!(screen.app.troubleshoot.report, edited);
        screen.tab_to(Id::unique("settings.flow.troubleshoot.action.copy"));
        assert_eq!(screen.copied, None);
        screen.key(Key::Space);
        assert_eq!(screen.copied.as_deref(), Some(edited));
    }

    #[test]
    fn providers_refresh_toggle_and_remove_dispatch_to_the_selected_instance() {
        use hird_core::settings::providers_view;
        use hird_protocol::{TargetId, methods::names as methods};

        let mut screen = Screen::open(Page::Providers);
        let target = TargetId::new("devbox");
        assert_ne!(screen.app.ui.set.providers_target.as_ref(), Some(&target));
        screen.click(Id::unique("settings.row.providerTarget.choice"));
        screen.key(Key::Home);
        let index = screen
            .app
            .client
            .state
            .targets
            .iter()
            .position(|record| record.entry.id == target)
            .unwrap();
        for _ in 0..index {
            screen.key(Key::ArrowDown);
        }
        screen.key(Key::Enter);
        assert_eq!(screen.app.ui.set.providers_target.as_ref(), Some(&target));
        for _ in 0..3 {
            screen.frame(vec![]);
        }

        let view = providers_view(&screen.app.client.state, &target).unwrap();
        let row = view
            .rows
            .iter()
            .find(|item| item.editable && item.enabled)
            .unwrap();
        let instance = row.instance.clone();
        let prefix = format!("settings.row.provider.{target}.{instance}");
        let requests = |screen: &Screen, method: &str| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .into_iter()
                .filter(|(_, name, _)| name == method)
                .collect::<Vec<_>>()
        };

        assert!(requests(&screen, methods::PROVIDER_REFRESH).is_empty());
        screen.click(Id::unique("settings.section.providerTarget.action"));
        screen.frame(vec![]);
        assert_eq!(
            requests(&screen, methods::PROVIDER_REFRESH),
            vec![(
                Some(target.clone()),
                methods::PROVIDER_REFRESH.into(),
                serde_json::json!({})
            )]
        );
        assert!(requests(&screen, methods::PROVIDER_INSTANCE_UPDATE).is_empty());
        let toggle = Id::unique(format!("{prefix}.toggle"));
        screen.tab_to(toggle);
        screen.key(Key::Space);
        screen.frame(vec![]);
        let updates = requests(&screen, methods::PROVIDER_INSTANCE_UPDATE);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0.as_ref(), Some(&target));
        assert_eq!(updates[0].2["id"], instance.as_str());
        assert_eq!(updates[0].2["enabled"], false);

        let remove = Id::unique(format!("{prefix}.action.remove"));
        screen.tab_to(remove);
        assert!(requests(&screen, methods::PROVIDER_INSTANCE_REMOVE).is_empty());
        screen.key(Key::Enter);
        assert!(requests(&screen, methods::PROVIDER_INSTANCE_REMOVE).is_empty());
        screen.key(Key::Space);
        screen.frame(vec![]);
        let removals = requests(&screen, methods::PROVIDER_INSTANCE_REMOVE);
        assert_eq!(removals.len(), 1);
        assert_eq!(removals[0].0.as_ref(), Some(&target));
        assert_eq!(removals[0].2["id"], instance.as_str());
    }

    #[test]
    fn approvals_updates_then_clears_both_slots_from_runtime_choices() {
        use hird_protocol::{Capability, ExplanationModel, ModelId};

        let mut screen = Screen::open(Page::Approvals);
        let targets: Vec<_> = screen
            .app
            .client
            .state
            .targets
            .iter()
            .filter(|target| target.connected())
            .map(|target| target.entry.id.clone())
            .collect();
        for target in &targets {
            screen.app.client.list_instances(target);
        }
        for _ in 0..3 {
            screen.frame(vec![]);
        }
        let mut providers = screen.app.client.state.targets.iter_mut()
            .flat_map(|target| target.providers.iter_mut());
        let provider = providers.next().expect("the local demo instance");
        assert!(provider.capabilities.contains(&Capability::CommandExplanations));
        let instance = provider.instance.clone();
        let main_model = ModelId::new("approval-main-fixture");
        let fallback_model = ModelId::new("approval-fallback-fixture");
        provider.models.truncate(2);
        for (model, id) in provider.models.iter_mut().zip([&main_model, &fallback_model]) {
            model.id = id.clone();
            model.hidden = false;
        }
        for other in providers {
            other.capabilities.retain(|cap| *cap != Capability::CommandExplanations);
        }
        screen.frame(vec![]);

        let requests = |screen: &Screen| -> Vec<hird_protocol::ExplanationModels> {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .filter_map(|(_, method, params)| {
                    if method != hird_core::client::hub_names::SETTINGS_UPDATE {
                        return None;
                    }
                    serde_json::from_value(params.get("explanations")?.clone()).ok()
                })
                .collect()
        };
        assert!(requests(&screen).is_empty());
        let main = Id::unique("settings.row.approvalMain.choice");
        let fallback = Id::unique("settings.row.approvalFallback.choice");
        let mut wanted = hird_protocol::ExplanationModels::default();
        let mut sent = Vec::new();
        for (row, slot, index, model) in [
            (main, SettingId::ApprovalMain, 1, Some(&main_model)),
            (fallback, SettingId::ApprovalFallback, 2, Some(&fallback_model)),
            (main, SettingId::ApprovalMain, 0, None),
            (fallback, SettingId::ApprovalFallback, 0, None),
        ] {
            let value = model.map(|model| ExplanationModel { instance: instance.clone(), model: model.clone() });
            match slot {
                SettingId::ApprovalMain => wanted.main = value,
                SettingId::ApprovalFallback => wanted.fallback = value,
                _ => unreachable!(),
            }
            assert_ne!(screen.app.client.state.hub.explanations, wanted);
            screen.tab_to(row);
            screen.key(Key::Enter);
            assert_eq!(screen.app.ui.menu, Some(Menu::Preference(slot)));
            assert_eq!(requests(&screen), sent);
            screen.key(Key::Home);
            for _ in 0..index {
                screen.key(Key::ArrowDown);
            }
            screen.key(Key::Enter);
            sent.push(wanted.clone());
            assert_eq!(screen.app.client.state.hub.explanations, wanted);
            assert_eq!(requests(&screen), sent);
        }
    }

    #[test]
    fn window_shows_renderer_info_and_retries_the_stored_choice() {
        let mut screen = Screen::open(Page::Window);
        let renderer = Id::unique("settings.row.renderer.choice");
        let built = crate::display::built();
        let host = Host::current();
        if Renderer::WindowsWpf.offered(host, built) {
            let next = hird_core::display::offered(host, built)[1];
            assert_eq!(screen.app.display.file.renderer, Renderer::Auto);
            assert!(!screen.app.display.restart_needed());
            screen.click(renderer);
            assert_eq!(screen.app.display.file.renderer, Renderer::Auto);
            screen.key(Key::ArrowDown);
            screen.key(Key::Enter);
            assert_eq!(screen.app.display.file.renderer, next);
            assert!(screen.app.display.restart_needed());
        } else {
            assert!(screen.ctx.read_response(renderer).is_none());
        }
        let stored = screen.app.display.file.renderer;
        screen.app.display.file.crashed = Some(stored);
        screen.frame(vec![]);
        assert_eq!(screen.app.display.file.crashed, Some(stored));
        screen.click(Id::unique(
            "settings.row.retryRenderer.action.retryRenderer",
        ));
        assert_eq!(screen.app.display.file.crashed, None);
        assert_eq!(screen.app.display.file.renderer, stored);
    }

    #[test]
    fn window_voice_menu_scrolls_to_and_selects_the_last_language() {
        let mut screen = Screen::open(Page::Window);
        let trigger = Id::unique("settings.row.voiceLanguage.choice");
        screen.tab_to(trigger);
        assert!(screen.app.ui.voice_language.is_empty());
        screen.key(Key::Enter);
        screen.key(Key::End);
        for _ in 0..24 {
            screen.frame(vec![]);
        }
        let languages = hird_core::voice_language::CHOICES;
        let (last, _) = languages.last().unwrap();
        let last_row = trigger.with("options").with(languages.len() + 1);
        assert!(screen.app.ui.voice_language.is_empty());
        screen.click(last_row);
        assert_eq!(screen.app.ui.prefs().voice_language, *last);
        assert!(screen.ctx.memory(|memory| memory.has_focus(trigger)));

        screen.key(Key::Enter);
        assert_eq!(
            screen.app.ui.menu,
            Some(Menu::Preference(SettingId::VoiceLanguage))
        );
        assert_eq!(screen.app.ui.prefs().voice_language, *last);
        screen.key(Key::Home);
        screen.key(Key::Enter);
        assert!(screen.app.ui.prefs().voice_language.is_empty());
    }

    #[test]
    fn voice_language_type_ahead_matches_native_names_without_activating_until_enter() {
        let mut screen = Screen::open(Page::Window);
        let trigger = Id::unique("settings.row.voiceLanguage.choice");
        screen.tab_to(trigger);
        for (typed, expected) in [("deu", "de-DE"), ("日本", "ja-JP")] {
            assert_ne!(screen.app.ui.voice_language, expected);
            let before = screen.app.ui.voice_language.clone();
            screen.key(Key::Enter);
            assert_eq!(
                screen.app.ui.menu,
                Some(Menu::Preference(SettingId::VoiceLanguage))
            );
            screen.frame(vec![Event::Text(typed.into())]);
            assert_eq!(screen.app.ui.voice_language, before);
            screen.key(Key::Enter);
            assert_eq!(screen.app.ui.voice_language, expected);
            assert!(screen.ctx.memory(|memory| memory.has_focus(trigger)));
        }
    }

    #[test]
    fn window_tray_toggle_changes_the_preference_only_when_available() {
        let id = Id::unique("settings.row.tray.toggle");
        for supported in [true, false] {
            let mut screen = Screen::with_painter(
                Page::Window,
                if supported {
                    |ui, app| {
                        let rect = ui.max_rect().shrink(space::XL);
                        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                            window_for_host(ui, app, true)
                        });
                    }
                } else {
                    |ui, app| {
                        let rect = ui.max_rect().shrink(space::XL);
                        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                            window_for_host(ui, app, false)
                        });
                    }
                },
            );
            screen.app.ui.tray_on_close = false;
            screen.frame(vec![]);
            assert!(!screen.app.ui.prefs().tray_on_close);
            screen.tab_to(id);
            screen.key(Key::Space);
            assert_eq!(screen.app.ui.prefs().tray_on_close, supported);
        }
    }
    #[test]
    fn appearance_stepper_and_runtime_font_choices_update_the_persisted_preferences() {
        use hird_core::settings::appearance::FONT_SIZE_DEFAULT;

        let mut screen = Screen::open(Page::Appearance);
        assert_eq!(screen.app.ui.font_size, FONT_SIZE_DEFAULT);
        screen.click(Id::unique("settings.row.fontSize.action.larger"));
        assert_eq!(screen.app.ui.prefs().font_size, FONT_SIZE_DEFAULT + 0.5);
        screen.frame(vec![]);
        screen.frame(vec![]);
        screen.click(Id::unique("settings.row.fontSize.action.smaller"));
        assert_eq!(screen.app.ui.prefs().font_size, FONT_SIZE_DEFAULT);
        screen.frame(vec![]);
        screen.frame(vec![]);
        screen.click(Id::unique("settings.row.fontSize.action.smaller"));
        assert_eq!(screen.app.ui.prefs().font_size, FONT_SIZE_DEFAULT - 0.5);
        screen.frame(vec![]);
        screen.frame(vec![]);
        screen.click(Id::unique("settings.row.fontSize.action.reset"));
        assert_eq!(screen.app.ui.prefs().font_size, FONT_SIZE_DEFAULT);

        screen.app.fonts.choices = vec![crate::fonts::Choice {
            id: "system:Fixture Sans".into(),
            label: "Fixture Sans".into(),
            native: Default::default(),
        }];
        screen.app.fonts.catalog_ready = true;
        screen.frame(vec![]);
        for (role, id, key) in [
            (
                crate::fonts::Role::Normal,
                "settings.row.normalFont.choice",
                SettingId::NormalFont,
            ),
            (
                crate::fonts::Role::Code,
                "settings.row.codeFont.choice",
                SettingId::CodeFont,
            ),
        ] {
            let trigger = Id::unique(id);
            assert!(role.get(&screen.app.ui.fonts).is_empty());
            screen.tab_to(trigger);
            screen.key(Key::Enter);
            assert_eq!(screen.app.ui.menu, Some(Menu::Preference(key)));
            screen.key(Key::ArrowDown);
            assert!(
                role.get(&screen.app.ui.fonts).is_empty(),
                "preview does not apply the font"
            );
            screen.key(Key::Enter);
            assert_eq!(
                role.get(&screen.app.ui.prefs().fonts),
                "system:Fixture Sans"
            );
        }
    }

    #[test]
    fn appearance_theme_mode_and_imported_rows_apply_the_selected_theme() {
        use hird_core::prefs::ThemePref;

        let mut screen = Screen::open(Page::Appearance);
        for data in [
            br##"{"name":"Original palette","colors":{"primary":"#446088"}}"##.as_slice(),
            br##"{"name":"Fixture palette","colors":{"primary":"#558899"}}"##.as_slice(),
        ] {
            let theme = hird_core::themes::Theme::parse(data).unwrap();
            std::sync::Arc::make_mut(&mut screen.app.ui.themes)
                .import(theme, false)
                .unwrap();
        }
        screen.app.ui.theme = ThemePref::System;
        screen.frame(vec![]);
        let mode = Id::unique("settings.row.themeMode.choice");
        for (index, expected) in [
            (1, ThemePref::Light),
            (2, ThemePref::Dark),
            (3, ThemePref::Custom),
            (0, ThemePref::System),
        ] {
            assert_ne!(screen.app.ui.prefs().theme, expected);
            screen.tab_to(mode);
            screen.key(Key::Enter);
            screen.key(Key::Home);
            for _ in 0..index {
                screen.key(Key::ArrowDown);
            }
            screen.key(Key::Enter);
            assert_eq!(screen.app.ui.prefs().theme, expected);
            assert!(
                screen
                    .ctx
                    .read_response(Id::unique("settings.action.importTheme"))
                    .is_some()
            );
        }
        assert_eq!(screen.app.ui.prefs().themes.selected, "Original palette");
        // Export is its own hit target; it must not activate the neighbouring theme row.
        struct CancelSave;
        impl crate::platform::PlatformHooks for CancelSave {}
        crate::platform::with_test_hooks(std::sync::Arc::new(CancelSave), || {
            screen.click(Id::unique("settings.action.exportTheme.Fixture palette"));
        });
        assert_eq!(screen.app.ui.prefs().theme, ThemePref::System);
        assert_eq!(screen.app.ui.prefs().themes.selected, "Original palette");
        screen.click(Id::unique("settings.row.theme.Fixture palette"));
        assert_eq!(screen.app.ui.prefs().theme, ThemePref::Custom);
        assert_eq!(screen.app.ui.prefs().themes.selected, "Fixture palette");
        assert!(
            screen
                .ctx
                .read_response(Id::unique("settings.action.importTheme"))
                .is_some()
        );
    }

    #[test]
    fn keyboard_waits_for_the_opening_key_release_and_applies_explicit_actions() {
        use hird_core::commands::Cmd;
        use hird_core::keys::Chord;

        let mut screen = Screen::open(Page::Keyboard);
        let slot = Id::unique("settings.row.key.commander.shortcut");
        let command = Cmd::Commander;
        let original = screen.app.ui.bindings.chords(command);
        screen.tab_to(slot);
        assert!(screen.app.ui.set.keys.recording.is_none());
        screen.key(Key::Space);
        assert_eq!(screen.app.ui.set.keys.recording, Some(command));
        screen.key(Key::Escape);
        assert!(screen.app.ui.set.keys.recording.is_none());
        assert_eq!(screen.app.ui.bindings.chords(command), original);
        assert!(screen.ctx.memory(|memory| memory.has_focus(slot)));
        let event = |key, pressed, repeat| Event::Key {
            key,
            pressed,
            repeat,
            physical_key: Some(key),
            modifiers: Modifiers::NONE,
        };
        screen.frame(vec![event(Key::Enter, true, false)]);
        assert_eq!(screen.app.ui.set.keys.recording, Some(command));
        screen.frame(vec![event(Key::Enter, true, true)]);
        assert_eq!(screen.app.ui.bindings.chords(command), original);
        assert_eq!(screen.app.ui.set.keys.recording, Some(command));
        screen.frame(vec![event(Key::Enter, false, false)]);
        screen.key(Key::F20);
        assert_eq!(screen.app.ui.set.keys.recording, None);
        let captured = vec![Chord::key(false, false, false, "F20")];
        assert_ne!(original, captured);
        assert_eq!(screen.app.ui.bindings.chords(command), captured);

        screen.tab_to(Id::unique("settings.row.key.commander.action.clear"));
        screen.key(Key::Enter);
        assert_eq!(screen.app.ui.bindings.chords(command), captured);
        screen.key(Key::Space);
        assert!(screen.app.ui.bindings.chords(command).is_empty());

        screen.tab_to(Id::unique("settings.row.key.commander.action.reset"));
        assert_ne!(screen.app.ui.bindings.chords(command), original);
        screen.key(Key::Space);
        assert_eq!(screen.app.ui.bindings.chords(command), original);

        let toggle = Id::unique("settings.row.key.commander.toggle");
        screen.tab_to(toggle);
        assert!(!screen.app.ui.bindings.works_in_terminal(command));
        screen.key(Key::Space);
        assert!(screen.app.ui.bindings.works_in_terminal(command));

        let reset_all = Id::unique("settings.action.resetAllShortcuts");
        for _ in 0..12 {
            if screen.ctx.memory(|memory| memory.has_focus(reset_all)) {
                break;
            }
            screen.key_with(Key::Tab, Modifiers::SHIFT);
        }
        assert!(screen.ctx.memory(|memory| memory.has_focus(reset_all)));
        assert!(screen.app.ui.bindings.overrides.0.is_empty());
        assert!(screen.app.ui.bindings.works_in_terminal(command));
        screen.key(Key::Space);
        assert!(!screen.app.ui.bindings.works_in_terminal(command));
    }

    #[test]
    fn keyboard_conflict_opens_on_cancel_and_replaces_only_on_explicit_activation() {
        use hird_core::commands::Cmd;
        use hird_core::keys::Chord;
        let mut screen = Screen::open(Page::Keyboard);
        let opener = Id::unique("settings.row.key.commander.shortcut");
        let command = Cmd::Commander;
        let other = Cmd::SearchThreads;
        let chord = Chord::key(true, false, false, "K");
        assert_eq!(screen.app.ui.bindings.resolve(&chord), Some(other));
        screen.tab_to(opener);
        let base = Id::unique(("ux-dialog", "keyboardConflict"));
        let cancel = base.with("action.cancel");
        let replace = base.with("action.replace");

        for apply in [false, true] {
            screen.tab_to(opener);
            assert!(screen.app.ui.set.keys.conflict.is_none());
            assert_eq!(screen.app.ui.bindings.resolve(&chord), Some(other));
            screen.key(Key::Enter);
            assert_eq!(screen.app.ui.set.keys.recording, Some(command));
            screen.key_with(Key::K, Modifiers::CTRL);
            for _ in 0..4 {
                screen.frame(vec![]);
            }
            assert!(screen.ctx.memory(|memory| memory.has_focus(cancel)));
            if apply {
                screen.tab_to(replace);
                screen.key(Key::Enter);
                assert!(screen.app.ui.set.keys.conflict.is_some());
                assert_eq!(screen.app.ui.bindings.resolve(&chord), Some(other));
                screen.key(Key::Space);
            } else {
                screen.key(Key::Escape);
            }
            assert!(screen.app.ui.set.keys.conflict.is_none());
            assert!(screen.ctx.memory(|memory| memory.has_focus(opener)));
            assert_eq!(
                screen.app.ui.bindings.resolve(&chord),
                Some(if apply { command } else { other })
            );
        }
    }

    #[test]
    fn skills_name_and_editor_dispatch_save_and_explicit_removal_to_the_same_skill() {
        use hird_protocol::attach::names;
        let mut screen = Screen::open(Page::Skills);
        crate::catalog_settings::seed_demo_catalog(&mut screen.app);
        screen.frame(vec![]);
        let skill = "hird.release-notes";
        let requests = |screen: &Screen, method: &str| {
            screen
                .app
                .demo
                .as_ref()
                .unwrap()
                .requests()
                .into_iter()
                .filter_map(|(_, name, params)| (name == method).then_some(params))
                .collect::<Vec<_>>()
        };
        assert!(
            requests(&screen, names::CATALOG_SKILLS)
                .iter()
                .all(|p| p.get("id").is_none())
        );
        screen.click(Id::unique(format!("settings.row.skill.{skill}")));
        assert!(
            requests(&screen, names::CATALOG_SKILLS)
                .iter()
                .any(|p| p["id"] == skill)
        );
        for _ in 0..12 {
            screen.frame(vec![]);
        }
        let description = Id::unique("settings.flow.skillEditor.field.description");
        assert!(screen.ctx.memory(|m| m.has_focus(description)));
        screen.key_with(Key::A, Modifiers::COMMAND);
        screen.frame(vec![Event::Text("Updated release notes".into())]);
        let save = Id::unique("settings.flow.skillEditor.action.save");
        screen.tab_to(save);
        assert!(requests(&screen, names::CATALOG_SKILL_SAVE).is_empty());
        screen.key(Key::Enter);
        for _ in 0..8 {
            screen.frame(vec![]);
        }
        let writes = requests(&screen, names::CATALOG_SKILL_SAVE);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["skill"]["info"]["id"], skill);
        assert_eq!(
            writes[0]["skill"]["info"]["description"],
            "Updated release notes"
        );

        let ask = Id::unique("settings.flow.skillEditor.action.remove");
        let dialog = Id::unique(("ux-dialog", "removeSkill"));
        screen.tab_to(ask);
        screen.key(Key::Enter);
        for _ in 0..4 {
            screen.frame(vec![]);
        }
        assert!(
            screen
                .ctx
                .memory(|m| m.has_focus(dialog.with("action.cancel")))
        );
        screen.key(Key::Escape);
        assert!(requests(&screen, names::CATALOG_SKILL_REMOVE).is_empty());
        assert!(
            screen
                .app
                .client
                .state
                .catalog_skills
                .iter()
                .any(|entry| entry.id == skill)
        );
        screen.tab_to(ask);
        screen.key(Key::Enter);
        screen.frame(vec![]);
        screen.tab_to(dialog.with("action.remove"));
        screen.key(Key::Enter);
        assert!(requests(&screen, names::CATALOG_SKILL_REMOVE).is_empty());
        screen.key(Key::Space);
        for _ in 0..8 {
            screen.frame(vec![]);
        }
        let removals = requests(&screen, names::CATALOG_SKILL_REMOVE);
        assert_eq!(removals.len(), 1);
        assert_eq!(removals[0]["id"], skill);
        assert!(
            screen
                .app
                .client
                .state
                .catalog_skills
                .iter()
                .all(|entry| entry.id != skill)
        );
    }

    #[test]
    fn terminal_clipboard_controls_update_the_persisted_flags_at_the_minimum_window() {
        let mut screen = Screen::open(Page::Terminal);
        let mut expected = hird_core::prefs::TerminalPrefs {
            panel_share: 0.6,
            ..Default::default()
        };
        screen.app.ui.terminal = expected;
        screen.frame(vec![]);
        assert_eq!(screen.app.ui.prefs().terminal, expected);

        expected.copy_on_select = true;
        assert_ne!(screen.app.ui.prefs().terminal, expected);
        screen.click(Id::unique("settings.row.copyOnSelect.toggle"));
        assert_eq!(screen.app.ui.prefs().terminal, expected);

        expected.ctrl_v_to_shell = true;
        assert_ne!(screen.app.ui.prefs().terminal, expected);
        screen.click(Id::unique("settings.row.ctrlVToShell.toggle"));
        assert_eq!(screen.app.ui.prefs().terminal, expected);

        expected.confirm_multiline_paste = false;
        assert_ne!(screen.app.ui.prefs().terminal, expected);
        let confirmation = Id::unique("settings.row.confirmMultilinePaste.toggle");
        screen.click(confirmation);
        assert_eq!(screen.app.ui.prefs().terminal, expected);

        expected.confirm_multiline_paste = true;
        assert_ne!(screen.app.ui.prefs().terminal, expected);
        screen.tab_to(confirmation);
        assert!(screen.ctx.memory(|memory| memory.has_focus(confirmation)));
        screen.key(Key::Space);
        assert_eq!(screen.app.ui.prefs().terminal, expected);
    }
}
