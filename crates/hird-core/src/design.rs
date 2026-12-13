//! The design tokens: one table for every renderer (docs/07-ui.md#design-tokens).
//!
//! egui reads these constants directly. Native renderers receive [`metrics`] in the initial
//! controller frame. One unit is an egui point or a native device-independent unit at 100 %.

use serde_json::{Value, json};

pub mod drawn;
pub mod icon;
pub mod sheet;

/// The interaction state a component is drawn in. Production code fills it from the toolkit's
/// response (hover, press, focus); the state sheets force it. Every flag is independent: a
/// selected row can be hovered and focused at once, and each shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Interaction {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hovered: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pressed: bool,
    /// The current item: the open thread, the active tab, the page shown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    /// Keyboard focus (the ring), never implied by selection.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub focused: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// In the sidebar's multi-selection (D138).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub multi: bool,
    /// A finished turn nobody has looked at (D114).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// A disclosure shows what it holds; a selector's menu is open.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// A field whose value is refused.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub invalid: bool,
}

/// The spacing scale. Every gap, inset and padding is one of these.
pub mod transcript {
    pub const TASK_RADIUS: f32 = 6.0;
    pub const TASK_PAD_X: f32 = 14.0;
    pub const TASK_PAD_Y: f32 = 10.0;
}

pub mod space {
    /// Optical glyph alignment and the focus ring only.
    pub const HAIR: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const ITEM_GAP_X: f32 = 6.0;
    pub const ITEM_GAP_Y: f32 = XS;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;

    /// Inset of a panel's content from its edges.
    pub const PANEL_INSET: f32 = L;
    /// The chat column's gutter on each side.
    pub const CHAT_GUTTER: f32 = XL;
    /// Between sections of a page or a form.
    pub const SECTION_GAP: f32 = XL;
    /// Between a label and its field.
    pub const LABEL_GAP: f32 = XS;
}

/// One text role: size and line height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub size: f32,
    pub line: f32,
    pub bold: bool,
}

/// The type scale: five proportional sizes and one monospace size, regular and bold.
pub mod text {
    use super::Type;
    pub const CAPTION: Type = Type { size: 12.0, line: 16.0, bold: false };
    /// Wrapped guidance uses the font's compact paragraph advance.
    pub const CAPTION_PARAGRAPH: Type = Type { line: 14.0, ..CAPTION };
    pub const UI: Type = Type { size: 14.0, line: 20.0, bold: false };
    pub const ROW_TITLE: Type = Type { size: 14.0, line: 20.0, bold: true };
    pub const MESSAGE: Type = Type { size: 15.0, line: 22.0, bold: false };
    pub const SECTION: Type = Type { size: 16.0, line: 24.0, bold: true };
    pub const TITLE: Type = Type { size: 20.0, line: 28.0, bold: true };
    pub const MONO: Type = Type { size: 13.0, line: 20.0, bold: false };
}

/// Compact Android metrics and touch targets shared by all Android window sizes.
pub mod phone {
    use super::{Type, row, space, text};

    pub const MEDIUM_WIDTH: f32 = 600.0;
    pub const EXPANDED_WIDTH: f32 = 840.0;
    pub const EXPANDED_LIST_WIDTH: f32 = 340.0;
    /// Below this window height (dp) a wide window is **short**: a phone held sideways gets the
    /// landscape layout, not the tablet's (P626). 480 dp is Android's own compact-height bound;
    /// it is to be confirmed on real devices.
    pub const SHORT_HEIGHT: f32 = 480.0;
    pub const STARTUP_STATUS_INSET: f32 = 60.0;
    pub const PR_DESCRIPTION_HEIGHT: f32 = 110.0;
    pub const FILE_MIN_WIDTH: f32 = 400.0;
    pub const FILE_MAX_WIDTH: f32 = 2400.0;
    pub const TOUCH: f32 = 48.0;
    pub const ONE: f32 = TOUCH;
    pub const TWO: f32 = row::TWO + space::S;
    pub const THREE: f32 = row::THREE + space::S;
    pub const ACTIVITY: f32 = 36.0;
    pub const CONTROL: f32 = 44.0;
    pub const ACTION_ICON: f32 = 20.0;
    pub const SHEET_RADIUS: f32 = space::L;
    pub const GUTTER: f32 = space::L;
    pub const CARD_PAD_X: f32 = space::L;
    pub const CARD_PAD_Y: f32 = space::M;
    pub const MESSAGE: Type = Type { size: 16.0, line: 24.0, ..text::MESSAGE };
    /// The editor and its controls keep their existing type in every Android orientation.
    pub const COMPOSER_MESSAGE: Type = Type { size: 16.0, line: 23.0, ..text::MESSAGE };
    pub const COMPOSER_UI: Type = Type { line: 19.0, ..text::UI };
    pub const COMPOSER_MONO: Type = Type { line: 18.0, ..text::MONO };
    pub const COMPOSER_ACTION_SIZE: f32 = 15.0;
    pub const COMPOSER_BUTTON_HEIGHT: f32 = 40.0;
    /// Space above the composer's button row.
    pub const COMPOSER_ROW_GAP: f32 = 6.0;
    pub const COMPOSER_ICON_HIT: f32 = 44.0;
    pub const COMPOSER_BUTTON_PAD_X: f32 = 18.0;
    pub const COMPOSER_BUTTON_PAD_Y: f32 = 9.0;
    pub const COMPOSER_MENU_INSET: f32 = 20.0;
    pub const COMPOSER_MENU_TITLE_GAP: f32 = 10.0;
    pub const COMPOSER_MENU_CHECK_SLOT: f32 = 28.0;
    pub const COMPOSER_MENU_CHECK: f32 = 18.0;
    pub const COMPOSER_CARET: f32 = 10.0;
    pub const COMPOSER_CARET_GAP: f32 = 3.0;
}

