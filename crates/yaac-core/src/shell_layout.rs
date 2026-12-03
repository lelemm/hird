//! Measurements shared by the shell renderers.

use crate::design::space;

use crate::design::shell;

pub const DISMISS_NOTICE: &str = "Dismiss notice";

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
        let room = (viewport - margin.max(crate::timeline::COLUMN) - margin).max(shell::COLUMN_MIN.min(viewport));
        match self {
            Self::Points(width) => width.clamp(shell::COLUMN_MIN.min(viewport), room),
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
fn chat_split_reserves_the_pill_then_uses_the_compact_trigger_and_tabs() {
    use ChatSplit::{Split, Tabs};
    assert_eq!(chat_split(900., 0.32, true), Split { chat: 448., compact_agents: false });
    assert_eq!(chat_split(728., 0.80, true), Split { chat: 448., compact_agents: false });
    assert_eq!(chat_split(727., 0.32, true), Split { chat: 368., compact_agents: true });
    assert_eq!(chat_split(648., 0.80, true), Split { chat: 368., compact_agents: true });
    assert_eq!(chat_split(647., 0.50, true), Tabs);
    assert_eq!(chat_split(648., 0.50, false), Split { chat: 368., compact_agents: false });
    assert_eq!(chat_split(1400., 0.50, true), Split { chat: 700., compact_agents: false });
}
