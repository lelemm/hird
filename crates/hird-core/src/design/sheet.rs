//! The state sheets: one fixture both renderers draw, cell for cell, with the same copy and the
//! same geometry (the UX plan's `ux-states` scenes). A page is plain data: where each cell
//! goes (laid out here, from the tokens, so no renderer lays anything out on its own), what it
//! shows (in the demo fleet's words), and the interaction state it is forced into.
//!
//! The renderers draw a cell with the same painters their production screens call; the sheet
//! only forces the state. Anchor ids are `sheet.<page>.<cell id>`.

use serde::Serialize;
use serde_json::Value;

use super::{Interaction, control, depth, menu, row, space, text};
use crate::dialog_view::{self as dv, Action, Block, Control, DialogView, DialogWidth, MenuEntry, Span};

/// A rectangle in logical units: x, y, width, height.
pub type Rect = [f32; 4];

/// The pages, by id. The screenshot scene of page `p` is `ux-states-<p>`.
pub const PAGES: [&str; 6] = ["rows", "dock", "controls", "disclosure", "icons", "dialog"];

/// Every page's size in logical units.
pub const SIZE: [f32; 2] = [1280.0, 800.0];

/// One page.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub id: String,
    pub size: [f32; 2],
    /// Drawn first, in order: the surfaces cells sit on (a sidebar's panel, a menu's popup).
    pub surfaces: Vec<Surface>,
    pub cells: Vec<Cell>,
}

/// A surface a cell sits on, so a fill is judged against the ground it has in the product.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Surface {
    pub role: SurfaceRole,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SurfaceRole {
    /// The window's regions beside the content: the sidebar, the dock, the side pane.
    Panel,
    /// A menu or popover.
    Popup,
}

/// One cell: a caption naming its state, and one component in a forced state.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cell {
    /// Stable: the anchor id is `sheet.<page>.<id>`.
    pub id: String,
    /// Caption-12, secondary, over the cell: its box is `[x, y - 20, w, 16]` for the cell's
    /// `rect` `[x, y, w, h]` (4 above the rect). None for a cell that continues the one above
    /// (the rows under an open group header, the row under an open menu).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption_rect: Option<Rect>,
    /// Where the component goes. A row or a field fills it; a button, a tab or a toggle hugs
    /// its content from its left edge, centred vertically.
    pub rect: Rect,
    pub state: Interaction,
    pub component: Component,
}

/// What a cell shows.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Component {
    SidebarRow(SidebarRow),
    DockRow(DockRow),
    MenuItem(MenuItem),
    TreeRow(TreeRow),
    NavRow(NavRow),
    Button(Button),
    Input(Input),
    Tab(Tab),
    Toggle(Toggle),
    Checkbox(Checkbox),
    Scroll(Scroll),
    SidebarTop(SidebarTop),
    GroupHeader(GroupHeader),
    WorkedLine(WorkedLine),
    ActivityLeaf(ActivityLeaf),
    ControlRow(ControlRow),
    Menu(Menu),
    /// `Show 12 inactive agents` ↔ `Show fewer`; the state's `open` picks the label.
    /// One icon of the table: the glyph at 16 and at 12, its name and codepoint.
    Icon(IconCell),
    ShowMore(Reveal),
    /// A whole dialog: its card from the cell's top-left, never taller than the cell (its body
    /// scrolls beyond that), with states forced on its parts.
    Dialog(DialogCell),
    /// A dialog section: `Show transcript preview` ↔ `Hide preview`.
    SectionToggle(Reveal),
}

/// A thread's state mark in a row's leading slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    Running,
    NeedsYou,
    Waiting,
    Done,
    Failed,
    /// Nothing drawn.
    Idle,
}

/// Git counts; zero counts are not shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Git {
    pub added: u32,
    pub modified: u32,
    pub deleted: u32,
    pub ahead: u32,
    pub behind: u32,
}

/// One part of the git summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitPart {
    Added,
    Modified,
    Deleted,
    Ahead,
    Behind,
}

impl Git {
    /// The summary in its written order, with signs: `+1 ~6 ↑2`. No boxes.
    pub fn parts(&self) -> Vec<(GitPart, String)> {
        [
            (GitPart::Added, self.added, "+"),
            (GitPart::Modified, self.modified, "~"),
            (GitPart::Deleted, self.deleted, "\u{2212}"),
            (GitPart::Ahead, self.ahead, "↑"),
            (GitPart::Behind, self.behind, "↓"),
        ]
        .into_iter()
        .filter(|(_, n, _)| *n > 0)
        .map(|(part, n, sign)| (part, format!("{sign}{n}")))
        .collect()
    }
}

/// A thread's meta line: provider glyph · branch · git summary · workers.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    /// The provider kind, for its glyph (unknown kinds get the fallback glyph).
    pub provider: String,
    pub branch: String,
    pub git: Git,
    pub workers: u32,
}

/// A sidebar thread row: 48, title + age, then the meta line.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarRow {
    pub mark: Mark,
    pub title: String,
    pub age: String,
    pub meta: Meta,
    /// The row has More actions: `⋯` takes the age's place on hover and focus.
    pub action: bool,
    /// How an unread row shows (the state's `unread`): a candidate (OPEN in the plan).
    pub unread_style: UnreadStyle,
}

/// The two candidates for an unread row (OPEN).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum UnreadStyle {
    /// A 1 px ring in the unseen colour inside the row, and a bold title.
    #[default]
    U1,
    /// A bold title and a 6 px dot in the unseen colour in its own slot between the title
    /// and the trailing slot (8 on each side), reserved on every row.
    U2,
}

/// A dock row: 68, three lines.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DockRow {
    pub mark: Mark,
    pub title: String,
    /// The state word after the title (attention and failure are always on this line).
    pub status: String,
    pub age: String,
    /// What it is doing.
    pub doing: String,
    pub meta: Meta,
    /// The pull request, a focusable bare link (`#33290`).
    pub pr: String,
    pub model: String,
    pub target: String,
}

/// A menu row: a check in the leading slot when chosen, the label, a right-aligned caption
/// (a shortcut, or a note like `default`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItem {
    pub label: String,
    pub checked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trailing: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TreeNode {
    FolderOpen,
    FolderClosed,
    File,
}

/// A file-tree row: a folder silhouette (open or closed) or a file, indented 16 a level.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeRow {
    pub name: String,
    pub depth: u32,
    pub node: TreeNode,
    /// A git letter at the trailing edge (`M`, `A`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
}

