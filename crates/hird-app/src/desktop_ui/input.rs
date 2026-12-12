use super::*;
use DesktopButton as B;
use DesktopInput as InputEvent;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, TouchPhase, Vec2};

#[derive(Default)]
pub(super) struct Input {
    modifiers: Modifiers,
    hit: Option<(Rect, Option<Rect>)>,
    key_bar: Option<Rect>,
    drag: bool,
    pub zoom: f32,
    pub pan: Vec2,
    cursor: Option<Vec2>,
    fingers: std::collections::BTreeMap<u64, Pos2>,
    start: f64,
    moved: f32,
    multi: bool,
    held: bool,
    page: bool,
    latch: [u8; 3],
}

fn scan(k: Key) -> Option<u16> {
    use Key::*;
    Some(match k {
        Escape => 1,
        Num1 => 2,
        Num2 => 3,
        Num3 => 4,
        Num4 => 5,
        Num5 => 6,
        Num6 => 7,
        Num7 => 8,
        Num8 => 9,
        Num9 => 10,
        Num0 => 11,
        Minus => 12,
        Equals | Plus => 13,
        Backspace => 14,
        Tab => 15,
        Q => 16,
        W => 17,
        E => 18,
        R => 19,
        T => 20,
        Y => 21,
        U => 22,
        I => 23,
        O => 24,
        P => 25,
        OpenBracket => 26,
        CloseBracket => 27,
        Enter => 28,
        A => 30,
        S => 31,
        D => 32,
        F => 33,
        G => 34,
        H => 35,
        J => 36,
        K => 37,
        L => 38,
        Semicolon => 39,
        Quote => 40,
        Backtick => 41,
        Backslash => 43,
        Z => 44,
        X => 45,
        C => 46,
        V => 47,
        B => 48,
        N => 49,
        M => 50,
        Comma => 51,
        Period => 52,
        Slash => 53,
        Space => 57,
        F1 => 59,
        F2 => 60,
        F3 => 61,
        F4 => 62,
        F5 => 63,
        F6 => 64,
        F7 => 65,
        F8 => 66,
        F9 => 67,
        F10 => 68,
        F11 => 87,
        F12 => 88,
        Home => 0xe047,
        ArrowUp => 0xe048,
        PageUp => 0xe049,
        ArrowLeft => 0xe04b,
        ArrowRight => 0xe04d,
        End => 0xe04f,
        ArrowDown => 0xe050,
        PageDown => 0xe051,
        Insert => 0xe052,
        Delete => 0xe053,
        Pause => 0xe046,
        _ => return None,
    })
}
pub(super) fn cad() -> Vec<InputEvent> {
    [29, 56, 0xe053]
        .into_iter()
        .map(|scancode| InputEvent::Key {
            scancode,
            down: true,
        })
        .chain(
            [0xe053, 56, 29]
                .into_iter()
                .map(|scancode| InputEvent::Key {
                    scancode,
                    down: false,
                }),
        )
        .collect()
}
fn modifiers(inputs: &mut Vec<InputEvent>, old: &mut Modifiers, new: Modifiers) {
    for (a, b, scancode) in [
        (old.ctrl, new.ctrl, 29),
        (old.shift, new.shift, 42),
        (old.alt, new.alt, 56),
        (old.mac_cmd, new.mac_cmd, 0xe05b),
    ] {
        if a != b {
            inputs.push(InputEvent::Key { scancode, down: b });
        }
    }
    *old = new;
}