/// Corner radii.
pub mod radius {
    /// Rows, buttons, inputs.
    pub const CONTROL: f32 = 6.0;
    /// Cards, menus, bubbles, code blocks.
    pub const CARD: f32 = 8.0;
    /// Dialogs.
    pub const MODAL: f32 = 12.0;
}

/// Row anatomy, shared by the sidebar, the dock, menus, the commander, trees and navigation.
pub mod row {
    /// A one-line row.
    pub const ONE: f32 = 32.0;
    /// A two-line row: 6 + 20 + 16 + 6.
    pub const TWO: f32 = 48.0;
    /// The dock's three-line row: 6 + 20 + 20 + 16 + 6.
    pub const THREE: f32 = 68.0;
    /// Top and bottom padding of a multi-line row.
    pub const PAD_Y: f32 = 6.0;
    /// From the row's left edge to its leading slot, and from its trailing slot to the right.
    pub const PAD_X: f32 = 12.0;
    /// The leading slot: a state mark or a glyph.
    pub const SLOT: f32 = 16.0;
    /// Between the slot and the title, and between the title and the trailing slot.
    pub const GAP: f32 = 8.0;
    /// From the row's left edge to the title after its leading slot.
    pub const TITLE_OFFSET: f32 = PAD_X + SLOT + GAP;
    /// An icon-only action: its hit area and its glyph.
    pub const ICON_HIT: f32 = 32.0;
    pub const ICON: f32 = 16.0;
    pub const ICON_INSET: f32 = (ICON_HIT - ICON) / 2.0;
    /// Indentation of one tree level.
    pub const INDENT: f32 = 16.0;
    /// A row's inset from the edges of the panel or list it sits in.
    pub const INSET: f32 = 8.0;
    /// An activity line in the transcript (a worked line, a step).
    pub const ACTIVITY: f32 = 28.0;
    /// The unread dot (candidate U2), in its own slot of `SLOT`.
    pub const UNREAD_DOT: f32 = 6.0;
}

/// Lines: where they are allowed is the border policy (docs/07-ui.md#border-policy).
pub mod line {
    /// Between the window's regions; the edge of a floating surface.
    pub const HAIRLINE: f32 = 1.0;
    /// The keyboard focus ring, drawn inside the hit area.
    pub const FOCUS: f32 = 2.0;
    /// The left accent of a request card.
    pub const ACCENT: f32 = 2.0;
    /// The left mark of a multi-selected row (D138).
    pub const MULTI: f32 = 3.0;
}

/// The scrollbar, the same in every scroll area and on both axes.
pub mod scroll {
    /// Reserved whenever the area can scroll, so content never re-wraps.
    pub const GUTTER: f32 = 12.0;
    pub const THUMB_REST: f32 = 4.0;
    pub const THUMB_HOVER: f32 = 6.0;
    pub const THUMB_DRAG: f32 = 8.0;
    pub const THUMB_MIN: f32 = 28.0;
    pub const TAB_THUMB_OFFSET: f32 = (THUMB_DRAG - GUTTER) / 2.0;
    /// Opacity of the thumb (the secondary text colour) at rest; opaque on hover and drag.
    pub const REST_ALPHA: f32 = 0.55;
}