/// A settings navigation row.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavRow {
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ButtonVariant {
    /// Filled: one per surface.
    Primary,
    /// Text with a hover fill.
    Quiet,
    /// Quiet, in the failed colour.
    Danger,
    /// Filled in the failed colour: a confirmation's destructive primary (never on Enter).
    Destructive,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Button {
    pub variant: ButtonVariant,
    pub label: String,
    /// A key hint: caption text inside the button, never a box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// A one-line field with its label above and its message below.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub label: String,
    pub value: String,
    pub placeholder: String,
    /// Shown under the field when the state is invalid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub title: String,
    /// A close slot at its trailing edge.
    pub closable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Toggle {
    pub on: bool,
    /// Its accessible name (not drawn).
    pub name: String,
}

/// A checkbox and its label; the whole line is the hit area.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkbox {
    pub checked: bool,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Axis {
    Vertical,
    Horizontal,
}

/// A scroll area with real overflowing content. Hovered = the pointer in the gutter;
/// pressed = the thumb being dragged.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scroll {
    pub axis: Axis,
    pub mono: bool,
    pub lines: Vec<String>,
    /// How far it is scrolled, 0 (start) to 1 (end).
    pub offset: f32,
}

/// The sidebar's top: the search field with Order and Group in it, and New beside it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarTop {
    pub placeholder: String,
    /// The two icon buttons' names (tooltips).
    pub order: String,
    pub group: String,
    pub new: String,
}

/// The two candidate group headers (OPEN in the plan). In both the name is left-aligned and
/// the count follows it directly, so nothing shifts when the count appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum GroupStyle {
    /// Closed `api · 3` (the ` · 3` secondary); open `api`; no glyph.
    G1,
    /// The name, then (8 apart) one small quiet count button: `3 +` closed, `3 −` open.
    G2,
}

/// A sidebar group header; the whole header is the toggle. The state's `open` says whether
/// its rows show. A group with no threads shows its name only and has no toggle. The trailing
/// slot, right-aligned in caption-secondary, holds the target: `devbox`, or for an offline
/// target `staging · offline` and then `Retry`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupHeader {
    pub style: GroupStyle,
    pub name: String,
    pub count: u32,
    pub target: String,
    /// The target's connection word when it is not connected (`offline`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// The action beside it (`Retry`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<String>,
}

/// `Worked for 3m 18s · 3 steps`: closed it says what it holds; open, its steps follow.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkedLine {
    pub text: String,
    pub steps: String,
}

/// The only marks that may lead an activity row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LeafMark {
    Failed,
    /// A message this agent sent (mesh direction).
    Out,
    /// A message it received.
    In,
}

/// One step: ends in what it holds (`14 lines`, `reasoning`, `Details`); open, `Hide`, and its
/// body under it on a faint fill with the guide beside it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityLeaf {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<LeafMark>,
    pub text: String,
    pub holds: String,
    pub hide: String,
    /// The body's lines, already broken (so both renderers break them alike).
    pub body: Vec<String>,
    pub mono: bool,
}

/// The two candidate selector styles (OPEN in the plan).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SelectorStyle {
    /// Two-tone label and value; a plate only on hover, focus or open.
    S1,
    /// A permanent neutral plate.
    S2,
}

/// One selector of the composer's control row; its own state (one hovered, one open).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selector {
    pub id: String,
    pub label: String,
    pub value: String,
    pub state: Interaction,
}

/// The composer's control row: selectors, the static context meter, Fork.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRow {
    pub style: SelectorStyle,
    pub selectors: Vec<Selector>,
    /// How full the context window is, 0–100.
    pub context: u8,
    pub fork: String,
}

/// A flat menu, grouped by section headers. (Live menus may open one level of submenu, P607.)
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    pub groups: Vec<MenuGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuGroup {
    pub title: String,
    pub items: Vec<MenuItem>,
}

impl Menu {
    /// Its height: padding, a header per group, a row per item.
    pub fn height(&self) -> f32 {
        let rows: usize = self.groups.iter().map(|g| g.items.len()).sum();
        menu::PAD * 2.0 + menu::HEADER * self.groups.len() as f32 + row::ONE * rows as f32
    }
}

/// An icon of [`super::icon::TABLE`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IconCell {
    pub name: String,
    pub code: u32,
    pub set: String,
}

/// A disclosure whose verb changes: the closed and the open label.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reveal {
    pub closed: String,
    pub open: String,
}

/// A dialog in a sheet: the shared descriptor and the states forced on its parts (by part:
/// `action.cancel`, `field.name`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogCell {
    pub view: DialogView,
    pub parts: Vec<PartState>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartState {
    pub part: String,
    pub state: Interaction,
}

/// The page with this id.
pub fn page(id: &str) -> Option<Page> {
    match id {
        "rows" => Some(rows()),
        "dock" => Some(dock()),
        "controls" => Some(controls()),
        "disclosure" => Some(disclosure()),
        "icons" => Some(icons()),
        "dialog" => Some(dialog()),
        _ => None,
    }
}

/// The page as the Android renderer receives it; `null` for an unknown page.
pub fn view(page_id: &str) -> Value {
    page(page_id).map_or(Value::Null, |p| serde_json::to_value(p).unwrap_or(Value::Null))
}

// ── Layout ────────────────────────────────────────────────────────────────────────────────

/// The page's margin.
const MARGIN: f32 = space::XL;
/// Between cells on a line.
const COL_GAP: f32 = space::L;
/// Between lines of cells.
const LINE_GAP: f32 = space::M;
/// Between groups of lines.
const GROUP_GAP: f32 = space::XL;
/// A caption's line and its gap to the cell.
const CAPTION: f32 = text::CAPTION.line + space::XS;

/// The states of a row, in the rows page's columns.
fn row_states() -> [(&'static str, &'static str, Interaction); 6] {
    [
        ("rest", "rest", Interaction::default()),
        ("hover", "hover", Interaction { hovered: true, ..Interaction::default() }),
        ("pressed", "pressed", Interaction { hovered: true, pressed: true, ..Interaction::default() }),
        ("selected", "selected", Interaction { selected: true, ..Interaction::default() }),
        ("focus", "focus", Interaction { focused: true, ..Interaction::default() }),
        ("disabled", "disabled", Interaction { disabled: true, ..Interaction::default() }),
    ]
}

