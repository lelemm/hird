use super::*;
use DesktopButton as B;
use DesktopInput as InputEvent;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, TouchPhase, Vec2};

enum Shape {
    Hidden,
    Arrow,
    Bitmap(egui::TextureHandle, Vec2),
}

impl Shape {
    fn load(ctx: &egui::Context, shape: DesktopPointerShape) -> Self {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        match shape {
            DesktopPointerShape::Arrow => Self::Arrow,
            DesktopPointerShape::Hidden => Self::Hidden,
            DesktopPointerShape::Bitmap {
                width,
                height,
                hotspot: [x, y],
                rgba,
            } => {
                let size = [usize::from(width), usize::from(height)];
                if width <= 384
                    && height <= 384
                    && x < width
                    && y < height
                    && let Ok(bytes) = STANDARD.decode(rgba)
                    && bytes.len() == size[0] * size[1] * 4
                {
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &bytes);
                    let texture =
                        ctx.load_texture("desktop-pointer", image, egui::TextureOptions::LINEAR);
                    Self::Bitmap(texture, vec2(f32::from(x), f32::from(y)))
                } else {
                    Self::Arrow
                }
            }
        }
    }

    fn paint(&self, painter: &egui::Painter, at: Pos2, scale: Vec2) {
        match self {
            Self::Hidden => {}
            Self::Bitmap(texture, hotspot) => {
                painter.image(
                    texture.id(),
                    Rect::from_min_size(at - *hotspot * scale, texture.size_vec2() * scale),
                    Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
            }
            Self::Arrow => {
                let arrow = vec![
                    at,
                    at + vec2(1., 17.),
                    at + vec2(6., 12.),
                    at + vec2(13., 11.),
                ];
                painter.add(egui::Shape::convex_polygon(
                    arrow,
                    egui::Color32::WHITE,
                    egui::Stroke::new(1., egui::Color32::BLACK),
                ));
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tiles {
    pub(super) bounds: [Option<Rect>; hird_core::desktop_media::MAX_STREAMS],
    pub(super) dragging: bool,
}

impl Tiles {
    fn captures(self, pos: Pos2) -> bool {
        self.dragging || self.bounds.iter().flatten().any(|r| r.contains(pos))
    }
}

#[derive(Default)]
pub(super) struct Input {
    pub(super) tiles: Tiles,
    hit: Option<(Rect, Option<Rect>)>,
    key_bar: Option<Rect>,
    drag: bool,
    pub zoom: f32,
    pub pan: Vec2,
    cursor: Option<Vec2>,
    local_touch: bool,
    shape: Option<Shape>,
    touchscreen: bool,
    fingers: std::collections::BTreeMap<u64, Pos2>,
    start: f64,
    moved: f32,
    multi: bool,
    pair: Option<(f32, f32)>,
    pinch: Option<bool>,
    held: bool,
    page: bool,
    latch: [u8; 3],
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "The wire uses signed whole wheel units. The cast saturates at either end."
)]
fn wheel(delta: f32) -> i16 {
    delta.round() as i16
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
        F13 => 0x64,
        F14 => 0x65,
        F15 => 0x66,
        F16 => 0x67,
        F17 => 0x68,
        F18 => 0x69,
        F19 => 0x6a,
        F20 => 0x6b,
        F21 => 0x6c,
        F22 => 0x6d,
        F23 => 0x6e,
        F24 => 0x76,
        ControlLeft => 29,
        ControlRight => 0xe01d,
        AltLeft => 56,
        AltRight => 0xe038,
        ShiftLeft => 42,
        ShiftRight => 54,
        SuperLeft => 0xe05b,
        SuperRight => 0xe05c,
        Menu => 0xe05d,
        CapsLock => 58,
        NumLock => 69,
        ScrollLock => 70,
        IntlBackslash => 86,
        PrintScreen => 0xe037,
        BrowserBack => 0xe06a,
        BrowserForward => 0xe069,
        BrowserRefresh => 0xe067,
        BrowserSearch => 0xe065,
        BrowserHome => 0xe032,
        BrowserFavorites => 0xe066,
        BrowserStop => 0xe068,
        MediaPlayPause => 0xe022,
        MediaTrackNext => 0xe019,
        MediaTrackPrevious => 0xe010,
        MediaStop => 0xe024,
        AudioVolumeMute => 0xe020,
        AudioVolumeDown => 0xe02e,
        AudioVolumeUp => 0xe030,
        LaunchMail => 0xe06c,
        LaunchApp1 => 0xe06b,
        LaunchApp2 => 0xe021,
        Power => 0xe05e,
        Sleep => 0xe05f,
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
// The second tap locks a modifier. A single tap applies to one key, including IME text.
fn unlatch(latch: &mut [u8; 3], out: &mut Vec<InputEvent>) {
    for (n, scancode) in [29, 56, 0xe05b].into_iter().enumerate() {
        if latch[n] == 1 {
            latch[n] = 0;
            out.push(InputEvent::Key {
                scancode,
                down: false,
            });
        }
    }
}

pub(super) fn keys(app: &mut HirdApp, ctx: &egui::Context, blocked: bool) {
    let view = &mut app.ui.desktop;
    let s = &mut view.input;
    let outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer.interact_pos().is_some_and(|p| {
                !s.key_bar.is_some_and(|bar| bar.contains(p))
                    && !s.hit.is_some_and(|(area, block)| {
                        area.contains(p)
                            && !s.tiles.captures(p)
                            && !block.is_some_and(|b| b.contains(p))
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
                                // egui-winit sends the physical modifier keys too. Synthesizing
                                // them from flags would lose AltGr and double the left keys.
                                inputs.push(InputEvent::Key {
                                    scancode,
                                    down: *pressed,
                                });
                                if !pressed {
                                    unlatch(&mut s.latch, &mut inputs);
                                }
                            }
                        }
                    }
                }
                Event::Ime(egui::ImeEvent::Commit(text)) => {
                    inputs.push(InputEvent::Text { text: text.clone() });
                    unlatch(&mut s.latch, &mut inputs);
                }
                Event::Text(text) if !physical => {
                    inputs.push(InputEvent::Text { text: text.clone() });
                    unlatch(&mut s.latch, &mut inputs);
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
    });
    app.client.desktop_input(inputs);
    if leave {
        app.client.desktop_release();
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
                s.pair = None;
                s.pinch = None;
            } else {
                s.multi = true;
                if let Some(other) = s.fingers.values().next() {
                    s.pair = Some((pos.distance(*other), (pos.y + other.y) / 2.));
                }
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
                    let distance = pos.distance(*other);
                    let y = (pos.y + other.y) / 2.;
                    let Some((old_distance, old_y)) = s.pair else {
                        return;
                    };
                    // Decide once per gesture. A local pinch must never scroll the remote app.
                    if s.pinch.is_none() {
                        let spread = (distance - old_distance).abs();
                        let shift = (y - old_y).abs();
                        if spread.max(shift) < 8. {
                            return;
                        }
                        s.pinch = Some(spread > shift);
                    }
                    if s.pinch == Some(true) {
                        s.zoom = (s.zoom.max(1.) * distance / old_distance.max(1.)).clamp(1., 5.);
                    } else if y != old_y {
                        out.push(InputEvent::Wheel {
                            vertical: true,
                            units: wheel((y - old_y) * 4.),
                        });
                    }
                    s.pair = Some((distance, y));
                }
            } else {
                if !s.held && now - s.start > 0.45 && s.moved - delta.length() < 5. {
                    s.held = true;
                    out.push(InputEvent::Move {
                        x: pixel(cursor.x),
                        y: pixel(cursor.y),
                    });
                    out.push(InputEvent::Button {
                        button: B::Left,
                        down: true,
                    });
                }
                *cursor = (*cursor + delta * (1. + delta.length() / 12.).min(4.))
                    .clamp(Vec2::ZERO, screen - Vec2::splat(1.));
                s.pan = *cursor / screen - Vec2::splat(0.5);
                out.push(InputEvent::Move {
                    x: pixel(cursor.x),
                    y: pixel(cursor.y),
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
                        x: pixel(cursor.x),
                        y: pixel(cursor.y),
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

fn contact(s: &mut Input, id: u64, phase: TouchPhase, point: Vec2) -> DesktopTouchContact {
    let phase = match phase {
        TouchPhase::Start => {
            s.fingers.insert(id, point.to_pos2());
            DesktopTouchPhase::Started
        }
        TouchPhase::Move => DesktopTouchPhase::Moved,
        TouchPhase::End | TouchPhase::Cancel => {
            s.fingers.remove(&id);
            if phase == TouchPhase::Cancel {
                DesktopTouchPhase::Canceled
            } else {
                DesktopTouchPhase::Ended
            }
        }
    };
    DesktopTouchContact {
        id,
        phase,
        x: pixel(point.x),
        y: pixel(point.y),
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
                        });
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
                    unlatch(&mut s.latch, out);
                }
            }
            if ui.button("Ctrl+Alt+Del").clicked() {
                out.extend(cad());
            }
        })
    });
}

