//! Settings → Keyboard (D131): every command, grouped as in the catalogue, with its keys. Click
//! a key to record a new chord (Esc cancels, Backspace or Delete clears), reset one row, or
//! reset all. A chord another command has is flagged, naming it, until it is resolved with
//! Replace or Cancel. Only differences from the defaults are stored (`keyBindings`).

use egui::{self, Event, Id, Key, Rect, Sense, Ui, pos2, vec2};
use yaac_core::commands::{self as cmds, Cmd};
use yaac_core::design::sheet::{ButtonVariant, SelectorStyle};
use yaac_core::design::{control, radius, row, settings, space, text};
use yaac_core::keys::{Chord, MouseButton};
use yaac_core::settings::keyboard::{self as model, Row};

use crate::anchors::Anchor;
use crate::app::YaacApp;
use crate::theme::Palette;
use crate::{settings as settings_ui, ux, ux_dialog, ux_side};

/// The page's own state.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeysUi {
    /// The command whose next chord is being recorded.
    pub recording: Option<Cmd>,
    opening_key: Option<Key>,
    /// A recorded chord another command has: (for, chord, the other).
    pub conflict: Option<(Cmd, Chord, Cmd)>,
    /// This pass: the armed chip was drawn inside the page's visible area.
    pub armed_in_view: bool,
}

/// While recording: takes the next key press (or mouse side button). Esc cancels,
/// Backspace or Delete alone clears the command's keys.
pub(crate) fn capture(app: &mut YaacApp, ctx: &egui::Context) -> Option<Captured> {
    let cmd = app.ui.set.keys.recording?;
    let mut opening_key = app.ui.set.keys.opening_key;
    let mut got: Option<Capture> = None;
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            if let Some(opening) = opening_key
                && matches!(e, Event::Key { key, .. } if *key == opening)
            {
                if matches!(e, Event::Key { pressed: false, .. }) {
                    opening_key = None;
                }
                return false;
            }
            if got.is_some() {
                return true;
            }
            match e {
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let plain = !modifiers.ctrl && !modifiers.command && !modifiers.alt && !modifiers.shift;
                    let c = if *key == Key::Escape && plain {
                        Capture::Cancel
                    } else if matches!(key, Key::Backspace | Key::Delete) && plain {
                        Capture::Clear
                    } else {
                        Capture::Chord(crate::commander::chord_of(*key, *modifiers))
                    };
                    got = Some(c);
                    false
                }
                Event::PointerButton { button: egui::PointerButton::Extra1, pressed: true, .. } => {
                    got = Some(Capture::Chord(Chord::mouse(MouseButton::Back)));
                    false
                }
                Event::PointerButton { button: egui::PointerButton::Extra2, pressed: true, .. } => {
                    got = Some(Capture::Chord(Chord::mouse(MouseButton::Forward)));
                    false
                }
                // Typed text is not a chord.
                Event::Text(_) => false,
                _ => true,
            }
        });
    });
    app.ui.set.keys.opening_key = opening_key;
    got.map(|capture| Captured { cmd, capture })
}

/// What the recorder took: Esc cancels, Backspace / Delete clear, anything else is the chord.
#[derive(Clone, Debug)]
pub(crate) enum Capture {
    Cancel,
    Clear,
    Chord(Chord),
}

/// A key the recorder took, for `cmd` (`commit`).
#[derive(Clone, Debug)]
pub(crate) struct Captured {
    pub cmd: Cmd,
    pub capture: Capture,
}

/// Commits what the recorder took.
pub(crate) fn commit(app: &mut YaacApp, c: Captured) {
    app.ui.set.keys.recording = None;
    app.ui.set.keys.opening_key = None;
    app.ctx.memory_mut(|mem| mem.request_focus(shortcut_id(cmds::def_of(c.cmd).id)));
    match c.capture {
        Capture::Cancel => {}
        Capture::Clear => app.ui.bindings.clear(c.cmd),
        Capture::Chord(chord) => record(app, c.cmd, chord),
    }
}

/// Whether the recorder is on screen and owns the keys: Settings → Keyboard is the window's
/// surface, the window has the focus and no dialog is requested. Capture ends otherwise.
pub(crate) fn recorder_on_screen(app: &YaacApp, ctx: &egui::Context) -> bool {
    app.surface() == crate::app::Surface::Settings
        && app.ui.settings_page == yaac_core::settings::Page::Keyboard
        && ctx.input(|i| i.focused)
        && app.requested_dialogs().is_empty()
}