struct Builder {
    page: Page,
}

impl Builder {
    fn new(id: &str) -> Self {
        Self { page: Page { id: id.into(), size: SIZE, surfaces: Vec::new(), cells: Vec::new() } }
    }

    fn surface(&mut self, role: SurfaceRole, rect: Rect) {
        self.page.surfaces.push(Surface { role, rect });
    }

    /// A cell with its caption above `rect`'s top (`rect` is the component's).
    fn captioned(&mut self, id: impl Into<String>, caption: impl Into<String>, rect: Rect, state: Interaction, component: Component) {
        let caption_rect = [rect[0], rect[1] - CAPTION, rect[2], text::CAPTION.line];
        self.page.cells.push(Cell { id: id.into(), caption: Some(caption.into()), caption_rect: Some(caption_rect), rect, state, component });
    }

    fn plain(&mut self, id: impl Into<String>, rect: Rect, state: Interaction, component: Component) {
        self.page.cells.push(Cell { id: id.into(), caption: None, caption_rect: None, rect, state, component });
    }
}

/// `n` equal columns across `[x, x + w]`.
fn columns(x: f32, w: f32, n: usize) -> Vec<(f32, f32)> {
    let cw = (w - COL_GAP * (n as f32 - 1.0)) / n as f32;
    (0..n).map(|i| (x + i as f32 * (cw + COL_GAP), cw)).collect()
}

fn s(v: &str) -> String {
    v.to_owned()
}

fn meta(provider: &str, branch: &str, git: Git, workers: u32) -> Meta {
    Meta { provider: s(provider), branch: s(branch), git, workers }
}

fn fix_row(action: bool) -> SidebarRow {
    SidebarRow {
        mark: Mark::NeedsYou,
        title: s("Fix frame decoder"),
        age: s("2m"),
        meta: meta("codex", "feature/protocol", Git { added: 1, modified: 6, ahead: 2, ..Git::default() }, 0),
        action,
        unread_style: UnreadStyle::U1,
    }
}

// ── Pages ─────────────────────────────────────────────────────────────────────────────────

/// Lays out one component in every state of `states`, `per_line` to a line, each cell `w`
/// wide; then `extra` cells (a narrow variant) after the last one when they fit on its line.
/// Returns the y under the last line.
#[allow(clippy::too_many_arguments, reason = "one call per kind of row")]
fn state_lines(
    b: &mut Builder,
    mut y: f32,
    id: &str,
    name: &str,
    w: f32,
    h: f32,
    role: SurfaceRole,
    states: &[(&str, &str, Interaction)],
    per_line: usize,
    component: &Component,
    extra: &[(&str, &str, f32, Interaction, Component)],
) -> f32 {
    let mut x = MARGIN;
    y += CAPTION;
    for (i, (sid, sname, state)) in states.iter().enumerate() {
        if i > 0 && i % per_line == 0 {
            y += h + LINE_GAP + CAPTION;
            x = MARGIN;
        }
        let rect = [x, y, w, h];
        b.surface(role, rect);
        b.captioned(format!("{id}.{sid}"), format!("{name} · {sname}"), rect, *state, component.clone());
        x += w + COL_GAP;
    }
    for (sid, caption, ew, state, c) in extra {
        if x + ew > SIZE[0] - MARGIN {
            y += h + LINE_GAP + CAPTION;
            x = MARGIN;
        }
        let rect = [x, y, *ew, h];
        b.surface(role, rect);
        b.captioned(format!("{id}.{sid}"), *caption, rect, *state, c.clone());
        x += ew + COL_GAP;
    }
    y + h
}

/// The real panel widths: the sidebar's and the dock's, and narrow ones where metadata gives way.
const SIDEBAR_W: f32 = 280.0;
const SIDEBAR_NARROW: f32 = 220.0;
const DOCK_W: f32 = 300.0;
const DOCK_NARROW: f32 = 240.0;

fn rows() -> Page {
    let mut b = Builder::new("rows");
    let states = row_states();
    let narrow = Interaction::default();
    let mut y = MARGIN;
    let sidebar = Component::SidebarRow(fix_row(false));
    y = state_lines(
        &mut b,
        y,
        "sidebar-row",
        "Sidebar row",
        SIDEBAR_W,
        row::TWO,
        SurfaceRole::Panel,
        &states,
        4,
        &sidebar,
        &[("narrow", "Sidebar row · narrow (220)", SIDEBAR_NARROW, narrow, sidebar.clone())],
    );
    y += GROUP_GAP;
    let item = Component::MenuItem(MenuItem { label: s("Pinned"), checked: true, trailing: Some(s("Ctrl+Shift+P")) });
    y = state_lines(&mut b, y, "menu-item", "Menu item", menu::WIDTH, row::ONE, SurfaceRole::Popup, &states, 4, &item, &[]);
    y += GROUP_GAP;
    y += CAPTION;
    let combined = [
        ("selected-hover", "Selected + hover", Interaction { selected: true, hovered: true, ..Interaction::default() }, false),
        ("selected-focus", "Selected + focus", Interaction { selected: true, focused: true, ..Interaction::default() }, false),
        (
            "current-multi-unread-focus",
            "Current + multi-selected + unread + focus",
            Interaction { selected: true, multi: true, unread: true, focused: true, ..Interaction::default() },
            false,
        ),
        ("hover-action", "Hover shows More actions in its slot", Interaction { hovered: true, ..Interaction::default() }, true),
    ];
    let mut x = MARGIN;
    for (id, caption, state, action) in combined {
        let rect = [x, y, SIDEBAR_W, row::TWO];
        b.surface(SurfaceRole::Panel, rect);
        b.captioned(format!("combined.{id}"), caption, rect, state, Component::SidebarRow(fix_row(action)));
        x += SIDEBAR_W + COL_GAP;
    }
    y += row::TWO + GROUP_GAP + CAPTION;
    // The unread candidates: one sidebar excerpt of five rows, two unread, in each style.
    let excerpt = [
        (Mark::Running, "Migrate auth module · orchestrator", "now", meta("codex", "main", Git { modified: 4, ..Git::default() }, 3), false),
        (Mark::Done, "users-service", "12m", meta("claude", "main", Git::default(), 0), true),
        (Mark::Idle, "billing-service", "9m", meta("claude", "main", Git::default(), 0), false),
        (Mark::Done, "Release notes", "3h", meta("codex", "main", Git { added: 2, ..Git::default() }, 0), true),
        (Mark::Waiting, "CI integration", "1m", meta("codex", "main", Git { behind: 2, ..Git::default() }, 0), false),
    ];
    let mut x = MARGIN;
    for (style, tag, caption) in [
        (UnreadStyle::U1, "u1", "U1 · ring + bold title"),
        (UnreadStyle::U2, "u2", "U2 · bold title + dot in its own slot"),
    ] {
        // The first row sits at the panel's top, so the caption is above both by the one rule.
        let panel = [x, y, SIDEBAR_W, row::TWO * excerpt.len() as f32 + row::INSET];
        b.surface(SurfaceRole::Panel, panel);
        let mut ry = y;
        for (i, (mark, title, age, m, unread)) in excerpt.iter().enumerate() {
            let rect = [x + row::INSET, ry, SIDEBAR_W - row::INSET * 2.0, row::TWO];
            let c = Component::SidebarRow(SidebarRow { mark: *mark, title: s(title), age: s(age), meta: m.clone(), action: true, unread_style: style });
            let state = Interaction { unread: *unread, ..Interaction::default() };
            let id = format!("{tag}.row-{}", i + 1);
            if i == 0 {
                b.captioned(id, caption, rect, state, c);
            } else {
                b.plain(id, rect, state, c);
            }
            ry += row::TWO;
        }
        x += SIDEBAR_W + COL_GAP;
    }
    b.page
}

