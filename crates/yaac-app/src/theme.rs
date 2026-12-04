//! Colour tokens from the screen brief (docs/design/screens.md), dark and light, and how they
//! become egui's style. Flat: 1 px borders, small radii, no shadows except floating menus.

use egui::{self, Color32, CornerRadius, FontFamily, FontId, Shadow, Stroke, Visuals};

pub(crate) use yaac_core::prefs::ThemePref as ThemeChoice;

/// The tokens of one theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub raised: Color32,
    /// Faint fill: user message, inputs, code, hover.
    pub faint: Color32,
    /// The hairline between regions — the only border.
    pub border: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub unavailable: Color32,
    /// The one filled button on a screen.
    pub primary: Color32,
    /// Text on the primary button (and on the dangerous-action button).
    pub on_primary: Color32,
    /// A row or a quiet control under the pointer: a neutral tint between `bg` and `selected`.
    pub hover: Color32,
    /// A row or a control while pressed: a step past `selected`.
    pub pressed: Color32,
    /// A selected (or multi-selected) row under the pointer: half-way from `selected` to
    /// `pressed`. Derived ([`Palette::derived`]), never set by hand.
    pub selected_hover: Color32,
    /// The primary button under the pointer and pressed: `primary` 12 % and 24 % towards
    /// `bg`. Derived.
    pub primary_hover: Color32,
    pub primary_pressed: Color32,
    /// The filled danger button (a confirmation's destructive primary) under the pointer and
    /// pressed: `failed` 12 % and 24 % darker (towards `bg` in dark, `text` in light), so it
    /// reads as a step and its ink keeps 4.5:1. Derived.
    pub failed_hover: Color32,
    pub failed_pressed: Color32,
    /// The ink on the filled danger button: `on_primary` (both are the ink on a filled
    /// control). Derived.
    pub on_failed: Color32,
    /// `hover` and `pressed` on a floating surface (a menu, a dialog, a popover): the same
    /// step they make over `panel`, taken over `raised` (`raised + (hover − panel)` per
    /// channel). Derived. Painters get them through [`Palette::on_raised`].
    pub raised_hover: Color32,
    pub raised_pressed: Color32,
    /// Selected row fill, and selected text: a neutral tint.
    pub selected: Color32,
    /// A row in the sidebar's multi-selection (D138): a neutral tint at least as strong as
    /// `selected`, with a bar in the primary text colour at its left edge.
    pub multi: Color32,
    pub selection_bg: Color32,
    /// The 2 px focus ring.
    pub focus: Color32,
    /// Running: no hue, the primary text colour.
    pub running: Color32,
    pub needs: Color32,
    pub failed: Color32,
    pub done: Color32,
    pub git_added: Color32,
    pub git_modified: Color32,
    pub git_deleted: Color32,
    /// A finished turn nobody has looked at (D114): the one hue beside the failed red and
    /// the git colours (an exception to D83). Drawn as an outline, never as text.
    pub unseen: Color32,
    /// Fast mode (D125): the lightning toggle when on, and the running spinner of a turn in
    /// fast mode. A graphic, never text: 3:1 against every surface it is drawn on.
    pub fast: Color32,
    pub ultrafast: Color32,
    pub scrim: Color32,
    /// Fill of code blocks.
    pub code_bg: Color32,
    /// The user's message bubble (D155): a cool neutral clearly stronger than `faint`, so the
    /// user's messages stand out among long agent output.
    pub user_bg: Color32,
    /// `!` mode (P346): the composer's frame and bar and the transcript's command blocks. A
    /// muted terminal green, apart from the state, git and speed colours; reads as text on
    /// every surface.
    pub shell: Color32,
    /// Syntax colours for code, in the transcript and in the file pane: apart from the git
    /// and state colours, so a constant never reads as a deletion.
    pub code_keyword: Color32,
    pub code_string: Color32,
    pub code_comment: Color32,
    pub code_number: Color32,
    pub code_type: Color32,
    /// Grounds of an added and a removed diff line, and of the changed words inside them.
    pub diff_added: Color32,
    pub diff_removed: Color32,
    pub diff_add_word: Color32,
    pub diff_del_word: Color32,
}

/// `a` moved `num / den` of the way towards `b`, per channel, rounded.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a channel stays in 0..=255")]
const fn mix(a: Color32, b: Color32, num: i32, den: i32) -> Color32 {
    const fn ch(x: u8, y: u8, num: i32, den: i32) -> u8 {
        let (x, y) = (x as i32, y as i32);
        ((x * den + (y - x) * num + den / 2) / den) as u8
    }
    Color32::from_rgb(ch(a.r(), b.r(), num, den), ch(a.g(), b.g(), num, den), ch(a.b(), b.b(), num, den))
}

/// `a` moved by the step from `from` to `to`, per channel, clamped.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255")]
const fn step(a: Color32, from: Color32, to: Color32) -> Color32 {
    const fn ch(a: u8, from: u8, to: u8) -> u8 {
        let v = a as i32 + to as i32 - from as i32;
        (if v < 0 { 0 } else if v > 255 { 255 } else { v }) as u8
    }
    Color32::from_rgb(ch(a.r(), from.r(), to.r()), ch(a.g(), from.g(), to.g()), ch(a.b(), from.b(), to.b()))
}