/// Side-pane component dimensions.
pub mod pane {
    pub const MENU_W: f32 = 240.0;
    pub const TAB_STRIP: f32 = 40.0;
    pub const TAB_MIN: f32 = 110.0;
    pub const TAB_MAX: f32 = 200.0;
    pub const TAB_SCROLL_LINGER_MS: u64 = 600;
    pub const ADDRESS_MIN: f32 = 80.0;
    pub const TERMINAL_SEARCH_W: f32 = 368.0;
    pub const TERMINAL_PANEL_MIN: f32 = 120.0;
    pub const TERMINAL_TRANSCRIPT_MIN: f32 = 160.0;
    pub const TERMINAL_DIVIDER_HIT: f32 = 6.0;
    pub const TERMINAL_DIVIDER_RULE: f32 = 1.0;
    pub const LINE_NUMBER_PAD: f32 = super::space::S;
    pub const LINE_NUMBER_END_INSET: f32 = super::space::XS;
    pub const DIFF_SIGN_WIDTH: f32 = super::space::L;
    pub const DIFF_COLUMN_GAP: f32 = super::space::S;
    pub const FILE_BODY_INSET: f32 = 2.0;
}

/// A shadow: offset down, blur, and black's opacity in dark and in light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub y: f32,
    pub blur: f32,
    pub dark: f32,
    pub light: f32,
}

/// Depth: only floating surfaces cast a shadow.
pub mod depth {
    use super::Shadow;
    pub const MENU: Shadow = Shadow { y: 4.0, blur: 12.0, dark: 0.20, light: 0.12 };
    pub const DIALOG: Shadow = Shadow { y: 12.0, blur: 32.0, dark: 0.28, light: 0.18 };
    /// The scrim behind a dialog: black's opacity in dark and in light.
    pub const SCRIM: (f32, f32) = (0.46, 0.32);
    /// A dialog card's padding.
    pub const DIALOG_PAD: f32 = 24.0;
    /// A dialog card's width: a confirmation, and a form.
    pub const DIALOG_CONFIRM: f32 = 440.0;
    pub const DIALOG_FORM: f32 = 560.0;
    /// Inside a dialog: between groups of fields, and above the action row.
    pub const DIALOG_GROUP_GAP: f32 = 16.0;
    pub const DIALOG_ACTIONS_GAP: f32 = 24.0;
    /// Between the paragraphs of a confirmation's prose.
    pub const DIALOG_PROSE_GAP: f32 = 12.0;
    /// A dialog card keeps this far from the window's edges (its max height is the window's
    /// less twice this); beyond that its body scrolls.
    pub const DIALOG_MARGIN: f32 = 24.0;
    /// The most a dialog's revealed block (a transcript preview) is tall, padding included:
    /// 8 mono lines; beyond that it scrolls.
    pub const DIALOG_REVEAL: f32 = 184.0;
}

/// Controls.
/// A state mark's size: the box a mark is drawn into (the spinner's face; its ring is
/// `drawn::spinner` of it). 12 inside a row's 16 slot, 16 in the thread header's gutter.
pub mod mark {
    pub const ROW: f32 = 12.0;
    pub const HEADER: f32 = 16.0;
}

pub mod control {
    /// Height of a button and of a one-line input: a one-line row's.
    pub const HEIGHT: f32 = 32.0;
    /// A small button (caption text: `Retry` in a group header, `Copy` on a code block, the
    /// G2 count) and its horizontal padding.
    pub const HEIGHT_SMALL: f32 = 24.0;
    pub const PAD_X_SMALL: f32 = 8.0;
    /// A button's horizontal padding.
    pub const PAD_X: f32 = 12.0;
    /// An input's padding.
    pub const INPUT_PAD_X: f32 = 12.0;
    /// 6 + 20 + 6 = `HEIGHT`.
    pub const INPUT_PAD_Y: f32 = 6.0;
    /// A question's free-text editor grows from one row to this many before it scrolls.
    pub const QUESTION_ANSWER_MAX_ROWS: u32 = 5;
    pub const fn field_height(lines: u32) -> f32 {
        if lines <= 1 { HEIGHT } else { lines as f32 * super::text::UI.line + 2.0 * super::space::M }
    }
    /// A toggle switch's track; its knob is inset by `space::HAIR`.
    pub const TOGGLE_W: f32 = 32.0;
    pub const TOGGLE_H: f32 = 18.0;
    /// A checkbox's box, and its corner radius.
    pub const CHECK: f32 = 16.0;
    pub const CHECK_RADIUS: f32 = 4.0;
    /// A disabled toggle is drawn as an enabled one at this opacity.
    pub const DISABLED_OPACITY: f32 = 0.5;
    /// The composer's static context meter: its bar.
    pub const METER_W: f32 = 64.0;
    pub const METER_H: f32 = 4.0;
}