fn dock() -> Page {
    let mut b = Builder::new("dock");
    let row_ = DockRow {
        mark: Mark::Running,
        title: s("search-service"),
        status: s("running"),
        age: s("20s"),
        doing: s("rebuilding the index"),
        meta: meta("claude", "main", Git { modified: 3, ..Git::default() }, 1),
        pr: s("#33290"),
        model: s("opus-5.5"),
        target: s("devbox"),
    };
    let c = Component::DockRow(row_);
    let y = state_lines(
        &mut b,
        MARGIN,
        "dock-row",
        "Dock row",
        DOCK_W,
        row::THREE,
        SurfaceRole::Panel,
        &row_states(),
        3,
        &c,
        &[("narrow", "Dock row · narrow (240)", DOCK_NARROW, Interaction::default(), c.clone())],
    );
    // File-tree and settings rows: one-line rows of other panels.
    let mut y = y + GROUP_GAP;
    let cols = columns(MARGIN, SIZE[0] - MARGIN * 2.0, 6);
    let lines: Vec<(&str, &str, Component)> = vec![
        ("tree-folder-open", "Folder, open", Component::TreeRow(TreeRow { name: s("src"), depth: 0, node: TreeNode::FolderOpen, git: None })),
        ("tree-folder-closed", "Folder, closed", Component::TreeRow(TreeRow { name: s("tests"), depth: 0, node: TreeNode::FolderClosed, git: None })),
        ("tree-file", "File", Component::TreeRow(TreeRow { name: s("session.rs"), depth: 1, node: TreeNode::File, git: Some(s("M")) })),
        ("settings-nav", "Settings nav", Component::NavRow(NavRow { label: s("Providers") })),
    ];
    for (id, name, component) in lines {
        y += CAPTION;
        for ((x, w), (sid, sname, state)) in cols.iter().zip(row_states()) {
            let rect = [*x, y, *w, row::ONE];
            b.surface(SurfaceRole::Panel, rect);
            b.captioned(format!("{id}.{sid}"), format!("{name} · {sname}"), rect, state, component.clone());
        }
        y += row::ONE + LINE_GAP;
    }
    b.page
}