pub(super) fn keys(app: &mut HirdApp, ctx: &egui::Context, blocked: bool) {
    let view = &mut app.ui.desktop;
    let s = &mut view.input;
    let outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer.interact_pos().is_some_and(|p| {
                !s.key_bar.is_some_and(|bar| bar.contains(p))
                    && !s.hit.is_some_and(|(area, block)| {
                        area.contains(p) && !block.is_some_and(|b| b.contains(p))
                    })
            })
    });
    if blocked
        || outside
        || !app
            .client
            .desktops
            .current()
            .is_some_and(|e| e.state == DesktopState::Connected)
    {
        app.client.desktop_release();
        s.modifiers = Modifiers::NONE;
        s.drag = false;
        s.fingers.clear();
        s.held = false;
        s.latch = [0; 3];
    }
    if !app.client.desktops.keyboard {
        if view.layout.expanded
            && !blocked
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            view.layout.expanded = false;
        }
        return;
    }
    let mut inputs = vec![];
    let mut leave = false;
    ctx.input_mut(|i| {
        let physical = i
            .events
            .iter()
            .any(|e| matches!(e, Event::Key { pressed: true, .. }));
        i.events.retain(|ev| {
            match ev {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    modifiers: m,
                    repeat,
                    ..
                } => {
                    if let Some(scancode) = scan(physical_key.unwrap_or(*key)) {
                        match desktops::route(m.ctrl, m.alt, scancode) {
                            desktops::Shortcut::Return => leave = true,
                            desktops::Shortcut::FullScreen => {
                                if *pressed && !repeat {
                                    view.layout.full = !view.layout.full;
                                }
                            }
                            desktops::Shortcut::Remote => {
                                modifiers(&mut inputs, &mut s.modifiers, *m);
                                inputs.push(InputEvent::Key {
                                    scancode,
                                    down: *pressed,
                                });
                            }
                        }
                    }
                }
                Event::Ime(egui::ImeEvent::Commit(text)) => {
                    inputs.push(InputEvent::Text { text: text.clone() })
                }
                Event::Text(text) if !physical => {
                    inputs.push(InputEvent::Text { text: text.clone() })
                }
                Event::Copy
                | Event::Cut
                | Event::Paste(_)
                | Event::PasteImage(_)
                | Event::Text(_)
                | Event::Ime(_) => {}
                _ => return true,
            }
            false
        });
        modifiers(&mut inputs, &mut s.modifiers, i.modifiers);
    });
    app.client.desktop_input(inputs);
    if leave {
        app.client.desktop_release();
        s.modifiers = Modifiers::NONE;
        app.ui.focus_composer = view.layout.panel
            && (!view.layout.full || !view.layout.overlay || view.layout.expanded);
    }
}

fn touch(
    s: &mut Input,
    id: u64,
    phase: TouchPhase,
    pos: Pos2,
    now: f64,
    screen: Vec2,
    out: &mut Vec<InputEvent>,
) {
    let cursor = s.cursor.get_or_insert(screen / 2.);
    match phase {
        TouchPhase::Start => {
            if s.fingers.is_empty() {
                s.start = now;
                s.moved = 0.;
                s.multi = false;
            } else {
                s.multi = true;
            }
            s.fingers.insert(id, pos);
        }
        TouchPhase::Move => {
            let Some(last) = s.fingers.insert(id, pos) else {
                return;
            };
            let delta = pos - last;
            s.moved += delta.length();
            if s.multi {
                if let Some((_, other)) = s.fingers.iter().find(|(k, _)| **k != id) {
                    let ratio = pos.distance(*other) / last.distance(*other).max(1.);
                    s.zoom = (s.zoom.max(1.) * ratio).clamp(1., 5.);
                    if delta.y.abs() > 0.5 {
                        out.push(InputEvent::Wheel {
                            vertical: true,
                            units: (delta.y * 2.) as i16,
                        });
                    }
                }
            } else {
                if !s.held && now - s.start > 0.45 && s.moved - delta.length() < 5. {
                    s.held = true;
                    out.push(InputEvent::Button {
                        button: B::Left,
                        down: true,
                    });
                }
                *cursor = (*cursor + delta * (1. + delta.length() / 12.).min(4.))
                    .clamp(Vec2::ZERO, screen - Vec2::splat(1.));
                s.pan = *cursor / screen - Vec2::splat(0.5);
                out.push(InputEvent::Move {
                    x: cursor.x as u16,
                    y: cursor.y as u16,
                });
            }
        }
        TouchPhase::End | TouchPhase::Cancel => {
            s.fingers.remove(&id);
            if s.fingers.is_empty() {
                if s.held {
                    out.push(InputEvent::Button {
                        button: B::Left,
                        down: false,
                    });
                    s.held = false;
                } else if phase == TouchPhase::End && s.moved < 8. {
                    let button = if s.multi { B::Right } else { B::Left };
                    out.push(InputEvent::Move {
                        x: cursor.x as u16,
                        y: cursor.y as u16,
                    });
                    out.extend([
                        InputEvent::Button { button, down: true },
                        InputEvent::Button {
                            button,
                            down: false,
                        },
                    ]);
                }
            }
        }
    }
}