/// The window's frame.
pub mod settings {
    pub const NAV_WIDTH: f32 = 220.0;
    pub const UPDATE_OVERLAY_MAX: f32 = 460.0;
    pub const NAV_CONTENT_EDGE: f32 = 20.0;
    pub const NAME_COLUMN_MIN: f32 = 200.0;
    pub const FACT_NAME_MAX_SHARE: f32 = 0.40;
    pub const CHOICE_MAX: f32 = 240.0;
    pub const CHOICE_HIT_PAD: f32 = super::space::S;
    pub const CHOICE_NAME_GAP: f32 = super::space::L;
    pub const THEME_SWATCH: f32 = 12.0;
    pub const THEME_SWATCH_RADIUS: f32 = 4.0;
    pub const DISTRO_FIELD_MAX: f32 = 7.0 * super::space::XXL;
    pub const SECTION_ACTION_OUTSET: f32 = super::control::PAD_X;

    #[derive(Clone, Copy, serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProviderFormLayout {
        pub open_gap: f32,
        pub field_gap: f32,
        pub label_gap: f32,
        pub field_height: f32,
        pub input_pad_x: f32,
        pub choice_name_reserve: f32,
        pub choice_max_width: f32,
        pub choice_outset: f32,
        pub choice_pad_x: f32,
        pub actions_gap: f32,
        pub action_spacing: f32,
        pub action_pad_x: f32,
    }

    pub const PROVIDER_FORM: ProviderFormLayout = ProviderFormLayout {
        open_gap: super::space::L,
        field_gap: super::space::L,
        label_gap: super::space::LABEL_GAP,
        field_height: super::control::HEIGHT,
        input_pad_x: super::control::INPUT_PAD_X,
        choice_name_reserve: CHOICE_MAX + super::space::L,
        choice_max_width: CHOICE_MAX + super::space::S * 2.,
        choice_outset: super::space::S,
        choice_pad_x: super::space::S,
        actions_gap: super::space::XL,
        action_spacing: super::space::ITEM_GAP_X,
        action_pad_x: super::control::PAD_X,
    };
}

pub mod shell {
    /// Nominal native client minimum in desktop DIPs, independent of application zoom.
    pub const WINDOW_MIN_WIDTH: f32 = 720.0;
    pub const WINDOW_MIN_HEIGHT: f32 = 600.0;
    /// Below this layout width the pane becomes a full content tab.
    pub const SPLIT_FROM: f32 = 960.0;
    /// Below this layout width the sidebar becomes a strip with a drawer.
    pub const SIDEBAR_INLINE_FROM: f32 = 1000.0;
    pub const SIDEBAR_DRAWER_WIDTH: f32 = 280.0;
    /// The window's own title strip.
    pub const TITLEBAR: f32 = 40.0;
    /// The maximum width for fixed reading layouts, such as Settings.
    pub const COLUMN_MAX: f32 = 800.0;
    /// The initial reading width for the resizable conversation column.
    pub const CHAT_DEFAULT_WIDTH: f32 = 800.0;
    pub const COLUMN_MIN: f32 = 320.0;
    pub const PANE_MIN: f32 = 280.0;
    /// While the agents pill floats over the content region, the column's side margin on
    /// both sides (so the column stays centred and the pill never covers it).
    pub const PILL_GUTTER: f32 = crate::agents::PILL_WIDTH + 20.0;
}

/// The footer's Usage and hub button (and the strip's foot): per provider its glyph and one
/// bar of its tightest limit, the bar's text from 80 % consumed, then the hub mark.
pub mod usage {
    /// The provider glyph and the hub mark.
    pub const GLYPH: f32 = 12.0;
    /// The bar: five square segments with a gap between them, 24 wide all in.
    pub const SEGMENTS: u32 = 5;
    pub const SEGMENT: f32 = 4.0;
    pub const SEGMENT_GAP: f32 = 1.0;
    pub const BAR_W: f32 = 24.0;
    /// Glyph → bar, bar → text, text (or bar) → the next provider or the hub mark.
    pub const GLYPH_GAP: f32 = 4.0;
    pub const TEXT_GAP: f32 = 6.0;
    pub const ITEM_GAP: f32 = 8.0;
    /// The share consumed from which a bar has its text beside it.
    pub const TEXT_FROM: u32 = 80;
    /// The button's padding on each side.
    pub const PAD: f32 = 4.0;
    /// One account's vertical slot in the compact sidebar footer.
    pub const RAIL_ACCOUNT: f32 = 24.0;
    pub const POPOVER: f32 = 300.0;
    pub const POPOVER_BODY_INSET: f32 = super::space::S * 2.0;
    pub const RAIL_WIDTH: f32 = super::row::ICON_HIT + super::space::XS * 2.0;
    pub const RIGHT_INSET: f32 = super::row::PAD_X - PAD;
    pub const SEGMENT_RADIUS: f32 = 1.0;
    pub const PARTIAL: f32 = 0.45;
    pub const STALE: f32 = 0.55;
}