fn controls() -> Page {
    let mut b = Builder::new("controls");
    let width = SIZE[0] - MARGIN * 2.0;
    let states5 = [
        ("rest", "rest", Interaction::default()),
        ("hover", "hover", Interaction { hovered: true, ..Interaction::default() }),
        ("pressed", "pressed", Interaction { hovered: true, pressed: true, ..Interaction::default() }),
        ("focus", "focus", Interaction { focused: true, ..Interaction::default() }),
        ("disabled", "disabled", Interaction { disabled: true, ..Interaction::default() }),
    ];
    let buttons = [
        ("button-primary", "Primary", ButtonVariant::Primary, "Queue", Some("Enter")),
        ("button-quiet", "Quiet", ButtonVariant::Quiet, "Send now", Some("Ctrl+Enter")),
        ("button-danger", "Danger", ButtonVariant::Danger, "Delete thread", None),
    ];
    let mut y = MARGIN;
    for (id, name, variant, label, hint) in buttons {
        y += CAPTION;
        for ((x, w), (sid, sname, state)) in columns(MARGIN, width, 5).into_iter().zip(states5) {
            let c = Component::Button(Button { variant, label: s(label), hint: hint.map(s) });
            b.captioned(format!("{id}.{sid}"), format!("{name} · {sname}"), [x, y, w, control::HEIGHT], state, c);
        }
        y += control::HEIGHT + LINE_GAP;
    }
    y += GROUP_GAP - LINE_GAP + CAPTION;
    let input_h = text::CAPTION.line + space::LABEL_GAP + control::HEIGHT + space::XS + text::CAPTION.line;
    let good = Input { label: s("Host"), value: s("devbox.example.com"), placeholder: s("host or user@host"), message: None };
    let bad = Input { value: s("devbox..example.com"), message: Some(s("Not a valid host name")), ..good.clone() };
    let inputs = [
        ("rest", "rest", Interaction::default(), &good),
        ("hover", "hover", Interaction { hovered: true, ..Interaction::default() }, &good),
        ("focus", "focus", Interaction { focused: true, ..Interaction::default() }, &good),
        ("invalid", "invalid", Interaction { invalid: true, ..Interaction::default() }, &bad),
        ("invalid-focus", "invalid + focus", Interaction { invalid: true, focused: true, ..Interaction::default() }, &bad),
        ("disabled", "disabled", Interaction { disabled: true, ..Interaction::default() }, &good),
    ];
    for ((x, w), (sid, sname, state, input)) in columns(MARGIN, width, 6).into_iter().zip(inputs) {
        b.captioned(format!("input.{sid}"), format!("Input · {sname}"), [x, y, w, input_h], state, Component::Input(input.clone()));
    }
    y += input_h + GROUP_GAP + CAPTION;
    let cols7 = columns(MARGIN, width, 7);
    let tabs = [
        ("rest", "rest", Interaction::default()),
        ("hover", "hover", Interaction { hovered: true, ..Interaction::default() }),
        ("selected", "selected", Interaction { selected: true, ..Interaction::default() }),
        ("focus", "focus", Interaction { focused: true, ..Interaction::default() }),
    ];
    for ((x, w), (sid, sname, state)) in cols7.iter().zip(tabs) {
        let rect = [*x, y, *w, row::ONE];
        b.surface(SurfaceRole::Panel, rect);
        b.captioned(format!("tab.{sid}"), format!("Tab · {sname}"), rect, state, Component::Tab(Tab { title: s("app.rs"), closable: true }));
    }
    let toggles = [
        ("on", "on", true, Interaction::default()),
        ("off", "off", false, Interaction::default()),
        ("disabled", "disabled", true, Interaction { disabled: true, ..Interaction::default() }),
    ];
    for ((x, w), (sid, sname, on, state)) in cols7[4..].iter().zip(toggles) {
        let c = Component::Toggle(Toggle { on, name: s("Fast mode") });
        b.captioned(format!("toggle.{sid}"), format!("Toggle · {sname}"), [*x, y, *w, row::ONE], state, c);
    }
    y += row::ONE + LINE_GAP + CAPTION;
    let checks = [
        ("off", "off", false, Interaction::default()),
        ("on", "on", true, Interaction::default()),
        ("focus", "focus", true, Interaction { focused: true, ..Interaction::default() }),
        ("disabled", "disabled", false, Interaction { disabled: true, ..Interaction::default() }),
    ];
    for ((x, w), (sid, sname, checked, state)) in columns(MARGIN, width, 4).into_iter().zip(checks) {
        let c = Component::Checkbox(Checkbox { checked, label: s("Also delete it in the harness") });
        b.captioned(format!("checkbox.{sid}"), format!("Checkbox · {sname}"), [x, y, w, row::ONE], state, c);
    }
    y += row::ONE + GROUP_GAP + CAPTION;
    let titles = [
        "Migrate auth module · orchestrator",
        "users-service",
        "billing-service",
        "search-service",
        "index-rebuild",
        "CI integration",
        "Release notes",
        "Fix frame decoder",
        "Explain the handshake",
        "Try the new parser",
    ];
    let vertical: Vec<String> = titles.iter().chain(titles.iter()).map(|t| s(t)).collect();
    let horizontal: Vec<String> = [
        "running 14 tests",
        "test session::tests::expires_after_the_configured_timeout ... ok",
        "test session::tests::refresh_keeps_the_original_creation_time ... ok",
        "test auth::tests::argon2_parameters_match_the_documented_defaults ... ok",
        "test auth::tests::a_wrong_password_is_rejected_without_timing_leaks ... ok",
        "test users::tests::create_rejects_a_duplicate_email_address ... ok",
        "test users::tests::delete_removes_the_sessions_of_the_user ... ok",
        "test result: ok. 14 passed; 0 failed; 0 ignored; finished in 0.42s",
    ]
    .iter()
    .map(|t| s(t))
    .collect();
    let scrolls = [
        ("rest", "rest", Interaction::default(), 0.0),
        ("gutter-hover", "gutter hover", Interaction { hovered: true, ..Interaction::default() }, 0.0),
        ("drag", "drag", Interaction { hovered: true, pressed: true, ..Interaction::default() }, 0.4),
    ];
    let scroll_h = 200.0;
    let cols6 = columns(MARGIN, width, 6);
    for (i, (x, w)) in cols6.into_iter().enumerate() {
        let (axis, name, lines, mono) =
            if i < 3 { (Axis::Vertical, "Vertical", &vertical, false) } else { (Axis::Horizontal, "Horizontal", &horizontal, true) };
        let (sid, sname, state, offset) = scrolls[i % 3];
        let id = if i < 3 { "scroll-v" } else { "scroll-h" };
        let c = Component::Scroll(Scroll { axis, mono, lines: lines.clone(), offset });
        b.surface(SurfaceRole::Panel, [x, y, w, scroll_h]);
        b.captioned(format!("{id}.{sid}"), format!("{name} scrollbar · {sname}"), [x, y, w, scroll_h], state, c);
    }
    b.page
}