fn key_row(ui: &mut Ui, s: &mut Input, area: Rect, out: &mut Vec<InputEvent>) {
    let bar = area.with_min_y(area.bottom() - 64.);
    ui.painter().rect_filled(bar, 0., ui.visuals().panel_fill);
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.button(if s.page { "ABC" } else { "Fn" }).clicked() {
                s.page = !s.page;
            }
            for (i, (name, scancode)) in [("Ctrl", 29), ("Alt", 56), ("Win", 0xe05b)]
                .into_iter()
                .enumerate()
            {
                if ui.selectable_label(s.latch[i] != 0, name).clicked() {
                    s.latch[i] = (s.latch[i] + 1) % 3;
                    if s.latch[i] != 2 {
                        out.push(InputEvent::Key {
                            scancode,
                            down: s.latch[i] == 1,
                        })
                    }
                }
            }
            use Key::*;
            let keys: &[Key] = if s.page {
                &[
                    F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, Home, End, PageUp, PageDown,
                    Delete,
                ]
            } else {
                &[Escape, Tab, ArrowLeft, ArrowUp, ArrowDown, ArrowRight]
            };
            for key in keys {
                if ui.button(key.symbol_or_name()).clicked()
                    && let Some(scancode) = scan(*key)
                {
                    out.extend([
                        InputEvent::Key {
                            scancode,
                            down: true,
                        },
                        InputEvent::Key {
                            scancode,
                            down: false,
                        },
                    ]);
                    for (n, scancode) in [29, 56, 0xe05b].into_iter().enumerate() {
                        if s.latch[n] == 1 {
                            s.latch[n] = 0;
                            out.push(InputEvent::Key {
                                scancode,
                                down: false,
                            });
                        }
                    }
                }
            }
            if ui.button("Ctrl+Alt+Del").clicked() {
                out.extend(cad())
            }
        })
    });
}