/// Menus: flat, grouped by section headers, rows of `row::ONE`.
pub mod menu {
    /// Between the menu's edge and its rows.
    pub const PAD: f32 = 4.0;
    /// A group's header: caption text, 4 + 16 + 4.
    pub const HEADER: f32 = 24.0;
    /// The model picker's width.
    pub const WIDTH: f32 = 280.0;
    /// Minimum outer width of a selector menu.
    pub const SELECTOR_MIN: f32 = 160.0;
    pub const CHECK_LEAD: f32 = super::row::SLOT + super::row::GAP;
    pub const TRAILING_GAP: f32 = 2.0 * super::row::GAP;
    pub const ITEM_HORIZONTAL_PADDING: f32 = 2.0 * super::row::PAD_X;
    pub const CHECK_ITEM_FRAME: f32 = ITEM_HORIZONTAL_PADDING + CHECK_LEAD + 2.0 * PAD;
    pub const TYPE_AHEAD_MS: u32 = 750;

    #[derive(Clone, Copy, Debug, serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct CheckedMenuLayout {
        pub min_outer_width: f32,
        pub max_outer_width: Option<f32>,
        pub outer_frame: f32,
        pub trailing_gap: f32,
        pub right_aligned: bool,
    }

    pub const SETTINGS_SELECTOR: CheckedMenuLayout = CheckedMenuLayout {
        min_outer_width: SELECTOR_MIN,
        max_outer_width: Some(WIDTH),
        outer_frame: CHECK_ITEM_FRAME,
        trailing_gap: TRAILING_GAP,
        right_aligned: true,
    };
}

/// The lift preview for a sidebar drag.
pub mod moving {
    pub const PREVIEW_MAX_WIDTH: f32 = 320.0;
}

/// The first-run grid.
pub mod first_run {
    pub const MAX_WIDTH: f32 = 800.0;
    pub const GRID_MIN_WIDTH: f32 = 720.0;
}

/// The in-window Commander overlay.
pub mod commander {
    /// Maximum width of the palette.
    pub const WIDTH: f32 = 600.0;
    /// Top edge, measured from the window top.
    pub const TOP: f32 = 112.0;
    /// Search row height.
    pub const QUERY: f32 = 40.0;
    /// Space left below the palette when its list scrolls.
    pub const BOTTOM: f32 = super::space::XL;
    /// Search row horizontal inset.
    pub const QUERY_PAD: f32 = super::menu::PAD + super::row::PAD_X;
}

fn type_json(t: Type) -> Value {
    json!({ "size": t.size, "line": t.line, "bold": t.bold })
}

fn shadow_json(s: Shadow) -> Value {
    json!({ "y": s.y, "blur": s.blur, "dark": s.dark, "light": s.light })
}

