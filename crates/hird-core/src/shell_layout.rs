//! Measurements shared by the shell renderers.

use crate::design::{row, shell, space};

pub const DISMISS_NOTICE: &str = "Dismiss notice";

/// Caption controls in right-to-left priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptionControl {
    Close,
    Maximize,
    Minimize,
    Update,
    AddPane,
}

/// One 32-point caption slot, relative to the window's top left.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionSlot {
    pub control: CaptionControl,
    pub left: f32,
    pub top: f32,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionLayout {
    pub slots: Vec<CaptionSlot>,
    pub height: f32,
    pub title_right: f32,
}

pub fn caption(width: f32, window_buttons: bool, update: bool, add_pane: bool) -> CaptionLayout {
    use CaptionControl::*;
    let width = width.max(0.0);
    let pad = space::S.min((width - row::ICON_HIT).max(0.0));
    let mut controls = Vec::new();
    if window_buttons {
        controls.extend([Close, Maximize, Minimize]);
    }
    controls.extend(update.then_some(Update));
    controls.extend(add_pane.then_some(AddPane));

    let mut line = 0.0;
    let mut right = width - pad;
    let mut title_right = right;
    let slots = controls.into_iter().map(|control| {
        if right < row::ICON_HIT && right < width - pad {
            line += shell::TITLEBAR;
            right = width - pad;
        }
        right = (right - row::ICON_HIT).max(0.0);
        if line == 0.0 {
            title_right = right;
        }
        CaptionSlot { control, left: right, top: line + (shell::TITLEBAR - row::ICON_HIT) / 2.0 }
    }).collect();
    CaptionLayout { slots, height: line + shell::TITLEBAR, title_right }
}

#[cfg(test)]
#[test]
fn caption_prioritizes_window_actions_and_wraps_without_overlapping() {
    use CaptionControl::*;
    for width in 32..=1600 {
        let width = width as f32;
        let model = caption(width, true, true, true);
        assert_eq!(model.slots.iter().map(|slot| slot.control).collect::<Vec<_>>(),
            [Close, Maximize, Minimize, Update, AddPane]);
        for (i, slot) in model.slots.iter().enumerate() {
            assert!(slot.left >= 0.0 && slot.left + row::ICON_HIT <= width);
            assert!(slot.top >= 0.0 && slot.top + row::ICON_HIT <= model.height);
            for prior in &model.slots[..i] {
                assert!(prior.top < slot.top || slot.left + row::ICON_HIT <= prior.left);
            }
        }
    }
    assert_eq!(caption(136.0, true, true, false).height, 40.0);
    assert_eq!(caption(135.0, true, true, false).slots[3].top, 44.0);
    assert_eq!(caption(960.0, true, true, true).slots[3].left, 824.0);
    assert_eq!(caption(960.0, false, true, true).slots[0].control, Update);
}

/// Placement of the conversation column within the chat viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatAlignment {
    #[default]
    Centered,
    Left,
}

impl ChatAlignment {
    pub const fn id(self) -> &'static str {
        match self { Self::Centered => "centered", Self::Left => "left" }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id { "centered" => Some(Self::Centered), "left" => Some(Self::Left), _ => None }
    }

    pub fn offset(self, viewport: f32, width: f32, margin: f32) -> f32 {
        let free = (viewport - width).max(0.0);
        let left = match self { Self::Centered => free / 2.0, Self::Left => margin };
        left.max(crate::timeline::COLUMN).min(free)
    }
}

/// The window's preferred conversation width, retained across threads and viewport sizes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChatWidth {
    Points(f32),
    Full,
}

impl Default for ChatWidth {
    fn default() -> Self {
        Self::Points(shell::CHAT_DEFAULT_WIDTH)
    }
}

impl ChatWidth {
    pub fn resolve(self, viewport: f32, margin: f32) -> f32 {
        let viewport = viewport.max(0.0);
        let rail = crate::timeline::COLUMN;
        let minimum = shell::COLUMN_MIN.min((viewport - rail - crate::design::scroll::GUTTER).max(0.0));
        let room = (viewport - margin.max(rail) - margin).max(minimum);
        match self {
            Self::Points(width) => width.clamp(minimum, room),
            Self::Full => room,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Full => Self::default(),
            Self::Points(_) => Self::Full,
        }
    }