/// Give a recorded chord to a command, or flag the command that already has it.
pub(crate) fn record(app: &mut YaacApp, cmd: Cmd, chord: Chord) {
    match app.ui.bindings.conflict(&chord, cmd) {
        Some(other) => app.ui.set.keys.conflict = Some((cmd, chord, other)),
        None => {
            app.ui.bindings.assign(cmd, chord, false);
            app.ui.set.keys.conflict = None;
        }
    }
}

fn shortcut_id(row_id: &str) -> Id {
    Id::unique(format!("settings.row.key.{row_id}.shortcut"))
}

struct Columns {
    shortcut: f32,
    clear: f32,
    reset: f32,
    terminal: f32,
    stack_actions: bool,
    stack_shortcut: bool,
}

impl Columns {
    fn new(ui: &Ui, view: &model::KeyboardView) -> Self {
        let font = ux::font(text::UI);
        let shortcut = view
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .map(|row| ux_side::symbols_width(ui, &row.shortcut, &font))
            .fold(
                ux_side::width(ui, "Press a shortcut…", font.clone()),
                f32::max,
            )
            .min(settings::CHOICE_MAX);
        let clear = ux::button_size(ui, &quiet("Clear")).x;
        let reset = ux::button_size(ui, &quiet("Reset")).x;
        let terminal =
            ux_side::width(ui, "In terminal", ux::font(text::CAPTION)).max(control::TOGGLE_W);
        let available = ui.available_width();
        Self {
            shortcut,
            clear,
            reset,
            terminal,
            stack_actions: available - shortcut - clear - reset - terminal - space::L * 3.0
                < settings::NAME_COLUMN_MIN,
            stack_shortcut: available - shortcut - space::L < settings::NAME_COLUMN_MIN,
        }
    }

    fn cluster_right(&self, right: f32) -> f32 {
        if self.stack_actions {
            right
        } else {
            right - self.terminal - self.reset - self.clear - space::L * 2.0
        }
    }
}

/// Paint every command in a common table. The fixed shortcuts and unused slots stay aligned.
pub(crate) fn page(ui: &mut Ui, app: &mut YaacApp) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let p = app.p;
    let view = model::view(&app.ui.bindings, app.ui.set.keys.recording);
    let title = band(ui, row::ONE);
    let reset = quiet("Reset all");
    let reset_rect = button_rect(title, ux::button_size(ui, &reset).x, title.right());
    let title_rect = title.with_max_x(reset_rect.left() - space::L);
    anchored_label(
        ui,
        &p,
        "settings.title",
        title_rect,
        "Keyboard",
        text::TITLE,
    );
    if action(
        ui,
        &p,
        reset_rect,
        "settings.action.resetAllShortcuts",
        "Reset all",
        (!view.reset_all)
            .then_some("All shortcuts and terminal routing are already at their defaults."),
    ) {
        app.ui.bindings.reset_all();
        app.ui.bindings.in_terminal.clear();
        app.ui.set.keys = KeysUi::default();
    }
    ui.add_space(space::XS);
    settings_ui::paragraph(
        ui,
        &p,
        "Choose a shortcut to record it. Esc cancels and Backspace clears it.",
        text::CAPTION,
    );

    app.ui.set.keys.armed_in_view = false;
    let columns = Columns::new(ui, &view);
    for section in &view.sections {
        ui.add_space(space::XL);
        settings_ui::heading(
            ui,
            &p,
            section.title,
            text::SECTION,
            &format!("settings.section.keys.{}", section.id),
        );
        let header = band(ui, text::CAPTION.line);
        let terminal = header.with_min_x(header.right() - columns.terminal);
        let shortcut_right = columns.cluster_right(header.right());
        let shortcut = header
            .with_max_x(shortcut_right)
            .with_min_x(shortcut_right - columns.shortcut);
        for (name, label, rect) in [
            ("shortcut", "Shortcut", shortcut),
            ("inTerminal", "In terminal", terminal),
        ] {
            if columns.stack_actions && name == "inTerminal" {
                continue;
            }
            let ink = settings_ui::single_line(ui, rect, label, text::CAPTION, p.text2, true);
            ux_side::record_visible(
                ui,
                format!("settings.section.keys.{}.{name}", section.id),
                Anchor {
                    visual: rect,
                    hit: None,
                    text: Some(ink),
                },
            );
        }
        ui.add_space(space::S);
        for row in &section.rows {
            paint_row(ui, app, row, &columns);
        }
    }
    // A control you cannot see is not listening: capture ends when the armed chip is not in
    // the page's visible area (scrolled away, or not drawn).
    if !app.ui.set.keys.armed_in_view {
        app.ui.set.keys.recording = None;
    }
    if let Some((command, chord, other)) = app.ui.set.keys.conflict.clone() {
        for event in ux_dialog::show(ui.ctx(), &p, &model::conflict(command, &chord, other)) {
            if let ux_dialog::Event::Action(action) = event {
                if action == "replace" {
                    app.ui.bindings.assign(command, chord.clone(), true);
                }
                app.ui.set.keys.conflict = None;
            }
        }
    }
}