/// The scrim behind a dialog or the Commander: `depth::SCRIM` (dark, light) as an alpha.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a token between 0 and 1")]
const SCRIM_DARK: u8 = (yaac_core::design::depth::SCRIM.0 * 255.0 + 0.5) as u8;
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a token between 0 and 1")]
const SCRIM_LIGHT: u8 = (yaac_core::design::depth::SCRIM.1 * 255.0 + 0.5) as u8;

fn sorted_channels(color: Color32) -> [u8; 3] {
    let mut channels = [color.r(), color.g(), color.b()];
    channels.sort_unstable();
    channels
}

const fn hex(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Palette {
    pub(crate) const DARK: Palette = Palette {
        dark: true,
        bg: hex(0x16181D),
        panel: hex(0x1B1E24),
        raised: hex(0x22262E),
        faint: hex(0x1E2128),
        border: hex(0x2E333D),
        text: hex(0xE6E8EC),
        text2: hex(0x9AA2AF),
        unavailable: hex(0x8891A0),
        primary: hex(0xE6E8EC),
        on_primary: hex(0x16181D),
        hover: hex(0x242830),
        pressed: hex(0x303540),
        selected_hover: Color32::TRANSPARENT,
        primary_hover: Color32::TRANSPARENT,
        primary_pressed: Color32::TRANSPARENT,
        failed_hover: Color32::TRANSPARENT,
        failed_pressed: Color32::TRANSPARENT,
        on_failed: Color32::TRANSPARENT,
        raised_hover: Color32::TRANSPARENT,
        raised_pressed: Color32::TRANSPARENT,
        selected: hex(0x2A2E37),
        multi: hex(0x30353F),
        selection_bg: hex(0x3D4451),
        focus: hex(0xC9CED6),
        running: hex(0xE6E8EC),
        needs: hex(0xF2B24C),
        failed: hex(0xFF7C87),
        done: hex(0x4CC38A),
        git_added: hex(0x73C991),
        git_modified: hex(0xE2C08D),
        git_deleted: hex(0xF47C7C),
        unseen: hex(0x6495ED),
        fast: hex(0xF5C518),
        ultrafast: hex(0x5BA8FF),
        scrim: Color32::from_black_alpha(SCRIM_DARK),
        code_bg: hex(0x1E2128),
        user_bg: hex(0x2D333E),
        shell: hex(0x9DBF7A),
        code_keyword: hex(0xC68CFF),
        code_string: hex(0x9ECE6A),
        code_comment: hex(0x7E9C6E),
        code_number: hex(0xF09A5C),
        code_type: hex(0x6CC4FF),
        diff_added: hex(0x1B322C),
        diff_removed: hex(0x39252D),
        diff_add_word: hex(0x285943),
        diff_del_word: hex(0x663947),
    }
    .derived();

    pub(crate) const LIGHT: Palette = Palette {
        dark: false,
        bg: hex(0xFFFFFF),
        panel: hex(0xF5F6F8),
        raised: hex(0xF7F8FA),
        faint: hex(0xF3F4F7),
        border: hex(0xDADDE3),
        text: hex(0x1A1D23),
        text2: hex(0x5B6472),
        unavailable: hex(0x646E7C),
        primary: hex(0x1A1D23),
        on_primary: hex(0xFFFFFF),
        hover: hex(0xECEEF1),
        pressed: hex(0xDDE1E7),
        selected_hover: Color32::TRANSPARENT,
        primary_hover: Color32::TRANSPARENT,
        primary_pressed: Color32::TRANSPARENT,
        failed_hover: Color32::TRANSPARENT,
        failed_pressed: Color32::TRANSPARENT,
        on_failed: Color32::TRANSPARENT,
        raised_hover: Color32::TRANSPARENT,
        raised_pressed: Color32::TRANSPARENT,
        selected: hex(0xE6E8EC),
        multi: hex(0xE6E8EC),
        selection_bg: hex(0xCBD0D9),
        focus: hex(0x3A4050),
        running: hex(0x1A1D23),
        needs: hex(0x8F5600),
        failed: hex(0xBF2636),
        done: hex(0x17754D),
        git_added: hex(0x166F31),
        git_modified: hex(0x855D00),
        git_deleted: hex(0xC22E29),
        unseen: hex(0x4A7FE0),
        fast: hex(0x9A7000),
        ultrafast: hex(0x1764BA),
        scrim: Color32::from_black_alpha(SCRIM_LIGHT),
        code_bg: hex(0xF3F4F7),
        user_bg: hex(0xE3E7EE),
        shell: hex(0x4A6E2C),
        code_keyword: hex(0x8A2BC2),
        code_string: hex(0x2E7D32),
        code_comment: hex(0x4E7A3A),
        code_number: hex(0xB35000),
        code_type: hex(0x1A5FB4),
        diff_added: hex(0xE7F5EB),
        diff_removed: hex(0xFBEAEC),
        diff_add_word: hex(0xB9E7C8),
        diff_del_word: hex(0xF6BEC5),
    }
    .derived();

    /// Build an independent palette. The base selects the lightness of an unspecified
    /// canvas and text, while the theme's own colours supply the hue of each fallback.
    pub(crate) fn custom(theme: &yaac_core::themes::Theme) -> Self {
        use yaac_core::themes::Base;
        let dark = theme.base == Base::Dark;
        let supplied = |key| theme.colors.get(key).and_then(|text| {
            let rgb = u32::from_str_radix(text.strip_prefix('#')?, 16).ok()?;
            Some(hex(rgb))
        });
        let seed = ["bg", "panel", "primary", "text"].into_iter().find_map(supplied)
            .or_else(|| theme.colors.keys().find_map(|key| supplied(key))).unwrap_or(Color32::GRAY);
        let tinted = |gray| mix(Color32::from_gray(gray), seed, 12, 100);
        let bg = supplied("bg").unwrap_or_else(|| tinted(if dark { 22 } else { 250 }));
        let text = supplied("text").unwrap_or_else(|| tinted(if dark { 242 } else { 22 }));
        let tint = |step| mix(bg, text, step, 100);
        let color = |key, derived| supplied(key).unwrap_or(derived);
        let panel = color("panel", tint(4));
        let raised = color("raised", tint(8));
        let faint = color("faint", tint(6));
        let text2 = color("text2", tint(66));
        let primary = color("primary", text);
        let primary_dark = (u16::from(primary.r()) * 2 + u16::from(primary.g()) * 7 + u16::from(primary.b())) < 1280;
        let on_primary = color("on_primary", tinted(if primary_dark { 255 } else { 0 }));
        let selected = color("selected", tint(12));
        let pressed = mix(selected, text, 6, 100);
        let unavailable = [18, 12, 6].into_iter().map(|step| mix(text2, pressed, step, 100))
            .find(|ink| contrast(*ink, pressed) >= 4.5).unwrap_or(text2);
        let needs = color("needs", mix(text, primary, 1, 3));
        let done = color("done", text2);
        let failed = color("failed", text);
        let fast = color("fast", needs);
        let ultrafast = color("ultrafast", primary);
        let shell = color("shell", mix(text2, done, 1, 2));
        // Retain the theme's saturation and brightness while preserving the conventional
        // green and red cues if its status inks use another hue.
        let [low, mid, high] = sorted_channels(done);
        let git_added = if done.g() == high { done } else { mix(done, Color32::from_rgb(mid, high, low), 3, 4) };
        let [low, mid, high] = sorted_channels(failed);
        let git_deleted = if failed.r() == high && failed.g() == low { failed } else {
            mix(failed, Color32::from_rgb(high, low, mid), 3, 4)
        };
        let shade = mix(bg, Color32::BLACK, 2, 3);
        let scrim = Color32::from_rgba_unmultiplied(shade.r(), shade.g(), shade.b(), if dark { SCRIM_DARK } else { SCRIM_LIGHT });
        Self {
            dark, bg, panel, raised, faint, text, text2, primary, on_primary, selected, pressed,
            needs, done, failed, git_added, git_deleted, fast, ultrafast, shell, scrim,
            border: color("border", tint(22)),
            hover: mix(bg, selected, 7, 10),
            unavailable,
            multi: mix(selected, text, 6, 100),
            selection_bg: mix(selected, text, 12, 100),
            focus: text,
            running: text,
            git_modified: needs,
            unseen: mix(primary, text, 1, 3),
            code_bg: faint,
            user_bg: color("user_bg", mix(faint, primary, 1, 8)),
            code_keyword: mix(text, primary, 3, 5),
            code_string: mix(text, done, 3, 5),
            code_comment: text2,
            code_number: mix(text, needs, 3, 5),
            code_type: mix(text, ultrafast, 3, 5),
            diff_added: mix(bg, git_added, 13, 100),
            diff_removed: mix(bg, git_deleted, 13, 100),
            diff_add_word: mix(bg, git_added, 30, 100),
            diff_del_word: mix(bg, git_deleted, 30, 100),
            selected_hover: Color32::TRANSPARENT,
            primary_hover: Color32::TRANSPARENT,
            primary_pressed: Color32::TRANSPARENT,
            failed_hover: Color32::TRANSPARENT,
            failed_pressed: Color32::TRANSPARENT,
            on_failed: Color32::TRANSPARENT,
            raised_hover: Color32::TRANSPARENT,
            raised_pressed: Color32::TRANSPARENT,
        }.derived()
    }

    /// The palette with its derived state colours computed from the others.
    pub(crate) const fn derived(mut self) -> Self {
        self.selected_hover = mix(self.selected, self.pressed, 1, 2);
        self.primary_hover = mix(self.primary, self.bg, 12, 100);
        self.primary_pressed = mix(self.primary, self.bg, 24, 100);
        // Darker, in both themes: towards the darker of the ground and the text.
        let dark_end = if self.dark { self.bg } else { self.text };
        self.failed_hover = mix(self.failed, dark_end, 12, 100);
        self.failed_pressed = mix(self.failed, dark_end, 24, 100);
        self.on_failed = self.on_primary;
        self.raised_hover = step(self.raised, self.panel, self.hover);
        self.raised_pressed = step(self.raised, self.panel, self.pressed);
        self
    }

    /// This palette for what is drawn on a floating surface (a menu's rows, a dialog's controls,
    /// a popover's buttons): `hover` and `pressed` are the raised pair, so a hover fill shows
    /// on `raised` as it does on `panel`. The host of the surface passes it to every painter
    /// inside; nothing else changes.
    pub(crate) const fn on_raised(&self) -> Self {
        let mut p = *self;
        p.hover = self.raised_hover;
        p.pressed = self.raised_pressed;
        if !self.dark {
            // In the light palette faint is too close to raised. Use the canvas inset.
            p.faint = self.bg;
            p.code_bg = self.bg;
        }
        p
    }

    /// Fields and code on a panel use the canvas step as their inset.
    pub(crate) const fn on_panel(&self) -> Self {
        let mut p = *self;
        p.faint = self.bg;
        p.code_bg = self.bg;
        p
    }

    /// A mark's colour.
    pub(crate) fn mark(&self, mark: yaac_core::attention::Mark) -> Color32 {
        use yaac_core::attention::Mark as M;
        match mark {
            M::Running => self.running,
            // The needs-you mark is the red exclamation (D113).
            M::NeedsYou => self.failed,
            M::Paused => self.needs,
            M::Failed => self.failed,
            M::Done => self.done,
            M::Waiting | M::Background | M::Idle | M::Offline | M::Off => self.text2,
        }
    }

    /// Selected text's background: the neutral selected-row tint, a step stronger so a
    /// selection over a faint fill (a user message, code) still reads.
    pub(crate) fn text_selection(&self) -> Color32 {
        self.selection_bg
    }

    /// A faint ground for an added (green) or removed (red) diff line.
    pub(crate) fn diff_ground(&self, added: bool) -> Color32 {
        let c = if added { self.git_added } else { self.git_deleted };
        let a = if self.dark { 26 } else { 24 };
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
    }

    /// Every token, for tests. Destructuring makes adding an unchecked role a compile error.
    #[cfg(test)]
    fn roles(&self) -> Vec<(&'static str, Color32)> {
        macro_rules! colors {
            ($($role:ident),+ $(,)?) => {{
                let Self { dark: _, $($role,)+ } = *self;
                vec![$((stringify!($role), $role)),+]
            }};
        }
        colors!(
            bg, panel, raised, faint, border, text,
            text2, unavailable, primary, on_primary, hover, pressed,
            selected_hover, primary_hover, primary_pressed, failed_hover, failed_pressed, on_failed,
            raised_hover, raised_pressed, selected, multi, selection_bg, focus,
            running, needs, failed, done, git_added, git_modified,
            git_deleted, unseen, fast, ultrafast, scrim, code_bg,
            user_bg, shell, code_keyword, code_string, code_comment, code_number,
            code_type, diff_added, diff_removed, diff_add_word, diff_del_word,
        )
    }

    /// The faint tint behind a `!`-mode field (P346).
    pub(crate) fn shell_tint(&self) -> Color32 {
        let a = if self.dark { 18 } else { 14 };
        Color32::from_rgba_unmultiplied(self.shell.r(), self.shell.g(), self.shell.b(), a)
    }

    /// A translucent version of a colour, for tag fills.
    pub(crate) fn wash(&self, c: Color32) -> Color32 {
        let a = if self.dark { 46 } else { 30 };
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
    }
}

/// Type sizes (points).
pub(crate) mod size {
    pub(crate) const UI: f32 = 13.5;
    pub(crate) const SMALL: f32 = 12.0;
    pub(crate) const PROSE: f32 = 15.0;
    pub(crate) const MONO: f32 = 13.0;
    pub(crate) const TITLE: f32 = 19.0;
    pub(crate) const SECTION: f32 = 14.5;
}

/// The bold family (falls back to the regular face when no bold face is available).
pub(crate) fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub(crate) fn ui(size: f32) -> FontId {
    FontId::proportional(size)
}

pub(crate) fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// egui's style from a palette.
pub(crate) fn apply(ctx: &egui::Context, p: &Palette) {
    let v = visuals(p);
    ctx.set_visuals_of(if p.dark { egui::Theme::Dark } else { egui::Theme::Light }, v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(yaac_core::design::space::ITEM_GAP_X, yaac_core::design::space::ITEM_GAP_Y);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.scroll.floating = true;
        s.spacing.scroll.bar_width = 8.0;
        s.text_styles.insert(egui::TextStyle::Body, ui(size::UI));
        s.text_styles.insert(egui::TextStyle::Button, ui(size::UI));
        s.text_styles.insert(egui::TextStyle::Small, ui(size::SMALL));
        s.text_styles.insert(egui::TextStyle::Monospace, mono(size::MONO));
        s.text_styles.insert(egui::TextStyle::Heading, bold(size::TITLE));
        // Text can be selected and copied everywhere (docs/design/screens.md, "Text can be
        // selected and copied"); a drag may run across several labels.
        s.interaction.selectable_labels = true;
        s.interaction.multi_widget_text_select = true;
    });
}