    pub fn drag_to(width: f32, viewport: f32, margin: f32) -> Self {
        if width >= Self::Full.resolve(viewport, margin) {
            Self::Full
        } else {
            Self::Points(Self::Points(width).resolve(viewport, margin))
        }
    }
}

/// The same post-zoom layout breakpoint governs both the workspace and Settings navigation.
pub fn one_view(width: f32) -> bool {
    width < shell::SPLIT_FROM
}

#[cfg(test)]
#[test]
fn narrow_width_keeps_rails_and_recovers_full_width_when_space_returns() {
    assert!(one_view(959.0));
    assert!(!one_view(960.0));
    let width = ChatWidth::Full;
    assert_eq!(width.resolve(312.0, space::CHAT_GUTTER), 268.0);
    assert_eq!(width.resolve(672.0, shell::PILL_GUTTER), 504.0);
    assert_eq!(width.resolve(2512.0, shell::PILL_GUTTER), 2344.0);
}

/// The minimum width for two icon actions beside the transcript and its rails.
pub const CHAT_REFLOW_WIDTH: f32 = {
    use crate::design::{row, scroll, space};
    2.0 * row::ICON_HIT + 2.0 * space::S + crate::timeline::COLUMN + scroll::GUTTER
};

/// Let chat controls use the rail space once the transcript cannot fit two icon actions beside it.
pub fn reflow_chat(width: f32) -> bool {
    width < CHAT_REFLOW_WIDTH
}

/// Short views trade editor and attachment height for space to reach the transcript.
pub fn short_view(height: f32) -> bool {
    height < shell::WINDOW_MIN_HEIGHT
}

pub const AGENTS_FLOATING_MIN: f32 = shell::COLUMN_MIN + 2.0 * shell::PILL_GUTTER;
pub const AGENTS_COMPACT_RESERVATION: f32 = crate::design::row::ICON_HIT + crate::design::space::S;

pub fn compact_agents_right(title_right: f32, center_left: f32, split_right: f32) -> Option<f32> {
    (title_right >= center_left + AGENTS_COMPACT_RESERVATION)
        .then(|| title_right.min(split_right) - crate::design::space::S)
}

/// The chat's share of the split and where the Related agents trigger fits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChatSplit {
    Split { chat: f32, compact_agents: bool },
    Tabs,
}

/// Give the chat its full gutters while the pane can yield. If both columns cannot fit, the
/// related agents trigger moves to the title bar before the split gives way to tabs.
pub fn chat_split(width: f32, ratio: f32, related_agents: bool) -> ChatSplit {
    let chat_min = shell::COLUMN_MIN + 2.0 * space::CHAT_GUTTER;
    let pill_min = shell::COLUMN_MIN + 2.0 * shell::PILL_GUTTER.max(space::CHAT_GUTTER);
    let limit = width - shell::PANE_MIN;
    if limit < chat_min {
        return ChatSplit::Tabs;
    }
    let compact_agents = related_agents && limit < pill_min;
    let minimum = if related_agents && !compact_agents { pill_min } else { chat_min };
    ChatSplit::Split { chat: (width * ratio).clamp(minimum, limit), compact_agents }
}

/// Action indices in display order, and whether the auxiliary action fits on the first row.
#[derive(Debug, PartialEq, Eq)]
pub struct ActionRows {
    pub rows: Vec<Vec<usize>>,
    pub helper_trailing: bool,
}

/// Pack measured buttons. At full width their supplied order is unchanged. When they wrap,
/// keep the principal affirmative and deny decisions together when their combined width fits.
/// The remaining choices keep their supplied order.
pub fn action_rows(room: f32, widths: &[f32], decision_pair: Option<(usize, usize)>, helper: Option<f32>) -> ActionRows {
    let decision_width = widths.iter().sum::<f32>() + space::XS * widths.len().saturating_sub(1) as f32;
    let helper_trailing = helper.is_some_and(|w| decision_width + space::M + w <= room);
    let mut order: Vec<usize> = (0..widths.len()).collect();
    if decision_width > room
        && let Some((allow, deny)) = decision_pair
        && widths[allow] + space::XS + widths[deny] <= room
    {
        order.retain(|i| *i != allow && *i != deny);
        order.splice(..0, [allow, deny]);
    }

    ActionRows { rows: wrap_rows(room, widths, space::XS, order), helper_trailing }
}