/// The whole table, for a renderer that is not Rust. Revised together with the constants:
/// a renderer that finds no value for a key keeps its default.
pub fn metrics() -> Value {
    let phone = json!({
        "mediumWidth": phone::MEDIUM_WIDTH, "expandedWidth": phone::EXPANDED_WIDTH,
        "expandedListWidth": phone::EXPANDED_LIST_WIDTH, "shortHeight": phone::SHORT_HEIGHT,
        "startupStatusInset": phone::STARTUP_STATUS_INSET,
        "prDescriptionHeight": phone::PR_DESCRIPTION_HEIGHT,
        "fileMinWidth": phone::FILE_MIN_WIDTH, "fileMaxWidth": phone::FILE_MAX_WIDTH,
        "touch": phone::TOUCH, "one": phone::ONE,
        "two": phone::TWO, "three": phone::THREE, "activity": phone::ACTIVITY,
        "control": phone::CONTROL, "actionIcon": phone::ACTION_ICON,
        "sheetRadius": phone::SHEET_RADIUS, "chatGutter": phone::GUTTER,
        "cardPadX": phone::CARD_PAD_X, "cardPadY": phone::CARD_PAD_Y,
        "message": type_json(phone::MESSAGE),
        "composerType": {
            "message": type_json(phone::COMPOSER_MESSAGE),
            "ui": type_json(phone::COMPOSER_UI), "mono": type_json(phone::COMPOSER_MONO),
            "actionSize": phone::COMPOSER_ACTION_SIZE,
        },
        "composerControls": {
            "buttonHeight": phone::COMPOSER_BUTTON_HEIGHT, "rowGap": phone::COMPOSER_ROW_GAP, "iconHit": phone::COMPOSER_ICON_HIT,
            "buttonPadX": phone::COMPOSER_BUTTON_PAD_X, "buttonPadY": phone::COMPOSER_BUTTON_PAD_Y,
            "menuInset": phone::COMPOSER_MENU_INSET, "menuTitleGap": phone::COMPOSER_MENU_TITLE_GAP,
            "menuCheckSlot": phone::COMPOSER_MENU_CHECK_SLOT, "menuCheck": phone::COMPOSER_MENU_CHECK,
            "caret": phone::COMPOSER_CARET, "caretGap": phone::COMPOSER_CARET_GAP,
        },
    });
    let mut metrics = json!({
        "space": {
            "hair": space::HAIR, "xs": space::XS, "itemGapX": space::ITEM_GAP_X, "s": space::S, "m": space::M, "l": space::L,
            "xl": space::XL, "xxl": space::XXL, "panelInset": space::PANEL_INSET,
            "chatGutter": space::CHAT_GUTTER, "sectionGap": space::SECTION_GAP, "labelGap": space::LABEL_GAP,
        },
        "transcript": { "taskRadius": transcript::TASK_RADIUS, "taskPadX": transcript::TASK_PAD_X, "taskPadY": transcript::TASK_PAD_Y },
        "type": {
            "caption": type_json(text::CAPTION), "ui": type_json(text::UI), "rowTitle": type_json(text::ROW_TITLE),
            "message": type_json(text::MESSAGE), "section": type_json(text::SECTION), "title": type_json(text::TITLE),
            "mono": type_json(text::MONO),
        },
        "radius": { "control": radius::CONTROL, "card": radius::CARD, "modal": radius::MODAL },
        "row": {
            "one": row::ONE, "two": row::TWO, "three": row::THREE, "padY": row::PAD_Y, "padX": row::PAD_X,
            "slot": row::SLOT, "gap": row::GAP, "titleOffset": row::TITLE_OFFSET, "searchInset": row::TITLE_OFFSET,
            "iconHit": row::ICON_HIT, "icon": row::ICON, "iconInset": row::ICON_INSET, "indent": row::INDENT,
            "inset": row::INSET, "activity": row::ACTIVITY, "unreadDot": row::UNREAD_DOT, "menuInset": menu::PAD,
        },
        "line": { "hairline": line::HAIRLINE, "focus": line::FOCUS, "accent": line::ACCENT, "multi": line::MULTI },
        "scroll": {
            "gutter": scroll::GUTTER, "thumbRest": scroll::THUMB_REST, "thumbHover": scroll::THUMB_HOVER,
            "thumbDrag": scroll::THUMB_DRAG, "thumbMin": scroll::THUMB_MIN, "restAlpha": scroll::REST_ALPHA,
        },
        "depth": {
            "menu": shadow_json(depth::MENU), "dialog": shadow_json(depth::DIALOG),
            "scrimDark": depth::SCRIM.0, "scrimLight": depth::SCRIM.1, "dialogPad": depth::DIALOG_PAD,
            "dialogConfirm": depth::DIALOG_CONFIRM, "dialogForm": depth::DIALOG_FORM,
            "dialogGroupGap": depth::DIALOG_GROUP_GAP, "dialogActionsGap": depth::DIALOG_ACTIONS_GAP,
            "dialogProseGap": depth::DIALOG_PROSE_GAP, "dialogMargin": depth::DIALOG_MARGIN, "dialogReveal": depth::DIALOG_REVEAL,
        },
        "control": {
            "height": control::HEIGHT, "padX": control::PAD_X, "heightSmall": control::HEIGHT_SMALL, "padXSmall": control::PAD_X_SMALL, "inputPadX": control::INPUT_PAD_X,
            "inputPadY": control::INPUT_PAD_Y, "questionAnswerMaxRows": control::QUESTION_ANSWER_MAX_ROWS,
            "toggleW": control::TOGGLE_W, "toggleH": control::TOGGLE_H,
            "check": control::CHECK, "checkRadius": control::CHECK_RADIUS, "disabledOpacity": control::DISABLED_OPACITY, "meterW": control::METER_W, "meterH": control::METER_H,
        },
        "mark": { "row": mark::ROW, "header": mark::HEADER },
        "drawn": drawn::metrics(),
        "inbox": crate::dialog_view::inbox_layout::metrics(),
        "icons": icon::TABLE.iter().map(|(name, code, _)| ((*name).to_owned(), json!(u32::from(*code)))).collect::<serde_json::Map<String, Value>>(),
        "symbols": icon::CAPTION_SYMBOLS.iter().map(|(text, glyph)| (text.to_string(), json!(u32::from(*glyph)))).collect::<serde_json::Map<String, Value>>(),
        "timeline": { "column": crate::timeline::COLUMN, "pitch": crate::timeline::PITCH,
            "minPitch": crate::timeline::MIN_PITCH, "minEntries": crate::timeline::MIN_ENTRIES,
            "jumpBand": crate::timeline::JUMP_BAND, "jumpInset": crate::timeline::JUMP_INSET,
            "jumpRadius": control::HEIGHT_SMALL / 2.0,
            "endInset": crate::timeline::END_INSET, "scrollMargin": crate::timeline::MARGIN,
            "markLeft": crate::timeline::MARK_LEFT, "markStroke": crate::timeline::MARK_STROKE,
            "mutedDash": crate::timeline::MUTED_DASH, "mutedBoundary": crate::timeline::MUTED_BOUNDARY,
            "dash": crate::timeline::DASH, "dashLit": crate::timeline::DASH_LIT,
            "boundaryWidth": crate::timeline::BOUNDARY_WIDTH, "boundaryHeight": crate::timeline::BOUNDARY_HEIGHT },
        "composer": { "editorMinHeight": crate::compose::MIN_ROWS as f32 * text::MESSAGE.line,
            "editorMaxLines": crate::compose::MAX_ROWS, "chatReflowWidth": crate::shell_layout::CHAT_REFLOW_WIDTH },
        "agentsPill": { "shortHeight": 420.0, "width": crate::agents::PILL_WIDTH, "radius": crate::agents::PILL_WIDTH / 2.0,
            "padding": (crate::agents::PILL_WIDTH - row::ICON_HIT) / 2.0 - line::HAIRLINE,
            "harness": crate::agents::PILL_ICON,
            "count": crate::agents::PILL_COUNT, "denominator": crate::agents::PILL_DENOMINATOR,
            "corner": text::UI.size + 2.0 * space::HAIR,
            "row": crate::agents::PILL_ROW, "label": crate::agents::GLYPH_H,
            "ruleMargin": (crate::agents::SEP_H - line::HAIRLINE) / 2.0,
            "verticalPadding": crate::agents::PILL_VERTICAL_PADDING / 2.0 - line::HAIRLINE,
            "budget": crate::agents::BUDGET_H, "right": crate::agents::PILL_RIGHT,
            "edge": crate::agents::PILL_EDGE, "dragGrip": crate::agents::PILL_DRAG_GRIP,
            "cardMargin": crate::agents::CARD_MARGIN, "cardWidth": crate::agents::CARD_W,
            "floatingMin": crate::shell_layout::AGENTS_FLOATING_MIN,
            "compactReservation": crate::shell_layout::AGENTS_COMPACT_RESERVATION,
            "moreTitle": text::CAPTION.size - 1.0, "moreCount": text::CAPTION.size,
            "moreActivity": text::CAPTION.size - 2.0 },
        "runningCommands": { "listHeight": crate::running_commands::LIST_HEIGHT,
            "logHeight": crate::running_commands::LOG_HEIGHT,
            "rowHeight": crate::running_commands::ROW_HEIGHT },
        "settings": { "navWidth": settings::NAV_WIDTH, "navContentEdge": settings::NAV_CONTENT_EDGE,
            "androidBody": type_json(phone::MESSAGE), "androidDetail": type_json(text::UI), "updateOverlayMax": settings::UPDATE_OVERLAY_MAX,
            "nameColumnMin": settings::NAME_COLUMN_MIN, "factNameMaxShare": settings::FACT_NAME_MAX_SHARE, "choiceMax": settings::CHOICE_MAX,
            "choiceHitPad": settings::CHOICE_HIT_PAD,
            "choiceLabelMargin": settings::CHOICE_NAME_GAP - settings::CHOICE_HIT_PAD,
            "themeSwatch": settings::THEME_SWATCH, "themeSwatchRadius": settings::THEME_SWATCH_RADIUS,
            "distroFieldMax": settings::DISTRO_FIELD_MAX, "providerForm": settings::PROVIDER_FORM },
        "shell": { "windowMinWidth": shell::WINDOW_MIN_WIDTH, "windowMinHeight": shell::WINDOW_MIN_HEIGHT,
            "splitFrom": shell::SPLIT_FROM, "sidebarInlineFrom": shell::SIDEBAR_INLINE_FROM,
            "sidebarDrawerWidth": shell::SIDEBAR_DRAWER_WIDTH, "titlebar": shell::TITLEBAR, "columnMax": shell::COLUMN_MAX, "chatDefaultWidth": shell::CHAT_DEFAULT_WIDTH, "columnMin": shell::COLUMN_MIN, "paneMin": shell::PANE_MIN, "pillGutter": shell::PILL_GUTTER },
        "pane": { "menuWidth": pane::MENU_W, "tabStrip": pane::TAB_STRIP, "tabMin": pane::TAB_MIN, "tabMax": pane::TAB_MAX,
            "tabScrollLingerMs": pane::TAB_SCROLL_LINGER_MS, "tabThumbOffset": scroll::TAB_THUMB_OFFSET,
            "addressMin": pane::ADDRESS_MIN, "terminalSearchWidth": pane::TERMINAL_SEARCH_W,
            "terminalPanelMin": pane::TERMINAL_PANEL_MIN, "terminalTranscriptMin": pane::TERMINAL_TRANSCRIPT_MIN,
            "terminalDividerHit": pane::TERMINAL_DIVIDER_HIT, "terminalDividerInset": -pane::TERMINAL_DIVIDER_HIT / 2.0,
            "terminalDividerRule": pane::TERMINAL_DIVIDER_RULE, "terminalDividerRuleTop": pane::TERMINAL_DIVIDER_HIT / 2.0 - pane::TERMINAL_DIVIDER_RULE,
            "lineNumberPad": pane::LINE_NUMBER_PAD, "lineNumberEndInset": pane::LINE_NUMBER_END_INSET,
            "diffSignWidth": pane::DIFF_SIGN_WIDTH, "diffColumnGap": pane::DIFF_COLUMN_GAP,
            "fileBodyInset": pane::FILE_BODY_INSET,
            "browserToolsMinWidth": crate::pane_view::BROWSER_TOOLS_MIN_WIDTH },
        "commander": {
            "width": commander::WIDTH, "top": commander::TOP, "query": commander::QUERY,
            "bottom": commander::BOTTOM, "queryPad": commander::QUERY_PAD,
            "symbols": icon::CAPTION_SYMBOLS.iter().filter_map(|(text, _)| {
                icon::menu_caption_symbol(*text).map(|glyph| (text.to_string(), json!(u32::from(glyph))))
            }).collect::<serde_json::Map<String, Value>>(),
        },
        "menu": { "pad": menu::PAD, "header": menu::HEADER, "width": menu::WIDTH, "selectorMin": menu::SELECTOR_MIN,
            "checkItemFrame": menu::CHECK_ITEM_FRAME, "typeAheadMs": menu::TYPE_AHEAD_MS },
        "usage": {
            "glyph": usage::GLYPH, "segments": usage::SEGMENTS, "segment": usage::SEGMENT, "segmentGap": usage::SEGMENT_GAP,
            "barW": usage::BAR_W, "glyphGap": usage::GLYPH_GAP, "textGap": usage::TEXT_GAP, "itemGap": usage::ITEM_GAP,
            "textFrom": usage::TEXT_FROM, "pad": usage::PAD, "railAccount": usage::RAIL_ACCOUNT, "popover": usage::POPOVER,
            "popoverBodyInset": usage::POPOVER_BODY_INSET, "railWidth": usage::RAIL_WIDTH, "rightInset": usage::RIGHT_INSET,
            "segmentRadius": usage::SEGMENT_RADIUS,
        },
    });
    metrics["phone"] = phone;
    metrics
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALE: [f32; 8] = [0.0, space::HAIR, space::XS, space::S, space::M, space::L, space::XL, space::XXL];

    #[test]
    fn rows_add_up_to_their_lines() {
        assert_eq!(row::TWO, row::PAD_Y * 2.0 + text::ROW_TITLE.line + text::CAPTION.line);
        assert_eq!(row::THREE, row::PAD_Y * 2.0 + text::ROW_TITLE.line + text::UI.line + text::CAPTION.line);
        assert_eq!(row::ONE, row::PAD_Y * 2.0 + text::UI.line);
        assert_eq!(control::HEIGHT, control::INPUT_PAD_Y * 2.0 + text::UI.line);
        assert_eq!(control::HEIGHT, row::ONE);
    }

    #[test]
    fn insets_come_from_the_scale() {
        for v in [space::PANEL_INSET, space::CHAT_GUTTER, space::SECTION_GAP, space::LABEL_GAP, row::PAD_X, row::GAP, row::INDENT] {
            assert!(SCALE.contains(&v), "{v} is not on the spacing scale");
        }
    }

    #[test]
    fn the_usage_bar_adds_up() {
        assert_eq!(usage::BAR_W, usage::SEGMENT * usage::SEGMENTS as f32 + usage::SEGMENT_GAP * (usage::SEGMENTS - 1) as f32);
    }

    #[test]
    fn the_table_names_every_group() {
        let m = metrics();
        for key in ["space", "type", "radius", "row", "line", "scroll", "depth", "control", "menu", "shell", "icons", "drawn", "usage", "commander"] {
            assert!(m[key].is_object(), "{key}");
        }
        assert_eq!(m["type"]["title"]["size"], 20.0);
        assert_eq!(m["icons"]["more"], 0xEA7C);
    }

    #[test]
    fn a_phone_held_sideways_is_short_and_a_tablet_is_not() {
        // P626: a 412 × 915 dp phone in landscape is wide enough for Medium or Expanded, but
        // its height is below the short bound; a tablet's height (≥ 600 dp) is above it.
        let m = metrics();
        let short = m["phone"]["shortHeight"].as_f64().unwrap() as f32;
        assert_eq!(short, phone::SHORT_HEIGHT);
        assert!(412.0 < short && short < 600.0);
        assert!(915.0 >= phone::EXPANDED_WIDTH);
    }
}