/// egui's visuals from a palette: no accent hue anywhere — selection, links, the text cursor,
/// slider and checkbox fills are all neutrals.
pub(crate) fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.raised;
    v.extreme_bg_color = p.raised;
    v.text_edit_bg_color = Some(p.raised);
    v.faint_bg_color = p.panel;
    v.code_bg_color = p.code_bg;
    v.hyperlink_color = p.text;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.text2);
    v.selection.bg_fill = p.text_selection();
    // The colour of selected text: it stays primary.
    v.selection.stroke = Stroke::new(1.0, p.text);
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if p.dark { 110 } else { 40 }) };
    v.popup_shadow = Shadow { offset: [0, 3], blur: 10, spread: 0, color: Color32::from_black_alpha(if p.dark { 110 } else { 36 }) };
    v.striped = false;
    for (w, fill) in [
        (&mut v.widgets.noninteractive, p.bg),
        (&mut v.widgets.inactive, p.faint),
        (&mut v.widgets.hovered, p.faint),
        (&mut v.widgets.active, p.selected),
        (&mut v.widgets.open, p.faint),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1.0, p.text);
        w.corner_radius = CornerRadius::same(5);
        w.expansion = 0.0;
    }
    // Checkboxes, radios, and number fields need a visible shape: a solid (not outlined) box.
    v.widgets.inactive.bg_fill = if p.dark { hex(0x3A404C) } else { hex(0xC9CED6) };
    v.widgets.hovered.bg_fill = if p.dark { hex(0x454C5A) } else { hex(0xB9BFC9) };
    // The one line egui draws for us: the hairline between regions (panel separators).
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.window_stroke = Stroke::NONE;
    v.text_cursor.stroke = Stroke::new(2.0, p.text);
    v
}

