//! Measurements shared by the shell renderers.

use crate::design::space;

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