/// Width thresholds at which the measured action layout can change.
pub fn action_row_breakpoints(widths: &[f32], pair: Option<(usize, usize)>, helper: Option<f32>) -> Vec<(f32, ActionRows)> {
    let order: Vec<_> = (0..widths.len()).collect();
    let mut thresholds = vec![0.0];
    let mut add = |order: &[usize]| {
        for start in 0..order.len() {
            let mut width = 0.0;
            for (index, &button) in order[start..].iter().enumerate() {
                width += if index == 0 { widths[button] } else { space::XS + widths[button] };
                thresholds.push(width);
            }
        }
    };
    add(&order);
    if let Some((allow, deny)) = pair {
        let compact: Vec<_> = [allow, deny].into_iter().chain(order.into_iter().filter(|&i| i != allow && i != deny)).collect();
        add(&compact);
    }
    if let Some(helper) = helper {
        thresholds.push(widths.iter().sum::<f32>() + space::XS * widths.len().saturating_sub(1) as f32 + space::M + helper);
    }
    thresholds.sort_by(f32::total_cmp);
    thresholds.dedup();
    let mut plans = Vec::new();
    for width in thresholds {
        let plan = action_rows(width, widths, pair, helper);
        if plans.last().is_none_or(|(_, previous)| *previous != plan) {
            plans.push((width, plan));
        }
    }
    plans
}

/// Wrap measured controls in the requested order with the surface's horizontal gap.
pub fn wrap_rows(room: f32, widths: &[f32], gap: f32, order: impl IntoIterator<Item = usize>) -> Vec<Vec<usize>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut used = 0.;
    for i in order {
        let width = widths[i].min(room);
        if !row.is_empty() && used + gap + width > room {
            rows.push(std::mem::take(&mut row));
            used = 0.;
        }
        used += if row.is_empty() { width } else { gap + width };
        row.push(i);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
#[test]
fn measured_action_rows_move_the_helper_first_and_keep_the_decisions_together() {
    assert_eq!(action_rows(288., &[117., 82.], Some((0, 1)), Some(220.)),
        ActionRows { rows: vec![vec![0, 1]], helper_trailing: false });
    assert_eq!(action_rows(480., &[117., 82.], Some((0, 1)), Some(220.)),
        ActionRows { rows: vec![vec![0, 1]], helper_trailing: true });
    assert_eq!(action_rows(288., &[117., 140., 82.], Some((0, 2)), None).rows, vec![vec![0, 2], vec![1]]);
    assert_eq!(action_rows(440., &[117., 140., 82.], Some((0, 2)), None).rows, vec![vec![0, 1, 2]]);
    assert_eq!(action_rows(288., &[117., 400.], None, None).rows, vec![vec![0], vec![1]]);
}


#[cfg(test)]
#[test]
fn action_breakpoints_match_the_shared_layout_at_intermediate_widths() {
    let widths = [117., 153., 82.];
    let pair = Some((0, 2));
    let helper = Some(220.);
    let plans = action_row_breakpoints(&widths, pair, helper);
    for room in 0..600 {
        let room = room as f32;
        let (_, plan) = plans.iter().rev().find(|(width, _)| *width <= room).unwrap();
        assert_eq!(*plan, action_rows(room, &widths, pair, helper));
    }
}


#[cfg(test)]
#[test]
fn chat_split_reserves_the_pill_then_uses_the_compact_trigger_and_tabs() {
    use ChatSplit::{Split, Tabs};
    assert_eq!(chat_split(900., 0.32, true), Split { chat: AGENTS_FLOATING_MIN, compact_agents: false });
    assert_eq!(chat_split(768., 0.80, true), Split { chat: AGENTS_FLOATING_MIN, compact_agents: false });
    assert_eq!(chat_split(767., 0.32, true), Split { chat: 368., compact_agents: true });
    assert_eq!(chat_split(648., 0.80, true), Split { chat: 368., compact_agents: true });
    assert_eq!(chat_split(647., 0.50, true), Tabs);
    assert_eq!(chat_split(648., 0.50, false), Split { chat: 368., compact_agents: false });
    assert_eq!(chat_split(1400., 0.50, true), Split { chat: 700., compact_agents: false });
}