fn disclosure() -> Page {
    let mut b = Builder::new("disclosure");
    let half = (SIZE[0] - MARGIN * 2.0 - XL_GAP) / 2.0;
    let (left, right) = (MARGIN, MARGIN + half + XL_GAP);
    let open = Interaction { open: true, ..Interaction::default() };

    // Left: the sidebar's top and groups, G1 beside G2.
    let mut y_end = 0.0_f32;
    for ((x, w), (style, tag, caption)) in columns(left, half, 2).into_iter().zip([
        (GroupStyle::G1, "g1", "G1 · count after the name, no glyph"),
        (GroupStyle::G2, "g2", "G2 · count button with + and −"),
    ]) {
        let mut y = MARGIN + CAPTION;
        let inner = space::S;
        // The field sits at the panel's top, so the caption is above both by the one rule.
        let top_rect = [x + inner, y, w - inner * 2.0, control::HEIGHT];
        let mut cy = top_rect[1] + control::HEIGHT + space::S;
        let header = |name: &str, count: u32, target: &str| {
            Component::GroupHeader(GroupHeader { style, name: s(name), count, target: s(target), connection: None, retry: None })
        };
        let offline = |name: &str, count: u32, target: &str| {
            Component::GroupHeader(GroupHeader {
                style,
                name: s(name),
                count,
                target: s(target),
                connection: Some(s("offline")),
                retry: Some(s("Retry")),
            })
        };
        let mut items: Vec<(String, f32, Interaction, Component)> = vec![
            (s("header-open"), row::ONE, open, header("api", 2, "devbox")),
            (
                s("row-1"),
                row::TWO,
                Interaction::default(),
                Component::SidebarRow(SidebarRow {
                    mark: Mark::Running,
                    title: s("CI integration"),
                    age: s("1m"),
                    meta: meta("codex", "main", Git { behind: 2, ..Git::default() }, 0),
                    action: false,
                    unread_style: UnreadStyle::U1,
                }),
            ),
            (
                s("row-2"),
                row::TWO,
                Interaction::default(),
                Component::SidebarRow(SidebarRow {
                    mark: Mark::Idle,
                    title: s("billing-service"),
                    age: s("9m"),
                    meta: meta("claude", "main", Git::default(), 0),
                    action: false,
                    unread_style: UnreadStyle::U1,
                }),
            ),
            (s("header-folded"), row::ONE, Interaction::default(), header("search", 2, "gpu-box")),
            (s("header-empty"), row::ONE, Interaction::default(), header("web", 0, "devbox")),
            (s("header-hover"), row::ONE, Interaction { hovered: true, ..Interaction::default() }, header("hird", 2, "devbox")),
            (s("header-focus"), row::ONE, Interaction { focused: true, ..Interaction::default() }, offline("docs", 1, "staging")),
        ];
        let body: f32 = items.iter().map(|i| i.1).sum();
        let panel = [x, y, w, control::HEIGHT + space::S + body + inner];
        b.surface(SurfaceRole::Panel, panel);
        let top = Component::SidebarTop(SidebarTop { placeholder: s("Search…"), order: s("Order"), group: s("Group"), new: s("New") });
        b.captioned(format!("{tag}.top"), caption, top_rect, Interaction::default(), top);
        for (id, h, state, c) in items.drain(..) {
            b.plain(format!("{tag}.{id}"), [x + inner, cy, w - inner * 2.0, h], state, c);
            cy += h;
        }
        y = panel[1] + panel[3];
        y_end = y_end.max(y);
    }

    // Left, under the sidebars: the worked line and its steps.
    let cols = columns(left, half, 2);
    let mut y = y_end + GROUP_GAP + CAPTION;
    let worked = Component::WorkedLine(WorkedLine { text: s("Worked for 3m 18s"), steps: s("3 steps") });
    let leaves = [
        ActivityLeaf {
            mark: None,
            text: s("Ran cargo test -p users · 14 passed"),
            holds: s("14 lines"),
            hide: s("Hide"),
            body: Vec::new(),
            mono: true,
        },
        ActivityLeaf {
            mark: None,
            text: s("Thought for 12s"),
            holds: s(""),
            hide: s(""),
            body: vec![s("Check the frame kind before validating its length.")],
            mono: false,
        },
        ActivityLeaf {
            mark: Some(LeafMark::Out),
            text: s("Sent a message to billing-service"),
            holds: s("Details"),
            hide: s("Hide"),
            body: Vec::new(),
            mono: false,
        },
    ];
    let act = row::ACTIVITY;
    b.captioned("worked.closed", "Worked line · closed", [cols[0].0, y, cols[0].1, act], Interaction::default(), worked.clone());
    b.captioned(
        "leaf.hover",
        "Step · hover",
        [cols[1].0, y, cols[1].1, act],
        Interaction { hovered: true, ..Interaction::default() },
        Component::ActivityLeaf(leaves[0].clone()),
    );
    y += act + LINE_GAP + CAPTION;
    b.captioned("worked.open", "Worked line · open, steps at rest", [left, y, half, act], open, worked);
    y += act;
    // A step's rect starts where its parent's does: its leading slot starts at the parent's
    // text edge, so its text is 24 right of the parent's, counted once.
    for (i, leaf) in leaves.iter().enumerate() {
        let always_open = leaf.holds.is_empty() && !leaf.body.is_empty();
        let height = act + if always_open { space::XS + text::UI.line * leaf.body.len() as f32 + space::S } else { 0.0 };
        b.plain(format!("worked.open.step-{}", i + 1), [left, y, half, height], Interaction { open: always_open, ..Interaction::default() }, Component::ActivityLeaf(leaf.clone()));
        y += height;
    }
    y += LINE_GAP + CAPTION;
    // The thought above is always readable. Use a compact tool result here
    // to demonstrate the separate, collapsible Hide control.
    let open_leaf = ActivityLeaf {
        body: vec![s("test result: ok. 14 passed; 0 failed")],
        ..leaves[0].clone()
    };
    // An open step's body: 4 above it, 8 below it (the ruling for both renderers).
    let body_h = space::XS + text::UI.line * open_leaf.body.len() as f32 + space::S;
    b.captioned("leaf.open", "Step · open", [left, y, half, act + body_h], open, Component::ActivityLeaf(open_leaf));
    y += act + body_h + GROUP_GAP + CAPTION;
    let section = Reveal { closed: s("Show transcript preview"), open: s("Hide preview") };
    b.captioned(
        "section-toggle.closed",
        "Dialog section · closed",
        [cols[0].0, y, cols[0].1, row::ONE],
        Interaction::default(),
        Component::SectionToggle(section.clone()),
    );
    b.captioned("section-toggle.open", "Dialog section · open", [cols[1].0, y, cols[1].1, row::ONE], open, Component::SectionToggle(section));

    // Right: the control row in S1, then S2; then show more and a dialog section.
    let model_menu = Menu {
        groups: vec![MenuGroup {
            title: s("Codex"),
            items: vec![
                MenuItem { label: s("gpt-6.2-sol"), checked: true, trailing: Some(s("default")) },
                MenuItem { label: s("gpt-6.2-astra"), checked: false, trailing: None },
                MenuItem { label: s("gpt-6.2-mini"), checked: false, trailing: None },
            ],
        }],
    };
    let mut y = MARGIN;
    for (style, tag, name) in [(SelectorStyle::S1, "s1", "S1"), (SelectorStyle::S2, "s2", "S2")] {
        let selectors = |hovered: Option<&str>, opened: Option<&str>| -> Vec<Selector> {
            [("model", "Codex", "gpt-6.2-sol"), ("effort", "effort", "high"), ("mode", "mode", "Ask"), ("agents", "agents", "ask")]
                .into_iter()
                .map(|(id, label, value)| Selector {
                    id: s(id),
                    label: s(label),
                    value: s(value),
                    state: Interaction { hovered: hovered == Some(id), open: opened == Some(id), ..Interaction::default() },
                })
                .collect()
        };
        let row = |hovered, opened| Component::ControlRow(ControlRow { style, selectors: selectors(hovered, opened), context: 42, fork: s("Fork") });
        y += CAPTION;
        b.captioned(format!("{tag}.rest"), format!("{name} · rest"), [right, y, half, control::HEIGHT], Interaction::default(), row(None, None));
        y += control::HEIGHT + LINE_GAP + CAPTION;
        b.captioned(
            format!("{tag}.hover"),
            format!("{name} · effort hovered"),
            [right, y, half, control::HEIGHT],
            Interaction::default(),
            row(Some("effort"), None),
        );
        y += control::HEIGHT + LINE_GAP + CAPTION;
        // The menu opens upwards from the model selector, which starts the row, so its place
        // does not depend on any text's width.
        let menu_rect = [right, y, menu::WIDTH, model_menu.height()];
        let row_y = y + model_menu.height() + space::XS;
        // The caption names the state over the menu; the row follows it.
        b.captioned(format!("{tag}.open.menu"), format!("{name} · model open"), menu_rect, Interaction::default(), Component::Menu(model_menu.clone()));
        b.plain(format!("{tag}.open"), [right, row_y, half, control::HEIGHT], Interaction::default(), row(None, Some("model")));
        y = row_y + control::HEIGHT + space::L;
    }
    let cols = columns(right, half, 2);
    let more = Reveal { closed: s("Show 12 inactive agents"), open: s("Show fewer") };
    y += CAPTION;
    b.captioned("show-more.closed", "Show more · closed", [cols[0].0, y, cols[0].1, row::ONE], Interaction::default(), Component::ShowMore(more.clone()));
    b.captioned("show-more.open", "Show more · open", [cols[1].0, y, cols[1].1, row::ONE], open, Component::ShowMore(more));
    b.page
}