/// Use the bundled Nerd Font for text, bold labels, and code, with fallback for other scripts.
/// The font family of the icon glyphs.
pub(crate) const ICONS: &str = "icons";

pub(crate) fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(base_fonts());
}

pub(crate) fn base_fonts() -> egui::FontDefinitions {
    font_definitions(system_fonts())
}

fn system_fonts() -> Option<(Vec<u8>, Vec<u8>)> {
    use std::path::PathBuf;
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(windir) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).filter(|_| cfg!(windows)) {
        let dir = PathBuf::from(windir).join("Fonts");
        candidates.push((dir.join("segoeui.ttf"), dir.join("segoeuib.ttf")));
    }
    for (regular, bold) in [
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
        ("/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf"),
        ("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf", "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf"),
        ("/System/Library/Fonts/Supplemental/Arial.ttf", "/System/Library/Fonts/Supplemental/Arial Bold.ttf"),
    ] {
        candidates.push((regular.into(), bold.into()));
    }
    candidates.iter().find_map(|(regular, bold)| {
        Some((std::fs::read(regular).ok()?, std::fs::read(bold).ok()?))
    })
}

fn font_definitions(system: Option<(Vec<u8>, Vec<u8>)>) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut bold_family = Vec::new();
    if let Some((regular, bold)) = system {
        fonts.font_data.insert("sys-regular".into(), std::sync::Arc::new(egui::FontData::from_owned(regular)));
        fonts.font_data.insert("sys-bold".into(), std::sync::Arc::new(egui::FontData::from_owned(bold)));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "sys-regular".into());
        bold_family.push("sys-bold".to_owned());
    }
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    bold_family.extend(fallback);
    let bold = FontFamily::Name("bold".into());
    fonts.families.insert(bold.clone(), bold_family);
    for (family, name, data) in [
        (FontFamily::Proportional, "ubuntu-sans-ui", &include_bytes!("../assets/fonts/UbuntuSansNerdFontPropo-Regular.ttf")[..]),
        (bold.clone(), "ubuntu-sans-bold", &include_bytes!("../assets/fonts/UbuntuSansNerdFontPropo-Bold.ttf")[..]),
        (FontFamily::Monospace, "caskaydia-mono", &include_bytes!("../assets/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf")[..]),
    ] {
        fonts.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_static(data)));
        fonts.families.entry(family).or_default().insert(0, name.to_owned());
    }
    // Hack is already in egui's monospace chain and covers arrows, math and box drawing.
    for family in [&FontFamily::Proportional, &bold] {
        fonts.families.get_mut(family).unwrap().push("Hack".into());
    }
    // Deterministic symbol and emoji fallbacks even on hosts without a system font.
    for (name, bytes, scale) in [
        ("noto-dingbats", &include_bytes!("../assets/fonts/NotoSansSymbols2-Regular-Dingbats.ttf")[..], 1.0),
        ("noto-emoji", &include_bytes!("../assets/fonts/NotoEmoji-Regular-Subset.ttf")[..], 0.85),
    ] {
        let font = egui::FontData::from_static(bytes).tweak(egui::FontTweak { scale, ..Default::default() });
        fonts.font_data.insert(name.into(), std::sync::Arc::new(font));
        for family in [&FontFamily::Proportional, &bold, &FontFamily::Monospace] {
            fonts.families.get_mut(family).unwrap().push(name.into());
        }
    }
    // The icons (yaac_core::design::icon): always the bundled face, whatever text font the
    // user picks.
    fonts.families.insert(FontFamily::Name(ICONS.into()), vec!["ubuntu-sans-ui".to_owned()]);
    let picker_family = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(FontFamily::Name("picker-sample".into()), picker_family);
    fonts
}