fn band(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

fn anchored_label(
    ui: &Ui,
    p: &Palette,
    id: &str,
    rect: Rect,
    value: &str,
    style: yaac_core::design::Type,
) {
    let ink = settings_ui::single_line(ui, rect, value, style, p.text, false);
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: rect,
            hit: None,
            text: Some(ink),
        },
    );
}

fn quiet(label: &str) -> ux::ButtonText<'_> {
    ux::ButtonText {
        variant: ButtonVariant::Quiet,
        label,
        hint: None,
    }
}

fn button_rect(row: Rect, width: f32, right: f32) -> Rect {
    Rect::from_min_size(
        pos2(right - width, row.center().y - control::HEIGHT / 2.0),
        vec2(width, control::HEIGHT),
    )
}

fn action(ui: &Ui, p: &Palette, rect: Rect, id: &str, label: &str, disabled: Option<&str>) -> bool {
    let id_widget = Id::unique(id);
    if ui.memory(|memory| memory.has_focus(id_widget)) {
        ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
    }
    let response = ui.interact(
        rect,
        id_widget,
        if disabled.is_some() {
            Sense::focusable_noninteractive()
        } else {
            Sense::click()
        },
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, disabled.is_none(), label);
        info.hint_text = disabled.map(str::to_owned);
        info
    });
    let mut state = ux_side::state(&response, id);
    state.disabled |= disabled.is_some();
    ux_side::record_visible(ui, id, ux::paint_button(ui, p, rect, state, &quiet(label)));
    if let Some(reason) = disabled {
        if state.focused {
            ux::focus_ring(ui.painter(), rect, p.focus);
        }
        settings_ui::tip(ui, p, &response, id, reason, state.focused);
    }
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response.clicked()
}

fn paint_row(ui: &mut Ui, app: &mut YaacApp, row: &Row, columns: &Columns) {
    let p = app.p;
    let base = format!("settings.row.key.{}", row.id);
    let height = row::TWO
        + if columns.stack_actions { row::ONE } else { 0.0 }
        + if columns.stack_shortcut {
            row::ONE
        } else {
            0.0
        };
    let full = band(ui, height);
    let main = full.with_max_y(full.top() + row::TWO);
    let shortcut_right = columns.cluster_right(full.right());
    let label_right = if columns.stack_shortcut {
        main.right()
    } else {
        shortcut_right - columns.shortcut - space::L
    };
    let name = Rect::from_min_max(
        pos2(main.left(), main.top() + row::PAD_Y),
        pos2(label_right, main.top() + row::PAD_Y + text::UI.line),
    );
    let title = settings_ui::single_line(ui, name, row.name, text::UI, p.text, false);
    let caption = Rect::from_min_size(
        pos2(name.left(), name.bottom()),
        vec2(name.width(), text::CAPTION.line),
    );
    let caption_ink =
        settings_ui::single_line(ui, caption, &row.caption, text::CAPTION, p.text2, false);
    ui.interact(caption, Id::unique((&base, "caption")), Sense::hover())
        .on_hover_text(&row.caption);
    ux_side::record_visible(
        ui,
        &base,
        Anchor {
            visual: full,
            hit: None,
            text: Some(title),
        },
    );
    ux_side::record_visible(
        ui,
        format!("{base}.caption"),
        Anchor {
            visual: caption,
            hit: None,
            text: Some(caption_ink),
        },
    );

    let shortcut_y = if columns.stack_shortcut {
        main.bottom() + row::ONE / 2.0
    } else {
        main.center().y
    };
    shortcut(
        ui,
        app,
        row,
        &base,
        pos2(shortcut_right, shortcut_y),
        columns.shortcut,
    );

    let y = if columns.stack_actions {
        full.bottom() - row::ONE / 2.0
    } else {
        full.center().y
    };
    let actions = Rect::from_center_size(pos2(full.center().x, y), vec2(full.width(), row::ONE));
    let terminal_width = columns.terminal
        + if columns.stack_actions {
            control::TOGGLE_W + space::S
        } else {
            0.0
        };
    let terminal_space = full.right() - terminal_width - space::L;
    let reset = button_rect(actions, columns.reset, terminal_space);
    let clear = button_rect(actions, columns.clear, reset.left());
    if row.fixed.is_none() {
        if action(
            ui,
            &p,
            clear,
            &format!("{base}.action.clear"),
            "Clear",
            (!row.clear).then_some("This command has no shortcut."),
        ) {
            app.ui.bindings.clear(row.command);
        }
        if action(
            ui,
            &p,
            reset,
            &format!("{base}.action.reset"),
            "Reset",
            (!row.reset).then_some("This command already uses its default shortcut."),
        ) {
            app.ui.bindings.reset(row.command);
        }
    }
    if let Some(on) = row.in_terminal {
        if columns.stack_actions {
            let label = actions
                .with_min_x(terminal_space + space::L)
                .with_max_x(full.right() - control::TOGGLE_W - space::S);
            settings_ui::single_line(ui, label, "In terminal", text::CAPTION, p.text2, true);
        }
        let name = format!("{} in the terminal", row.name);
        if settings_ui::preference_toggle(
            ui,
            &p,
            &name,
            &format!("{base}.toggle"),
            full.right(),
            y,
            on,
            None,
            None,
        )
        .clicked()
        {
            app.ui.bindings.set_in_terminal(row.command, !on);
        }
    }
}