impl Input {
    pub(super) fn switch_mode(&mut self) {
        *self = Self {
            cursor: self.cursor,
            shape: self.shape.take(),
            zoom: self.zoom,
            pan: self.pan,
            ..Default::default()
        };
    }

    fn update_cursor(
        &mut self,
        ctx: &egui::Context,
        update: Option<DesktopPointerParams>,
        screen: Vec2,
    ) {
        if let Some(update) = update {
            if let Some([x, y]) = update.position {
                self.local_touch = false;
                self.cursor = Some(vec2(f32::from(x), f32::from(y)));
            }
            if let Some(shape) = update.shape {
                self.shape = Some(Shape::load(ctx, shape));
            }
        }
        let cursor = self.cursor.get_or_insert(screen / 2.);
        *cursor = cursor.clamp(Vec2::ZERO, screen - Vec2::splat(1.));
    }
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
    s.update_cursor(ui.ctx(), app.client.desktops.take_pointer(), screen);
    let mut hit = area.intersect(rect);
    if s.touchscreen {
        hit.max.y = hit.max.y.min(area.bottom() - 64.);
    }
    s.hit = Some((hit, block));
    s.key_bar = s.touchscreen.then(|| area.with_min_y(area.bottom() - 64.));
    if !ui.is_enabled()
        || egui::Popup::is_any_open(ui.ctx())
        || app.ui.commander.is_some()
        || crate::ux_dialog::any_open(ui.ctx())
    {
        return;
    }
    let tiles = s.tiles;
    let inside =
        |p: Pos2| !tiles.captures(p) && hit.contains(p) && !block.is_some_and(|r| r.contains(p));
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
                    s.touchscreen = true;
                    if app.client.desktops.direct_touch {
                        s.local_touch = phase != TouchPhase::Cancel;
                        s.cursor = Some(point(pos));
                        let finger = contact(s, id.0, phase, point(pos));
                        out.push(InputEvent::Touch {
                            contacts: vec![finger],
                        });
                    } else {
                        touch(s, id.0, phase, pos, i.time, screen, &mut out);
                    }
                }
                Event::PointerMoved(pos) if !touching && (inside(pos) || s.drag) => {
                    s.cursor = Some(point(pos));
                    s.local_touch = false;
                    s.touchscreen = false;
                    let p = point(pos);
                    if app.ui.desktop.layout.actual {
                        s.pan = ((pos - area.min) / area.size()) - Vec2::splat(0.5);
                    }
                    out.push(InputEvent::Move {
                        x: pixel(p.x),
                        y: pixel(p.y),
                    });
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } if !touching && (inside(pos) || s.drag) => {
                    let p = point(pos);
                    s.cursor = Some(p);
                    s.local_touch = false;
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
                            x: pixel(p.x),
                            y: pixel(p.y),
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
                                units: wheel(d * factor),
                            });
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
                m.surrender_focus(id);
            }
        });
        app.client.desktops.keyboard = true;
        app.ui.desktop.layout.expanded = false;
    }
    // An older hub paints the cursor in the image. Hide the OS cursor
    // over the remote surface in either case, leaving local chrome alone.
    if ui.input(|i| i.pointer.hover_pos().is_some_and(inside)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    }
    if let (Some(cursor), Some(shape)) = (s.cursor, &s.shape) {
        let at = rect.min + cursor / screen * rect.size();
        let painter = ui.painter().with_clip_rect(hit);
        if s.local_touch && matches!(shape, Shape::Hidden) {
            painter.circle_stroke(at, 6., egui::Stroke::new(3., egui::Color32::BLACK));
            painter.circle_stroke(at, 6., egui::Stroke::new(1., egui::Color32::WHITE));
        } else {
            shape.paint(&painter, at, rect.size() / screen);
        }
    }
    if s.touchscreen && block.is_none_or(|b| b.height() <= 40.) {
        key_row(ui, s, area, &mut out);
    }
    if s.touchscreen && !out.is_empty() {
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
            });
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
        assert_eq!(scan(Key::ControlRight), Some(0xe01d));
        assert_eq!(scan(Key::AltRight), Some(0xe038));
        assert_eq!(scan(Key::SuperLeft), Some(0xe05b));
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
    fn direct_contacts_keep_identity_until_lift_or_cancel() {
        let mut s = Input::default();
        let id = u64::MAX;
        let start = contact(&mut s, id, TouchPhase::Start, vec2(10., 12.));
        assert_eq!((start.id, start.phase), (id, DesktopTouchPhase::Started));
        let moved = contact(&mut s, id, TouchPhase::Move, vec2(20., 30.));
        assert_eq!((moved.id, moved.x, moved.y), (id, 20, 30));
        assert!(s.fingers.contains_key(&id));
        let end = contact(&mut s, id, TouchPhase::Cancel, vec2(20., 30.));
        assert_eq!(end.phase, DesktopTouchPhase::Canceled);
        assert!(s.fingers.is_empty());
    }

    #[test]
    fn pinching_is_local_and_does_not_scroll_the_server() {
        let mut s = Input::default();
        let mut out = vec![];
        for (id, phase, x) in [
            (1, TouchPhase::Start, 100.),
            (2, TouchPhase::Start, 200.),
            (1, TouchPhase::Move, 50.),
            (2, TouchPhase::Move, 250.),
        ] {
            touch(
                &mut s,
                id,
                phase,
                pos2(x, 50.),
                1.,
                vec2(1000., 640.),
                &mut out,
            );
        }
        assert!((s.zoom - 2.).abs() < 0.001);
        assert!(out.is_empty());
    }

    #[test]
    fn shape_only_changes_preserve_local_position_in_both_modes() {
        let ctx = egui::Context::default();
        let mut input = Input::default();
        let screen = vec2(100., 80.);
        let update = |position, shape| {
            Some(DesktopPointerParams {
                stream: hird_protocol::StreamId(4),
                position,
                shape: Some(shape),
            })
        };
        input.update_cursor(&ctx, None, screen);
        assert!(input.shape.is_none(), "legacy hub paints its own cursor");
        input.update_cursor(
            &ctx,
            update(Some([9, 10]), DesktopPointerShape::Arrow),
            screen,
        );
        assert_eq!(input.cursor, Some(vec2(9., 10.)));
        input.cursor = Some(vec2(18., 19.));
        input.update_cursor(
            &ctx,
            update(
                None,
                DesktopPointerShape::Bitmap {
                    width: 2,
                    height: 1,
                    hotspot: [1, 0],
                    rgba: "AAAAAP////8=".into(),
                },
            ),
            screen,
        );
        input.switch_mode();
        assert!(matches!(input.shape, Some(Shape::Bitmap(_, hot)) if hot == vec2(1., 0.)));
        assert_eq!(input.cursor, Some(vec2(18., 19.)));
        input.update_cursor(&ctx, update(None, DesktopPointerShape::Hidden), screen);
        assert!(matches!(input.shape, Some(Shape::Hidden)));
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