/// WCAG contrast ratio.
pub(crate) fn contrast(a: Color32, b: Color32) -> f64 {
    fn lum(c: Color32) -> f64 {
        let f = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }

    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hover_fill_shows_on_every_surface() {
        for p in [Palette::DARK, Palette::LIGHT] {
            let theme = if p.dark { "dark" } else { "light" };
            for (name, ground, hover, pressed) in [("bg", p.bg, p.hover, p.pressed), ("panel", p.panel, p.hover, p.pressed), ("raised", p.raised, p.raised_hover, p.raised_pressed)] {
                let c = contrast(hover, ground);
                assert!(c >= 1.07, "{theme}: hover on {name} is {c:.3}:1");
                let c = contrast(pressed, hover);
                assert!(c >= 1.1, "{theme}: pressed against hover on {name} is {c:.3}:1");
            }
            assert_eq!(p.on_raised().hover, p.raised_hover);
        }
    }

    #[test]
    fn input_and_code_fills_read_on_canvas_panel_and_raised_surfaces() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for (name, ground, inset) in [("canvas", p.bg, p), ("panel", p.panel, p.on_panel()), ("raised", p.raised, p.on_raised())] {
                for fill in [inset.faint, inset.code_bg] {
                    let ratio = contrast(ground, fill);
                    assert!(ratio >= 1.05, "{name}: inset contrast {ratio:.3}:1 in {:?}", p.dark);
                }
            }
        }
    }

    #[test]
    fn the_filled_danger_button_reads_in_every_state() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for fill in [p.failed, p.failed_hover, p.failed_pressed] {
                let c = contrast(p.on_failed, fill);
                assert!(c >= 4.5, "{} theme: {c:.2}:1 on {fill:?}", if p.dark { "dark" } else { "light" });
            }
        }
    }

    #[test]
    fn state_blends_are_derived_roles() {
        for p in [Palette::DARK, Palette::LIGHT] {
            let mid = |a: u8, b: u8| ((u16::from(a) + u16::from(b) + 1) / 2) as u8;
            assert_eq!(p.selected_hover.r(), mid(p.selected.r(), p.pressed.r()));
            assert_ne!(p.primary_hover, p.primary);
            assert_ne!(p.primary_pressed, p.primary_hover);
            assert_ne!(p.selected_hover, Color32::TRANSPARENT);
        }
        // 12 % of the way from #E6E8EC to #16181D.
        assert_eq!(Palette::DARK.primary_hover, Color32::from_rgb(0xCD, 0xCF, 0xD3));
    }

    #[test]
    fn bundled_text_families_lay_out_common_symbols_without_notdef() {
        const SYMBOLS: &str = concat!(
            "←↑→↓↔↖↘↗↙⇒⟶↪✓✔✗✘✅❌•◦‣▪●○─━│┌┬┐└┴┘┼╭╮╰╯═║",
            "≥≤≠±≈∞√∑×÷·‘’“”–—…⚠⚙⏳🚀🎉😀🤔👍📎🧪🔧🛠🔍🤖🙏📌💡🔥🎯✨🟢🟡🔴🟣📝🧠🪄🆕🫡",
        );
        let ctx = egui::Context::default();
        ctx.set_fonts(font_definitions(None));
        ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Panic);
        let mut out = ctx.run_ui(egui::RawInput::default(), |root| {
            root.fonts_mut(|fonts| {
                for font in [ui(15.0), bold(15.0), mono(13.0)] {
                    for ch in SYMBOLS.chars() {
                        assert!(fonts.has_glyph(&font, ch), "{font:?} missing {ch} (U+{:04X})", u32::from(ch));
                    }
                    let sample = format!("Cancel→Delete {SYMBOLS}");
                    let _ = fonts.layout_no_wrap(sample, font, Color32::WHITE);
                }
            });
        });
        out.textures_delta.clear();
    }

    #[test]
    fn the_primary_nerd_fonts_have_the_expected_letter_widths() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |root| {
            root.fonts_mut(|fonts| {
                for font in [ui(14.0), bold(14.0), mono(14.0)] {
                    assert!(fonts.has_glyphs(&font, "YAAC \u{e0b0}\u{eab9}\u{f0c6}\u{f0001}"), "{font:?}");
                    let narrow = fonts.glyph_width(&font, 'i');
                    let wide = fonts.glyph_width(&font, 'W');
                    if font.family == FontFamily::Monospace {
                        assert!((narrow - wide).abs() < 0.01);
                    } else {
                        assert!(wide > narrow * 1.5, "{font:?}");
                    }
                }
            });
        });
        output.textures_delta.clear();
    }

    /// `fg` drawn at opacity `a` over `bg`.
    fn blend(fg: Color32, bg: Color32, a: f32) -> Color32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a channel in 0..=255")]
        let mix = |f: u8, b: u8| (f32::from(f) * a + f32::from(b) * (1.0 - a)).round() as u8;
        Color32::from_rgb(mix(fg.r(), bg.r()), mix(fg.g(), bg.g()), mix(fg.b(), bg.b()))
    }

    /// The old blue accents, as RGB bytes (written in decimal so this file never contains
    /// their hex spelling, which the source scan below looks for).
    const OLD_BLUES: &[[u8; 3]] = &[
        [108, 140, 255],
        [59, 91, 219],
        [143, 168, 255],
        [47, 74, 192],
        [76, 154, 255],
        [26, 102, 199],
        [38, 48, 82],
        [228, 234, 253],
    ];

    fn is_old_blue(c: Color32) -> bool {
        OLD_BLUES.iter().any(|b| c.r() == b[0] && c.g() == b[1] && c.b() == b[2])
    }

    #[test]
    fn a_custom_theme_derives_every_palette_role_without_base_hues() {
        use yaac_core::themes::{Base, Theme};
        let colors = [
            ("bg", "#251912"), ("panel", "#2D1E15"), ("raised", "#3D291D"), ("faint", "#332218"),
            ("border", "#63462F"), ("text", "#F9E7D2"), ("text2", "#DEC2A3"), ("primary", "#E5A867"),
            ("on_primary", "#281A10"), ("selected", "#503623"), ("needs", "#F0B877"), ("done", "#D8A679"),
            ("failed", "#DE936C"), ("user_bg", "#4A3222"), ("fast", "#F3B46F"), ("ultrafast", "#F7CCA0"),
            ("shell", "#DDB48B"),
        ];
        for (base, built_in) in [(Base::Dark, Palette::DARK), (Base::Light, Palette::LIGHT)] {
            for supplied in [colors.as_slice(), &colors[..1]] {
                let theme = Theme { name: "Warm role test".into(), base,
                    colors: supplied.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect() };
                let custom = Palette::custom(&theme);
                for ((role, custom), (_, builtin)) in custom.roles().into_iter().zip(built_in.roles()) {
                    if custom == builtin {
                        assert!(theme.colors.contains_key(role), "{base:?} inherited the built-in {role}");
                    }
                }
            }
        }
        let warm = Palette::custom(&Theme { name: "Warm role test".into(), base: Base::Dark,
            colors: colors.into_iter().map(|(key, value)| (key.into(), value.into())).collect() });
        assert!(contrast(warm.unavailable, warm.pressed) >= 4.5);
        assert!(contrast(warm.on_primary, warm.primary) >= 4.5);
        assert!(warm.git_added.g() > warm.git_added.r());
        assert!(warm.git_deleted.r() > warm.git_deleted.g());
        assert_ne!(warm.diff_added, warm.diff_removed);
    }

    #[test]
    fn every_text_colour_reads_on_every_surface() {
        for p in [Palette::DARK, Palette::LIGHT] {
            let texts = [
                ("text", p.text),
                ("text2", p.text2),
                ("running", p.running),
                ("needs", p.needs),
                ("failed", p.failed),
                ("done", p.done),
                ("git_added", p.git_added),
                ("git_modified", p.git_modified),
                ("git_deleted", p.git_deleted),
            ];
            for (name, c) in texts {
                for (sname, s) in [("bg", p.bg), ("panel", p.panel), ("raised", p.raised), ("selected", p.selected), ("multi", p.multi)] {
                    let r = contrast(c, s);
                    assert!(r >= 4.5, "{} {name} on {sname}: {r:.2}", if p.dark { "dark" } else { "light" });
                }
            }
            // Unavailable-control text is never used inside rows, so not on the selected tint.
            for s in [p.bg, p.panel, p.raised] {
                assert!(contrast(p.unavailable, s) >= 4.5);
            }
            assert!(contrast(p.on_primary, p.primary) >= 4.5, "primary button label");
            assert!(contrast(p.on_primary, p.failed) >= 4.5 || contrast(Color32::WHITE, p.failed) >= 4.5, "danger button label");
            assert!(contrast(p.text, p.text_selection()) >= 4.5, "selected text");
            // The unseen outline is a graphic, not text: 3:1 against every surface it is drawn on.
            for (sname, s) in [("bg", p.bg), ("panel", p.panel), ("raised", p.raised), ("selected", p.selected), ("faint", p.faint)] {
                let r = contrast(p.unseen, s);
                assert!(r >= 3.0, "{} unseen on {sname}: {r:.2}", if p.dark { "dark" } else { "light" });
            }
            // The fast-mode yellow is a graphic too: 3:1 on every surface, even at the icon
            // opacity (87%) it is drawn with.
            for (sname, s) in [("bg", p.bg), ("panel", p.panel), ("raised", p.raised), ("selected", p.selected), ("faint", p.faint)] {
                let soft = blend(p.fast, s, crate::icons::ICON_OPACITY);
                let r = contrast(soft, s);
                assert!(r >= 3.0, "{} fast on {sname}: {r:.2}", if p.dark { "dark" } else { "light" });
            }
        }
    }

    #[test]
    fn the_shell_colour_reads_and_stands_apart() {
        for p in [Palette::DARK, Palette::LIGHT] {
            let theme = if p.dark { "dark" } else { "light" };
            let tinted = blend(p.shell, p.faint, f32::from(p.shell_tint().a()) / 255.0);
            for (sname, s) in [("bg", p.bg), ("panel", p.panel), ("raised", p.raised), ("faint", p.faint), ("selected", p.selected), ("code_bg", p.code_bg), ("tint", tinted)] {
                let r = contrast(p.shell, s);
                assert!(r >= 4.5, "{theme} shell on {sname}: {r:.2}");
            }
            // The text inside the tinted field still reads.
            assert!(contrast(p.text, tinted) >= 4.5, "{theme} text on the shell tint");
            assert!(contrast(p.text2, tinted) >= 4.5, "{theme} text2 on the shell tint");
            let dist = |a: Color32, b: Color32| {
                let d = |x: u8, y: u8| (f32::from(x) - f32::from(y)).powi(2);
                (d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())).sqrt()
            };
            for (name, c) in [("done", p.done), ("git_added", p.git_added), ("needs", p.needs), ("git_modified", p.git_modified), ("fast", p.fast), ("ultrafast", p.ultrafast), ("unseen", p.unseen), ("failed", p.failed)] {
                let d = dist(p.shell, c);
                assert!(d >= 40.0, "{theme} shell too close to {name}: {d:.0}");
            }
            // Muted: a hue, but not a saturated one.
            let c = p.shell;
            let spread = c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
            assert!((24..=110).contains(&spread), "{theme} shell spread {spread}");
        }
    }

    #[test]
    fn the_users_bubble_stands_out_and_its_text_reads() {
        for p in [Palette::DARK, Palette::LIGHT] {
            let theme = if p.dark { "dark" } else { "light" };
            // Everything drawn inside the bubble: its text, the secondary "Pasted text" and
            // "Context" rows, a failed chip.
            for (name, c) in [("text", p.text), ("text2", p.text2), ("failed", p.failed)] {
                let r = contrast(c, p.user_bg);
                assert!(r >= 4.5, "{theme} {name} on user_bg: {r:.2}");
            }
            // Clearly set apart from the window, and more than the faint fill (D155).
            let bubble = contrast(p.user_bg, p.bg);
            assert!(bubble >= 1.2, "{theme} user_bg on bg: {bubble:.2}");
            assert!(bubble >= contrast(p.faint, p.bg) + 0.08, "{theme}: user_bg is not stronger than faint");
            // A selection inside the bubble still shows.
            let sel = contrast(p.text_selection(), p.user_bg);
            assert!(sel >= 1.15, "{theme} selection on user_bg: {sel:.2}");
            // Still monochrome-calm: a tinted neutral, not a hue.
            let c = p.user_bg;
            let spread = c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
            assert!(spread <= 24, "{c:?} is not a neutral");
        }
    }

    #[test]
    fn running_links_and_the_primary_button_have_no_hue() {
        for p in [Palette::DARK, Palette::LIGHT] {
            assert_eq!(p.running, p.text);
            assert_eq!(p.primary, p.text);
            let v = visuals(&p);
            assert_eq!(v.hyperlink_color, p.text);
            for c in [p.selected, p.multi, p.focus, p.primary, p.text_selection(), v.selection.bg_fill] {
                let spread = c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
                assert!(spread <= 24, "{c:?} is not a neutral");
            }
        }
    }

    #[test]
    fn no_old_blue_in_the_tokens_or_egui_visuals() {
        for p in [Palette::DARK, Palette::LIGHT] {
            for (_, c) in p.roles() {
                assert!(!is_old_blue(c), "{c:?} in the palette");
            }
            let v = visuals(&p);
            let w = &v.widgets;
            let mut cs = vec![v.hyperlink_color, v.selection.bg_fill, v.selection.stroke.color, v.text_cursor.stroke.color, v.panel_fill, v.window_fill, v.extreme_bg_color, v.faint_bg_color, v.code_bg_color];
            for s in [&w.noninteractive, &w.inactive, &w.hovered, &w.active, &w.open] {
                cs.extend([s.bg_fill, s.weak_bg_fill, s.bg_stroke.color, s.fg_stroke.color]);
            }
            for c in cs {
                assert!(!is_old_blue(c), "{c:?} in egui's visuals");
            }
        }
    }

    #[test]
    fn no_old_blue_in_the_source() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut needles = Vec::new();
        for b in OLD_BLUES {
            needles.push(format!("{:02X}{:02X}{:02X}", b[0], b[1], b[2]));
            needles.push(format!("0x{:02X}, 0x{:02X}, 0x{:02X}", b[0], b[1], b[2]));
        }
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap_or_default().to_uppercase();
            for n in &needles {
                assert!(!text.contains(&n.to_uppercase()), "{} contains an old blue ({n})", path.display());
            }
        }
    }
}