fn shortcut(ui: &Ui, app: &mut YaacApp, row: &Row, base: &str, right: egui::Pos2, width: f32) {
    let p = app.p;
    let id = format!("{base}.shortcut");
    let slot = Rect::from_min_size(
        pos2(right.x - width - space::S, right.y - control::HEIGHT / 2.0),
        vec2(width + space::S * 2.0, control::HEIGHT),
    );
    let response = ui.interact(
        slot,
        shortcut_id(row.id),
        if row.fixed.is_some() {
            Sense::focusable_noninteractive()
        } else {
            Sense::click()
        },
    );
    let state = ux_side::state(&response, &id);
    let label = format!("Shortcut for {}: {}", row.name, row.shortcut);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, row.fixed.is_none(), &label);
        info.hint_text = row
            .fixed
            .map(|scope| format!("This shortcut is fixed {scope}."));
        info
    });
    if row.recording {
        ui.painter().rect_filled(slot, radius::CONTROL, p.faint);
        ux::focus_ring(ui.painter(), slot, p.focus);
    } else if let Some(scope) = row.fixed {
        settings_ui::tip(
            ui,
            &p,
            &response,
            &id,
            &format!("This shortcut is fixed {scope}."),
            state.focused,
        );
        if state.focused {
            ux::focus_ring(ui.painter(), slot, p.focus);
        }
    } else {
        ux::paint_selector_plate(ui.painter(), &p, slot, SelectorStyle::S1, state);
    }
    if row.recording && ui.clip_rect().intersects(slot) {
        app.ui.set.keys.armed_in_view = true;
    }
    let color = if row.recording || row.unbound || row.fixed.is_some() {
        p.text2
    } else {
        p.text
    };
    let text = ux_side::menu_text(ui, &row.shortcut, ux::font(text::UI), color, width);
    let ink = ux_side::put_right(
        ui.painter(),
        text,
        right.x,
        slot.top(),
        slot.height(),
        color,
    );
    ux_side::record_visible(
        ui,
        &id,
        Anchor {
            visual: slot,
            hit: Some(slot),
            text: Some(ink),
        },
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if response.clicked() && row.fixed.is_none() {
        app.ui.set.keys.recording = (!row.recording).then_some(row.command);
        app.ui.set.keys.armed_in_view |= !row.recording;
        app.ui.set.keys.opening_key =
            if row.recording || response.clicked_by(egui::PointerButton::Primary) {
                None
            } else {
                [Key::Enter, Key::Space]
                    .into_iter()
                    .find(|key| ui.input(|input| input.key_down(*key)))
            };
        response.request_focus();
    }
}