pub(super) fn pointer(
    ui: &mut Ui,
    app: &mut HirdApp,
    rect: Rect,
    area: Rect,
    screen: Vec2,
    block: Option<Rect>,
) {
    let s = &mut app.ui.desktop.input;
    let mut hit = area.intersect(rect);
    if s.cursor.is_some() {
        hit.max.y = hit.max.y.min(area.bottom() - 64.);
    }
    s.hit = Some((hit, block));
    s.key_bar = s.cursor.map(|_| area.with_min_y(area.bottom() - 64.));
    if !ui.is_enabled()
        || egui::Popup::is_any_open(ui.ctx())
        || app.ui.commander.is_some()
        || crate::ux_dialog::any_open(ui.ctx())
    {
        return;
    }
    let inside = |p: Pos2| hit.contains(p) && !block.is_some_and(|r| r.contains(p));
    let point = |p: Pos2| {
        ((p - rect.min) / rect.size() * screen).clamp(Vec2::ZERO, screen - Vec2::splat(1.))
    };
    let mut out = Vec::new();
    let mut focus = false;
    ui.input(|i| {
        let touching = i.events.iter().any(|e| matches!(e, Event::Touch { .. }));
        for e in &i.events {
            match *e {
                Event::Touch { id, phase, pos, .. }
                    if (phase == TouchPhase::Start && inside(pos))
                        || s.fingers.contains_key(&id.0) =>
                {
                    focus = true;
                    touch(s, id.0, phase, pos, i.time, screen, &mut out)
                }
                Event::PointerMoved(pos) if !touching && (inside(pos) || s.drag) => {
                    s.cursor = None;
                    let p = point(pos);
                    if app.ui.desktop.layout.actual {
                        s.pan = ((pos - area.min) / area.size()) - Vec2::splat(0.5);
                    }
                    out.push(InputEvent::Move {
                        x: p.x as u16,
                        y: p.y as u16,
                    });
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } if !touching && (inside(pos) || s.drag) => {
                    let p = point(pos);
                    focus |= pressed;
                    s.drag = pressed;
                    let button = match button {
                        PointerButton::Primary => B::Left,
                        PointerButton::Secondary => B::Right,
                        PointerButton::Middle => B::Middle,
                        PointerButton::Extra1 => B::Back,
                        PointerButton::Extra2 => B::Forward,
                    };
                    out.extend([
                        InputEvent::Move {
                            x: p.x as u16,
                            y: p.y as u16,
                        },
                        InputEvent::Button {
                            button,
                            down: pressed,
                        },
                    ]);
                }
                Event::MouseWheel { unit, delta, .. }
                    if i.pointer.hover_pos().is_some_and(inside) =>
                {
                    let factor = match unit {
                        egui::MouseWheelUnit::Point => 3.,
                        egui::MouseWheelUnit::Line => 120.,
                        egui::MouseWheelUnit::Page => 960.,
                    };
                    for (vertical, d) in [(true, delta.y), (false, delta.x)] {
                        if d != 0. {
                            out.push(InputEvent::Wheel {
                                vertical,
                                units: (d * factor) as i16,
                            })
                        }
                    }
                }
                _ => {}
            }
        }
    });
    if focus {
        ui.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        app.client.desktops.keyboard = true;
        app.ui.desktop.layout.expanded = false;
    }
    if let Some(cursor) = s.cursor {
        let at = rect.min + cursor / screen * rect.size();
        ui.painter().circle(
            at,
            5.,
            egui::Color32::WHITE,
            egui::Stroke::new(1., egui::Color32::BLACK),
        );
        if block.is_none_or(|b| b.height() <= 40.) {
            key_row(ui, s, area, &mut out);
        }
    }
    if s.cursor.is_some() && !out.is_empty() {
        app.client.desktops.keyboard = true;
    }
    if app.client.desktops.keyboard {
        let cursor_rect = Rect::from_center_size(
            ui.input(|i| i.pointer.hover_pos()).unwrap_or(hit.center()),
            vec2(1., 16.),
        );
        ui.ctx().output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: hit,
                cursor_rect,
                should_interrupt_composition: false,
            })
        });
    }
    app.client.desktop_input(out);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_layout_and_secure_attention() {
        assert_eq!(scan(Key::Q), Some(0x10));
        assert_eq!(scan(Key::ArrowRight), Some(0xe04d));
        assert_eq!(scan(Key::F12), Some(0x58));
        let keys = cad();
        assert_eq!(
            keys[2],
            InputEvent::Key {
                scancode: 0xe053,
                down: true
            }
        );
        assert_eq!(
            keys[5],
            InputEvent::Key {
                scancode: 29,
                down: false
            }
        );
    }
    #[test]
    fn two_finger_tap_clicks_right_at_the_virtual_cursor() {
        let mut s = Input::default();
        let mut out = Vec::new();
        for (id, phase) in [
            (1, TouchPhase::Start),
            (2, TouchPhase::Start),
            (2, TouchPhase::End),
            (1, TouchPhase::End),
        ] {
            touch(
                &mut s,
                id,
                phase,
                pos2(6., 9.),
                1.,
                vec2(1000., 640.),
                &mut out,
            );
        }
        assert_eq!(
            out,
            [
                InputEvent::Move { x: 500, y: 320 },
                InputEvent::Button {
                    button: B::Right,
                    down: true
                },
                InputEvent::Button {
                    button: B::Right,
                    down: false
                }
            ]
        );
    }
}