/// Every icon of the table, in its order: 8 to a line, each cell 32 high (glyph at 16, glyph
/// at 12, name and codepoint).
fn icons() -> Page {
    let mut b = Builder::new("icons");
    let cols = columns(MARGIN, SIZE[0] - MARGIN * 2.0, 6);
    let mut y = MARGIN;
    for (i, (name, code, set)) in super::icon::TABLE.iter().enumerate() {
        let (x, w) = cols[i % cols.len()];
        if i > 0 && i % cols.len() == 0 {
            y += row::ONE;
        }
        let c = Component::Icon(IconCell { name: s(name), code: u32::from(*code), set: s(set) });
        b.plain(format!("icon.{name}"), [x, y, w, row::ONE], Interaction::default(), c);
    }
    b.page
}

/// Between the disclosure page's two halves.
const XL_GAP: f32 = space::XL;

/// The dialog primitives: a destructive confirmation as it opens (focus on Cancel), a form
/// with a focused field, an invalid one, an S1 selector, an open disclosure and a disabled
/// primary with its reason; a confirmation whose body scrolls; the filled danger button.
fn dialog() -> Page {
    let mut b = Builder::new("dialog");
    let focus = Interaction { focused: true, ..Interaction::default() };
    let hover = Interaction { hovered: true, ..Interaction::default() };
    let part = |part: &str, state: Interaction| PartState { part: s(part), state };
    let left = MARGIN;
    let confirm_w = depth::DIALOG_CONFIRM;
    let form_x = left + confirm_w + XL_GAP;
    let top = MARGIN + CAPTION;

    // A destructive confirmation, as it opens.
    let mut del = DialogView::new("delete", "Delete “Fix frame decoder”?", DialogWidth::Confirm);
    del.body = vec![
        Block::prose("It leaves the sidebar, and its transcript is removed from devbox."),
        Block::Check { name: s("harness"), label: s("Also delete the session in Codex"), checked: true, tip: None },
        Block::warning("This cannot be undone."),
    ];
    del.actions = vec![Action::danger("delete", "Delete"), Action::cancel()];
    let confirm_h = 288.0;
    b.captioned("confirm", "Destructive confirmation · as it opens (focus on Cancel)", [left, top, confirm_w, confirm_h], Interaction::default(), Component::Dialog(DialogCell { view: del, parts: vec![part("action.cancel", focus)] }));

    // A confirmation whose body is taller than its room: the body scrolls under the title.
    let mut long = DialogView::new("mode", "Let this agent act without asking?", DialogWidth::Confirm);
    long.body = vec![
        Block::Prose {
            spans: vec![
                Span { text: s("“Migrate auth module” will run in "), bold: false },
                Span { text: s("Bypass permissions"), bold: true },
                Span { text: s(": it edits files and runs commands without asking first."), bold: false },
            ],
        },
        Block::fact("Thread", "Migrate auth module · orchestrator"),
        Block::fact("Machine", "devbox"),
        Block::fact("Folder", "~/src/auth-service"),
        Block::prose("Its workers keep their own modes. You can change it back from the control row at any time."),
        Block::warning("Commands run with your permissions on devbox."),
    ];
    long.actions = vec![Action::danger("confirm", "Bypass permissions"), Action::cancel()];
    let long_top = top + confirm_h + GROUP_GAP + CAPTION;
    let long_h = 264.0;
    b.captioned("scrolling", "Confirmation · a long body scrolls; title and actions stay", [left, long_top, confirm_w, long_h], Interaction::default(), Component::Dialog(DialogCell { view: long, parts: Vec::new() }));

    // The filled danger button's states, in the third column.
    let side_x = form_x + depth::DIALOG_FORM + XL_GAP;
    let side_w = SIZE[0] - MARGIN - side_x;
    let mut y = top;
    let states = [
        ("rest", "rest", Interaction::default()),
        ("hover", "hover", Interaction { hovered: true, ..Interaction::default() }),
        ("pressed", "pressed", Interaction { hovered: true, pressed: true, ..Interaction::default() }),
        ("focus", "focus", focus),
        ("disabled", "disabled", Interaction { disabled: true, ..Interaction::default() }),
    ];
    for (sid, sname, state) in states {
        let c = Component::Button(Button { variant: ButtonVariant::Destructive, label: s("Delete"), hint: None });
        b.captioned(format!("button-destructive.{sid}"), format!("Destructive · {sname}"), [side_x, y, side_w, control::HEIGHT], state, c);
        y += control::HEIGHT + LINE_GAP + CAPTION;
    }

    // A form: a selector, a focused field, an invalid one, an open disclosure, a status row,
    // and its primary disabled with the reason.
    let model = |id: &str, label: &str, checked: bool, default: bool| MenuEntry::Item {
        id: s(id),
        label: s(label),
        checked,
        trailing: default.then(|| s("default")),
        detail: None,
        disabled: None,
    };
    let mut form = DialogView::new("fork", "Fork this thread", DialogWidth::Form);
    form.body = vec![
        Block::fact("From", "Migrate auth module · after “Run the migration on staging”").with_caption(Some("Today 14:32 · devbox")),
        Block::Selector(dv::Selector {
            name: s("dest"),
            label: s("Continue with"),
            value: s("Claude Code · claude-opus"),
            reason: None,
            menu: vec![
                MenuEntry::Header { label: s("Codex · native") },
                model("codex.gpt", "gpt-5", false, true),
                MenuEntry::Header { label: s("Claude Code · handoff") },
                model("claude.opus", "claude-opus", true, true),
            ],
            caption: None,
        }),
        Block::Group {
            label: s("Name"),
            value: dv::Value::Controls {
                controls: vec![Control::Field { name: s("name"), value: s("Migrate auth module (Claude)"), placeholder: s("A name for the fork"), lines: 1, width: None, error: None }],
            },
            caption: None,
        },
        Block::Group {
            label: s("Branch"),
            value: dv::Value::Controls {
                controls: vec![Control::Field {
                    name: s("branch"),
                    value: s("auth migration"),
                    placeholder: s("fork/auth-migration"),
                    lines: 1,
                    width: None,
                    error: Some(s("A branch name cannot contain spaces")),
                }],
            },
            caption: None,
        },
        Block::info("A handoff starts a new conversation: the agent reads the transcript first."),
        Block::Disclosure {
            name: s("preview"),
            closed: s("Show transcript preview"),
            open: s("Hide preview"),
            is_open: true,
            body: Some(s("user: Run the migration on staging.\nassistant: Ran it: 14 tables, no errors.\nuser: Merge it when CI is green.")),
            waiting: s("Reading the transcript…"),
        },
        Block::Group {
            label: s("First message to the new agent"),
            value: dv::Value::Controls { controls: vec![Control::Field { name: s("message"), value: String::new(), placeholder: s("What should it do next?"), lines: 3, width: None, error: None }] },
            caption: None,
        },
    ];
    form.actions = vec![Action::primary("fork", "Fork").keyless().disabled(Some("Fix the branch name and write the first message")), Action::cancel()];
    let form_h = SIZE[1] - MARGIN - top;
    b.captioned(
        "form",
        "Form · hover: selector, disclosure, Cancel · a field focused, one invalid",
        [form_x, top, depth::DIALOG_FORM, form_h],
        Interaction::default(),
        Component::Dialog(DialogCell {
            view: form,
            parts: vec![part("field.name", focus), part("field.dest", hover), part("field.preview", hover), part("action.cancel", hover)],
        }),
    );
    b.page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(r: Rect) -> bool {
        r[0] >= MARGIN - 0.01 && r[1] >= 0.0 && r[0] + r[2] <= SIZE[0] - MARGIN + 0.01 && r[1] + r[3] <= SIZE[1] - MARGIN + 0.01
    }

    fn overlap(a: Rect, b: Rect) -> bool {
        a[0] < b[0] + b[2] - 0.01 && b[0] < a[0] + a[2] - 0.01 && a[1] < b[1] + b[3] - 0.01 && b[1] < a[1] + a[3] - 0.01
    }

    #[test]
    fn every_page_fits_its_window_without_overlaps() {
        for id in PAGES {
            let p = page(id).expect(id);
            let mut rects: Vec<(String, Rect)> = Vec::new();
            for c in &p.cells {
                assert!(inside(c.rect), "{id}.{} {:?} is outside the page", c.id, c.rect);
                rects.push((c.id.clone(), c.rect));
                if let Some(r) = c.caption_rect {
                    assert_eq!(r, [c.rect[0], c.rect[1] - CAPTION, c.rect[2], text::CAPTION.line], "{id}.{}: the caption rule", c.id);
                    assert!(inside(r), "{id}.{} caption is outside the page", c.id);
                    rects.push((format!("{} caption", c.id), r));
                }
            }
            for (i, (a, ra)) in rects.iter().enumerate() {
                for (bn, rb) in &rects[i + 1..] {
                    assert!(!overlap(*ra, *rb), "{id}: {a} overlaps {bn}");
                }
            }
        }
    }

    #[test]
    fn ids_are_unique_and_stable() {
        for id in PAGES {
            let p = page(id).expect(id);
            let mut seen = std::collections::HashSet::new();
            for c in &p.cells {
                assert!(seen.insert(c.id.clone()), "{id}: {} twice", c.id);
                assert!(c.id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '.'), "{}", c.id);
            }
        }
        assert!(page("rows").expect("rows").cells.iter().any(|c| c.id == "combined.current-multi-unread-focus"));
    }

    #[test]
    fn the_rows_page_has_every_state_for_every_row() {
        let p = page("rows").expect("rows");
        let d = page("dock").expect("dock");
        for line in ["sidebar-row", "dock-row", "menu-item", "tree-folder-open", "tree-folder-closed", "tree-file", "settings-nav"] {
            let p = if line == "dock-row" || line.starts_with("tree") || line == "settings-nav" { &d } else { &p };
            for state in ["rest", "hover", "pressed", "selected", "focus", "disabled"] {
                assert!(p.cells.iter().any(|c| c.id == format!("{line}.{state}")), "{line}.{state}");
            }
        }
        assert!(p.cells.iter().any(|c| c.id == "sidebar-row.narrow" && c.rect[2] == SIDEBAR_NARROW));
        assert!(d.cells.iter().any(|c| c.id == "dock-row.narrow" && c.rect[2] == DOCK_NARROW));
    }

    #[test]
    fn the_view_is_tagged_and_camel_cased() {
        let v = view("disclosure");
        assert_eq!(v["id"], "disclosure");
        let cells = v["cells"].as_array().expect("cells");
        let open = cells.iter().find(|c| c["id"] == "s1.open").expect("s1.open");
        assert_eq!(open["component"]["kind"], "controlRow");
        assert_eq!(open["component"]["style"], "S1");
        assert_eq!(open["component"]["selectors"][0]["state"]["open"], true);
        assert!(cells.iter().find(|c| c["id"] == "s1.open.menu").expect("menu")["captionRect"].is_array());
        assert_eq!(view("nope"), Value::Null);
        let rows = view("rows");
        let multi = rows["cells"].as_array().expect("cells").iter().find(|c| c["id"] == "combined.current-multi-unread-focus").expect("combined");
        assert_eq!(multi["state"], serde_json::json!({ "selected": true, "focused": true, "multi": true, "unread": true }));
    }

    #[test]
    fn the_git_summary_has_signs_in_order() {
        let g = Git { added: 1, modified: 6, ahead: 2, ..Git::default() };
        let text: Vec<String> = g.parts().into_iter().map(|(_, t)| t).collect();
        assert_eq!(text.join(" "), "+1 ~6 ↑2");
    }
}
